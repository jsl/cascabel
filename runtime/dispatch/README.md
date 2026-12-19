# Bounded dispatch

This opt-in adapter moves synchronous `Router::handle` work off the transport
thread. It does not replace the existing TCP reactor or TLS accept loop.
[The combined fixture](tests/combined.rs) links the secure builder, runs a
protected POST and discards its first response before retrying.

- Create a pool per application with `Dispatch::new(router, state, workers,
  capacity, wake)`. Use a nonblocking wake callback to notify the transport.
  The callback can run concurrently. Keep sockets, connection generation IDs,
  HEAD handling, stream upgrades and output buffers on the transport side.
- `submit` returns immediately without waiting for queue space. Use a unique
  request ID and an absolute monotonic deadline. Capacity counts requests,
  including queued, running and completed work awaiting collection. Full or
  closed returns 503. Already expired returns 504. Enforce byte limits before
  submission and apply separate socket buffer and connection limits.
- Match `Poll::Done` or `Poll::Waiting`. The latter carries a linear handle.
  Poll it on wake and at its deadline, or consume it with `disconnect` on
  connection loss. A disconnect yields a local receipt with status 499 and no
  response. Never write it to a socket. Wakes may be coalesced. A deadline
  remains the transport's responsibility even if all workers are busy.
- If a deadline or disconnect wins before dispatch, the handler is skipped.
  An abandoned queue entry keeps its slot until a worker dequeues it. A
  started handler may still commit. Discarding its response does not free its
  capacity until it finishes. Retry uncertain writes with the same scoped
  command key. A receipt records a local decision, never peer delivery.
- `close` stops admission. Continue polling or retiring accepted handles.
  `drain(deadline)` waits for capacity to return and reports whether the pool
  drained in time. Call it outside the polling loop. It does not interrupt
  running work. Dropping the pool closes admission and detaches workers.
  A hung handler or process abort still requires external supervision.

The router retains the application's shared state lock. Concurrent readers can
progress while another read waits. A write holding that lock can delay other
handlers. Keep process liveness and socket heartbeats independent of this lock.
The pool does not promise strict write ordering across several workers.

Run `runtime/dispatch/check-with-rattle.sh` and verify
`//runtime/dispatch:cascabel_dispatch`. Two broken examples must fail because
the pending token cannot be discarded or consumed twice. The worker suite
covers overload, queued and running timeouts, disconnects, wakeups, read
progress and shutdown. Timing and runtime behavior are tested. The linear
obligation comes from the type system.

When the link and command packages are installed, also run
`runtime/dispatch/check-integrated.sh`. This uses an in-process fixture session
and the memory backend. No listener or real account is used.

## Bounded HTTP and TLS listeners

Use `listener::serve` with a bound TCP listener, router, state, explicit
`Limits`, a shared shutdown flag, a transport wrapper and a peer hook.
Pass `Some` for plaintext or a closure around `cascabel_tls::accept` for TLS.
Use the peer hook to attach the accepted address when integrating peer-aware
servers. See `tests/listener.rs` for both configurations. The legacy epoll
and wrapped listener entry points retain their existing behavior.

The accept loop caps connection threads and concurrent wrapping before spawn.
One duplicate descriptor per connection permits deadline shutdown without
targeting a recycled descriptor. One socket serves one request. A peer write
shutdown counts as disconnect. A waiting connection wakes when its worker
publishes the reply, checks for disconnect at least every 1 ms, and shuts down
its write side once the reply is written. An idle accept loop still sleeps
1 ms between attempts, so a new connection can wait up to 1 ms to be accepted.
Workers enforce the reply limit before queueing a completed response. The
bound applies per ordinary reply, including headers, after the handler returns.
Handler allocations and streaming frames have
separate budgets. Stream admission is limited independently. Size the
connection cap for idle streams, handshakes and ordinary requests together.

Transport timeout plus request timeout bounds non-streaming connection life.
On shutdown set the stop flag (for example from the deployment coordinator).
Admission closes, streams are shut down and accepted work drains up to grace.
A false result requires process-level supervision. A running write can still
commit. Process health checks that must survive a held application write lock
belong outside the router.

Run `runtime/dispatch/check-listeners.sh` on Linux. The loopback fixture uses
a single-key file journal solely to check retry after a timed-out reply and
process restart. Run `check-integrated.sh` and the command suite separately
for the scoped database path. The listener suite uses temporary TLS credentials.
It runs over TCP and TLS, each with and without a gate, bounds reply and close
wakeups, and checks admission at capacity with the server on one CPU. Set
`DISPATCH_TEST_PORTS=A-B` to keep it on assigned loopback ports.
