# Concurrency, Lock Ordering, and State Guarantees

`cascabel_concurrency` ([concurrency/](../concurrency/src/lib.rt))
provides the pure-Rattle foundation for server concurrency, lock ordering, request/transaction
linearity, write/outbox/hub/reader ordering contracts, and cursor/HTTP target parsing.

Every public function in `cascabel_concurrency` is `#[total]` and proved against
[specs/Lib.antt](../concurrency/specs/Lib.antt)
with zero axioms, zero unproved modules, and zero holes.

> [!IMPORTANT]
> **Single-process scope:** Distributed guarantees across machines (multi-node consensus,
> replicated hubs, cross-process transactions) are **out of scope**. All guarantees here apply
> within a single OS process.

## 1. Levelled Lock Hierarchy

Cascabel's server acquires locks strictly along a 4-level partial order:

```
LEVEL_NONE (0) < LEVEL_APP (1: AppState RwLock / Db) < LEVEL_HUB (2: Hub state) < LEVEL_QUEUE (3: Subscriber queue)
```

- **Typed linear rank tokens (`Level0`, `Level1`, `Level2`, `Level3`)** have private fields,
  ghost rank invariants (`level ≡ 0..3`), and omit `Drop`, `Clone`, and `Copy`.
  - Transitions require holding the parent token by reference: `acquire_app(&Level0) -> Level1`,
    `acquire_hub(&Level1) -> Level2`, `acquire_queue(&Level2) -> Level3`, plus skip-level
    transitions (`acquire_hub_root`, `acquire_queue_app`, `acquire_queue_root`) and
    `enter_app` / `exit_app`.
  - Attempting to acquire a lower or equal rank (e.g., passing `&Level2` to `acquire_hub`) is
    refused at type checking ([bad_lock_order.rt](../concurrency/broken/bad_lock_order.rt)).
- **Linear dynamic guard (`HeldLock`)** carries ghost invariant `(parent < level) × (level ≤ 3)`
  and omits `Drop`. `acquire_lock(held, target)` and `acquire_nested(&guard, target)` return
  `Some(HeldLock)` if and only if `specs.valid_edge held target ≡ true`, and `HeldLock` cannot
  be forgotten without calling `release_lock(guard)` ([drop_lock.rt](../concurrency/broken/drop_lock.rt)).
- **Proved acyclicity (`no_lock_cycle`)**:
  [proofs/Lemmas.antt](../concurrency/proofs/Lemmas.antt)
  proves `strict_lt_irrefl`, `strict_lt_asym`, `strict_lt_trans`, `lock_path_monotone`, and
  `no_lock_cycle` (`lock_path start (mid ∷ rest) start ≡ false` for every non-empty path).

## 2. Linear Capability Tokens (`ReplyToken` and `TxToken`)

- **`ReplyToken`** (no `Drop`, `Clone`, or `Copy`; private `req_id: u64`): created by
  `begin_request(req_id)` and consumed solely by `send_reply(tok, status) -> ReplyReceipt`.
  - Forgetting to reply on any branch is refused ([drop_reply.rt](../concurrency/broken/drop_reply.rt)).
  - Replying twice is refused ([double_reply.rt](../concurrency/broken/double_reply.rt)).
- **`TxToken`** (no `Drop`, `Clone`, or `Copy`; private `tx_id: u64`): created by
  `begin_tx(tx_id)` and consumed solely by `commit_tx(tok) -> TxOutcome` or
  `abort_tx(tok) -> TxOutcome`.
  - Forgetting to end a transaction is refused ([drop_tx.rt](../concurrency/broken/drop_tx.rt)).
  - Ending a transaction twice is refused ([double_commit.rt](../concurrency/broken/double_commit.rt)).

## 3. Write / Outbox / Hub / Reader Ordering Contracts

Three ordering properties are proved on the pure state machine (`HubLog`, `PendingOutbox`,
`SubView`, `WriteStep`):

1. **Refused write publishes nothing (`finish_write`):**
   `finish_write(hub, outbox, false)` drops `outbox` and guarantees `result ≡ hub` — `head` and
   `events` are byte-for-byte unchanged, with zero events appended.
