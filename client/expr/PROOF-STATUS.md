# client_expr: proof status

## `lane/islands-forms` (GAP-7, GAP-10; 2026-12-19): proved again

`./verify.sh //client/expr:client_expr` on this branch: **`proved`**, Axioms: none, Unproved
modules: none. `./verify.sh //core:cascabel_core`: **`proved`**, Axioms: none, Unproved modules:
none. No contract was weakened, no axiom added, no module marked unproved; both
`CONTRACTS.lock` files are re-locked (additions and extended types only).

How the form controls were made provable: each control is now ONE token (`Token::Textarea`,
`Token::Select`), a whole element like `Void` (client/DESIGN.md §12.1). An earlier version of this
branch wrote each control as an element run that `render` skipped; its verified build failed
(`FAILS (contracts)`, 7 uncovered cases), and proving it would have needed the run's shape in
`Checked`'s invariant. The run now exists only in `Checked::element_tokens()`, for the backends.

**Proved** (verified build) on this branch, in addition to everything below:

- `render`: still `result ≡ specs.render_checked …`, now over views with `Textarea` and `Select`.
  The spec gives them their bytes (`specs.k_textarea` / `specs.k_select` in `render_from` and
  `render_body`, `textarea_bytes`, `select_bytes`, `options_upto`, `option_bytes`). Hand proofs:
  `render-loop-i-preserved` and `render-loop-i-smaller` (new arms, both modes), six new
  `render-build_attrs-*`/`render-in_bounds-vals-*` answers (proofs/Answers.antt).
- `select_html`: `result ≡ specs.select_bytes attrs values labels selected` (loop invariant in
  proofs/Invariants.antt; the default tactic closes the step).
- `check_view`: `view_ok` and `token_refs_ok` cover the new tokens (`check_view-loop-i-preserved`,
  new arms); `Token::Control` fails `view_ok`. `check_select_nodes` has an ensures (the three
  nodes are in range).
- core: `Node<C>` has a model (its bytes); `Node::empty`, `push`, `of`, `into_flow`,
  `Node<InForm>::textarea`/`select` and `Node<InSelect>::option` state their bytes (strengthened
  contracts, proved).
- hole.rt: `is_param`, `parse` loops (invariants and measures), `effects_json_at`'s loop; `hole`
  accessors are `#[total]`. These are safety/totality only.

**Not proved / open** (labelled):

- `Checked::element_tokens()` and `check_selects` have no contract; that the backends' expanded
  elements equal `render`'s bytes is **tested** (client_js traces on runtime.js, client_wasm
  wtraces under the reference interpreter, V8 and the real shim, headless Chromium), not proved.
- `hole::fill`, `IntPath`/`TextPath::from_pattern`, `Builder::label_for`/`reload_int`/
  `reload_text` have only `#[total]` (safety); no functional ensures (for example `fill` equal to
  what `PathBuilder` builds) is written. `fill`'s agreement with `Route1::href` and with
  runtime.js `P.path` is **tested** (self-checks, 20+ differential picks).
- The wasm view specs (client/wasm/specs/View.antt) do not model the new tokens: `vf_step_main`
  refuses them, so `view_well_formed` is false for a view with a control and the AnTT-only
  agreement lemmas of client/wasm/proofs/ViewAgrees.antt say nothing about it (new cases are
  absurd; 198 declarations, checked by `proof-checks/check-proofs.sh`).

**Enforced by types**: `PathHole`'s fields are private; `reload_int` takes `IntPath` + `EInt`,
`reload_text` takes `TextPath` + `EStr`; `select` takes `EStrs`; no builder takes markup or
attribute text for the new controls. Four must-not-compile demos in `broken/` (refused with the
expected error).

**Tested** (unproved build, `check-with-rattle.sh`, 332 checks): the exact server render of
labels/select/textarea, `finish`'s refusals, `fill`/`from_pattern` cases, the filled paths of
`effects_json_at`; differential and browser tests as above.

The section below is the status as of `lane/expr-proof`, before this lane's change.

## `lane/expr-proof` (2026-12-18)

Labels: **proved** = the Rattle theorem check of `//client/expr:client_expr`
reported no open goal for the function. **tested** = run by
`client/expr/check-with-rattle.sh` (unproved build). **drafted** = written
down, not elaborated or not proved.

The crate is **fully proved**: `./verify.sh //client/expr:client_expr`
reports verdict `proved`, `Axioms: none`, `Unproved modules: none`, with
0 open goals and 0 holes (`?`). No contracts were weakened, no axioms added,
and no modules marked unproved.

## Re-check

```
LOGS=$CASCABEL_SCRATCH/expr-proof/verify ./verify.sh //client/expr:client_expr
bazel run //client/expr:client_expr.dev -- --threads 8
OUT=$CASCABEL_SCRATCH/expr-proof/unproved ./client/expr/check-with-rattle.sh
python3 tools/contracts/lock.py --check client/expr
```

Results of the last run (on `lane/expr-proof`):
- `./verify.sh //client/expr:client_expr`: `proved`, `Axioms: none`, `Unproved modules: none` (57 total actions).
- `//client/expr:client_expr.dev -- --threads 8`: `client_expr passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.`
- `check-with-rattle.sh`: `ok client_expr self-check: 279 checks passed`, `prim_diff: 200196 input pairs, 2802744 operator results, 0 mismatches, 0 negative zeros (node v24.24.0)`, `prim_diff strings: 200035 strings (56255 integer texts), 600105 operator results, 0 mismatches, 0 negative zeros`, and `expr check: all passed`.
- `python3 tools/contracts/lock.py --check client/expr`: `client/expr/CONTRACTS.lock: contracts unchanged (268 items)` (`268 items, 197 spec definitions, 25 constants/types`).

