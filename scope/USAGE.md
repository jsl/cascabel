# Tenant-scoped tables: for an agent building an app

Crate `cascabel_scope` (Rust dialect over `db_runtime`, tested) and the rule it applies,
`cascabel_scope_rule` (plain Rattle, proved: scope/rule/PROOF-STATUS.md). Two layers:

- **`scoped_transaction`** (and `scoped_read`): one transaction over several entities of one
  tenant. Entities are marked `owned_by(entity, "account")`; every select, count, update and
  delete on a marked entity carries `account = ?`, inserts get the account, another account's
  row is refused, and every `Ref` to a marked entity must name a row of the same tenant.
  Unmarked (global) entities are reached only through the `global_*` methods. See
  [Scoped transactions](#scoped-transactions-over-several-entities).
- **`ScopedTx::within(&mut tx, &tenancy, &key)`**: the same scoped view over a write
  transaction someone else already opened, so tenant rows commit together with rows of the
  opener's own (a job's record, an enqueue) in ONE transaction. See
  [A scoped view of an open transaction](#a-scoped-view-of-an-open-transaction).
- **`TenantTable`**: the one-entity layer over it, with `Allowed`-taking helpers. It owns the
  write handle (`Db`) of its entity; writes take `&mut self`, so a read handler (`&S`) cannot
  write through it.

Every way in takes a `Tenant` or an `Allowed`, which only `cascabel_authz::authorize` makes
(or, for a background job, a `JobAccount` decoded from its payload). The design is
[docs/access-control.md §4](../docs/access-control.md#4-evidence-types).

## What to declare

1. In the entity (`db_schema::EntityDef`), an account field and optionally an owner field:
   non-null `FieldType::Int` with `min >= 1`. Unique keys of a tenant entity must include the
   account (the board's is `(account, title)`), or a "taken" answer reveals another account.
2. One table per such entity, made once at start-up from the migrated `Db`, which moves into it:
   `TenantTable::new(db, def, entity_index, "account", Some("owner"))`. It returns
   `Err(String)` when a named field is missing or is not a non-null `Int` with `min >= 1`.
3. In the policy and router (`cascabel_authz`, `server`): a guard on each route or procedure,
   whose object guard calls `table.locate(id)`. The handler then receives `&Allowed`.

| Method | Takes | Does |
|---|---|---|
| `list(&Tenant, filter, order)` | a tenant (`allowed.tenant()`) | selects `account = tenant AND filter` (id ascending when `order` is empty); does **not** add an `owner` predicate for `owner_only` rules — pass an explicit owner filter when using `TenantTable`, or use `cascabel_command::ScopedDb` (see `scope/command/README.md`) |
| `for_insert(&Allowed)` | collection evidence | a `Changeset` with account and owner already put |
| `insert(&Allowed, ValidRow)` | the same evidence | inserts, returns the id; refuses an update, another entity's row or another account's row (`NotFound`) |
| `get(&Allowed)` | object evidence | the row `allowed.object()`, if it is in the evidence's account |
| `edit(&Allowed, change)` | object evidence | one transaction: read the row (in the account), `change(&Row)` returns `Some(Changeset)` or `None` (nothing to do: `Ok(false)`), account and owner are written back, validate, update |
| `delete(&Allowed)` | object evidence | `Ok(true)` if deleted; `Ok(false)` if missing or in another account |
| `locate(id)` | an id, no evidence | `Some(Located { account, owner })` or `None`, for the router's object guard only |
| `def()` | | the entity |

## A complete example

`scope/usage/minimal.rs`, built against the repository's unproved build and run (2026-12-19).
In an app the router makes the evidence; here `main` does the router's steps itself so the
file runs alone:

```rust
// The example in ../USAGE.md (which shows exactly this file). Build: see USAGE.md.
//
// In an app the router makes the evidence: it opens the session cookie, locates the object
// with `TenantTable::locate`, calls `authorize`, and hands the handler `&Allowed`. This file
// does those steps itself, in that order, so it runs without a server.
use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Allowed, Hmac, Policy, Rule, Subject, Target};
use cascabel_scope::TenantTable;
use db_query::{describe, Col, DbError, Dir, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;

const NOTE: usize = 0; // entity index in the schema
const TEXT: usize = 0; // field indexes of `note`
const ACCOUNT: usize = 1;
const NOTE_RESOURCE: u8 = 0;
const VIEW: u8 = 0;
const CREATE: u8 = 1;
const DELETE: u8 = 2;
const EDIT: u8 = 3;
const MEMBER: u8 = 0;

/// The tenant columns are ordinary fields: non-null `Int`s with `min >= 1`.
fn note_def() -> EntityDef {
    let field = |name: &str, ty: FieldType| FieldDef { name: name.to_string(), ty, nullable: false, default: None };
    EntityDef {
        name: "note".to_string(),
        fields: vec![
            field("text", FieldType::Text { min_len: 1, max_len: 200 }),
            field("account", FieldType::Int { min: 1, max: 1_000_000_000 }),
            field("owner", FieldType::Int { min: 1, max: 1_000_000_000 }),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

/// What the server does with a session cookie: only a verified cookie gives a `Subject`.
fn sign_in(key: &Hmac, principal: u64, account: u64) -> Subject {
    let cookie = issue_session(key, &[7u8; 16], principal, account, MEMBER, 2_000_000_000);
    match open_session(key, &cookie, 1_000_000_000) {
        Some(opened) => opened.subject(),
        None => panic!("session refused"),
    }
}

/// What the router's object guard does: locate the row, then decide on that target.
fn guard(notes: &TenantTable<MemBackend>, policy: &Policy, who: Subject, action: u8, id: i64) -> Option<Allowed> {
    let at = notes.locate(id).ok().flatten()?;
    authorize(policy, who, Target { resource: NOTE_RESOURCE, action, object: id as u64, account: at.account, owner: at.owner })
}

/// A `DbError` is a typed value (`NotFound`, `Invalid(issues)`, `Busy`, ...); `describe` names it.
fn ok<T>(result: Result<T, DbError>) -> T {
    match result {
        Ok(value) => value,
        Err(e) => panic!("database: {}", describe(&e)),
    }
}

fn main() {
    // 1. Open the database and hand it to the table: no other handle is kept.
    let schema = Schema::new(vec![note_def()]).ok().expect("schema");
    let def: Arc<EntityDef> = Arc::clone(schema.entity(NOTE).expect("entity"));
    let mut db = Db::open(MemBackend::new(), schema, Vec::new(), default_config()).ok().expect("open");
    db.migrate(MigratePolicy::Safe).ok().expect("migrate");
    let mut notes = match TenantTable::new(db, Arc::clone(&def), NOTE, "account", Some("owner")) {
        Ok(t) => t,
        Err(e) => panic!("note table: {}", e),
    };

    // 2. The policy: members view, create, edit and delete notes (of their own account only).
    let rule = |action| Rule { resource: NOTE_RESOURCE, action, role: MEMBER, owner_only: false };
    let policy = Policy::new(vec![rule(VIEW), rule(CREATE), rule(DELETE), rule(EDIT)]);
    let key = Hmac::new(&[42u8; 32]);
    let ana = sign_in(&key, 1, 10); // principal 1 in account 10
    let bo = sign_in(&key, 2, 20); // principal 2 in account 20

    // 3. Create: collection evidence; the table puts account and owner into the row.
    let create = authorize(&policy, ana, own_collection(&ana, NOTE_RESOURCE, CREATE)).expect("ana may create");
    let mut cs = notes.for_insert(&create);
    cs.put(TEXT, Value::Text("ana's note".to_string()));
    let row = cs.validate().ok().expect("valid row");
    let id = ok(notes.insert(&create, row));

    // 4. List: by tenant. Each account sees only its own rows.
    let view = |who: Subject| authorize(&policy, who, own_collection(&who, NOTE_RESOURCE, VIEW)).expect("view");
    let ana_rows = ok(notes.list(&view(ana).tenant(), Filter::All, vec![(Col::Id, Dir::Asc)]));
    let bo_rows = ok(notes.list(&view(bo).tenant(), Filter::All, Vec::new()));
    println!("ana sees {} note(s): {:?}", ana_rows.len(), ana_rows.iter().map(|r| r.text(TEXT)).collect::<Vec<_>>());
    println!("bo sees {} note(s)", bo_rows.len());
    println!("the stored account is {}", ana_rows[0].int(ACCOUNT));

    // 5. Edit: object evidence. A change that tries to move the row to account 20 is undone:
    //    the table writes the account and owner back before it validates.
    let edit = guard(&notes, &policy, ana, EDIT, id).expect("ana may edit her note");
    let changed = ok(notes.edit(&edit, |row| {
        let mut cs = Changeset::for_update(row);
        cs.put(TEXT, Value::Text("ana's note, edited".to_string()));
        cs.put(ACCOUNT, Value::Int(20));
        Ok(Some(cs))
    }));
    let after = ok(notes.get(&edit)).expect("still there");
    println!("edited: {}; text {:?}, account {}", changed, after.text(TEXT), after.int(ACCOUNT));
    println!("bo sees {} note(s)", ok(notes.list(&view(bo).tenant(), Filter::All, Vec::new())).len());

    // 6. Delete: object evidence. The guard refuses bo (another account) before any handler.
    match guard(&notes, &policy, bo, DELETE, id) {
        Some(_) => println!("unexpected: bo may delete ana's note"),
        None => println!("bo deleting note {}: refused by the guard", id),
    }
    let allowed = guard(&notes, &policy, ana, DELETE, id).expect("ana may delete her note");
    match notes.delete(&allowed) {
        Ok(gone) => println!("ana deleting note {}: {}", allowed.object(), if gone { "deleted" } else { "not found" }),
        Err(e) => println!("delete failed: {}", describe(&e)),
    }
}
```

It prints:

```
ana sees 1 note(s): ["ana's note"]
bo sees 0 note(s)
the stored account is 10
edited: true; text "ana's note, edited", account 10
bo sees 0 note(s)
bo deleting note 1: refused by the guard
ana deleting note 1: deleted
```

To build it yourself: `scope` has no `crates.txt`, so link it like a `build.sh` binary with
direct dependencies `core std cascabel_authz cascabel db_schema db_query db_runtime db_sqlite
cascabel_scope` (all in the root `build.sh`'s crate table). The board
(`examples/board/src/main.rs`: `app()`, `card_create`, `card_update`, `card_delete`,
`locate_card`) is the full use, behind `Router::secure`.

## Scoped transactions over several entities

Mark the owned entities next to the schema, once, at start-up:

```rust
use cascabel_scope::{owned_by, scoped_read, scoped_transaction, JobAccount, Tenancy, TenantKey};

let tenancy = Arc::new(Tenancy::new(&schema, &[owned_by("project", "account"), owned_by("task", "account")])
    .unwrap_or_else(|issues| panic!("tenancy: {}", issues.join("; "))));
// keep `db: Db<_>` and `tenancy` in the app state; `db.reader()` for read paths
```

`Tenancy::new` lists every problem: an unknown entity or field, an account field that is not a
non-null `Int` with `min >= 1`, an entity marked twice, a unique without the account field.
`tenancy.describe(&schema)` prints one line per entity (`task: owned by account`, `audit: global`)
for the review.

In a write handler (it has `&mut S`, so `&mut app.db`) and the evidence:

```rust
let key = TenantKey::of(&allowed.tenant());
let r: Result<i64, AppError> = scoped_transaction(&mut app.db, &app.tenancy, &key, move |tx| {
    let mut p = tx.new_row(PROJECT)?;                 // the account is already put
    p.put(NAME, Value::Text(name.clone()));
    let project = tx.insert(&p.validate().map_err(DbError::Invalid)?)?;
    let mut t = tx.new_row(TASK)?;
    t.put(T_PROJECT, Value::Int(project));            // a Ref: must be a row of this tenant
    let task = tx.insert(&t.validate().map_err(DbError::Invalid)?)?;
    if tx.count(TASK, Filter::All)? > 100 {
        return Err(AppError::TooMany);                // the app's own error: rolls back
    }
    tx.global_insert(&audit_row(task)?)?;             // a global entity: named method only
    Ok(task)
});
```

`AppError` is the app's error type: `impl From<DbError> for AppError` and
`impl db_runtime::TxError for AppError` (`fn database(&self) -> Option<&DbError>`, so a `Busy`
inside it is still retried). `DbError` itself is a `TxError`. In a read handler use
`scoped_read(&app.db.reader(), &app.tenancy, &key, move |tx| ..)` (get, select, count,
global_get, global_select).

| `ScopedTx` method | On an owned entity | On a global entity |
|---|---|---|
| `new_row(e)` | a `Changeset` with the account put | `Misuse` |
| `get`, `select`, `count` | `account = tenant AND ..` | `Misuse` (use `global_get`, `global_select`, `global_count`) |
| `insert(row)` | refused unless the row's account is the tenant's (`NotFound`); every Ref to an owned entity must find its row in the tenant (`NotFound`) | `Misuse` (use `global_insert`: Refs checked the same way) |
| `update(row)` | the stored row must be in the tenant (`NotFound`); the new account must be the tenant's; Refs as for insert | `Misuse` (use `global_update`) |
| `delete(e, id)`, `delete_where(e, filter)` | only the tenant's rows (`false` / `0` otherwise) | `Misuse` (use `global_delete`) |
| `global_*` | `Misuse` | the raw statement |

**References are decided by the declaration.** For every field the schema declares as
`FieldType::Ref { entity, .. }`, the target's classification decides: a Ref to an **owned**
entity must name a row of the same tenant (one guarded by-id select, `account = tenant AND id =
?`, `LIMIT 1`; a row of another tenant and a missing row both give `NotFound`); a Ref to a
**global** (or system) entity is not checked against a tenant; `Null` is not checked. This holds
for `insert`, `update`, `global_insert` and `global_update`, so no handler code compares
accounts. Cost: at most one select per `Ref` field of the written entity (bounded by the
schema, independent of the data). `update` also reads the stored row once in the tenant.

**Jobs.** A handler that enqueues work for the tenant stores `JobAccount::of(&allowed.tenant())
.to_wire()` (an `i64`) in the payload; the job decodes it with `JobAccount::from_wire(n)?` (the
checked constructor: a positive id, else `Misuse`) and runs with `TenantKey::for_job(&job)`,
the same `TenantKey` type a request builds with `TenantKey::of(&tenant)`: there is one tenant
key for scoping, whichever way in. `from_wire` checks the form of the value, not who wrote it:
the jobs table is written only by the server through enqueue. A write-capable job
(`cascabel_jobs_worker::WriteRegistry::register_write`, `&mut WriteJobCx<B>`) writes its tenant
rows through `ScopedTx::within` inside `cx.transaction(..)`, so they commit in the same
lease-checked transaction as the job's own rows (next section).

## A scoped view of an open transaction

`scoped_transaction` opens its own transaction. When tenant rows must commit together with
statements the scoping must not touch (enqueueing a job, a job's own record, or, with `lane/writing-jobs`' `complete_in`, its completion; on `main` the worker still stores the completion after the commit),
open the transaction yourself and take a scoped view of it:

```rust
// A request: enqueue a job and write the tenant's row in ONE transaction.
let (jobs, decl, tenancy) = (app.jobs.clone(), decl.clone(), Arc::clone(&app.tenancy));
let key = TenantKey::of(&allowed.tenant());
let wire = JobAccount::of(&allowed.tenant()).to_wire() as u64;
app.db.transaction_with(move |tx| {
    jobs.enqueue(tx, &decl, &(wire, client as u64)).map_err(db_error)?; // unscoped, the opener's
    let mut view = ScopedTx::within(tx, &tenancy, &key);                // from here: scoped only
    let mut row = view.new_row(INVOICE)?;
    row.put(I_CLIENT, Value::Int(client));                               // checked in the tenant
    view.insert(&row.validate().map_err(DbError::Invalid)?)
})

// A write-capable job: tenant from the payload, rows and its own record in ONE transaction.
fn bill(app: &App, p: (u64, u64), cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    let key = match JobAccount::from_wire(p.0 as i64) {
        Ok(job) => TenantKey::for_job(&job),
        Err(_) => return claim.fail(FailReason::BadPayload),
    };
    let tenancy = Arc::clone(&app.tenancy);
    match cx.transaction(move |tx| {                   // checks the job's lease in this transaction
        tx.insert(&job_log_row(tx)?)?;                 // the job's own, unscoped row
        let mut view = ScopedTx::within(tx, &tenancy, &key);
        view.insert(&invoice_row(&view, p.1 as i64)?)  // another tenant's client: NotFound, all rolls back
    }) { Ok(_) => claim.complete(), Err(_) => claim.fail(FailReason::Permanent) }
}
```

The view applies exactly what `scoped_transaction` applies (`scoped_transaction` is built on
`within`). What the types guarantee:

- while the view exists the unscoped `tx` cannot be used (the view borrows it mutably:
  `scope/broken/within_outer_tx_while_view.rs`);
- the view gives no way back to the unscoped transaction (`scope/broken/within_reach_raw_tx.rs`);
- the view cannot outlive the borrow of the transaction, so it cannot be stored or used after
  the commit (`scope/broken/within_view_escapes.rs`);
- the view has no commit: the opener's closure commits or rolls back, and any `Err` from the
  view, returned with `?`, rolls back the opener's own statements too.

Statements the opener runs on `tx` before making the view, or after its last use, are not
scoped: that is the point, and it is also the one thing to review (keep them to the opener's
own rows). With the `lane/writing-jobs` worker (`JobDb::complete_in(claim, |tx| ..)`), the same
`ScopedTx::within(tx, ..)` goes inside `complete_in`'s closure, so the tenant rows and the job's
completion commit in one transaction.

`scope/usage/tenant_jobs.rs` is a complete program showing the three paths (a direct write, a
Ref, a job), each with a cross-tenant attempt; `scope/check-with-rattle.sh` builds it, runs it
and compares its output with `scope/usage/tenant_jobs.expected`:

```
client: owned by account
rate: global
invoice: owned by account
job_log: system
cascabel_job: system
cascabel_job_unique: system
cascabel_job_tick: system
direct: ana renames bo's client: refused (NotFound)
ref: ana invoices her client at the global rate: written
ref: ana invoices bo's client: refused (NotFound)
job: request enqueues two jobs with its own invoice: written
job 1: done
job 2: dead (failed, nothing of it written)
job: billed 1, refused 1; job_log rows 1; invoices 3
bo sees 0 invoice(s)
```

## Typed errors

Every method but `new` returns `db_query::DbError` (render it with `db_query::describe`). The
ones the table adds itself:

| Error | When |
|---|---|
| `DbError::NotFound` | `insert`: the row is an update, of another entity, or not in the evidence's account. `edit`: the row is missing or in another account, or the changeset names another id |
| `DbError::Invalid(issues)` | `edit`: the changeset fails validation (`db_schema::Issue`s, per field) |
| `Ok(false)` | `delete`: missing or in another account; `edit`: `change` returned `None` |
| `Ok(None)` | `get`, `locate`: no such row (for `get`, also: in another account) |

Another account's row and a missing row give the same answer, so a handler cannot tell them
apart, and must answer both the same way (the board answers 404 for both). Other `DbError`s
(`Busy`, `Constraint`, `Io`, ...) come from `db_runtime` unchanged.

## What the compiler refuses

Each line below was built against this crate on 2026-12-19 and refused with exactly that one
error. The last six are `scope/broken/*.rs`, which the root `check-with-rattle.sh` requires
Rattle to refuse; forging a `Tenant` is also `authz/broken/forge_tenant.rs`.

| You write | Error |
|---|---|
| `notes.list(10, ..)` (an account number) | ``expected `&Tenant`, found `i32` `` |
| `Tenant { account: 10 }` | `` `Tenant` has no visible field `account` `` |
| `notes.get(id)` / `notes.delete(id)` (an id from the request) | ``expected `&Allowed`, found `i64` `` |
| `app.cards.delete(allowed)` in a GET (`&App`) | `this place can't be borrowed as mutable` |
| `scoped_transaction(&mut app.db, ..)` with `app: &App` | `this place can't be borrowed as mutable` |
| `TenantKey { account }` | `` `TenantKey` has no visible field `account` `` |
| `view.tx.delete_where(..)` on a `ScopedTx::within` view | `` `ScopedTx<C>` has no visible field `tx` `` |
| `tx.delete_where(..)` while a view of `tx` is alive | `this is borrowed while it is mutably borrowed` |
| storing a view beyond the transaction's borrow | `a lifetime may not live long enough` |

## What is proved, what is tested

This section is about the check of a written row. One proved function, `cascabel_scope_rule::tenant_row`,
makes it for every table:

> Given a table declared as owned by an account, an account and a row, `tenant_row` returns exactly that row
> when the table's declared account column holds that account, and otherwise refuses it with a stated reason.

This is the contract of a library function, checked by a library build. [What such a build leaves
open](#where-the-proof-stops) is at the end of this section.

It is proved for every declaration, table number, account and row. "The table" is the number the function
is given: that it is the number of the row's own table, and that the account is the tenant's, is tested
code. The check covers a new row and the new values of an update. It does not cover the stored row that an
update changes, and it says nothing about what a database does.

| The table is declared | The row's account column holds | `tenant_row` answers | The caller of `ScopedTx::insert` or `update` sees |
|---|---|---|---|
| owned, account in column `a` | this account | that row | the write goes on |
| owned, account in column `a` | anything else: another number, Null, a text | `OtherTenant` | `NotFound` |
| owned, account in column `a` | nothing: the row has no column `a` | `OutOfRange` | `Misuse` |
| global or system | (not looked at) | `Global` | `Misuse` |
| not at all: its number is outside the declaration | (not looked at) | `OutOfRange` | `Misuse` |

The five lines exclude one another and leave no case out, so the line fixes the answer, and a row comes back
only in the first. `OutOfRange` stands in two lines, so it does not say which of the two it was. A row that is
handed on can still be refused by a later step: in `ScopedTx`, a reference; a constraint; the database.

### What every caller gets

Proved once, in `scope/rule`. An application writes no contract, lemma or proof for its own tables. Each line
says what a library function returns:

1. `tenant_row` accepts a row exactly when the given table is owned and its account column holds the given account.
2. What it returns is the row it was given: the same definition, id and values.
3. Every other row is refused, with the reason that the table above fixes for its case.
4. `global_write_allowed`, which decides the `global_*` writes, refuses a table that is classed as owned,
   under `Tenancy::new` and under `Tenancy::strict`.
5. `scope_filter` gives, for a scoped read, count or delete, exactly "account = this account AND the filter
   it was given". For a global or unknown table it gives a refusal. (`ScopedWrite::delete` looks the row up
   under that filter and then deletes it by its id.)
6. `scope_select` also keeps the table, order, limit and offset of the select.
7. `verify_classifications` accepts a list of classifications only if every entry was classified without
   conflict. That the list has one entry for each table is tested code.

### What each application must establish

| Obligation | Who checks it |
|---|---|
| Each tenant table is declared, with its account column | `Tenancy::strict` refuses to start if a table is left out (tested). **`Tenancy::new` takes such a table as global** |
| The account column exists, is a non-null integer of 1 or more, and is in every unique key | the start-up check (tested) |
| **The account column really says whose row it is** | review only |
| The definition matches the real table | nothing to do if the library's migration made it, else the application's tests |
| The tenancy is made from the same schema as the database handle | review only. With another schema the check can look at the wrong column |
| Account ids lie between 1 and 2^63 - 2 | `ScopedTx` maps 0 and larger numbers to one reserved account; `ScopedDb` refuses 0 and numbers above 2^63 - 1 |
| **The `Allowed` is for this action and this object** | the application's routes. The row check looks at the account only |
| **The account in a job's payload was put there by the server (`JobAccount::of`), never taken from a request** | review only. `JobAccount::from_wire` accepts any positive number |
| **`locate`, which reads a row by its id without the account, is called only by the router's object guard** | review only |
| A form's allowlist holds only the columns a user may edit | review. A wrong account is refused anyway; a wrong value in another column, such as an author, is not |
| No raw handle writes tenant tables; who belongs to an account, and what a page prints, are right | review; outside this check |

### What is only tested, or only read

| Boundary | State |
|---|---|
| `scoped_transaction` / `ScopedTx`: `insert` and `update` give `tenant_row` the number of the row's own table and the tenant's account, and send the row that it returned | **tested** on two unrelated schemas ([the cases](PROOF-STATUS.md#one-check-two-schemas)), with planted bugs that skip the check, take the account from the row, give another table's number, or check one row and send another. `TenantTable`'s insert and edit pass through `ScopedTx::insert` and `ScopedTx::update` |
| `ScopedDb` / `ScopedWrite`: `insert` and `update` give `tenant_row` the number of the row's own table | **tested** with two tables that hold the account in different columns ([scope/command/tests/main.rs](command/tests/main.rs), `moved_account`): another table's number refuses a right row |
| `ScopedWrite::update` refuses a stored row from another account even if the lookup returns it | **tested** with a simulated wrong reply in memory ([`update_rechecks_account`](command/tests/main.rs)). The same principal has access to both accounts. The update returns `NotFound`, the card stays unchanged and the update succeeds in the card's own account. Omitting the call to `tenant_row` fails this test. |
| `ScopedWrite::insert` calls `tenant_row`, and both methods send the row the rule returned | **read in the source**. No test fails if `insert` leaves the call out. Insert sets the account itself. Both methods reject an account field supplied by the caller. When the rule accepts a row, it returns that same row, so a successful write cannot distinguish which one the method sent. |
| `scoped_transaction` / `ScopedTx`: `insert` and `update` look a reference up in the tenant when the `Tenancy` declares its target table owned | **tested**; the form of the look-up is proved (`ref_probe`) |
| The `global_*` writes ask `global_write_allowed` | **tested** |
| In a `Tenancy`, `global_write_allowed` reads a list of classes and `tenant_row` a list of marks. The two lists agree on each table | **not proved**; both are made from the same declaration, and the suite tries both checks on its own tables |
| `scoped_transaction` / `ScopedTx`: `update` looks the stored row up in the tenant first, and stops if there is none | **tested**, with a planted bug that drops the look-up; that its filter carries the account condition is proved (items 5 and 6 of "What every caller gets") |
| `ScopedDb` / `ScopedWrite`: `update` and `delete` look the stored row up in the account first, and stop if there is none | **tested** under a policy that is not owner-only ([scope/command/tests/main.rs](command/tests/main.rs), `other_account`): another account's update and delete are `NotFound` and the row stays; that the filter carries the account condition is proved (items 5 and 6 of "What every caller gets") |
| The SQL text of a select, count, insert, update or delete, and its list of parameters | SQLite: **proved** to equal a specification (`db_query`'s `render`). PostgreSQL: **tested**; its driver makes the text of a select and an insert itself, and rewrites the text of the others |
| The statement that `db_query::store` makes carries the row's values; the driver, the transaction and the database do their part | **tested** |

### An update has two checks

In `ScopedTx::update`:

| | The existing row | Replacement ownership |
|---|---|---|
| Question | Is the row that is changed this tenant's? | Do the new values keep it this tenant's? |
| Decided by | the look-up of the stored row, with the filter of `scope_select`: "account = this account AND id = this id" | `tenant_row`, on the new values |
| Accepted exactly when | the look-up finds a row: **tested**. Proved is only that its filter carries "account = this account" beside the filter it was given; the id part comes from `db_query::by_id`, which has no contract | the new account column holds this account: **proved** |
| Refused | no row, `NotFound`: **tested** | `OtherTenant` or another fixed reason: **proved** |
| What only this check stops | an update of another account's row whose new values name the caller | an update of the caller's own row whose new values name another account |

`ScopedWrite::update` makes the same two checks and also applies the policy: it may add an owner condition to
the look-up, and it can refuse the row that was found.

The UPDATE statement itself names only the row's id, not the account. That the account is not an editable
field is a third thing: `ScopedWrite` refuses the field by its number (tested); `ScopedTx` accepts it only
with the tenant's own value.

### Where the proof stops

An insert, step by step:

1. The handler calls `scoped_transaction` with `TenantKey::of(&allowed.tenant())`. (A job makes its key
   with `TenantKey::for_job`, from the account in its payload, and calls `scoped_transaction` or
   `ScopedTx::within`.) Tested.
2. `new_row` puts the account; `cast_form` and `put` set the other columns. Tested.
3. `validate` gives a `ValidRow`: proved to fit its definition. That says nothing about the tenant.
4. `ScopedTx::insert` finds the table's number by the row's table name. Tested.
5. **`tenant_row` returns the row, or refuses it. Proved. The proof stops here, at the row it returns.**
6. `ScopedTx::insert` looks up the references whose target table the `Tenancy` declares owned, and sends the row
   from step 5 on. Tested.
7. `db_query::store` makes the statement and the backend runs it. Tested.

The next function after step 5 is ordinary code without contracts. An update is the same from step 4 on, with
the look-up of the stored row before step 5. No statement here is about what a database carries out.

**These are library builds.** The verified build of `scope/rule` checks a library, not a whole program.
[Rattle's threat model](https://github.com/rattle-foundation/rattle/blob/9e57822798fe1ee3dd8db771fc9cd88ac631c053/rattle/docs/THREAT_MODEL.md)
says of these ("Unlinked libraries"): "A library may have unproved modules, and some checks only run on a
whole program, so a library that builds can still have a false contract. Only rely on its contracts from a
verified program."
No program in this repository that uses the rule has a proof build of its own.

## What is proved, tested, trusted

| Claim | Status |
|---|---|
| `Allowed` and `Tenant` exist only after `authorize` decided yes, for that subject and target in one account | proved (`cascabel_authz`, its ghost invariant) |
| A list, get, edit, insert or delete through the table touches only the evidence's account | type (only these methods; each takes evidence) and tested (board self-check, `live-with-rattle.sh`: another account's card answers like a missing one) |
| `edit` cannot move a row to another account or owner | by construction (account and owner are written back after `change`); shown by this example's step 5 and **tested** (scope/tests/scoped.rs: a changeset that gives the row to the other tenant) |
| No overflow or out-of-bounds access in `cascabel_scope` itself | **proved** in the sense of the Rust dialect's safety proof: the verified build `bazel build //scope:cascabel_scope` passes (2026-12-31); the crate has no contracts of its own |
| In a scoped transaction, every filter on an owned entity is `And[account = tenant, ..]` with the account a `Value`; global and unknown entities are refused; `tenant_row` returns exactly the row it was given when the row's account is the tenant's, and else refuses it; a Ref to an owned entity is checked with the guarded by-id select | **proved** for the rule (`cascabel_scope_rule`: verified build, 13 planted bugs refused; [what exactly](#what-is-proved-what-is-tested)); that each `ScopedTx` method applies it is **tested** (scope/tests/scoped.rs: the same checks on memory, on real SQLite and, when a server is configured, on PostgreSQL; which [attempts on another tenant's rows](PROOF-STATUS.md#what-the-self-check-tries-on-another-tenants-rows) are tried and which are not is a table there, with [what is outside it](PROOF-STATUS.md#what-the-self-check-does-not-cover)) |
| A `Ref` to an owned entity, written in a scoped transaction or view (insert, update, global insert/update), names a row of the same tenant; a Ref to a global entity is allowed | the probe is **proved** (`ref_probe`); that the shell calls it on every write is **tested** (scope/tests/scoped.rs, memory, SQLite and PostgreSQL) and guarded by **planted bugs**: `PLANTED=1 scope/check-with-rattle.sh` drops the check from insert, from update, from global_insert and from global_update, skips the probe, accepts a probe that found nothing, and drops update's stored-row check; the self-check fails for each, on each backend it runs on |
| `ScopedTx::within` applies the same rules as `scoped_transaction`; the unscoped transaction is unreachable through it; it cannot outlive or commit the outer transaction | same code path (**by construction**: `scoped_transaction` calls `within`); unreachability and lifetime **enforced by types** (three `scope/broken` demos); cross-tenant Ref, direct write, delete and system-table writes through a view, with rollback of the opener's own row, **tested** |
| A job's tenant key is the same type as a request's | **enforced by types** (`TenantKey::for_job(&JobAccount)` and `TenantKey::of(&Tenant)` return the one `TenantKey`); a WriteRegistry job writing through the view is **tested** (scope/usage/tenant_jobs.rs, output compared) |
| A read handler cannot write through the table or a scoped transaction | **type**: writes need `&mut` (scope/broken, db/runtime/broken) |
| The tenant filter for code that keeps another write handle or opens a raw transaction | **not provided**: `Db` is no longer `Clone`, but an app can still `split()` one at start-up and use it raw; only review catches that (docs/concurrency.md §7) |
| `locate` needs no evidence, so a handler that calls it learns whether an id exists elsewhere | open problem (docs/access-control.md §9) |
| SQLite and the in-memory store | tested (`db/sqlite` conformance), trusted beyond that |

## Do not

- Do not keep a raw handle (`db.split()`) next to a table or a tenancy for owned entities: use
  `scoped_transaction` or `ScopedTx::within`, the only paths that apply the rule.
- Do not write owned rows on the raw `tx` before or after a `ScopedTx::within` view: the raw
  statements are the opener's own (job records, enqueues) and are not scoped.
- Do not put a `Db` behind a `Mutex`/`RwLock` in the state: a GET could then write.
- Do not call `locate` from a handler: it is for the router's object guard.
- Do not take an object id from the request in a handler: use `allowed.object()` (the table
  methods already do).
- Do not answer "not yours" differently from "not found".
- Do not declare a unique key on a tenant entity without the account field in it.
