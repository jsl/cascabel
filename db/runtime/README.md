# db_runtime

The concurrent runtime of cascabel-db (DESIGN.md section 7). It runs one writer thread and N reader
threads, and each thread owns one backend connection, which it replaces if it breaks. Bounded queues give
back-pressure, and tickets act as join handles. A write transaction is retried on `Busy` with
exponential backoff, checked against the store rules before commit, and rolled back on any error.
The crate is written in the Rust dialect (only `.rs` files). It uses only `std::sync::{Arc, Mutex,
Condvar}`, atomics, `VecDeque`, `std::thread` and `std::time`. It does not use `mpsc` or `async`. It
depends on `db_query` and `db_schema` only, not on `db_sqlite`.

## API

```rust
let mut db = Db::open(backend, schema, rules, default_config())?; // writer first, then readers
db.migrate(MigratePolicy::Safe)?;                                // one write transaction (&mut)
let id = db.transaction(move |tx| tx.insert(&valid_row))?;       // Fn: rerun on Busy
let n  = db.read(|tx| tx.count(ENTITY, Filter::All))?;           // one snapshot, FnOnce
let t: Ticket<u64> = db.submit_read(|tx| tx.count(ENTITY, Filter::All)); // non-blocking hand-off
let n  = t.wait_timeout(50)?;                                    // Timeout; the job still runs
db.try_submit_transaction(work)?;                                // QueueFull instead of blocking
db.stats();  db.shutdown();                                      // shutdown is idempotent
let r: DbReader<_> = db.reader();                                // Clone, read-only
let w: Db<_> = db.split();                                       // another write handle (&mut)
```

