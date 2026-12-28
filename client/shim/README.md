# client_shim

The trusted browser half of Cascabel's Wasm islands (`../WASM-DESIGN.md` §2.2–2.3, §5, §6, §7,
§9.3, §10), and the server code that serves it.

- `src/shim.js` is the shim, 200 lines today. It loads each island's module, instantiates it with an
  **empty import object**, writes messages into the module's IN region (§5.2) and applies the
  command stream (§6) to the DOM. It does no arithmetic on model data and no diffing.
  - On any error it is **fail-stop**: the island stops with one logged error, and the server
    render stays.
  - It defines one global, `CascabelWasm = { mountAll, attach, send }`. It ends with
    `module.exports` so that Node can load it without a DOM.
- `src/lib.rs` (Rust dialect) provides the §9.3 API:
  - `SHIM_JS` and `WASM_HTML_CSP`
  - `WasmIslands::{new, try_add, try_add_with, add, respond, file_name, integrity}`, `AddError`
    and `HasWasmIslands`
  - `routes`, `shim_href`, `scripts`, `embed -> Option<Html>` and `allow_wasm`
  - `sha256` (FIPS 180-4) and `base64` (RFC 4648)
- `respond` serves `/_cascabel/wasm/NAME.HASH16.wasm` with these headers:
  - `Response::new(200)` and `Content-Type: application/wasm`
  - `Cache-Control: public, max-age=31536000, immutable`
  - the static sandbox CSP and `nosniff`

  A wrong name or hash gets a 404.
- `../../examples/stopwatch_wasm` is the example (named `wasm_counter` while this lane worked). It has a counter and a stopwatch (a timer plus
  a REFRESH form), `--self-check`, and the browser replay `src/replay.js`.

## Status (honest)

**No theorem covers `shim.js` or the behaviour of `src/lib.rs`.** Every Rattle build in the runs below
was `rattle build --unproved` with the real compiler (`$RATTLE_CHECKOUT/build/rattle`). The later
release run lists `//client/shim:*` as proved ([guarantees.md](../../docs/guarantees.md)): for this
Rust-dialect code that means memory safety and that each call meets its callee's `requires`. The
AnTT file `specs/Shim.antt` is a statement checked by its examples. It is **not** a proof
about `shim.js`.

`./check-with-rattle.sh` runs everything below in about 5 s. `BROWSER=1` adds Chromium. The
last full run on record (`BROWSER=1`, 2026-12-18) passed every stage. It was of an earlier shim, of 140
lines, and the numbers in this list are that run's. No full run is recorded for today's shim, which has
200 lines: 137 outside the reserved-ops blocks (CALL/RELOAD/LISTEN) and 63 in them. For it, only
stages 1 to 4 were run again (2026-12-28, Node 22.23.2); they passed, with 78 unit checks and 21 of 21
mutants caught.

1. **Budget** (`test/budget.js`). The shim is 140 lines with at most 100 columns; the limit is
   140 lines without CALL/RELOAD/LISTEN and 200 in all.
   - It checks for `"use strict"`, a single global, and the `module.exports` last line.
   - It forbids `eval`, `Function`, `JSON`, `import(`, `require` and `with`.
   - It allows exactly one `innerHTML`, the REFRESH slot, and exactly
     `WebAssembly.instantiate(m, {})`.
   - The check **is shown to fail** on an over-budget copy, a non-empty import object and a use
     of JSON.
2. **Node load.** `shim.js` loads under Node with no DOM and exports exactly
   mountAll, attach and send.
3. **Fixture modules.** `test/fixture` holds counter and stopwatch, hand-assembled by a Node
   script on the §2.3 / §5 / §6 ABI. They validate and have 0 imports. Their traces come from
   the server evaluator's traces (`../runtime/test/fixtures`). `test/wdiff.js` runs them through
   the **real shim** on a strict fake DOM (`test/fakedom.js`):
   - counter: 6 calls
   - counter-saturate: 3 calls
   - counter-saturate-low: 2 calls
   - stopwatch: 9 calls, covering the DISPATCH queue, timer ticks and REFRESH
   - counter-badblob: a refused mount
   - stopwatch_tiny-trap: a trap
4. **Unit checks and mutants.** `test/units.js` has 54 checks: every op, the k=1 INST cases,
   input bytes (now −5, UTF-8), oversized values, nested islands, the fail-stop paths, H1,
   mountAll, SRI and credentials. 15 of 15 hand-made shim mutants are caught.
