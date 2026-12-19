# db_sqlite under real Rattle (2026-12-18)

> **Superseded in part (2026-12-19).** This is the record of the first unproved builds. Since then
> `src/ffi.rs` became `src/ffi.rt` with a contract on every import, every SQLite call goes through
> `c/cascabel_sqlite.c` over checked handle ids (which every image must now contain), and the crate is
> proved under Bazel with conditional verdicts for `verdict/` and `check/`. The self-check count
> is now 7257 with SQLite (6811 MemBackend only). See PROOF-STATUS.md and
> ../../docs/sqlite-verification.md.

Compiler: `$RATTLE_CHECKOUT/build/rattle` (the final bootstrap compiler), with
`build/stage2/rattle` for one comparison. Unproved builds only; no Bazel, no verdict, no
theorem. All build output went to `$CASCABEL_SCRATCH/compile/db-sqlite/`.

## Result

| Route | Command | Result |
|---|---|---|
| MemBackend only (no C) | `scripts/build-unproved.sh $RATTLE_CHECKOUT/build/rattle $RATTLE_CHECKOUT/.. $CASCABEL_SCRATCH/compile/db-sqlite/mem` | 0.3 s wall, no warnings. Binary 660,552 B static-pie. `self-check: all passed (6811 checks)`, 20/20 runs, ~28 ms each |
| Same, `build/stage2/rattle` | same script, stage2 binary | 5.4 s wall; byte-identical binary |
| Same, `RATTLE_FLAGS=-O3` | | 0.55 s; 731,392 B; 6811/6811 |
| SQLite, system `libsqlite3.so.0` (3.45.1) | `SQLITE=system scripts/build-ffi.sh … OUT` | ~4 s for all Rattle steps; dynamic PIE (needs libsqlite3, libc, libm). `self-check: all passed (6963 checks)`, 10/10 runs, ~0.5 s each |
| SQLite amalgamation 3.55.0 compiled in | `SQLITE_AMALGAMATION=…/sqlite3.c scripts/build-ffi.sh … OUT` | 17.5 s (13.3 s of it is `cc -O2 sqlite3.c`); 2,295,632 B, needs only libc. 6963/6963, 10/10 runs |
| Amalgamation, fully static glibc image | `IMAGE_LDFLAGS=-static …` | statically linked ELF, 4.3 MB, 6963/6963 |
| `MODE=dev` / `baseline` / `o3` (system lib) | `MODE=… SQLITE=system scripts/build-ffi.sh …` | all 6963/6963. Sizes 1,030,704 / 1,959,312 / 1,084,928 B; run 519 / 714 / 489 ms (proxy: 574 ms, 5.3 MB) |
| Proxy (rustc) | `scripts/rustc-check.sh` and `../check-with-rustc.sh` | still all passed (6963 checks; whole workspace passes) |
| Bonus: `examples/notes` (not this lane's code) with SQLite | ad-hoc steps in `$CASCABEL_SCRATCH/compile/db-sqlite/ffi/notes` | `example[mem]: all passed (22 checks)`, `example[sqlite]: all passed (22 checks)` |

6963 is the proxy's count: the SQLite conformance suite, differential(Mem, SQLite) and the SQLite
stress test all ran against real SQLite in a Rattle-built program. 6811 = MemBackend-only (the
differential runs Mem against Mem).

## Source changes

Only one thing had to change for Rattle, and it is not a language problem: the front end and
type check accepted all 2,636 lines (including `ffi.rs`, unchanged) on the first try. The only
error was at link:

```
error: the program calls foreign code through `sqlite3_libversion`, so it needs an `--image`
```

So the SQLite backend is now behind `feature = "sqlite"` (`#[cfg]` on `mod conn`, `mod ffi`, the
re-export, `selfcheck::test_backend`, and the SQLite statements of `self_check_counted`). No
contract, test, ghost or `#[total]` was touched (the crate has none of the last three; it is
plain Rust dialect). `proxy-build.sh` passes `--cfg 'feature="sqlite"'`, so the proxy builds what
it built before. `BUILD.bazel` gained `crate_features = ["sqlite"]` (the real attribute name, in
`bazel/rules.bzl`). Scripts `build-ffi.sh` and `fetch-sqlite.sh` were rewritten from the guessed
versions into ones that ran.

## Rattle findings

1. **`rattle build` cannot link foreign code.** It says the program "needs an `--image`", but
   `build --image` is refused: `error: only \`link\` and \`verdict\` take an \`--image\``. The
   only route is the per-crate steps by hand (or Bazel). The earlier guess (from
   `steps.rt link_inputs`) that `build` accepts `--image` was wrong. Repro: any crate with an
   `unsafe extern "C"` block that is called, e.g. this crate with `--feature db_sqlite/sqlite`.
2. **`--unproved` is accepted only by the steps that write an executable** (`build`, `link`):
   `interface`/`object`/`imports` with it fail with "only a step that writes an unproved
   executable takes `--unproved`". The earlier guessed script passed it everywhere.
3. **Output file extensions are enforced, but only some.** `--export-output X.export` fails with
   "doesn't end in `.rtg`". `interface --output X.interface`, `codegen-interface --output
   X.codegen-interface` and `object --output X.object` are accepted (bootstrap/steps.sh uses those
   names). The script now uses the Bazel names: `.rti .rtc .rtb .rtg .rto`.
4. **The working by-hand pipeline** (from `bazel/rules.bzl` `_compile`/`_optimize` and
   `bootstrap/steps.sh`), all with `--library-crates core,os,access,global,alloc,heap,std` and
   `--feature db_sqlite/sqlite`:
   - per crate, with `--interface D.rti --codegen-interface D.rtc` of each *direct* dependency:
     `interface ROOT`, `codegen-interface ROOT`, `bodies --export-output N.rtg ROOT`, then
     `object N.rtb` + the `.rtg` of every crate transitively below (dev), or `object N.rtb` +
     every `.rtb` below with `-O3`, or `object --baseline ROOT` with the interfaces;
   - `imports --crate-name check --output imports.o *.rto`;
   - `cc imports.o sqlite3.o -lpthread -lm -o image`;
   - `link --unproved --foreign-stack 1048576 --crate-name check --output check --image image *.rto`.
   `-O3` objects print "note: this code is specialized, so no theorem covers it" per crate.
5. **The image may be glibc.** "Rattle targets Linux without glibc" is about Rattle's own
   binaries; the joined program uses whatever libc the image has. Plain Ubuntu `gcc` 13.3 with
   glibc worked as a dynamic PIE image, with a dynamic `libsqlite3.so.0`, and as a fully
   `-static` image. No musl toolchain was needed (none is installed: no `musl-gcc`,
   `/usr/lib/musl`). The joined executable keeps the image's build id, as the README says.
6. **`--foreign-stack` is a guaranteed minimum, not a limit.** With the system SQLite this
   workload passed at the default (100 KiB), 16384, 4112 and even `--foreign-stack 1000` (no
   error, though the README says the room is never under 4,112 bytes, so it is presumably
   raised silently). 1 MiB is kept in the script because SQLite's documented worst case is larger
   than 100 KiB.
7. **The FFI subset matched the README.** The block of `*mut c_void` handles, `*mut *mut c_void`
   out-parameters, `*const c_char` + explicit lengths, `isize` for `SQLITE_TRANSIENT` and `i64`
   / `f64` returns needed no change; `std::ffi::{c_char, c_int, c_void}` exist. (Superseded for
   the proved crate: `src/ffi.rt` now takes `u64` handle ids that `c/cascabel_sqlite.c` checks;
   see docs/sqlite-verification.md.)
8. **`cfg` works as in Rust in `.rs` files**: on `mod`, `use`, `pub use`, `fn`, and on
   statements and expression statements inside a body (`#[cfg(...)] match …`,
   `#[cfg(not(...))] all.absorb(…);`), driven by `--feature CRATE/NAME`. `#[allow(dead_code)]` is
   accepted. As the sibling lanes saw, there are no unused-import or dead-code warnings: with the
   feature off, `ScratchFile`, `SystemTime` and friends are unused in effect and nothing is said.
9. **Speed and size.** The final compiler: 0.3 s for the whole MemBackend build including std;
   stage2 5.4 s (~18x), byte-identical output. The FFI route's Rattle steps take ~4 s because each
   of 11 crates runs 4 separate processes that each re-read their dependencies' interfaces (std is
   ~1 MB of interface); compiling the SQLite amalgamation with `cc -O2` (13 s) dominates the
   amalgamation route. Dev-built binaries are ~5x smaller than the rustc proxy's; the baseline
   generator's are ~2x larger than dev and ~40% slower on this workload.