- **The write capability.** `Db` is not `Clone`; `transaction`, `submit_transaction`,
  `try_submit_transaction`, `migrate`, `split` and `shutdown` take `&mut self`, so code holding
  only `&Db` (a read handler's `&S`) can read but not write. `DbReader` reads only. See
  [../README.md](../README.md#the-write-capability) and `broken/` (5 demos the root
  `check-with-rattle.sh` requires Rattle to refuse).

- `ReadTx` has `schema`, `get`, `get_by`, `select`, `referencing` and `count`. `WriteTx` has those
  plus `insert`, `update`, `delete` and `delete_where`. They are the `db_query::store` functions
  without `conn` and `schema`. Neither exposes the connection, a `Statement`, or `begin`/`commit`.
- Building blocks: `BoundedQueue<T>` (MPMC, two condvars), `Ticket<R>`/`Reply<R>` (a one-shot slot,
  `ticket()` makes a pair), `RetryPolicy` and `backoff_ms`.
- Write loop (per attempt): `begin(Write)` → `work` → `check_rules` → `commit`. A `Busy` from any
  of these steps rolls back, sleeps `backoff_ms(attempt)` and reruns `work`. When the attempts run
  out, the result is `Busy`. Any other error, including `Rule(name)`, rolls back and is returned
  unchanged; if the session is lost during the commit, the outcome is unknown ("Lost connections",
  below). A failed rollback is ignored.
- Reads: `Busy` is retried only at `begin`. `work` runs at most once, and the read transaction is
  always rolled back.
- **Lost connections.** After each job the worker asks `Connection::is_broken()`. A broken
  connection is dropped, and the next job opens a new one through the backend, which the pool keeps.
  - A job is never rerun because its connection died. The caller gets the error.
  - **An error from a commit whose reply was lost does not mean the commit failed.** The rows may
    be there, or may still appear: after a reply timeout the old session can be finishing the
    commit. Check inside the same `transaction` that would write them again, not with `read`: a
    write transaction first takes the lock the old session holds. The PostgreSQL backend closes the
    session itself when the server answers the commit with an error that leaves this open (for
    example SQLSTATE 40003), so that case counts as a lost session, in the report and for the wait
    between attempts (below).
  - `transaction_reported` is `transaction_with` whose error also says whether COMMIT was tried and
    whether the session was lost (`TxFailure`). Only `commit_tried == false` is certain to have
    written nothing, provided that no store rule ends the transaction itself (rules are trusted code)
    and that the backend reports `Busy` only for a transaction that did not commit. COMMIT
    counts as tried also when the backend does not send it, because a failed statement had lost the
    transaction and `work` went on after it (`db/query/src/backend.rs`); nothing was committed then. Like
    `transaction_with`, it reruns `work` only after `Busy`, never because the connection died.
  - An idle session's loss is found by the next job on it, which fails. Later jobs reconnect.
  - A worker without a connection fails its jobs with the last connect error, and their work never
    starts. Attempts are spaced 10 ms to 1 s apart per worker, so recovery can lag the server by
    up to a second, plus one attempt. A job that triggers an attempt waits for it.
  - The PostgreSQL backend looks up its host name once. If a failover moves the name to another
    address, restart the process.
  - Readers share one queue. If some have reconnected and others cannot (the server is out of
    connection slots, say), the ones without a connection still take jobs and fail them.
  - Nothing sleeps between attempts. Once `shutdown` starts, a worker without a connection makes
    at most one failed attempt, then fails the rest of its queue. If the attempt succeeds, the
    queue runs normally. An attempt cannot be cut short: it lasts as long as the backend's
    timeouts allow (PostgreSQL by default: 5 s per address to connect, 30 s for each reply).
  - Opening the PostgreSQL writer creates the schema if it is missing, on a reconnect too.
  - `is_broken` defaults to `false`. A backend that does not implement it, such as SQLite, is
    never reconnected.
- **Reset between jobs.** After each job on a working connection the worker calls
  `Connection::reset_session()`, which clears the session state that the backend can clear (for
  PostgreSQL, what `DISCARD ALL` ends; `db/postgres/USAGE.md` says what is known to stay and what it costs). The
  caller already has its answer. If the reset fails, the connection is dropped and the next job opens a
  new one at once. The default does nothing; the PostgreSQL backend implements it (one round trip).
  The last job is followed by a reset too, so `shutdown()` can take up to 2 s longer when a PostgreSQL server
  has stopped answering (the workers wait at the same time, not one after the other).
- **Deadlock (documented, not detected):** calling `db.transaction` (or waiting on a write ticket)
  from inside a transaction closure on the same `Db` deadlocks, because the single writer is busy
  running the closure. The same holds for reads when every reader is busy.

## Transaction closures: `Fn` vs `FnOnce` across backends

All write transaction entry points take **`Fn`** (not `FnOnce`) because `run_write`
(`src/tx.rs`) rolls back and reruns the closure whenever `begin(TxMode::Write)`, `work`,
`check_rules`, or `commit` returns `DbError::Busy`. Read entry points take **`FnOnce`** because
`run_read` retries `Busy` only at `begin(TxMode::Read)` and runs the closure at most once.

| Entry point | Trait | Retries closure on `Busy`? |
|---|---|---|
| `Db::read`, `Db::submit_read`, `Db::try_submit_read` | `FnOnce` | No (`begin` only) |
| `DbReader::read`, `DbReader::submit_read`, `DbReader::try_submit_read` | `FnOnce` | No (`begin` only) |
| `ScopedDb::read`, `scoped_read` | `FnOnce` | No (`begin` only) |
| `Db::transaction`, `Db::transaction_with` | `Fn` | Yes (up to `RetryPolicy::max_attempts`) |
| `Db::submit_transaction`, `Db::try_submit_transaction` | `Fn` | Yes |
| `scoped_transaction`, `ScopedDb::command`, `Commands::execute` | `Fn` | Yes |

Backend contention sources that trigger `DbError::Busy`:
- **`MemBackend`** (`db/sqlite/src/mem.rs`): in-memory write-vs-write lock contention across pools sharing a backend.
- **`SqliteBackend`** (`db/sqlite/src/conn.rs`): `BEGIN IMMEDIATE` for writes (`SQLITE_BUSY` and `SQLITE_LOCKED` after `busy_timeout_ms`); `BEGIN DEFERRED` + `SELECT count(*) FROM "sqlite_master"` snapshot pin for reads.
- **`PgBackend`** (`db/postgres/shell/src/conn.rs`, `db/postgres/src/errmap.rt`): write lock acquired in `begin`; SQLSTATE `55P03` (`lock_not_available`), `40001` (`serialization_failure`), and `40P01` (`deadlock_detected`) all map to `DbError::Busy`.

Caller guidance:
- Capture `Clone` values or `Arc<T>` into write closures; do not move single-use values directly.
  In particular, `cascabel_json::Json` currently derives `Drop` only (not `Clone`), so extract
  typed `Clone` fields (or wrap the payload in `Arc` / encoded bytes) before entering
  `Db::transaction`, `ScopedDb::command`, or `Commands::execute`.
- Keep irreversible external side effects outside write closures; dispatch them after commit
  (or via the jobs outbox / `link/commands`).
- Do **not** relax `Db::transaction` to `FnOnce` while `run_write` retries `Busy`. If a future
  caller needs a single-attempt write closure, prefer an additive non-retrying helper (separate
  API/contract decision) or adding `Clone` to `cascabel_json::Json` (separate `json/` lock review).

## Tokio comparison

These tokio ideas are used:
- bounded queues for back-pressure (like tokio's bounded `mpsc`, here a `Mutex<VecDeque>` with two
  condvars);
- one shared injector queue for all readers;
- tickets as join handles;
- the worker threads as a blocking pool (`spawn_blocking`), because SQLite calls block;
- clean shutdown: close the queues, drain queued jobs, join the workers. Dropping the last `Db`
  clone shuts the pool down, as dropping a tokio `Runtime` does.

These tokio ideas are not used:
- work stealing and per-worker local queues;
- the LIFO slot;
- a reactor (epoll);
- timers (backoff is `thread::sleep` on the worker);
- cooperative budgeting.

### Async notes (DESIGN 7.4)
`Ticket<R>` is where async would attach. The plan:
- Add a `Waker` slot next to the result and `impl Future for Ticket<R>` (Rattle's `Future` also
  needs `finish`), plus a `block_on` built on `thread::park`.
- Keep the worker threads; they become the blocking pool under an executor.
- `submit_*` would wait for queue capacity through an async semaphore, not a condvar.
- The reactor (`epoll_wait` plus `eventfd`) belongs in the web server.

## How to run the checks

| Command | What it is |
|---|---|
| `scripts/rustc-check.sh [SCRATCH]` | **rustc proxy, not Rattle.** It runs `scripts/proxy-build.sh SCRATCH/proxy`, which builds `../query` (and through it `../schema`) with their own scripts, then this crate. It then builds and runs `check/src/main.rs`. The output is `self-check: all passed (N checks)` or the failures, with exit status 0 or 1. The default SCRATCH is `$CASCABEL_SCRATCH/db/db_runtime`. |
| `scripts/integration-mem.sh [SCRATCH]` | Optional, **rustc proxy**. It runs this crate over `db_sqlite::MemBackend` with the worked example, using two pools on one backend so that `Busy` contention is real. It skips with exit 0 if `../sqlite/scripts/proxy-build.sh` does not exist yet. |
| `scripts/build-unproved.sh [RATTLE] [CHECKOUT] [OUT]` | **Real Rattle**, `rattle build --unproved` (no proofs). It compiles std, `db_schema`, `db_query`, this crate and `check/` from source in one command, then runs the check binary. It takes about 0.5 s with `build/rattle`. `RATTLE_FLAGS=-O3` is passed through. |
| `scripts/integration-unproved.sh [RATTLE] [CHECKOUT] [OUT]` | **Real Rattle**, unproved. It builds and runs `integration/src/main.rs` over `../sqlite`'s `MemBackend`, compiled from its source as it stands. |
| `scripts/proxy_strip.py SRC OUT` | The section-8 stripper. This crate is all `.rs`, so for this crate it only copies the files. |

The self-check (`src/selfcheck.rs`, 152 checks) uses a scripted fake backend. The fake can return
`Busy` a set number of times at `begin(Write)`, at `begin(Read)` or at commit, or on every k-th
write begin. It has WAL-like snapshots and a single-writer rule. The checks cover:
- queue FIFO order, bounds, close and drain, with 4 producers and 3 consumers checked by sum and
  count, and blocked push and pop released by `close`;
- ticket send, drop to `Closed`, cross-thread wait, `wait_timeout`, `try_take` and spent tickets;
- backoff values and saturation;
- get, count, select and migrate through the pool;
- `Busy` at begin (retried, work runs once) and at commit (rolled back and rerun), and exhausted
  attempts (exactly `max_attempts` begins);
- read retries;
- rollback on error and on a store-rule failure;
- back-pressure (`QueueFull`, a blocking submit that waits, readers not blocked by the writer) and
  `wait_timeout`;
- shutdown: queued jobs finish, every later submit gives `Closed`, shutdown is idempotent, dropping
  the last handle closes every connection, and shutdown can be called from inside a job;
- lost sessions: after a commit whose reply is lost, mid-work, while idle, and with the server
  unreachable; recovery, no reruns, no duplicate rows, spaced attempts and prompt shutdown;
- the session reset: once after each job, outside a transaction; a refused one fails no job, and its
  session is never used again;
- a stress run: 8 threads × 60 mixed operations over 4 readers, with every 7th write begin `Busy`,
  checked by the final count, distinct names and the transaction counter.

## Status (what was run, with what)

- **Rattle (2026-12-18, `build/rattle` and `build/stage2/rattle`, `--unproved`):** the crate
  compiled on the first try with no source change, no errors and no warnings. The check binary
  printed `self-check: all passed (92 checks)` in 30 of 30 runs in a row, and in 96 of 96 runs
  done 8 at a time (with and without `-O3`). `integration-unproved.sh` over the real
  `db_sqlite::MemBackend` printed `integration: all passed (13 checks)` in 22 of 22 runs, with
  about 40 real `Busy` retries per run. Details and probes are in RATTLE-COMPILE.md. The crate
  has no contracts, so antt was not used.
- **rustc proxy (rustc 1.98.1, edition 2024):**
  - Against a throwaway stub of `db_schema`/`db_query` built from DESIGN.md signatures (scratch
    only, `$CASCABEL_SCRATCH/db/db_runtime/stub/`, not committed): it compiled with no warnings
    and passed `self-check: all passed (92 checks)`. That included 40 copies run concurrently and
    20 runs in a row.
  - Against the real sibling sources: the committed `scripts/rustc-check.sh` ran end to end. It
    built `schema/` and `query/` through their own `proxy-build.sh` scripts as they stood
    mid-development, then this crate, and printed `self-check: all passed (92 checks)`, exit 0.
    Earlier, against a hand-built scratch copy of the siblings, 30 of 30 repeated runs passed.
  - Integration over the real `db_sqlite::MemBackend`: `sqlite/` had no `lib.rs` yet, so a scratch
    `lib.rs` exposing only `mem.rs` was used. Result: `integration: all passed (13 checks)` in 30 of
    30 runs, with about 40 real `Busy` retries per run between the two pools. The committed
    `integration-mem.sh` has not run end to end, because `db_sqlite` has no `proxy-build.sh` yet.
- Not run: the SQLite FFI backend under this runtime, and anything Bazel.

## Deviations from DESIGN.md

All of these add to the design; no specified signature was changed.
- Extra public items: `ticket()` and `Reply<R>` (the producing half), `Ticket::ready`,
  `Ticket::is_ready`, `default_retry()` and `selfcheck::self_check_counted()` (used by `check` to
  print N).
- Degenerate settings are raised: `readers: 0` to 1 (otherwise reads would hang), `queue_bound: 0`
  to 1, and `max_attempts: 0` to one attempt.
- Dropping the last `Db` clone runs `shutdown`, which blocks until queued jobs finish. If that drop
  happens on a worker thread, that worker is detached, not joined.
- `Db::migrate` also runs `check_rules` before commit, so every committed write transaction has
  passed the store rules.
- After `try_take` has returned `Some`, the ticket is spent, and `wait`/`try_take` give
  `Misuse("ticket already taken")`.
- If a job panics under rustc, its ticket resolves to `Closed`. If a worker thread dies, its queue
  is closed and drained, so no ticket waits forever. In the Rattle dialect a panic aborts the
  process, so this only matters for the proxy.

## Former open risks for a Rattle build (all resolved by the 2026-12-18 compile)
- `Box<dyn FnOnce(..) + Send>` compiles unchanged. In a `.rs` file the dialect quietly reads it as
  `dyn FnOnce(..) + Send + Drop + Unconditional`. An explicit `+ Drop` is also accepted, but it is
  not needed, so Rattle and the proxy share one spelling.
- `thread::Builder::spawn` (`F: Unconditional + Drop`) accepts the worker closures.
- `Condvar::wait_timeout`, `JoinHandle::thread().id()`, `ThreadId: PartialEq`,
  `available_parallelism`, `Builder::name`/`stack_size` and the atomics all compile, and the
  self-check exercises them.
- The `macro_rules!` that generates methods inside `impl` blocks compiles.
