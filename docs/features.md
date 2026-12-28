# Client, server calls, push, forms and JSON

Full designs: [client/DESIGN.md](../client/DESIGN.md) and [DESIGN-SERVER-CALLS.md](../DESIGN-SERVER-CALLS.md).

## Client side: islands compiled to JavaScript

An **island** is a small interactive piece of a server-rendered page. Its author builds it in Rattle as a value with `client_expr::Builder`: fields (the model), messages, an `update` per message (field sets plus effects), a `view` (a balanced token stream of elements, text, `When`, `Each`, slots), tick subscriptions and a mount message. `finish` checks it and returns `Checked`. There are no macros, no closures and no JavaScript in app code.

The same `Checked` value is used three ways:

1. **Server evaluator** (`client_expr`): `render` gives the first HTML through `Html`/`Attrs` constructors, so it is escaped like any other server markup; `step` is the pure update function.
2. **Compiler** (`client_js::compile`): one file per island, served at `/_cascabel/islands/NAME.js`. It defines `update`, `view` (virtual nodes), `subs`, `fields` and `mount` as straight-line JavaScript over `Cascabel.prim` (§6 of the design). No recursion anywhere: expressions are a flat arena of `Copy` nodes, views are a token stream walked with an explicit frame stack.
3. **Runtime** (`client_runtime/runtime.js`, 430 hand-written lines, no `eval`, no `new Function`, no inline handlers): mounts each island by **adopting** the server's DOM, dispatches delegated `click`/`input`/`submit` events, patches the DOM from the new virtual tree (keyed and positional), runs `setInterval` ticks, and runs the effects: `Refresh` (POST a form with `X-Cascabel-Fragment: 1` and put the server's HTML fragment (`Response::see_other_or_fragment`) into a slot), `Reload` (GET a fragment into a slot), and `Call` (a typed procedure, next section). It also keeps the page's one event stream.

`client_runtime` puts it on a page: `Islands` holds the compiled files, `routes(builder)` serves them (typed routes), `scripts(&[&Checked])` emits the `<script src defer>` tags, and `embed(&Checked, &Model, slots)` emits the wrapper with the island's name and model in two hidden inputs, then the server render. The page has no inline script; the CSP stays `script-src 'self'`.

Values: `Int` is a safe integer (±(2^53 − 1)) with saturating arithmetic and `x / 0 = 0`, so the server's `i64` and JavaScript's doubles agree exactly (checked on 10 M random cases against BigInt). Only `update` reads the clock (`now`), so traces are deterministic.

**Influences** (details in `client/DESIGN.md` §1):

- **Elm**: the architecture (one model, messages, `update`, `view`, subscriptions, effects as data), a virtual DOM with keyed children, a tiny trusted kernel and no way for app code to call JavaScript. Total operators (`x / 0 = 0`).
- **PureScript**: strict evaluation and direct, readable JavaScript output; records are plain objects. Not taken: currying, type classes, 32-bit `Int`.
- **GHCJS / GHC's JS backend**: a warning. Carrying a whole runtime system to the browser gives multi-megabyte bundles; here the runtime is one 13 KB file and each island a few KB (counter 832 bytes, stopwatch 2458).
- **Ur/Web**: one language for both sides, no markup from strings, shared typed names (a form id, a slot id and a refresh effect agree by construction); `rpc` became the `Call` effect and channels became `Channel<T>` (compared in the next section).
- **Topcoat**: server-side evaluation of the same expressions for the first HTML, bind attributes, and a coherence test that runs both sides and compares; its `$(...)` needs a proc macro, which Rattle doesn't have, so the expression language here is a data structure instead.

The example is `examples/stopwatch` (run it with `PORT=3000 stopwatch`).

## Typed server calls and push

The design is `DESIGN-SERVER-CALLS.md`; §14 there lists where the build differs.

**One wire universe.** A `Shape` (`client_expr::wire`, plain Rattle) is a flat record of at most 32 named fields of the island language's own five types (`Int`, `Bool`, `Str`, `Ints`, `Strs`), each with bounds. A `Record` exists only through `Record::new(&Shape, values)`, which reports every issue. Both sides of every call and every event are shapes.

