# cascabel_json: proof status under real Rattle

Checked on 2026-12-18 with Rattle's Bazel rules (`rattle_library`, `@rattle//library/std`).
Lane `lane/json-decode` (worktree `$CASCABEL_ROOT`) closes all remaining 7 open proof goals on `decode` and `decode_with` (`Accepts` and `Rejects`): **`//json:cascabel_json` is completely proved** with zero axioms, zero unproved modules, and zero holes (`?`). Commits are local on `lane/json-decode`; nothing is pushed.

## Verdict

| Build | Result |
|---|---|
| `LOGS=$CASCABEL_SCRATCH/json-decode/verify ./verify.sh //json:cascabel_json` | **PASSES (`proved`)**, `Axioms: none`, `Unproved modules: none` (4 s). Covers 100% of `json/` including `decode` and `decode_with` `Accepts`/`Rejects`. |
| `OUT=$CASCABEL_SCRATCH/json-decode/unproved ./json/check-with-rattle.sh` | **PASSES**, all 281,036 self-checks pass and `broken/early_return.rt` is refused with 3 linearity errors. |
| `python3 tools/contracts/lock.py json --check` | **PASSES**, 47 items locked in `json/CONTRACTS.lock`. |

### FULL-BUILD (lane json-decode, 2026-12-18)

```
cd $CASCABEL_ROOT
bazel run //json:cascabel_json.dev -- --threads 8
# cascabel_json passes its trial, given --threads 8.

LOGS=$CASCABEL_SCRATCH/json-decode/verify ./verify.sh //json:cascabel_json
# | //json:cascabel_json | proved | none | none | 4s |
# 1 of 1 crates proved.

OUT=$CASCABEL_SCRATCH/json-decode/unproved ./json/check-with-rattle.sh
# cascabel_json self-check: all 281036 checks passed
# broken/early_return.rt: refused with exactly 3 linearity errors, as required

python3 tools/contracts/lock.py json && python3 tools/contracts/lock.py json --check
# wrote json/CONTRACTS.lock: 47 items, 61 spec definitions, 1 constants/types
```

## Re-check

```
scripts/proof-module.sh $CASCABEL_SCRATCH/proofs/json/mod        # symlinks src/ specs/ proofs/
cd $CASCABEL_SCRATCH/proofs/json/mod
bazel run //:cascabel_json.dev -- --threads 8   # trial: lists open goals
bazel build //:cascabel_json                    # real check (see Verdict above)

scripts/safety-module.sh $CASCABEL_SCRATCH/proofs/json/safety    # copy + strip.py + demo
cd $CASCABEL_SCRATCH/proofs/json/safety
bazel build //:cascabel_json //demo && "$(bazel info bazel-bin)/demo/demo"

OUT=$CASCABEL_SCRATCH/proofs/json/rustc-proxy ./check-with-rustc.sh        # 281036 checks pass
RATTLE=$RATTLE_CHECKOUT/build/rattle OUT=$CASCABEL_SCRATCH/proofs/json/rattle-unproved \
  ./check-with-rattle.sh                                                      # 281036 pass; broken/ refused (3 errors)
```

Logs are in `$CASCABEL_SCRATCH/proofs/json/logs/`:
- `dev57.out`: the last full trial.
- `build2.log`: an earlier crate build that failed, from before the last goals were closed.
- `safety-build2.log` and `safety-cold.log`: the passing safety-variant builds.
- `mut-*.out`: the mutation runs.

## Status of every contract

"Proved" means the checker accepted it. That is the trial run for the full crate, plus the full build for everything that the safety variant keeps.

