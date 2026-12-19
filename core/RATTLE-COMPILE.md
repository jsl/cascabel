# cascabel_core under real Rattle (unproved)

Date: 2026-12-18. Compiler: `$RATTLE_CHECKOUT/build/stage2/rattle` (stage 2 of the
bootstrap; `build/rattle` did not exist yet). Build output: `$CASCABEL_SCRATCH/compile/core/`.

## Result

- `src/lib.rt` compiled with `rattle build --unproved` on the **first try, with no source change**.
  Every contract, ghost field, `#[derive(Drop)]` and linear type stayed as it was.
- New: `check/main.rs`, a self-check (58 checks: escaping, JSON strings, names and tags, numbers,
  percent-coding, urlencoded splitting, HTTP head parsing, path matching, `Href`/`PathBuilder`/
  `QueryBuilder`/`HeaderValue`, `Html`/`Attrs`/`Node`). Built by Rattle, it prints
  `cascabel_core self-check: 58 checks, 0 failed` and exits 0. A failing check exits 1. Three of my
  own expected values were wrong at first (head length, and a segment holding `/`). I fixed the
  expected values; the crate was right.
- New: `scripts/build-unproved.sh` builds the crate and the self-check, then runs the check.
- The rustc proxy still works. The stripped crate plus `check/main.rs` under rustc 2024 gives the
  same 58/0. No change to the proxy was needed.
- No public signature changed.

```
$ scripts/build-unproved.sh
note: this build checks no proof, so no theorem covers it
cascabel_core self-check: 58 checks, 0 failed
real 0m0.254s
```

## `contracts` step on specs/: blocked

`rattle contracts --crate-name cascabel_core ... --antt Lib.antt=specs/Lib.antt src/lib.rt`, with
the `.rti`/`.rtc` interfaces of core and std (made with the `interface` step), stops at once:

```
error: this step needs `--contracts` for each `--interface`
```

So it needs the `.contracts` of core, os, access, global, alloc, heap and std first. Trying the
first of those (`rattle contracts ... --crate-name core library/core/src/lib.rt`) stops with:

```
error: this step needs `--logic-hashes`
```

To get there you would have to rebuild by hand what Bazel's `checked_logic` does: hash about 25
AnTT libraries (antt std/native/collections/seplogic/text plus the Rattle* libraries under
`logic/`), run the `logic` step, then run `contracts` for every library crate. Two of those crates
(core and std) are marked `large`, and Bazel reserves about 3.1 GB each for them. That is the
verification pipeline, which this lane must not run while the bootstrap is still running. No build
tree holds any `.contracts` files we could reuse.

The standalone `antt` can't check the specs either. `antt fmt --check specs/Lib.antt` stops with
`module RattleGenerated: use needs a project file`, because the specs import
`RattleGenerated.Prelude` and `Rattle.cascabel_core.types`. Only the `contracts` step generates
those modules. **So the specs and proofs are still unchecked.**

## Rattle findings

1. **The body of a contract is not parsed in an unproved build.** Only its layout is checked:
   a multi-line `ensures {` must start on the line below its `{`. These all built and ran:
   `ensures { result ≡ specs.no_such_function x }`, `ensures { result ≡ ( ( x }` and
   `ensures { ) ) ] ∀∀ }`. So an unproved build tells you nothing about whether a contract is
   well-formed, and `cascabel_core`'s contracts could still hold syntax and name errors.
2. **`requires` is not checked at run time.** `hex_digit(100)`, whose contract is
   `requires { n < 16 }`, returned 155.
3. **In a plain-Rattle crate, an unproved build has no overflow checks and no bounds checks.**
   - In `.rt` code, `55 + n` with `n = 201` wraps silently: `hex_digit(201) = 0`.
   - In `.rs` (Rust dialect) code, the same kind of overflow panics: `attempt to add with overflow`,
     then SIGILL with exit code 132.
   - An out-of-bounds `b[i]` in `.rt` code reads memory silently (it returned 64 at index 1000 of a
     3-byte array), or segfaults (exit code 139).

   This fits docs/REFERENCE.md: in plain Rattle, arithmetic and indexing are proof obligations,
   and only `#![dialect(Rust)]` turns them into panics. But it means **an unproved cascabel_core
   is not memory-safe on hostile input** unless every index obligation really holds. The rustc
   proxy had bounds checks, which hid this. As evidence (not proof), a 300k-input random test
   ran clean twice: once against the proxy built with overflow checks and bounds checks, and once
   built by Rattle. It covered every parser and span function. Until the proofs run, the server
   should treat the unproved core as unchecked code.
4. **`#[total]` is not checked unproved.** A `#[total]` fn that calls a non-total fn builds, and so
   does a `#[total]` fn with `loop {}`.
5. **A ghost field can be left out of a struct literal.** For example, `Href { bytes }` builds for a
   struct with `ghost safe: {...}`. This matches what the crate assumed.
6. **Linearity is enforced unproved.** Dropping a non-`Drop` struct gives
   `error: a value that can't be dropped is lost here; pass it on, or give its type Drop by a
   derive or a bound`. Type errors are reported in unreached functions too, including in the
   standard library's sources, so the whole crate is checked and not only what `main` uses.
7. **CLI details the docs/scripts didn't say:**
   - `interface` requires `--codegen-output` to end in `.rtc`. The output is `.rti` by convention.
   - `contracts` needs a `--contracts` for each `--interface`, and also `--logic-hashes`.
   - A `.rs` main crate needs no `#![dialect(Rust)]`. `println!`, `vec!` and `assert_eq!` work
     without a `std::` prefix, and so do `std::process::exit` and `core::str::from_utf8`.
8. **Timings** (32 cores, with the bootstrap running alongside):
   - Whole `build` (7 std crates from source, plus cascabel_core and the check): 5–7 s on the
     first, cold run, then **0.25–0.4 s** wall time with `--threads 8` (about 1.0–1.5 s of CPU),
     and 0.77 s with `--threads 1`.
   - The fast rebuilds are not a cache. No cache directory was found, and a copy of the library
     with an edited `core/src/lib.rt` rebuilt just as fast, with a type error in it still caught.
   - The `interface` step alone is much slower than `build`: 11.7 s for core and 10 s for std,
     single-threaded.
   - Errors come back in under 1 s.
9. **Binary sizes** of the self-check: 188,904 B for the dev build and 221,640 B for `-O3`, both
   static-pie and not stripped. The `-O3` build also prints 58/0.

## Files

- `check/main.rs`: new self-check, in Rust dialect.
- `scripts/build-unproved.sh`: new build-and-run script for real Rattle.
- `src/lib.rt`, `specs/`, `proofs/`: unchanged.
