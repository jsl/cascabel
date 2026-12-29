# Background jobs: usage for an agent building an app

Crates: `cascabel_jobs` (pure, proved) and `cascabel_jobs_worker` (shell, tested; re-exports
what an app needs). Durable jobs in the app's own SQLite database, retries with a declared
backoff, a dead set, and a cron-like schedule. Delivery is **at least once**.

## What you declare

| Declaration | Says | Checked when |
|---|---|---|
| `JobDecl::<P>::new(name, max_attempts, backoff, timeout_ms, unique)` | one job kind; `P: Payload` is its argument type | at start-up (`Err(JobError)`) |
| `Backoff::fixed(ms)` / `linear(base, cap)` / `exponential(base, cap)` | the wait after attempt n | at start-up |
| `Schedule::every(ms)` / `Schedule::cron(Cron::new(minute, hour, day, month, weekday)?)` | when an entry fires (UTC) | at start-up; `Cron` refuses 30 February |
| `ScheduleEntry::new(name, &decl, &payload, schedule)` | enqueue this job on that schedule | at start-up |
| `Registry::new().handle(&decl, handler).schedule(entry)` | one handler per kind | `registry.open(..)` lists every problem |

Limits: names `[a-z][a-z0-9_]*` up to 48 bytes; 1 to 1000 attempts; delays up to 30 days;
timeout (the lease) 1 ms to 1 day; payloads up to 4096 bytes; intervals 1 s to 366 days.

## A complete app (this is `examples/minimal.rs`, built and run by `check-with-rattle.sh`)

```rust
fn send_invoice() -> Result<JobDecl<u64>, JobError> {
    JobDecl::new("send_invoice", 5, Backoff::exponential(30_000, 3_600_000)?, 60_000, Unique::ByPayload)
}
fn send(app: &App, _invoice: u64, claim: Claim) -> Settled {
    app.sent.fetch_add(1, Ordering::SeqCst);
    claim.complete()                       // or claim.retry(), claim.retry_after(ms), claim.fail(reason)
}
let nightly = Schedule::cron(Cron::new(Field::at(0), Field::at(2), Field::any(), Field::any(), Field::any())?);
let registry = Registry::new()
    .handle(&send_invoice()?, send)
    .schedule(ScheduleEntry::new("resend_unpaid", &send_invoice()?, &0u64, nightly)?);
let mut all = vec![invoice_entity];
all.extend(entities());                    // the job tables live in the app's schema
let schema = Schema::new(all).map_err(|_| JobError::TablesMissing)?;
let mut db = Db::open(MemBackend::new(), schema, Vec::new(), default_config())...;   // or SqliteBackend
let jobs = registry.open(db.schema(), Arc::new(SystemClock), Arc::new(NoLog)).map_err(|e| e[0])?;
db.transaction(move |tx| {                 // the business write and the job: one transaction
    let id = tx.insert(&row)?;
    j.enqueue(tx, &decl, &(id as u64)).map_err(db_error)
})...;
let workers = Workers::start(db.split(), jobs, registry, app.clone(), WorkerConfig::new(2, 10)?);
workers.shutdown();                        // running handlers finish; their decisions are stored
```