5. **Rattle build** (through the root `../../build.sh`, against the real `client_wasm`; the lane's
   stub `client_wasm` was deleted at integration).
   - `shim_self_check`: all passed.
   - `sha_diff`: 2000 inputs (4,475,591 bytes) agree with Node's `crypto` for SHA-256 and
     base64.
   - `stopwatch_wasm --self-check`: all passed.
6. **On `client_wasm`'s modules.** `gen_wtraces` and `interp_diff` from the same build:
   `wdiff.js` runs the real shim on every trace and both module variants (21 runs at
   integration). It checks the IN bytes, model, html, subs, effects and dispatches. Every
   returned count and every command stream is **byte-identical to the reference interpreter's**
   (`*.interp.json`). Messages the shim cannot produce (for example IN shorter than 16 bytes or
   longer than in_cap) still go through `CascabelWasm.send`; the instrumented `step` export puts
   the trace's bytes in their place ("patched" in the output).
7. **AnTT** (`./check-specs.sh`, standalone `antt`). `specs/Shim.antt` states the §5.2 message
   bytes, the H5 drop rule, the §5.3 hex decoding, the H1 header and the §6.1 refs.
   `proofs/Examples.antt` has 14 `refl` examples. They include the exact input-event bytes that
   `units.js` sees the real shim write. With `--no-cache`, 17 + 14 declarations are admitted,
   and a one-byte change to an example is rejected.
8. **Headless Chromium** (`test/browser.sh`, Chrome for Testing 151.0.7922.34, ports
   4754–4757; `BROWSER_PORT` overrides). It runs on the `stopwatch_wasm` example.
   - `/`: counter clicks and stopwatch start/tick/stop/refresh/reset each equal the server's
     render of the expected model. There are no console errors, and `eval` is still refused.
   - `/plain` (the default CSP, **without `'wasm-unsafe-eval'`**): both islands stay inert, as
     server-rendered, with exactly one `CompileError` logged per island.

Bazel: the run above did not use it. [guarantees.md](../../docs/guarantees.md) records the later release
run of `//client/shim:*`, and does not name `//examples/stopwatch_wasm`.

## Still to do outside this crate

- `server/src/http.rs`: one line. `HTML_CSP` could carry `'wasm-unsafe-eval'` itself; until then
  `allow_wasm` replaces the CSP header with `WASM_HTML_CSP`, and `shim_self_check` checks that
  this equals `HTML_CSP` plus `'wasm-unsafe-eval'`.
- The root `build.sh` lines were added at integration (`client_shim`, `shim_self_check`,
  `stopwatch_wasm`), and `stub/` was deleted.

## Deviations from WASM-DESIGN.md

- **CALL / RELOAD / LISTEN / UNLISTEN (ops 18–21)** were cut at first, as allowed. `shim.js` now has
  code for them in its reserved-ops blocks. An unknown op is still fail-stop.
- One logged error **per island**, not one per page, when a module cannot load. For example,
  `/plain` logs two errors.
- When a flag attribute is toggled off and then on again, it moves to the end of the attribute
  list. `wdiff` compares serialisations, so a trace that observes this order after re-toggling
  would need render's order.
- `embed` matches an island by **name** only. It does not check that the `Checked` passed is the
  same island that was added.
- The `*.interp.json` format wdiff accepts is `{"steps":[{"ret","stream"}]}` (what interp_diff
  writes, with `ret` either a number or `"trap"`) or `{"streams":[hex]}`.
- The fixture traces use `"model": null` / `"trap": true`, and the real traces use
  `"expect": "invalid" | "trap"`. `wdiff` accepts both.

## Open problems

- **A load error can come before page scripts run.** Under a CSP without
  `'wasm-unsafe-eval'`, `compileStreaming` rejects in a microtask right after `shim.js` runs.
  A script that hooks `console.error` later misses the error, which is why the replay loads
  before the shim.
- **Interaction rounds are covered only by traces.** The browser test covers one replay per
  island. Everything else is trace-driven on a fake DOM. That DOM is strict, but it is not a
  browser.
- **No proof connects `shim.js` to `specs/Shim.antt` or to client_wasm's DOM model.** The link
  is review plus tests: units, wdiff, the reference interpreter and the browser.
- **SRI covers the module but not `shim.js` itself.** `scripts()` emits the shim without
  `integrity`. The shim is same-origin, is served by `Response::static_bytes`, and its URL
  carries no hash, so a stale cached copy is possible across deploys.
- The real-`client_wasm` stage depends on another lane's work in progress. In `REAL=auto` mode
  a failed sibling build is reported as SKIPPED, not as passing.