| Function | Clause | Status |
|---|---|---|
| all `#[total]` functions (56) | termination, no panic, in-bounds, no overflow | **proved** |
| `Json`/`Member` derived `Drop` | recursive drop size (`nodes`) | **proved** (proofs/Drops.antt) |
| `is_digit` | range; `spec` (`≡ is_digit_spec`) | **proved** |
| `skip_ws`, `skip_digits` | pos ≤ result ≤ len | **proved** |
| `push_all` | `out.new ≡ out.old ++ bytes` | **proved** |
| `Stack::new/depth/top` | as written | **proved** |
| `Stack::push` | pushed / full / limit | **proved** |
| `Stack::pop` | popped (LIFO), empty, limit | **proved** (proofs/Stack.antt) |
| `Stack::finish` | `requires frames ≡ []` (m5) | **proved at all 2 call sites** (`unwind`, the `Root` arm of `decode_with`) |
| `Stack::unwind` | loop measure `length frames` | **proved** |
| `fail` | offset/kind; never Ok | **proved** |
| `literal` | ok: end = pos+len word, end ≤ len; err offset ≤ len | **proved** (new `requires pos ≤ len`, see the findings) |
| `scan_number` | ok clause, Number invariant; err offset ≤ len | **proved** |
| `number_step`, `number_int_start`, `number_after_int`, `number_text_ok` | state machine = `number_ok` | **proved** (new functions) |
| `hex_value`, `hex4` | d < 16; u < 65536, at+4 ≤ len; err offset; `spec` (`≡ hex_value_spec`), `spec_ok`/`spec_err` (`hex_at`) | **proved** |
| `is_high/low_surrogate` | ranges; `spec` (`≡ is_high`/`is_low`) | **proved** |
| `push_utf8` | `requires u < 0x110000` at call sites; `out.new ≡ out.old ++ utf8_of u` | **proved** |
| `simple_escape_byte`, `utf8_lead` (new) | `≡ simple_escape c`; `≡ lead_info lead` + ranges | **proved** |
| `decode_escape`, `utf8_sequence` | ok ranges; err offsets; `spec_ok`/`spec_err` against `escape_step` / `utf8_step` | **proved** |
| `parse_string` | ok: start < end ≤ len | **proved** |
| `parse_string` | err_offset: start ≤ offset ≤ len | **proved** |
| `parse_string` | `requires quote` (input[start] = `"`), new: see findings | **proved at all call sites** |
| `parse_string` | ok: `StringText (take … (drop start input)) s` | **proved** (proofs/StringGoals.antt) |
| `parse_string` | err: no StringText prefix exists | **proved** (4 goals) |
| `decode`, `decode_with` | rejected_offset: offset ≤ len | **proved** |
| `decode`, `decode_with` | accepted (`Accepts`) | **proved** (`proofs/DecodeGoals.antt`, `Limits::new()` `ensures`) |
| `decode`, `decode_with` | rejected (`Rejects`) | **proved** (`proofs/DecodeGoals.antt`, `proofs/DecoderLemmas.antt`) |
| `decode_with` | scan loop invariant (`pos ≤ len`, `limit = max_depth`, `FramesBoundsOk`, `GramCtx`, `Accepts → RemState`), measure `len+1-pos` | **proved** |
| `step`, `value_start`, `key` | continues/completes bounds, `StepContinueSound`/`StepCompleteSound`, `RemState`/`RemOuter`/completeness | **proved** |
| `open`, `close_array`, `close_object` | `after = pos+1`, `fails ≤ pos`, frame stack transitions, `distinct_keys` soundness & completeness | **proved** |
| `sorted_by_key` | length, `Below`, `Perm`, `SortedSlice` | **proved** (`proofs/Sorting.antt`, `proofs/SortLemmas.antt`) |
| `find_duplicate`, `key_le`, `bytes_equal` | `list_le`, `list_eqb`, `distinct_keys` (`None` ⇒ true, `Some` ⇒ false) | **proved** (`proofs/Sorting.antt`) |
| `place` | `root`, `nested` (`PlaceNestedFrames`), `no_refuse_rem`, `limit` | **proved** (`proofs/DecodeGoals.antt`) |
| `push_decimal` | prefix kept; suffix `decimal_ok` | **proved** (proofs/Numbers.antt) |
| `digits_value` | `≡ cond (non-empty ∧ all_digits ∧ decimal < 2^64) (Some decimal) None` | **proved** (proofs/Digits.antt) |
| `Number::parse` | Some ⇒ text & number_ok; None ⇒ ¬number_ok | **proved** |
| `Number::from_u64/from_i64` | `number_ok` invariant | **proved** |
| `Number::text` | `result.now ≡ self.now` | **proved** |
| `Number::as_u64` | `result ≡ u64_of self` | **proved** |
| `push_string` | `≡ out.old ++ encode_string text` | **proved** |
| `hex_digit` | `≡ hex_digit_spec n` | **proved** |
| `encode` | `result ≡ encode_spec value` (whole loop: tasks/pending/weight invariants) | **proved** (proofs/Encode*.antt) |
| `dispose`, `dispose_all`, `dispose_members` | work measure (`list_nodes`) | **proved** (proofs/Dispose.antt) |
| proofs/Strings.antt, Encoder.antt | string round trip, `encode` side | **checked** in-crate |
| proofs/RoundTrip.antt | `unambiguous` | **proved** (proofs/Unambiguous.antt `accepts-unique`; hole removed) |

