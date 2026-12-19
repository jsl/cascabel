# Live-schema migrations that keep the data

An application declares its schema (`db_schema::Schema`) and, next to it, an `Evolution`: the
renames it means and an acknowledgement for each destructive change it accepts. A migration is
a value, a `Plan`: you preview it without touching the database, then apply *that* plan. Apply
takes a verified backup first and runs everything in one SQLite transaction.

Code: `db/query/src/evolve.rt` (plain Rattle, proved: planning, classification, gates, SQL) and
`db/sqlite/src/migration.rs` (Rust dialect, tested: preview, backup, apply). Tests:
`db/sqlite/src/migration_tests.rs`, run by `./build.sh sqlite --run` (Rattle) and
`./check-with-rustc.sh` (rustc proxy, system SQLite).

## What the old path does (still there, unchanged)

`db_query::store::migrate(conn, target, policy)` (and `Db::migrate`, which runs it in one write
transaction) diffs the recorded schema against the declared one with `migrate::diff`:

- It can only **append**: new entities, new trailing fields that are nullable or have a default
  (`ALTER TABLE ADD COLUMN`), new uniques (`CREATE UNIQUE INDEX`) and Ref indexes. Any change to
  an existing field (a wider limit included), a reordered field, a dropped field, or a changed
  entity check is refused with `rebuild needed: entity.field`. Nothing can make those changes.
- A renamed entity looks like a new entity plus a dropped one. A unique whose field list changed
  is a `DropIndex` plus a create.
- `MigratePolicy::Safe` refuses `DropTable` and `DropIndex`. `MigratePolicy::AllowDestructive`
  is one **blanket** switch: it drops every stored table the declaration no longer names, so a
  rename, or a typo in an entity name, **deletes the table and its rows**. The test
  `old_behaviour_checks` shows it: a renamed `item` comes back as an empty `thing` (38 rows lost).
- A new unique over duplicate rows fails inside `CREATE UNIQUE INDEX`; the transaction rolls
  back, and the error is a constraint error with no count.
