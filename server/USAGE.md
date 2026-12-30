# cascabel (server): exact decimal numbers in JSON responses

Scope: this file covers one building block of the server crate, the response JSON
builder's exact-number variant. The rest of the server is described in
[README.md](README.md) and [docs/](../docs/).

## When to use it

A response needs a number spelled exactly: hours as `24.0`, a rate as `0.10`, an amount as
`2.40`. `Json::Float(f64)` cannot do that (it writes Rust's shortest form, `24`, and a
decimal such as `0.1` is not exact in binary). Use:

| You have | Write | Result |
|---|---|---|
| decimal text (from storage, a form, a computation) | `Json::decimal(text)` | `Some(Json)` if `text` is a plain decimal (`-? (0 \| [1-9][0-9]*) (.[0-9]+)?`) of at most `Json::MAX_DECIMAL_LEN` (100) bytes, else `None` |
| any other RFC 8259 number text (an exponent such as `1.5e3`, longer text) | `Json::number(Number::parse(text.as_bytes())?)` | `Some` for exactly the RFC 8259 number grammar; read section 6 of RFC 8259 first, as clients that read doubles turn `1e400` into Infinity |
| a `cascabel_json::Number` (also `cascabel::json::Number`) | `Json::number(n)` | always a `Json` |
| a `cascabel_money::Decimal` | `Json::number(json_number(d)?)` (`cascabel_money_decl::json_number`) | the decimal's canonical text (`0.10`, `-3.50`) |
| a `Money<C>` | `Json::number(money_json_number(m)?)` | the amount at its currency's scale (`2.40` USD, `5` JPY) |

The text is written byte for byte; it never passes through `f64`. `Json::decimal` refuses
`.5`, `5.`, `01`, `+1`, `NaN`, `Infinity`, surrounding spaces, the empty string, exponent
forms (`1e5`, `-0e0`) and text longer than 100 bytes (so whatever it accepts is below
10^100 in magnitude and finite for a client that reads doubles): decide
what such text means before it reaches a response (the example answers a 500). The
`Number` is also kept by `Json::to_value`, so `Response::json` and `Response::json_value`
write the same bytes.

`json_number` and `money_json_number` return `Option` only because the money crate's
decimal grammar and the JSON number grammar are separate definitions. The canonical
decimal text has been a JSON number on every tested input (the money self-check tries
20,000 random decimals across every scale and sign), but that is not proved.

## Example (compiled and run by `server/check-json-number.sh`)

Output, `examples/json_number.out`:

```text
{"hours":24.0,"rate":0.10,"total":2.40}
error 500 (internal=true)
```

```rust
// A handler that answers hours and a rate as exact decimals: `24.0` stays `24.0`, `0.10`
// stays `0.10`. Built and run by server/check-json-number.sh; its output must equal
// examples/json_number.out, and USAGE.md quotes this file.
use cascabel::{Cx, Error, Json, Response};
use cascabel_money::{Decimal, Money, USD};
use cascabel_money_decl::{json_number, money_json_number};

struct Entry {
    hours: String, // decimal text as stored, e.g. "24.0"
    rate: Decimal,
    total: Money<USD>,
}

fn entry_json(entry: &Entry) -> Result<Json, Error> {
    // Text from storage: refused unless it is RFC 8259 number text.
    let hours = match Json::decimal(&entry.hours) {
        Some(hours) => hours,
        None => return Err(Error::internal("stored hours are not a decimal")),
    };
    // Decimals and money: their canonical text, never a float.
    let rate = match json_number(entry.rate) {
        Some(n) => Json::number(n),
        None => return Err(Error::internal("rate")),
    };
    let total = match money_json_number(entry.total) {
        Some(n) => Json::number(n),
        None => return Err(Error::internal("total")),
    };
    Ok(Json::object().field("hours", hours).field("rate", rate).field("total", total))
}

fn show(_cx: &Cx, entry: &Entry) -> Result<Response, Error> {
    Ok(Response::json(&entry_json(entry)?))
}

fn main() {
    let entry = Entry {
        hours: "24.0".to_string(),
        rate: Decimal::parse(b"0.10").ok().unwrap(),
        total: Money::parse(b"2.4").ok().unwrap(),
    };
    let _handler: fn(&Cx, &Entry) -> Result<Response, Error> = show;
    match entry_json(&entry) {
        Ok(json) => println!("{}", json.to_json_string()),
        Err(e) => println!("error {} (internal={})", e.status(), e.is_internal()),
    }
    let bad = Entry { hours: "24.".to_string(), rate: Decimal::zero(), total: Money::zero() };
    match entry_json(&bad) {
        Ok(json) => println!("{}", json.to_json_string()),
        Err(e) => println!("error {} (internal={})", e.status(), e.is_internal()),
    }
}
```

