# Ending open streams by subject: smallest typed operation (proposal)

Status: **implemented, with the differences below** (push.rs; the router records the subject
at the handshake and the reactor, `sse::run` and `ws::run` close finished streams). The former
gap cases (`*-M1`, `*-M2`, `*-V1`, `*-U2`, `H-U2`) are guarantees in `cases.json`. The text
after this block is the original proposal, kept for its race analysis.

As built:

```rust
// push.rs
pub struct StreamSubject { account: u64, principal: u64 }   // private fields
impl StreamSubject {
    pub fn of(subject: &cascabel_authz::Subject) -> StreamSubject;              // verified session
    pub fn member(tenant: &cascabel_authz::Tenant, principal: u64) -> StreamSubject; // policy-decided account
}
pub struct EndStreams { .. }
impl EndStreams {
    pub fn of(subject: StreamSubject) -> EndStreams;
    pub fn on<T>(self, chan: &Channel<T>) -> EndStreams;
}
impl Outbox { pub fn end_streams(&mut self, target: EndStreams) -> Result<(), ProcError>; }
impl Subscription { pub fn is_ended(&self) -> bool; pub fn is_finished(&self) -> bool; }
impl Hub {
    pub fn subscribe_for(&self, channels: &[usize], since: Option<Cursor>, fmt: EventFormat,
                         subject: &cascabel_authz::Subject) -> Option<Subscription>;
    pub fn ended_streams(&self) -> u64;
}
```

| Proposal | As built | Why |
|---|---|---|
| `EndStreams::of_principal(u64)` | `EndStreams::of(StreamSubject)`; a subject is (account, principal), built only from a verified `Subject` or a `Tenant` | No global identity assumption: a principal number is matched only within its account (`*-M8`). The account comes from a policy decision, as for `publish_to`. |
| `unsubscribe`/`Drop`: clear, final `Resync` | `Hub::unsubscribe`: keep what is queued, final `Idle` (hb) at the queue's safe cursor, ended. `Drop`: removes only (the `Subscription` is gone). | Unsubscribe is not an authorisation change: the client can resume exactly (`*-U3`) instead of refetching. |
| `end_streams`: clear, final `Resync(head)`, ended | Same | Nothing queued before the write is delivered after it. |
| Session nonce re-check under the read lock | Done in `router.rs` (`Router::events` rechecks `access.identify` and `session_check` under `state.read()`) | Closes handshake-vs-revoke race with zero I/O under lock. For atomic logout, the logout route must hold `state.write()` and call both `Cx::end_session` and `Outbox::end_streams`; `end_session` / `revoke_sessions_of` mutate `access.live` immediately rather than on commit, whereas `end_streams` rolls back on `Err`. |

Ended streams' `max_subscribers` slots are free when the write's flush returns (`*-M7`,
`H-C1`); the socket is closed by the reactor right after (SSE EOF, WebSocket close 1000).

## What is missing today

| Observed (this suite) | Documented? |
|---|---|
| A write that removes a member, or `Cx::revoke_sessions_of`, leaves that principal's open SSE and WebSocket streams delivering (`*-M1`, `*-M2`, `*-V1`). | Yes, implicitly: the session, the guard and `allow` run at the handshake only (DESIGN-SERVER-CALLS.md §5.3, docs/access-control.md §3). |
| The only way to stop an open stream is `Hub::unsubscribe(id)`, and no API gives an app the id of a socket's stream. The harness has to infer it (hub ids start at 1). | No. |
| After `Hub::unsubscribe(id)` delivery stops, but the transport keeps sending `hb` at a frozen cursor (and, on WebSocket, pings), so a client that answers pongs is held open forever and never learns its stream ended (`*-U2`, `H-U2`). | No. |

## Requirements (from the task)

1. **Typed, by subject.** The target is the verified subject the hub already learned at the
   handshake. No subscription id, raw or inferred, appears in the API. No app-specific term
   (seat, table, game) enters the framework.
2. **No app logic.** The framework does not decide who may stay. It ends streams; the
   reconnect runs the app's existing `allow` / guard / session check, which admits or refuses.
3. **Scoped delivery.** Only the matching subject's streams are affected; every other
   listener sees exactly what it would have seen (`*-M5`, `*-V4` stay true).
4. **Bounded fan-out.** Constant per-call cost bounded by existing caps; no IO under a lock.
5. **Defined race semantics** with publishes in the same write, concurrent handshakes,
   reconnects and failed writes.

## The operation

```rust
// push.rs (new, public)
/// Which open streams to end. Built only from verified identity or a typed channel.
pub struct EndStreams { principal: u64, channel: Option<usize /* resolved index */> }

impl EndStreams {
    /// Every open stream whose handshake verified a session of `principal`.
    /// `principal` is the same `u64` the app already passes to `Cx::revoke_sessions_of`
    /// and reads from `Subject::principal()`; it is the app's own user id, not a stream id.
    pub fn of_principal(principal: u64) -> EndStreams;
    /// Narrow to one registered channel (name + hash, as `Outbox::publish`).
    pub fn on<T>(self, chan: &Channel<T>) -> EndStreams;
}

impl Outbox {
    /// Ends the matching open streams when this write commits (the same flush as its
    /// events). Counts against MAX_PENDING with the events. `Internal` if `on` names a
    /// channel this router does not have.
    pub fn end_streams(&mut self, target: EndStreams) -> Result<(), ProcError>;
}
```

Hub side (all under the hub lock the flush already takes):

- `Subscriber` gains `principal: Option<u64>`, set in `subscribe_*_under` from
  `Cx::subject()` (the router already has it at the handshake). Streams opened without a
  verified session (`public_channel`, anonymous) get `None` and are never matched: an
  anonymous stream cannot be ended by subject, by construction.
