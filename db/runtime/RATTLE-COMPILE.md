# db_runtime: first compile with real Rattle (unproved)

Date: 2026-12-18.
Compilers: `$RATTLE_CHECKOUT/build/rattle` (final) and `build/stage2/rattle`.
All output is in `$CASCABEL_SCRATCH/compile/db_runtime/`.

## Result

| What | Command | Result |
|---|---|---|
| db_runtime + check | `scripts/build-unproved.sh $RATTLE_CHECKOUT/build/rattle $RATTLE_CHECKOUT/.. $CASCABEL_SCRATCH/compile/db_runtime/final` | Compiled on the first try with no errors and no warnings. The only output is `note: this build checks no proof, so no theorem covers it`. The binary printed `self-check: all passed (92 checks)`. |
| same, stage2 compiler | same, with `build/stage2/rattle` and `.../stage2` | Passed, and the binary is byte-identical to the final compiler's (`cmp`). |
| same, `-O3` | `RATTLE_FLAGS=-O3 scripts/build-unproved.sh ... .../o3` | Passed 92/92. |
| integration over db_sqlite `MemBackend` | `scripts/integration-unproved.sh $RATTLE_CHECKOUT/build/rattle $RATTLE_CHECKOUT/.. .../integration2` | Compiled. The binary printed `integration: all passed (13 checks)` with about 42–44 real `Busy` retries per run. |
| rustc proxy | `scripts/rustc-check.sh $CASCABEL_SCRATCH/compile/db_runtime/proxy-scratch` | Still passes 92/92. |

The whole crate is Rust-dialect `.rs`. Nothing in `src/`, `check/` or `integration/` was changed.

## Runs

- `final/check`: 30 of 30 sequential runs passed. Each run takes about 0.22 s wall, most of it
  backoff sleeps.
- Concurrent stress: 6 rounds of 8 processes at once, for both `final/check` and `o3/check`. All
  96 of 96 runs passed (32-core host). Each run also includes the in-process stress case: 8
  threads × 60 mixed operations over 4 reader threads plus the writer, with every 7th write
  begin `Busy`.
- `integration`: 22 of 22 runs passed. It was built against `../sqlite/src/lib.rs` as it stood at
  18:45. The `sqlite` feature (FFI) is off, so the build needs no C link.
  Rebuilt by the root `../build.sh` against the final db_sqlite later the same day:
  `integration: all passed (13 checks)` (43 Busy retries).

## Times and sizes

| Build | Wall | User | Binary |
|---|---|---|---|
| final `build/rattle` | 0.51 s | 2.0 s | 831,352 B static-pie |
| stage2 | 5.9 s | 40.0 s | identical |
| final, `-O3` | 0.67 s | 3.4 s | 766,456 B |
| integration (final) | 0.29 s | 2.0 s | 710,040 B |
| rustc proxy check | 2.0 s | — | 5,916,832 B |

All Rattle times include compiling core..std, db_schema and db_query from source.

## Rattle findings

1. **`dyn FnOnce` needs no `+ Drop` in the Rust dialect.** This was the README's main open risk.
   In a `.rs` file, `Box<dyn FnOnce() -> u64>` is silently widened to
   `dyn FnOnce<(), Output = u64> + Drop + Unconditional`, as the error text shows (probe
   `nosend_box`). An explicit `Box<dyn FnOnce() -> u64 + Send + Drop>` is also accepted (probe
   `explicit_drop`). So `type Job<C> = Box<dyn FnOnce(&mut C, &Schema, &[StoreRule<C>]) + Send>`
   compiles unchanged, and Rattle and rustc share one spelling.
2. **`Send` is enforced at `thread::spawn` in unproved mode**, with clear messages:
   - `this closure captures `r`, but `Rc<u64>` doesn't implement `Send`` (probe `send_rc`);
   - `this closure captures `j`, but `Box<dyn FnOnce<(), Output = u64> + Drop + Unconditional>` doesn't implement `Send`` (probe `nosend_box`).

   Unlike contracts and `#[total]`, which the other lanes found unchecked in unproved mode, this
   check is real.
3. **A panic in a spawned thread aborts the whole process.** It never reaches `join`. Probe
   `thread_panic` prints `panicked at ...: boom in worker`, then the process dies by SIGILL
   (exit 132). `JoinHandle::join() -> Result` never returns `Err`, and `Mutex` poisoning can never
   be observed. This matches REFERENCE.md "A panic aborts". For this crate it means the
   panic-to-`Closed` path (a dropped `Reply` resolving to `Closed`) is reachable only under the
   proxy. The README already said so; it is now confirmed. The dialect still declares
   `LockResult`/`PoisonError` (library/std/src/lang/rust/sync.rt), so `.lock().unwrap()` compiles.
4. **Dropping an unrun `Box<dyn FnOnce + Send>` runs the destructors of its captures**, as in Rust
   (probe `drop_unrun`: `guard 1 dropped`, `guard 2 dropped`). The shutdown path relies on this:
   it drains queued jobs so that each `Reply` drop guard resolves its ticket.
5. These all compile and behave as expected:
   - `Condvar::wait_timeout` (probe: `timed_out=true elapsed_ms=50` for a 50 ms wait);
   - `thread::Builder::name(..).stack_size(64 KiB).spawn`, and `thread::current().name()`
     (probe `builder_stack`);
   - `available_parallelism`, `ThreadId ==`, `AtomicU64`/`AtomicUsize`, `VecDeque`,
     `std::mem::replace`, `Instant::checked_add` and `matches!`.
6. `macro_rules!` that expands to method definitions inside an `impl` block works (probe
   `macro_impl`, and the crate's `ReadTx`/`WriteTx` read methods).
7. Speed: the final compiler is about 11x faster than stage2 on wall time (0.51 s vs 5.9 s) and
   about 20x on CPU. Output is deterministic across the two (byte-identical). The binary is about
   7x smaller than the proxy's.
8. `build` writes no `.rti`, so every upstream crate is passed as source. The cost is well under a
   second.
9. A pitfall on our side, not a Rattle bug. A first stress loop of the form
   `(timeout ./check || echo FAIL) &` reported 48/48 "FAIL", because bash's job-control `Done
   (... || echo FAIL)` lines matched the grep. Write each run's output to its own file instead.

Probe sources and a runner are in `$CASCABEL_SCRATCH/compile/db_runtime/probe/`. To rerun one:
`run.sh SRC OUT`.

## Changes made

- `scripts/build-unproved.sh`:
  - the header now says the script has run;
  - it exits 2 if the compiler is missing;
  - it passes `${RATTLE_FLAGS}` through.
- New `scripts/integration-unproved.sh`, the Rattle route for the integration test.
- README: the "How to run" table, the Status section, and the open-risks section (now "former
  open risks", all resolved).
- BUILD.bazel: a comment.
- No contracts, ghost code, linearity or tests were touched. The crate has no contracts.

## Not done

- Bazel and verified builds.
- The SQLite FFI backend under this runtime.
- The proxy `integration-mem.sh`, which still depends on the sqlite lane's proxy script.
