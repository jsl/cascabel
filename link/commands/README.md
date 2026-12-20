# Command recovery and transactional effects

This package builds on `scope/command`. The optional jobs adapter also needs
`jobs/worker`. See [the executable example](tests/main.rs) for setup and the
two SQLite restart cases.

## Write path

1. Append `receipt_entity()` after the application entities before opening the
   database. Use a reviewed migration for an existing store. Call `bind` once
   with the application tables and policy. Keep `Commands` in application state
   and give `Relay` only to the delivery worker. Reserve resource 255.
2. Supply the current route grant, a stable versioned operation name, a client
   key and canonical input bytes to `execute`. The identity includes account,
   principal, resource, action, object, operation name and key. Map
   `Failure::Conflict` to 409. Never silently reuse a key with changed input.
3. Check current permissions in the first callback. It runs inside the writer
   transaction before *every* lookup, including replay and Busy retries. A
   revoked caller must get a refusal even when a result exists. The router
   still authenticates every request. Keep IDs stable across deployments.
4. In the second callback perform scoped writes and return encoded result
   bytes plus an optional effect. The scoped handle cannot edit receipt rows.
   Busy can replay the whole callback, so keep external calls outside it.
   Propagate errors. A failure to validate or store the receipt rolls back the
   application writes. Success commits all three together.
5. Retry a lost response with the same key and input. A successful retry reads
   the stored result bytes without rerunning the domain change. The application
   owns the result codec and HTTP mapping. Only successes are retained.

The receipt stores input, result and effect bytes as supplied, up to 64 KiB
each. Use stable opaque identifiers, keep secrets and personal data out of
these fields, and include all semantically relevant input. This version has
no automatic pruning. Keep receipts and receiver deduplication records for
the full replay window. The final table position is part of schema binding.

## Key and identity limits

All text length caps are measured in **UTF-8 bytes**, not Unicode scalar values
(`chars().count()`):

- `key` (`request_key`): `1..=128` UTF-8 bytes.
- `name`: `1..=64` UTF-8 bytes. Stored in `operation` as
  `"{resource}:{action}:{object}:{name}"` (`1..=128` UTF-8 bytes; three `u64`
  values, three colons, and a 64-byte `name` total at most 127 bytes).
- `input` (`canonical_input`), `Outcome::bytes` (`outcome`), and
  `Outcome::effect` (`effect`): `0..=65536` bytes each.

These byte limits agree across every layer: `Commands::execute` checks
`key.len()`, `db_schema::Changeset::validate` checks `s.len()`, SQLite emits
`CHECK (length(CAST("request_key" AS BLOB)) BETWEEN 1 AND 128)`, and Postgres
emits `CHECK (octet_length("request_key") BETWEEN 1 AND 128)`. Multibyte UTF-8
keys with fewer than 128 characters are still rejected once their UTF-8 byte
length exceeds 128 (for example, 65 `é` = 65 chars / 130 bytes, 43 `€` =
43 chars / 129 bytes, 33 `😀` = 33 chars / 132 bytes).

### Baseline error behavior and caller validation

- If `name`, `key`, or `input` violates the bounds above, `Commands::execute`
  returns `Err(Failure::Database(DbError::Misuse("invalid request identity or size")))`
  before opening a transaction (zero application or receipt rows are written).
  Do **not** map this blindly to HTTP `500`: validate client-supplied keys at
  the request boundary (`!key.is_empty() && key.len() <= 128`) and return a
  client error (`400`/`422`) for invalid input.
- If `Outcome::bytes` or `Outcome::effect` exceeds 65536 bytes, changeset
  validation fails inside the transaction with
  `Err(Failure::Database(DbError::Invalid(_)))` and rolls back application
  writes.
- Direct schema writes that bypass `Commands::execute` fail
  `Changeset::validate` with `IssueCode::TooShort` (0 bytes) or
  `IssueCode::TooLong` (> 128 UTF-8 bytes) on `request_key` (`Target::Field(3)`).
