# cascabel (server): typed procedures and server push

This README covers what the `cascabel` lane added for DESIGN-SERVER-CALLS.md (§5, §6, §10, §11). The older framework is described in `../README.md` and `RATTLE-COMPILE.md`, which are unchanged.

**Status:** the runs described below used real Rattle in unproved mode. The server is Rust dialect. The recorded verified build of `//server:cascabel` proves memory safety only ([docs/guarantees.md](../docs/guarantees.md)): not behaviour, termination or absence of panics. The crate has no `requires`/`ensures`. The invariants below are written as prose and have not been checked by anything except the tests listed.

## What was added

| File | Contents |
|---|---|
| `src/proc.rs` | `Codec<T>` (hand-written `Clone`), `codec::{unit, record, int, text, shape}`, `Issue`, `ProcError`, `Procedure` / `ReadProc` / `WriteProc`, `ProcReadFn` / `ProcWriteFn`, `record_from_json` (§5.1 step 5), `proc_response` (§5.2). Also `err_reply`, `invalid_reply`, `json_reply`, `wire_issues`, `SIG_HEADER`, `MAX_ISSUES`. |
| `src/push.rs` | `Channel<T>`, `Outbox::{publish, len}`, `PushConfig` / `default_push_config`, `Cursor::{parse, text}` (delegated to proved `cascabel_concurrency`), `Hub::{new, cursor, publish_all, subscribe, stats, unsubscribe}` with `Level0..3` lock tokens and `eventfd` reactor wakeup, `Subscription::{next, try_next, poll_or_idle}` with `impl Drop`, `Delivery`, `HubStats`. |
| `src/sse.rs` | `EventStream`, `frame`, `run` (for direct unit tests), plus `refusal`, `delivery_bytes`, `RETRY`. |
| `src/router.rs` | `procedure`, `procedure_mut`, `channel`, `post_pub`, `push_config`; `Router::{procedures, channels, hub, handle_linear}`; the nine dispatch steps of §5.1 with `Level0..1` tokens; the `GET /_cascabel/events` handshake. |
| `src/http.rs` | **Changed:** `Response.stream: Option<Arc<EventStream>>`, `Response::stream_head()`, `Response::static_bytes_cached`, `Response::cache_control`. Reason phrases added for 409 and 503. |
| `src/cx.rs` | `Cx::event_cursor()`, which is `"0.0"` on a hand-built `Cx`. The router sets it under the handler's lock for `Page`, `Read`, `Write`, `post_pub`, both procedure kinds and the events handshake. |
| `src/server.rs` | `serve` delegates to `crate::reactor::run`; `start` selects `serve_supervised` when `CASCABEL_SUPERVISE=1` (under `--feature cascabel/supervise`, linked with `--image`). |
| `src/reactor.rs` | Non-blocking Linux `epoll` reactor (`ReadingHead` -> `ReadingBody` -> `WritingClose` -> `ReadOn` / `Sse` / `Ws`), `eventfd` wakeup from `Hub`, linear `ReplyToken` request dispatch, zero thread-per-connection or thread-per-subscriber. |
| `src/closing.rs` | The end of a connection: the limits within which the reactor, `serve_with` and the HTTP pools read on after a reply. |
| `src/tests_calls.rs` | The new checks (137) and the demo app (`demo_router`) used by the live test. |
| `check/main.rs` | The `server_check` binary: `--self-check`, `--hub-threads`, `--serve PORT [HB_MS] [MAX_SUBS]`, `--serve-boom PORT`, `--closing KIND`, `--duplicate-proc`, `--duplicate-chan`. |
| `check-with-rattle.sh` | This lane's real-Rattle check. Its last line is `server check: all passed`. |
| `scripts/build-supervised.sh` | Builds `server_boom` (`--feature cascabel/supervise`) via `imports` + `cc` + `link --unproved --image`. |
| `scripts/load_test.js` | HTTP throughput (32 concurrent, 6,400 reqs), 100-subscriber WebSocket fan-out (`Threads=1`), and `--serve-boom` fault-isolation test. |
| `scripts/close_after_reply.py` | Clients that still send while the reply arrives, on every entry point (`server_check --closing KIND`), and over TLS. |
| `scripts/live-with-rattle.sh` | The live test: curl `-N`, Node `sse_client.js`, and `runtime_against_server.js`. |
| `scripts/smoke-with-rattle.sh` | **Changed:** it accepts `HELLO=path` to skip the root `build.sh` (see "Integration" below). |
| `stub/client_expr/` | (Removed at integration, with the `CLIENT_EXPR=stub` option: the script always builds the real `client_expr`.) |
| `BUILD.bazel` | The `cascabel` target now depends on `//client/expr:client_expr`. |