**Procedures.** The server declares a procedure once, as a value:

```rust
fn save_lap() -> WriteProc<i64, i64> {
    Procedure::write("save_lap", codec::int("elapsed_ms", 0, MAX_MS), codec::int("count", 0, MAX_INT))
}
router.procedure_mut(&save_lap(), handler)   // fn(&Cx, &mut S, i64, &mut Outbox) -> Result<i64, ProcError>
```

`.sig()` is a `ProcSig`: name, read/write kind, argument and result shapes, and a 16-hex FNV-1a hash of their canonical text (`save_lap` is `7144cc62abb20877`). An island calls it with the `Call` effect: `b.call(&sig, when, args, ok_msg, fail_msg)`. The arguments are typed handles, `ok_msg` carries the result record and `fail_msg` a typed error (`ERR_INVALID` with per-field issues, forbidden, not found, conflict, transport). On the wire it is `POST /_cascabel/rpc/NAME` with `X-Cascabel-Sig: HASH`; the server checks origin, then the hash (409 `stale`), then the JSON against the shape (422 with every issue), then runs the handler under the read or write lock. The compiled island carries a `dec` per procedure and channel that accepts only replies of the declared shape.

**Push.** `Channel::new("laps", codec)` declares a channel. A write handler calls `out.publish(&chan, &event)`; the events are sequenced under the state write lock **only after the handler returns `Ok`**, so a refused write publishes nothing. An island subscribes with `b.listen(&chan_sig, active, msg, resync)`. Each page holds one WebSocket (or, where that fails, one `EventSource`) on `/_cascabel/events?ch=NAME.HASH…` with `EPOCH.SEQ` ids; the page's HTML carries the cursor at render time (`cursor_meta`), so a page that loads, then connects, misses nothing: the hub replays from a 256-event ring, or sends `resync` (the island reloads its slot). A server restart changes the epoch, which forces a resync. Heartbeats every 15 s; one OS thread per open stream, capped at 256.

**Linking.** `Islands::link(self, &router)` is the only way to get the `Linked` value that serves island JavaScript, and it fails unless every procedure and channel an island uses is registered with the same hash. The demos refuse to start otherwise (`stopwatch --unlinked` exits 1 listing both problems). A tab opened before a deploy that changed a signature gets 409 `stale` on its next call and reloads once.

**Compared with Ur/Web.**

