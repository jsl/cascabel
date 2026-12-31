# cascabel_core: proof status

Date: 2026-12-18 (updated by `lane/core-contracts`). Compiler: `$RATTLE_CHECKOUT/build/rattle` (the bootstrapped one), Bazel 9.3.1.

## Verdict

**The whole crate is proved.** `bazel build //core:cascabel_core` exits 0. That build checks the
contracts, the theorem (every `requires`, `ensures`, loop invariant, ghost invariant, every index and
overflow obligation, and `#[total]`) and the typing of the crate. It also proves the `.tests` crate,
which is empty here. No module is marked `unproved`, nothing has `proved = False`, and no axiom was added.
`proofs/` and `specs/` hold no holes (`?`).

A binary needs a verdict, so the self-check `check/main.rs` (Rust dialect, 58 checks) was also
built **proved** against the proved crate, as `//selfcheck:core_check` in the lane module below.
`bazel build` exits 0 and produced `core_check.verdict`. The verdict-built binary prints
`cascabel_core self-check: 58 checks, 0 failed` and exits 0. (Its `main` uses `println!`, so the
verdict says nothing about its exit status. Here the proof is of the crate the check calls.)

```
$ cd $CASCABEL_ROOT
$ LOGS=$CASCABEL_SCRATCH/core-contracts/verify ./verify.sh //core:cascabel_core
| `//core:cascabel_core` | proved | none | none | 3s |
1 of 1 crates proved.
$ OUT=$CASCABEL_SCRATCH/core-contracts/unproved ./build.sh core_check
$ $CASCABEL_SCRATCH/core-contracts/unproved/core_check; echo $?
cascabel_core self-check: 58 checks, 0 failed
0
$ bazel run //core:cascabel_core.dev -- --threads 8
cascabel_core passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
```

## How to re-check

The lane module is `$CASCABEL_SCRATCH/proofs/cascabel-core/module`. It holds `MODULE.bazel`, which
uses the root toolchain settings and the shared `.bazelrc` from
`docs/building.md`. Its `core` folder is a symlink to this folder, and
`selfcheck/` holds a copy of `check/main.rs` plus a `proofs/Lib.antt` that holds only `auto`.

```sh
cd $CASCABEL_SCRATCH/proofs/cascabel-core/module
bazel run //core:cascabel_core.dev            # trial, about 2 s
bazel run //core:cascabel_core.dev -- --only parse_head   # some functions
bazel build //core:cascabel_core //selfcheck:core_check  # done when exit 0
python3 $CASCABEL_SCRATCH/proofs/cascabel-core/bin/mutate.py      # planted bugs: each must fail
bazel shutdown
```

The Cascabel root module (`$CASCABEL_ROOT/MODULE.bazel`) has no rules_rust toolchain
block, and other lanes share it. To build from there, add the toolchain block and `.bazelrc` from
PROVING.md §1.

Costs on this host, with the shared disk cache warm:

| Run | Wall time | Peak memory |
|---|---|---|
| `.dev`, whole crate, cold `.dev` state | 2.2 s | 0.94 GiB |
| `.dev`, warm | 1.8 s | 0.86 GiB |
| `bazel build` after an edit (contracts + theorem + typing) | 2–4 s | 0.85 GiB (peakmem.sh) |

## Contracts, invariants and totality

"Proved" means proved and checked by `bazel build`. Every function in `src/lib.rt` is `#[total]` and proved, except `Html::into_bytes` and `Node<C>::as_bytes` which have no `#[total]`. (`Html::as_bytes`, `Href::as_bytes`, and `HeaderValue::as_bytes` are now `#[total]`, with `Html::as_bytes` and `Href::as_bytes` ensuring `result.now ≡ self.now`.) Their memory safety is still proved. Each index and each `+`/`-`/`*` in every function is proved in bounds and free of overflow, including the functions that have no contract.

### Parsers of untrusted bytes (priority 1)