## Proved

- **Evaluator**: `eval_node`, `eval_un`, `eval_bin`, `eval_all`, `step`,
  `active_subs`, `active_listens`, plus their helpers (`call_values`,
  `rec_value`, `err_issue_value`, `msg_shape`, `int_text_ok`,
  `int_text_value`, `read_field`, `list_*`, `concat_bytes`, `len_int`).
  Safety, bounds, overflow and totality are proved for all of them.
  - `step` has three functional contracts: its new values equal
    `specs.step_values`, its effects equal `specs.step_effects`, and its call
    arguments equal `specs.step_call_args`.
  - `eval_node` and `eval_all` equal `specs.eval_node` and `specs.eval_all`.
- **Saturating arithmetic**: `clamp` and the `int_*` operators equal the
  spec (`specs.clamp` and the spec operators).
- **Checker**: `type_node`, `un_type`, `bin_type`, `type_nodes`,
  `order_arms`, `check_view`, `check_attrs`, `check_calls`, `check_subs`,
  `check_listens`, `Builder::order_call_args`, the `intern_*` functions,
  `on`, `listen`, `call`, `store_attrs`.
  - `finish` ensures `specs.well_formed_tables` on its result and establishes
    `Checked`'s ghost invariants (`nodes_ok`, `typed`, `lengths`, `view_ok`,
    and `view_refs`), putting all node, token, attribute, string, href, and
    id handles in bounds.
  - `type_node` agrees with `specs.node_type`, and `node_refs_ok` holds for
    every node.
- **View rendering & JSON**:
  - `render`: safety, bounds, overflow, totality, and byte-level functional
    equivalence against `specs.render_checked`:
    `ensures { result ≡ specs.render_checked (specs.embed_checked c.now) (specs.embed_values m.now.values) slots }`.
  - `build_attrs`: matches `specs.attrs_bytes (specs.embed_values vals.now) (specs.embed_attrs c.now (take count (drop start c.now.attrs)))`.
  - `append`: preserves `specs.stack_bytes` and `specs.stack_tags`.
  - `block_ends`: proved total, in-bounds, and `match_ends` (`drop (e + 1) tokens.now ≡ specs.tok_skip 0 (drop (j + 1) tokens.now)`).
  - `effect_json` and `model_json`: safety, bounds, overflow, and totality
    (`effect_json` unblocked by `cascabel_core`'s `#[total]` on `Href::as_bytes`).
- **Wire**:
  - `fnv1a_hex` equals `specs.hex16 (specs.fnv1a text)`.
  - `is_utf8` ensures `result ≡ specs.utf8_ok s.now`.
  - `field_issue`, `shape_issues`, `conforms`, and `Record::new`: safety,
    bounds, totality, and conformance against `specs.conforms`, establishing
    `Record`'s `blob_values_fit` invariant.
  - `Shape::new`, `index_of`, `ty`, `shape_eq`, `push_object`, `record_json`:
    safety, bounds, and totality.
  - Binary blob codec and hex helper (`push_hex_bytes`, `put_u32`, `put_i64`,
    `put_str`, `put_blob_value`, `record_blob`, `get_u32`, `get_i64`,
    `get_str`, `values_from_blob`, `record_from_blob`): safety, bounds,
    overflow, and totality (byte-level round-trip postconditions for the blob
    codec and `push_hex_bytes` are not stated yet; `record_from_blob` checks
    conformance via `Record::new`).

## Notes & Gaps

- The standalone antt spec check (`STANDALONE_ANTT=1` in
  `check-with-rattle.sh`) is not run because `specs/` imports the crate's
  types from the Rattle build.
- `check-with-rustc.sh` currently fails in `core.rs` (`unresolved import core::marker::Model`),
  unrelated to `client/expr`.
- Wave 1 binary blob codec functions (`record_blob`, `values_from_blob`,
  `record_from_blob`) and `push_hex_bytes` verify all safety, bounds,
  overflow, totality, and conformance (`Record::new`) obligations; a bit-level
  encoding/round-trip spec is left as future work.
- **Wave 4 mutation check (`tools/contracts/samples/mutate/client_expr.md`)**:
  **Superseded, do not quote these counts** ([why](../../tools/contracts/samples/README.md#mutate-is-superseded)).
  All 3 survivors in `clamp(x: i64)` (`ensures { result ≡ specs.clamp x }`,
  `client/expr/src/lib.rt:322-328`) are genuinely equivalent to the original:
  1. `>` → `>=` at line 322 (`x > MAX_INT`): at `x == MAX_INT`, both return `MAX_INT == x`.
  2. `<` → `<=` at line 324 (`x < 0 - MAX_INT`): at `x == -MAX_INT`, both return `0 - MAX_INT == x`.
  3. `0` → `1` at line 324 (`x < 1 - MAX_INT`, returning line 325 `0 - MAX_INT`): since `x: i64`
     is an integer, `-MAX_INT` is the sole integer in `[-MAX_INT, 1 - MAX_INT)`, and at
     `x == -MAX_INT` the return value `0 - MAX_INT` equals `x`, while all `x >= 1 - MAX_INT`
     take the `else` branch in both versions.
  `client/expr/CONTRACTS.lock` remains unchanged (`268 items`).
