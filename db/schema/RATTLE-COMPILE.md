# db_schema with the real Rattle compiler (unproved)

Run on 2026-12-18. Nothing was written inside `$RATTLE_CHECKOUT/..`. All output went to
`$CASCABEL_SCRATCH/compile/db_schema/`. No verified, Bazel, `theorem` or `verdict` step was run.

## Result

**The crate compiles with real Rattle with no source change, and the Rattle-built self-check passes.**

```
$ scripts/build-unproved.sh $RATTLE_CHECKOUT/build/stage2/rattle $RATTLE_CHECKOUT/.. $CASCABEL_SCRATCH/compile/db_schema
note: this build checks no proof, so no theorem covers it
self-check: all passed (261 checks)
real 0m6.700s  user 0m35.737s

$ scripts/build-unproved.sh $RATTLE_CHECKOUT/build/rattle $RATTLE_CHECKOUT/.. $CASCABEL_SCRATCH/compile/db_schema/final
note: this build checks no proof, so no theorem covers it
self-check: all passed (261 checks)
real 0m0.286s  user 0m1.839s          (both times include building core..std from source and running check)
```

| | stage2 compiler | final `build/rattle` | final, `RATTLE_FLAGS=-O3` | rustc proxy (`-O`) |
|---|---|---|---|---|
| Build wall time (std from source + db_schema + check) | 6.7 s | 0.27–0.29 s | 0.45 s | n/a |
| `check` binary | 484,392 B, static-pie, not stripped | byte-identical to stage2's | 521,552 B | 4,876,136 B |
| Self-check | 261/261 | 261/261 (23 runs: 3 timed, 20 in a loop, all pass) | 261/261 | 261/261 |
| Run time (8 threads x 2000 validations included) | | 0.005 s real | 0.003 s real | 0.006 s real |

- The 8-thread stress (`selfcheck.rs:591`, `std::thread::spawn` + `Arc<EntityDef>`) ran
  in the Rattle binary and passed every time.
- No errors and **no warnings** of any kind. Rattle printed only the `note:` line above.
- `scripts/check-specs.sh` (standalone antt) still admits 75 declarations, with 0 rejected and 0 holes, in 0.83 s.
- `scripts/rustc-check.sh` (proxy) still passes 261/261. Nothing changed that would break it.

### What changed in the crate

- **Source (`src/`, `check/`): nothing.** No contract, ghost field, `#[total]` or `Drop` derive was touched.
- Status text only: the header of `scripts/build-unproved.sh` (it said "NOT RUN YET"),
  the README "Status" table and the "How to run" line, and the `BUILD.bazel` comment.
- Public API: unchanged.

## Rattle findings

1. **It compiled as written.** The draft was written without a compiler, under "plain-Rattle
   conventions" (no `+`, `[i]` or `as` in `.rt`, `checked_*`/`.get`). All of the following
   were accepted on the first build:
   - `.rt` modules mixed with one `.rs` module (`pub mod selfcheck;` → `src/selfcheck.rs`) in one crate
   - `#![targets("x86_64-linux")]`
   - `#[derive(Drop, Clone)]`
   - 132 `#[total]` attributes
   - 28 one-line `requires { … }` / `ensures { … }` clauses in antt syntax (`≡`, `×`, `→`, `≤ℤ`, `specs.…`)
   - three `ghost NAME: { … },` struct fields
   - struct literals that omit the ghost field (`Row { def, id, values }`)
   - `std::thread::spawn`, `Arc` and `matches!`