## How to run

```
OUT=$CASCABEL_SCRATCH/features/cascabelserver/check RATTLE_FLAGS="--threads 8" ./server/check-with-rattle.sh
LIVE=0 ...                                                                           # no sockets
```

Each `rattle build --unproved` builds every crate from source in the order core, std, `cascabel_core`, `cascabel_json`, `client_expr`, `cascabel`. Live tests use ports 4711 and 4712 by default. Every server and curl they start is stopped by PID.

## Wave 4: Epoll Reactor, `cascabel_concurrency` Wiring, and Load Test (2026-12-18)

Measured on `x86_64` Linux (32 logical CPUs, AMD Ryzen 9 9955HX 16-Core Processor):

```
OUT=$CASCABEL_SCRATCH/server-reactor/out ./build.sh server_check
OUT=$CASCABEL_SCRATCH/server-reactor/out ./server/scripts/build-supervised.sh
node server/scripts/load_test.js \
  $CASCABEL_SCRATCH/server-reactor/out/server_check \
  $CASCABEL_SCRATCH/server-reactor/out/server_boom 4793 4794
```

Output:
- `server pid ... idle: Threads=1, VmRSS=1120 kB`
- `HTTP GET (32 concurrent, 6400 reqs): 18365 req/s, p50=1.45ms, p95=3.73ms, p99=4.61ms, errors=0, Threads=1, VmRSS=1172 kB`
- `100 WebSocket subscribers open: Threads=1, VmRSS=1292 kB`
- `WS fan-out (100 subs x 10 events = 1000 deliveries): 27.74ms, identical order verified, Threads=1`
- `fault isolation round 1: GET /boom reset -> GET /ok 200 in 0.91ms`
- `fault isolation round 2: GET /boom reset -> GET /ok 200 in 0.68ms`

## What ran (2026-12-18, `$RATTLE_CHECKOUT/build/rattle`, unproved)