## What you cannot do (each is in `broken/` and refused by the compiler)

- Build a `Number` from arbitrary text: its field is private (`broken/forge_number.rs`).
- Put `Json::decimal`'s answer into a document without handling `None`
  (`broken/unchecked_decimal.rs`).
- Feed an `f64` to `Json::number` (`broken/float_as_number.rs`).

## Checking

```sh
OUT=$CASCABEL_SCRATCH/<you>/json-number server/check-json-number.sh
```

What is proved, tested and drafted: [PROOF-STATUS.md](PROOF-STATUS.md).

### First-message JSON WebSockets

Register a duplex route with the application router and serve it through the
epoll reactor. See `server/check/duplex.rs` for a runnable example using two
synthetic principals. A terminal slash in a duplex pattern is significant.
The thread-per-connection server and the runtime dispatch listener return 501
for duplex upgrades, including when dispatch handles TLS. For WSS use a TLS
terminator that forwards WebSocket upgrades to the epoll reactor, preserving
the public Host and Origin. Existing event subscriptions retain their wire format.

The route factory creates a fresh `duplex::Session::new(first, admit, message,
dispatch)` for each upgrade. Defer privileged work until admission succeeds.
The first decoder recognizes the application handshake. Admission returns
evidence owned by this peer. Only subsequent decoded messages reach dispatch
with that evidence. Use `Refusal::Public` only with safe public JSON and an
application close code in 4000–4999. Never echo credentials or internal errors.
Use Refusal::Close for a silent application close in the same range.
By default all four callbacks run synchronously on the reactor. Keep them bounded and
free of blocking I/O. The default session replies only to incoming messages.

A pending handshake consumes capacity. Admission has a five-second deadline.
The peer pauses reads while writing one bounded batch. A partial write does
not reset its deadline. For an explicit stop signal see `reactor::serve_until`.
Stopping affects the entire listener, including other protocols. Allow up to
one second for duplex close frames and pending close writes.

After flushing a duplex close frame the reactor half-closes TCP output,
releases the subscription permit and any evidence held by the reactor, and discards late
input without dispatch. This limits TCP resets from unread pipelined bytes.
The drain ends on EOF, error, 64 KiB of discarded input or a one-second
deadline, whichever comes first. Delivery beyond those bounds is best effort.

### Offloading blocking duplex callbacks

Construct one shared duplex::Workers::new(threads, capacity, timeout) at
startup and return session.on_workers(&pool) from the route factory.
The factory still runs on the reactor. Only the four callbacks transfer
to workers. Use 1–64 threads, total capacity from the thread count to
4096 and a positive timeout up to 30 seconds. Configure database and
network timeouts separately. See server/check/duplex.rs for an example.

A peer submits one job at a time. Its handler and evidence move into that
job, returning over a private one-result channel. While pending the reactor
watches for TCP hangup and disables ordinary reads. A completed job wakes
the reactor via eventfd. No two callbacks run concurrently for one peer.
Messages already buffered resume after the previous reply has flushed.
A saturated queue or worker deadline closes the peer with 1011. The
five-second admission deadline and configured idle limit still apply.
While a callback is queued or running the reactor neither reads from nor
pings its peer, so a pong waits until the callback is done and the idle limit
can close a live client meanwhile. Keep `ws_idle_ms` above `heartbeat_ms` plus
three times the longest job, counting its wait for a worker. The parser and the
handler of one client message run in the same job. A notification can follow a
client message without a read or ping between them, so the pong may be read
only after a third job.

`PushConfig::max_subscribers` governs HTTP Upgrade connection admission
(returning HTTP 503 before a WebSocket session begins). After upgrade,
`Session::on_overload(json)` opts in to a bounded public JSON overload
reply for post-admission client frames while keeping the socket open.
`Session::on_admission_overload(json)` separately opts in to a bounded
public JSON overload reply for pre-admission first-frame worker
saturation: the rejected frame is neither executed nor replayed,
admission evidence is not granted, the immutable five-second admission
deadline from connection open still applies, and `before_first` checks
are not covered (they still fail closed with 1011 unless
`Session::defer_before_first_on_overload()` is also enabled). Invalid or
oversized overload JSON fails closed with code 1008.
`Session::defer_before_first_on_overload()` opts in to keeping pending
`before_first` checks queued (without reading or decoding client frames)
when the worker pool is full, retrying as capacity frees (at most every
2 ms) while preserving the immutable five-second admission deadline
(closing with 1008 without ever bypassing `before_first`). Defaults to
off.

