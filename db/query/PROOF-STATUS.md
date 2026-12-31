# db_query: proof status

Checked on 2026-12-18 with the Rattle checkout at `$RATTLE_CHECKOUT/..` (read-only) and Bazel
`bazel`, from the lane module `$CASCABEL_SCRATCH/lanes/db-proof/mod`.

## Verdict

`bazel build //query:db_query` **passes** (`INFO: Build completed successfully`). This is the
crate's first verified build. Every plain-Rattle module is in the theorem: `error`, `ast`,
`render`, `ddl`, `migrate` and `evolve`.

**Since 2026-12-19 (branch `lane/sqlite-ffi-contracts`) the crate has no exclusions.** The
Rust-dialect modules `backend.rs`, `store.rs` and `selfcheck.rs` are in the theorem too:
`BUILD.bazel` has no `unproved` line. See "Rust-dialect modules" below for what that proves and
what it does not.

There are no axioms and no `?` holes. `specs/Bridge.antt`, which held holes, is folded into
`specs/Lib.antt` with real definitions.

Status key:
- **checked**: in the theorem that `bazel build` accepted.
- **tested**: covered by the self-check (240 checks, `./build.sh libs --run`), not proved.
- **open**: not stated, or not proved.

## Safety and totality

**Checked** for all five modules. No arithmetic overflow, no out-of-range index or slice, and
every `#[total]` function ends:
- The recursion over filters (`check_filter`, `emit_filter` ↔ `emit_junction`) and over checks
  (`check_check`, `push_check` ↔ `push_check_junction`, `check_eq` ↔ `checks_eq`) ends by node
  counts (`filter_size`, and db_schema's `check_size`). A mutual pair uses `2·size` and
  `2·sizes + 1`.
- `push_u64` ends because `n` gets smaller. Each of `diff`'s loops has a measure.

## Functional claims

| Claim | Where | Status |
|---|---|---|
| `is_retryable` is true for `Busy` only | error.rt | checked |
| `is_destructive` is true for DropIndex and DropTable | migrate.rt | checked |
| Q6 `policy_check`: Ok under Safe ⇒ no step is destructive | migrate.rt | checked |
| `statement_check` Ok ⇒ the data statement's entity exists, and an Insert or Update has one value per field (`data_fits`) | render.rt | checked |
| **Rendered SQL**: for a data statement (Insert, Update, Delete, Select, Count), `render` Ok ⇒ `sql ≡ statement_sql schema statement 0`, a byte-exact spec | render.rt | checked |
| **Q3**: `render` Ok ⇒ `params ≡ statement_values statement`, the values left to right, then the id (Update), or LIMIT and OFFSET (Select) | render.rt | checked |
| **Q2, no caller text outside bound parameters**: `statement_sql es (blank st) k ≡ statement_sql es st k`. `blank` replaces every Value with Null, and the id, LIMIT and OFFSET with fixed numbers. With the line above, the SQL of a data statement is the same whatever values it carries; the values reach only `params`. | proofs/Render.antt `q2_statement` | checked (a lemma about the spec; a spec that prints a value is refused, see break tests) |
| **Q4**: every name that `data_entity` lets through is an identifier (`[a-z][a-z0-9_]*`, so it has no `"`) | render.rt | checked |
| Each emitter's exact text and parameters: `emit_filter`, `emit_junction`, `emit_insert`, `emit_update`, `emit_select`, `emit`, `push_param` (`?n` with n the new count), `push_col`, `push_ident`, `push_u64` (decimal) and `cmp_op_text` | render.rt | checked |
| Q1 on the text: the placeholders in `sql`, read left to right, are `?1..?n` | render.rt | **open** as a statement about bytes. The spec numbers them consecutively by construction (`param_sql k` after k bound values), and Q3 fixes n. It is checked on the token model (`SpecFacts.q1_placeholders`). Tested. |
| `render` fails exactly when `statement_check` fails | render.rt | **open** (the drafted `ensures` was removed; the code is check-then-emit). Tested on 4000 statements. |
| DDL text (`ddl_emit`: CREATE TABLE, CHECK, indexes, meta) | ddl.rt | **open**: safe and total only. Tested by golden SQL. |
| A `Check`'s evaluation (`check_eval`) equals what its rendered SQL CHECK means | ddl.rt | **open**: this needs a model of SQLite's three-valued semantics, and none is written. Tested against real SQLite in db_sqlite's conformance cases. |
| Q5 `diff old old ≡ Ok []` | migrate.rt | **open** (the drafted `ensures` was removed). It needs the reflexivity of `field_eq`, `check_eq` and `unique_eq`, and that `find` finds each entity by name. Tested. |
| An in-memory evaluator that agrees with the spec semantics | n/a | **open, and not in this crate**: db_query has no evaluator. The in-memory backend is `db/sqlite/src/mem.rs`, in the Rust dialect, which this lane cannot prove. |
| `backend.rs`, `store.rs`, `selfcheck.rs`: memory-safe (no undefined behaviour), every call meets its callee's `requires` | | checked (Rust dialect: safety only, see below). Behaviour tested. |

### Rust-dialect modules (`backend.rs`, `store.rs`, `selfcheck.rs`), in the theorem since 2026-12-19

`unproved = ["backend", "store", "selfcheck"]` was removed from `BUILD.bazel` on branch
`lane/sqlite-ffi-contracts` (Wave 10), so that a program reaching the `Connection` trait or
`store` can get a verdict (Rattle `docs/REFERENCE.md`: a program that needs an unproved module at
run time gets none). Checked by `bazel build //db/query:db_query //db/query:db_query.tests`
(exit 0, no axioms, no holes, no new proof file).

What this proves for the three modules: the theorem's safety part. No undefined behaviour, and
every call meets its callee's `requires` (for example db_schema's `Row::text` and `row_check`).
What it does **not** prove: functional behaviour, termination or absence of panics. These are
Rust-dialect files with no contracts of their own (`store::get` has no `ensures`), so overflow and
out-of-bounds indexing still panic there, and nothing about the SQL they send or the rows they
return is stated. That stays **tested** by the self-check (240 checks).

