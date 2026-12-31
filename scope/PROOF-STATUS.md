# cascabel_scope: proof status

Crate `//scope:cascabel_scope` (`src/lib.rs`, `src/scoped.rs`, Rust dialect). The tenant rule it
applies is the proved plain-Rattle crate `//scope/rule:cascabel_scope_rule`
(scope/rule/PROOF-STATUS.md); scoped commands are `//scope/command` (its own status).

| What | Status | Evidence |
|---|---|---|
| Verified build of `//scope:cascabel_scope` (the Rust dialect's safety proof; no contracts of its own, no axioms, no unproved module) | **proved** | `VERIFY_STRICT=1 ./verify.sh //scope:cascabel_scope //scope/rule:cascabel_scope_rule //scope/command:cascabel_command` passed on 2026-12-31, in Bazel's processwrapper-sandbox |
| Every statement of a `ScopedTx` (from `scoped_transaction` or `ScopedTx::within`) and `ScopedRead` goes through the rule; Refs to owned entities are probed in the tenant on insert and update | **tested** | `scope/check-with-rattle.sh`: `scope/tests/scoped.rs`, 11 checks on the declarations and the same 40194 on each of the in-memory backend, real SQLite and, when a server is configured, PostgreSQL (run on 16.16, 2026-12-31: 120593 checks, 0 failed; without a server 80399, and PostgreSQL is reported as skipped). Which attempts on another tenant's rows are tried and which are not is in the tables [below](#what-the-self-check-tries-on-another-tenants-rows). The tenant behaviour of the shell is tested, not proved; only the rule it calls (`scope/rule`) is proved |
| `ScopedTx::insert` and `ScopedTx::update` send the row that the proved `tenant_row` returned, for the row's own table and the tenant's account | **tested** | the same suite, parts `contacts` and `expenses`: [one check, two schemas](#one-check-two-schemas). What `tenant_row` returns is proved ([scope/rule](rule/PROOF-STATUS.md)); the proof stops there |
| The self-check notices a dropped or misused row check, a dropped Ref check and a dropped stored-row check | **tested** (planted bugs) | `PLANTED=1 scope/check-with-rattle.sh`: the fifteen bugs of `scope/planted-selfcheck.json` (in insert, and in update: row check skipped, account taken from the row, number of the first table given, a corrected copy checked and the caller's row sent; Ref check dropped from insert, update, global_insert and global_update; probe skipped; empty probe accepted; update's stored-row check dropped) are each planted in a copy of `src/`, rebuilt, and the self-check must run to its end and fail named checks on every backend, the same ones on each; the eight bugs of the row check must fail the case that is meant for them, such as R1 (all fifteen did on 2026-12-31, on memory, SQLite and PostgreSQL 16.16). These bugs are refused by tests, not by a proof: the crate has no proved contract, so its verified build accepts them, and `tools/agent/check scope --planted` finds no proof list to run |
| `ScopedTx::within`: no access to the unscoped transaction, no use of it while the view lives, the view cannot outlive the borrow | **enforced by types** | `scope/broken/within_*.rs`, refused by both `scope/check-with-rattle.sh` and the root `check-with-rattle.sh` |
| The three tenant paths (direct write, Ref, write-capable job) in one program | **tested** | `scope/usage/tenant_jobs.rs`, built and run by `scope/check-with-rattle.sh`, output compared with `scope/usage/tenant_jobs.expected` |

Commands (from the repository root, unproved): `OUT=<scratch> scope/check-with-rattle.sh`,
`PLANTED=1 OUT=<scratch> scope/check-with-rattle.sh`. Verified: `./verify.sh //scope:cascabel_scope`
or `bazel build //scope:all`.

The script fails, and so gives no evidence, when `PLANTED=1` finds no bug in the list, when a demo in
`scope/broken` has no text after its `// expect:`, and when a source of the checkout or another file that it reads
is not the same at its end as at its start. Its header says which files, and which changes it does not notice.

The PostgreSQL part takes the settings and the address and database rules of
`db/postgres/check-with-rattle.sh` (`CASCABEL_PG_HOST`, `_PORT`, `_USER`, `_DATABASE`, and
`_PASSWORD` or `_PASSWORD_FILE`; [the server it needs](../db/postgres/USAGE.md)). It makes
schemas of its own and drops them. If `CASCABEL_PG_HOST` is set and the server cannot be used,
the check fails; it does not skip.

## What the self-check tries on another tenant's rows

One tenant ("bo", account 20) knows the exact ids of the rows of the other ("ana", account 10, "the
owner"). The tables have a row for each public method of `ScopedRead`, `ScopedTx` and `TenantTable`
that reads or writes rows, and a column for each shape of call. (The other public functions make keys,
tenancies, views and changesets, or describe the schema.) Each cell says one of these:

- **TRIED**: the suite makes this call, and the named check fails if it reaches a row of the other
  tenant, or if a call that must be refused is not. It is tried with the values that the suite uses, not with
  every value. A failing check is printed as `FAIL [PART BACKEND] NAME`; the cell gives the part of `NAME`
  that says what was called. `ENTITY` stands for each of `project`, `task` and `booking`.
- **NOT COVERED**: the suite does not try it.
- **NOT APPLICABLE**: the call has no such shape, or no tenant's row could be at stake.

The tables say what is tried, not that every fault of the library would be noticed.

**Entities.** `project`, `task` (a Ref to `project`) and `booking` (three Refs: to the global `rate_card`,
then two to `project`) are owned; `audit` (a Ref to `task`) and `rate_card` are global. A part with a
schema of its own has the system entity. `TenantTable` has `memo`, with a Ref to `memo`.

**Ways.** `ScopedRead` is tried through `scoped_read`; `ScopedTx` through `scoped_transaction` and
`ScopedTx::within`. The first five tables below run each of these with a request's key and with a job's key, under
`Tenancy::new` and under `Tenancy::strict`, with two exceptions. Only a strict tenancy can have a system
entity. And it refuses every write to a global entity (the last column of the first table), so a Ref in an
`audit` row is judged under `Tenancy::new`. `TenantTable` takes no key and makes its own `Tenancy`; there the evidence names the owner's
row id in the caller's own account, as a wrong guard could make it.

**The grid.** The checks of the last four of these five tables have names that begin with `grid`. There each
tenant makes each call. What it must get is taken from a read without a scope: the rows that the same filter
matches, less those of the other tenant. A case where the other tenant has no matching row is left out, and
one check makes sure that each form on each column is left for at least one of the two. `In one`, `In two`
and `In many` are lists of one value, of two, and of more. `global_select` and `global_count` must refuse
all of it. An older set of filters runs beside the grid.

### Ids, written rows and classes

| Operation | The id of another account's row | The written row carries another account's value | The written row carries the id of another account's row | A Ref to another account's row, of another entity | The same, of the same entity | An entity of the wrong class (global for a scoped call, owned for a `global_*` call) | A system entity | The caller keeps the error and commits | A write of a global entity under `Tenancy::strict` |
|---|---|---|---|---|---|---|---|---|---|
| `ScopedRead::get` | TRIED: `ENTITY get by id`, `booking with Null Refs get by id` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `the global audit, scoped get` | TRIED: `get of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `ScopedRead::select` | TRIED: `select, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `the global audit, scoped select`, `the global audit, scoped select by id`, `the global audit, scoped select, id In one`, `the global audit, scoped select, limit 1` | TRIED: `select of a system entity is refused`, `select with id In one of a system entity is refused`, `select with limit 1 of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `ScopedRead::count` | TRIED: `count, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `the global audit, scoped count`, `the global audit, scoped count by id`, `the global audit, scoped count, id In one` | TRIED: `count of a system entity is refused`, `count with id In one of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `ScopedRead::global_get` | TRIED: `ENTITY global_get by id` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `ENTITY global_get by id` | TRIED: `global_get of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read, and every tenant may read a global row |
| `ScopedRead::global_select` | TRIED: `global_select, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `global_select, All` | TRIED: `global_select of a system entity is refused`, `global_select with id In one of a system entity is refused`, `global_select with limit 1 of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read, and every tenant may read a global row |
| `ScopedRead::global_count` | TRIED: `global_count, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `global_count, All` | TRIED: `global_count of a system entity is refused`, `global_count with id In one of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read, and every tenant may read a global row |
| `ScopedTx::get` | TRIED: `ENTITY get by id`, `booking with Null Refs get by id` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `the global audit, scoped get` | TRIED: `get of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `ScopedTx::select` | TRIED: `select, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `the global audit, scoped select`, `the global audit, scoped select by id`, `the global audit, scoped select, id In one`, `the global audit, scoped select, limit 1` | TRIED: `select of a system entity is refused`, `select with id In one of a system entity is refused`, `select with limit 1 of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `ScopedTx::count` | TRIED: `count, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `the global audit, scoped count`, `the global audit, scoped count by id`, `the global audit, scoped count, id In one` | TRIED: `count of a system entity is refused`, `count with id In one of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `ScopedTx::global_get` | TRIED: `ENTITY global_get by id` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `ENTITY global_get by id` | TRIED: `global_get of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read, and every tenant may read a global row |
| `ScopedTx::global_select` | TRIED: `global_select, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `global_select, All` | TRIED: `global_select of a system entity is refused`, `global_select with id In one of a system entity is refused`, `global_select with limit 1 of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read, and every tenant may read a global row |
| `ScopedTx::global_count` | TRIED: `global_count, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | TRIED: `global_count, All` | TRIED: `global_count of a system entity is refused`, `global_count with id In one of a system entity is refused` | NOT APPLICABLE: a read | NOT APPLICABLE: a read, and every tenant may read a global row |
| `ScopedTx::insert` | NOT APPLICABLE: it names no stored row; see the third column | TRIED: `insert a ENTITY of the owner's account`, `insert a booking of the owner's account with Null Refs` | TRIED: `insert a ENTITY of bo's account with the owner's row id`, `insert a copy of the owner's ENTITY, with its id` | TRIED: `insert bo's task with a Ref to the owner's project`, `insert bo's booking, the owner's project as …` | NOT COVERED: no owned test entity has a Ref to itself | TRIED: `the global audit, scoped insert`, `the global audit, scoped insert with a Ref to bo's task` | TRIED: `insert of a system entity is refused` | TRIED: each refusal of this row: `…, then a commit` | NOT APPLICABLE: a scoped call refuses every global entity: see the sixth column |
| `ScopedTx::update` | TRIED: `update the ENTITY, keeping its account`, `update the ENTITY, claiming it`, `update the booking with Null Refs, keeping its account`, `update the booking with Null Refs, claiming it`, `update the booking, claiming it with Null Refs` | TRIED: `update bo's ENTITY, giving it to the owner's account`, `update bo's booking with Null Refs, giving it to the owner's account`, `update bo's booking, giving it to the owner's account with Null Refs` | NOT APPLICABLE: the id in the row is the row to change: see the first column | TRIED: `update bo's task with a Ref to the owner's project`, `update bo's booking, the owner's project as …`, `fill the Null Refs of bo's booking, the owner's project as …` | NOT COVERED: no owned test entity has a Ref to itself | TRIED: `the global audit, scoped update` | TRIED: `update of a system entity is refused` | TRIED: each refusal of this row: `…, then a commit` | NOT APPLICABLE: a scoped call refuses every global entity: see the sixth column |
| `ScopedTx::delete` | TRIED: `delete the ENTITY by id`, `delete the booking with Null Refs by id` | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | TRIED: `the global audit, scoped delete` | TRIED: `delete of a system entity is refused` | TRIED: each refusal of this row: `…, then a commit` | NOT APPLICABLE: a scoped call refuses every global entity: see the sixth column |
| `ScopedTx::delete_where` | TRIED: `delete_where, id Eq` | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | TRIED: `the global audit, scoped delete_where`, `the global audit, scoped delete_where, id In one` | TRIED: `delete_where of a system entity is refused`, `delete_where with id In one of a system entity is refused` | TRIED: each refusal of this row: `…, then a commit` | NOT APPLICABLE: a scoped call refuses every global entity: see the sixth column |
| `ScopedTx::global_insert` | NOT APPLICABLE: it names no stored row; see the third column | TRIED: `global_insert a ENTITY like the owner's` | TRIED: `global_insert a ENTITY of bo's account with the owner's row id`, `global_insert a copy of the owner's ENTITY, with its id` | TRIED: `global_insert an audit row with a Ref to the owner's task` | NOT APPLICABLE: a global row belongs to no account | TRIED: `global_insert a ENTITY like the owner's`, `global_insert a new ENTITY of bo's account`, `global_insert a copy of bo's ENTITY, with its id` | TRIED: `global_insert of a system entity is refused` | TRIED: each refusal of this row: `…, then a commit` | TRIED: `strict tenancy, global_insert a new row like bo's audit row`, `the owner's audit row`, `the audit row with a Null Ref`, `the rate card` |
| `ScopedTx::global_update` | TRIED: `global_update the ENTITY`, `global_update the ENTITY, claiming it` | TRIED: `global_update bo's ENTITY, giving it to the owner's account` | NOT APPLICABLE: the id in the row is the row to change: see the first column | TRIED: `global_update bo's audit row with a Ref to the owner's task`, `global_update the owner's audit row, keeping its Ref to her task`, `global_update an audit row with a Null Ref to name the owner's task` | NOT APPLICABLE: a global row belongs to no account | TRIED: `global_update the ENTITY`, `global_update bo's ENTITY, keeping its account` | TRIED: `global_update of a system entity is refused` | TRIED: each refusal of this row: `…, then a commit` | TRIED: `strict tenancy, global_update bo's audit row`, `the owner's audit row`, `the audit row with a Null Ref`, `the rate card` |
| `ScopedTx::global_delete` | TRIED: `global_delete the ENTITY` | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | NOT APPLICABLE: it writes no values | TRIED: `global_delete the ENTITY`, `global_delete bo's ENTITY` | TRIED: `global_delete of a system entity is refused` | TRIED: each refusal of this row: `…, then a commit` | TRIED: `strict tenancy, global_delete bo's audit row`, `the owner's audit row`, `the audit row with a Null Ref`, `the rate card` |
| `TenantTable::locate` | NOT APPLICABLE: by design it answers for any id, with the account and the owner only | NOT APPLICABLE: a read of one id | NOT APPLICABLE: a read of one id | NOT APPLICABLE: a read of one id | NOT APPLICABLE: a read of one id | NOT APPLICABLE: a read of one id | NOT APPLICABLE: a read of one id | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `TenantTable::list` | TRIED: `list, id Eq` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it takes no entity | NOT APPLICABLE: it takes no entity | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `TenantTable::get` | TRIED: `get finds nothing` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it takes no entity | NOT APPLICABLE: it takes no entity | NOT APPLICABLE: a read | NOT APPLICABLE: a read |
| `TenantTable::insert` | NOT APPLICABLE: it names no stored row; see the third column | TRIED: `insert of a row of ana's account` | TRIED: `insert of a row with ana's id`, `insert of a copy of ana's row, with its id` | NOT COVERED: not tried by this suite | TRIED: `insert of bo's row with a Ref to ana's row` | NOT COVERED: the entity of a row is not varied here: the test table has one entity | NOT COVERED: the entity of a row is not varied here: the test table has one entity | NOT APPLICABLE: it opens its own transaction and returns the error out of it | NOT APPLICABLE: its own `Tenancy` is not a strict one |
| `TenantTable::edit` | TRIED: `edit of ana's row`, `edit of ana's row with a closure that changes nothing` | TRIED: `edit of bo's row with a changeset that gives it to ana: it stays his` | TRIED: `edit of bo's row with a changeset of ana's` | NOT COVERED: not tried by this suite | TRIED: from a Null Ref: `edit of bo's row with a Ref to ana's row`; from a Ref that is already set it is not tried | NOT COVERED: the entity of a row is not varied here: the test table has one entity | NOT COVERED: the entity of a row is not varied here: the test table has one entity | NOT APPLICABLE: it opens its own transaction and returns the error out of it | NOT APPLICABLE: its own `Tenancy` is not a strict one |
| `TenantTable::delete` | TRIED: `delete of ana's row` | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it writes no row | NOT APPLICABLE: it takes no entity | NOT APPLICABLE: it takes no entity | NOT APPLICABLE: it opens its own transaction and returns the error out of it | NOT APPLICABLE: its own `Tenancy` is not a strict one |

### Comparisons

| Operation | `Eq` on the id | `Eq` on the account | `Eq` on a Ref | `Eq` on another column | Another comparison on the id | Another comparison on the account | Another comparison on a Ref | Another comparison on another column |
|---|---|---|---|---|---|---|---|---|
| `ScopedRead::select` | TRIED: `select, id Eq` | TRIED: `select, account Eq` | TRIED: `select, project Eq` (also `rate`, `first`, `second`) | TRIED: `select, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `select, id Ne`, … `Ge` | TRIED: `select, account Ne`, … `Ge` | TRIED: `select, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `select, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedRead::count` | TRIED: `count, id Eq` | TRIED: `count, account Eq` | TRIED: `count, project Eq` (also `rate`, `first`, `second`) | TRIED: `count, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `count, id Ne`, … `Ge` | TRIED: `count, account Ne`, … `Ge` | TRIED: `count, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `count, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedRead::global_select` | TRIED: `global_select, id Eq` | TRIED: `global_select, account Eq` | TRIED: `global_select, project Eq` (also `rate`, `first`, `second`) | TRIED: `global_select, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_select, id Ne`, … `Ge` | TRIED: `global_select, account Ne`, … `Ge` | TRIED: `global_select, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `global_select, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedRead::global_count` | TRIED: `global_count, id Eq` | TRIED: `global_count, account Eq` | TRIED: `global_count, project Eq` (also `rate`, `first`, `second`) | TRIED: `global_count, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_count, id Ne`, … `Ge` | TRIED: `global_count, account Ne`, … `Ge` | TRIED: `global_count, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `global_count, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedTx::select` | TRIED: `select, id Eq` | TRIED: `select, account Eq` | TRIED: `select, project Eq` (also `rate`, `first`, `second`) | TRIED: `select, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `select, id Ne`, … `Ge` | TRIED: `select, account Ne`, … `Ge` | TRIED: `select, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `select, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedTx::count` | TRIED: `count, id Eq` | TRIED: `count, account Eq` | TRIED: `count, project Eq` (also `rate`, `first`, `second`) | TRIED: `count, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `count, id Ne`, … `Ge` | TRIED: `count, account Ne`, … `Ge` | TRIED: `count, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `count, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedTx::global_select` | TRIED: `global_select, id Eq` | TRIED: `global_select, account Eq` | TRIED: `global_select, project Eq` (also `rate`, `first`, `second`) | TRIED: `global_select, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_select, id Ne`, … `Ge` | TRIED: `global_select, account Ne`, … `Ge` | TRIED: `global_select, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `global_select, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedTx::global_count` | TRIED: `global_count, id Eq` | TRIED: `global_count, account Eq` | TRIED: `global_count, project Eq` (also `rate`, `first`, `second`) | TRIED: `global_count, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_count, id Ne`, … `Ge` | TRIED: `global_count, account Ne`, … `Ge` | TRIED: `global_count, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `global_count, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `ScopedTx::delete_where` | TRIED: `delete_where, id Eq` | TRIED: `delete_where, account Eq` | TRIED: `delete_where, project Eq` (also `rate`, `first`, `second`) | TRIED: `delete_where, name Eq` (also `title`, `hours`, `done_on`, `note`) | TRIED: `delete_where, id Ne`, … `Ge` | TRIED: `delete_where, account Ne`, … `Ge` | TRIED: `delete_where, project Ne`, … `Ge` (also `rate`, `first`, `second`) | TRIED: `delete_where, name Ne`, … `Ge` (also `title`, `hours`, `done_on`, `note`) |
| `TenantTable::list` | TRIED: `list, id Eq` | TRIED: `list, account Eq` | TRIED: `list, parent Eq` | TRIED: `list, text Eq` (also `owner`) | TRIED: `list, id Ne`, … `Ge` | TRIED: `list, account Ne`, … `Ge` | TRIED: `list, parent Ne`, … `Ge` | TRIED: `list, text Ne`, … `Ge` (also `owner`) |

### Lists and Null

| Operation | `In` on the id | `In` on the account | `In` on a Ref | `In` on another column | `IsNull`, `NotNull` on the id | `IsNull`, `NotNull` on the account | `IsNull`, `NotNull` on a Ref | `IsNull`, `NotNull` on another column |
|---|---|---|---|---|---|---|---|---|
| `ScopedRead::select` | TRIED: `select, id In one`, `In two`, `In many` | TRIED: `select, account In one`, `In two`, `In many` | TRIED: `select, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `select, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `select, id NotNull` (it is never Null) | TRIED: `select, account NotNull` (it is never Null) | TRIED: `select, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `select, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedRead::count` | TRIED: `count, id In one`, `In two`, `In many` | TRIED: `count, account In one`, `In two`, `In many` | TRIED: `count, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `count, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `count, id NotNull` (it is never Null) | TRIED: `count, account NotNull` (it is never Null) | TRIED: `count, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `count, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedRead::global_select` | TRIED: `global_select, id In one`, `In two`, `In many` | TRIED: `global_select, account In one`, `In two`, `In many` | TRIED: `global_select, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `global_select, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_select, id NotNull` (it is never Null) | TRIED: `global_select, account NotNull` (it is never Null) | TRIED: `global_select, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `global_select, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedRead::global_count` | TRIED: `global_count, id In one`, `In two`, `In many` | TRIED: `global_count, account In one`, `In two`, `In many` | TRIED: `global_count, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `global_count, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_count, id NotNull` (it is never Null) | TRIED: `global_count, account NotNull` (it is never Null) | TRIED: `global_count, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `global_count, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedTx::select` | TRIED: `select, id In one`, `In two`, `In many` | TRIED: `select, account In one`, `In two`, `In many` | TRIED: `select, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `select, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `select, id NotNull` (it is never Null) | TRIED: `select, account NotNull` (it is never Null) | TRIED: `select, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `select, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedTx::count` | TRIED: `count, id In one`, `In two`, `In many` | TRIED: `count, account In one`, `In two`, `In many` | TRIED: `count, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `count, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `count, id NotNull` (it is never Null) | TRIED: `count, account NotNull` (it is never Null) | TRIED: `count, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `count, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedTx::global_select` | TRIED: `global_select, id In one`, `In two`, `In many` | TRIED: `global_select, account In one`, `In two`, `In many` | TRIED: `global_select, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `global_select, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_select, id NotNull` (it is never Null) | TRIED: `global_select, account NotNull` (it is never Null) | TRIED: `global_select, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `global_select, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedTx::global_count` | TRIED: `global_count, id In one`, `In two`, `In many` | TRIED: `global_count, account In one`, `In two`, `In many` | TRIED: `global_count, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `global_count, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `global_count, id NotNull` (it is never Null) | TRIED: `global_count, account NotNull` (it is never Null) | TRIED: `global_count, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `global_count, hours IsNull` (also `done_on`), `NotNull` on each |
| `ScopedTx::delete_where` | TRIED: `delete_where, id In one`, `In two`, `In many` | TRIED: `delete_where, account In one`, `In two`, `In many` | TRIED: `delete_where, project In one`, `In two`, `In many` (also `rate`, `first`, `second`) | TRIED: `delete_where, name In one`, `In two`, `In many` (also `title`, `hours`, `done_on`, `note`) | TRIED: `delete_where, id NotNull` (it is never Null) | TRIED: `delete_where, account NotNull` (it is never Null) | TRIED: `delete_where, rate IsNull` (also `first`, `second`), `NotNull` on each | TRIED: `delete_where, hours IsNull` (also `done_on`), `NotNull` on each |
| `TenantTable::list` | TRIED: `list, id In one`, `In two`, `In many` | TRIED: `list, account In one`, `In two`, `In many` | TRIED: `list, parent In one`, `In two`, `In many` | TRIED: `list, text In one`, `In two`, `In many` (also `owner`) | TRIED: `list, id NotNull` (it is never Null) | TRIED: `list, account NotNull` (it is never Null) | TRIED: `list, parent IsNull`, `NotNull` on each | TRIED: `list, text NotNull` (also `owner`); none of them can be Null |

### Filters made of others

| Operation | `All` | `Not` | `And` | `Or` | `And`, `Or` and `Not` in one filter | Other combinations of filters |
|---|---|---|---|---|---|---|
| `ScopedRead::select` | TRIED: `select, All` | TRIED: `select, Not the caller's account`, `select, Not the caller's ids` | TRIED: `select, And of one`, `select, And of two`, `select, And of three` | TRIED: `select, Or of one`, `select, Or of two`, `select, Or of two with All`, `select, Or of three` | TRIED: `select, And of an Or and a Not`, `select, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedRead::count` | TRIED: `count, All` | TRIED: `count, Not the caller's account`, `count, Not the caller's ids` | TRIED: `count, And of one`, `count, And of two`, `count, And of three` | TRIED: `count, Or of one`, `count, Or of two`, `count, Or of two with All`, `count, Or of three` | TRIED: `count, And of an Or and a Not`, `count, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedRead::global_select` | TRIED: `global_select, All` | TRIED: `global_select, Not the caller's account`, `global_select, Not the caller's ids` | TRIED: `global_select, And of one`, `global_select, And of two`, `global_select, And of three` | TRIED: `global_select, Or of one`, `global_select, Or of two`, `global_select, Or of two with All`, `global_select, Or of three` | TRIED: `global_select, And of an Or and a Not`, `global_select, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedRead::global_count` | TRIED: `global_count, All` | TRIED: `global_count, Not the caller's account`, `global_count, Not the caller's ids` | TRIED: `global_count, And of one`, `global_count, And of two`, `global_count, And of three` | TRIED: `global_count, Or of one`, `global_count, Or of two`, `global_count, Or of two with All`, `global_count, Or of three` | TRIED: `global_count, And of an Or and a Not`, `global_count, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedTx::select` | TRIED: `select, All` | TRIED: `select, Not the caller's account`, `select, Not the caller's ids` | TRIED: `select, And of one`, `select, And of two`, `select, And of three` | TRIED: `select, Or of one`, `select, Or of two`, `select, Or of two with All`, `select, Or of three` | TRIED: `select, And of an Or and a Not`, `select, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedTx::count` | TRIED: `count, All` | TRIED: `count, Not the caller's account`, `count, Not the caller's ids` | TRIED: `count, And of one`, `count, And of two`, `count, And of three` | TRIED: `count, Or of one`, `count, Or of two`, `count, Or of two with All`, `count, Or of three` | TRIED: `count, And of an Or and a Not`, `count, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedTx::global_select` | TRIED: `global_select, All` | TRIED: `global_select, Not the caller's account`, `global_select, Not the caller's ids` | TRIED: `global_select, And of one`, `global_select, And of two`, `global_select, And of three` | TRIED: `global_select, Or of one`, `global_select, Or of two`, `global_select, Or of two with All`, `global_select, Or of three` | TRIED: `global_select, And of an Or and a Not`, `global_select, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedTx::global_count` | TRIED: `global_count, All` | TRIED: `global_count, Not the caller's account`, `global_count, Not the caller's ids` | TRIED: `global_count, And of one`, `global_count, And of two`, `global_count, And of three` | TRIED: `global_count, Or of one`, `global_count, Or of two`, `global_count, Or of two with All`, `global_count, Or of three` | TRIED: `global_count, And of an Or and a Not`, `global_count, Or of an And and a Not` | NOT COVERED: their number has no end |
| `ScopedTx::delete_where` | TRIED: `delete_where, All` | TRIED: `delete_where, Not the caller's account`, `delete_where, Not the caller's ids` | TRIED: `delete_where, And of one`, `delete_where, And of two`, `delete_where, And of three` | TRIED: `delete_where, Or of one`, `delete_where, Or of two`, `delete_where, Or of two with All`, `delete_where, Or of three` | TRIED: `delete_where, And of an Or and a Not`, `delete_where, Or of an And and a Not` | NOT COVERED: their number has no end |
| `TenantTable::list` | TRIED: `list, All` | TRIED: `list, Not the caller's account`, `list, Not the caller's ids` | TRIED: `list, And of one`, `list, And of two`, `list, And of three` | TRIED: `list, Or of one`, `list, Or of two`, `list, Or of two with All`, `list, Or of three` | TRIED: `list, And of an Or and a Not`, `list, Or of an And and a Not` | NOT COVERED: their number has no end |

### Order, limit and offset

| Operation | No order | An order by one column | An order by several columns | A limit, an offset, both | Any other filter of the tables with some orders, limits and offsets | The same with every other order, limit and offset |
|---|---|---|---|---|---|---|
| `ScopedRead::select` | TRIED: `select, no order` | TRIED: `select, order by COLUMN Asc`, `Desc`, for the id and each field | TRIED: `select, order by two columns`, `three columns`, `select, order by the id, then the account` | TRIED: `select, ORDER, limit 1`, `limit 2`, `offset 1`, `limit 1, offset 1` | TRIED: each `select, …` of the tables above: by the id with each limit and offset; no order; the id `Desc`, limit 1; two columns | NOT COVERED: only `All` and `id Eq` are tried with each order |
| `ScopedRead::count` | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset |
| `ScopedRead::global_select` | TRIED: `global_select, no order` | TRIED: `global_select, order by COLUMN Asc`, `Desc`, for the id and each field | TRIED: `global_select, order by two columns`, `three columns`, `global_select, order by the id, then the account` | TRIED: `global_select, ORDER, limit 1`, `limit 2`, `offset 1`, `limit 1, offset 1` | TRIED: each `global_select, …` of the tables above: by the id with each limit and offset; no order; the id `Desc`, limit 1; two columns | NOT COVERED: only `All` and `id Eq` are tried with each order |
| `ScopedRead::global_count` | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset |
| `ScopedTx::select` | TRIED: `select, no order` | TRIED: `select, order by COLUMN Asc`, `Desc`, for the id and each field | TRIED: `select, order by two columns`, `three columns`, `select, order by the id, then the account` | TRIED: `select, ORDER, limit 1`, `limit 2`, `offset 1`, `limit 1, offset 1` | TRIED: each `select, …` of the tables above: by the id with each limit and offset; no order; the id `Desc`, limit 1; two columns | NOT COVERED: only `All` and `id Eq` are tried with each order |
| `ScopedTx::count` | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset |
| `ScopedTx::global_select` | TRIED: `global_select, no order` | TRIED: `global_select, order by COLUMN Asc`, `Desc`, for the id and each field | TRIED: `global_select, order by two columns`, `three columns`, `global_select, order by the id, then the account` | TRIED: `global_select, ORDER, limit 1`, `limit 2`, `offset 1`, `limit 1, offset 1` | TRIED: each `global_select, …` of the tables above: by the id with each limit and offset; no order; the id `Desc`, limit 1; two columns | NOT COVERED: only `All` and `id Eq` are tried with each order |
| `ScopedTx::global_count` | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset |
| `ScopedTx::delete_where` | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset | NOT APPLICABLE: it takes no order, limit or offset |
| `TenantTable::list` | TRIED: `list, no order` | TRIED: `list, order by COLUMN Asc`, `Desc`, for the id and each field | TRIED: `list, order by two columns`, `three columns` | NOT APPLICABLE: it takes no limit and no offset | TRIED: each `list, …` of the tables above: no order, the id `Desc`, two columns | NOT COVERED: only `All` and `id Eq` are tried with each order |

### One check, two schemas

`ScopedTx::insert` and `ScopedTx::update` leave the decision on a row's account to one proved function,
`cascabel_scope_rule::tenant_row`. The parts `contacts` and `expenses` show it at work, through
`scoped_transaction`, on two test schemas that share only the idea of an account column. One function of
`scope/tests/scoped.rs`, `one_check`, takes the description of a schema and runs for both, so no case can be
left out for one of them (R8 needs a reference column, which only `expenses` has). In V1, V2 and R3 each schema's own `add_` function adds the row.

| | `contacts` | `expenses` |
|---|---|---|
| Tables | `contact`, number 0 | `expense_category`, number 0; `expense`, number 1 |
| Account column | 0 | 1; 6 |
| Other columns of the table that is tried | integers, texts | also a nullable integer, a Boolean, an enum, a reference |
| Unique key | account and token | none |
| Specification, lemma or proof for it | none | none |

ana is account 10 and makes each call; bo is account 20. After each case R1 to R9 (in R7, after the
deletes) bo reads his rows and finds them as before, and a read of the whole database without a scope finds no
row changed. The caller keeps each refusal and commits, so a write made before the refusal would show.

| Case | `contacts` | `expenses` | Expected | What decides it |
|---|---|---|---|---|
| V1: ana adds a row and reads it back | yes | yes, and a category | stored as sent, account 10 | `tenant_row` accepts |
| V2: the least a row may hold | empty `detail` | empty `units`, total 0 | stored as sent | `tenant_row` accepts |
| V3: ana edits her row and keeps the account | yes | yes | changed | `tenant_row` accepts |
| V4: ana lists, counts and deletes | yes | yes | all of her rows, only hers; `true` | the filter |
| R1: a new row says account 20 | yes | yes | `NotFound` | `tenant_row` |
| R2: the same, with 10 in another column | `token` | `units` | `NotFound` | `tenant_row` |
| R3: the form sends `account=20`, the allowlist is right | yes | yes | `Invalid` | `cast_form`: tested code |
| R4: the same, the allowlist wrongly holds the account | yes | yes | `NotFound` | `tenant_row` |
| R5: ana updates her row, the new values say 20 | yes | yes | `NotFound` | `tenant_row`, on the new values |
| R6: ana updates bo's row, the new values say 10 | yes | yes | `NotFound` | the look-up of the stored row; `tenant_row` would accept |
| R7: ana gets, lists, counts or deletes bo's row, also with an `Or` | yes | yes | nothing; `false` | the filter |
| R8: ana's new row, or an edit of her row, names bo's category | no such column | yes | `NotFound` | the look-up of the reference |
| R9: `global_insert` of a row that is right in every way | yes | yes | `Misuse`, under `Tenancy::strict` and `Tenancy::new` | `global_write_allowed` |

In R1, R2 and R5 the expense names ana's own category, and in R6 the new values do too, so that each of
these is refused by one check only.

### How an attempt is judged

- **Refused writes.** An attempt through `ScopedTx` that must be refused with an error (`NotFound` or
  `Misuse`) is made twice: once the error is returned, which rolls the transaction back, and once the caller
  keeps the error and commits (`..., then a commit`). Only the second shows that nothing was written before
  the refusal.
  `TenantTable::insert` and `edit` open their own transaction and return the error out of it, so the re-reads
  after a refusal there follow a rollback, and a caller cannot commit instead.
- **Re-reads.** After each write of the first table the owner reads her rows again through the scoped layer (her
  projects, tasks and bookings; in the `TenantTable` part the one row that was aimed at), and a read of the
  whole database without a scope finds no row changed. After each write to the system entity only its rows are
  read again, without a scope. A `delete_where` of the grid is rolled back; before that, through `within`, a read
  without a scope finds every row of the other tenant unchanged. At the end, once under each `Tenancy`, bo
  deletes all his tasks and projects, and commits: only his own rows are gone.
- **The control.** In the grid the caller must get all of its own rows that match. For the first table the same
  reads by the owner must reach her rows, and so must her deletes, the updates that keep her account and the
  inserts that are legal for her; the caller's inserts and updates with a Ref must be accepted when the Ref
  names his own row. The `global_*` calls have a control on the global entities: the three reads must reach
  the rows of both for both tenants, and under `Tenancy::new` `global_insert` and `global_update` of a
  `rate_card` and `global_delete` of an `audit` row must do so when read again in the same transaction. Each of
  these writes is rolled back. No control exists for the attempts that are legal for neither tenant: to claim a
  row, to give one away, to insert a row with an id, a row of the owner's account with a Ref to the caller's
  row, a call on an entity of the wrong class, and, under `Tenancy::strict`, a write to a global entity.
- **`TenantTable`'s control.** The owner edits (also with a closure that changes nothing, which is shown her
  row), inserts and edits with a Ref to her own row, and deletes; the caller edits his other row.

Two earlier parts of the suite make single attempts of the same kinds. Those are judged by the answer; only
some are followed by a re-read, and a refusal there rolls back. The parts `contacts` and `expenses` are judged as
their own section says.

## What the self-check does not cover

The cells NOT COVERED above, and outside the tables:

- Two tenants at the same moment: each attempt runs alone, with no other transaction open.
- The parts `contacts` and `expenses` with a job's key or through `ScopedTx::within`: they run through
  `scoped_transaction`, with a request's key.
- `scope/command` (`ScopedDb`) and `scope/usage/tenant_jobs.rs` on PostgreSQL: they run on memory or
  SQLite only.
- The driver over TLS, `PgPool` and its native operations, row-level security, and server versions
  other than the one the run prints.
- Code that keeps a raw `Db`, and `TenantTable::locate`, which answers for any tenant's id by
  design.
- Values other than those the suite uses, such as a longer list or a larger limit, and filters that the
  library refuses to everyone, such as an empty list.
- On a system entity, and in a scoped call on a global entity: filters, orders, limits and offsets other than
  those that the cells name (without a filter in the name it is `All`; `by id` is `Eq` on the id; the
  order is by the id).
- Orders by several columns other than these: the account and the id; the id and the account (not through
  `TenantTable`); the first field and the id; and the account, the first field and the id. Also other
  choices of up and down for these.
- Refs in other states than these. Through `ScopedRead` and `ScopedTx`, a `booking` that is read by id, changed,
  deleted, claimed or given away has all three Refs set or all Null, and so has the row that is written to
  claim it, to give it away or to insert one for the owner; the only mix tried is the one where a Ref to the
  owner's `project` is put in `second` and the two Refs before it are Null. So a Ref to her `project` in
  `first`, with a Null Ref before or after it, is not tried. In a call on an entity of the wrong class, and in an insert of a row with an id, the
  `booking` or `audit` row that the call names has its Refs set; only the scoped `insert` of an `audit` row is
  tried both ways.
- A row of a global entity with more than one Ref, and a `memo` with more than one.
- The `TenantTable` part uses ids and Refs of the table's own entity; a Ref from a `TenantTable` row
  to a row of another entity is not tried by this suite.
- `TenantTable::edit` that names another tenant's row in a Ref that is already set: it is tried from a Null
  Ref only.
- Through `TenantTable`, another tenant's row whose Ref is set: `get`, `edit` and `delete` by id, the `insert`
  of a row of the other account or with the id of its row, and the `edit` with a changeset made from its row
  are tried only with a row whose Ref is Null. (`list` is tried on both.)
- Rows of a global entity belong to no tenant. Any tenant may read an `audit` row that names another
  tenant's `task` (the control of the `global_*` reads does), and under `Tenancy::new` also delete it or
  point it at a row of its own. That is the design; no check shows the last two.
- What a `global_delete` under `Tenancy::new` does beyond the row it deletes, such as the `on_delete` of the
  Refs to that row.
- More than one attempted write in one transaction, except two deletes.
- What another tenant can learn from timing, or from answers: except for the Ref of an insert, the answer for
  another tenant's id is not compared with the answer for an id that no row has.