When `defer_before_first_on_overload()` is enabled:
- **Shared connection-cap occupancy:** Pending `before_first` deferred
  sockets stay open until admitted or until the immutable five-second
  admission deadline (`1008`), and occupy slots against the listener's
  shared connection cap (`PushConfig::max_subscribers`).
- **Sustained saturation (`503` vs `1008`):** Under sustained saturation,
  once the shared connection cap fills, new upgrade requests receive HTTP
  `503 Service Unavailable` before upgrade, while already-upgraded
  connections held in `before_first` deferral close with WebSocket
  `1008` at the five-second deadline. Both are explicit refusals, not
  silent loss.
- **Shared deferral metrics:** `DuplexMetrics.deferred` and
  `DuplexMetrics.deferred_total` currently combine notice deferrals
  (`set_notice_retry`) and `before_first` deferrals (`set_guard_retry`)
  in one counter. Operators who need to distinguish admission
  back-pressure from notice back-pressure should count `before_first`
  invocations in application metrics (a split counter is deferred to a
  post-0.2.0 follow-up).
- **Recommended pairing:** On shared worker pools, pair
  `defer_before_first_on_overload()` with `on_admission_overload(...)`
  and `on_overload(...)`, and re-check revocation inside `before_first`
  as well as `admit`/`dispatch`.

Capacity counts queued and executing jobs. Disconnect, deadline or shutdown
abandons the response channel. A worker skips a cancelled or expired job
before starting it. An already running callback can finish after disconnect
and hold evidence until it returns. There is no interruption or rollback.
Ensure callbacks return within an independent time bound, authorize every
mutation and handle ambiguous outcomes. Do not depend on connection liveness
for correctness. For server-initiated work see the notification API below.

### Per-peer notifications

Use Session::notified(first, admit, message, dispatch, notify) to accept
server-initiated signals. The admit callback receives the decoded first
message and a cloneable Notify for this connection. Publish that handle
only after authorizing the peer. Remove it when the evidence drops.
Notify::send(&bytes) accepts an application signal of at most 4096 bytes.
A successful result indicates queue admission only. For a live session
the notify callback receives mutable admission evidence and the owned
signal. It returns the same reply or refusal as a command. The signal
never comes from the wire. Recheck access on delivery and prefer fresh
reads over private payloads rendered in advance.

A pending operation finishes before the next one begins. A peer can queue
16 signals in FIFO order. When both are available the reactor alternates
notifications with client frames. Only inbound frames renew client activity.
A client that only listens is pinged once it has not been heard for
`heartbeat_ms`, also while notifications keep the connection busy, and its
pong counts as activity.
The first queued notice wakes the owning reactor, including across threads.
A stale handle returns Closed, and TooLarge leaves the queue unchanged.
Full is terminal and requests a 1011 close after outstanding work or output.
A disconnected peer cannot transfer its handle to a later connection.
Use on_workers for handlers that need blocking I/O. A callback already in
progress may outlive a disconnected peer. Always bound work in destructors.
See server/check/duplex.rs and server/scripts/duplex.py for a loopback example.

### Connection checks and application message errors

Session::before_first registers a one-time check after upgrade and before
the first application message. Checks run in registration order on the
selected executor, even if the client sends nothing. Success provides no
identity. Admission still requires the normal first message.

Session::with_rejections takes the same callbacks as Session::notified
plus an optional function receiving mutable admission evidence and a
RejectedMessage. Use Some(handler) when an established session should
respond to InvalidJson or Binary. The callback receives only the category.
Recheck authorization, bound repeated warnings and close on exhaustion.
The default and None close with 1008. Rejected first messages also close
with 1008. Framing errors, invalid UTF-8 and transport size violations
always follow the transport close policy.

### Error responses and Accept

For ordinary requests, Cascabel prefers HTML on a tie between HTML and
JSON. A JSON request body selects JSON errors. Some unmapped client errors
use plain text as the default. RPC errors default to JSON, and a binary
record request keeps its binary format. Successful RPC calls use the request
format regardless of Accept.