- `QueueState` gains `ended: bool`. `Subscription::is_ended()` reads it. No new `Delivery`
  variant, so `match` over `Delivery` in existing code keeps compiling.
- The flush, in one hub-lock section: (1) remove every subscriber matching any pending
  `EndStreams` from the hub's list; (2) sequence and offer this write's events to the
  remaining subscribers (unchanged code); (3) for each removed subscriber: clear its queue,
  push `Resync(E.head)` (head after step 2), set `ended`, notify.
- `Hub::unsubscribe(id)` and `Drop` do step 3 as well (final `Resync` at the subscriber's
  `safe` cursor, `ended = true`). This closes `*-U2` / `H-U2` with no new API.
- Transports: after writing a delivery, if the queue is empty and `is_ended()`, end the
  stream: SSE finishes the response (EOF); WebSocket sends close **1000**. The reactor
  (`reactor.rs`) and `sse::run` / `ws::run` each gain that one check. A transport never
  sends `hb` or ping for an ended subscription.

The client runtime already treats `resync` as "refetch what you show" and reconnects after a
close with `since=last`, so nothing changes in `runtime.js`.

## Race semantics

| Situation | Result |
|---|---|
| Events and `end_streams` in the same write | Ended streams receive **none** of this write's events (removed before they are offered) and exactly one final `resync` at the head after the write. Every other matching-channel listener receives the events. |
| Frames from earlier writes still queued for an ended stream | Dropped (queue cleared); the final `resync` covers them. Nothing a stream was authorised for is lost silently: the client refetches. |
| Write returns `Err` | The `Outbox` is not flushed, as for events: no stream ends. |
| Handshake concurrent with the write | Handshakes subscribe under the state **read** lock; writes flush under the **write** lock (decision 5). A handshake that finished before the write is ended by it; one that runs after sees the post-write state in `allow`. **One addition is required for sessions:** the handshake must re-check that its session nonce is still live, under the read lock, just before subscribing (today it is checked earlier, without the state lock). Without it, a revocation that lands between the session check and the subscribe leaves a stream open. |
| Revocation outside a write (e.g. `revoke_sessions_of` from a read handler, or another process) | Not ordered with handshakes and not covered: `end_streams` exists only on `Outbox`. Other worker processes keep their streams until reconnect, where `session_check` refuses them (same scope as `revoke_sessions_of`, which only reaches this process). |
| Same principal named twice, or a principal with no open stream | Idempotent; no effect. |
| Lagged subscriber (queue full) | `end` overrides lag: queue cleared, final `resync`, ended. |
| Reconnect after the close | Ordinary handshake. Refused (`denied`) if the session or `allow` refuses; otherwise `resync` and live events (`*-M6`). |

## Bounds

- Per write: at most `MAX_PENDING` (64) entries in the `Outbox`, events and ends together.
- Per flush: one pass over at most `max_subscribers` (256) subscribers per end entry, under
  the hub lock already held for the publish; each match costs one queue lock, a clear and one
  push. No allocation proportional to anything but matches; no IO under any lock (closing is
  done by the transport thread / reactor, which already owns the socket).
- Memory: one `Option<u64>` per subscriber and one `bool` per queue.

## What stays with the app

Deciding *that* a principal's streams should end (a kick, a role change, a revocation) and
calling `out.end_streams(EndStreams::of_principal(user))` in the same write as the state
change, e.g. right after `cx.revoke_sessions_of(user, epoch)` or after removing a membership
row. Whether the member is re-admitted stays in the app's `allow` / guard. The framework never
learns what a seat or a table is.

## Acceptance (generic; becomes the gap cases flipping to XPASS)

One router, channels A (`channel_for`) and B (`public_channel` with an `allow` that reads app
state), principals X and Y, each with an open SSE and an open WebSocket stream on A and B.

1. A write publishes e1 and calls `end_streams(EndStreams::of_principal(Y))`:
   X's four streams receive exactly `[e1]`; Y's four receive `resync E.h1` and then end
   (SSE EOF, WebSocket close 1000), with no `hb` or ping afterwards; `stats().subscribers`
   drops by 4.
2. The same write returning `Err` changes nothing.
3. `.on(&B)` ends only Y's B streams.
4. Y reconnects: `denied` with zero frames if `allow`/session refuses, else `resync` + live.
5. After `Hub::unsubscribe(id)` the stream ends within one heartbeat (closes `*-U2`, `H-U2`).
6. A handshake racing a revoking write either is ended by it or is refused (needs the nonce
   re-check above); run with 8 threads opening streams while another thread revokes.

When implemented: change the harness's `/kick` and `/revoke` routes (probe.rs) to call
`out.end_streams(...)`, flip the affected cases in `cases.json` from `gap` to `guarantee`, and
cite the new documentation as their `source`.

## Alternatives considered and rejected

- **Return the subscription id to the app** (e.g. from a handshake hook) so it can call
  `Hub::unsubscribe`: makes every app keep a principal→ids map, races with reconnects, and
  is exactly the id the task says not to infer. Rejected.
- **Re-run `allow` on every delivery**: app logic inside the fan-out, unbounded cost under the
  hub lock, and `allow` reads `&S` which the hub does not hold. Rejected.
- **End streams automatically inside `revoke_sessions_of`**: convenient, but couples sessions to
  the hub and does not cover membership changes. Can be added later as sugar over `end_streams`.
- **A new `Delivery::End` variant**: breaks exhaustive matches in user code; the `ended` flag
  does not.
