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

## What is proved, tested, trusted

| Claim | Status |
|---|---|
| `Allowed` and `Tenant` exist only after `authorize` decided yes, for that subject and target in one account | proved (`cascabel_authz`, its ghost invariant) |
| A list, get, edit, insert or delete through the table touches only the evidence's account | type (only these methods; each takes evidence) and tested (board self-check, `live-with-rattle.sh`: another account's card answers like a missing one) |
| `edit` cannot move a row to another account or owner | by construction (account and owner are written back after `change`); shown by this example's step 5 and **tested** (scope/tests/scoped.rs: a changeset that gives the row to the other tenant) |
| No overflow or out-of-bounds access in `cascabel_scope` itself | **proved** in the sense of the Rust dialect's safety proof: the verified build `bazel build //scope:cascabel_scope` passes (2026-12-19, run through `rb .. bz build //scope:all //scope/rule:all //scope/command:all`); the crate has no contracts of its own |
| In a scoped transaction, every filter on an owned entity is `And[account = tenant, ..]` with the account a bound value; global and unknown entities are refused; a written row's account is the tenant's; a Ref to an owned entity is checked with the guarded by-id select | **proved** for the rule (`cascabel_scope_rule`: verified build, 8 planted bugs refused); that each `ScopedTx` method applies it is **tested** (scope/tests/scoped.rs: the same checks on memory, on real SQLite and, when a server is configured, on PostgreSQL; which [attempts on another tenant's rows](PROOF-STATUS.md#what-the-self-check-tries-on-another-tenants-rows) are tried and which are not is a table there, with [what is outside it](PROOF-STATUS.md#what-the-self-check-does-not-cover)) |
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