To log job events as structured lines, pass `Arc::new(ToLog(logger.clone()))` (any
`cascabel_observe::Log`, such as observe's `Logger`) instead of `NoLog`: each event becomes
one entry (`job_enqueued`, `job_claimed`, `job_settled`, `job_lease_lost`, `job_reaped`,
`schedule_fired`, `job_store_error`) with only numbers, flags and source codes as fields.

`jobs_example --describe` prints what a reviewer reads (and `--json` the same as JSON):

```
| kind | payload | attempts | backoff | timeout | unique |
| `send_invoice` | `u64` | 5 | exponential 30 s to 1 h | 1 min | by payload |
| entry | job | when |
| `resend_unpaid` | `send_invoice` | cron `0 2 * * *` (UTC) |
```

## What the compiler refuses (each is a file in `broken/`, checked by the script)

| You write | Error |
|---|---|
| a handler that returns early and lets its `Claim` go | `a value that can't be dropped is lost here; pass it on, or give its type Drop ...` |
| `claim.complete()` and then `claim.fail(..)` | `this value may have been moved` |
| `Settled { id: 1, .. }` without a claim | ``Settled` has no visible field `id`` |
| `jobs.enqueue(tx, &send_invoice, &(7, 8))` for a `JobDecl<u64>` | ``expected `&u64`, found `&(u64, u64)``` |
| an `Enqueued` made up without a `WriteTx` | ``Enqueued` has no visible field `id`` |
| a `Posted` made up without a `WriteTx` | ``Posted` has no visible field `parcel`` |
| `jobs.post(tx, &notes, &key, &bytes)` for an `OutboxDecl<Note>` | ``expected `&Note`, found `&Vec<u8>``` |

At run time every error is a `JobError` with a stable `code()`, such as `jobs.unknown_kind`,
`jobs.kind_mismatch`, `jobs.lease_lost`, `jobs.bad_cron`. Inside `db.transaction`, use
`.map_err(db_error)`: the transaction rolls back with `DbError::Rule("jobs.…")`.

## A durable outbox (side effects after the commit: mail, HTTP calls, webhooks)

An outbox kind stores the item itself (a `Parcel`: `encode`/`decode` to bytes, at most
1 MiB) in the `cascabel_outbox` table, keyed by an idempotency `Key` (8 to 64 bytes of
`A-Z a-z 0-9 - _`, proved by `valid_key`), and enqueues a job for it, all in the app's
transaction. A worker then delivers it with the kind's retries and backoff.

```rust
let notes: OutboxDecl<Note> = OutboxDecl::new("note", 6, Backoff::exponential(10_000, 600_000)?, 60_000)?;
let registry = Registry::new().deliver(&notes, send_note);   // fn(&S, Delivery<Note>, Claim) -> Settled
let mut all = app_entities();
all.extend(entities());          // the job table
all.extend(outbox_entities());   // the outbox table
db.transaction(|tx| {
    let id = tx.insert(&order)?;
    let key = Key::new(b"order-42-note").ok_or(DbError::Rule(String::from("bad key")))?;
    jobs.post(tx, &notes, &key, &Note { order: id }).map_err(db_error)?;   // Posted
    Ok(id)
})
```

- **Posted exactly when the transaction commits** (type): `post` takes the `WriteTx`;
  a `Posted` cannot be made otherwise (`broken/forge_posted.rs`).
- **One parcel per key**: posting a key again returns the first parcel (`deduped()`), even
  after it was delivered. **The body is not compared** on dedupe: a second post with the same
  `(kind, key)` and a different body silently returns `Posted { deduped: true }` with the
  first parcel's id and job id.
- **Multi-tenant warning (`UNIQUE(kind, key)`, no `account` column)**: `cascabel_outbox` has
  no `account` column and enforces uniqueness strictly on `(kind, key)`. Raw `Jobs::post`
  preserves that behavior: if two tenants post the same unprefixed key (such as
  `order-42-note`) on the same `OutboxDecl`, the second tenant's parcel is silently dropped
  and receives the first tenant's `Posted { parcel, job, deduped: true }`. In shared
  multi-tenant databases, post through `cascabel_scoped_jobs::post` (which binds `account`
  and `principal` and formats keys as `t<decimal(account)>_<local_key>`, proved injective in
  `cascabel_jobs::scoped_key_bytes`), or prefix every raw key with a canonical tenant
  identifier. **Coexistence caveat:** if a raw `Jobs::post` caller shares an `OutboxDecl`
  kind with `cascabel_scoped_jobs::post` and deliberately posts `t<account>_<local_key>`,
  it can still collide with the scoped caller's key; use disjoint `OutboxDecl` kinds (or a
  separate table/namespace) to isolate raw and scoped traffic.
- **At least once**: the handler gets `Delivery { parcel, key, item, attempt }` and the
  claim; a crash before the decision runs it again with the same key. Send the key to
  the other side (`Idempotency-Key`, a Message-ID) so it can drop the repeat.
- **Never twice after success** (proved, `Parcel::settle` / `dispatch`): `complete()`
  marks the parcel delivered in the same transaction as the job, and a delivered parcel
  is never handed to a handler again (logged as `outbox_already_delivered`). No other
  decision delivers it.
- **Bounded**: the job's `max_attempts` and backoff apply as to any job; then it is dead
  and the parcel stays undelivered (visible in `jobs.parcels(&db)`).
- Ready-made kinds: `cascabel_mail_queue::mail_outbox` (mail) and
  `cascabel_fetch_queue::{call_outbox, hook_outbox}` (HTTP calls, webhooks).

## Jobs that write (`WriteRegistry`, `WriteJobCx`)

