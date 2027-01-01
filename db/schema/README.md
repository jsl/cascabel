# db_schema

The schema layer of cascabel-db (DESIGN.md section 4). An entity schema is an ordinary value:
fields, types, bounds, nullability, references, uniques and entity checks. Generic code reads it
to validate rows, to encode and decode forms and JSON, and to give `db_query` what it needs to
render DDL with CHECK constraints. A `Row` or `ValidRow` exists only after its values were
checked against their entity. No public function builds one without checking. The crate does no
IO.

## Status: what was run, and with what

| What | Tool | Result |
|---|---|---|
| `src/*.rt` with contracts stripped, plus `selfcheck.rs` | **rustc proxy** (`rustc 1.98.1`, edition 2024) via `scripts/rustc-check.sh` | `self-check: all passed (261 checks)`, with no compiler warnings |
| `specs/Lib.antt` + `proofs/SpecFacts.antt` | **antt** (`$RATTLE_CHECKOUT/build/cargo/release/antt check --no-cache`) via `scripts/check-specs.sh` | 75 declarations admitted, 0 rejected, 0 holes (Lib 49, Facts 26); exit 0 |
| Sanity check of that antt run | antt | A deliberately false `refl` lemma and a deliberately false `grind_qf` lemma, appended in scratch, were both **rejected** |
| `rattle build --unproved` (`scripts/build-unproved.sh`), source unchanged | **real Rattle** (`build/stage2/rattle` 6.7 s; `build/rattle` 0.27 s, std built from source each time) | Compiles with no errors or warnings. The Rattle-built `check` (484 KB static-pie) prints `self-check: all passed (261 checks)`, including the 8-thread stress, on 23 runs out of 23. `-O3` also passes (522 KB). Details: `RATTLE-COMPILE.md` |
| `BUILD.bazel`, contracts in `src/*.rt`, `proofs/*.antt`, `specs/Lib.antt` (bridge merged in) | Bazel / Rattle prover | **Theorem checked for all modules but `def`, `example`, `form`, `json`, `selfcheck` (left out; parts of `json` the others use are checked). See PROOF-STATUS.md, which supersedes the per-claim statuses below.** |

The rustc proxy is only a proxy. The unproved Rattle build checks Rattle's typing, ghost-field
visibility, `Drop` derives and `#[total]` syntax, but it does **not** check the contracts' text:
it checks only that each `{ ... }` antt block is laid out correctly (RATTLE-COMPILE.md). It
also does not enforce the plain-Rattle conventions this crate follows (no `+`, `[i]` or `as`,
`checked_*` and `.get` throughout, and no float arithmetic). With Rattle preview.4,
`scripts/build-unproved.sh` checks bounds and arithmetic overflow at run time by default
in `db_schema`. Narrowing integer casts keep the low bits.

## How to run the checks

```bash
schema/scripts/rustc-check.sh [SCRATCH]    # proxy build + self-check; default SCRATCH $CASCABEL_SCRATCH/db/db_schema
schema/scripts/proxy-build.sh OUT          # what downstream crates call: OUT/libdb_schema.rlib
schema/scripts/check-specs.sh              # antt on specs/Lib.antt + proofs/SpecFacts.antt
schema/scripts/build-unproved.sh [RATTLE] [CHECKOUT] [OUT]   # real Rattle, unproved; RATTLE_FLAGS=-O3 optional
```

`scripts/proxy_strip.py SRC_DIR OUT_DIR` is the stripper of DESIGN section 8. It removes
`proxy:skip` regions, one-line `requires`/`ensures` clauses (and multi-line ones until their
braces balance), `ghost ` lines and Rattle-only attribute lines. It drops `Drop` from derive lists
and puts `#![allow(dead_code, unused)]` first in the root.

## API (all re-exported from the root)

- **Values** (`value.rt`): `Value`, `ColumnType`, `value_eq`, `values_eq`, `value_type`. Shared
  text helpers: `push_int`/`int_text`/`parse_int` (`IntError`), `parse_usize`/`usize_text`, and
  `push_hex`/`hex_text`/`parse_hex` (lowercase only).