2. **Subscribers see one monotonic total order (`commit_write`, `deliver_next`, `same_order_on_common_events`):**
   - `HubLog` maintains ghost invariant `hub_log_ok`: `length events ≡ head` and `seqs_from 1 events`.
   - `commit_write(hub, outbox)` appends `specs.assign_seqs (hub.head + 1) outbox.events`.
   - `SubView` maintains ghost invariant `sub_view_ok`: all delivered events satisfy
     `seq ≤ cursor` and `strictly_increasing_seqs delivered`.
   - `deliver_next(&mut sub, &hub)` advances `sub.cursor` monotonically and appends at most one
     event from `hub.events` while preserving `strictly_increasing_seqs`.
   - `same_order_on_common_events` in [proofs/Lemmas.antt](../concurrency/proofs/Lemmas.antt)
     proves that any two subscribers with strictly increasing delivery logs can never observe two
     common events `e1, e2` in opposite orders.
3. **Reader never sees a half-applied write (`WriteStep`, `snapshot_read`):**
   `stage_begin` and `stage_set` mutate only `staged_active` / `staged_value` and guarantee
   `committed_version` and `committed_value` are unchanged. `snapshot_read(&state)` returns only
   `CommittedVersion { version: committed_version, value: committed_value }`. Staged writes become
   visible only on `commit_step` (and are discarded on `abort_step`).

## 4. Pure Cursor and HTTP Target Parsing

Moved out of `server/` into proved plain Rattle:

- `parse_u64_strict(text: &[u8]) -> Option<u64>`: 1..=20 ASCII digits `< 2^64`, proved against
  `specs.u64_ok` and `specs.decimal`.
- `parse_cursor(text: &[u8]) -> Option<Cursor>`: parses `EPOCH.SEQ` with a unique `.`, proved
  (`Some c ↔ specs.cursor_ok text.now c ≡ true`, `None ↔ specs.has_cursor text.now ≡ false`).
- `format_cursor(c: Cursor) -> Vec<u8>` and `round_trip_cursor(c: Cursor) -> Option<Cursor>`:
  proved code-level round trip `parse_cursor (format_cursor c) ≡ Some c`, alongside spec lemma
  `cursor_ok-format_cursor`.
- `trim_ascii(text: &[u8]) -> &[u8]` and `split_target_spans(target: &[u8]) -> TargetSpans`:
  proved against `specs.trim_ascii` and `specs.split_target_spec` with exact span bounds.

## 5. Panic Semantics and Request Fault Isolation

As documented in [RATTLE-FINDINGS.md](../RATTLE-FINDINGS.md) §2.2,
**a panic in Rattle aborts the entire OS process (`SIGILL`, exit 132)** — even on a spawned thread.
Rattle's `std::panic::catch_unwind` compiles, but its definition in Rattle's `std` is `Ok(f())`:
it does **not** catch panics.

Consequences for server architecture:
- Thread-per-connection and `catch_unwind` wrappers provide **no** fault isolation in Rattle.
- Any reachable `panic!` (or Rust-dialect bounds/overflow panic) inside a request handler
  terminates the server process.
- True per-request fault isolation in Wave 4 therefore requires either **out-of-process worker
  supervision** (restarting a crashed worker process) or **proving handlers `#[total]`** in plain
  Rattle, rather than `catch_unwind`.

### Wave 4 Reactor & Supervision Implementation