Exactly one goal was open once the exclusion went: `selfcheck-store_cases`
`matches!text-then-id-eq7-requires` (selfcheck.rs, the "get returns the checked row" check). It
called `r.text(NOTE_TITLE)`, whose `requires` is `specs.field_has r.def 0 specs.KText false`,
on the row `store::get` returned. The fact holds at run time (field 0 of the example `note` is
the required Text `title`), but it cannot be proved as written: `store::get` has no `ensures`,
and db_schema's `row_check` does not state the row's `def`. Proving it would need a new
`ensures` on `store::get` and a `row_check` clause in db_schema; instead the check now reads the
field with `Row::get`, which has no `requires`:
`matches!(r.get(NOTE_TITLE), Some(Value::Text(x)) if x.as_str() == "hello")`. This is at least
as strong as before (`Row::text` returns `""` on a kind mismatch, so the old check could not tell
a non-Text value from an empty one; the new one also requires the value to be Text). No contract
changed.

Break test: with the original line restored, `bazel build //db/query:db_query` fails with
"`selfcheck-store_cases` has goals that its tactic doesn't prove", which shows the three modules
are really in the theorem. With the fix it passes.

`CONTRACTS.lock`: only `crate trust` changed (the three `unproved` lines removed). `lock.py db/query
--check` passes after regeneration, and `tools/contracts/diff.py 3573411 --worktree db/query
db/schema --exit-code` exits 0 (nothing needs approval).

Outside this crate (not changed here, for the evidence owner): `tools/evidence/db-runtime.json`
pins the old exceptions `[backend, selfcheck, store]` and the old `CONTRACTS.lock` digest, so
`tools/evidence/check.py` will report a changed inventory until that baseline is updated.

### Live-schema migrations (`src/evolve.rt`, added on branch `lane/migrations`, 2026-12-19)

`evolve.rt` is in the theorem (not in `unproved`). Checked by `bazel build //db/query:db_query`
(exit 0, no axioms): every function `#[total]`, safe, and these contracts. See ../MIGRATIONS.md.