- **Definitions** (`def.rt`): `FieldType`, `FieldDef`, `UniqueDef`, `NamedCheck`, `EntityDef`,
  `OnDelete`, `SchemaIssue`, and `Schema::{new, empty, len, entity, find, ref_target, encode,
  decode}`. Also `column_type`, `field_index`, `is_identifier`, `is_safe_text`, and the
  generated names `field_check_name` (`cf_`), `entity_check_name` (`ck_`), `unique_index_name`
  (`uq_`) and `ref_index_name` (`ix_`). Structural equality: `field_def_eq`, `entity_def_eq`,
  `schema_eq`. Limits: `MAX_NAME_BYTES`, `MAX_FIELDS`, `MAX_ENTITIES`, `MIN_INT`,
  `MAX_ENUM_NAMES`, `MAX_UNIQUE_FIELDS`, `MAX_UNIQUES`, `MAX_CHECKS`, `MAX_CHECK_DEPTH`.
- **Checks** (`check.rt`): `CmpOp`, `Operand`, `Check`, `check_eval` (SQL three-valued logic;
  `None` means unknown), `check_holds`, `field_conforms`, `conforms`. Also `field_issue` (which
  table-4.3 rule fails, as an `IssueCode`), `cmp_holds` and `check_depth`.
- **Rows** (`row.rt`): `Row` (only from `row_check`), `row_eq`, the accessors
  `int/boolean/real/text/blob` and `opt_*`, plus `IssueCode`, `Target`, `Issue`, `new_issue` and
  `value_issues`.
- **Changesets** (`changeset.rt`): `Change`, `Changeset::{for_insert, for_update, put,
  cast_form, cast_json, issues, values, validate}`, and `ValidRow` (only from `validate`).
- **Forms** (`form.rt`): `InputKind`, `FormField`, `form_fields`, `parse_field`, `show_field`,
  `row_to_form`.
- **JSON** (`json.rt`): `MAX_JSON_BYTES`, `MAX_JSON_KEYS`, `JsonValue`, `parse_object`,
  `json_value_to_value`, `push_json_string`, `row_to_json`, `valid_from_json`.
- **Example** (`example.rt`): the notes-with-tags schema of DESIGN 3. It provides the index
  constants, `entities()`, `schema()` and `entity(i)`, and the hand-written typed wrapper `Note`
  with `from_row`, `id`, `title`, `body`, `priority`, `pinned`, `status`, `created_day`,
  `due_day`, `author` and `row`. The store rule `at_most_three_pinned` needs a connection, so it
  belongs to `db_query`'s `StoreRule` and is not defined here.
- **Self-check** (`selfcheck.rs`): `self_check() -> Vec<String>` (failures), plus
  `self_check_run() -> (usize, Vec<String>)` for the result line.

### Canonical schema text (`Schema::encode`)

The text is line-based, with one space between tokens and `\n` after every line:

```
cascabel-schema 1
entity <name>
field <name> <type> <null|notnull> <-|i<decimal>|t<lowercase hex of the text>>
unique <name> <k> <field index>...
check <name> <check in prefix form: cmp f6 ge f5 | isnull i | and k ... | or k ... | not ...>
end
```

`decode` parses that text, then re-runs `Schema::new`, then re-encodes the result. Any text that
differs from the re-encoding is refused, so the canonical form is the only accepted form (extra
spaces, leading zeros, uppercase hex, a missing final newline). Check nesting is bounded while
parsing, so a hostile stored text cannot recurse deeply.

## What the self-check covers (261 checks)

- **Values:** `value_eq` (including NaN and ±0 compared by bits), decimal and hex round trips,
  and overflow at both ends of `i64`.
- **Well-formedness:** the example schema is accepted, and each rule of DESIGN 4.2 is rejected
  at least once (bad names, the reserved prefix, `id`, duplicates, field counts 64 and 65,
  `i64::MIN`, bounds, enums, dangling refs, `SetNull` on a non-nullable field, every kind of bad
  default, uniques, checks, depth 8 and 9). Also: every violation is reported, not just the
  first.
