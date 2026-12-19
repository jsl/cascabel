# What real Rattle said about cascabel-db (2026-12-18)

cascabel-db was written before any Rattle compiler existed and was checked only through a rustc
proxy (contracts stripped, compiled as Rust). On 2026-12-18 the bootstrap produced a compiler, and
every crate was built with it in **unproved** mode. This file merges the four per-crate reports
(`schema/`, `query/`, `sqlite/`, `runtime/` `RATTLE-COMPILE.md`, which keep the full detail and
the probe locations) with what the integration step found (examples/notes, `./build.sh`).

Compilers: `$RATTLE_CHECKOUT/build/rattle` (the final bootstrap compiler) and
`build/stage2/rattle`. No Bazel build, `theorem`, `verdict`, `logic` or `contracts` step was run.
All output went under `$CASCABEL_SCRATCH/compile/`.

## Results

`./build.sh --run` (final compiler, SQLite 3.55.0 amalgamation compiled into the image):

| Binary | Route | Size | Result |
|---|---|---|---|
| `check_schema` | `rattle build --unproved` | 484,400 B static-pie | `self-check: all passed (261 checks)` |
| `check_query` | `rattle build --unproved` | 543,688 B static-pie | `self-check: all passed (240 checks)` |
| `check_runtime` | `rattle build --unproved` | 831,360 B static-pie | `self-check: all passed (92 checks)` |
| `integration` (db_runtime over MemBackend) | `rattle build --unproved` | 710,040 B static-pie | `integration: all passed (13 checks)`, 43 real Busy retries |
| `check_sqlite_mem` (no `sqlite` feature) | `rattle build --unproved` | 660,560 B static-pie | `self-check: all passed (6811 checks)` |
| `check_sqlite` (`--feature db_sqlite/sqlite`) | per-crate steps + `link --unproved --image` | 2,295,632 B PIE, needs only libc | `self-check: all passed (6963 checks)` (the proxy's count) |
| `notes` (examples/notes) | per-crate steps + `link --unproved --image` | 2,703,264 B PIE, needs only libc | `example[mem]: all passed (22 checks)`, `example[sqlite]: all passed (22 checks)` |

- `notes` runs 8 writer and 4 reader threads per backend over two pools on one database. It passed
  10 of 10 repeated runs on both backends (mem: 61–65 Busy retries and about 19,000–26,000 checked
  reader snapshots per run; SQLite: 0 Busy retries, 47,000–106,000 snapshots). SQLite shows 0
  retries under the proxy too: its 5 s busy timeout absorbs the contention inside SQLite.
- The same `notes` linked against the system `libsqlite3.so.0` (3.45.1, `SQLITE=system`) is
  1,438,320 B and passes 22/22 on both backends.
- `RATTLE_FLAGS=-O3 SQLITE=system ./build.sh --run`: every binary passes with the same counts.
- The stage2 compiler builds every one of the 7 binaries **byte-identically** (checked with `cmp`).
- The rustc proxy (`./check-with-rustc.sh`) still passes every step, including antt.
- No source change in any crate was needed for the language. The one forced change was at link
  time (finding 10): the SQLite backend moved behind `feature = "sqlite"`. No contract, ghost
  field, `#[total]`, `Drop` derive or test was removed or weakened.

## Timings

| Job | final `build/rattle` | `build/stage2/rattle` |
|---|---|---|
| one `rattle build --unproved` (std + all needed crates from source + the binary) | 0.27–0.5 s wall | 4.9–6.7 s wall |
| per-crate steps for 11 library crates (`--feature db_sqlite/sqlite`, 4 processes each) | about 4 s | about 70 s |
| `cc -O2 sqlite3.c` (the amalgamation, not Rattle) | 13 s | 13 s |
| `./build.sh` all 7 binaries, cold (amalgamation compiled) | 19 s wall | 1 min 53 s wall |
| `./build.sh` all 7 binaries, `sqlite3.o` cached | 6.5 s wall, including running everything | |

The final compiler is 11–23x faster than stage2 on wall time. Rattle dev binaries are 5–10x
smaller than the proxy's (e.g. 484 KB against 4.9 MB for check_schema; 2.7 MB with SQLite inside
against 5.6 MB for the proxy's notes, which links SQLite dynamically).

## Findings: where real Rattle differed from the docs or from our guesses

### What an unproved build checks, and what it does not

1. **The language front end accepted every crate as drafted, on the first try, with no errors
   and no warnings.** That includes `.rt` modules mixed with `.rs` modules in one crate,
   `#![targets("x86_64-linux")]`, `#[derive(Drop, Clone)]`, 204 `#[total]` attributes,
   one-line `requires`/`ensures` clauses in antt syntax, named postconditions (`ensures q1 { … }`),
   `old.x`/`new.x` in contracts, `ghost NAME: { … },` struct fields and struct literals that omit
   them, `Backend: Send + Sync + 'static` traits, `macro_rules!` expanding to methods inside an
   `impl`, `std::thread` with `Arc`/`Mutex`/`Condvar`/atomics, and the whole FFI block of
   `sqlite/src/ffi.rs`.
2. **Contract text is checked only for layout, not meaning.** In unproved mode:
   - `ensures { specs.no_such_thing_xyz result }` (unknown name) is accepted;
   - `ensures { pos 1 ≤ℤ ( result }` (unbalanced paren inside the antt) is accepted;
   - a ghost field naming an undefined variable is accepted;
   - an unclosed `{` is caught: `error: this brace is never closed`;
   - a multi-line block that starts on its `{` line is rejected:
     `antt text of several lines must start below its {`. All cascabel-db clauses are one line,
     so neither rule fired.

   So **no cascabel-db contract has been checked by any Rattle tool.** That needs the `logic` step
   over the antt library plus the `contracts` of all 7 std crates; none is on disk and Bazel sizes
   them at 1.2–3.1 GB each, so they were not run while the bootstrap was running.
3. **`#[total]` is not enforced in unproved mode.** `#[total] fn f(n: u64) -> u64 { loop {} }`,
   `{ f(n) }` (unbounded recursion) and `{ panic!("x") }` all compile and run.
4. **Plain-Rattle (`.rt`) arithmetic, indexing and `as` have no run-time check in an unproved
   build** (documented in `docs/REFERENCE.md:403-411`, easy to miss). `i64::MAX + 1` in a `.rt`
   file printed `-9223372036854775808` and exited 0; the same code in a `.rs` file panics
   (`attempt to add with overflow`) and dies by SIGILL. The crates' rule "no `+`, `[i]` or `as` in
   `.rt`" is therefore enforced only by review; a grep found none (only `/` and `%` by nonzero
   constants in db_schema).