| | Ur/Web | Cascabel |
|---|---|---|
| Server call | `rpc (f x)` inside client code: any server function, any serializable type; the compiler generates the marshalling | a declared `Procedure` value with flat-record shapes; the island's `Call` effect names it; marshalling is the shape-driven codec plus the compiled `dec` |
| Who checks the call matches | the whole-program type checker, at compile time | Rattle's types for the handles and codecs, then `Islands::link` at start-up (signature hashes); a running page from an older deploy is caught by the hash (409 `stale`, one reload) |
| Transactions | every `rpc` runs as a database transaction, retried on serialization failure | a write runs under the app's write lock; storage transactions are the app's (the board uses cascabel-db's); no automatic retry |
| Channels | `channel t` values created per client, stored in tables, `send` to one client; delivered by long-polling | named global topics with a typed event shape; one SSE stream per page; replay from a cursor, else `resync` |
| Delivery after a write | `send` takes effect when the transaction commits | `publish` takes effect when the handler returns `Ok`, sequenced under the write lock, so replay from a page cursor is exact |
| Client code | Ur code compiled to JavaScript, with closures and recursion | Elm-style islands as data (no closures, no recursion), compiled to straight-line JavaScript |
| Not here | | per-client channels, arbitrary types on the wire, calls from server-side code paths, rich client code |

**WebSockets.** The same channels, with no change to their declarations, are served over RFC 6455 WebSockets as well as SSE (`DESIGN-SERVER-CALLS.md` §15). Each delivery is one text message holding the SSE frame's text, so both transports carry the same payloads and cursors; the cursor goes in the upgrade URL (`since=`), the server pings with every heartbeat (on a busy stream, whenever it has not heard the client for that long) and closes a silent client after three, and clients may send only control frames (procedures stay on POST). Every byte a client sends is judged by `cascabel_ws`, whose contracts are proved (a verified Bazel build); socket and browser behaviour is covered by integration tests. The runtime prefers WebSocket and falls back to `EventSource` for the page if its first two sockets never open. The page CSP gains `connect-src 'self'`.

## The schema bridge: forms derived from cascabel-db

`cascabel_forms::plan(&EntityDef, FormOptions)` turns one cascabel-db entity into a `FormPlan`: a widget per field (number, checkbox, text, radio group), the procedure signature (`card_create`, or `card_update` with `id` first), and the entity's checks split into **closed** checks (only fields on the form) and server-only ones. `island(&plan, &sig)` builds a form island whose client-side validation is compiled from the schema: bounds, lengths in UTF-8 bytes, integer text (`-?[0-9]{1,15}`), enum membership, and every closed check as a Kleene (true, false) pair so that NULL behaves as in SQL (unknown passes). The submit `Call` is guarded by `valid ∧ ¬busy`. On the server, `glue::validate` runs the same texts through `Changeset::cast_form` and `validate` (and the database adds uniques), and the issues come back in the same form, each under its field.

The theorem, one-directional on purpose (stated in `forms/proofs/Sound.antt`; **not proved**):

```antt
pub client_sound : (fs : List FSpec) (ds : List Val) (ps : List PField) (closed : List Chk) (ts : List (List ℕ))
    → plan_wf fs ps ≡ true → all_closed ps closed ≡ true → client_accepts ps closed ts ≡ true
    → (fields_server_ok fs ps ts && closed_hold closed (cast fs ds ps ts)) ≡ true

pub client_sound_full : (fs : List FSpec) (ds : List Val) (ps : List PField) (cs : List Chk) (ts : List (List ℕ))
    → plan_wf fs ps ≡ true → covers fs ps ≡ true → all_closed ps cs ≡ true → client_accepts ps cs ts ≡ true
    → conforms_b fs cs (cast fs ds ps ts) ≡ true

pub island_agrees : (ps : List PField) (closed : List Chk) (ts : List (List ℕ))
    → island_fires ps closed ts ≡ client_accepts ps closed ts
```

What the client accepts, the server's `conforms` accepts. The client is stricter only for integers of 16 or more digits and texts beyond the 65536-byte wire cap; checks touching fields not on the form, uniques and references are server-only and outside the theorem. `antt` admits the two `client_sound` statements as typed holes; `island_agrees` is not even admitted, because `island_fires` needs `client_expr`'s spec of `step`. The evidence today is the differential test: 53,823 generated cases over two entities, where the reference check, the island under the server evaluator, the compiled island under Node, and `Changeset` are compared, with 0 cases of the client accepting what the server refuses.

## JSON decoder (`json/`)

`cascabel_json` exists to rule out, by construction and by types, the class of bug behind the December 2026 V8 `JSON.parse` vulnerability: rejecting deeply nested malformed input took an early return on an error path that left the parser's explicit continuation stack inconsistent, and memory was corrupted. The other half of the class is the recursive parser whose depth is controlled by the input (stack exhaustion).

- **No recursion on input.** One loop, an explicit `Stack`; the encoder, `dispose` and the duplicate-key sort are iterative too. Contracts can't rule out stack overflow, so this is by construction (the self-check decodes, encodes and frees a 200 000-deep document on a 256 KiB thread).
- **Linear frames.** `Frame` and `Stack` are neither `Drop` nor `Copy`, so Rattle's type checker refuses any path that returns while the stack still holds frames, or that drops a popped frame. Every error goes through `fail(stack, …)`, which takes the stack by value. `broken/early_return.rt` has three versions of the V8 shape that rustc accepts and Rattle refuses: observed with the real compiler, exactly 3 errors ("a value that can't be dropped is lost here"), and checked as a regression by `check-with-rattle.sh`.
- **Limits in the contract.** Depth, input size, number length, container length and duplicate keys are part of `Accepts`; a document over a limit must be refused.
- **Exact numbers.** Numbers keep their text; `as_u64`/`as_i64` are checked.

