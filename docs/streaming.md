# Streaming request bodies

Status: **design**, with a proved decision crate and a test loop. Nothing here is wired into the
server. Every patch point below names a file and function in current `main` (a9f95bb; unchanged in 005ec3c); none
has been applied.

| Piece | Where | Status |
|---|---|---|
| Bounded body streaming, known length (`Content-Length`) | `http/body` (`cascabel_http_body`) | proved by `bazel build //http/body:cascabel_http_body`, 0 axioms; 15 planted bugs refused (`http/body/PROOF-STATUS.md`) |
| Test loop over TCP | `http/body/tests/backpressure.rs` | test only: drives the pipe with main's own head functions; on no request path |
| Integration into `runtime/production` | `runtime/dispatch`, `runtime/production`, `server/src/router.rs` | **not done**: patch points in §6 |
| Chunked framing | `http/stream` (`cascabel_http_stream`, shell) | proved (21 planted bugs refused); separate commit series; **not on any request path** (§8) |

Order of work, as reviewed: bounded streaming of a body of known length first, against the
canonical production runtime. Chunked framing is a separate, later piece (§8) and is not needed
for anything in §1 to §7.

## 1. What is decided where

There is **one** interpretation of a request head: `server/src/http.rs` (`parse_head`,
`body_length`, `validate_host_header`), called from `runtime/dispatch/src/listener.rs`
`read_request_bounded` on the production path and from `server/src/reactor.rs`
`step_http_read` on the development server. `body_length` returns the declared
`Content-Length` (0 if absent), answers 400 for a malformed or conflicting length, 413 above the
limit, and **501 for any `Transfer-Encoding`**. Nothing in this design adds a second reading of
headers: `cascabel_http_body` is given the number `body_length` returned and never sees a header.

`cascabel_http_body` decides, for that number:

| Question | Function | Proved (contract) |
|---|---|---|
| The body limit of a buffered route | `buffered_limit(route, max_request_bytes, head_len)` | result ≤ route limit; `head_len + result ≤ max_request_bytes` or result = 0 |
| The buffer of a streamed route | `stream_capacity(wanted, max_request_bytes, head_len)` | `TooLarge` iff the head leaves no room; else `1 ≤ c`, `head_len + c ≤ max_request_bytes`, `c ≤ MAX_CAPACITY` |
| May the body be read at all | `Pipe::open(declared, limit, capacity)` | `TooLarge` iff `declared > limit` (answered before any body byte is read) |
| How many bytes to read now | `Pipe::credit()` | `received + credit ≤ declared` and `≤ consumed + capacity`, and equal to one of them (no needless stall) |
| Read or stop (backpressure) | `Pipe::wants_read()` | `false` exactly when the body is complete or the buffer is full |
| Record a read | `Pipe::accept(n)` | `Ok` iff `n ≤ credit`; `Overrun` leaves the pipe unchanged |
| Hand bytes to the handler | `Pipe::consume(n)` | takes `min(n, buffered)`; never a byte not received |
| Is it complete | `Pipe::is_complete()` | iff `received = declared` |
| Peer closed or timed out | `Pipe::end_of_input()` | `Ok` iff complete, else `Truncated` (400) |
| What to reserve in the aggregate budget | `Pipe::reservation()` | `min(declared, capacity)`, and the buffer never holds more |

The ghost invariant of every `Pipe`: `consumed ≤ received ≤ declared ≤ limit ≤ CEILING` and
`received − consumed ≤ capacity`. `BodyLimit` is the one definition of a body limit; the chunked
decoder of §8 takes the same type.

## 2. Where a streamed route is declared

On the router, at build time, never at run time. A route is buffered unless declared streamed:

```rust
Router::<App>::secure(access)
    .post_for("/notes", Guard::new("note", "create"), create_note)                          // buffered, as today
    .post_streamed_for("/uploads", Guard::new("upload", "create"), BodyLimit::new(512 * MIB), upload) // streamed
```

