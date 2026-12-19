# db_query

Statements, SQL rendering, DDL, schema migrations, the backend interface and generic store
operations for cascabel-db (DESIGN.md section 5). Depends only on `db_schema` (and `std`).

## API

| Module | Dialect | What |
|---|---|---|
| `error.rt` | plain Rattle | `DbError`, `ConstraintKind`, `is_retryable` (Busy only), `describe` (one line) |
| `ast.rt` | plain Rattle | `Statement`, `Select`, `Filter`, `Col`, `Dir`, `Rendered`, `MAX_PARAMS`, `MAX_IN_VALUES`, `MAX_FILTER_DEPTH`; `is_query`, `by_id`, `by_unique`, `by_ref` |
| `render.rt` | plain Rattle | `statement_check`, `render` (check-then-emit, so it fails exactly when the check fails) |
| `ddl.rt` | plain Rattle | CREATE TABLE / UNIQUE INDEX / INDEX, ADD COLUMN, DROP, the `_cascabel_meta` statements |
| `migrate.rt` | plain Rattle | `Step`, `MigratePolicy`, `diff`, `is_destructive`, `policy_check` (Q6 helper), `step_statement`, `step_describe`; `field_eq`, `field_type_eq`, `check_eq`, `entity_eq` |
| `backend.rs` | Rust dialect | `Backend`, `Connection`, `OpenMode`, `TxMode`, `Outcome` |
| `store.rs` | Rust dialect | `insert`, `update`, `delete`, `delete_where`, `get`, `get_by`, `select`, `referencing`, `count`, `stored_schema`, `plan`, `migrate`, `StoreRule`, `check_rules` |
| `selfcheck.rs` | Rust dialect | `self_check() -> Vec<String>`, `run_counted()` |

No function takes SQL text. Every `Value` of a data statement becomes the next `?k` and goes to
`params`; the only literals in SQL are schema integers, enum names and `is_safe_text` defaults
(DDL only), and `statement_check` re-checks every identifier, enum name and text default rather
than trusting the schema's well-formedness. `store` writes only from a `ValidRow`, reads back only
through `row_check` (failure is `Corrupt`), and maps backend constraint errors to
`Invalid([Issue])` as DESIGN 5.5 says. `migrate` runs `MetaInit`, decodes the stored schema,
diffs, refuses destructive steps under `Safe` before executing anything, runs the steps, then
`MetaPut`; it never begins or commits.

## How to run the checks

```
scripts/rustc-check.sh [SCRATCH]   # rustc proxy: builds ../schema, strips, compiles, runs the self-check
scripts/check-specs.sh             # (stale: specs/Lib.antt now imports generated types; the Bazel build checks SpecFacts)
scripts/build-unproved.sh          # `rattle build --unproved`: builds and runs the self-check (see RATTLE-COMPILE.md)
```

`scripts/proxy-build.sh OUT` calls `../schema/scripts/proxy-build.sh OUT` first, unless
`CASCABEL_DB_PREBUILT_UPSTREAM=1` says OUT already holds `libdb_schema.rlib` (the root
`check-with-rustc.sh` sets it to build each crate once). The stub hook used during parallel
development was removed at integration.

## Status: what was run, and with what

- **rustc proxy (rustc 1.98.1), run:** `scripts/rustc-check.sh` prints
  `self-check: all passed (240 checks)` against the real `../schema` crate. A proxy only checks
  types and logic after the stripper deletes contracts, ghost lines and `Drop` derives. It says
  nothing about whether Rattle accepts the code or about any proof. The 240 checks cover:
  - golden SQL for every statement kind: the DESIGN 5.2 `note_tag` DDL, the full `note` table,
    `tag`, the unique and ref indexes, the meta statements, ADD COLUMN for each field type
    (negative literals, nullable Ref, Real with no CHECK), every entity-check shape, and the data
    statements with their parameter lists;
  - 34 `statement_check` rejections, each also refused by `render`, plus edge cases (exactly
    `MAX_PARAMS` parameters, `MAX_IN_VALUES` values);
  - a 4000-statement generated corpus, half of it deliberately ill-formed: render is ok iff
    statement_check is ok, Q1 (placeholders are `?1..?n` and n is the parameter count), Q3
    (params are the statement's values left to right), and no `'`, `DROP` or NUL in data SQL;
  - Q2 on 3000 sampled same-shape pairs with hostile text values (`'; DROP TABLE ..`, `?1`,
    quotes, NUL, RTL): identical SQL and identical verdicts;
  - `diff` cases (Q5, new and removed entities, uniques and fields, each "rebuild needed" case)
    and `policy_check` (Q6);
  - every `store` function against a scripted fake `Connection` (constraint mapping, Corrupt
    rows, NotFound, Misuse, rules, migrate order, and refusal under Safe with nothing applied);
  - concurrency: 8 threads render a shared 2000-statement corpus 5 times each and compare with a
    single-threaded run, and 8 threads make 200 store round trips each on their own connections.
  Mutation spot-checks: off-by-one placeholders, a wrong sort direction, a wrong FK mapping, a
  removed policy check and a value leaked into SQL each made the self-check fail.
