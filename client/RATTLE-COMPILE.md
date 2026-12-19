# client_expr and client_js under real Rattle (unproved)

Date: 2026-12-18. Compilers used:

- `$RATTLE_CHECKOUT/build/rattle`, the final bootstrap compiler, which had appeared by the time this lane started. This is the default in the scripts.
- `$RATTLE_CHECKOUT/build/stage2/rattle`, for comparison.

Every build was `rattle build --unproved`. No Bazel, no verified build, no `theorem` or `verdict`. All build output went to `$CASCABEL_SCRATCH/compile/client/`.

## Result

| Crate | Compiles unproved | Source change needed |
|---|---|---|
| `client_expr` (`expr/src/lib.rt` and `expr/src/examples.rs`) | yes, first try | none |
| `expr/tests/self_check.rs` | yes | none for Rattle; the "(rustc proxy build)" label was removed from two output lines |
| `client_js` (`js/src/lib.rt`) | yes, first try | none |
| `js/proxy/self_check.rs` | yes | none |
| `js/tests/gen_traces.rs` | yes, after one fix | `#![dialect(Rust)]` removed (finding 1) |
| `js/proxy/client_expr_stub.rs`, used as crate `client_expr` | yes | none |

No contract, ghost item, `#[total]` or derive was touched.

Scripts (new):

```
OUT=$CASCABEL_SCRATCH/compile/client/expr expr/check-with-rattle.sh
REF=$CASCABEL_SCRATCH/compile/client/js-rustc OUT=$CASCABEL_SCRATCH/compile/client/js js/check-with-rattle.sh
```

Both scripts accept `RATTLE`, `RATTLE_LIBRARY` and `RATTLE_FLAGS` (for example `-O3`). With `REF=<a rustc-proxy OUT dir>`, `js/check-with-rattle.sh` fails unless every file in `traces/`, plus `escape_check.js`, is byte-identical to that directory's.

## What ran (Rattle-built binaries)

**client_expr `self_check`:**

- `--self-check` printed `ok client_expr self-check: 104 checks passed`.
- `--prim-cases 200000` went through `proxy/prim_diff.js` under Node v24.24.0: `200196 input pairs, 2802744 operator results, 0 mismatches, 0 negative zeros`.
- The `--prim-cases` output is byte-identical to the rustc proxy's (31 MB).
- The `--antt-examples` output (the generated `Examples.antt`, 144 `refl` theorems) is byte-identical to the rustc proxy's. So the AnTT check the rustc script runs on that file applies equally to the Rattle build.

**client_js `self_check`** printed `push_js_string exact cases ok; safety on 256 bytes + 200000 random strings ok` and wrote `escape_check.js`. Node then printed `ok escape_check: 132 code units round-trip through a JS literal`.

**client_js `gen_traces`** wrote `counter.js`, `stopwatch.js`, `notes.js` and 6 trace files.

- **All 9 files and `escape_check.js` are byte-identical to what the rustc-proxy build generated.** This holds for both compilers and for the dev and `-O3` builds.
- `node --check` passed on every island file.
- The counter rendered under the stub runtime as `<div class="counter"><button>-</button><span class="count">0</span><button>+</button><button disabled>reset</button></div>`.
- The differential replay (server traces against the emitted JS) passed against both runtimes, `proxy/stub_runtime.js` and `client/runtime/runtime.js`:

| Island | Trace | Steps |
|---|---|---|
| counter | normal | 9 |
| counter | saturate | 4 |
| counter | saturate-low | 4 |
| stopwatch | normal | 11 |
| stopwatch | skew | 5 |
| notes | normal | 14 |

**An extra differential random walk** (`$CASCABEL_SCRATCH/compile/client/probes/fuzz.rs`, kept out of the repo):

- Setup: the islands counter, stopwatch and notes, random initial models (10% with a wrong arity), and random tags 0..5. Arguments are None, Int at the extreme values, or random bytes, and `now` is random, including `i64::MIN` and `i64::MAX`.
- Each step hashes `model_json`, `render`, `active_subs` and `effect_json`.
- 30,000 walks (541,900 steps) gave hash `c4d41223777437db` both from Rattle `-O3` and from rustc with `overflow-checks=on, debug-assertions=on`.
- The rustc build never panicked, so these paths hit no overflow and no out-of-bounds index. This matters because the Rattle build would not have caught either (finding 4).
- Run time was 1.7 s for Rattle `-O3` and 6.7 s for rustc `opt-level=1` with checks.

