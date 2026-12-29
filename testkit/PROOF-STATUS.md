# cascabel_testkit: proof status

`testkit/src/lib.rt` is plain Rattle: 29 `#[total]` functions (and three `#[total]` enums), with the contracts listed below.
Specs: `specs/Lib.antt` (one predicate of its own, `in_bounds_by_construction`); the row
contracts are stated with **db_schema's own spec** (`conforms_b`, `fields_of`, `checks_of`,
`vals_of`, `field_ok`, `ty_of`, `val_of`, `biased`), imported in a `ghost { from
Rattle.db_schema.specs use … }` block, so "a generated row conforms" means exactly what
db_schema's proved `conforms` means. Proofs: `proofs/Lib.antt` (the default tactic) and
`proofs/Invariants.antt` (four loop invariants and measures). No axioms, no holes, nothing
marked unproved (`BUILD.bazel`).

## What the checker accepted (2026-12-18)

From the lane module `$CASCABEL_SCRATCH/lanes/lib-testkit/proof/module` (PROVING.md §1:
`MODULE.bazel` with Rattle by `local_path_override`, the shared `.bazelrc`, symlinks
`testkit` → this folder and `db/schema` → `../db/schema`):

```
MOD=$CASCABEL_SCRATCH/lanes/lib-testkit/proof/module OUT=… testkit/scripts/prove.sh
  bazel run //testkit:cascabel_testkit.dev -- --threads 8
    cascabel_testkit passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
  bazel build //testkit:cascabel_testkit
    INFO: Build completed successfully, 7 total actions          (exit 0; 57 actions cold, db_schema from the disk cache)
```

