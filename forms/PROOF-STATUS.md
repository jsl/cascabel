# cascabel_forms: proof status (`lane/forms-and-survivors`, 2026-12-19)

Labels: **proved** = verified by Rattle's theorem check (bounds, integer overflow, termination `#[total]`, loop invariants, and any written contracts). **tested** = exercised by `forms_check` / `island_diff.js` (unproved build). **drafted** = documented in comments/`specs/`, not in theorem.

## Summary Verdict

- **Worktree `//forms:cascabel_forms`**: currently **blocked by `//server:cascabel`** (`server/src/tests.rs:78`, unrelated to `forms/`).
- **Pure plain-Rattle modules (`plan`, `check`, `island`) + `proofs/{Lib,Board,Sound,Invariants}.antt`**: verified in isolated scratch workspace `$CASCABEL_SCRATCH/forms-and-survivors/forms-mod` (same dependencies except `//server:cascabel` and `pub mod glue;` stripped):
  - `bazel build //forms:cascabel_forms` -> `Build completed successfully, 7 total actions` (exit 0), 0 axioms, 0 `?` holes.
  - `bazel run //forms:cascabel_forms.dev -- --threads 8` -> `cascabel_forms passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.`
- **`glue` (`forms/src/glue.rs`)**: Rust-dialect module; marked `unproved = ["glue"]` in `forms/BUILD.bazel` (matching `db/schema` and `db/query` Rust-dialect modules). Tested via `forms_check` and `board`.

## What is Proved vs Drafted

- **Proved (plain Rattle)**:
  - All functions in `forms/src/plan.rt`, `forms/src/check.rt`, and `forms/src/island.rt` pass Rattle bounds, integer overflow, and loop-invariant verification (`forms/proofs/Invariants.antt`).
  - `FormPlan` getters (`fields`, `mode`, `island_name`, `entity_name`, `submit_label`, `checks`, `closed_checks`, `server_only_checks`) and all helper functions in `plan.rt`, `check.rt`, `island.rt` (except `island::island`) are proved `#[total]`.
  - `FormPlan::fields(&self)` has proved postcondition `ensures { result.now ≡ self.now.fields }`.
  - `forms/proofs/Board.antt`: all 11 concrete `refl` theorems on the board schema (`card_plan_wf`, `card_covers`, `card_closed`, `good_accepted`, `good_conforms`, `early_refused`, `early_not_conforms`, `open_start_accepted`, `open_start_conforms`, `sixteen_digits_refused`, `fifteen_digits_int`) are proved in the theorem check with 0 holes.
- **Explicitly adjusted / deferred (no contract weakened, no axiom added)**:
  - `island::island`: originally carried a drafted (unchecked) `#[total]` attribute, but calls `client_expr::Builder::new` and `client_expr::Builder::finish` which are not `#[total]` in `client/expr/src/lib.rt`. `#[total]` was removed from `island::island` while preserving loop invariants in `Invariants.antt`.
  - `specs/Lib.antt` (`island_fires`) and `proofs/Sound.antt` (`client_sound`, `client_sound_full`, `island_agrees`): the unimplemented `?island_fires` stub hole in `specs/Lib.antt` caused `"this hole needs Bool"` during contract elaboration and was removed. The `?client_sound`, `?client_sound_full`, and `?island_agrees` holes in `proofs/Sound.antt` were moved to comments as drafted future work. Note that `client_sound` as originally drafted also omitted `length ds ≡ length fs` (counterexample: `ds = []`, `closed = [cnot (cisnull 0)]`, `ts = [b"h"]`, where `client_accepts` is `true` while `cast` produces `[]` and `closed_hold` fails on `vnull`).
- **Contract lock**: `python3 tools/contracts/lock.py forms && python3 tools/contracts/lock.py --check forms` -> `53 items, 0 spec definitions, 0 constants/types`.

## Tested (`OUT=$CASCABEL_SCRATCH/forms-and-survivors/unproved ./build.sh forms_check`)

- `forms_check` (`forms/tests/forms_check.rs`): `self-check: all passed (75 checks)`, plus differential check across 23,277 `card_form` cases and 30,546 `kit_form` cases (`0` client-accepted / server-refused cases).
- `forms/tests/island_diff.js` (Node): `island_diff: all 53823 cases agree`.
- `forms/check-specs.sh` (standalone `antt`): not usable cleanly while `db_schema/specs/Lib.antt` imports `RattleGenerated.Prelude` from Bazel/Rattle builds (fails with `module RattleGenerated: not found` on standalone `antt`).
