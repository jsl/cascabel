# Rattle findings: Cascabel under the real compiler

> These findings date from the earlier Rattle pin (`3237c149`). With preview.4,
> `rattle build --unproved` checks bounds and arithmetic overflow by default
> outside the standard library. See [Building](docs/building.md#rattle-unproved-no-bazel).

This file covers every place where the real Rattle compiler differed from the docs or from our guesses, merged
from the per-crate reports. The details and the commands are in:
- `core/RATTLE-COMPILE.md`
- `json/RATTLE-COMPILE.md`
- `server/RATTLE-COMPILE.md`
- `client/RATTLE-COMPILE.md` (client_expr, client_js)
- `client/runtime/RATTLE-COMPILE.md` (client_runtime, stopwatch)

Compilers used: `$RATTLE_CHECKOUT/build/stage2/rattle` and, once it existed,
`build/rattle`. Every build was `rattle build --unproved`. No proof, verdict, `contracts` step or
Bazel build was run.

## 1. What compiled, and what it took

| Crate | Dialect | Compiles unproved | Source changes Rattle forced |
|---|---|---|---|
| `cascabel_core` | plain | yes | none |
| `cascabel_json` | plain | yes | none. In `broken/early_return.rt`, `struct Stack` became `pub struct Stack` (§3.5) |
| `cascabel` (server) | Rust | yes | none |
| `client_expr` | plain + `examples.rs` (Rust) | yes | none |
| `client_js` | plain | yes | none. `tests/gen_traces.rs` lost its `#![dialect(Rust)]` (§3.1) |
| `client_runtime` | Rust | yes | `runtime.js` moved into `src/` (§3.2). `Islands::try_add` added (§2.2) |
| `examples/hello` | Rust | yes | none |
| `examples/stopwatch` | Rust | yes | `replay.js` moved into `src/` (§3.2). The duplicate test no longer uses `catch_unwind` (§2.2) |

There were 9 binaries before this round (12 now, §8), and `./build.sh` builds them all with one command:
- `core_check`
- `json_selfcheck`, `json_demo`, `json_bench`
- `hello`
- `expr_self_check`
- `js_self_check`, `gen_traces`
- `stopwatch`

`./check-with-rattle.sh` builds and runs all of them, plus the linearity regression and the Node checks. Its last line is "rattle check: all passed".

No contract, ghost item, `#[total]`, derive or linear type was removed or weakened anywhere.

## 2. Semantics that matter for a web framework

1. **The unproved builds we tested had no run-time bounds or overflow checks in plain Rattle.** They skipped the corresponding proof obligations (REFERENCE.md).
   - `55 + n` with n = 201 wraps silently.
   - `0usize - 1` gives 18446744073709551615.
   - `255u8 + 1` gives 0.
   - An out-of-bounds `b[i]` reads garbage (64, 113, 0) or segfaults (exit 139).

   Rust-dialect `.rs` code panics on the same operations ("attempt to add with overflow", "index out of bounds").

   Repro: add `pub fn probe_idx(b: &[u8], i: usize) -> u8 { b[i] }` to a `.rt` crate and call it out of range from a `.rs` main.

   **Consequence:** the HTTP head parser, the JSON decoder and the island evaluator and compiler are all plain Rattle. In an unproved build they are not memory-safe against hostile input unless every index obligation really holds. Only the proofs, or the rustc proxy (which has bounds checks), turn such a bug into a failure. Mitigations so far:
   - a 300k-input random test of every core parser
   - 200k JSON fuzz inputs compared with a reference decoder
   - a 541,900-step differential walk of the islands

   All are clean, but none of this is a guarantee.

2. **A panic aborts the whole process** (SIGILL, exit 132), even on a spawned thread. REFERENCE.md documents this ("A panic aborts"), but our code had assumed Rust's unwinding.
   - `JoinHandle::join` never returns `Err`.
   - `std::panic::catch_unwind` compiles, but Rattle's std defines it as `Ok(f())`.
   - The server lane killed a live server with one out-of-bounds handler: GET /boom gave exit 132, and the next request found nothing listening.

   Consequences:
   - Thread-per-connection gives no fault isolation.
   - The router's "lock poisoned" branches are dead code.
   - Any reachable panic in a handler is a remote kill switch.
   - The stopwatch self-check's `catch_unwind` test aborted the self-check. It was replaced by `Islands::try_add` plus an out-of-process `--duplicate-island` check.

   Options: a supervisor, or proving the handlers `#[never_panics]`/`#[total]`. This needs a decision.

3. **`requires` is not checked at run time.** `hex_digit(100)` with `requires { n < 16 }` returned 155.

4. **`#[total]` is not enforced unproved.** A total function that calls a non-total one builds, and so does one that contains `loop {}`.

5. **Linearity is enforced unproved, at type checking. This is the key positive result.**
   - `json/broken/early_return.rt`, three versions of the V8 `JSON.parse` early-return bug, is refused with exactly 3 errors, one per function: "a value that can't be dropped is lost here; pass it on, or give its type `Drop` by a derive or a bound". A copy with the documented fixes compiles. The regression is now guarded by both `json/check-with-rattle.sh` and `check-with-rattle.sh`.
   - These mutants of the real decoder were refused:
     - an early `return Err`
     - a `?` with the stack live
     - `Some(_)` on a popped frame
     - an unconsumed `Err(_back)`. A `_name` binding is no escape.
     - an empty unwind loop
     - `derive(Drop)` on only one of `Frame` and `Stack`
   - These were accepted:
     - `derive(Drop)` on both types. Expected, since nothing is linear then.
     - `panic!` with the stack live. A panic is a legal exit, and only `#[total]`'s proof rules it out.
     - `self.finish()` on a non-empty stack. Its `requires frames ≡ []` is unchecked, so the frames leak silently: max RSS grew from 11 MB to 705 MB over 1M rejected inputs, while the self-check still passed. Only the proof catches this.
   - Linearity and type errors are reported for unreachable functions too, including in std.

6. **Ghost fields may be omitted from struct literals in executable code.** For example, `Href { bytes }` compiles when the struct also has `ghost safe`. The crate relied on this.

7. **A cast that does not fit is an unchecked obligation, and its result differs between dev and `-O3` (found by the WebAssembly lane).** In plain Rattle, `n as T` carries the obligation "the number fits" (REFERENCE.md, "Operators need a proof"), which an unproved build drops. `client_wasm`'s signed-LEB encoder sign-extended with `(v as i32) as i64` for `v = 0xFFFFFFFF` (it does not fit `i32`), then took `(x >> 56) as u8` (−1 does not fit `u8`).
   - In a `.rt` crate, built unproved at the default level, the pushed byte was `0`, not `0xFF`. Built with `-O3`, it was `0xFF`. Re-run during integration: `[0, 0]` without `-O3` and `[ff, ff]` with it. The repro is in `$CASCABEL_SCRATCH/wasm/wasm/repro-cast/` (a `.rt` crate, `src/a.rt`, called from a `.rs` main).
   - The same lines in a Rust-dialect `.rs` main print `-1` and `[ff]` at both levels.
   - This is not a miscompile under the documented semantics: the program breaks an obligation that a proved build would refuse. It is the cast analogue of item 1, with one difference: the rustc proxy cannot catch it, because Rust's `as` always wraps.
   - `encode::leb_s32` now computes the sign extension without an out-of-range cast. `client_wasm` still has about 140 other `as` casts in `.rt` code. Every module it emits passes `WebAssembly.validate` and `wasm_check`, and the three-way test passes, but only a proof covers those casts.


## 3. Syntax and dialect differences

1. **`#![dialect(Rust)]` in a `.rs` file is a hard error:** "a `.rs` file's name already picks its dialect". GUIDE.md:37 and REFERENCE.md:81 say the dialect comes from the attribute "or a .rs file", and don't say that using both is refused.
2. **`include_str!` must name a file inside the folder of the crate's root**, and it cannot take its path from a macro: "`include_str!` needs a UTF-8 file inside the folder of the crate's root, and can't get its path from a macro". `"../runtime.js"` from `src/lib.rs` is refused, while `"runtime.js"` and `"assets/x.txt"` are accepted. The docs only say that `include_bytes!` is missing.
   - **Loophole (possible compiler bug):** the check is lexical. A symlink `src/data.txt -> ../data.txt` is accepted, and the file outside the root's folder is embedded. Repro: `inc/data.txt`, plus `inc/src/data.txt` as a symlink to `../data.txt`, plus `inc/src/main.rs` containing `include_str!("data.txt")`; it builds and prints the file.
   - Cascabel does the opposite: the real files are in `src/`, and the old paths are symlinks to them for the Node and browser tests.
3. **Contract text is only layout-checked when unproved.** "antt text of several lines must start below its `{`" fires for a multi-line `ensures { result ≡`. But each of these builds and runs:
   - `ensures { result ≡ specs.no_such_function x }`
   - `ensures { ( ( x }`
   - `ensures { ) ) ] ∀∀ }`

   So "compiles unproved" says nothing about whether the contracts, ghost items, `impl Model` or the specs are well-formed.
4. **A private type in a public signature is a hard error**: "`Stack` is less visible than the item that shows it". rustc only lints it. Here the error also hid the linearity errors.
5. **Mixed dialects in one crate work.** A plain `lib.rt` with `pub mod examples;` picks up `examples.rs` in the Rust dialect.
6. These worked unchanged, though we had flagged them as uncertain:
   - generic `fn` items coerced to fn-pointer types (`runtime_file::<S>`)
   - `impl PathParam for u64`
   - `PhantomData` in plain Rattle
   - `derive(Drop)` on `Node<C>`
   - inherent impls on a single instantiation
   - consuming builders with ghost fields
   - `strip_prefix` and `strip_suffix`
   - `concat!`
   - closures
   - `RwLock` and `LockResult`
   - `TcpListener` with `set_read_timeout`
   - `thread::Builder::stack_size`
   - `Instant`
   - `std::fs::write`
   - `format!("{:016x}")`
   - a cross-crate `const` that calls a `const fn` (with plain `build`; Bazel needs `const_eval = True`)

   No Rust-dialect library method we used was missing.
7. **The typed-handle and opaque-type safety design holds under the real type checker.** Each of these was refused as intended:
   - `b.add(estr, eint)`: "expected `EInt`, found `EStr`"
   - `EInt { id: 3 }` outside the crate: "has no visible field `id`"
   - `Js { bytes: .. }` outside the crate: "has no visible field `bytes`"

## 4. CLI and build pipeline

1. TOOLCHAIN.md's `rattle build` invocation was correct as written.
   - `--library-crates` is a set.
   - Each `NAME=ROOT,DEPS` lists direct dependencies only.
   - A dependency comes before the crates that use it.
2. **Reusing built crates works without Bazel.** `build.sh` follows `bazel/rules.bzl` `_compile`. For each crate it runs three steps:
   - `interface` writes `.rti`, and `.rtc` through `--codegen-output`.
   - `bodies` writes `.rtb`, and `.rtg` through `--export-output`.
   - `object` writes `.rts`. For std this is `-O3` over the `.rtb` files below it, because libraries ship optimized. For our crates it is a dev object over the `.rtg` files below.

   Then `rattle build ... NAME=path/NAME.rti ... bin=main.rs,deps` links. The prebuilt crates take no dependency list, and they must come before the source crates. A type error in a reused crate is still reported, because the crate is re-stepped on every `build.sh` run, and only std is cached (by a compiler-and-library stamp).

   Binaries built this way are larger than whole-source builds, because std is -O3 code: `hello` is 684,544 B against 663,504 B. Both pass every check.
3. `interface` requires `--codegen-output` to end in `.rtc`.
4. The `contracts` step needs `--contracts` for every `--interface`, plus `--logic-hashes`. Producing std's contracts means the logic step plus contracts for all 7 std crates, which is the memory-heavy pipeline. It was not run, so `specs/` and `proofs/` of the Rattle code are unchecked. The standalone `antt` cannot check `core/specs` either, because they need the generated `RattleGenerated.Prelude`.
5. **`build/stage2/rattle` and `build/rattle` produce byte-identical binaries.** Checked with `cmp` on `hello` and `stopwatch` (from source), on the client binaries, and on the `gen_traces` output.
6. **No compiler crash, internal error or warning** in roughly 100 builds across the lanes.

## 5. Timings (32 cores, bootstrap running alongside)

| What | stage2 | final `build/rattle` |
|---|---|---|
| hello, everything from source, `--threads 8` | 5.2 s wall / 20 s CPU | 0.28–0.31 s / 1.1 s CPU |
| hello, `--threads 1` | – | 0.76 s |
| all 9 binaries from source (`REUSE=0`, `--threads 8`) | – | 2.5 s |
| hello + stopwatch from source (`REUSE=0`) | 10.8 s | – |
| `build.sh` cold: std prebuilt once (-O3 objects), 6 crates stepped, 9 links | – | 6.1 s |
| `build.sh` warm: std reused, 6 crates re-stepped, 9 links | – | 0.30 s |
| `build.sh stopwatch` warm | – | 0.20–0.24 s |
| a type error reported | – | 0.25–0.5 s |
| `check-with-rattle.sh` cold, including 10 M Node prim checks | – | 9.2 s |
| `interface` step alone for core / std (single-threaded) | 11.7 s / 10 s | 0.45 s for core |

The final compiler is roughly 7–17 times faster than stage2. Stage2's ~5 s per build comes from compiling std from source every time.

## 6. Size and speed of the output

- **Sizes.** Rattle output is static-pie with no libc:

  | Binary | Rattle dev (from source) | Rattle `-O3` | rustc proxy |
  |---|---|---|---|
  | `hello` | 663,504 B | 757,192 B | 5,248,456 B |
  | `stopwatch` | 687,384 B | 821,008 B | – |
  | `json_demo` | 158,368 B | 175,128 B | 4.5 MB (382 KB stripped) |
  | `core_check` | 188,904 B | 221,664 B | – |

- **JSON throughput** on 1 MB, decode + dispose:
  - Rattle -O3: 2.77 ms (360 MB/s).
  - Rattle dev: 4.82 ms.
  - rustc O3: 5.42 ms.

  Rattle had no bounds checks here (§2.1), and its allocator differed from rustc's. We did not investigate the speed difference.
- **Island differential walk**, 541,900 steps: 1.7 s with Rattle -O3, against 6.7 s with rustc built with overflow checks.
- **Server RSS:** 5.0 MB idle and 12.7 MB after load. It then grows by about 300 KB per 9k GETs, against about 90 KB for the rustc proxy. Not investigated.

## 7. Still unproved or unchecked

- Every `requires`, `ensures` and ghost invariant in `core`, `json`, `client_expr` and `client_js`. They have not even been parsed (§3.3).
- `#[total]` on the JSON decoder and the island evaluator. The panic-freedom and bounds obligations of all plain code.
- `core/specs` and `core/proofs`. `client/js/specs/Agrees.antt` and `proofs/Agreement.antt`, which are holes. The checked spec-level AnTT results listed in the README are unchanged, and they are about specs, not code.
- Bazel builds. Analysis was last run before the include paths moved, and the `BUILD.bazel` files were updated by hand to match.

## 8. This round: typed procedures, server push, cascabel_forms (2026-12-18, branch `next`)

What the new code taught us about real Rattle (unproved builds, `build/rattle`):

1. **Five new crates and binaries compiled with no change forced by the language.** `client_expr::wire`
   (plain), the server's `proc.rs`/`push.rs`/`sse.rs` (Rust dialect), `client_runtime`'s `link`,
   `cascabel_forms` (plain `plan.rt`/`check.rt`/`island.rt` plus Rust-dialect `glue.rs`) and
   `examples/board`, against cascabel-db's four crates read in place. `./build.sh` now builds 12
   binaries in about 6 s cold; `check-with-rattle.sh` runs in 16 s.
2. **`impl Drop` on a dialect type works** (`Subscription` unsubscribes from the hub when dropped).
   `Arc<RwLock<_>>`, `Condvar`, boxed `dyn Fn(...) + Send + Sync` closures stored in the router, and
   one OS thread per event stream all behave as in Rust.
3. **Plain Rattle allows only the `Drop`, `Clone` and `Copy` derives**, so a plain type such as
   `WireIssue` has no `Debug`, and `Record::new(..).unwrap()` does not compile from the Rust
   dialect. Callers use `match` or `.ok().unwrap()`.
4. **No way to make a `&'static str` at run time**: the std has no `Box::leak`/`String::leak`.
   `Procedure::write` takes a `&'static str` name, so `cascabel_forms::glue::form_proc` takes the
   literal name and panics at start-up if it differs from the plan's.
5. **The std has no `env::set_var`**: the board reads `HOST`/`PORT` itself and calls
   `cascabel::serve` with its own listener.
6. **`cfg` on `use` and `fn` items, driven by `--feature CRATE/NAME`, works in a binary crate too**:
   `examples/board` selects `MemBackend` or `SqliteBackend` with `#[cfg(feature = "sqlite")]`;
   `--feature board/sqlite --feature db_sqlite/sqlite` may be given together.
7. **Joining SQLite to an app is practical**: `examples/board/build-sqlite.sh` runs the per-crate
   route (`interface`, `codegen-interface`, `bodies`, `object` for 19 crates, then `imports`, `cc`
   with the system `libsqlite3.so.0`, `link --unproved --image`) in about 4 s. The result is a
   1.58 MB dynamic PIE needing libsqlite3 and libc; the plain `build` route gives a 1.52 MB
   static-pie board on `MemBackend`.
8. **A panic still aborts the process** (SIGILL): `--duplicate-proc`, `--duplicate-chan` and
   `--duplicate-island` are checked out of process, with core dumps disabled by `ulimit -c 0`.
9. **These unproved builds still lacked run-time bounds and overflow checks in plain Rattle.** The new plain code
   (`wire.rt`, `forms/src/*.rt`) guards every index explicitly; the evidence is testing:
   `self_check --walk 100000` (200,000 hostile messages) byte-identical to the rustc proxy (`client/expr`), 53,823 form cases,
   decoder differentials. Not a guarantee.
10. **Nothing new was proved.** Every new `requires`/`ensures` and `#[total]` is drafted and unchecked;
    `forms/` contracts are doc comments marked `DRAFTED CONTRACT, NOT CHECKED`. The checked AnTT
    results are spec-level only: `client/expr` `Examples.antt` 266 admitted (hash vectors and
    `conforms` by `refl`), `client/js` 3830 declarations admitted, `forms` `Board.antt` 19 admitted;
    `client_sound`/`client_sound_full` are typed holes, `island_agrees` is not admitted.
11. **Not run this round:** the rustc proxy scripts (stale for the new surface), Bazel, the
    `contracts` step.

## 9. The WebSocket codec and its verified build (2026-12-18, branch `websocket`)

1. **`data` and `record` are reserved words in clauses.** A parameter or field named `data` compiles
   in an unproved build, but the `.dev` trial fails on any contract that mentions it. `sha1_block`'s
   parameter became `bytes` and `Assembler`'s field became `buf`.
2. **Enum variants in clauses are written `types.Enum.Variant`** (`types.Parsed.Frame h`,
   `types.Event.Message op m`), not `Parsed::Frame`. A struct cannot be constructed in a clause
   (`types.Header.mk` is not a name), so `server_frame`'s contract states its bytes directly.
3. **A `&T` parameter is `x.now` in a clause** (`h.now.len`). The same goes for a local slice in a
   loop invariant (`length now.padded.now`). A loop *measure*, though, sees plain lists
   (`length now.padded - now.at`).
4. **An unproved build compiles contracts without resolving their names.** Misordered spec
   definitions and unknown variants surfaced only at the `.dev` trial. Run the trial early, even
   when the target is an unproved build.
5. **The prover did not know `at + 64` cannot overflow for `at ≤ v.len()` on a `Vec`.** Tested on a
   slice as `s.len() - at >= 64`, it is closed by the tactic.
6. **Loops over shifts are hard; explicit byte terms are easy.** The 64-bit length read and write
   (`b * 2^56 + …`, `len / 2^48 % 256`) closed with the default tactic once the eight-step loops
   were unrolled. A loop invariant over `shift` did not.
7. **A ghost invariant may need strengthening beyond what the code "obviously" keeps.**
   `Assembler::push` starting a new message appends to `buf`. Proving the result short and valid
   UTF-8 required `idle: kind ≡ 0 ⊎ kind ≡ 3 → buf ≡ []`.
8. **Functional proofs of loops over `drop i xs` follow core's `percent_decode`.** `drop_next` from
   `Rattle.core.specs.Lemmas.Unsafe.Elements` plus `drop_of_length-le` from `native.List` give the
   step and end lemmas (`ws/proofs/Lemmas.antt`). The step itself needed a hand-written answer
   (`ws/proofs/Answers.antt`), with goal fields read as `known.push-4.ensures.value` and `×` tuples as
   `.0 .1 .2`.
9. **The verified build is fast for this size**: 739 lines, about 8 s for the trial and about 4 s for
   the warm build. Six mutant builds took 25 s in all, and memory stayed far under 10 GiB.
10. **`#[total]` plain-Rattle code drops into a Rust-dialect shell cleanly.** `server/src/ws.rs`
    calls `cascabel_ws` with no glue beyond `pub use cascabel_ws`.

## 10. Foreign code: rustls through `extern "Rust"` (2026-12-18, branch `lane/tls`)

Details, commands and measurements are in [docs/tls.md](docs/tls.md) and [tls/AXIOMS.md](tls/AXIOMS.md).

1. **`extern "Rust"` links a real crates.io library on the first try.** A spike with three
   imports from our wrapper over rustls exited with the expected code at once. It used `rattle shims`,
   rustc for the shims crate and for a `#![no_main]` image root, `rattle imports`, and
   `rattle link --unproved --image`. Bazel's `rust_deps` with rules_rust's `crate_universe`
   worked too: rustls and ring (including ring's C/asm build script) built under Bazel in 21 s cold.
2. **`crate_universe` needs the root module to be a package.** Without a root `BUILD.bazel`, it
   fails with `Unable to load package for //:MODULE.bazel`. An empty one fixes it.
3. **`rattle shims` needs the interfaces of `core` and `std`.** Without them it fails with
   `this depends on itself, or on an item that has an error` on the first `type` in the block.
   Pass `--interface`/`--codegen-interface` for every crate below, as for `interface`.
4. **`pub` is refused on the `extern` block itself** (`this kind of item can't have that modifier`).
   Put `pub` on each item inside it instead.
5. **What crosses the boundary forces a wrapper crate.** Only scalars, slices of scalars, `&str` and
   opaque boxed types cross, so rustls's own API (`Result`, `Vec`, traits) needs flattening. We wrote 285
   lines of safe Rust, with errors as sticky codes and lengths clamped inside the wrapper. That makes
   the length axioms true by our code, not by rustls's.
6. **A verdict lists only the imports the program reaches.** `tls_verdict` calls 6 of the 19
   functions, and its `.axioms` has those 6 plus the 3 drops. The axiom is load-bearing: without
   `session_feed`'s `result ≤ length input.now`, `8 - took` leaves an open overflow goal.
7. **To strip a joined program, strip its image** (as the FFI README says). That took `hello_tls`
   from 9.9 MB to 2.8 MB. Plain `hello` is 0.9 MB.
8. **In the dialect every declared type is droppable**, so a "must close" TLS stream cannot be
   linear in `.rs`. Typestate by construction still works: `accept`/`connect` return a stream only
   after the handshake.
9. **Supertrait methods in the dialect.** Generic `T: Transport` (where `Transport: Read + Write`) calls
   `read`/`write_all` without importing `Read`/`Write`, in Rattle as in rustc.

## 11. The WebAssembly client under a verified build (2026-12-19, `lane/wasm-p8-p9`, reconciled on main)

`client_wasm` had only been built with `--unproved`, and its specs checked with standalone `antt`.
Its verified builds (main's 488a2bc and the `wasm-p8-p9` lane) surfaced these rules. None of them is
a bug, but each one was learned by failing:

1. **Every file in `specs/` needs a `mod` line in `specs/Lib.antt`.** Without `Lib.antt` no spec
   file is a module, and every `specs.NAME` in a contract is "not found". Standalone `antt` does not
   catch this, because its project file names the modules. `client/shim/specs` had the same problem
   (fixed; its theorem step still fails on `proofs/Lib.antt` and `src/lib.rs`).
2. **A contract's `specs.X` resolves only through `pub from FILE use X` in `specs/Lib.antt`.** A
   module name cannot equal a name it exports: a `Correct` module exporting `Correct` clashes, so the
   file became `Theorem.antt`.
3. **Another crate's `proofs/` cannot be imported.** `Rattle.wasm_spec.proofs.X` is not loadable from
   `client_wasm`. Lemmas that other crates (or other proof files) use belong in `lemmas/`, which is
   `Rattle.CRATE.specs.Lemmas.X`, listed in `specs/Lemmas.antt`, and checked by the contracts step.
4. **Binaries in a library's Bazel package get its `proofs/` (and `specs/`) by default.** Their
   theorem step then fails with "`Rattle.LIB.crate` not found" whenever a proof file names its crate.
   Fix: `specs = [], proofs = []` on the `rattle_binary`.
5. **An explicit `specs = [...]` / `proofs = [...]` list is also a list of what is NOT checked.**
   A file left out of it is invisible to the verified build, and nothing reports it. On main, the
   P3-P7 lemmas sat in `proofs/` but outside the list, so `proved` did not cover them; they are now
   in `lemmas/` and listed. A reviewer should diff the list against `ls specs lemmas proofs`.
6. **A ghost field or contract whose type lives in Type 1 is rejected** ("universe above the
   logic's level"). A record with a predicate field (`StaticOk : List ℕ → Type 0`) is Type 1, so the
   predicates in `Correct` are `Bool`-valued (computable checks), which keeps `Correct : Type 0`.
7. **A hole anywhere in a spec closure fails the contracts step.** That is right, but it means a
   drafted, holey `specs/` blocks every proof in the crate, not only the holey statement.
8. **The trial is not a verdict.** `bazel run :X.dev -- --only PREFIX` with a mistyped prefix proves
   zero goals and "passes". The mutant scripts therefore check the unmutated run first.
9. **`grind` does not unfold a record-typed stack through `push_t`** (wasm_spec's `St`). Pointwise
   lemmas stated on a record pattern (`record { opds = o ; dead = d }`) with `refl` close at once, and
   a pointwise `seq_at` composes them where a higher-order `(st : St) → …` form left `grind` stuck.
10. **`#[total]` is contagious through getters.** A caller of a slice getter that is not `#[total]`
    gets `-ends` / `-allowed` goals for every use; in `client_wasm` 158 of the 406 goals a trial with
    `#[total]` restored produces are of that kind (`client/wasm/PROOF-STATUS.md`).