- **Table 4.3:** every row, at and beyond each bound, including byte lengths of multi-byte text.
- **Three-valued checks:** `due_after_created` with a null `due_day` is unknown and passes, an
  early due day fails, and the And/Or/Not/IsNull/Len rules and all six operators are covered.
- **Rows:** `row_check` accepts and rejects (id 0, all issues reported, a short value list), and
  mismatched typed reads return neutral values without panicking.
- **Changesets:** insert with defaults, insert where every kind of issue is reported, update over
  the base row, and `cast_form` covering the allowed, not-allowed, unknown, parse-failure and
  duplicate cases (issues are not reported twice).
- **Forms:** `form_fields`, every `parse_field` rule, S5 on samples (including the documented
  exception), and a `row_to_form` → `cast_form` round trip.
- **JSON:** a golden `row_to_json` with escapes, S6 round trip, whitespace, every escape including
  a surrogate pair, the `i64` bounds, 29 malformed inputs (nesting, fraction, exponent, overflow,
  leading zero, bad escapes, lone or unpaired surrogates, raw control bytes, invalid UTF-8,
  trailing bytes, ...), duplicate keys (also after unescaping), the size cap, the key cap,
  100 000 nested `[` (refused without recursion), field-level type mapping, and Real
  `Unsupported`.
- **Encoding:** golden text for the example, S7 round trip for the example and for a schema with
  every type, default and check form, the empty schema, and 13 refused texts, including a
  1000-deep `not` chain.
- **Accessors:** every `Note` accessor, and refusal of a `tag` row and of a different entity that
  is also named `note`.
- **Concurrency:** 8 threads share one `Arc<Schema>`. Each runs 2 000 validate + `row_check`
  calls and periodic decode/encode round trips, and every per-thread count must equal the value
  computed single-threaded. This shows that schema values and rows are `Send + Sync` and
  stateless. The concurrency of the pool itself belongs to `db_runtime`.

## Specs and theorems (DESIGN 4.7)

`specs/Lib.antt` models the following over ℕ, Bool and List, importing only AnTT's own
libraries:

- values (an `i64` in **biased** form `v + 2^63`, so that order is ℕ's and `omega` applies; a
  Real as "is NaN");
- field types and table 4.3 (`field_ok`);
- three-valued checks (`check_sem`; n-ary And/Or folded into binary `cand`/`cor` with
  `ctrue`/`cfalse`);
- field CHECK bodies (`body`, `enum_body`), entities (`conforms_b`), and names (`is_identifier`,
  `is_safe_text`).

| Id | Where | State |
|---|---|---|
| S1 `validate` ⇒ conforms | `ensures` on `Changeset::validate`; the code builds `ValidRow` only after `conforms(..)` returned true | contract drafted, not checked |
| S2 `row_check` ⇒ conforms, values kept | `ensures` on `row_check`, same structure | contract drafted, not checked |
| S3 conforms ⇒ field CHECK bodies and entity checks hold | `SpecFacts`: `body_at`, `body_holds` (all 7 types × 5 value classes), `enum_body_holds`, `fields_bodies_hold`, `conforms_bodies_hold` | **checked by antt** |
| S4 `check_eval ≡ check_sem` | `ensures` on `check_eval` | contract drafted, not checked; open (fold lemma) |
| S5 `parse_field (show_field v) ≡ v` | `ensures` on `show_field` (exception: an empty Text or Blob in a nullable field shows as `""`, which parses as Null) | contract stated, its spec predicates are placeholders in `specs/Bridge.antt`; tested on samples |
| S6 JSON round trip | `ensures` on `row_to_json` | stated only (placeholder spec); tested |
| S7 `decode (encode s) ≡ s` | `ensures` on `Schema::encode` | stated only (placeholder spec); tested |
| S8 conforming value has the field's class | `SpecFacts.conforming_has_class` (35 cases) | **checked by antt** |
| S9 safe text has no `'`, identifiers have no `"` | `SpecFacts.safe_text_has_no_quote`, `identifier_has_no_dquote` | **checked by antt** |
| Instances on the example | `SpecFacts`: `due_null_unknown`, `due_null_conforms`, `due_early_false`, `priority_too_large`, ... by `refl` | **checked by antt** |

