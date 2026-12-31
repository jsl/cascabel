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
Because `db_runtime::Db::transaction` retries `DbError::Busy`, `ScopedDb::command`
(and `link/commands::Commands::execute`) require **`Fn`**, whereas `ScopedDb::read`
takes **`FnOnce`** (see [db/runtime/README.md](../../db/runtime/README.md#transaction-closures-fn-vs-fnonce-across-backends)).
Extract `Clone` fields or wrap non-`Clone` values (such as `cascabel_json::Json`)
in `Arc` before entering a command closure.

## Boundaries

- `ScopedDb::strict` accepts identical `.owned(...)` declarations for the same
  table. If the account column, optional owner column, resource or any action
  differs, `finish()` refuses the configuration.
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

## Owner-only collection reads and optional receipts

- **Owner-only grants:** `cascabel_authz::own_collection` sets `owner: 0`, so
  `authorize(policy, who, own_collection(&who, resource, action))` returns
  `None` when a role's only rule for `(resource, action)` is `owner_only: true`.
  Do not add a collection-wide rule or borrow an unrelated `create` grant.
  Instead, authorize the owner-scoped collection target
  `Target { resource, action, object: 0, account: who.account(), owner: who.principal() }`
  against the real policy. It preserves deny-by-default (ungranted roles,
  other owners and other accounts return `None`) and still works for read-only
  roles without `create`. Inside `ScopedDb::read` and `ScopedDb::command`,
  `owner_restricted` applies `account = ? AND owner = ?` before ordering,
  pagination and counts, and `update`/`delete` re-check each row's real `id`
  and `owner`.
- **Receipt-free sibling handle:** `ScopedDb::new` requires every entity in
  the schema in order, including a command-receipt table when used alongside
  `link/commands`. Instead of declaring a dummy resource-255 `Table`, call
  `raw.split()` before binding receipts and build the keyless handle with
  `ScopedDb::strict(keyless_raw, policy).owned(...).system("cascabel_receipt").finish()`.
  Route idempotent requests (with a client key) through `Commands::execute`, and
  keyless writes/reads through the strict sibling. Do not invent throwaway
  random keys. Every direct and `global_*` access to a `.system(...)` table
  fails with `DbError::Misuse`. Both patterns are covered by
  `scope/tests/conformance.rs` on memory and SQLite.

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
and references, another account's update and delete under a policy that is not
owner-only, owner checks, protected fields, and tables that hold the account in
different columns. A memory-only test simulates a lookup returning a row from
another account and checks that the update is refused. Two negative compilations
check the type boundary. The script uses a fresh directory per invocation and
a private SQLite file. Set OUT to a disk-backed build directory if needed.
