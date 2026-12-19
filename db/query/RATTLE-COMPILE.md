# db_query: compiling with the real Rattle compiler (2026-12-18)

## Result

`db_query` compiles with `rattle build --unproved` on the first try, with no errors, no warnings
and no source change. Its Rattle-built self-check prints `self-check: all passed (240 checks)`.

Command (this is what `scripts/build-unproved.sh` runs; std, `../schema` and this crate are all
built from source):

```
scripts/build-unproved.sh $RATTLE_CHECKOUT/build/rattle $RATTLE_CHECKOUT/.. \
    $CASCABEL_SCRATCH/compile/db_query/final
# rattle build --unproved --crate-name check --output OUT/check \
#   --library-crates core,os,access,global,alloc,heap,std core=... os=... access=... global=... \
#   alloc=... heap=... std=... db_schema=../schema/src/lib.rt,core,std \
#   db_query=src/lib.rt,core,std,db_schema check=check/src/main.rs,core,std,db_schema,db_query
```

The only compiler output is `note: this build checks no proof, so no theorem covers it`.

| Compiler | Wall | User | Binary |
|---|---|---|---|
| `build/rattle` (final) | 0.29 s | 1.7 s | 543,680 B |
| `build/stage2/rattle` | 4.9 s | 34.2 s | 543,680 B (byte-identical to final) |
| `build/rattle`, `RATTLE_FLAGS=-O3` | under 1 s | | 540,544 B, also 240/240 |
| rustc proxy (`scripts/rustc-check.sh`) | | | 5,449,640 B, also 240/240 |

Runs: the final binary passed 21 of 21 runs (1 timed at 0.010 s wall, 20 in a loop). These runs
include the 8-thread render and store stress cases. `scripts/check-specs.sh` (standalone antt)
still admits 67 declarations, with 0 rejected and 0 holes, in 0.65 s.

## What changed

- Source: only the doc comment in `src/lib.rt` (it said no compiler exists). No code, contract,
  ghost, `#[total]` or `Drop` change.
- `scripts/build-unproved.sh`: the header now says it has run, and the script exits 2 with a
  message if the compiler binary is missing (the same guard as `../schema`).
- README "How to run" and "Status", and the `BUILD.bazel` comment: status text only.
- No upstream (`../schema`) edits. The proxy still passes.

## Rattle findings

1. **The whole crate was accepted as written.** It was drafted without a compiler and mixes 5 `.rt`
   modules with 3 `.rs` modules (`backend`, `store`, `selfcheck`). Rattle accepted:
   - the traits `Backend: Send + Sync + 'static` and `Connection: Send + 'static`, defined in
     `backend.rs` and used across the crate;
   - named postconditions (`ensures q1 { ... }`, `ensures fails_with_check { ... }`) next to
     unnamed ones;
   - postconditions that use `old.now`, `new.now`, `x.now`, and binders such as `(r : _) → ...`;
   - 72 `#[total]` attributes;
   - `std::thread::spawn` with shared state.
2. **`#[total]` is not enforced in unproved mode.** Each of these was accepted, built and exited 0
   (probes `total_loop`, `total_rec`, `total_panic` in `$CASCABEL_SCRATCH/compile/db_query/probe/`):
   - `#[total] fn f(n: u64) -> u64 { loop {} }`
   - `#[total] fn f(n: u64) -> u64 { f(n) }` (unbounded recursion)
   - `#[total] fn f(n: u64) -> u64 { panic!("x") }`

   So passing an unproved build does not mean the crate's `#[total]` functions terminate or
   cannot panic.
3. **Contract blocks: only their delimiters and layout are checked.** This confirms the
   db_schema lane's finding 2 and adds one detail:
   - An unclosed brace is caught: `ensures q9 { result ≡ specs.nonexistent n )` gives
     `error: this brace is never closed`.
   - The undefined name `specs.nonexistent` inside that block would not have been caught. The
     db_schema lane showed that an unbalanced `(` and undefined names are accepted.
   - A multi-line block that starts on the brace line gives `antt text of several lines must
     start below its {`, as expected.
   - None of the 8 contracts in this crate trips either rule, because all of them are one line.
4. **Plain-Rattle `[i]` and `+` compile without a run-time check in unproved mode** (probe
   `rt_index`: `fn f(v: &[u64], i: usize) -> u64 { v[i] + 1 }` in a `.rt` file builds). The
   crate's rule of no `+`, `[i]` or `as` in `.rt` is therefore enforced only by review. I grepped
   for these: the `.rt` files contain none of them. They use `.get()`, `checked_add` and
   `u64::try_from`.
5. **Build speed and output.**
   - The final compiler is about 17x faster than stage2 on wall time (0.29 s vs 4.9 s).
   - Both compilers produce byte-identical output.
   - The binary is about 10x smaller than the proxy's.
   - `-O3` makes it slightly smaller (by 3 KB).
6. **No `.rti` is written by `build`**, so `db_schema` is rebuilt from source as a crate argument.
   It adds no noticeable time.

## Not done / open

- Contracts are unchecked by any Rattle tool. This needs the `logic` and `contracts` steps with
  std contracts, which are memory-heavy and not run here.
- `proofs/*.antt` and `specs/Bridge.antt` are still DRAFTED, NOT CHECKED.
- No Bazel or verified build was run.