5. **What IS enforced in unproved mode** (probes in `$CASCABEL_SCRATCH/compile/final/probe/`
   and the runtime lane's probe folder):
   - private fields: building `ValidRow { … }` or `Row { … }` outside db_schema gives
     ``error: `ValidRow` has no visible field `def` ``;
   - ghost fields are invisible to exec code: ``error: `&Row` has no visible field `conforms` ``
     (the message does not say "ghost");
   - the read-only transaction: calling `tx.insert` inside `db.read(…)` gives
     ``error: `&mut ReadTx<MemConn>` has no method `insert` in scope``;
   - the retry-safe transaction closure: `db.transaction(move |tx| { tries += 1; … })` gives
     ``error: this closure changes what it captures, so it isn't `Fn` ``;
   - `Send` at `thread::spawn`: ``this closure captures `r`, but `Rc<u64>` doesn't implement `Send` ``.
6. **No unused-variable, unused-import or dead-code warnings at all**, even when a disabled
   feature leaves code unused. The proxy's `#![allow(dead_code, unused)]` hid nothing.

### Dialect

7. **`.rs` files get the Rust dialect automatically** (no attribute needed); in them overflow
   panics and `println!` needs no `use`.
8. **`dyn FnOnce` needs no `+ Drop` in the Rust dialect** (this was our main open risk).
   `Box<dyn FnOnce() -> u64>` is silently widened to
   `dyn FnOnce<(), Output = u64> + Drop + Unconditional`; an explicit `+ Send + Drop` is also
   accepted. The runtime's job type compiles unchanged under both Rattle and rustc. Dropping an
   unrun boxed job runs its captures' destructors, as in Rust; shutdown relies on this.
9. **A panic in any thread aborts the whole process** (SIGILL, exit 132, after
   `panicked at …`). `JoinHandle::join()` never returns `Err` and `Mutex` poisoning is never
   observable, although `LockResult`/`PoisonError` exist so `.lock().unwrap()` compiles. The
   runtime's panic-to-`Closed` path is reachable only under the proxy.
   `Condvar::wait_timeout`, `thread::Builder::name().stack_size().spawn`,
   `available_parallelism`, `AtomicU64`, `VecDeque` and `macro_rules!` in `impl` all work.

### Driver and foreign code

10. **`rattle build` cannot join foreign code.** A program that calls an `extern "C"` function
    fails with ``the program calls foreign code through `sqlite3_libversion`, so it needs an
    `--image` ``, and `build --image` is refused: ``only `link` and `verdict` take an `--image` ``.
    Our guess that `build` takes `--image` was wrong. The only route is the per-crate steps (or
    Bazel), which `./build.sh` now drives:
    - per crate, given `--interface D.rti --codegen-interface D.rtc` of each direct dependency:
      `interface`, `codegen-interface`, `bodies --export-output N.rtg`, then `object N.rtb` plus
      the `.rtg` of every crate transitively below (or, with `-O3`, their `.rtb`);
    - `imports *.rto` → `imports.o`; `cc imports.o sqlite3.o -lpthread -lm -o image`;
    - `link --unproved --foreign-stack 1048576 --image image *.rto`.

    Hence the one source change: db_sqlite's SQLite backend is behind `#[cfg(feature = "sqlite")]`
    so that its MemBackend-only build, and the binaries that use only MemBackend, still go through
    plain `rattle build`. `cfg` driven by `--feature CRATE/NAME` works as in Rust on `mod`, `use`,
    `fn` and statements.
11. **Flags are per step and rejected elsewhere.** `--unproved` is accepted only by `build` and
    `link` ("only a step that writes an unproved executable takes `--unproved`"). `-O3`, `--fuel`
    and `--baseline` only by `build`, `object` and `verdict` ("only `build`, `object` and `verdict`
    take `--fuel`, `-O3` or `--baseline`"), so `./build.sh` passes `RATTLE_FLAGS` to `object` only
    on the foreign-code route. `-O3` objects print `note: this code is specialized, so no theorem
    covers it`.
12. **Output extensions are enforced only for some outputs**: `--export-output X.export` fails
    ("doesn't end in `.rtg`") but `.interface`, `.codegen-interface` and `.object` are accepted.
    We use the Bazel names `.rti .rtc .rtb .rtg .rto`.
13. **The image may be ordinary glibc.** Ubuntu gcc 13.3 worked with a dynamic `libsqlite3.so.0`,
    with the amalgamation compiled in, and fully `-static`. "Rattle targets Linux without glibc"
    applies to Rattle's own runtime, not the joined program. Plain `build` output is static-pie;
    joined output is a dynamic PIE that needs only the image's libc.
14. **`--foreign-stack` is a guaranteed minimum, not a cap**: the SQLite workload passed with the
    default 100 KiB and even with `--foreign-stack 1000`, which is accepted silently although the
    docs say the room is never under 4,112 bytes. We keep 1 MiB.
15. **The documented FFI subset matched exactly**: `*mut c_void` handles, `*mut *mut c_void`
    out-parameters, `*const c_char` plus explicit lengths, `isize` for `SQLITE_TRANSIENT` and
    `std::ffi::{c_char, c_int, c_void}` needed no change.
16. **`build` writes no `.rti`**, so every upstream crate is passed again as source
    (`NAME=ROOT,DEP,…`); that costs under a second with the final compiler. The per-crate route
    does write reusable `.rti`/`.rto` files.
17. **There is no `rattle --version`**; it prints the usage text, so the compiler that built a
    binary has to be recorded by path (and mtime).
18. **Output is deterministic**: stage2 and the final compiler produce byte-identical
    executables for every binary here, on both routes.

### Not a Rattle issue, but worth knowing

- SQLite: download.html publishes a SHA3 only for the current release, so the 3.45.1 the proxy
  links could not be fetched with a published hash; 3.55.0 (size and SHA3-256 verified) passes
  the same 6963 checks.
- A stress loop of the form `(timeout ./check || echo FAIL) &` miscounts failures because bash's
  job-control "Done (… || echo FAIL)" lines match the grep; write each run to its own file.

No compiler crash or miscompilation was found.

## Still open

- No contract is checked (finding 2): run `logic` + `contracts` once memory allows.
- `#[total]` is unchecked (finding 3), and `.rt` arithmetic is unchecked at run time in unproved
  builds (finding 4).
- `proofs/*.antt` and `specs/Bridge.antt` are drafts; only the spec-level `specs/Lib.antt` and
  `proofs/SpecFacts.antt` are admitted by antt.
- Bazel (`MODULE.bazel`, every `BUILD.bazel`) has never run; no program has a verdict, and any
  program that links SQLite can get at best a conditional one (`--axiom db_sqlite::ffi::*`).