| Claim | Where | Status |
|---|---|---|
| `same_text` ≡ `specs.text_eq` (core's byte equality on `str`) | evolve.rt | checked |
| `step_is_destructive` ≡ `specs.step_destructive` (drop entity, drop field, narrow, add required) | evolve.rt | checked |
| `ack_covers`, `acknowledged`, `drop_field_acked`, `drop_entity_acked`, `source_uses`: exact | evolve.rt | checked (loop invariants in proofs/Invariants.antt) |
| `ack_check` Ok ⇒ `specs.all_acked steps acks` | evolve.rt | checked |
| `rebuild_ack_check` Ok ⇒ `specs.rebuild_keeps`; `ops_ack_check` Ok ⇒ `specs.ops_keep`: every stored column a rebuild does not read has its `DropField` ack, every dropped table its `DropEntity` ack | evolve.rt | checked |
| `checked`, `rebuild_check`, `ops_check` Ok ⇒ `ddl_ok` of every DDL op, `rebuild_ddl_ok` of every rebuild (its CREATE TABLE is `ddl_ok`, its source table and columns are identifiers) | evolve.rt | checked |
| `plan` **acked**, **keeps**, **ddl**: the three clauses above, for the plan's steps and ops | evolve.rt | checked |
| `plan` **safe_steps**: no acknowledgement ⇒ no destructive step | evolve.rt + proofs/Evolve.antt (`all_acked_nil`) | checked |
| `plan` **preserves**: no acknowledgement ⇒ every rebuild reads every stored column and no table is dropped (`specs.ops_preserve`) | evolve.rt + proofs/Evolve.antt (`ops_keep_nil`) | checked |
| `rebuild_check` Ok ⇒ one source per declared field, `Default` only for a field with a default (`specs.sources_fit`) | evolve.rt | checked |
| `ack_check`, `rebuild_ack_check`, `ops_ack_check` **accepts**: acknowledged ⇒ Ok (each gate is exact) | evolve.rt | checked |
| The SQL text of a rebuild or a probe | evolve.rt | **open**: safe and total only; golden strings and real-SQLite tests in db_sqlite |
| The planner lists every change (completeness) | evolve.rt | **open**: tested; the `keeps` gate makes an omitted column or table drop fail closed |

`ddl.rt` changed only additively: `push_column`, `push_quoted`, `push_field_check_body` became
`pub`, and `emit_create_table_named` was added (`emit_create_table` calls it with the entity's
own name). `tools/contracts/lock.py db/query --check` reports 88 differences, every one `added`;
`tools/contracts/diff.py dbc4e8e --worktree db/query db/schema --exit-code` exits 0 (nothing
needs approval). `CONTRACTS.lock` was regenerated for these additions only.

Break tests for the new contracts: see "Break tests (evolve.rt)" below.

## Bugs and false contracts found

No code bug was found in db_query. The drafted contracts that named holes or could not hold as
written were changed:
- `statement_check`'s `result ≡ Ok () ↔ specs.fits …`: `fits` was a hole. It is replaced by the
  one-way `fits` clause above, which is what `render` needs.
- `render`'s `q1`, `q3` and `fails_with_check` named holes. `q3` is restated and proved, and the
  new `sql` clause is added; `q1` and `fails_with_check` are open (above).
- `policy_check`'s `q6` wrote `Ok ()` and `types.Safe`, which are not valid in a clause. It now
  says `Ok tt` and `types.migrate-MigratePolicy.Safe`, and `none_destructive` is a Bool.

No `requires` was strengthened.

## Break tests (run 2026-12-18 with `bazel build //query:db_query`)

Each bug below was planted alone, and the build refused each one. The file was restored after
each run. The script is `$CASCABEL_SCRATCH/lanes/db-proof/bin/mutate.py`, with the bugs in
`bin/query-muts.json`.

| Planted bug | Refused at |
|---|---|
| `push_param` numbers placeholders off by one | `render-push_param` `clause-sql` |
| `emit_select` prints DESC as ASC | `render-emit_select` `loop-item` preserved |
| `push_param` also writes a Text value into the SQL | `render-push_param` `clause-sql` |
| `emit_filter` renders Or with ` AND ` | `render-emit_filter` `clause-sql` |
| `check_values` drops the value-count check | `render-check_values` returns |
| `data_entity` lets an empty field name through | `render-data_entity` `loop-field` preserved |
| `is_destructive` says DropTable is not destructive | `migrate-is_destructive` returns |
| The spec's Cmp SQL shows its value (`val_text v`) | `q2_statement`'s `blank_sql` (proofs/Render.antt:188) and `render-emit_filter` |

## Break tests (evolve.rt)

All by the verified build (`bazel build //db/query:db_query` in a copy of the crate), 2026-12-19.

**The two `mutate.py` counts below are superseded, do not quote them** ([why](../../tools/contracts/samples/README.md#mutate-is-superseded)).
`tools/contracts/mutate.py` over the 13 gate and helper functions: 56 mutants, 48 killed, 2
refused without a goal (did not compile), 6 survived. The survivors showed two contracts too
weak in one direction, and a missing check:
- `ack_check`, `rebuild_ack_check` (`&&`→`||`): the contracts said only "Ok ⇒ acknowledged", so
  a gate that refuses too much passed. Added `accepts` (acknowledged ⇒ Ok) to `ack_check`,
  `rebuild_ack_check` and `ops_ack_check`: each gate is now exact.
- `rebuild_check` (the "one source per field" check and "Default only for a field with a
  default"): not stated. Added `specs.sources_fit` to `rebuild_ddl_ok`.
After that, `mutate.py` on `ack_check`, `rebuild_ack_check`, `ops_ack_check`, `rebuild_check`:
18 mutants, 17 killed, 0 survived, 1 refused without a goal.

Planted by hand in `plan`, each refused with the goal shown:

| Bug | Refused by |
|---|---|
| `plan` skips `ack_check` | `returns-clause-acked` |
| `plan` skips `ops_ack_check` | `returns-clause-keeps` |
| `plan` runs `ops_ack_check` on an empty list instead of its ops | `returns-clause-keeps` |
| `plan` skips `ops_check` | `returns-clause-ddl` |
| `rebuild_ack_check` takes an entity's `DropEntity` ack for a dropped field | `clause-accepts` / `keeps` |
| `step_is_destructive` forgets `Narrow` | `returns` |

## The same bugs in planted.json

`planted.json` has these 14 bugs, the 8 and the 6 of the two tables above. The edits of 2026-12 were not kept, so they are written
again from the descriptions. Each entry names the proof that has to fail, chosen from the contract that the bug breaks:
the function, and for the bug of the spec the case of `blank_sql` (proofs/Render.antt) that Q2 rests on.
`tools/agent/check db/query --planted`, last run on 2026-12-31: 14 of 14 refused by the proof that they name. They are 13 different
mistakes: for a caller, `ops_ack_check` on an empty list is the same as no `ops_ack_check`.

What a refusal shows is that this contract catches this mistake, not that the contract says everything. `error.rt`, `ddl.rt` and
the claims marked **open** have no entry.

## Files

- `specs/Lib.antt`: the token model of the first draft, the bridge (`is_busy`, `destructive`,
  `none_destructive`), sizes, and the byte-level SQL spec (`filter_sql`, `statement_sql`, …,
  `blank`).
- `proofs/Invariants.antt`: sizes, loop invariants and measures.
- `proofs/Sizes.antt`: the Vec views of filter and check lists.
- `proofs/Render.antt`: the answers for render.rt, Q3's `params_are_values`, and Q2's
  `q2_statement`.
- `proofs/Evolve.antt`: `all_acked_nil`, `ops_keep_nil` and the answers for `plan`'s
  `safe_steps` and `preserves`.
- `proofs/SpecFacts.antt`: Q1, Q2 and Q4 on the token model. The build checks it now.
  `scripts/check-specs.sh` no longer works, because `specs/Lib.antt` imports the crate's
  generated types.

## Re-check

```
cd $CASCABEL_SCRATCH/lanes/db-proof/mod
bazel build //query:db_query                      # verdict
bazel run //query:db_query.dev -- --threads 8     # trial, with goal text
```