- **Single-threaded Linux `epoll` reactor** ([server/src/reactor.rs](../server/src/reactor.rs)):
  `server::serve` runs one non-blocking `epoll` loop (`epoll_create1`, `epoll_ctl_*`, `epoll_wait`,
  `eventfd2` from Rattle's `std::os::linux`) for all HTTP connections, SSE streams, and WebSocket
  streams. `Hub::publish_tagged_under` writes `1u64` to the reactor's `eventfd` after releasing the
  `Hub` lock so live push subscribers wake immediately with zero thread-per-connection and zero
  thread-per-subscriber.
- **`cascabel_concurrency` wiring** ([server/src/push.rs](../server/src/push.rs),
  [server/src/router.rs](../server/src/router.rs), [server/src/secure.rs](../server/src/secure.rs)):
  - `Cursor::parse` and `Cursor::text` delegate to proved `cascabel_concurrency::{parse_cursor, trim_ascii, format_cursor}`.
  - Linear rank tokens (`Level0..Level3`) wrap `RwLock<S>`, `Hub::state`, and `Queue::state` acquisitions.
  - Linear `ReplyToken` (`begin_request` -> `send_reply`) is threaded through `reactor::dispatch_reply` and `Router::handle_linear`.
- **Out-of-process worker supervision (`server::serve_supervised`)**:
  `std::os::linux` does not expose `fork` or `wait4`. Since Foundation preview.4,
  `std::process::Command` can start another program in an `--unproved` build, but
  it does not offer a bare `fork` for a worker that keeps the parent's state.
  Behind
  `#[cfg(feature = "supervise")]` (built with libc via `rattle imports` + `cc` + `rattle link --unproved --image`
  in [server/scripts/build-supervised.sh](../server/scripts/build-supervised.sh)), `serve_supervised`
  holds the bound `TcpListener` in a single-threaded supervisor parent, forks a worker running the
  `epoll` reactor, and immediately forks a fresh worker on the same listener when a handler panic
  kills the worker (`SIGILL`).
  - **State on worker restart:** In-memory state `S` resets to its pre-fork snapshot in the new
    worker. Persistent SQLite-backed state keeps committed transactions on disk across worker restarts
    (SQLite connections must be opened inside the worker after `fork`, never shared across `fork`).
  - **Proof status:** Linking libc via `unsafe extern "C"` (`--image`) introduces foreign-code axioms
    and receives no proof verdict; default `build.sh` targets omit `supervise` and remain pure static-pie.

## 6. Load Test & Fault-Isolation Measurements

Measured on `x86_64` Linux (32 logical CPUs, AMD Ryzen 9 9955HX 16-Core Processor) with Rattle-built
binaries (`--unproved`) via:

```sh
OUT=$CASCABEL_SCRATCH/server-reactor/out ./build.sh server_check
OUT=$CASCABEL_SCRATCH/server-reactor/out ./server/scripts/build-supervised.sh
node server/scripts/load_test.js \
  $CASCABEL_SCRATCH/server-reactor/out/server_check \
  $CASCABEL_SCRATCH/server-reactor/out/server_boom 4793 4794
```

| Check | Measured Result |
|---|---|
| `server_check --serve` idle | `Threads=1`, `VmRSS=1120 kB` |
| HTTP GET (`GET /`, 32 concurrent clients, 6,400 requests) | `18365 req/s`, `p50=1.45ms`, `p95=3.73ms`, `p99=4.61ms`, `0` errors, `Threads=1`, `VmRSS=1172 kB` |
| 100 concurrent WebSocket subscribers (`ws://.../laps`) | `Threads=1` (constant; does not scale with subscribers), `VmRSS=1292 kB` |
| WebSocket push fan-out (100 subscribers x 10 events = 1,000 deliveries) | `27.74ms`, identical order across all 100 subscribers, `Threads=1` |
| Supervisor fault isolation (`server_boom --serve-boom`) | `GET /ok` -> 200, `GET /boom` (handler panics) -> reset, `GET /ok` -> 200 in `0.91ms` (round 1) and `0.68ms` (round 2) |

## 7. The Database Write Capability

**Problem.** The router's split (read handlers get `&S`, write handlers and write procedures get
`&mut S` under the state's write lock) said nothing about the database: `Db::transaction` took
`&self`, so any `&S` holding a `Db` could write from a GET.

**Design chosen: the capability is `&mut Db`.** `Db<B>` (`db/runtime/src/pool.rs`) is the write
handle. It is not `Clone`; its only constructor is `Db::open`; every method that changes a row
or the pool (`transaction`, `submit_transaction`, `try_submit_transaction`, `migrate`, `split`,
`shutdown`) takes `&mut self`. Reads take `&self`. `DbReader<B>` is a `Clone`, read-only handle
(`Db::reader`). Nothing in `server/` changed: the capability is exactly the `&mut S` the router
already hands only to write endpoints, so it is minted by the same code that takes the write lock
(`Endpoint::Write`, `WritePub`, `GuardedWrite`, `run_write` for procedures, `procedure_on`).
Background workers receive a handle at construction (`Workers::start(db.split(), ..)`), and
start-up code owns the first one (`open`, `migrate`). Job handlers follow the router's split: a
read-only handler (`Registry::handle`/`register`) gets `&S`; a write-capable one
(`WriteRegistry::register_write`, `register_tx`, `deliver_write`) is lent a `WriteJobCx<B>` made
for the job on a handle split from the worker's own, whose `transaction` checks the lease and whose
`complete_in` commits the job's writes with its completion; the lent borrow cannot outlive the job
(`jobs/broken/`). `Files` handles for other writers come from `files.handle(db.split())` and share
one critical section (files/USAGE.md). Libraries that write take `&mut`
(`TenantTable::insert/edit/delete`, `Files::save/delete`, `HasAdmin::admin_mut`,
`Accounts::*_request` for the writing flows, `Registry::work_one`, `Scheduler::poll`,
`cascabel_delivery_jobs::enqueue`).

**What prevents forging or stashing it** (each row is a must-not-compile demo in
`db/runtime/broken/` or `scope/broken/`, refused by the root `check-with-rattle.sh` with exactly
the quoted error):

- through `&Db`, a `&mut self` method cannot be called: `this place can't be borrowed as mutable`
  (`get_handler_writes.rs`, a real `public_get` handler; `scope/broken/get_handler_deletes.rs`, a
  guarded GET calling `TenantTable::delete`);
- `&Db` cannot become an owned `Db`: no `Clone` (`read_path_clones_db.rs`), no `Copy`/`Default`,
  private fields, the field types are private to `db_runtime`, and `DbReader` has no conversion
  back;
- `split` needs `&mut` (`read_path_splits_db.rs`); `DbReader` has no write method
  (`reader_writes.rs`);
- a write handler may store a `split` handle in `S`, but a later GET sees that field as `&Db`, so
  the stash cannot write (`stashed_writer_read.rs`).

**What it does not prevent** (stated, not hidden): interior mutability the app itself declares
in `S` (a `Mutex<Db>`, `RwLock<Db>`, `RefCell` or a `static`) gives `&mut Db` from `&S`, exactly as
a `Mutex<Vec<T>>` in `S` already lets a GET change in-memory state; and a handler can call
`Db::open` on a backend to open a second pool on the same file. Both are visible in review (the
state's type; a call to `open` outside start-up). Neither can be excluded by Rattle's types while
`S: Send + Sync` (see below). A text-level lint in `tools/agent/check` for `Mutex<Db`, `RwLock<Db`
and `Db::open` outside start-up is the proposed follow-up.

**Alternatives rejected.**

- *Keep `Db: Clone` and only make writes `&mut self`.* A read path clones `&Db` into an owned
  `Db` and writes through it. The hole stays.
- *A `WriteCap` token minted by the router per write call* (GAP-6's proposal, like `&mut Outbox`).
  It needs a new parameter on every write handler type (`WriteFn`, `PubWriteFn`,
  `GuardedWriteFn`, `ProcWriteFn`, `GuardedProcWriteFn`) and on every app's handlers, in the
  sibling lane's `server/`. A call-scoped token cannot serve background workers, which need a
  capability that outlives any request; an owned, start-up-minted token can be put in a
  `Mutex<WriteCap>` in `S` just as a `Db` can, so it closes nothing that `&mut Db` leaves open. It
  would also duplicate the write lock: the router already distinguishes writers by `&mut S`.
- *Make `Db` `!Send`/`!Sync` so it cannot sit in a `Mutex` shared across threads.* `serve`
  requires `S: Send + Sync`, so the app could not hold a `Db` in its state at all.
- *A run-time flag on `Cx` checked by `transaction`.* A run-time refusal, not a type: the doctrine
  is to make the wrong program unwritable.

**Concurrency model, unchanged or stronger.**

- *Reads are not serialised any further.* A read handler holds the state's read lock, as before,
  and uses `Db::read`/`DbReader::read`, which run on the reader threads against a WAL snapshot
  and never wait for the database writer. Several read handlers run together exactly as before.
- *Writes.* A write handler already held the `RwLock<S>` write lock (`LEVEL_APP`) while it called
  `transaction`; holding `&mut Db` is that same lock, so no new lock and no new level exists, and
  the `Level0 < Level1 < Level2 < Level3` hierarchy, `no_lock_cycle` and the linear `ReplyToken`
  wiring are untouched. What is stronger: every database write a request makes now happens
  inside a write endpoint, under `LEVEL_APP`'s write guard (a type fact, not a proof), which
  is what the router's lock discipline assumed all along.
- *SQLite's single writer.* `split` makes another handle on the **same** pool: one writer thread,
  one FIFO write queue, however many handles exist. More handles never mean more writers.
- *The `epoll` reactor* runs handlers synchronously on its one thread; nothing changes.
  *`runtime/dispatch`* runs `Router::handle` on worker threads under the same `RwLock<S>`; a
  write handler's `&mut Db` is exclusive for its call, as `&mut S` is.
- *Supervised multi-worker mode.* Each worker process opens its own pool after `fork` (as §5
  already requires), so each has its own `Db`; SQLite's file lock coordinates the processes'
  writers, as before.
- *`TxToken` and the other proved contracts* in `cascabel_concurrency` are not changed (no
  addition was needed): they are a model the database runtime does not yet use, and the
  capability does not depend on them.

**Kinds of evidence.** The capability is a **type** fact (Rattle's borrow checker, unproved
build), shown by 6 refused demos and by the positive counterparts compiling (each demo with
`&mut` in place of `&` builds). The runtime behaviour of `reader`, `split` and handle lifetime is
**tested** (`db_runtime` self-check `capability:` checks; every library and example suite). No
proof is claimed: `db/runtime` is a Rust-dialect crate.

## 8. Guarantees Summary

| Guarantee | Evidence | Status |
|---|---|---|
| `Level0..3`, `HeldLock`, `ReplyToken`, `TxToken` cannot be dropped/duplicated/inverted | **Types** (no `Drop`/`Clone`/`Copy`, private fields) | **Observed refused** by `rattle build --unproved` on all 6 files in `concurrency/broken/` |
| Lock hierarchy acyclicity (`no_lock_cycle`) & `can_acquire` / `acquire_lock` rank checks | **Proved** (`./verify.sh //concurrency:cascabel_concurrency`) | `proved`, 0 axioms, 0 unproved modules |
| Refused write publishes nothing (`finish_write(..., false)`) | **Proved** | `proved` (`result ≡ hub`) |
| Monotonic total event order & subscriber order agreement (`commit_write`, `deliver_next`, `same_order_on_common_events`) | **Proved** | `proved` |
| Reader never observes staged/half-applied writes (`WriteStep`, `snapshot_read`) | **Proved** | `proved` |
| `parse_cursor`, `format_cursor`, `round_trip_cursor`, `trim_ascii`, `split_target_spans` | **Proved** + **Tested** | `proved` + 208 self-checks passed (`self_check.rs`) |
| `server/` wiring: `Cursor::parse` delegation, `Level0..3` lock tokens, linear `ReplyToken` | **Types** + **Tested** | Linearity & lock-rank typing checked by Rattle; `server/` is Rust dialect: proved memory safe only, behaviour not proved ([guarantees.md](guarantees.md)) |
| Linux `epoll` reactor, `eventfd` wakeup, 100-subscriber WS fan-out, HTTP load test | **Tested** (`server/scripts/load_test.js`, `live-with-rattle.sh`, browser tabs) | Rust dialect (proved memory safe only, behaviour not proved), `Threads=1` observed under 100 WS subscribers |
| Worker supervision (`serve_supervised`, `--feature cascabel/supervise`) | **Tested** (`server_boom --serve-boom`) | Uses libc `fork`/`waitpid` (`--image`, FFI axioms, `not proved`); in-memory state resets per crash |
| A GET (any `&S` endpoint) cannot write to the database: writes need `&mut Db`; `Db` is not `Clone`; `DbReader` is read-only (§7) | **Types** + **Tested** | 6 demos refused (`db/runtime/broken/`, `scope/broken/`); app-declared interior mutability around a `Db` and a second `Db::open` are not prevented (§7) |
| A read-only job cannot write; a write-capable job's context is lent only for the job; `WriteJobCx::complete_in` commits rows, the job's `done` and an outbox parcel's `delivered` together (§7) | **Types** + **Tested** | 4 demos refused (`jobs/worker/broken/readonly_job_writes.rs`, `jobs/broken/write_handler_as_read_only.rs`, `write_job_stashes_cx.rs`, `write_job_spawns_cx.rs`); atomicity, rollback, lost lease, foreign claim tested on MemBackend and SQLite (`jobs/worker/tests/writing_suite.rs`). Not prevented: `db_mut()?.split()` makes an owned handle |
| Concurrent `Files` saves and deletes over split handles never leave a committed reference without its blob | **Tested** | shared critical section (`Files::handle`) plus a save re-check and delete recount for unshared handles; churn and deterministic tests in `files/store/tests/store_check.rs` |
| Distributed / multi-node consensus, replicated hubs, cross-process transactions | **Out of scope** | Single-process guarantees only |