| Function | Contract / obligation | Status |
|---|---|---|
| `find_head_end` | bounds (`i+3`, 4 reads), `4 ≤ i ≤ len`, `blank_line_at (i-4)`, `ensures exact { result ≡ specs.find_head_end buffer.now }`, total | proved (`find_head_end-hit`, `-miss`, `-step0`..`-step3`; incremental theorems in `proofs/Incremental.antt`) |
| `split_lines` | bounds; `spans_in_bounds len result`; `ensures lines { specs.slices bytes.now result ≡ specs.split_lines bytes.now }`; **M3** `ensures spans { result ≡ specs.split_line_spans bytes.now }`; total | proved (`split_lines-loop-i-preserved`, `-returns`, `-returns-clause-lines`, M3 exact spans in `proofs/Http.antt`) |
| `parse_request_line` | bounds; `request_line_in_bounds`; `statuses` (Err is 400 or 505); **M2** `ensures exact { result ≡ specs.parse_request_line bytes.now line }`; total | proved (`proofs/Http.antt`, `proofs/Lib.antt`) |
| `parse_header_line` | bounds; `pair_in_bounds`; **M1** `ensures exact { result ≡ specs.parse_header_line bytes.now line }`; total | proved (`proofs/Http.antt`, `proofs/Lib.antt`) |
| `parse_head` | `length headers ≤ MAX_HEADERS`; `pairs_in_bounds`; Err ∈ {400, 431, 505}; **M3** `ensures exact { result ≡ specs.parse_head types.MAX_HEAD_BYTES types.MAX_HEADERS head.now }`; total | proved (`parse_head-loop-n-preserved`, M3 exact functional proof in `proofs/Http.antt` / `proofs/Lib.antt`) |
| `fixed_body_length` | **M5** `ensures exact { result ≡ specs.fixed_body_length head.now headers.now limit }`; `ensures bounded { n ≤ limit }`; `ensures statuses { 400 ⊎ 413 ⊎ 501 }`; total | proved (`proofs/Http.antt`, `proofs/Lib.antt`); **unwired** pending Astra integration into `server/src/http.rs` |
| `is_token_span` | bounds; **M1** `ensures { result ≡ specs.is_token_span bytes.now span }`; total | proved (`proofs/Http.antt`, `proofs/Lib.antt`) |
| `span_equals_ignore_case` | bounds; **M2** `ensures { result ≡ specs.span_equals_ignore_case bytes.now span literal.now }`; total | proved (`proofs/Http.antt`, `proofs/Lib.antt`) |
| `span_equals` | bounds, total (no contract) | proved |
| `parse_decimal` | `Some n → n ≡ decimal 0 text`; `None ↔ decimal_ok ≡ false`; overflow | proved (lemma `ten-pow-lt`) |
| `parse_u64` | same, with `u64_ok`; overflow guard | proved (lemma `decimal-ge`) |
| `percent_decode` | `result ≡ specs.decode plus_as_space input` (functional); bounds | proved (lemmas in `proofs/Decoding.antt`) |
| `percent_encode`, `hex_digit` (`requires n < 16`), `is_hex`, `hex_value`, `is_unreserved` | functional | proved |
| `split_urlencoded` | `pairs_in_bounds`, `length ≤ MAX_PAIRS`; `ensures pairs { specs.opt_pair_slices input.now result ≡ specs.split_urlencoded types.MAX_PAIRS input.now }`; bounds | proved (answers `split_urlencoded-loop-i-preserved`, `-loop-eq-preserved`, `-returns-then-len-ge256-clause-pairs`, `-returns-clause-pairs`) |
| `split_path` | bounds; `spans_in_bounds`; **new** `segments`: `starts_slash path → slices path result ≡ path_segments path` | proved |
| `is_clean_path` | `result ≡ specs.clean_path path` (functional) | proved (`proofs/Paths.antt`) |
| `match_path` | captures in bounds; `Some → clean_path path ≡ true`; bounds | proved |
| `decoded_span_equals` | `true → span_in_bounds` | proved |
| `is_dot_segment`, `is_clean_segment`, `is_segment_value`, `is_literal_segment`, `path_part` | functional | proved |
| `bytes_equal` | `result ≡ true ↔ a ≡ b` | proved (answer `bytes_equal-returns`) |
| `is_pattern_prefix` | bounds, total (no contract) | proved |

