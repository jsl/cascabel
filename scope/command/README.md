# Scoped commands

A read handler can borrow a `ScopedDb` and query a snapshot. A write handler
needs an exclusive borrow to run a command. A command works across all declared
entities in one transaction. Both views apply the authenticated account and
the database policy. Neither exposes a connection, a pool or raw transactions.

The [Board example in the test suite](tests/main.rs) moves a card and appends
history. Its two writes must commit together. This package is opt-in. Existing
`TenantTable` applications and Board's HTTP routes are unchanged.

## Wiring

1. At startup, open and migrate a database. Give `ScopedDb::new` the pool,
   a policy and a `Table` declaration per schema entity in order. Keep the
   numeric resource and action IDs consistent with that policy. For a secure
   router use the same compiled policy as `Access::policy()`.
2. Keep only the scoped handle in application state. Do not retain a raw pool
   clone or wrap the writer in interior mutability accessible to reads.
3. Pass the router's `&Allowed` to `read` or `command`. It supplies the subject
   and account. The route grant authorizes entry to the operation. Table
   permissions are evaluated separately and can cover several objects. Keep
   any narrower, command-specific restrictions in the command itself.
4. Return a result or typed refusal. Use `?` on each database operation.
   Dispatch external effects only after `command` returns success.

For example, the following is the transaction body used by a move command.
The history reference is checked against the same snapshot as the update.

```rust
fn move_card<C: Connection>(tx: &mut ScopedWrite<C>, card: i64, lane: i64) -> Outcome<i64> {
    tx.update(CARD, card, &[(LANE, Value::Int(lane))])?;
    let id = tx.insert(HISTORY, &[(LINK, Value::Int(card)), (LANE, Value::Int(lane))])?;
    Ok(id)
}
```

Here `Outcome<T>` is `Result<T, CommandError<Refusal>>`. Returning
`Err(CommandError::Refused(Refusal::Locked))` aborts even after both writes.
The runtime accepts only database errors, so a private slot carries the typed
reason back while a non-retryable rule error triggers rollback. The slot is
unique to the call. A propagated `DbError::Busy` retries the entire callback.
A callback that catches an error and returns success chooses to commit.
Keep network calls, mail, push and other irreversible operations outside the
callback. Durable delivery and client retry deduplication are separate work.

## Boundaries

- Every entity has a positive integer account column and may have a distinct
  positive integer owner column. Inserts assign these fields. Updates preserve
  them. Attempts to supply either field are refused. Global tables are outside
  this first API.
- Reads apply account and, for owner-only grants, owner predicates before
  pagination and counts. This follows the current role and owner policy model.
  Each update or delete also requires read visibility and checks its own
  action against the current row inside the write attempt.
- Reference targets must be visible, including on updates. Only Restrict
  references are accepted so implicit database actions cannot modify other
  rows. Unique keys must include the account. Validate existing data before
  adoption. The wrapper does not repair historical references or police
  writes through other database handles.
- This protects operations through the scoped API. Application code, session
  verification, policy declarations, database rules and backend behavior
  remain trusted. Reads and writes block the calling thread.

## Reproduce

From the repository root with the pinned Rattle compiler and system SQLite:

```sh
export RATTLE_CHECKOUT="$HOME/src/rattle/rattle"
VERIFY_STRICT=1 ./verify.sh //scope/command:cascabel_command
python3 tools/contracts/lock.py scope/command --check
scope/command/check-with-rattle.sh
```

The verified library build checks the Rust dialect and its calls into Rattle.
The signature lock tracks the public surface. Neither proves tenant isolation
or rollback. The separate unproved executable tests both backends, including
a simulated Busy after both writes, a domain refusal, cross-account lookups
and references, owner checks and protected fields. Two negative compilations
check the type boundary. The script uses a fresh directory per invocation and
a private SQLite file. Set OUT to a disk-backed build directory if needed.
