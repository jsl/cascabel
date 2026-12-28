# Client on WebAssembly

Full design: [client/WASM-DESIGN.md](../client/WASM-DESIGN.md). Proof status: [client/wasm/PROOF-STATUS.md](../client/wasm/PROOF-STATUS.md).

**Decision.** Humans review contracts; the app is generated; nobody should need to read the code it produces. So "what runs in the browser computes what the island means" has to become a theorem, and a theorem needs a target language with a mechanised official semantics. JavaScript has none; WebAssembly does (WasmCert, SpecTec). Each checked island is therefore compiled to **one Wasm 1.0 (MVP) module with zero imports** that does all the computing: update, expressions, the view, the old-to-new view diff, subscriptions, effects, model validation and persistence (two model regions with an atomic flip, a per-step bump arena, no GC). A fixed, hand-audited JavaScript **shim** writes input bytes into the module's memory, calls `mount`/`step` (i32 only), and applies the module's command stream (24-byte entries, each one DOM, timer or network call). The DOM is a pure function of the model; node references are computed, not allocated. The design and its rejected alternatives are in [client/WASM-DESIGN.md](../client/WASM-DESIGN.md); §13 there records where the implementation departs from it. The JavaScript backend (`client/js`, `client/runtime`) is unchanged and still works.

**Running it.** `PORT=3000 HOST=127.0.0.1 ./build/stopwatch_wasm` serves `examples/stopwatch_wasm`, a Rattle-built (unproved) binary. The page has one script (`/_cascabel/shim.js`), no inline script and no generated JavaScript. Each island is `/_cascabel/wasm/NAME.HASH16.wasm`, fetched with its SRI hash and instantiated with `{}`. The page CSP is `script-src 'self' 'wasm-unsafe-eval'`: it permits compiling WebAssembly, not JavaScript `eval` (the browser test checks both). Only pages with Wasm islands get it, through `client_shim::allow_wasm` on `.get` handlers; see "CSP" below.