- A **buffered** route keeps today's behaviour exactly: the server reads the whole body into
  `Request::body`, up to `buffered_limit(router.body_limit(), plan.max_request_bytes(), head_len)`.
  This is what `read_request_bounded` computes today by hand (`body_limit.min(b.max_request_bytes)`
  then `end + length ≤ max_request_bytes`); the patch replaces those lines with the proved function
  and the answers do not change.
- A **streamed** route declares its own `BodyLimit` (required; there is no unlimited stream).
  Its body is not bounded by `max_request_bytes`; only its **buffer** is. The handler type is
  `fn(&Cx<S>, &mut BodyReader) -> Result<Response, Error>`; `BodyReader` implements `Read` over
  the pipe's buffer and returns an error once the pipe reports `Truncated`.
- `ProductionPlan` gains the two knobs that are process-wide, not per-route:
  `stream_buffer_bytes` (the `wanted` of `stream_capacity`, default 16 KiB, validated
  `1 ≤ x ≤ max_request_bytes`) and `max_streamed_bodies` (how many streamed bodies may be in
  flight at once, default 2, validated `≤ worker_threads − 1` so uploads can never hold every
  worker). Both are listed by `manifest_lines` and `manifest_json`.

## 3. Budgets and the request gate

The production path today (`serve_production` → `serve_bounded_with_gate`) applies, per
connection: the per-peer cap (`PeerCap`), the aggregate request-byte budget (`ByteBudget`, a
`ByteLease` grown by every byte read), and the `RequestGate` (`ProductionGate`: probes, then
`DrainCoordinator::admit` around dispatch).

For a streamed body:

- **Per-peer cap**: unchanged (counted per connection at accept).
- **Aggregate request-byte budget**: the lease holds the head (as today, grown while reading it)
  plus `pipe.reservation()` = `min(declared, capacity)`, not the declared length. The buffer is
  proved never to hold more than that, so the budget still bounds the bytes the process holds for
  requests. A 500 MiB upload costs `head + 16 KiB` of budget. When the reservation does not fit,
  the answer is 503 before any body byte is read, as for a buffered body today.
- **`RequestGate`**: `gate.execute` must wrap the body reading as well as the handler, so a
  draining server never starts reading an upload (`admit` returns `None` → 503 before the first
  body byte) and `DrainCoordinator::finish` runs only after the body and the handler are done.
  `probe` is unchanged; a probe path is never a streamed route.
- **Concurrency**: a streamed handler holds one pool worker for as long as the upload lasts.
  `max_streamed_bodies` is checked before the pipe opens (503 when full), beside `Limits.streams`
  (which counts SSE/WebSocket streams today).
- **Deadlines**: today the reaper in `serve_inner` shuts any non-streaming connection down at
  `expires = accept + transport_timeout + request_timeout`. A streamed body must not be cut at
  that fixed time, and must not be kept alive by a slow drip either: the reaper uses the time of
  the last accepted byte plus `transport_timeout`, under an overall cap
  (`plan.handler_timeout()` plus the body time allowed by the minimum rate). The minimum-rate
  rule belongs to the production runtime's admission work (rate floors), not to this crate.

## 4. How reading stops when the buffer is full

The pipe says when to stop; the transport stops the way it knows how. Either way the kernel's
receive buffer fills, the advertised TCP window closes, and the client's `send` blocks. No byte
beyond the credit is ever read into process memory.

- **Production listener** (`runtime/dispatch/src/listener.rs`, one thread per connection,
  blocking reads): the connection thread is the feeder. It reads at most `credit()` bytes per
  `read` call into the shared buffer and calls `accept(n)`; when `wants_read()` is false and the
  body is not complete it waits on a condition variable that `BodyReader::read` signals after
  `consume`. It does not call `read` while waiting, which is the backpressure.