A handler registered with `Registry::handle`/`register`/`deliver` gets the state as `&S` and
cannot write. A job that writes the app's rows is registered on a `WriteRegistry<S, B>`
(`Registry::new()...with_writes::<B>()`, or `WriteRegistry::new()`), with a `JobAuthority`
computed from its payload:

```rust
fn mark<B: Backend>(app: &App, invoice: u64, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    // The job's rows, its `done` (and an outbox parcel's `delivered`) in ONE transaction,
    // after a lease check inside it.
    match cx.complete_in(claim, move |tx| mark_sent(tx, invoice)) {
        Ok((settled, _)) => settled,
        Err((claim, JobError::LeaseLost)) => claim.retry(),   // nothing was written (condition: see below)
        Err((claim, _)) => claim.retry(),
    }
}
fn service(_invoice: &u64) -> JobAuthority { JobAuthority::ScheduledService { account: 1, service_principal: 9 } }

let registry = WriteRegistry::<App, SqliteBackend>::new()
    .register(&peek, peek_handler)                       // read-only: fn(&S, P, Claim)
    .register_write(&mark_decl, service, mark)           // write-capable, with its authority
    .register_tx(&simple_decl, service, simple_body);    // body only: fn(P, &mut WriteTx) -> Result<(), DbError>
let workers = registry.start_workers(db.split(), jobs, state, WorkerConfig::new(4, 50)?);
```

- `cx.complete_in(claim, work)`: `work` runs in one write transaction with the lease check
  (state, attempt, expiry) and the job's completion. `Ok((settled, r))`: committed; return
  `settled`. `Err((claim, e))`: nothing was written; the claim comes back unused. This needs
  store rules that leave `begin`, `commit` and `rollback` to the pool. It also needs that the backend's failed
  commit wrote nothing if the session still works, that it returns `Busy` only when nothing was committed, and that
  its `Connection::is_broken` reports a lost session: without that, a session lost during the commit looks like a
  refused commit. If `work` goes on after a failed statement that lost the transaction
  (`db/query/src/backend.rs`), the completion is refused like every later statement, so this too is `Err` with
  nothing written. Two exceptions, where the outcome is
  unknown: the session was lost during the commit (`StoreFailed`), or the pool closed before it answered
  (`Closed`). If the commit took effect, a decision about the claim is refused, because the job is done. A claim that
  is not this job's, a second completion, and a `CommittedNotification` job are refused
  (`jobs.store_failed`). `work` may run more than once (`Busy`): make it re-runnable.
  `complete_in_with` is the same for work with its own `TxError`.
- `register_tx` runs its body through `complete_in`: rows and completion commit together. When
  that fails, the worker decides:

  | Failure, the first row that fits | The worker's decision |
  |---|---|
  | The backend reports the session as lost during the commit, or the pool closed before it answered | none: whether the commit took effect is unknown. If it did, the job is done |
  | The error is `Busy`, or the lease was lost | retry |
  | The session was lost before the commit, or none could be opened, **and** the error is `Io`, `Timeout` or the store failure of the jobs API | retry: nothing was written (if no store rule ends the transaction itself). The body's own `Io` or `Timeout` cannot be told from the store's, so it counts here too |
  | Anything else: every other error, also when the session is lost at the same moment, from the body or from the database backend (`Misuse` for a wrong setting, say); on a working session `Io` and `Timeout` too, for example a full disk; a broken store rule, a constraint | dead |

  With a backend that does not report a lost session, a failed commit falls under the last row, although it may have
  taken effect. If it did, the job is done, and the decision is not stored.

  A decision is not yet the job's state: a second transaction has to store it, and it does so only while the job is
  still claimed under this run's attempt. Stored, a retry makes the job ready again after its backoff if it has
  an attempt left, and dead if not. Without a stored decision (there is none, the transaction that stores it fails, for example because the server is still down, or
  another worker has found the lease expired) the lease decides: once it has expired, the next worker that looks
  makes the job ready at once, without a backoff, if it has an attempt left, and dead if not, even one
  that its body had refused. If another worker has claimed the job since, that run decides.

  The codes `jobs.store_busy`, `jobs.lease_lost` and `jobs.store_failed` are reserved for the jobs API. The
  worker sees only the code, so a `DbError::Rule` that the body makes with one of them counts as the API's:
  the first two count like `Busy`, the third like the store failure above. Do not use them for a
  refusal of your own.

  Every run counts against `max_attempts`. Only a backend that implements `Connection::is_broken`
  (PostgreSQL) reports a lost session, so on SQLite an `Io` is always the last row. PostgreSQL's driver closes the
  session itself when the server answers the commit with an error that leaves the outcome open (such as SQLSTATE
  40003), so that is the first row. The body can
  run more than once. Its rows are written once, but anything else it does (mail, HTTP) can repeat.