| Contract | Proved (checked by `bazel build`) |
|---|---|
| `valid_row` `valid` | `Some vs → conforms_b (fields_of def) (checks_of def) (vals_of vs) ≡ true`: every generated row satisfies every field bound and every entity check |
| `boundary_row` `valid` | the same for every boundary row |
| `invalid_row` `invalid` | `Some vs → conforms_b … ≡ false`: every invalid row is one the schema refuses |
| `field_value` | `in_bounds_by_construction ty → field_ok (ty_of ty) nullable (val_of result)`: Int (min ≤ max), Bool, Text (min_len ≤ max_len), Blob, Ref values are in bounds by the generator itself, not only by the filter |
| `letters`, `some_bytes` | `length result ≡ len` (loop invariant `length out ≡ i`) |
| `typical_len` | `min ≤ max → min ≤ result ≤ max` |
| `Rng::below` | `0 < n → result < n` |
| `Rng::between` | `lo ≤ hi → lo ≤ result ≤ hi` (including the full-range case) |
| `bias` / `unbias` | `bias v ≡ biased v` (db_schema's model of an i64) and `biased (unbias b) ≡ b` |
| `int_between` | `biased lo ≤ biased hi → biased lo ≤ biased result ≤ biased hi` |
| `Shrink` (ghost `ordered`) | every `Shrink` has `lo ≤ hi`; only `new` and `record` make one |
| `Shrink::candidate` | `Some c → lo ≤ c < hi`; `None → lo ≡ hi` |
| `Shrink::record` | the interval only narrows, and while `lo < hi` strictly (`hi−lo` decreases): a shrink loop ends |
| `Shrink::new`, `best`, `done` | `result.hi ≡ failing`; `best ≡ hi`; `done ↔ lo ≡ hi` |
| `expect` | no session → `Unauthenticated`; other account → `Hidden`; same account → `Allowed` exactly when the decision is true, else `Forbidden` |
| every function | `#[total]`: no panic, no out-of-bounds index, no overflow, termination (measures in `proofs/Invariants.antt`) |

The committed `status.json` was written by `tools/agent/check --write-status`. It names the
functions that have contracts, not the single clauses. `check-with-rattle.sh` replaces it with
the output of `scripts/status.py`, which lists each clause in `src/lib.rt`, marks them proved
only when the given proof log shows the build succeeded, and gives no count of planted bugs
(`"none run"`), because that check runs none.

## Planted bugs: the build refused each

`scripts/mutate.py` copies the crate into a second lane module
(`$CASCABEL_SCRATCH/lanes/lib-testkit/proof/mutant`), applies one change, runs `bazel build
//testkit:cascabel_testkit`, and restores. Run 2026-12-18, all ten refused (exit 0):

```
REFUSED  below can return n itself                          impl-Rng-below: goal returns, line 60
REFUSED  between draws one past hi                          impl-Rng-between: goal overflow_add-result-3, line 76
REFUSED  int_between widens the upper bound                 int_between: goal returns-clause-unnamed-2, line 118
REFUSED  Shrink::record keeps the interval on a failure     impl-Shrink-record: goal returns-clause-unnamed-3, line 176
REFUSED  letters writes one letter too many                 letters: goal loop-i-preserved, line 207
REFUSED  typical_len ignores max                            typical_len: goal returns-clause-unnamed-2, line 243
REFUSED  valid_row returns the first candidate unchecked    valid_row: goal returns-then-t-eq0-clause-valid, line 316
REFUSED  invalid_row keeps a conforming row                 invalid_row: goal returns-clause-invalid, line 510
REFUSED  expect hides a same-account refusal                expect: goal returns-clause-unnamed-4, line 562
REFUSED  bias is off by one for negatives                   bias: goal overflow_sub-result, line 95
```

Two were refused by a safety goal (an overflow) before the functional clause was reported:
`between` (the mutant's `+ 1` can overflow) and `bias` (the mutant underflows at `i64::MIN`).

## Open (stated in prose in `src/lib.rt` as `// OPEN:`, not as contracts)

- `field_value` in bounds by construction for an **Enum**: needs the lemma "an element of
  `names`, cloned, is a member of `names`" (`mem_bytes`). Rows are still proved to conform
  through the `conforms` filter; tested on 50,000 values.
- `field_value` for a **Real** is not NaN (four literals): filter-proved and tested.
- **Completeness** of `valid_row`: it can return `None` for a satisfiable entity (it tries 256
  candidates). Tested: 2,000 seeds of an entity with every type and a cross-field check all
  succeed; the board's `card` likewise.
- `boundary_row`/`invalid_row` differ from `base` only at field `at`: true by `with_value`'s
  code, not stated.

## Tested, not proved

The shell (`shell/`, Rust dialect, `proved = False` in its BUILD file: not built with Bazel):
the in-process client, the HTML tree, the factory's wire conversion, the policy matrix runner,
the widget driver, properties and reports. The counts below are from an earlier run of
`check-with-rattle.sh`. `status.json` has the counts of the `tools/agent/check` run that wrote
it, which does not include `board_kit`:

- `testkit_check`: 73 checks, including 60,000 bounded draws, 2,000 factory rows, the matrix on
  a notes app (18 rows agree) and **two planted app bugs it must catch**: a locator that ignores
  the account (3 disagreeing cases, among them an admin deleting another account's note) and
  one that forgets the owner (1 case).
- `board_kit`: 98 cases on the real board: 20 factory cards created and shown, every boundary
  and invalid form variant, a seeded property over priority, the policy matrix (46 cases over 7
  guarded registrations, 3 principals, 4 relations; 0 disagreements), and the `card_actions`
  widget.
- `testkit_minimal` (the USAGE.md example, kept identical to `examples/minimal.rs` by the check).
- `broken/`: 4 demos, each refused with exactly one error.

## Trusted

- The Rattle compiler and checker, and AnTT; db_schema's proof of `conforms` (its own crate).
- The policy matrix's oracle is `cascabel_authz::decide` (proved in `authz/`); its `Subject` is
  made by `issue_session`/`open_session` under the kit's own key; the resource and action numbers
  are read from `PolicyDecl::table()`'s order (cross-checked cell by cell against `decide`).
- That `Router::handle` in process behaves as the socket server does (the server calls it after
  parsing); the live scripts remain the backstop.