- **Reactor** (`server/src/reactor.rs`, development server, edge-triggered epoll): a streamed
  body would be a new `Phase::StreamingBody { pipe, .. }` whose `Conn::wanted_interest` returns
  `0` (no `EPOLLIN`) while `!pipe.wants_read()`, and `update_interest` applies it with
  `EPOLL_CTL_MOD`. The handler would signal the existing wake eventfd (`TAG_WAKE`) after
  `consume`, and the reactor would re-arm `EPOLLIN`. **But the reactor runs handlers inline**
  (`dispatch_reply` → `Router::handle_linear` on the reactor thread), so a handler that reads a
  stream would block every connection. Until the reactor hands handlers to a worker, the
  development server reads a streamed route's body whole, up to the route's limit, and logs
  that it did; production is where streaming happens.
- **Bytes already read with the head** (the last head `read` may carry body bytes): they are
  admitted through `accept` like socket bytes, at most `credit()` at a time; bytes past the
  declared length are never admitted. The test loop checks that bytes sent after the body stay
  unread.

## 5. CSRF for streamed bodies

Today `Router::dispatch` (the CSRF block) reads the token from the `x-cascabel-csrf` header or
the `_csrf` body field (`csrf::token_from_body`), strips the field (`csrf::strip_body`), and
requires the session's token for a request from a live session, unless the route is
`dangerously_skip_csrf`.

For a streamed route the body is not in memory when the decision must be made, so:

- **Structural**: the check runs on the head, before the pipe opens and before any body byte is
  read or the handler runs. The token is taken **only from the `x-cascabel-csrf` header**. A
  streamed request from a live session without a valid header token is refused 403 with no
  body read. Origin checks (`origin_allowed`) run on the head as for every unsafe method.
- **Not done for streamed bodies**: `token_from_body` and `strip_body`. A `_csrf` field in a
  streamed body is neither read nor removed; it is ordinary bytes to the handler. Forms that post
  to a streamed route must send the header (the client runtime already does for `fetch`;
  `Router::with_csrf` adds it in tests).
- `post_streamed` adds no exemption; `dangerously_skip_csrf(path)` remains the only way out, per
  route.

## 6. Patch points in current main (not applied)

`server/`, `runtime/` and `deploy/` are owned by another lane this round; these are the changes
to make there. Order: build.sh's CRATES table must list `cascabel_http_body` before `cascabel`
(it has no dependencies), and `server/BUILD.bazel` and `runtime/dispatch/BUILD.bazel` gain
`//http/body:cascabel_http_body`.

1. **`server/src/router.rs`**
   - `struct Entry<S>`: add `body: BodyPolicy` (`Buffered` | `Streamed(BodyLimit)`); `enum
     Endpoint<S>`: add `Stream(StreamFn<S>)`.
   - `RouterBuilder::add` keeps `Buffered`; new `RouterBuilder::post_streamed(path, limit,
     handler)` records `Streamed(limit)`, and `server/src/secure.rs` gains
     `SecureBuilder::post_streamed_for(path, guard, limit, handler)` beside `post_for`.
   - `Router::body_limit()` stays; add `Router::body_policies() -> BodyPolicies`, a cheap table of
     `(method, pattern, BodyPolicy)` the listener can match on a head alone
     (`pure::match_path`, the same matcher `dispatch` uses).
   - `Router::dispatch`, the CSRF block (`if !route.method.is_safe()`): for `Endpoint::Stream`,
     skip `token_from_body`/`strip_body` and take the token from the header only (§5). Add
     `Router::handle_stream(request, reader, state, reply)` beside `handle_linear`, running every
     check of `dispatch` on the head, then the stream handler.