`specs/Bridge.antt` maps Rattle values to the model (`val_of`, `ty_of`, `check_of`,
`fields_of`, ...) and names the predicates that the contracts use. It names generated Rattle
types, so antt cannot check it on its own. Its bodies are holes. A Rattle build needs
`specs/Lib.antt` to declare `pub mod Bridge` and re-export those names. That step has not been
taken, because it would stop `check-specs.sh` from working standalone. `proofs/Lib.antt` (the
rule set) and `proofs/Invariants.antt` (the `Check` drop measure, loop invariants, and the JSON
cursor's measures) are drafts. Their goal names are guesses until a `.dev` run prints the real
ones.

## Deviations from DESIGN.md

All of these are additive or stricter. No signature in DESIGN.md was changed.

1. **Extra well-formedness rules.**
   - SQLite keeps tables and indexes in one namespace, so the generated `uq_`/`ix_` names must
     differ from each other and from every entity name. Without this rule, `a_b.c` and `a.b_c`
     would both give `uq_a_b_c`.
   - A check's `Operand::Int` literal must be at least `MIN_INT`.
   - An entity may have at most 64 uniques (`MAX_UNIQUES`) and at most 64 checks
     (`MAX_CHECKS`).
2. **Extra derives.** `PartialEq, Eq` on `FieldType`, `Operand`, `Check`, `UniqueDef`,
   `NamedCheck`, `JsonValue`, and on the non-fieldless `Target`. None of these hold an `f64`.
   `Target` is also `Copy`.
3. **Extra public items.**
   - `field_def_eq`, `entity_def_eq` and `schema_eq`, so that `db_query` can compare a decoded
     stored schema with the target. `Value` holds an `f64`, so these cannot be derives.
   - `field_issue`, `value_issues`, `new_issue`, `cmp_holds`, `check_depth` and
     `Changeset::values`.
   - The decimal and hex helpers.
   - `parse_object`, `json_value_to_value`, `push_json_string`, `JsonValue` and
     `MAX_JSON_KEYS`.
   - `example::entities()` and `example::entity(i)`, and `Note` accessors for every field.
   - `selfcheck::self_check_run`.
4. **JSON.**
   - At most `MAX_JSON_KEYS` = 256 members. This bounds the quadratic duplicate-key scan, and
     more members are `Malformed`.
   - A leading zero (`01`) is `Malformed`, as JSON requires.
   - Invalid UTF-8 or a raw control byte inside a string is `Malformed`.
   - Blob hex that is not lowercase hex is `Malformed` on the field.
5. **`cast_form` / `cast_json`.**
   - A field that appears twice adds `Duplicate` on `Field(i)`.
   - `cast_form` does not ignore an `id` key (it is `UnknownField`, as DESIGN says for unknown
     names), and `row_to_form` therefore omits the id. `cast_json` ignores `id`, as DESIGN says.
6. **`parse_field`.**
   - `""` in a non-null Int, Ref, Bool or Blob field is `Required`. In a non-null Text or Enum
     field it is the empty text.
   - Integer overflow is `TooLarge`/`TooSmall`, and other non-numbers are `WrongType`.
   - So S5 has the exception noted above.
7. **`row_check`.** An id below 1 is reported as `TooSmall` on `Base` with detail `"id"`.
8. **`Note::from_row`.** It checks that the row's entity is structurally equal to the example's
   `note` (name, fields, uniques, checks), not only that the name is `note`. That is what makes
   the accessors' preconditions follow.
9. **Not done (cut as allowed).** The `macro_rules!` accessor generator (a stretch goal) was not
   written. S5, S6 and S7 are stated as contracts, but their spec predicates are placeholders.