- `cx.transaction(work)` checks the lease inside the transaction and commits only the work;
  the completion is a second commit by the worker (at least once).
- `cx.db_mut()` gives the `&mut Db<B>` that `cascabel_scope::scoped_transaction` needs for a
  tenant-scoped write (`tests/scoped.rs`). Those writes are not lease-checked and do not commit
  with the completion. `split()` on it makes an owned write handle that can outlive the job:
  nothing stops that; do not do it (reviewers: look for it).
- `CommittedNotification` jobs cannot write through `transaction`, `complete_in` or `db_mut`
  (run-time refusal, `jobs.store_failed`).
- The review table (`describe_markdown`, `describe_json`) has a `writes` column.

What the compiler refuses here (checked by the script): a read-only handler writing to a `Db`
in its state (`worker/broken/readonly_job_writes.rs`), a write-capable handler registered as
read-only (`broken/write_handler_as_read_only.rs`), and a handler keeping its context, or the
`&mut Db` from it, past the job: in the state (`broken/write_job_stashes_cx.rs`) or on another
thread (`broken/write_job_spawns_cx.rs`).

## Semantics

- A job is always in exactly one state: ready, claimed, done or dead. No job row is deleted.
- A claim holds a lease of `timeout` ms. Until it ends nobody else can take the job; after
  it ends the next claim transaction reaps it (ready again, or dead on its last attempt).
  A decision from the old holder after that is refused (`jobs.lease_lost`); nothing changes.
- Retries wait the declared backoff (`retry_after` may only wait longer), never exceed
  `max_attempts`, then the job is dead. A payload that does not decode as `P` is failed
  (`bad_payload`) before any handler runs.
- `Unique::ByPayload`: while an equal job is pending, enqueue returns it (`deduped()`).
- Each schedule tick enqueues at most one job across every process sharing the database;
  ticks missed while no scheduler ran are skipped, except one within the last minute.

## Proved, tested, trusted

| Claim | Status |
|---|---|
| State machine: four states, attempts ≤ max, a valid lease is never taken, a stale token settles nothing, retries obey max | **proved** (`bazel build //jobs:cascabel_jobs`, PROOF-STATUS.md) |
| Backoff equals its spec, stays within base..cap; `retry_after` never sooner | **proved** |
| No step loses a job (`step` keeps every other job; `census` counts each state) | **proved**, on the model; the shell mirrors it (tested) |
| Cursor: fires each tick at most once, next tick strictly later; interval schedules always fire | **proved** |
| Enqueue only inside a transaction; claims cannot be dropped; payload typed | **types** (`broken/`) |
| Outbox: valid keys exactly; a delivered parcel is never sent again; only `complete` delivers | **proved** (`jobs/src/outbox.rt`) |
| Outbox: post only inside a transaction, item typed | **types** (`broken/forge_posted.rs`, `wrong_parcel.rs`) |
| Outbox: commit/rollback, dedupe by key, retries, crash and resend with the same key | **tested** (MemBackend and real SQLite) |
| Cron matching, least next time, the calendar | **tested** (1,079,045 checks in `jobs_check`) |
| The worker shell, SQLite, crash and restart, N workers, shutdown | **tested** (MemBackend and real SQLite) |
| Write-capable jobs: read-only kinds cannot write; the context cannot outlive the job | **types** (4 demos) |
| `complete_in`: rows + done + parcel delivered in one transaction; lost lease rolls back; foreign claim refused; claim back on failure | **tested** (`writing_suite.rs`, MemBackend and real SQLite); one transaction by construction |
| The compiler, AnTT, `db_runtime`, `db_sqlite`, SQLite, the OS clock | **trusted** |

## Do not

- Do not enqueue outside the transaction that writes the row the job is about.
- Do not assume exactly once: make handlers idempotent; use `Unique::ByPayload` for dedupe.
- Do not run a handler longer than its timeout: it may be run again elsewhere.
- Do not panic in a handler: under Rattle a panic aborts the whole process.
- Do not edit job rows by hand; a row the state machine cannot read is quarantined dead.
- Do not put secrets in a parcel: it is stored in the database. Add credentials at send time.