2. **`runtime/dispatch/src/listener.rs`**
   - `serve_inner`: next to `let body_limit = router.body_limit();` take
     `router.body_policies()` into `Service` (the router moves into `Dispatch` right after).
   - `read_request_bounded`: after `parse_head`, look up the policy. Buffered: replace
     `let effective_body_limit = body_limit.min(b.max_request_bytes);` and the `total_bytes`
     check with `buffered_limit(route, b.max_request_bytes, end)` and pass it to `body_length`
     (same answers). Streamed: `body_length(&head, limit.bytes())` (the one interpretation, 413
     above the route limit), then `stream_capacity(plan.stream_buffer_bytes, b.max_request_bytes,
     end)` (413 if no room), `Pipe::open`, `lease.try_grow(pipe.reservation() − prefix already
     counted)` (503 if the budget is full), and return the head, pipe and prefix instead of a
     `Request`. Send `100 Continue` only after the pipe opened and the gate admitted.
   - `Service::handle`: for a streamed head, inside `gate.execute`, submit the request with a
     `BodyReader` to the pool and run the feeder loop of §4 on the connection thread, then
     collect the reply. `receive` must not use `gone()` (a `peek` on the socket) while the body
     is still being fed; `end_of_input` gives `Truncated` → 400, and the handler's own response
     is then discarded.
   - The reaper loop in `serve_inner`: a per-connection `last_progress` (an `AtomicU64` beside
     `streaming`) set by the feeder; a streamed connection expires at `last_progress +
     transport_timeout`, under the overall cap of §3.
   - `struct Budgets` (in `runtime/dispatch/CONTRACTS.lock`): add `stream_buffer_bytes` and
     `max_streamed_bodies`. The lock changes; a person approves the candidate.
3. **`runtime/dispatch/src/pool.rs`**: a work item carries either a `Request` (as today) or a
   `Request` plus `BodyReader`; `run` calls `handle_stream` for the latter. Queue bounds unchanged.
4. **`runtime/production/src/plan.rs`**: `ProductionConfig` and `ProductionPlan` gain
   `stream_buffer_bytes` and `max_streamed_bodies`, validated in `ProductionPlan::validate` (new
   `PlanError`s), passed through `dispatch_budgets()`, listed in `manifest_lines`/`manifest_json`.
5. **`runtime/production/src/serve.rs`**: no change to `ProductionGate`; the listener calls
   `gate.execute` around the feeder and the handler together (§3).
6. **`server/src/reactor.rs`** `step_http_read`: for a streamed route, read the body whole up to
   the route's limit (development only, §4). `server/src/server.rs` `read_request` (the threaded
   `serve_with` path) is unchanged.

Tests to add with the integration: the cases of `http/body/tests/backpressure.rs` replayed
against `serve_production_tcp` (32 MiB through a 16 KiB buffer, peak RSS bounded; early close →
400; length above the route limit → 413 with nothing read; streamed request without the header
token → 403 with nothing read; draining server → 503 before the body), plus a conformance check
that a buffered route's answers are unchanged.

## 7. What the test loop measured

`http/body/tests/backpressure.rs` (a9f95bb, port 39281): a 32 MiB body through a 16 KiB pipe with
a consumer slower than the socket. Buffered bytes never exceeded 16384; the loop stopped reading
on several thousand turns; the bytes arrived intact; the 18 bytes sent after the body were left
on the socket; peak RSS of the whole process grew by about 190 KiB. The client finished writing
only about 35 ms before the reply, which is the kernel's buffering: TCP flow control held it
back for the rest. Early close gave 400 `body.truncated` with exactly the bytes sent counted;
a length above the route limit gave 413 with no body byte read; `Transfer-Encoding: chunked`
gave 501 from main's `body_length`.

## 8. Chunked framing (separate piece; not on any request path)

`http/stream` is the framing library, reviewable and mergeable on its own after §1 to §7. It
depends on `cascabel_http_body` for one thing: `Limits::new` takes a `BodyLimit`, so a chunked
body and a body of known length are held to the same limit type (`broken/raw_body_limit.rs`
shows a bare number refused).

| Piece | Status |
|---|---|
| `cascabel_http_stream`: chunked decoder (`feed`, byte-at-a-time machine, split independent, never emits past `max_total`, chunk cap, stops exactly at the end of the body), encoder, round trip, `request_framing` | proved, 75 of 75 functions, 0 axioms; 21 planted bugs refused (`http/stream/PROOF-STATUS.md`) |
| `cascabel_http_stream_shell`: `ChunkedReader`, `ChunkedWriter`, `response_framing` | Rust dialect, no contracts; builds verified; tested by the loopback |
| `http/stream/tests/loopback.rs` | **test only**: its own accept loop and head reading (`mod test_head`) exist only to drive the library over TCP; they are not a server and are linked into nothing |

