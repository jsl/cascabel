# db_schema: proof status

Checked on 2026-12-18 with the Rattle checkout at `$RATTLE_CHECKOUT/..` (read-only) and Bazel
`bazel`. The lane module is `$CASCABEL_SCRATCH/lanes/db-proof/mod`: the
`MODULE.bazel`, `.bazelrc` and `.bazelversion` of the earlier db_schema lane module, plus symlinks
`schema` and `query` into this repo.

## Verdict

Re-checked on 2026-12-19 (branch `lane/migrations`, from the repository root with
`bazel build //db/schema:db_schema`): **passes**. The live-schema migration work did not change
this crate: `tools/contracts/lock.py db/schema --check` reports "contracts unchanged (144
items)" and no file under `db/schema` differs from `dbc4e8e`. Its new planner, in db_query,
uses `Schema`, `field_index`, `is_identifier`, `named_checks_eq`, `value_eq`, `push_hex` and
`column_type` as they are.

`bazel build //schema:db_schema` **passes** (`INFO: Build completed successfully`). Only
`selfcheck` is left out, by `unproved` in `BUILD.bazel`. It is a test harness that calls the typed
accessors with broken preconditions on purpose (field 99, the wrong kind).

The crate has no axioms, no `?` holes and no `⊥` placeholders. The draft's three placeholders
(`decodes_to`, `parses_back`, `json_decodes`) are replaced by real specs (below).

Status key:
- **checked**: in the theorem that `bazel build` accepted.
- **tested**: covered by the self-check (`./build.sh libs --run`), not proved.
- **open**: not stated, or not proved.

## Contracts

| Claim | Where | Status |
|---|---|---|
| S1 `Changeset::validate` returns a conforming `ValidRow` | changeset.rt | checked |
| `ValidRow::values` returns the values the row holds (`cascabel_scope_rule::tenant_row` rests on it) | changeset.rt | checked |
| S2 `row_check` ensures conforms, and keeps the values and id; the Row invariant | row.rt | checked |
| Typed accessors' `requires field_has`; `Row::def`, `values` and `id` return their fields | row.rt | checked |
| S4 `check_eval` agrees with `check_sem`; `check_holds`, `operand_eval`, `cmp_holds` | check.rt | checked |
| `field_issue`, `field_conforms`, `conforms`; `value_eq` against `val_eq` | check.rt, value.rt | checked |
| `is_identifier`, `is_safe_text`, `check_type_issue`; `field_issues`, `entity_issues`, `schema_issues` (no issues ⇒ `schema_wf`) | def.rt | checked |
| `Schema::new` ensures `schema_wf` and the Schema invariant | def.rt | checked |
| S7 `Schema::encode` prints exactly `schema_text` (the canonical text) | def.rt | checked |
| `Schema::decode` returns a schema only for that schema's canonical text (`ensures canonical`) | def.rt | checked |
| `Schema::len` (its length) and `Schema::entity` (`entity_at`) | def.rt | checked (new; db_query uses them) |
| `entity_def_eq` and `field_def_eq` (true ⇒ same field specs) | def.rt | checked |
| `example::entities()`, and the `Note` invariant (`is_note`) that `from_row` sets up | example.rt | checked |
| Decimal and hex printing: `int_text`, `usize_text` (`of_integer`/`of_natural`), `hex_text` | value.rt | checked |
| `parse_int`: every text that `reads_int` as z gives `Ok z` | value.rt | checked |
| `parse_hex` returns exactly `unhex text`; `hex_value` | value.rt | checked |
| S5 `parse_field`: every text that `parses_back` to v gives `Ok v` | form.rt | checked |
| S5 `show_field` prints a text that `parses_back` to the value (non-Real, conforming) | form.rt | checked |
| S6, printing half: `row_to_json` appends exactly `row_json` | json.rt | checked |
| S6, decoding half: the decoder reads `row_json` back to the row's values | json.rt | **open**: not stated, because it needs a functional spec of the JSON decoder. The self-check's round trips test it. |
| JSON `Cursor` totality and its `kept`/`moved` facts | json.rt | checked |
| `parse_int` refuses every text that does not `reads_int` | value.rt | **open**: only the accepting direction is stated. Tested. |

## Bugs and false contracts found

- **`usize_text` (code):** it returned `18446744073709551615` for every `v ≥ 2^63`. It now prints
  `v`'s own digits (`push_magnitude`). A regression check is in the self-check.
- **`parse_field` (code; S5 was false):** `""` in a non-null Blob field was refused as Required, so
  a non-null empty blob shown as `""` did not parse back. It now reads as the empty byte string,
  as `""` already did for non-null Text. A regression check is in the self-check.
- **`example_note_fields` (spec):** its Enum listed only `draft`. The code and DESIGN have three
  names: `draft`, `published` and `archived`.
- **`row_to_json` (contract):** the drafted `ensures` named `out.new`. That value also holds
  whatever `out` held before the call, so the contract could not hold for a non-empty `out`. It
  now says `out.new ≡ out.old ++ row_json …`.
- Found earlier, and recorded in git history: `check_eval`'s `IsNull` past the end, the
  `value_eq` Real model, and the derived `PartialEq` of `Check`, which was not total and is
  replaced by `check_eq`.

No `requires` was strengthened and no contract was weakened to make a proof go through.

## Break tests (run 2026-12-18 with `bazel build //schema:db_schema`)

Each bug below was planted alone, and the build refused each one at the goal shown. The file was
restored after each run, and the build passed again. The script is
`$CASCABEL_SCRATCH/lanes/db-proof/bin/mutate.py`.

| Planted bug | Refused at |
|---|---|
| `push_json_string` escapes `"` as `\'` | `json-push_json_string` `loop-b` preserved |
| `show_field` swaps `true` and `false` | `form-show_field` |
| `encode_type` prints `boolean` | `def-encode_type` returns |
| `parse_int` reads `-2^63` as `i64::MAX` | `value-parse_int` `clause-reads` |
| `schema_issues` drops the entity-count check | `def-schema_issues` `loop-entity` init |
| `hex_value` is off by one for `a`–`f` | `value-hex_value` returns |
| `parse_field` brings back Required for an empty non-null Blob | `form-parse_field` `clause-reads` |

## Files

- `proofs/Lib.antt`: the modules and `default_tactic`.
- `proofs/Invariants.antt`: sizes, loop invariants and measures.
- `proofs/Sizes.antt`, `Derived.antt`, `Check.antt`, `Rows.antt`, `SpecFacts.antt`: as before.
- `proofs/Text.antt`: decimal digits, and the `push_magnitude` and `parse_int` loops.
- `proofs/Defs.antt`: `Schema::decode`'s `canonical`, `field_def_eq` and `Schema::entity`.
- `proofs/Notes.antt` and `proofs/Example.antt`: the `Note` invariant and `entities()`.
- `proofs/Forms.antt`: S5.

## Re-check

```
cd $CASCABEL_SCRATCH/lanes/db-proof/mod
bazel build //schema:db_schema                     # verdict
bazel run //schema:db_schema.dev -- --threads 8    # trial, with goal text
cd $CASCABEL_ROOT/db && OUT=$CASCABEL_SCRATCH/lanes/db-proof/unproved ./build.sh libs --run
```
