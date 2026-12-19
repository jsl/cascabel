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
same-key calls, changed input, reauthorization and tenant/principal isolation.
It exits a process after commit, exits again after jobs acceptance, then
reopens both files and checks one result and one processed parcel.

Run `VERIFY_STRICT=1 ./verify.sh //link/commands:cascabel_delivery //link/commands/jobs:cascabel_delivery_jobs`.
These Rust-dialect build verdicts check the code under Rattle's rules. Database
atomicity, crash recovery and delivery behavior are tested, not formally proved.