**Today main refuses every `Transfer-Encoding`.** `server/src/http.rs` `body_length` answers
501 to any request with a `Transfer-Encoding` field, whatever its value and whether or not
`Content-Length` is present; this was tested against unmodified main a9f95bb on both paths
(`serve_production_tcp` on port 39281, the reactor `cascabel::server::serve` on 39282). Sent
bytes and answers:

| Request (after `POST /echo HTTP/1.1\r\nHost: localhost\r\n`) | Production | Reactor |
|---|---|---|
| `Transfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n` | 501 | 501 |
| `Content-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n` (CL then TE) | 501 | 501 |
| `Transfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n...` (TE then CL) | 501 | 501 |
| `Transfer-Encoding : chunked\r\nContent-Length: 4\r\n\r\nabcd` (space before colon) | 400 (head parser) | 400 |
| `Content-Length: 4\r\nX-A: a\r\n Transfer-Encoding: chunked\r\n\r\nabcd` (obs-fold) | 400 (head parser) | 400 |
| `Transfer-Encoding: chunked` on `HTTP/1.0` | 501 | 501 |
| `Content-Length: 4\r\nContent-Length: 5\r\n\r\nhello` | 400 conflicting | 400 |
| `Content-Length: 5, 5` / `Content-Length: +5` | 400 malformed | 400 |
| `Content-Length: 5` then body then a second request on the same connection | 200, then the connection closes; the second request is never read | same |

Every answer closes the connection (one request per connection on both paths), so no bytes left
after a refused or answered request are ever read as a next request. **No request-smuggling
finding**: main reads no chunked body and never frames by `Content-Length` when
`Transfer-Encoding` is present.

**The single intended call site.** `request_framing` reads request headers; used anywhere but
in place of main's rule it would be a second interpretation. It has exactly one place:

1. `server/src/http.rs` `body_length(head, limit) -> Result<usize, Error>` becomes
   `body_framing(head, limit: BodyLimit) -> Result<BodyPlan, Error>` with `BodyPlan { Length(u64)
   | Chunked }` (no body is `Length(0)`): its body is `request_framing(head.minor, fields)`,
   mapping `FramingError` to `Error::new(e.status(), e.code())`, plus today's 413 check for a
   length above the limit. `ParsedHead` gains `minor` (core's `parse_head` already returns it in
   `spans.line.minor`; `http::parse_head` drops it today). The present callers keep their
   behaviour for `Length`: `http::parse_request`, `server.rs` `read_request`,
   `reactor.rs` `step_http_read`, and `runtime/dispatch/src/listener.rs`
   `read_request_bounded`.
2. Each caller then handles `Chunked` with the decoder, bounded by the same `BodyLimit`, for
   **buffered** routes only: the body is decoded into `Request::body` (never more than the
   limit, proved). `feed` returns how many bytes it used, so bytes after `Done` stay unread.
   A chunked body to a **streamed** route is refused (411 Length Required) in this step:
   `Pipe` models a declared length by construction, and its completion rule
   (`received = declared`) does not fit a body whose end is a framing event. Streaming a
   chunked body needs a pipe whose end comes from the decoder's `Done`; that is deferred and not
   designed here.
3. The CSRF block is unchanged for buffered chunked bodies (decoded before routing) and the
   header-only rule of §5 holds for streamed ones.

Until that patch lands, `cascabel_http_stream` is on no request path, and main's 501 stands.
Behaviour that changes when it lands, for the test suite of that patch: `Transfer-Encoding:
chunked` decoded (today 501); TE with CL, TE on HTTP/1.0, `chunked` twice or not last: 400
(today 501); `gzip, chunked`: 501 (unchanged).

Chunked responses (`ChunkedWriter`, `response_framing`) are not needed by anything above; every
response today has a known length (`Response::to_bytes` writes `Content-Length`).