**Trusted base, before and after** (measured on this branch; sizes for the stopwatch demo's islands):

| | JavaScript backend | WebAssembly backend |
|---|---|---|
| Hand-written browser code (sizes at 0.2.2) | `runtime.js`: 472 lines, 25,381 B (8,506 with `gzip -9`). It holds integer primitives on doubles, the vnode diff, adoption, events, timers and refresh. | `shim.js`: 200 lines, 13,507 B (5,249 with `gzip -9`). No arithmetic, diff, model or JSON. A budget check enforces at most 140 lines outside the `CALL`/`RELOAD`/`LISTEN` blocks and 200 in all, at most 100 columns, and an empty import object. |
| Code generated per island | JavaScript text: counter 25 lines, 832 B; stopwatch 59 lines, 2,458 B. | A Wasm module: counter 3,510 B (1,665 gzip); stopwatch 5,025 B (2,263 gzip); the `lists` test island 8,581 B. |
| What the generated code means | ECMAScript as engines implement it, against our own model of a subset. No mechanised semantics exists. | About 50 MVP integer and memory instructions, transcribed in `client/wasm_spec/specs`. That transcription agrees with V8 on our corpus but is **not yet** checked against SpecTec or WasmCert. |
| Numbers and strings | Doubles assumed to model integers below 2^53; UTF-16 assumed to match UTF-8. | `i64`, clamped to ±(2^53−1); UTF-8 bytes on both sides. |
| Compiler | `client_js` is tested by differential runs. | `client_wasm` passes the verified build. End-to-end semantic agreement remains open. |

## Proof boundary

The verified targets include the Wasm backend, the reference semantics and
the shim crate. The checked lemmas cover the codec, rendering and selected
scalar constructions. They do not establish the full `Compiled` statement for
arbitrary applications. The JavaScript shim and browser are trusted at runtime.
See the [proof report](../client/wasm/PROOF-STATUS.md) for the remaining
obligations and exact commands.

## Integration tests

Tested, with real output, on Rattle-built (unproved) binaries:
- **Three-way differential** (`client/wasm/test/three_way.sh`). Each run compares the island evaluator (`client_expr`), `wasm_spec`'s reference interpreter (`interp_diff`, with `dom::Dom`) and V8 under Node (`wrun.js`, with an independent model DOM). Streams must be byte-identical between V8 and the reference interpreter.
  - Runs cover the fixed traces and the JavaScript backend's existing traces. 9 are converted; islands with no module, and traces with record or error arguments (`stopwatch_laps`, which is also named `stopwatch`), are skipped.
  - They also cover random walks: lists 600, stopwatch 300, counter 300 and numtext 300 messages, malformed bytes included.
  - In `check-with-rattle.sh` (seeds 1–3), after the merge into `main`: 118 module × trace runs and 13,214 steps agree. Before the merge, an extra run with seeds 1–10 gave 231 runs and 28,127 steps.
  - Every emitted module passes `WebAssembly.validate` and `wasm_check`, and has 0 imports.
  - Negative controls fail as they should: a changed expected model fails both `wrun.js` and `interp_diff`, and a one-byte change to a reference stream fails `wrun.js`.
- **The real `shim.js`** on every module and trace, against a strict fake DOM (`wdiff.js`): 25 runs after the merge into `main`, with streams byte-identical to the reference interpreter's. Also 54 unit checks, with 15 of 15 shim mutants caught.
- **`wasm_spec` against V8** on a hand-assembled corpus: 9 modules, 4,566 calls, and 61 refused modules.
- **Live server** (`examples/stopwatch_wasm/smoke-with-rattle.sh`): 41 curl checks. They cover `Content-Type: application/wasm` with no parameter, `immutable` caching, the sandbox CSP and `nosniff` on modules, SRI equal to the SHA-256 of the served bytes, the page CSP, exactly one script, and no inline script or `on*` attribute.
- **Headless Chromium 151** (`client/shim/test/browser.sh`), all PASS:
  - Counter clicks, and the stopwatch's start, ticks, stop (posting the form into the slot) and reset, each equal the server's render.
  - `eval` is still refused.
  - Under a CSP without `'wasm-unsafe-eval'`, the page stays as the server rendered it and logs one error per island.
- **Time to first interaction** (`client/shim/test/tti.js`): the first moment a click on the counter's "+" takes effect, measured in real time with the cache disabled, on localhost, 15 runs each. The median was **10.3 ms for Wasm and 8.8 ms for JavaScript**; the first run was about 120 ms for both.

**What the compiler accepts.** Since the merge into `main`, `client_wasm::compile` accepts every island expression, including `Utf8Len` (the byte count), `IsInt` (exactly `-?[0-9]{1,15}`) and `ToInt` (that value, else 0), compiled inline in `eval` and covered by the three-way test (`numtext` island: fixed edge cases plus a 300-step random walk). It **refuses** an island that uses procedures, push or record messages, with `CompileError::Refused(Construct)`: `Call`, `Reload`, `Listen`, `RecordPayload`, `ErrorPayload`, `RecordRead` or `ErrorRead`. `client_wasm::refused` makes that decision up front, with a total check over the island's effects, listens, nodes and message payloads, before any code is generated. So the counter, the stopwatch and `lists` compile to the same bytes as before the merge, and `stopwatch_laps`, `echo_form`, `feed` and `notes` stay on the JavaScript backend.

**CSP.** `server/src/http.rs`'s `HTML_CSP` is deliberately left without `'wasm-unsafe-eval'`. Wasm stays opt-in per page through `client_shim::allow_wasm`, whose `WASM_HTML_CSP` is `HTML_CSP` plus that one source (a self-check enforces this). The reasons:
- Every server page and JavaScript-backend island would get a capability it does not use.
- The `/plain` checks (the smoke test, `replay.js` and the browser test) are the only evidence that the default CSP refuses Wasm, and they would become vacuous.
- Most islands on `main` (forms, procedures, push) are refused by the Wasm backend, so making Wasm the default would buy nothing yet.

The cost is that `.page` handlers and layouts cannot host Wasm islands. Revisit this when procedures and push run on Wasm (below).

**What remains to put procedures, push and forms on Wasm** (design §8.2):
1. **A binary record codec.** `client_expr::wire` needs `record_blob(&Shape, &Record) -> Vec<u8>` and `record_from_blob` (total, with a round-trip theorem). The procedure route must accept and answer `application/vnd.cascabel.record` beside JSON, and event-stream `data:` lines must carry the blob in hex on request. The shim has no JSON and must not get any.
2. **In the module:**
   - message kinds 3 (record blob, checked against the shape's bounds) and 4 (error: code plus issues);
   - the `Rec*`, `ErrCode` and `ErrIssue` nodes;
   - argument-record encoding for `Call`, guarded by `when`;
   - the payload table entries for `Rec`/`Err`;
   - `active_listens`, diffed like timers.

   Then `refused` loses the corresponding arms, and `Blob.antt`/`Correct.antt` and client_expr's `SArg`/`SChecked` need twins for them.
3. **Command-stream ops 18–21:** `CALL` (path, signature hash, body, ok, fail), `RELOAD` (target, href, ok, fail), `LISTEN` (index, `NAME.HASH`, tag, resync) and `UNLISTEN` (index). They are reserved in `Stream.antt`/`read_stream`/`dom::Dom`, and `shim.js` has code for them in its `reserved ops` blocks.
4. **Shim support.** The shim needs `fetch` for CALL/RELOAD, with a transport failure passed as kind 4 code 5, and one `EventSource` per page for LISTEN. All of it goes in the `// BEGIN reserved ops` block. The budget is 140 lines outside that block and 200 lines in all. Today the shim has 137 lines outside it and 200 in all.
5. **Forms** need nothing extra. Their client checks are ordinary expressions (they already compile, including the three text operators). The submit is a `Call`, so forms wait for 1–4.

**Not done.** Other gaps:
- `shim.js` has no integrity hash and no hashed URL.
- Mount rebuilds the DOM, so focus and anything typed before load are lost.
- `Each` is patched positionally.
- No Bazel or proved build has run.

Building with real Rattle surfaced one finding, [RATTLE-FINDINGS.md](../RATTLE-FINDINGS.md) §2, item 7. A cast that does not fit its type is an unchecked obligation in unproved builds, and it gave different bytes in dev and `-O3` builds. The rustc proxy cannot catch it.