**Stub evaluator under Rattle.** `proxy/client_expr_stub.rs` builds as crate `client_expr` and its `gen_traces` output is byte-identical to the rustc build of the stub. However, the stub's `stopwatch.js` is no longer byte-identical to the real crate's: the node numbering differs and the meaning is the same, and replay passes. This drift already exists in the rustc proxy too. It is not a Rattle issue, but it means the README's claim that the stub's traces are byte-identical to the real crate's is now out of date.

**Spec checks, standalone antt.** `js/check-specs.sh` reported 4 libraries, 3776 declarations admitted and 0 not. In the expr rustc script, `Examples.antt` had 144 admitted and 0 rejected, and `Twins.antt` had 19 admitted, including 2 with holes, as before.

**rustc proxy.** Both `check-with-rustc.sh` scripts still pass after the edits. `CLIENT_EXPR=stub` passes too.

## Rattle findings

1. **`#![dialect(Rust)]` in a `.rs` file is a hard error.**
   - The message is: `error: a `.rs` file's name already picks its dialect` (at `gen_traces.rs:20:4`).
   - GUIDE.md and REFERENCE.md say the Rust dialect comes "from `#![dialect(Rust)]` or a `.rs` file". They don't say the two together are refused.
   - DESIGN.md §9 and the lane had put the attribute in the `.rs` test binary.
   - Fix: delete the line. The rustc script's `sed` that stripped it is now a no-op and is kept.
   - Repro: any `foo.rs` crate root starting with `#![dialect(Rust)]`.

2. **Mixed dialects in one crate work.** `pub mod examples;` in plain-Rattle `lib.rt` picks up `examples.rs`, which is in the Rust dialect, and both compile together. Its `.expect` / `panic!` sit beside `#[total]` plain code.

3. **The typed-handle design holds under the real type checker.** Probes are in `probes/p1.rs` through `p3.rs`, and each failed with the intended error:
   - `b.add(estr, eint)` gives `expected `EInt`, found `EStr``.
   - `EInt { id: 3 }` from outside the crate gives `` `EInt` has no visible field `id` ``.
   - `client_js::Js { bytes: b"alert(1)".to_vec() }` gives `` `Js` has no visible field `bytes` ``. So outside code cannot forge JavaScript output.

   DESIGN.md §2.7 relied on these guarantees, and before this run they had been checked only by rustc.

4. **Unproved plain-Rattle code has no bounds or overflow checks.** This was reported by the core and json lanes and still applies here. The evaluator and compiler index arenas through `u32` operands. Only the proofs, or the rustc proxy, would turn a bad index into a failure, so the rustc proxy build stays the bounds-checked build. The random walk above found nothing, which suggests the guards in `step` and `eval_node` are right on these islands.

5. **Contract text is not parsed in unproved mode.** The core lane showed this. For this lane it means that in `client_expr`, `step`'s `ensures { specs.embed_step result ≡ specs.step ... }` and the `ghost printed: { specs.Printed bytes }` in `client_js` are still unchecked. Our clauses were already on one line, because of the proxy-strip rule, so the multi-line layout rule never fired.

6. **No linear types in these two crates.** Every struct and enum derives `Drop` or `Clone, Copy`, so linearity had nothing to enforce here.

7. **Compile times** (32 cores, bootstrap work alongside; each build compiles the 7 std crates from source):

| Build | `build/rattle` (final) | `build/stage2/rattle` |
|---|---|---|
| expr self_check, whole script | 1.1 s wall (2.6 s CPU) | 5.7 s wall (34 s CPU) |
| js, both binaries plus all Node runs | 0.8 s wall (3.4 s CPU) | 9.7 s wall (66 s CPU) |
| an error is reported | 0.25–0.5 s | — |

   The final compiler is about 7–10× faster. **Its output binaries are byte-identical to stage2's** (`cmp` on `gen_traces` and `self_check`).

8. **Binary sizes** (static-pie, not stripped):

| Binary | dev | `-O3` |
|---|---|---|
| expr `self_check` | 376,856 B | 463,888 B |
| js `self_check` | 205,864 B | 244,560 B |
| js `gen_traces` | 337,536 B | 429,816 B |

9. **No compiler crash or internal error** in about 20 builds, probes included. The Rust dialect needed no missing library method: `std::fs::write`, `format!`, `std::env::args`, closures, `vec!`, `expect` and `{:016x}` all worked.

## Not done

- The `contracts` step was not run, nor were any proofs or Bazel `BUILD.bazel` targets. The `contracts` step is blocked as described in the core lane's report: it needs `logic` and the std `.contracts` files, which is the memory-heavy pipeline.
- `specs/Agrees.antt` and `proofs/Agreement.antt` remain unchecked.
