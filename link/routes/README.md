# Link declared destinations before serving

`Links::link` consumes the secure builder and checks its registration table against
references declared with `page`, `form`, `procedure` and `channel`. Each reference
names its source and expected rule (including `public`). A successful `Linked<S>`
owns the exact router that passed. Use `router()` for dispatch or `into_router()`
to serve. See [the application fixture](tests/main.rs).

The linker compares pattern strings exactly, including parameter names.
It rejects same-method patterns sharing even one possible path, independent of
registration order. The final catch-all matches at least one segment. Channels
reserve the events endpoint. Procedure and channel references use Cascabel's
existing wire signature hashes. Issues follow registration and reference order.
Existing builder checks still run, including policy resolution. Malformed patterns
and exact duplicate routes can already panic at registration, before linking.

This opt-in check covers declared references. Arbitrary links created elsewhere,
parameter parser semantics, dynamic record existence and permissions at request
time remain outside it. The registration table cannot distinguish a read-only
POST from a write POST. The check covers the method and policy label.

Run `link/routes/check-with-rattle.sh` and verify `//link/routes:cascabel_routes`
and `//link/routes/web:cascabel_link` with verify.sh. The pure checker proves
termination and bounds plus the length, segment compatibility and reference
decision contracts. Pattern interning, overlap semantics and router integration
are tested. The web target needs a working verified server build.