### Escaping (priority 2)

| Item | Status |
|---|---|
| `push_all`, `push_text_escaped`, `push_attribute_escaped`, `push_json_string`: output ≡ old ++ spec escape | proved |
| `escape_text`: `result ≡ specs.escape_text text` and **new** `ensures safe { text_safe result }`: no raw `<` or `>` | proved |
| `escape_attribute`: `result ≡ specs.escape_attribute value` and **new** `ensures safe { attribute_safe result }`: no raw `<`, `>`, `"` or `'` | proved |
| `Safety.escape_text-bound` in [Safety.antt](proofs/Safety.antt) bounds escaped HTML text by five times the input byte length. `Safety.escape_text-bound-reached` shows that an ampersand reaches the bound. Both theorems concern the specification. The public contract states exact output and gives no explicit length bound. | proved |
| `Safety.escape_text-safe`, `escape_attribute-safe` (theorems on the specs) | proved |
| `Safety.json_escape-script_safe`: `json_escape` output holds no `<`, `>` or `&` for byte input | proved (new) |
| `Safety.decode-encode`: `decode p (encode xs) ≡ xs` for bytes; `pushed-segment-clean` | proved (hypothesis restated as `all_bytes xs ≡ true`; it was an unusable `free_of` form) |
| `&` in escaped output | **not claimed.** `&` occurs as the start of the entities `&amp;` etc. No theorem says that every `&` begins an entity. This is open. |
| JSON: no unescaped `"` | **not claimed** as a separate theorem. Only the exact-spec contract is proved. |
| names: `is_name_byte`, `is_valid_name`, `push_start_tag_open`, `push_attribute`, `push_flag`, `push_end_tag`, `tag_name`/`void_tag_name`/`attr_name`/`flag_name`/`url_attr_name` (`valid_name result` and `result.now ≡ specs.<x>_bytes tag`), `lower`, `is_token_byte`, `is_data_name`, `is_href_byte`, `is_href`, `is_header_value` | proved |

### Ghost invariants (priority 3)

| Type | Invariant | Constructors / methods checked | Status |
|---|---|---|---|
| `Href` | `href_ok bytes`; `impl Model for Href` (`Value = List ℕ`) | `root`, `from_static`, `parse`, `as_bytes` (`#[total]`, `result.now ≡ self.now`), `PathBuilder::finish`, `QueryBuilder::finish` | proved |
| `PathBuilder` | `path_builder_ok` (href, clean path, no `?`/`#`) | `root`, `from_static` (invariant for its loop), `push_segment` (lemma `push-segment-ok`), `query` | proved |
| `QueryBuilder` | `query_builder_ok bytes has_pair` | `PathBuilder::query` (`query-start-ok`), `push` (`query-push-ok`) | proved |
| `Attrs` | `IsAttrs bytes`; `impl Model for Attrs` (`Value = List ℕ`) | `new` (`result ≡ []`), `set` (`result ≡ self ++ attribute (attr_bytes name) value.now`), `set_opt`, `flag` (`result ≡ cond on (self ++ (32 ∷ flag_bytes flag)) self`), `url` (`result ≡ self ++ attribute (url_attr_bytes name) href.now`), `data`, `script_src`'s `defer` | proved |
| `Html` | `IsMarkup bytes`; `impl Model for Html` (`Value = List ℕ`) | `empty` (`[]`), `doctype`, `text` (`escape_text text.now`), `element` (`element_bytes (tag_bytes tag) attrs children`), `script_src`, `table`, `form`, `void_element` (`void_element_bytes (void_tag_bytes tag) attrs`), `push` (`self.new ≡ self.old ++ next`), `as_bytes` (`#[total]`, `result.now ≡ self.now`), `dangerous_raw_html` (by its `requires`) | proved |
| `Node<C>` (its `Html`) | `IsMarkup` | `of` (**new** `requires IsMarkup bytes`), every table/form/select builder, `flow`, `into_flow`, `push` | proved |
| `HeaderValue` | `header_value_ok bytes`: no byte below 0x20 but tab, and no DEL, so no CR or LF; **M7** `impl Model for HeaderValue` (`Value = List ℕ`) | `new` (`Some v → v ≡ value.now`, `None ↔ header_value_ok ≡ false`), `from_href` (`result ≡ href.now`), `as_bytes` (`#[total]`, `result.now ≡ self.now`, `header_value_ok result.now ≡ true`) | proved |
| `header_name` | **M7** `ensures { result.now ≡ specs.header_name_bytes name }`; `ensures token { specs.all_token_bytes result.now ≡ true }` | all 10 `HeaderName` variants | proved (`proofs/Responses.antt`) |
| `push_header` | **M7** `ensures { out.new ≡ out.old ++ specs.header_line_bytes name value.now }` | serialization, CRLF injection freedom, and `push_header` roundtrip/trimmed-roundtrip theorems in `proofs/Responses.antt` | proved (`proofs/Responses.antt`) |
| `element_bytes` | `ensures markup { IsMarkup children → IsMarkup result }`; `ensures bytes { result ≡ specs.element_bytes name.now attrs children.now }` | | proved |