The server combines Accept lines in arrival order and uses the
[media type selector](../media_type/USAGE.md) with a 4,096-byte limit and
at most 64 ranges. A more specific exclusion such as
`application/json;q=0, */*;q=1` rules out JSON during selection.
If the header is empty, malformed, over budget, has unsupported parameters
(such as Chromium's `application/signed-exchange;v=b3`), or excludes every
offer, the error keeps its original status and uses the endpoint default.
Cacheable errors that consult Accept include `Vary: Accept`. These rules
apply to error formatting only.

### Opt-in HTTP error formatter

Apps that need a custom HTTP error body shape (for example `application/problem+json`
or a client-specific JSON schema) can register an opt-in formatter on
`SecureBuilder::error_formatter`:

```rust
fn format_error(ctx: &ErrorContext<'_>) -> Option<FormattedError> {
    if ctx.media != ErrorMedia::Json {
        return None; // keep Cascabel's default HTML / text response
    }
    let body = Json::object()
        .field("status", Json::Int(ctx.status as i64))
        .field("message", Json::str(ctx.message));
    Some(FormattedError::json(&body))
}
```

- **Opt-in and backward compatible:** with no formatter registered, or when the
  formatter returns `None`, responses are byte-for-byte identical to Cascabel's
  defaults.
- **No app-specific envelope in core:** `ErrorContext` carries only read-only
  framework metadata (`status`, `kind: HttpErrorKind`, `message`,
  `media: ErrorMedia`, `negotiated_accept`, `method`, and query-stripped `path`).
  It never receives request headers, cookies, query strings, bodies, or raw
  internal 5xx details. For `< 500` non-internal errors, `ErrorContext::message`
  carries the client-facing `Error::client_text()` (so an opt-in formatter
  echoing `ctx.message` on `403`/`404`/`422` exposes those client-facing
  strings); for `5xx` and `is_internal()` errors, it always substitutes the
  fixed generic `cascabel_flash::ErrorKind::explanation()`.
- **Validated `Content-Type` and preserved headers:** `FormattedError::new`
  accepts only valid, non-wildcard RFC 9110 media types with no control bytes
  (CR/LF injection is impossible); `FormattedError::json`, `plain_text`, and
  `html` are infallible convenience constructors. Returning `Some` replaces
  only `Content-Type` and body while preserving HTTP status, `Allow`,
  `WWW-Authenticate` (when present on the response), `Cache-Control`, `Vary`,
  security headers, `Strict-Transport-Security`, `X-Content-Type-Options: nosniff`,
  cookies, and `HEAD` semantics (empty body with matching `Content-Length`).
  If the formatted `Content-Type` essence is `text/html` on a non-HTML base
  error, the router ensures `Content-Security-Policy` (`HTML_CSP`),
  `Referrer-Policy: strict-origin-when-cross-origin`, and
  `X-Frame-Options: DENY` are present.
- **Scope:** covers classic router error responses (`404`, `405`, `400`, `401`,
  `403`, `413`, `415`, `421`, `422`, `429`, `500`, `503`, and other handler
  `Err(Error)` returns). Does **not** intercept `303` login redirects on guarded
  pages, RPC procedure error envelopes (`/_cascabel/rpc/*`), SSE/WebSocket
  in-band stream refusals (`denied`/`stale`), or unparsed wire-level rejections
  (`Response::from_error` before a `Request` exists).

### Event stream revocation ordering

Open SSE and WebSocket event streams do not re-run application `allow` hooks on
delivery, and neither `Cx::end_session` nor `Cx::revoke_sessions_of` ends open
streams automatically. Application code must explicitly call `Outbox::end_streams(...)` (optionally
scoped with `.on(&channel)`) in the write that removes membership, logs a
session out, or revokes sessions. Three typed targets are supported (with no
wildcard `of_principal(u64)`):

1. `EndStreams::of(StreamSubject::member(&allowed.tenant(), p))` —
   **account-scoped membership removal**: terminates only `(account, principal)`
   streams; preserves the same principal's streams in other accounts.
2. `EndStreams::of_session(session_id)` — **session-wide logout**: using the
   opaque monotonic `SessionId` captured from `Cx::session_id()` before calling
   `Cx::end_session()`, terminates every open stream created by that exact
   session across all accounts while preserving other independent sessions of
   the same principal and unrelated principals.
3. `EndStreams::of_revoked(&revoked)` — **explicit principal-wide epoch
   revocation**: using the opaque `RevokedSessions` receipt returned by
   `Cx::revoke_sessions_of_receipt(principal, new_epoch)` (or
   `Access::revoke_principal_sessions`), terminates only streams whose
   `SessionId` was actually revoked by `Access` across all accounts while
   preserving newer-epoch sessions and unrelated principals.

#### Important boundaries and membership-aware reconnects

- **Process-local `Hub` scope:** `Hub` and `Access::live` are process-local.
  Terminating streams with `Outbox::end_streams(...)` (or ending/revoking
  sessions) in one process does **not** terminate open streams held by another
  process's `Hub`. Cascabel does not provide cross-process stream revocation;
  multi-process deployments must coordinate stream termination or session
  revalidation out of band.
- **Explicit application calls:** `Outbox::end_streams(...)` must be called
  explicitly by the application write handler. Cascabel does not infer business
  membership removal from arbitrary changes to application state.
- **Separate duplex authority:** `Endpoint::Duplex` reserves hub capacity with
  an anonymous stream permit (`subject = None, session = None`). As a result,
  `Outbox::end_streams(...)` does **not** terminate duplex WebSocket sessions.
  Duplex applications enforce membership and session authority explicitly via
  `Notify::send` and their session handler logic (closing the session when
  authority ends).
- **Why `channel_for` alone cannot enforce membership after removal (`S-M4` and
  `W-M4`):** `channel_for` takes no `allow` closure and checks only the
  signed-in cookie session and static collection policy on the cached
  `Subject`. A removed-but-still-signed-in member is therefore still admitted
  on reconnect to a `channel_for` channel (documented limits `S-M4` and `W-M4`
  in `server/tests/stream_lifecycle/`). To deny removed members on reconnect,
  register the channel with `public_channel(&chan, allow)` and check live
  membership against application state inside `allow` (and register
  `session_check` when session epochs can also be revoked).

```rust
// Membership-aware event channel: live `allow` check on handshake + explicit
// `Outbox::end_streams` in the removing write (no logout required to deny reconnect).
fn team_events() -> Channel<i64> {
    Channel::new("team_events", codec::int("v", 0, 1_000_000))
}

fn allow_member(cx: &Cx, state: &App) -> Result<(), ProcError> {
    match cx.subject() {
        Some(subj) if state.is_member(subj.account(), subj.principal()) => Ok(()),
        _ => Err(ProcError::Forbidden),
    }
}

fn remove_member(
    cx: &Cx,
    state: &mut App,
    allowed: &Allowed,
    out: &mut Outbox,
) -> Result<Response, Error> {
    let removed_principal: u64 = query_u64(cx, "p")?;
    state.remove_member(allowed.tenant().account(), removed_principal);
    state.version += 1;
    if out.publish(&team_events(), &state.version).is_err() {
        return Err(Error::internal("publish"));
    }
    let target = EndStreams::of(StreamSubject::member(&allowed.tenant(), removed_principal));
    if out.end_streams(target).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text("removed"))
}

// Register the channel with `public_channel` so `allow_member` runs on every
// SSE/WS handshake (unlike `channel_for`, which checks only the static rule).
// Router::secure(access)
//     .post_for("/members/remove", Guard::new("team", "manage"), remove_member)
//     .public_channel(&team_events(), allow_member)
```

`SessionId` is an opaque, copyable, monotonically increasing identifier stored
on each live session (never exposing raw nonces or cookie bytes, never reused
after revocation or logout, and never client-selectable). `RevokedSessions`
keeps its session id list private so callers cannot forge ids or pass a
wildcard.

Handshakes and revoking writes are ordered by the router state lock without
holding locks across I/O:

- During `GET /_cascabel/events`, `Router::events` rechecks session liveness
  (`access.identify`, matching nonce and subject) and any registered
  `session_check` under `state.read()` immediately before calling channel
  `allow` hooks and registering the subscription in the `Hub`. A handshake that
  loses the race to a revoking write is refused in-band with `denied` (SSE
  `event: denied\ndata: 1`; WebSocket text `event: denied\ndata: 1` and close
  1008), with zero subscription created and no replayed frames.
- A committing write holding `state.write()` flushes its `Outbox` under the
  hub lock before releasing `state.write()`. Matching subscribers are removed
  *before* the write's events are sequenced and offered, freeing their
  `max_subscribers` slots immediately.
- Bytes already transmitted to a socket before the write commits cannot be
  recalled. Frames still queued for an ended stream are cleared and replaced
  with a single terminal `resync` carrying only the post-write `epoch.seq`
  cursor and `data: 1` (no private payload); the transport then closes the
  stream (SSE EOF, WebSocket close 1000) with no subsequent heartbeat or ping.
  By contrast, `Hub::unsubscribe` keeps already-queued deliveries and appends
  a terminal `hb` at the queue's safe cursor so a client can resume exactly.
- If a write handler returns `Err`, its `Outbox` is dropped unflushed so no
  stream is ended and no event is published. Note that `Cx::end_session` and
  `Cx::revoke_sessions_of` mutate the in-process session store immediately
  when called (not deferred to commit); for atomic logout with open streams,
  register the logout handler as a write route that holds `state.write()` and
  has an `Outbox` (`post_for`, `post_on`, `public_post_pub`, or
  `procedure_mut*`). Routes without an `Outbox` (`public_post`,
  `public_post_read`) revoke the cookie for future handshakes but do not end
  already-open streams (and `public_post_read` does not serialize with
  concurrent `state.read()` handshakes).

### Event stream backpressure, resync vs close, and frame limits

#### Resync vs Close contract

| Condition | Transport action | Stream stays open? |
|---|---|---|
| Hub queue overflow (`len >= queue_events` during `publish_all`) | Queued deliveries are cleared and collapsed into one `Delivery::Resync(cursor)`; `HubStats::lagged` increments | Yes — subsequent events resume live |
| Handshake missing cursor, wrong epoch, `since > head`, evicted from replay ring, or missed events `> queue_events` | First delivery is `Delivery::Resync(head)`; `HubStats::resyncs` increments | Yes |
| Slow consumer stalled in TCP writes beyond `write_timeout_ms` (reactor `stalled_since`, NOT reset on partial progress; or blocking `set_write_timeout`) | Connection closed (no close frame); `Subscription` dropped, freeing `max_subscribers` slot and fd | No (close) |
| WebSocket inbound frame exceeds stream's `max_client_frame` (default `4096` B) | Close `1009` (Message Too Big); input buffer cleared immediately on header parse | No (close) |
| WebSocket protocol error / invalid UTF-8 / malformed frame | Close `1002` / `1007` (from proved `cascabel_ws`) | No (close) |
| WebSocket client data message on `/_cascabel/events` (control frames only) | Close `1008` (Policy Violation) | No (close) |
| WebSocket client sends nothing, not even a pong, for `ws_idle_ms` (default 45 s). It is pinged when the server has sent nothing for `heartbeat_ms` (default 15 s), and also when the client has not been heard for `heartbeat_ms`, however busy the stream is | Close `1001` (Going Away) | No (close) |
| In-band handshake refusal (`stale` or `denied`) | SSE: `retry: 2000` + `event: stale\|denied` + EOF; WS: text `event: stale\|denied` + close `1008` | No (close) |
| `Outbox::end_streams` (revocation / logout / kick) | Removes subscriber immediately (frees slot), clears queued frames (even if full or lagged), emits single terminal `resync` at post-write `epoch.seq` (no private payload), then SSE EOF / WS close `1000` | No (close) |
| `Hub::unsubscribe(id)` | Removes subscriber immediately, preserves queued frames (even if full at `queue_events`), appends terminal `hb` at safe cursor, then SSE EOF / WS close `1000` | No (close) |

#### Bounded memory and slow-consumer isolation

- Each subscriber holds its own hub queue (`<= queue_events` live frames; on
  overflow, cleared to a single `Resync`, strictly O(1) resyncs; `unsubscribe`
  may append one terminal `Idle` after removing the subscriber from the hub).
- On the epoll reactor, each SSE/WS connection caps its outbound buffer at
  `SUB_OUT_CAP` (64 KiB; at most one extra frame overshoot before draining stops).
  When a WS stream hits `SUB_OUT_CAP`, `EPOLLIN` is removed and PONG replies stop
  until the buffer drains, preventing ping-flood buffer growth.
- `stalled_since` is recorded when `write()` first returns `WouldBlock` and
  cleared only on `FlushStatus::Drained` (partial write progress does **not**
  reset the deadline), so trickle readers are evicted within `write_timeout_ms`.
- Inbound WS reads are bounded to `max_client_frame + 14` bytes and `8` read
  turns per reactor event; headers are parsed immediately after each read so
  oversized frames are rejected with `1009` on the first chunk without buffering
  the payload. Bytes arriving during `Closing` / `CloseAfterDrain` are discarded
  into a stack scratch buffer rather than appended to `w.input`.
- Stream draining yields via `wake_fd` after `4` `SUB_OUT_CAP` flushes
  (`256 KiB`) per event-loop turn when more frames remain queued, preventing a
  fast noisy stream from starving other peers on the single-threaded reactor.

#### Fairness between channels and shared replay ring

- Live delivery queues are strictly **per-subscriber** (never shared across
  channels). A flood on one channel (even saturating a slow subscriber on that
  channel) cannot lag, drop, or starve live subscribers on other channels.
- The **replay ring** (`replay_events` / `replay_bytes`) is **shared** across
  all channels in the hub. A flood on a noisy channel exceeding the ring window
  evicts older entries from quiet channels too; a *reconnecting* quiet-channel
  subscriber with an evicted `since` cursor receives `Resync(head)` rather than
  partial replay (live quiet subscribers remain unaffected).

#### Distinct public vs private frame limits

- Defaults stay backward-compatible: `PushConfig::max_event_bytes` (`4096` B)
  for outbound event payloads (checked against both JSON and hex encodings), and
  `ws::MAX_CLIENT_MESSAGE` (`4096` B) for inbound WS frames on
  `/_cascabel/events`. (`duplex` routes retain their own separate
  `ws::MAX_CLIENT_MESSAGE` inbound cap and `max_event_bytes.min(65536)` reply
  cap.)
- To enforce distinct limits between public (`public_channel`) and private
  (`channel_for`) channels:
  - `.event_frame_limits(public_max_bytes, private_max_bytes)` on
    `RouterBuilder` / `SecureBuilder` sets separate outbound payload caps checked
    in `Outbox::push` via `Hub::event_limit_for(channel)`.
  - `.ws_client_frame_limits(public_max_bytes, private_max_bytes)` sets separate
    inbound WS client frame caps on `/_cascabel/events` (clamped by
    `ws::clamp_event_client_frame`, ceiling `65536` B) for both `reactor.rs` and
    blocking `ws.rs`. A stream subscribing to any `channel_for` channel uses the
    private cap; streams subscribing only to `public_channel` channels always use
    the public cap even if the request carries a session cookie.

### Graceful drain (`reactor::serve_until`, `serve_until_report`, and `sse::run`)

- `reactor::serve_until_report(listener, router, state, &stop)` observes `stop`
  within `TICK_MS` (`50 ms`) when idle (or immediately on the next wake/event),
  stops accepting immediately, closes the owned `TcpListener` so new TCP
  connects fail closed with `ECONNREFUSED`, discards held HTTP reads
  (`ReadingHead` / `ReadingBody`) and idle SSE streams (clean TCP EOF,
  subscriber dropped), sends WebSocket `1001 Going Away` on open event and
  duplex streams, and waits up to `WS_CLOSE_TIMEOUT_MS` (`1000 ms`) for
  `WritingClose`, `WsState::CloseAfterDrain`, `Duplex`, and `DuplexDrain` to
  finish.
- Returns `Ok(true)` when every connection drained cleanly before the deadline,
  or `Ok(false)` when the deadline expired with connections still open (and logs
  an explicit unclean-drain line to `stderr` before closing all remaining
  sockets and dropping subscriptions). `serve_until` delegates to
  `serve_until_report` for backward compatibility.
- On the blocking transport (`sse::run`, used by `runtime/dispatch`), the loop
  wakes on `min(heartbeat_remaining, sse::POLL_MS)` (`POLL_MS = 200 ms`) rather
  than blocking for the full `heartbeat_ms` (`15000 ms` default). On `Ok(0)`
  from `read()`, it sends a single WHATWG SSE comment probe (`:\n\n`) guarded by
  `peer_eof`: half-closed readers (`SHUT_WR`) continue receiving events while
  server-initiated `Shutdown::Both` fails with `BrokenPipe` (or `UnexpectedEof`
  on `TlsStream` after an ungraceful `Shutdown::Both`) and frees the thread and
  subscriber slot within `<= 200 ms`.
  Residual: because `sse::run` is generic over `Transport` (no raw fd for
  `poll()`), if a client *previously* sent `SHUT_WR` (or TLS `close_notify`) so
  `peer_eof` is already `true`, a later server `Shutdown::Both` on that
  already-half-closed stream is noticed on the next event or `heartbeat_ms`
  (matching `reactor.rs`).
- If an accepted worker callback outlives the drain deadline, the client does
  not receive a false `200 OK`; background work may still complete after drain
  returns, so treat timeouts/EOF as indeterminate outcomes.
- Known boundary outside `server/` (read-only `runtime/dispatch/src/listener.rs`):
  `serve_bounded_with_gate` does not call `shutdown(Shutdown::Both)` on held
  non-streaming reads until `conn.expires`
  (`limits.transport_timeout + limits.request_timeout`) or `limits.grace`,
  which causes an unclean `Ok(false)` drain if a partial-head or partial-body
  client holds its socket open past `limits.grace`.

### Private request paths and matched route template

Call `Router::public().omit_log_paths()` (or the same option on a secure
builder) when URL segments may contain sensitive data. Built-in summaries on
the listeners and in router internal-error logs then use `GET [redacted]` for a
GET, including unmatched `404` and `405` paths. This leaves routing, Host,
CSRF, Content-Type, negotiated errors, `Allow`, `Vary`, and opt-in
`error_formatter` behavior (including `ErrorContext::path`) unchanged. The
default keeps the method and query-free path. The standalone
`format_request_log` helper has no router policy. Keep application log
messages and internal error details free of private values.

Inside a matched handler or layout, `cx.route()` returns `Option<&str>` with
the registered route pattern template (for example `Some("/items/{id}")`),
without raw path segments, query text, or identifiers. It returns `None` for
hand-built `Cx` values and is never populated for unmatched paths (`404`/`405`).

### How a connection ends

Every HTTP reply ends its connection. After the last byte the server shuts
down its write side, so the client sees the end of the reply at once. It then
reads and discards what the client still sends, and closes when the client
closes. It does not close at once, because the kernel answers bytes for a
closed socket with a reset, and a reset can destroy a reply that the client
has not read, such as the `413` for a large upload (RFC 9112 section 9.6).
Requests behind such a reply are discarded, never run.

The limits are constants in `server/src/closing.rs`: 10 seconds in all and 2
seconds without input, and after a stop 1 second in all and 0.1 seconds
without input. There is no limit of bytes. Beyond the limits the server
closes, and a client that still sends can lose the reply as described.

- It holds for `serve`, `serve_with`, `serve_https`, both HTTP pools and the
  ends of event streams. In the reactor a stop also sends the WebSocket close
  `1001` this way, but drops open server-sent event streams at once.
- It does not change a duplex session, a close that a WebSocket client asked
  for in the reactor, or the runtime dispatch listener.
- A client that has its reply but neither closes nor sends holds its connection
  for 2 more seconds: on a pool a worker, on `serve_with` a thread. With 4
  workers, 200 such clients keep a pool busy for 100 seconds, and other clients
  wait. A proxy in front that closes after the reply avoids this.
- Your own `Transport` keeps the old behaviour, closing at once, until it
  implements `Transport::end_reply`.

`python3 server/scripts/close_after_reply.py "$OUT/server_check"` tests this
on Linux.

### Bounded HTTP workers

For plain HTTP handlers that wait on storage, call
`cascabel::server::serve_http_until(listener, router, state, workers, &stop)`.
Choose 1–64 workers and pass an initially false `AtomicBool`. Each worker
serves one request at a time. The dispatcher waits for capacity before
accepting, leaving excess connections in the kernel backlog. A slow
client can occupy a slot. Reading a request and writing the final response
each have a ten-second socket budget, including partial progress. Then the
worker reads on until the client closes ("How a connection ends"). Bound
database and other callback waits separately. A state write lock can
still serialize handlers across all workers.

Set the flag to true to stop. The dispatcher checks at least every 50 ms
while waiting for an idle worker or socket readiness, subject to scheduling.
After observing stop it drops the listener and joins admitted work. Pending
connections in the backlog may be reset. A lost reply can be ambiguous.
The flag cannot interrupt a running callback. Because `serve_http_until`
has no grace parameter or read-wake descriptor, an idle or partially-read
socket can hold shutdown open until the 10-second `READ_TIMEOUT_SECONDS`
budget expires (answering `408 Request Timeout`). A socket that has its reply
is read on for at most one more second, or 0.1 seconds without input.

For bounded shutdown with an explicit drain verdict, call the additive
`cascabel::server::serve_http_until_report(listener, router, state, workers, &stop, grace)`
which returns `io::Result<HttpPoolShutdown>` (`drained`, `active_at_stop`,
`unfinished_at_deadline`, `cancelled_idle`, `elapsed_ms`). It drops the
listener immediately on observing `stop`, wakes workers blocked on idle or
partially-read sockets via `eventfd` so they close cleanly with EOF (no
spurious `408`, no 10-second hang, no external wake client), gives active
in-flight handlers up to `grace` to finish, cancels writes when `grace`
expires, and avoids blocking past `grace` on unfinished handler threads
(detached workers clean up their sockets and exit autonomously once their
handlers return). `drained` is `true` iff `unfinished_at_deadline == 0`
and `cancelled_idle == 0`. A socket that has its whole reply and is only read
on counts in `active_at_stop`, not in `unfinished_at_deadline`; it is closed
after 0.1 seconds without input, after one second or when `grace` expires. For `grace == Duration::ZERO`, a quiet server
returns `drained: true` while a server with idle or active sockets returns
`drained: false` and rebinds immediately.

Note on stop-time non-200 classification across servers:
- `serve_http_until`: idle/half-sent socket at stop waits ~10 s and sends `408 Request Timeout`.
- `serve_http_until_report`: idle/half-sent socket at stop wakes immediately and closes with EOF (`cancelled_idle >= 1`, `drained == false`).
- `reactor::serve_until_report`: idle/half-sent HTTP read closes immediately with EOF (`drained == true`); fixed 1 s grace for WebSocket closes, and for sockets that have their reply and are only read on (`drained == true`).
- `runtime/dispatch::listener::serve` / `serve_bounded`: calls `dispatch.close()` immediately on stop while already-accepted connection threads may still be reading requests; those threads receive `503 Service Unavailable` from `Dispatch::submit` when `q.closing` is already true.

Use this listener for ordinary HTTP only, with TLS terminated separately
when required. Streaming and duplex responses receive 501. The epoll
reactor remains the listener for duplex. When you need per-peer connection
caps, aggregate request-byte budgets, TLS wrapping, streaming support, or
`RequestGate` admission control, prefer `runtime/dispatch::serve_bounded`
(or `serve_bounded_with_gate`). Run the real socket regression with
`python3 server/scripts/http_pool.py "$OUT/server_check"` on Linux.