2. **An unproved build does not check what a contract says, only how its block is laid out.**
   I ran probes on scratch copies (`$CASCABEL_SCRATCH/compile/db_schema/probe/{a,b,c,d}`),
   with both compilers:
   - `ensures { specs.no_such_thing_xyz result }` (unknown name) → **accepted**
   - `ensures { pos 1 ≤ℤ ( result }` (unbalanced paren inside the antt) → **accepted**
   - `ghost conforms: { … ≤ℤ nonexistent_var }` → **accepted**
   - `ensures { pos 1` + newline + `≤ℤ result }` → `error: antt text of several lines must start below its '{'`.
     This is the only contract error the unproved build reports. It is a layout rule: a
     multi-line antt block has to start on the line after its `{`. db_schema has no multi-line
     clause, so it did not hit this.

   So a passing unproved build says **nothing** about whether the contracts type-check against
   `specs/Lib.antt`. That needs the `contracts` step, which in turn needs `--checked-logic`
   (the `logic` step over the whole antt library) and the contracts of every std crate below.
   None of these exists on disk (`build/stage*` holds only interface/codegen-interface/object/bodies
   files). Bazel sizes these steps at 1.2–3.1 GB each for library crates (`bazel/proofs.bzl:47-50`).
   That goes past "cheap per-crate step", so I did **not** run it.
   **The contracts in `src/*.rt` remain unchecked by any Rattle tool.**
3. **Plain-Rattle arithmetic is unchecked at run time in an unproved build. This is documented
   but easy to miss.** These probes were added to scratch copies of `value.rt`:
   - `a + b` → accepted (probe f)
   - `v[i]` → accepted (probe g)
   - `a as u8` → accepted (probe h)

   Running a tiny `.rt` program that does `i64::MAX + 1` printed `-9223372036854775808` and exited 0.
   The same program as a `.rs` file printed `panicked at main.rs:4:33: attempt to add with overflow`
   and died by SIGILL (exit 132).
   This matches `docs/REFERENCE.md:403-411` ("None of these is checked at run time").
   Consequences:
   - The unproved compiler does not enforce db_schema's "no `+`/`[i]`/`as`" rule.
   - An unproved `.rt` binary that breaks the rule can wrap silently or read out of bounds.
   - I grepped db_schema's `.rt` files. The only arithmetic is `/` and `%` by nonzero
     constants (`value.rt:94,197,198,227`, on `u64`/`u8`/`usize`), which cannot overflow or divide
     by zero. There is no `[i]` and no `as`.
4. **`.rs` files are the Rust dialect automatically.** No `#![dialect(Rust)]` was needed.
   In them, overflow panics (finding 3), and `println!` works without a `use`.
5. **Ghost fields are invisible to exec code:** `&r.conforms` gives
   ``error: `&Row` has no visible field `conforms` `` (probe j).
   Good, though the message doesn't say "ghost".
6. **No unused-code warnings.** `let unused_local = 3;` (probe i) gives nothing. The proxy's
   `#![allow(dead_code, unused)]` hid nothing that Rattle reports.
7. **Speed and determinism.**
   - Final compiler: about 23x faster than stage2 on the same job (0.27 s vs 6.7 s wall).
   - The two compilers produced byte-identical executables (`cmp` equal).
   - Rattle's dev binary is about 10x smaller than the rustc proxy's (484 KB vs 4.9 MB, both unstripped).
8. **No `.rti` is written by `build`.** Only the executable appears in the output folder. So
   dependent lanes cannot reuse a db_schema `.rti` from this build. They should list
   `db_schema=$CASCABEL_ROOT/schema/src/lib.rt,core,std` as a source crate, which costs well under a
   second with the final compiler.
9. **`rattle --version` doesn't exist.** It prints the usage text. That makes it hard to record
   which compiler built a binary. I identified the compilers by path and mtime instead
   (`build/rattle`, 111,869,920 B, 18:40; `build/stage2/rattle`, 133,769,472 B, 18:34).

## Reproduce

```bash
$CASCABEL_ROOT/schema/scripts/build-unproved.sh $RATTLE_CHECKOUT/build/rattle $RATTLE_CHECKOUT/.. $CASCABEL_SCRATCH/compile/db_schema/final
RATTLE_FLAGS=-O3 $CASCABEL_ROOT/schema/scripts/build-unproved.sh $RATTLE_CHECKOUT/build/rattle $RATTLE_CHECKOUT/.. $CASCABEL_SCRATCH/compile/db_schema/o3
# probes: $CASCABEL_SCRATCH/compile/db_schema/probe/run.sh SRC_DIR OUT_DIR  (probe dirs a-j, ovf/)
```