- There is no preview of the SQL (only `store::plan`'s step list, diffed again at apply time),
  no backup, and no record of what was applied other than the schema text.

## Declaring

```rust
use db_query::evolve::Evolution;

let mut ev = Evolution::none();            // only safe steps
ev.rename_field("note", "body", "text");   // entity (new name), old field, new field
ev.rename_entity("tag", "label");          // old entity, new entity
ev.allow_narrow("note", "priority");       // Int 1..5 -> 1..3, NOT NULL, fewer enum names, ...
ev.allow_drop("note", "author");           // drop one field
ev.allow_drop_entity("note_tag");          // drop one stored entity
ev.allow_add_required("note", "owner");    // NOT NULL without a default (needs an empty table)
```

Each acknowledgement names one step. There is no blanket flag, and an acknowledgement of one
field does not cover another (tested for every destructive kind). Renames are never inferred:
`body` disappearing and `text` appearing is a drop plus an add, refused without `allow_drop`. A
declaration may keep its renames and acknowledgements after they were applied: a rename whose
old name is no longer stored, or an unused acknowledgement, does nothing.

## Previewing and applying

```rust
use db_query::{plan_json, plan_table};
use db_sqlite::migration::{apply, preview, ApplyOptions};

let plan = preview("app.db", &declared, &ev)?;          // opens read-only, or not at all
println!("{}", plan_table(&plan));                      // or plan_json(&plan)
let applied = apply("app.db", &plan, &ApplyOptions::backup_to("app.db.before-0042"))?;
```

A real preview (the worked `note` schema, `body` renamed, `priority` narrowed to 1..3, `author`
dropped, `color` added):

```
migration 58f24e8fddc70a96 -> d5a1e81d43512d1f
  1. rename field note.body -> text  [declared]
  2. narrow field note.priority  [destructive (acknowledged)]
  3. add field note.color  [safe]
  4. drop field note.author  [destructive (acknowledged)]
  probe: rows that break field note.priority must be 0
  probe: rows that break check note.due_after_created must be 0
  sql: CREATE TABLE "_cascabel_rebuild" ("id" INTEGER PRIMARY KEY AUTOINCREMENT, "title" TEXT NOT NULL, ...) STRICT
  sql: INSERT INTO "_cascabel_rebuild" ("id", "title", "text", ..., "color") SELECT "id", "title", "body", ..., NULL FROM "note"
  sql: DELETE FROM "sqlite_sequence" WHERE "name" = '_cascabel_rebuild'
  sql: INSERT INTO "sqlite_sequence" ("name", "seq") SELECT '_cascabel_rebuild', "seq" FROM "sqlite_sequence" WHERE "name" = ?1
  sql: DROP TABLE "note"
  sql: ALTER TABLE "_cascabel_rebuild" RENAME TO "note"
  sql: CREATE UNIQUE INDEX "uq_note_title" ON "note" ("title")
```

Without the three declarations the same preview is refused:
`refused: destructive step without its acknowledgement: narrow field note.priority`.

`plan_json` gives the same as JSON: `{"from":hash,"to":hash,"steps":[{"step","class",
"destructive"}],"probes":[{"probe","sql"}],"sql":[{"sql","params"}]}`. The hashes are FNV-1a
64 of the stored and declared schema texts (identifiers, not security).

### What runs is what was shown

`Plan` has private fields and only `evolve::plan` builds one. `preview` prints
`plan.statements()` and `plan.probe_sql()`; `apply` runs exactly those values, in order, and
nothing else of the plan's making. `apply` refuses (`Changed`) if the database no longer holds
the schema text the plan was made from (`plan.from_body()`), so a stale or foreign plan cannot
run. This is a guarantee of the types (private fields, one constructor), not a proof.

### Order of `apply`

1. An empty plan (the database already has the declared schema) is a **no-op**: no backup,
   nothing written. Re-running a migration is therefore idempotent.
2. `PRAGMA foreign_keys=OFF` on the migrating connection (it is a no-op inside a transaction,
   so it comes first). With foreign keys on, `DROP TABLE` of a rebuilt parent would run its
   `ON DELETE CASCADE` and **delete the children's rows**: a planted bug that leaves them on
   makes 5 checks fail (links lost).
3. The stored schema text must equal `plan.from_body()`.
4. **Backup**: `VACUUM INTO ?1` (the path is a bound parameter) to `backup_to`, which must be
   given and must not exist. The backup is opened read-only and must pass `quick_check`, hold
   the same schema text, and the same row count in every stored table; otherwise `Backup(..)`
   and nothing changes.
5. `BEGIN IMMEDIATE`; `PRAGMA data_version` must be unchanged since before the backup (no other
   connection committed in between); the schema text is read again inside the transaction.
6. **Drift check**: every stored table has exactly the columns of the stored schema
   (`pragma_table_info`), else `Changed`.
7. **Probes**: each must count 0 offending rows, else `Refused { probe, offending }` (e.g.
   `refused: 12 rows that break field item.qty (must be 0)`).
8. The statements, in order. Any failure rolls the whole transaction back
   (`Failed { index, sql, error }`).
9. `PRAGMA foreign_key_check` must return no row, else `Integrity` and roll back.
10. The new schema text (meta table) and a row in `_cascabel_migrations` (from hash, to hash,
    step count, the plan as JSON); `COMMIT`; foreign keys back on.

SQLite DDL is transactional, so a failure or a crash at any point leaves the database as it
was before `apply` (tested both ways, below).

## Steps and how each is classified

| Step | Class | How it runs | Data probe |
|---|---|---|---|
| add entity | safe | `CREATE TABLE`, its uniques and Ref indexes | none |
| add field, nullable | safe | `ALTER TABLE ADD COLUMN` (if the stored fields are an unchanged prefix), else rebuild | none |
| add field with a default | safe | as above; old rows read the default | the default fits the field |
| add Ref index | safe | `CREATE INDEX` | none |
| widen | safe | rebuild | none (also: nullable, a changed default, more enum names, Bool to a covering Int, a Ref retargeted to its declared renamed entity) |
| drop unique, drop or relax an entity check | safe | `DROP INDEX` or rebuild | none |
| add unique | safe if the data allows | `CREATE UNIQUE INDEX` | rows in duplicate groups (NULLs never conflict, as in SQLite) |
| change entity checks | safe if the data allows | rebuild | rows breaking each declared check |
| rename entity, rename field | declared | rebuild (children rebuilt to point at the new name) | none |
| narrow | **destructive**: `allow_narrow` | rebuild | rows breaking the new field (NOT NULL, CHECK) |
| add required field (NOT NULL, no default) | **destructive**: `allow_add_required` | rebuild | every row (it applies to an empty table only) |
| drop field | **destructive**: `allow_drop` | rebuild without the column | none |
| drop entity | **destructive**: `allow_drop_entity` | `DROP TABLE` | none |
| type change across storage classes (Int to Text, ...), Ref to another target or to a non-Ref | **refused** | | declare a new field, copy in application code, then drop the old one |
| ambiguous rename (old and new names both stored, or the old name still declared) | **refused** | | |

A **rebuild** is SQLite's documented procedure: create the declared table as
`_cascabel_rebuild` (constraint names are the entity's own), copy every row with its id through
the projection of sources (old column, default literal or NULL), carry the AUTOINCREMENT counter
(so ids of deleted rows are never reused; tested), drop the old table, rename, recreate the
indexes. Every probe reads the old table through that same projection, before any statement
runs.

## What is proved, typed, tested, open

Proved (`bazel build //db/query:db_query`, no axioms; `PROOF-STATUS.md`):

- Every function in `evolve.rt` is `#[total]`: the planner always ends, without overflow or an
  out-of-range index.
- `plan` **acked**: Ok ⇒ every destructive step of the plan has an acknowledgement of the same
  kind naming the same entity and field (`specs.all_acked`).
- `plan` **keeps**, on what runs rather than on the step list: Ok ⇒ every column of each stored
  entity that a rebuild replaces is read by one of the rebuild's sources or its drop is
  acknowledged, and every dropped table is acknowledged (`specs.ops_keep`). A planted bug that
  forgets to list a dropped field is still refused by this gate.
- `plan` **safe_steps** and **preserves**: with no acknowledgement at all, Ok ⇒ no step is
  destructive, every rebuild reads every stored column, and no table is dropped
  (`specs.ops_preserve`; lemma `ops_keep_nil` in `proofs/Evolve.antt`).
- `plan` **ddl**: Ok ⇒ every DDL op passes the existing `ddl_ok` against the declared schema,
  and every rebuild creates a table that passes `ddl_ok` and names only identifiers (its source
  table and every source column). So the only texts in the plan's SQL are validated
  identifiers, schema integers, enum names and safe-text defaults, as for the existing DDL; the
  one runtime value (the table name for the counter copy) is a bound parameter.
- The gates (`ack_check`, `ops_ack_check`, `rebuild_ack_check`, `ops_check`, `rebuild_check`)
  and helpers (`same_text` is byte equality, `acknowledged`, `drop_field_acked`, ...) each have
  an exact contract.

Typed: what apply runs is what preview showed (above).

Tested on real SQLite files (Rattle-built `check_sqlite` with SQLite 3.55.0, and the rustc proxy
with the system 3.45.1), `migration_tests.rs`, 294 checks: for each step kind a database at
schema A with rows (NULLs, multi-byte text, blobs with zero bytes, reals, id gaps) is migrated
to B and **every pre-existing value of every unaffected column is compared** (`value_eq`: bytes
of text and blobs, bits of reals, ids), links included; refused migrations leave the schema text
and every row unchanged; a failure injected after statement 2 rolls back (no temporary table
left, the same plan applies afterwards); a **crash image** (the database and WAL files copied
from disk after `DROP TABLE` ran, before commit) opens as the original database and passes
`integrity_check`; the backup holds schema A and the old rows; a backup path that exists, or
none, refuses before anything runs; a drifted table is refused; preview leaves the database and
WAL files byte-identical; a stale plan is refused; a second apply is a no-op with no backup;
the history table has one row per applied plan.

Not proved, and why: the SQL text of a rebuild or a probe is not proved byte-for-byte against a
spec (it is tested by golden strings and by running it); that the projection preserves values is
a property of SQLite (tested); everything in `migration.rs` (backup, transaction, probes, drift)
is the Rust dialect and is tested only. `Db::migrate` and `store::migrate` are unchanged and
keep their blanket `AllowDestructive`; new code should use `db_sqlite::migration`.

Open: the new path is SQLite-only (`MemBackend` keeps the old path); a migration that must
transform data (split a column, change storage class) needs application code between two plans;
`data_version` cannot see a writer that commits between `BEGIN IMMEDIATE` attempts of another
process that ignores locks (none should).