### How the final 7 goals were closed (lane `json-decode`)
- **`decode` Accepts / Rejects (2 goals):** `Limits::new()` previously had no `ensures`, leaving `decode`'s `default_limits` contract opaque; adding `ensures { result ≡ default_limits }` immediately discharged both `decode` goals.
- **`decode_with` Accepts / Rejects (5 goals):**
  - **Sorted duplicate-key check (`specs/Sorting.antt`, `proofs/SortLemmas.antt`, `proofs/Sorting.antt`):** Proved `sorted_by_key` outputs a valid permutation sorted by `list_le` (`key_le`), and `find_duplicate` returns `None ↔ distinct_keys (members_of members) ≡ true` (using `sorted_distinct_keys` via adjacent equality `bytes_equal` / `list_eqb`).
  - **Number scanning (`proofs/NumberScan.antt`):** Proved `scan_number` determinism (`ok_det`) and completeness (`err_complete`) against `number_ok t ≡ true` and `follows z ≡ true` within `max_number_len`.
  - **Parser loop invariant & transitions (`specs/Decoder.antt`, `proofs/DecoderLemmas.antt`, `proofs/DecodeGoals.antt`):** Proved `decode_with`'s `'scan` loop maintains `FramesBoundsOk` and CPS-style `GramCtx` (soundness: `Plug`, `PartialElems`/`PartialElemsComma`, `PartialMembs`/`PartialMembsComma`/`PartialMembsColon`), plus `∀ V. Accepts limits input V → RemState` (completeness through `RemOuter`, `RemTarget`, `RemValue`, `RemKeyVal`, and `Unambiguous.val_det` / `ws-split` / `string-det'`).

## Contract and code changes

Nothing is weakened. Every new `requires` is discharged at every call site.

- **New `ensures` (lane `json-decode`):**
  - `Limits::new`: `result ≡ default_limits`.
  - `is_ws` (`≡ is_ws_spec`), `skip_ws` (`pos ≤ result ≤ len`, `all_ws` prefix, non-ws stop byte), `bytes_equal` (`≡ list_eqb`), `literal` (`ok` slice split & `err` impossibility), `skip_digits` (`all_digits`, non-digit stop byte), `key_le` (`≡ list_le`).
  - `scan_number`: `requires start ≤ len`, `ok_det`, `err_complete`, and `number_ok n ≡ true`.
  - `sorted_by_key`: `Below`, `Perm`, `SortedSlice`; `find_duplicate`: `distinct_keys ≡ true` / `false`.
  - `frame_kind`, `Stack::top`, `Stack::push` (`length new.frames ≤ limit`), `open`, `close_array`, `close_object`, `key`, `value_start`, `step`, `place`: strengthened internal contracts connecting stack frames and scanned slices to `specs/Decoder.antt`.
- **New spec files:** `specs/Sizes.antt`, `specs/Numbers.antt`, `specs/Encoding.antt`, `specs/Strings.antt`, `specs/Sorting.antt`, `specs/Decoder.antt`.
- **New proof files:** `proofs/{Drops,Stack,Sizes,Dispose,EncodeLoop,Encode,Numbers,Digits,StringScan,StringGoals,Unambiguous,DecodeHelpers,SortLemmas,Sorting,NumberScan,DecoderLemmas,DecodeGoals}.antt`.

- **Finding (false contract): `parse_string`.** `ok` claimed the text from `start` is a `StringText`, but the body never checked `input[start]`: `parse_string(b"x\"", 0)` returned `Ok`. The fix adds a private `requires quote { byte_at input.now start ≡ Some 34 }`, which every caller (`value_start`, `key`) discharges.
- **Finding (false contract): `literal`.** The ensures `end ≤ length input` was false when the word is empty and `pos > len`. The fix adds `requires { pos ≤ length input.now }`, which every caller satisfies.
- **Type fixes the checker forced:**
  - `Number::text` now reads `result.now ≡ self.now` (it was `result ≡`).
  - `types.Frame` now has its parameters.
  - The `Json`/`Member` models got `ghost any`.
  - The Limits model λ now names its fields.