## Contract changes

None were weakened. No `requires` was strengthened on a public function, and no axiom was added.

| Change | Why |
|---|---|
| `parse_request_line`: added `ensures statuses { Err status → 400 ⊎ 505 }` | `parse_head`'s third `ensures` (Err ∈ {400, 431, 505}) could not be proved: a caller sees only contracts, and this callee promised nothing about its errors. The contract was missing; the code was already right. |
| `element_bytes` (private): added `ensures markup` | Without it no `Html::element`, `table`, `form` or `Node` builder could establish `IsMarkup`. |
| `Node::of` (private): added `requires { specs.IsMarkup bytes }` | **Design defect found by proving.** As drafted, `of` built an `Html` from arbitrary bytes, so the `IsMarkup` invariant could not hold. It was not exploitable, since `of` is private and every caller passed markup. Each caller now proves it. |
| `escape_text`, `escape_attribute`: added `ensures safe` | These state the injection property on the code, not just on the specs. |
| `split_path`: added `ensures segments` | `is_clean_path`'s functional contract needs to know what the spans are. |
| `parse_request_line`: `let mut spaces = 0` became `let mut spaces: usize = 0` | The untyped literal was inferred as `i32` (ℤ in clauses), so the drafted invariant `spaces ≤ 3` did not type-check. Behaviour is the same (it counts to 3 at most). |
| `specs/Lib.antt`: `data IsAttrs`/`IsMarkup` became `pub data` | Clauses in `lib.rt` could not name them ("private to `Rattle.cascabel_core.specs`"). The unproved build never resolved clauses, so this went unnoticed. |
| `specs/Lib.antt`: new `all_bytes`, `cut`, `slices`, `starts_slash` | Needed by the new lemmas and clauses. |
| `find_head_end`, `split_lines`, `split_urlencoded`: added functional `ensures` clauses | Previously all 3 had weak contracts (31 mutants survived in `tools/contracts/samples/mutate/core.md`). Re-running `tools/contracts/mutate.py` on those 3 functions killed all mutants with 0 survivors (95 mutants: 55 killed, 0 survived, 40 refused without a goal). **Superseded, do not quote these counts** ([why](../tools/contracts/samples/README.md#mutate-is-superseded)). |
| `Html`, `Attrs`, `Href`: added `impl Model` (`Value = List ℕ`), byte-level `ensures` on `Html::{empty, text, element, void_element, push}`, `Attrs::{new, set, flag, url}`, `element_bytes`, `tag_name`, `void_tag_name`, `attr_name`, `flag_name`, `url_attr_name`, and `#[total]` on `Html::as_bytes`, `Href::as_bytes`, `HeaderValue::as_bytes` | Required by `client/expr`'s `render` contract and `effect_json` totality (`client/expr/PROOF-STATUS.md` lines 81-89). |
| `core/CONTRACTS.lock` | Generated with `python3 tools/contracts/lock.py core` and verified with `--check` (139 items, 86 spec definitions, 9 constants/types). **M1–M7 contract additions** are intentionally left unlocked for Astra review before regenerating `core/CONTRACTS.lock`. |

## Drafted invariants that were wrong (too weak), fixed

- `find_head_end`: `⊤` left `i + 3` overflow open. It became `i ≤ length buffer`.
- `parse_request_line`: needed `i ≤ line.end`, `0 < spaces → first < i` and `spaces < 2 → second ≡ line.end`.
  A first try without the last one was false: grind printed a counterexample with `second = 0`.
- `parse_decimal`, `parse_u64`: needed the length bounds and `all_digits text ≡ all_digits rest` for the
  `None ↔` clause.
- `split_path`, `is_clean_path`, `path_part`, `impl-PathBuilder-from_static`: needed the functional parts
  (`slices … ++ segments_from … ≡ …`, `all_clean … ≡ all_clean (drop n …)`, `take end ++ path_part (drop end) ≡ …`,
  `free_of 63/35`).

## Planted bugs: each was refused

`bin/mutate.py` edits `src/lib.rt`, runs the whole-crate `.dev`, and restores the file. Every one of these exits 1:

| Mutation | Refused with |
|---|---|
| `push_text_escaped` does not escape `>` | `loop-b-preserved` open |
| `push_attribute_escaped` does not escape `"` | `loop-b-preserved` open |
| `split_lines` drops `i + 1 < len` | `in_bounds-bytes-2 : (loop-i.i + 1) < length bytes` |
| `percent_decode` checks `i + 1 < len` before reading `input[i+2]` | `in_bounds-input-3` |
| `find_head_end` loops while `i + 2 < len` | `in_bounds-buffer-4` |
| `is_header_value` lets LF through | `is_header_value-loop-b-preserved`. Also refused by the full `bazel build` (exit 1, "Checking the theorem of //core:cascabel_core failed"). |
| `match_path` catch-all ends at `len + 1` | grind fails in `match_path-returns-in-CatchAll` |
| `parse_head` allows 101 headers (`>` for `>=`) | answer `parse_head-loop-n-preserved` fails |
| `push_json_string` stops escaping `<` | `loop-b-preserved` open |
| `is_clean_segment` lets `\` through | `loop-b-preserved` open |
| `parse_u64` without the `digit > 5` guard | `overflow_add-value` |
| `QueryBuilder::push` uses `#` as separator | grind fails in the invariant answer |
| `push_segment` adds `?` for `/` | grind fails in the invariant answer |
| `element_bytes` writes `<.name>` for `</name>` | grind fails in `element_bytes-returns-clause-markup` |

Caveat: a hand-written answer cites fact names such as `known.as_slice-2`. A structural edit that
renames a step fails at that name, before any semantic check. Two early mutants did that and were
replaced by the name-preserving ones above.

## Open (not proved, nothing claimed)

- `fixed_body_length` is proved and self-checked, but **unwired** pending Astra integration into `server/src/http.rs`.
- `core/CONTRACTS.lock` intentionally predates M1–M7 contract strengthening pending Astra review.
- No theorem that every `&` in escaped output begins an entity, and none that the JSON output has no unescaped `"`.
- `parse_header_line` now has an exact functional contract (M1) matching `specs.parse_header_line` (which rejects control bytes other than tab and DEL), though a standalone CR/LF-freedom corollary is not stated separately.
- `span_equals` and `is_pattern_prefix` have no functional contract. Only safety and totality are proved for them.
- `match_path` does not claim that literals matched or which captures it returns. Only bounds and path cleanliness are claimed.
- The context marker `C` of `Node<C>` is a type-level discipline and is not in the invariant (as designed).

## Planted bugs of `core/planted.json`

`core/planted.json` holds 31 planted bugs in the HTTP functions: `parse_header_line`, `parse_request_line`,
`parse_head`, `find_head_end`, `find_head_end_from_offset`, `head_scan_overlap_start`, `fixed_body_length`,
`FixedLengthFold`, `push_header`, `header_name`, `is_valid_header_name`, `is_reserved_response_header`,
`decide_response_framing`, `push_decimal_u64` and `serialize_fixed_response`.

`tools/agent/check core --planted` first proves an unchanged copy of the crate, then builds a copy with each bug:
**31 of 31 refused**. In each of these builds every error is a goal, or a step of a proof, that the checker could
not prove. None is about a missing name or a type that does not fit: such an error would say that a proof's text no
longer fits the code, and nothing about the contract.

For nine entries `refused_by` names the obligation that has to fail, and the tool counts no other. Eight of them
once failed on proof text as well, or only on it, and one on a limit of the tactic:

| Planted bug | What fails |
|---|---|
| `parse_header_line` disables trailing OWS trim | `last-kept`: when the trim loop stops, the last byte kept is no space or tab (both proofs that need it) |
| `parse_header_line` allows LF in header value | `b-ok`: a byte that the loop passes may stand in a header value (it fails at 10) |
| `parse_request_line` allows DEL in request target | `b-ok`: a byte that the loop passes may stand in a target (it fails at 127) |
| `parse_head` allows 101 headers | `room`: fewer than 100 headers are held when the next header line is parsed (it fails at 100) |
| `parse_head` rejects MAX_HEAD_BYTES exact | the goal of clause `exact` at the early return of 431 |
| `find_head_end` skips odd offsets | the second half of the loop invariant after the step: the scan from the new `i` finds what the scan of the whole buffer finds |
| `find_head_end_from_offset` checks buffer.len() > limit before scanning | the goal of clause `exact` at the early return of `TooLarge` |
| `serialize_fixed_response` omits final CRLF blank line | `line-eq`: the push after the length header adds `Connection: close`, CRLF, CRLF |
| `serialize_fixed_response` emits body unconditionally | the premise of `answer`: what is returned is the head, then the body only if `emit_body` holds |

To keep it so, the steps that a planted bug has to break let `grind` read the branch conditions from the facts in
scope, not by their generated names, which change with the conditions. Two early returns have no answer of their own
for the same reason: the default tactic proves them by `parse_request_line-bad-target` and `parse_head-too-many`.
A proof elsewhere may still cite a generated name, so a new planted bug has to be read for the reason of its refusal.

## Files

- `proofs/Lib.antt`: the default tactic (`auto` plus list rules and lemmas), and every hand answer
  (goal proofs for loop preservation, `returns` clauses, ghost invariants, and M1–M7 hooks).
- `proofs/Invariants.antt`: the loop invariants and measures.
- `proofs/Http.antt`: M1–M5 exact functional proofs for `is_token_span`, `parse_header_line`, `span_equals_ignore_case`, `parse_request_line`, `split_lines` spans, `parse_head`, and `fixed_body_length`.
- `proofs/Incremental.antt`: M4 incremental head scanning (`find_head_end` earliest/none/suffix-stable/prefix-complete) and model-level bounded framing / partition-independence theorems (`frame_chunks-partition-independent`, pipelined witness).
- `proofs/Responses.antt`: M7 response header serialization, `HeaderNameValid`, CR/LF injection freedom, `serialize_headers-lines`, and `push_header-roundtrip` / `push_header-roundtrip-trimmed` theorems.
- `proofs/Safety.antt`: escaping safety, `decode-encode`, `json_escape-script_safe`.
- `proofs/Numbers.antt`, `Decoding.antt`, `Spans.antt`, `Markup.antt`, `Paths.antt`, `Links.antt`: lemmas by induction.
- `core/planted.json`: 31 planted bugs in the HTTP functions.
- Logs of every run: `$CASCABEL_SCRATCH/proofs/cascabel-core/logs/` (`d*.log` trials, `build-final*.log`, `build-mutant.log`).