The whole script passed twice: once against the **real** `client_expr` (the other lane's `wire.rt` as it was on disk at the time) and once against the **stub**. Every output line below is real:

```
self-check: all passed (existing framework checks + 137 procedure/push checks)
hub-threads: 1600 save_lap calls from 8 threads, events 1..1600 seen in commit order by a concurrent reader; 4000 hub events from 8 threads in one gap-free order, per-thread order kept
server_check --duplicate-proc: panicked as required (duplicate route POST /_cascabel/rpc/save_lap)
server_check --duplicate-chan: panicked as required (duplicate channel laps)
self-check: all passed                      (hello, unchanged)
live: curl -N got retry, resync E.0, c-laps E.1..3 with counts 1..3, 2 heartbeats at E.3
live: Last-Event-ID E.1 replayed E.2 and E.3, then hb
live: stale and denied (in-band, closed by the server), cross-origin stream 403
live: 409 stale, 422, 403 (handler and origin), 500 internal (message logged only), 415
live: 4 streams held, 5th 503; dead clients freed within two heartbeats
sse_client: resync at E.3, 409 stale, 422 too_small, call -> count 4, event c-laps id E.4 data {"count":4}
runtime_against_server: 16/16 checks passed (runtime.js _call and _push over es_shim against the Rattle-built server)
smoke: all passed                           (the existing hello smoke test, 25+ checks)
server check: all passed
```

- **Negative control:** a scratch copy with two expected strings changed (the hash and the `conflict` body) printed both `FAILED:` lines and exited 1.
- **Hash vector:** `Procedure::write("save_lap", …).sig().hash()` is `7144cc62abb20877`, and the `laps` channel is `975604f5868c7ef3`. Both are asserted in `--self-check`.
- **The §5.1/§5.2 rows** are all checked through `router.handle`:
  - 405, 403 for reads and writes, origin checked before the signature, 409 `stale`;
  - 415, then 400 for malformed JSON, duplicate keys, depth 4, invalid UTF-8 and more than 262144 bytes;
  - 422 for every wire code, issues in shape order, a non-object, fractions and exponents, values beyond i64, and `dec` returning `None` (giving `malformed`);
  - every `ProcError` body, issues capped at 64;
  - an `Err` that published first leaves the hub head unchanged;
  - a result that does not conform gives 500, with the write and its event standing.
- **Hub checks:** replay at the oldest-retained edge and one past it, more missed events than the queue holds, another epoch, a cursor ahead of the head, at the head, the per-channel filter, lag then clear then resync then live, capacity, the ring byte cap, heartbeat cursors on a quiet channel, unsubscribe on drop and by id, and the `Outbox` limits (wrong hash, non-conforming value, `max_event_bytes`, 64 pending).
- **The runtime lane's `examples/stopwatch`**, built in scratch against this crate with the real `client_expr` / `client_js` / `client_runtime`, passed its own `--self-check` with 79 checks. This was not part of this lane's script.

## Deviations from DESIGN-SERVER-CALLS.md

1. **Type-erased procedure.** The stored closure is `Box<dyn Fn(&mut Cx, &Record, &RwLock<S>, &Arc<Hub>) -> Response + Send + Sync>`, not `Fn(&Cx, &S, &Record) -> Result<Record, ProcError>`. Two reasons: §5.1 orders `dec` (step 6) before the lock (step 7), and a result that fails to encode must give 500 *after* the flush. So the closure runs steps 6–9 through two generic functions, `run_read` and `run_write`. The public method names and signatures are as designed. `dyn Fn` with reference arguments compiled under Rattle.
2. **Heartbeat id.** It is the subscriber's *safe* cursor, not the hub head read after the queue lock is dropped. The hub raises every queue's `safe` to the head at the end of each `publish_all`, and `Idle` is returned only when that queue is empty. Reading the head instead could send `hb E.H` while a frame with id ≤ H was still queued. If the connection then dropped, a reconnect would skip that frame. Quiet channels still move forward, as required.
3. **Lag resync id** is the sequence number of the event that overflowed the queue.
4. **Refusals** are `retry: 2000\n\n` followed by `event: stale|denied\ndata: 1\n\n`. They carry no id, so they never move a cursor.
5. **Small choices the design left open:**
   - zero `ch` gives 400, and so does a 17th `ch`;
   - a `ch` without a hash is `stale`;
   - a cursor that cannot be parsed counts as no cursor, so a resync is sent;
   - a non-object argument gives one base issue `["","wrong_type","wrong_type"]`;
   - unknown keys are reported first, then fields in shape order. Type issues stop the bounds check, so `Record::new` runs only on well-typed values;
   - `max_event_bytes` limits the `record_json` data, not the whole frame.
6. **Dead clients.** A client that closes its socket (or calls `shutdown(SHUT_RDWR)`) sends a FIN. The reactor watches `EPOLLRDHUP` and not `EPOLLIN`, so the stream does not spin. On the first FIN it writes one SSE comment (`:\n\n`) when nothing else is queued. A closed peer answers with a reset, and the slot is freed within about one round trip. A client that only half-closed (`shutdown(SHUT_WR)`) ignores the comment and keeps its stream. A client that half-closed earlier and then closes sends no second FIN. It is noticed when the next published frame or heartbeat draws a reset. A client that only calls `shutdown(SHUT_RD)` sends no FIN and is likewise noticed only on the next write or heartbeat. The live test still allows two heartbeats for killed clients. The design said "within one heartbeat".
7. **A `Hub` always exists**, even with no channels, so `hub()` and `Cx::event_cursor` work everywhere. Without channels there is no events route (404).
8. **Extras, all additive:**
   - `Hub::{epoch, config, channels, channel_index, unsubscribe}`
   - `Subscription::{id, queued}`
   - `Channel::codec`
   - `AllowFn`, `PubWriteFn`, `MAX_STREAM_CHANNELS`, `MAX_PENDING`
   - the `proc` and `sse` helpers named above
   - `pub use client_expr` from `lib.rs`.
9. **Nothing from the cut list was cut.** `post_pub`, `HubStats` and the ring byte cap are all built.

## Integration notes (files this lane may not edit)

- **Root `build.sh`:** done at integration (`client_expr` before `cascabel`, which lists it as a dependency).
- **`check-with-rustc.sh` (proxy):** not run by this lane. It will need the same crate-order change.
- **The stub:** deleted at integration.

## Invariants (prose only, unchecked)

- **Lock order** is state lock, then hub lock, then one queue lock. Only `publish_all` takes queue locks while it holds the hub lock. `Subscription::next` holds only its own queue lock. `Drop` takes the hub lock while holding no other lock. No socket IO happens under any of these locks: `sse::run` writes after `next` returns.
- **Sequence numbers** are consecutive across all channels. Every event in the ring has `seq ≤ head`. The ring is ordered by `seq` and holds at most `replay_events` events and at most `replay_bytes` bytes.
- **Replay is exact.** For a cursor `E.S` handed out under the state lock, `subscribe` either replays exactly the retained events with `seq > S` on the subscribed channels, or begins with a resync. This relies on events being sequenced under the state write lock (decision 5).
- **Panics:** no `unwrap` or indexing on request-derived data in `proc.rs`, `push.rs`, `sse.rs` or the router's new code. Slicing is done only at byte offsets returned by `find` of an ASCII byte.
- **Overflow:** `c.seq + 1` is reached only when `c.seq < head`.