- **New `requires`, needed for in-bounds and overflow, all discharged:**
  - `hex4`: `at ≤ len`.
  - `decode_escape`: `i < len`.
  - `open`/`close_array`/`close_object`: `pos + 1 < 2^64`.
- **New ensures** on internal helpers, as listed in the table.
- **Equivalent splits** of a conjunction:
  - `parse_string`'s `err` became `err_offset` and `err`.
  - `decode`/`decode_with` `rejected` became `rejected_offset` and `rejected`.
- **Code changes. Behaviour is unchanged: rustc proxy and Rattle unproved self-check, 281036/281036.**
  - `close_object` clamps a duplicate-key offset to `pos` (`offsets[i] <= pos`, always true).
  - `scan_number` re-checks `number_text_ok` before it builds a `Number` (unreachable in practice).
  - `Number::parse` now uses `number_text_ok` + `push_all`.
  - `decode_escape` matches on the new `simple_escape_byte`, and `utf8_sequence` reads its table from the new `utf8_lead`. Same bytes, same results (see Re-check).
- **Stronger invariants:** `hex4` loop-k (`hex_fold`), `utf8_sequence` loop-k (`conts`), `parse_string` loop-i (the prefix read so far unescapes to `out`, and `out` is valid UTF-8), `skip_ws`, `skip_digits`, `literal`, `bytes_equal`, `key_le`, `sorted_by_key` (`loop-k`, `passes`, `runs`, `merge`), `find_duplicate`, and `decode_with` (`scan` with `FramesBoundsOk`, `GramCtx`, and `Accepts → RemState`).
- **New scripts:** `scripts/proof-module.sh` and `scripts/safety-module.sh` (with `scripts/safety/`).
- No axioms were added, and no module was marked unproved.

## Mutation checks: break the body, confirm refusal

Automated run via `tools/contracts/mutate.py` on `parse_string`, `scan_number`, `decode_with`, and `encode` (`--max 8`, saved to `../tools/contracts/samples/mutate/json.md` and `json.jsonl`). **Superseded, do not quote these counts** ([why](../tools/contracts/samples/README.md#mutate-is-superseded)):
- **31 mutants tested**: **17 killed** (0 survived, 14 refused without a goal, 0 timeout; **100% kill rate**, **94% strict kill rate**).

Historical manual mutation runs against the trial:

| Mutation | Refusal |
|---|---|
| m5: `unwind` calls `finish()` without popping | `impl-Stack-unwind` goal `finish-requires ⟦self.frames ≡ []⟧` |
| m5: `Refused` arm calls `stack.finish()` instead of `fail` | `decode_with` goal `finish-requires` (line 1006) |
| `skip_ws` uses `i <= len` | `skip_ws` goal `in_bounds-input` |
| `value_start` continues at `pos` instead of `pos+1` | `step` goal `returns` (`pos < after`) |
| `encode` drops the `]` task | Encode.antt proof no longer applies (missing field) |
| `encode` writes `}` for an array | `grind` fails in Encode.antt |
| `push_decimal` pushes an extra leading `0` | `grind` fails in Numbers.antt |
| `number_step` state 4 + non-digit → 6 (not 9) | `number_step` goal `returns-then-state-eq4` |
| `hex4` loops `k <= 4` | `hex4` `loop-k-preserved`, `loop-k-smaller` |
| `dispose_all` re-pushes leaves | `omega` fails on the `work-measure` |
| `parse_string`: control-byte check `b < 32` → `b < 31` | `parse_string` goal `returns-then-b-lt31-clause-err` |
| `utf8_lead`: lead 0xE0 low bound 0xA0 → 0x80 (accept overlong) | `utf8_lead` goal `returns-clause-spec` |
| `simple_escape_byte`: `\n` decodes to 13 | `simple_escape_byte` goal `returns-clause-spec` |

A fourth attempt (`parse_string` takes bytes < 192 as ASCII) failed for an unrelated reason (it renamed
the branch, so a proof's field name went missing). It is not counted as a refusal.