- **antt, run:** `scripts/check-specs.sh` exits 0 with 67 declarations admitted and no holes
  (`--no-cache`). What it CHECKS is a token-level model of the filter renderer in
  `specs/Lib.antt`, not the Rattle code:
  - Q2 `q2_non_interference`: filters of equal `shape` render equal token lists (through
    `render_shape`: `render` factors through `shape`). The token type has no constructor that
    holds a value.
  - Q1 `q1_placeholders`: the placeholders of `render names f k` are `k .. k + nparams f - 1`.
  - Q4 `q4_identifiers` and `identifier_no_quote`: every identifier token is an identifier if
    the column names are, and an identifier has no `"`.
  - Concrete instances by computation (an injection payload renders as a plain value does).
- **Verified build, run 2026-12-18:** `bazel build //query:db_query` passes with every
  plain-Rattle module in the theorem. PROOF-STATUS.md lists what is proved (safety, totality,
  the exact SQL and parameters of data statements, Q2, Q3, Q4 and Q6) and what is open.
- **Rattle compiler, run 2026-12-18 (unproved only):** `scripts/build-unproved.sh` builds this
  crate, `../schema` and std from source with `build/rattle` (0.29 s) or `build/stage2/rattle`
  (4.9 s) with no errors and no warnings and no source change, and the Rattle-built binary prints
  `self-check: all passed (240 checks)`. An unproved build checks only the layout of contract
  blocks, not their meaning, and does not enforce `#[total]` or the no-`+`/`[i]`/`as` rule; see
  RATTLE-COMPILE.md. 
- **Seen through siblings (their checks, not this crate's):** run from this crate's scratch
  directory with the siblings' own scripts, `db_sqlite`'s self-check (`all passed (6963
  checks)`, including its conformance and differential cases against real SQLite 3.45.1 linked
  by rustc) and `db_runtime`'s (`all passed (92 checks)`) passed against this crate. So the
  rendered DDL and data statements ran on real SQLite, through rustc, not Rattle. (Historical counts; on
  2026-12-19 `db_sqlite`'s self-check is 7257 checks, see db/sqlite/PROOF-STATUS.md.)

## Deviations from DESIGN.md

- Added `pub const MAX_FILTER_DEPTH: usize = 32`. `statement_check` refuses deeper filters (and
  `ddl_check` deeper entity checks) so that rendering never recurses without bound.
- Added public helpers beyond section 5: `policy_check` (the "pure helper" Q6 names, used by
  `store::migrate`) and the structural equalities `field_eq`, `field_type_eq`, `check_eq` and
  `entity_eq`. `render` also exposes `data_entity`, `col_type`, `check_filter`, `cmp_op_text` and
  the text helpers, and `ddl` exposes the meta SQL constants. None of this changes a section 5
  signature.
- `statement_check` is stricter than its one-line description in two ways. NaN values are refused
  in data statements and filters, since SQLite would store them as NULL. Every identifier, enum
  name and text default is re-checked, so the DDL does not have to trust the schema.
- `store` refuses a `ValidRow` whose `EntityDef` is neither the schema's own `Arc` nor
  structurally equal to it (`Misuse`). This stops a row validated against another schema version
  from being written.
- `diff` orders its steps as: index drops (removed or changed uniques), then the creations for each
  new entity in new-schema order, then table drops in reverse old order. A unique whose field list
  changed gives `DropIndex` then `CreateUnique`, so `Safe` refuses it.
  The "rebuild needed" messages name the first differing old field. For changed entity checks
  they name the check, or `checks` when the count differs.
- `by_id` and `by_unique` use `limit: Some(1)`; `by_ref` has no limit.
