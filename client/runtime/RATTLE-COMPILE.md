# client_runtime and examples/stopwatch under real Rattle (unproved)

Run 2026-12-18 with `$RATTLE_CHECKOUT/build/rattle` (the final compiler). The
binaries were cross-checked with `build/stage2/rattle`, whose output is byte-identical.
No proofs were run, and no Bazel build was done. The repo-wide findings are in
`../../RATTLE-FINDINGS.md`.

## Result

`client_runtime` (Rust dialect, `src/lib.rs`) and `examples/stopwatch` compile with
`rattle build --unproved` after two source changes, both forced by Rattle:

1. **`include_str!` must name a file inside the folder of the crate's root.**
   `include_str!("../runtime.js")` failed with:

   ```
   error: `include_str!` needs a UTF-8 file inside the folder of the crate's root, and can't get its path from a macro
     --> client/runtime/src/lib.rs:14:30
   ```

   The fix:
   - `runtime.js` moved to `src/runtime.js`, and `client/runtime/runtime.js` is now a
     symlink to it, so the Node tests and older paths still work.
   - The stopwatch's `include_str!("../../../client/runtime/test/browser/replay.js")` had the
     same problem. `replay.js` moved to `examples/stopwatch/src/replay.js`, and
     `client/runtime/test/browser/replay.js` is a symlink to it.
   - Both `BUILD.bazel` files were updated to match.
   - rustc accepts the new paths too, so the proxy still passes.

2. **`std::panic::catch_unwind` cannot observe a panic.** Rattle's std defines it as
   `Ok(f())`, and a panic aborts the process with SIGILL (REFERENCE.md, "A panic aborts").
   The stopwatch self-check called `catch_unwind` to test that `Islands::add` panics on a
   duplicate name. Under Rattle that check killed the whole self-check:

   ```
   panicked at client/runtime/src/lib.rs:33:17:
   client_runtime: island "counter" added twice
   Illegal instruction (core dumped)      exit 132
   ```

   The fix adds a public method, `Islands::try_add(&Checked) -> Result<(), Name>`, which
   returns `Err(name)` for a duplicate. `add` now calls it and still panics on `Err`, so
   its behaviour is unchanged. The panic itself is still tested, out of process:
   - The self-check tests `try_add`: the first add succeeds, the duplicate is refused, and
     the first island is still served.
   - `stopwatch --duplicate-island` must die with the panic message. Both
     `../../check-with-rattle.sh` and `../../examples/stopwatch/smoke-with-rattle.sh`
     assert this.

The README listed five constructs as uncertain. Three of them needed no change:
- generic `fn` items coerced to the router's `ReadFn<S>` (`runtime_file::<S>`)
- `str::strip_prefix` / `strip_suffix`
- `concat!`

Closures needed no change either.

## What ran (all Rattle-built)

- `stopwatch --self-check` printed "stopwatch self-check: all passed". The same result
  holds for the dev build, the -O3 build and the from-source (`REUSE=0`) build.
- `stopwatch --duplicate-island` printed the panic message and exited 132, as required.
- `examples/stopwatch/smoke-with-rattle.sh 4823`: the live server on 127.0.0.1 passed 33
  checks, then printed "stopwatch smoke: all passed" and was stopped by PID. The checks:
  - **The page.** The CSP has no `unsafe-inline` or `unsafe-eval`. The page has exactly 3
    `<script src defer>` elements, no inline script body and no `on*` attributes.
  - **The served files.** `runtime.js` (13 137 bytes) is byte-identical to `src/runtime.js`.
    The served `counter.js` and `stopwatch.js` are byte-identical to the Rattle-built
    `gen_traces` output. They are sent as `text/javascript; charset=utf-8` with
    `no-cache` and `nosniff`.
  - **404s.** `nope.js`, `Counter.js`, `counter`, `/test/replay.js` (replay off) and
    `/nope` all give 404. `..%2Fruntime.js` gives 400.
  - **POST /timer/stop.**
    - As a fragment request it gives 200 with `<li>01:02:02</li>`,
      `X-Cascabel-Location: /` and `Vary: X-Cascabel-Fragment`.
    - As a plain request it gives 303 to `/`.
    - A foreign `Origin` gives 403.
    - An out-of-range or missing `elapsed_ms` gives 400.
    - A GET gives 405.
- `client/runtime/test/browser.sh`: headless Chromium (Playwright's headless shell, run with
  virtual time) loaded the Rattle-built stopwatch, served with `CASCABEL_TEST_REPLAY=1`.
  All **15/15 checks passed**: adoption, patches in place, delegation, Start/Stop, ticks,
  the form value, the refresh POST (`POST /timer/stop -> 200`) with the fragment in the
  slot, no ticks after Stop, and the slot kept. The run needed
  `CHROME_LIBS=/path/to/browser-libs` (pointing at the Chromium shared libraries).
- The Node side under `../../check-with-rattle.sh`, against the Rattle-built `gen_traces`
  output:
  - `test/prim.js`: 10 000 014 checks, 0 mismatches.
  - The differential replay of 6 server traces: ok.
  - The runtime's own fixtures (5): ok.
  - The hand-written fixtures replayed against the compiled islands (4): ok.

## Linearity and totality

This crate and the example are Rust dialect. Every type they declare can be dropped, and
neither has `#[total]` or a contract, so this lane had nothing of that kind to enforce.
What it did show is the panic model: a panic anywhere, including on a server thread,
aborts the whole process (see the server lane's finding, and `RATTLE-FINDINGS.md`).