- Do not assume the framework will silently widen `request_key`: changing the
  `128`-byte cap changes the stored receipt schema and requires an explicit
  migration. Applications that accept longer client keys (for example, 255
  characters/bytes) should keep `key` as an application-chosen identifier
  (`<= 128` UTF-8 bytes) that references their own key-index table (or an
  opaque digest/ID).

## Concurrency and crash semantics

This crate uses a single-transaction atomic model: authorization, receipt
lookup, domain writes, and receipt insertion all execute inside one `WriteTx`
holding the store's write lock (`db_runtime`'s single writer thread for a shared
`Db`, or SQLite's `BEGIN IMMEDIATE` across independent connections).

- **Same key, same payload:** at most one attempt inserts the domain row and
  receipt; concurrent callers either wait for that commit and replay the stored
  `Reply` (`replayed: true`) or receive `Failure::Database(DbError::Busy)` if
  the lock wait and `RetryPolicy` attempts are exhausted.
- **Same key, different payload:** one payload wins and commits once; all other
  callers with different `canonical_input` bytes receive `Failure::Conflict`
  (or retryable `Busy` before reading the receipt, followed by `Conflict` on
  retry) without running `apply` or modifying stored rows.
- **Scoping:** uniqueness is enforced on `(account, principal, operation,
  request_key)` where `operation` encodes `"{resource}:{action}:{object}:{name}"`,
  so concurrent identical keys across tenants, principals, or operations commit
  independently.
- **Cancellation:** `Commands::execute` is synchronous. Any error or abort
  before commit rolls back both domain writes and receipt writes so a retry
  runs cleanly once. A caller disconnect after commit leaves one domain row and
  one receipt; retrying with the same payload replays it with zero additional
  handler runs, and retrying with changed input returns `Failure::Conflict`.
- **Crash after commit:** under SQLite WAL mode (`PRAGMA journal_mode=WAL`,
  `PRAGMA synchronous=NORMAL` in `db/sqlite/src/conn.rs`), committed receipts
  survive abrupt process exit and replay on reopen with zero additional handler
  executions. Note that `synchronous=NORMAL` protects against process crash,
  not necessarily the most recent commits on sudden power loss.
- **No bounded in-progress state yet:** callers do not currently receive an
  immediate `InProgress` / `Retry-After` response while a same-key write is
  executing; introducing one changes public semantics and requires a separate
  reviewed design and contract update.

## Delivery

A pending receipt is the committed intent. Call `Relay::forward_one` from
one worker per store until it returns `Ok(None)`. The oldest pending receipt
is read in a short snapshot. Delivery runs outside that transaction. Return
success only after durable acceptance. A separate short write then clears
the pending flag. On error, retry with backoff. A permanently failing item
blocks later items in this ordered relay and needs operator intervention.

The optional `cascabel_delivery_jobs::enqueue` adapter posts to the existing
jobs outbox in a separate worker database. Its stable key combines a unique
source database namespace and receipt ID. Keep the namespace and job kind
stable, never recycle IDs, and preserve the destination's key history. Encode
account and other routing data in the parcel if the receiver needs them.
A crash between enqueue and acknowledgement repeats the same key. The jobs
outbox deduplicates that handoff. Final external delivery remains at least
once and the receiving operation must be idempotent.

## Evidence

Run `link/commands/check-with-rattle.sh` with system SQLite and the pinned
compiler. It exercises refusal, invalid receipt rollback, Busy, concurrent
same-key calls (shared `Db` and independent SQLite connections with both
default wait and `busy_timeout_ms=0`), concurrent conflicting payloads,
pre-/post-commit cancellation, reauthorization, tenant/principal/operation
scoping, and crash-after-commit replay across restart. It exits a process
after commit, exits again after jobs acceptance, then reopens both files and
checks one result and one processed parcel.

Run `VERIFY_STRICT=1 ./verify.sh //link/commands:cascabel_delivery //link/commands/jobs:cascabel_delivery_jobs`.
These Rust-dialect build verdicts check the code under Rattle's rules. Database
atomicity, crash recovery and delivery behavior are tested, not formally proved.