10. **No `.rti` beside `build` output** (as the sibling lanes found), so downstream crates still
    pass db_sqlite as source; the by-hand pipeline does write `.rti`/`.rto` files that could be
    reused.

## SQLite amalgamation

`scripts/fetch-sqlite.sh $CASCABEL_SCRATCH/compile/db-sqlite/amalgamation` fetched
`https://www.sqlite.org/2026/sqlite-amalgamation-3550000.zip` and checked it against the
`PRODUCT,3.55.0,2026/sqlite-amalgamation-3550000.zip,3076745,d1ae05ff…4214` line of
`https://www.sqlite.org/download.html`: size 3,076,745 B and SHA3-256
`d1ae05ff834bde94ce8d795034d3727ea12fae09711b96703539ba580b824214` both matched. download.html
lists a hash only for the current release, so the 3.45.1 the proxy links could not be fetched with
a published hash; 3.55.0 passes the same 6963 checks (including the 1811 RESTRICT code and the
3091 STRICT datatype code). Nothing was vendored into this tree.

## Not done / open

- No Bazel build of `BUILD.bazel`; no verdict with `--axiom db_sqlite::ffi::*`.
- **Resolved later on 2026-12-18:** `../build.sh` now builds `check_sqlite` and `notes` through the
  by-hand image route (6963 and 22/22 + 22/22). The text below is what this lane saw.
- `../build.sh` (repo root, not this lane, not edited) uses plain `rattle build`. Its `libs`
  target now builds `check_sqlite` as the MemBackend-only binary. Its `notes` target fails, as it
  did before this change, but now earlier: `error: nothing named \`sqlite_version\` is in scope`
  / `nothing named \`SqliteBackend\` is in scope` at `examples/notes/src/main.rs:31` (before, it
  would have stopped at the "needs an `--image`" link error). `notes` needs
  `--feature db_sqlite/sqlite` plus the by-hand image route of `scripts/build-ffi.sh`; that route
  was shown to work for `notes` (table above).
