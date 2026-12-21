# Proof status of the Unicode adapter

The four parts below are kept apart on purpose:

- (a) the plain-Rattle crate `//unicode/proved:unicode_bounds` with checked AnTT proofs;
- (b) what the generated tables are assumed to be;
- (c) the Rust-dialect code that no theorem covers;
- (d) the behavioural tests, bridge comparisons, and live bypass controls.

**Explicit non-claims.** NO whole-adapter or whole-library verdict is
claimed, and NO end-to-end proof of the NFC, NFKC, NFD, NFKD, caseless,
grapheme, or word Rust-dialect adapters is claimed. `collect_grapheme_boundaries`
and `collect_word_boundaries` take pre-decoded `(vals, lens)` tied to `bytes`
via preconditions `ValidUtf8ScalarStarts`, `valid_scalar_lens`, and
`sum_list lens ≡ length bytes`; UTF-8 decoding in `src/grapheme.rs` and
`src/word.rs` uses Rust's `str::chars().next()`, and `state_at` backward scans
and table lookups (`grapheme.txt` / `word.txt`) remain unproved. There is NO
locale tailoring, NO security/confusable/spoof-detection claim, and NO blanket
certification. Agreement in differential bridge tests is NOT proof transfer.

**Licenses.** The adapter and generated tables are licensed under
`(MIT OR Apache-2.0) AND Unicode-3.0` (`unicode/LICENSE-UNICODE`, Unicode
License v3, must accompany distributed tables and builds). The plain-Rattle
helper crate `unicode/proved/` holds no Unicode tables and is licensed under
`MIT OR Apache-2.0`.

Run logs from private development environments are not committed; reproduce
current results with `python3 -I unicode/qualify.py proof`,
`python3 -I unicode/tests/qualify_fixed.py unicode`,
`python3 -I unicode/tests/planted.py --qualify OUT`, and
`bash unicode/check-with-rattle.sh`.

## Current proof crate summary (`//unicode/proved:unicode_bounds`)

- **Items and functions:** 2 `pub struct` (`GraphemeCursor`, `WordCursor`),
  60 `pub fn`, and 2 private `fn` (`continues`, `word_lookahead_from`), with all
  62 functions marked `#[total]` plain-Rattle functions in
  `unicode/proved/src/lib.rt`, depending only on `@rattle//library/std`, with
  zero Unicode tables.
- **Proof modules:** 15 modules in `unicode/proved/proofs/`: 10 declarative
  proof modules (`Conjunct.antt`, `Pictographic.antt`, `Regional.antt`,
  `Grapheme.antt`, `GraphemeCursor.antt`, `Word.antt`, `WordCursor.antt`,
  `Lookup.antt`, `Bounds.antt`, `Normalize.antt`), plus `Lib.antt`,
  `Lemmas.antt`, `Cursor.antt`, `Invariants.antt`, and `Answers.antt`
  (re-exported by `Lib.antt`).
- **Strict proof verdict:** `VERIFY_STRICT=1 ./verify.sh //unicode/proved:unicode_bounds`
  reports proved with **zero axioms, zero holes, and zero unproved modules**.
- **False variants:** 90 named false variants in `unicode/qualify.py`
  (`FALSE_VARIANTS`), including both code/spec-step mutations and
  declarative-spec-only mutations, each verified to fail at its exact intended
  obligation or lemma (including the renamed P4 variants
  `witness_floor_hit_last_wrong`, `spec_utf8_len_2byte_short`,
  `compose_can_try_tightened_both`, and `spec_sorted_non_dec_reversed`).
- **Live bypass controls:** 3 opt-in linked-build controls in
  `unicode/tests/planted.py` totaling **24 plants** verify that linked builds
  actually execute `unicode_bounds` rather than falling back to standalone
  copies: `--lib-linked-control` (6 plants), `--grapheme-linked-control`
  (10 plants, including 2 `text_lengths`-only cursor controls), and
  `--word-linked-control` (8 plants).

## Status of each helper and production function

The statuses, kept apart on purpose:

| Status | Meaning |
| --- | --- |
| PROVED | a verified build (`bazel build //unicode/proved:unicode_bounds`, then `VERIFY_STRICT=1 ./verify.sh`) checked the function's contract and lemmas |
| LINKED | an opt-in unproved build (`--feature CRATE/unicode_bounds`) of production code calls the PROVED function in place of its standalone copy; the calling `.rs` code is still unproved, and no verdict covers that build |
| COMPARED | only a differential bridge test compares a standalone copy with a PROVED function; agreement is NOT proof transfer |
| UNPROVED | no theorem and no proved counterpart; behavioural tests only |
| UNUSED | no production code calls it directly (reference or standalone helper only) |

### 1. PROVED & LINKED (opt-in `unicode_bounds` feature)

Note: `is_utf8_continuation`, `scalar_start`, and `next_scalar_boundary` are
linked by both `src/grapheme.rs` and `src/word.rs`.

| Function (`unicode_bounds`) | Linked in | Proof module(s) | Notes |
| --- | --- | --- | --- |
| `ascii_digit_value_of_scalar` | `src/lib.rs` | `Lemmas.antt` | called by `ascii_decimal_digit_value` |
| `digit_in_run` | `src/lib.rs` | `Lemmas.antt` | called by `decimal_digit_value` |
| `fits` | `src/lib.rs` | `Lemmas.antt`, `Bounds.antt` | overflow-free budget check |
| `floor_record_start` | `src/lib.rs` | `Lookup.antt` | called by `floor`; calls `lex_le_at` transitively |
| `lex_le_at` | `src/lib.rs` (transitive) | `Lookup.antt` | called transitively by `floor_record_start` |
| `in_inclusive_range` | `src/lib.rs` (`nfkc_casefold`) | `Lookup.antt` | called under feature `nfkc_casefold` |
| `decomposed_fits_output_limit` | `src/lib.rs` | `Bounds.antt` | early output-limit refusal bound |
| `bounded_add` | `src/lib.rs` | `Bounds.antt` | overflow-free checked budget addition |
| `bounded_emit_bytes` | `src/lib.rs` | `Bounds.antt` | bounded slice append |
| `utf8_scalar_len` | `src/lib.rs` | `Bounds.antt` | scalar UTF-8 encoded byte length (1..4) |
| `compose_can_try` | `src/lib.rs` | `Normalize.antt` | UAX #15 D115 blocking check |
| `compose_next_last` | `src/lib.rs` | `Normalize.antt` | UAX #15 D115 `last_ccc` update |
| `hangul_compose` | `src/lib.rs` | `Normalize.antt` | Hangul LV / LVT composition |
| `hangul_decomposed_len` | `src/lib.rs` | `Normalize.antt` | Hangul decomposed scalar count (2 or 3) |
| `hangul_decompose` | `src/lib.rs` | `Normalize.antt` | Hangul syllable decomposition roundtrip |
| `is_utf8_continuation` | `src/grapheme.rs` (direct), `src/word.rs` (transitive) | `Lemmas.antt`, `Cursor.antt` | called directly by `previous_scalar_boundary` in `src/grapheme.rs`; called transitively via `scalar_start` / `next_scalar_boundary` and exposed in `test_bridge` in `src/word.rs` |
| `scalar_start` | `src/grapheme.rs`, `src/word.rs` | `Cursor.antt`, `Answers.antt` | backward UTF-8 scalar boundary (≤ 4 bytes) |
| `next_scalar_boundary` | `src/grapheme.rs`, `src/word.rs` | `Cursor.antt` | forward UTF-8 scalar boundary |
| `pair_joins` | `src/grapheme.rs` | `Lemmas.antt`, `Grapheme.antt` | GB3–GB9b pair rules |
| `conjunct_step` | `src/grapheme.rs` | `Conjunct.antt` | GB9c state transition |
| `conjunct_joins` | `src/grapheme.rs` | `Conjunct.antt` | GB9c join decision |
| `pictographic_step` | `src/grapheme.rs` | `Pictographic.antt` | GB11 state transition |
| `pictographic_joins` | `src/grapheme.rs` | `Pictographic.antt` | GB11 join decision |
| `regional_step` | `src/grapheme.rs` | `Regional.antt` | GB12–GB13 Regional_Indicator parity step |
| `regional_joins` | `src/grapheme.rs` | `Regional.antt` | GB12–GB13 join decision |
| `grapheme_joins` | `src/grapheme.rs` | `Grapheme.antt` | ordered GB3–GB999 decision |
| `GraphemeCursor` (struct) | `src/grapheme.rs` | `GraphemeCursor.antt` | composed cursor state stored by `GraphemeBoundaries<'a>` under `unicode_bounds` |
| `grapheme_cursor_new` | `src/grapheme.rs` | `GraphemeCursor.antt` | initialize `GraphemeCursor` at offset 0 |
| `grapheme_cursor_from` | `src/grapheme.rs` | `GraphemeCursor.antt` | initialize `GraphemeCursor` from reconstructed state |
| `grapheme_cursor_start_step` | `src/grapheme.rs` | `GraphemeCursor.antt` | GB1 start-of-text step emitting 0 and advancing past first scalar |
| `grapheme_cursor_feed` | `src/grapheme.rs` | `GraphemeCursor.antt` | feed next scalar, update state, emit interior boundary if break |
| `grapheme_cursor_eof` | `src/grapheme.rs` | `GraphemeCursor.antt` | GB2 end-of-text step emitting `text_len` |
| `word_is_ignorable` | `src/word.rs` | `Word.antt` | WB4 Extend/Format/ZWJ predicate |
| `word_is_hard` | `src/word.rs` (transitive) | `Word.antt` | WB4 hard-break predicate (called via `word_advance_*`, exposed in `test_bridge`) |
| `word_advance_left` | `src/word.rs` | `Word.antt` | WB4 `left` state update |
| `word_advance_left2` | `src/word.rs` | `Word.antt` | WB4 `left2` state update |
| `word_advance_odd_ri` | `src/word.rs` | `Word.antt` | WB15–WB16 RI parity update |
| `word_breaks_locally` | `src/word.rs` | `Word.antt` | local WB3/WB3a/WB3b/WB3c/WB4 decision |
| `word_needs_lookahead` | `src/word.rs` | `Word.antt` | lazy one-item lookahead guard |
| `word_breaks_context` | `src/word.rs` | `Word.antt` | contextual WB5–WB999 decision |
| `WordCursor` (struct) | `src/word.rs` | `WordCursor.antt` | composed cursor state stored by `WordBoundaries<'a>` under `unicode_bounds` |
| `word_cursor_new` | `src/word.rs` | `WordCursor.antt` | initialize `WordCursor` at offset 0 |
| `word_cursor_from` | `src/word.rs` | `WordCursor.antt` | initialize `WordCursor` from reconstructed state |
| `word_cursor_start_step` | `src/word.rs` | `WordCursor.antt` | WB1 start-of-text step emitting 0 and advancing past first scalar |
| `word_cursor_needs_lookahead` | `src/word.rs` | `WordCursor.antt` | lazy lookahead guard over cursor state |
| `word_cursor_feed` | `src/word.rs` | `WordCursor.antt` | feed next scalar + lookahead item, update state, emit interior boundary if break |
| `word_cursor_eof` | `src/word.rs` | `WordCursor.antt` | WB2 end-of-text step emitting `text_len` |

Summary of linked imports:
- `src/lib.rs`: **14 items imported** (13 called unconditionally under
  `unicode_bounds`, plus `in_inclusive_range` under `nfkc_casefold`; `lex_le_at`
  called transitively by `floor_record_start`).
- `src/grapheme.rs`: **17 items imported** (16 functions + `GraphemeCursor`).
- `src/word.rs`: **18 items imported** (17 functions + `WordCursor`;
  `is_utf8_continuation` and `word_is_hard` called transitively via
  `scalar_start` / `next_scalar_boundary` / `word_advance_*`, and exposed in
  `test_bridge`).
- Across those three crates: **46 unique `pub` items imported** (44 `pub fn` +
  2 `pub struct`; `is_utf8_continuation`, `scalar_start`, and
  `next_scalar_boundary` are shared by `grapheme.rs` and `word.rs`), plus 1
  transitive `pub fn` (`lex_le_at`).

### 2. PROVED & UNUSED by production directly

| Function (`unicode_bounds`) | Proof module(s) | Role |
| --- | --- | --- |
| `ascii_digit_value` | `Lemmas.antt` | byte-valued ASCII digit check; compared by `tests/main.rs` on all 256 bytes |
| `record_start` | `Lemmas.antt` | fixed-width record offset bound; no direct production counterpart |
| `is_control_code` | `Grapheme.antt` | CR/LF/Control predicate used in specs and grapheme proofs |
| `expansion_within_bound` | `Bounds.antt` | `MAX_SCALARS_PER_INPUT_BYTE` (6) expansion check |
| `bounded_sum_lens` | `Bounds.antt`, `Answers.antt` | checked slice-length summation |
| `conjunct_joins_after` | `Conjunct.antt`, `Answers.antt` | sequence-level GB9c theorem & `tests/grapheme_bridge.rs` reference |
| `pictographic_joins_after` | `Pictographic.antt`, `Answers.antt` | sequence-level GB11 theorem & `tests/grapheme_bridge.rs` reference |
| `regional_joins_after` | `Regional.antt`, `Answers.antt` | sequence-level GB12–GB13 theorem & `tests/grapheme_bridge.rs` reference |
| `grapheme_joins_after` | `Grapheme.antt`, `Answers.antt` | sequence-level ordered GB3–GB999 theorem & `tests/grapheme_bridge.rs` reference |
| `first_grapheme_break_offset` | `Cursor.antt`, `Answers.antt` | sequence-level grapheme cursor offset theorem & reference |
| `collect_grapheme_boundaries` | `GraphemeCursor.antt`, `Answers.antt` | whole-text collector driving `GraphemeCursor`; `tests/grapheme_bridge.rs` reference |
| `word_lookahead` | `Word.antt`, `Answers.antt` | sequence-level WB4 lookahead theorem & `tests/word_bridge.rs` reference |
| `word_ri_joins_after` | `Word.antt`, `Answers.antt` | sequence-level WB15–WB16 theorem & `tests/word_bridge.rs` reference |
| `first_word_break_offset` | `Cursor.antt`, `Word.antt`, `Answers.antt` | sequence-level word cursor offset theorem & `tests/word_bridge.rs` reference |
| `collect_word_boundaries` | `WordCursor.antt`, `Answers.antt` | whole-text collector driving `WordCursor`; `tests/word_bridge.rs` reference |
| `continues` (private) | `Cursor.antt`, `Answers.antt` | internal helper for `scalar_start` / `next_scalar_boundary` |
| `word_lookahead_from` (private) | `Word.antt`, `Answers.antt` | internal loop helper for `word_lookahead` and `collect_word_boundaries` |

(Partition: 44 directly imported `pub fn` + 1 transitive `pub fn` (`lex_le_at`)
+ 15 unused-by-production `pub fn` = 60 `pub fn`, plus 2 linked `pub struct`
(`GraphemeCursor`, `WordCursor`) = 62 `pub` items; 60 `pub fn` + 2 private `fn`
= 62 `#[total]` functions in `unicode/proved/src/lib.rt`.)

### 3. COMPARED (default standalone fallback copies)

By default (without feature `unicode_bounds`), `src/lib.rs`, `src/grapheme.rs`,
and `src/word.rs` run standalone unproved copies of their respective linked
helpers so single-file consumer builds stay unchanged. Differential bridge tests
compare those copies with `unicode_bounds` and with the sequence-level
reference functions:

- `tests/bridge.rs` (adapter standalone copies vs `unicode_bounds`);
- `tests/grapheme_bridge.rs` (grapheme copies: 132,096 + ≥67,600 comparisons,
  all 262,144 `(state, value)` combinations of `advance` and `joins`, and
  ≥200,000 pseudo-random texts against `*_joins_after` and
  `collect_grapheme_boundaries`);
- `tests/word_bridge.rs` (word copies: 372,676 comparisons and ≥50,000
  pseudo-random texts against `word_lookahead`, `word_ri_joins_after`,
  `first_word_break_offset`, and `collect_word_boundaries`).

Each bridge refuses to run on a `unicode_bounds`-linked build. Agreement in a
bridge test is NOT proof transfer.

### 4. UNPROVED

| Component | Where | What backs it |
| --- | --- | --- |
| Calling `.rs` adapter, scanner, and cursor orchestration (`nfc`, `nfd`, `nfkc`, `nfkd`, `bounded`, `bounded_utf8`, `decimal_digit_value`, `ascii_decimal_digit_value`, `floor`, `joins`, `advance`, `start_state`, `grapheme_boundaries_from`, `word_boundaries_from`, iterators) | `src/lib.rs`, `src/grapheme.rs`, `src/word.rs` | behavioural tests (d), bridge comparisons, and live bypass controls |
| Backward state reconstruction `state_at` | `src/grapheme.rs`, `src/word.rs` | behavioural tests (d) and planted bugs |
| Non-Hangul composition tables and lookup (`compose`, `pairs.txt`), canonical sorting loop | `src/lib.rs` | behavioural tests (d) against CPython and `NormalizationTest.txt` |
| Case folding tables (`fold.txt`), `nfkc_cf` tables, and caseless orchestration (D144–D147) | `src/lib.rs` | behavioural tests (d) against CPython, `CaseFolding.txt`, and `DerivedNormalizationProps.txt` |
| UTF-8 validity assumptions on `&str` inputs | all Rust-dialect crates | Rust/Rattle `&str` contract, not proved here |
| Table generation Python scripts (`generate*.py`), `version_diff.py`, `migration_report.py`, and `tests/migration_probe.rs` | `unicode/` | pinned SHA-256 manifests, cross-checks, unit tests, and planted bugs |

With feature `unicode_bounds`, the adapter, grapheme, and word builds execute
the proved `unicode_bounds` functions in place of their standalone copies.
Those linked builds are still unproved builds: no theorem covers the calling
`.rs` code or end-to-end equivalence with the Unicode Standard.

## (a) Source proof: `//unicode/proved:unicode_bounds`

`proved/` is a plain-Rattle crate with contracts. Its parts are `src/lib.rt`,
the specs in `specs/Lib.antt`, and the **15 proof modules** `proofs/Lib.antt`,
`proofs/Lemmas.antt`, `proofs/Conjunct.antt`, `proofs/Pictographic.antt`,
`proofs/Regional.antt`, `proofs/Grapheme.antt`, `proofs/GraphemeCursor.antt`,
`proofs/Cursor.antt`, `proofs/Word.antt`, `proofs/WordCursor.antt`,
`proofs/Lookup.antt`, `proofs/Bounds.antt`, `proofs/Normalize.antt`,
`proofs/Invariants.antt`, and `proofs/Answers.antt` (10 declarative proof
modules in `DECLARATIVE_PROOFS`: `Conjunct`, `Pictographic`, `Regional`,
`Grapheme`, `GraphemeCursor`, `Word`, `WordCursor`, `Lookup`, `Bounds`,
`Normalize`).
It depends only on `@rattle//library/std`. It holds no
Unicode table and uses the default `auto` tactic and `grind`. It has no
axiom, hole, trusted lemma, unproved-module exclusion or contract lock.

### Composed cursor proofs (`GraphemeCursor.antt`, `WordCursor.antt`)

- **Grapheme cursor (`proofs/GraphemeCursor.antt`):** Covers `GraphemeCursor`,
  `grapheme_cursor_new`, `grapheme_cursor_from`, `grapheme_cursor_start_step`,
  `grapheme_cursor_feed`, `grapheme_cursor_eof`, and
  `collect_grapheme_boundaries`. The top-level theorem
  `collect-grapheme-spec-holds` proves the independent declarative spec
  `GraphemeBoundariesSpec`: GB1 (starts at 0), GB2 (ends at `length bs`),
  `StrictlyIncreasing` (strict progress / termination),
  `AllValidUtf8Boundaries`, bi-directional
  `Mem (sum_list (take k lens)) out ↔ (GraphemeJoins gb9c (take k vals) cur → ⊥)`
  for every interior scalar boundary, interior soundness (every interior emitted
  offset corresponds to a scalar index where `GraphemeJoins` is refuted), and
  decreasing-measure termination of `collect_grapheme_boundaries`.
  Preconditions tie pre-decoded `(vals, lens)` to `bytes` via
  `ValidUtf8ScalarStarts`, `valid_scalar_lens`, and
  `sum_list lens ≡ length bytes`; UTF-8 decoding itself is outside this theorem.
- **Word cursor (`proofs/WordCursor.antt`):** Covers `WordCursor`,
  `word_cursor_new`, `word_cursor_from`, `word_cursor_start_step`,
  `word_cursor_needs_lookahead`, `word_cursor_feed`, `word_cursor_eof`, and
  `collect_word_boundaries`. The top-level theorem `collect-word-spec-holds`
  proves the independent declarative spec `WordBoundariesSpec` against
  `WordStepBreaksDecl`: WB1 (starts at 0), WB2 (ends at `length bs`),
  `StrictlyIncreasing`, `AllValidUtf8Boundaries`, WB4-collapsed `wb4_items`,
  `OddTrailingRi` parity (`word-odd-iff-odd-ri`), `WordLookaheadSpec`
  uniqueness (`word-lookahead-spec-unique`), lazy lookahead equivalence
  (`word-step-breaks-with-lazy`), interior soundness, and decreasing-measure
  termination of `collect_word_boundaries`. As above, `(vals, lens)` are
  pre-decoded and tied to `bytes` by precondition; Rust's `str::chars().next()`,
  `state_at` backward scans, and `word.txt` table lookups remain unproved.

**What the theorem states.** Each function is `#[total]`, free of overflow and
index errors, and equal to its spec over the natural numbers:

| Function | Spec |
| --- | --- |
| `ascii_digit_value(b: u8)`, `ascii_digit_value_of_scalar(cp: u32)` | `ascii_digit`: 48..=57 map to c − 48, everything else to `None` |
| `digit_in_run(cp, zero)` | `run_digit`: `Some(cp − zero)` when zero ≤ cp and cp − zero < 10 |
| `fits(used, add, limit)` | `leb (used + add) limit` with the mathematical sum: the subtraction form neither overflows nor differs from the true check |
| `record_start(len, width, index)` | `None` when width = 0; otherwise `Some(index·width)` exactly when index·width + width ≤ len; the `checked_mul` / `len − width` form matches that bound |
| `is_utf8_continuation(b: u8)` | `continuation`: 128 ≤ b < 192 |
| `scalar_start(bytes, end)`, requires 0 < end | no spec function: the result is below `end` and at least `end − 4`, so a backward read always makes progress and stays in the text |
| `pair_joins(prev: u8, cur: u8)` | `pair_joins`: UAX #29 rules GB3 to GB9b in order, on the property codes 0..13 of `src/grapheme.rs` |

`proofs/Lemmas.antt` adds three `grind` lemmas on the specs:

- an ASCII digit's value is below 10;
- a run digit's value is below 10;
- the ASCII digits are the run whose zero is 48.

It also has five `grind` lemmas on the grapheme specs:

- `control-joins-only-crlf` and `joins-control-only-crlf`: when either side is
  CR, LF or Control, the only pair that joins is CR LF (GB3 before GB4/GB5);
- `extend-joins`: after anything but a control, Extend, ZWJ and SpacingMark
  always join (GB9, GB9a);
- `prepend-joins`: Prepend joins anything but a control (GB9b);
- `continuation-not-ascii`: a continuation byte is never ASCII.

**What is substantive.** The specs `ascii_digit` and `run_digit` restate the
implementations' conditions almost literally. The parts with real content are:

- that `fits` and `record_start` are free of overflow and equal to the
  mathematical bound;
- the eight lemmas;
- the bounds of `scalar_start`.

The spec `pair_joins` restates the rules of the function in the same order,
so the theorem about the function itself says little. The lemmas say what
the rule order implies.

**Commands and results.** All Bazel commands are run from the repository root
and use their own `--output_base`:

```sh
bazel --output_base="$CASCABEL_SCRATCH/bazel-out" build --lockfile_mode=off \
    --override_module=rattle="$RATTLE_CHECKOUT" \
    --repository_cache="$CASCABEL_SCRATCH/bazel-repo" //unicode/proved:unicode_bounds
BAZEL="$CASCABEL_SCRATCH/bazel-wrap" LOGS="$CASCABEL_SCRATCH/verify" \
    RATTLE_CHECKOUT="$RATTLE_CHECKOUT" ./verify.sh //unicode/proved:unicode_bounds
```

`bazel-wrap` is a two-line script that runs
`bazel --output_base=… "$1" --lockfile_mode=off --repository_cache=… "${@:2}"`
with the same two directories. `verify.sh` adds the Rattle override itself.

- **Verified build.** `bazel build //unicode/proved:unicode_bounds` exited 0.
  The `.typing` output a default build produces depends on the theorem step,
  so a passing build means the theorem was checked.
- **verify.sh (historical baseline snapshots).** The commit-numbered runs below
  (`dff02dc`, `dad7189`, `2eedb70`, `4de3162`, `9c64a0f`) are historical
  baseline snapshots from earlier milestones, superseded by the current proof
  crate summary and status matrix at the top of this file. For the tree at
  commit dff02dc:

  | Crate | Verdict | Axioms | Unproved modules |
  |---|---|---|---|
  | `//unicode/proved:unicode_bounds` | proved | none | none |

  "1 of 1 crates proved."

  After the grapheme functions were added (commit dad7189), the verified build
  exited 0 in 150 s from this run's own output base.
  `VERIFY_STRICT=1 ./verify.sh //unicode/proved:unicode_bounds` again reported
  the crate proved, with no axioms and no unproved modules ("1 of 1 crates
  proved").

  After the header comment of `proved/src/lib.rt` was updated (a comment-only
  change, commit 2eedb70), the verified build exited 0 again from this run's
  own output base, re-running the six `unicode_bounds` actions (theorem and
  typing included) in 12 s. The verify.sh log of that step names commit
  4de3162 (the commit before 2eedb70, recorded as HEAD when it ran) and does
  not record whether VERIFY_STRICT was set; it reported
  `//unicode/proved:unicode_bounds` proved, no axioms, no unproved modules
  ("1 of 1 crates proved").

  At commit 9c64a0f (the code of this follow-up; the later commits of that
  follow-up, up to a6781bd, change only documentation: `unicode/*.md` and
  `unicode/bench/README.md`), the verified build exited 0 from this run's own output
  base with every action cached (0.13 s; `proved/` is unchanged since the
  last uncached build), and
  `VERIFY_STRICT=1 ./verify.sh //unicode/proved:unicode_bounds` exited 0 and
  printed "Verified build of cascabel 9c64a0f" with
  `//unicode/proved:unicode_bounds` proved, no axioms, no unproved modules
  ("1 of 1 crates proved").
- **False variants.** Five false variants were each applied to the tree, built
  and reverted. All five builds exited 1 with "Checking the theorem of
  //unicode/proved:unicode_bounds failed":

  | Change | Refusal |
  | --- | --- |
  | `ascii_digit_value`: `b <= 58` | "`ascii_digit_value` has goals that its tactic doesn't prove" |
  | `digit_in_run`: `cp - zero <= 10` | the same for `digit_in_run` |
  | `fits`: `used < limit - add` | the same for `fits` |
  | `record_start`: `start <= len` | the same for `record_start` |
  | lemma: `ltb v 9` | `grind`: "the goal does not follow", counterexample v = 9, c = 57 |

  The restored tree built again with exit 0.

  Five more false variants for the grapheme part were each applied, built and
  reverted the same way. All five builds exited 1:

  | Change | Refusal |
  | --- | --- |
  | `pair_joins`: CR LF returns `false` | "`pair_joins` has goals that its tactic doesn't prove" (`grind_qf`: the goal does not follow) |
  | `scalar_start`: `end ≤ result + 3` | "`scalar_start` has goals that its tactic doesn't prove" |
  | `is_utf8_continuation`: `b <= 192` | the same for `is_utf8_continuation` |
  | lemma `prepend-joins` without its non-control hypothesis | `grind`: "the goal does not follow" |
  | lemma `extend-joins` with `ltb p 14` in place of the non-control hypothesis | `grind`: "the goal does not follow" |

  The restored tree built again with exit 0.

- **Scripted: `qualify.py proof`.** The verified build, `VERIFY_STRICT=1
  ./verify.sh` and all ten false variants above are now one pass of
  `unicode/qualify.py`, also run by `qualify.py strict` (USAGE.md,
  Qualification). The first five variants are reconstructed from the table:
  no script for them was kept. In that initial `qualify.py proof` run (21 s
  with a warm output base) it reported:
  - "the verified build of //unicode/proved:unicode_bounds exited 0";
  - `//unicode/proved:unicode_bounds` proved, axioms none, unproved modules
    none, "1 of 1 crates proved";
  - "false variants: all 10 of 10 were refused at the theorem";
  - "the restored tree built again (exit 0) and git status is unchanged".

  At that commit the check behind "refused at the theorem" was weaker than
  this file said. It required a non-zero exit, the line "Checking the
  theorem of //unicode/proved:unicode_bounds failed", and a message
  anywhere in the log. For the three lemma variants that message was only
  "the goal does not follow", which also appears in the nested text of
  function refusals. The recorded logs do show the intended locations
  (Lemmas.antt:11, :30 and :34). After the review fixes (commit 89dcce7)
  a variant counts as refused only when all of these hold:
  - the build exits non-zero and prints that theorem line;
  - it reports exactly one error ("found 1 error");
  - the error is "`NAME` has goals that its tactic doesn't prove" for a
    function, or ends "the goal does not follow." for a lemma;
  - the error points at the line where the function or lemma the variant
    breaks is defined.

  This check is tested on constructed logs in `tests/qualify_fixed.py`, with
  two planted bugs. The pass refuses a `.bazelrc.user` and starts Bazel with
  `--nosystem_rc --nohome_rc`. Before this, a git-ignored `.bazelrc.user`
  with `build --output_groups=code` made the build and verify.sh report
  "proved" without checking the theorem; only the false variants then
  failed. A signal now restores
  the variant, and a restore record covers an outright kill (USAGE.md,
  Interrupting a pass). After those review fixes, `qualify.py proof` exited 0
  with manifest problems empty. Every variant
  was refused at its item (line numbers of that commit; the header comment
  added to `src/lib.rt` later moved its functions down 4 lines, to 20, 46,
  59, 68, 135, 106 and 96 at commit fd7a2df): `ascii_digit_value` (lib.rt:16),
  `digit_in_run` (:42), `fits` (:55), `record_start` (:64),
  `ascii-digit-below-ten` (Lemmas.antt:11), `pair_joins` (lib.rt:131),
  `scalar_start` (:102), `is_utf8_continuation` (:92), `prepend-joins`
  (Lemmas.antt:34) and `extend-joins` (:30). It then printed "false
  variants: all 10 of 10 were refused at the theorem", and "1 of 1 crates
  proved".

  This adds no proof: the crate, its specs and its lemmas are unchanged.

**What it does not cover.** By default none of `src/lib.rs`, `src/grapheme.rs`,
or `src/word.rs` calls `unicode_bounds`, keeping each a single file for
consumers. With the opt-in feature `unicode_bounds`, `src/lib.rs` imports 14
helpers, `src/grapheme.rs` links 11, and `src/word.rs` links 11 (see the status
tables at the top of this file); the theorem is about those functions, never
about the Rust-dialect code that calls them. Nothing in (b) or (c) is proved
by this theorem. The sections below describe the earlier GB9c/GB11 milestone;
GB12–GB13 (`Regional.antt`), ordered grapheme combinations (`Grapheme.antt`),
cursor boundary primitives (`Cursor.antt`), word rules WB3–WB16/WB4/lookahead
(`Word.antt`), table lookup (`Lookup.antt`), bounded counting/emission/UTF-8
length (`Bounds.antt`), and UAX #15 D115 blocking + Hangul roundtrip
(`Normalize.antt`) are all now proved in `//unicode/proved:unicode_bounds`.

### GB9c and GB11: a state transition proved against the declarative rule

The earlier grapheme part (`pair_joins`) only restates GB3 to GB9b. This part
proves a functional property of a real state machine: running the carried
state over a sequence decides the rule as the annex writes it. All of it is
in the same crate and the same verified build: specs in `specs/Lib.antt`,
functions in `src/lib.rt`, the loop invariants in `proofs/Invariants.antt`,
the induction in `proofs/Conjunct.antt` (GB9c) and
`proofs/Pictographic.antt` (GB11), and two goals answered by hand in
`proofs/Answers.antt`. It uses no axiom, hole, trusted lemma, `unfolding` of
a library definition, unproved-module exclusion or contract lock. The
default tactic and `grind` prove the step lemmas; the induction and the
witnesses are written out.

**The model.** A sequence is a list of natural numbers, one per scalar,
from the start of the text. The position under test lies between such a
list `xs` (everything before it) and one more value `c`.

- For GB9c each value is the Indic_Conjunct_Break code of `src/grapheme.rs`:
  0 None, 1 Linker, 2 Consonant, 3 Extend.
- For GB11 each value is the low five bits of a table value of
  `src/grapheme.rs`. Below 16 it is the Grapheme_Cluster_Break code (4 Extend,
  5 ZWJ); 16 or more is Extended_Pictographic (the generator guarantees that
  every such scalar is Grapheme_Cluster_Break Other, so its item is 16).

**The declarative rules** (`specs/Lib.antt`). They are written from the
regular expressions of UAX #29 revision 49, not from the implementation:

- `EndsLinkerExtend xs`: there are lists `pre` and `ext` with
  `xs ≡ pre ++ (1 ∷ ext)` and every value of `ext` InCB=Extend, that is `xs`
  matches `.* \p{InCB=Linker} \p{InCB=Extend}*`.
- `GB9c xs c = (c ≡ 2) × EndsLinkerExtend xs`, which is rule GB9c,
  `\p{InCB=Linker} \p{InCB=Extend}* × \p{InCB=Consonant}`.
- `EndsPictographicZwj xs`: there are `pre`, `e` and `rest` with
  `xs ≡ pre ++ (e ∷ rest)`, `e` Extended_Pictographic, and `rest` is some
  Extend values and then one ZWJ (`ExtendZwj`: `rest ≡ ext ++ [ 5 ]`, every
  value of `ext` Extend).
- `GB11 xs c = (is_pictographic c ≡ true) × EndsPictographicZwj xs`, which is
  rule GB11, `\p{ExtPict} Extend* ZWJ × \p{ExtPict}`.

Revision 49 states GB9c without a Consonant before the Linker. The forms of
revisions 43 to 47, which needed one, belong to Unicode versions without a
rule profile here, so `GB9c [ 1 ] 2` (a Linker at the start, then a
Consonant) holds and is one of the witnesses.

**The transitions** (`src/lib.rt`, each `#[total]`, contract equal to the
spec step of the same name):

- `conjunct_step(linker: bool, incb: u8) -> bool` is
  `incb == 1 || (incb == 3 && linker)`.
- `conjunct_joins(linker: bool, incb: u8) -> bool` is `linker && incb == 2`.
- `pictographic_step(pictographic: u8, item: u8) -> u8` gives 1 after an
  item of 16 or more, 1 after Extend in state 1, 2 after ZWJ in state 1, and
  0 otherwise.
- `pictographic_joins(pictographic: u8, item: u8) -> bool` is
  `item >= 16 && pictographic == 2`.

These are the computations of `src/grapheme.rs`'s `advance` and `joins` for
these two rules. `joins` also requires, for GB9c, that neither scalar is a
control, and for GB11 that the scalar before is ZWJ. The bridge compares
the whole of `joins` (see (d)).

**The theorems.**

1. The state invariant, by induction over the list for every start state.
   For GB9c (`run-iff` in `Conjunct.antt`):

   ```
   run-iff : (s : Bool) (xs : List ℕ) →
       (conjunct_run s xs ≡ true) ↔ (EndsLinkerExtend xs ⊎ ((s ≡ true) × (every_extend xs ≡ true)))
   ```

   In words: running `conjunct_step` from state `s` over `xs` ends in true
   exactly when `xs` ends with Linker Extend*, or `s` was true and `xs` is
   only Extend values. For GB11 (`run-iff` in `Pictographic.antt`), the run
   from any state `s` ends in 2 exactly when `xs` ends with ExtPict Extend*
   ZWJ, or `s` is 1 and `xs` is Extend* ZWJ, or `s` is 2 and `xs` is empty.
2. From the start state, the transitions decide the rules exactly:

   ```
   gb9c-decided : (xs : List ℕ) (c : ℕ) → (conjunct_joins (conjunct_run false xs) c ≡ true) ↔ GB9c xs c
   gb11-decided : (xs : List ℕ) (c : ℕ) → (pictographic_joins (pictographic_run 0 xs) c ≡ true) ↔ GB11 xs c
   ```

   `false` and 0 are the states `start_state` of `src/grapheme.rs` starts
   from.
3. The Rattle code itself runs the transition over a sequence and decides
   the rule. `conjunct_joins_after(before: &[u8], next: u8) -> bool` loops
   `conjunct_step` over `before`, then calls `conjunct_joins`. Its contract
   has two clauses, both proved:

   ```
   ensures runs { result ≡ specs.conjunct_joins (specs.conjunct_run false before.now) next }
   ensures decides { (result ≡ true) ↔ specs.GB9c before.now next }
   ```

   The loop invariant is `conjunct_run linker rest ≡ conjunct_run false
   before` (`proofs/Invariants.antt`). `decides` is answered from it and
   `gb9c-decided`. `pictographic_joins_after` is the same for GB11, with
   `specs.GB11`.
4. Concrete witnesses, closed facts the build checks:
   - GB9c joins after:
     - Consonant Linker (`[ 2, 1 ]`, then 2; for example U+0915 U+094D before
       U+0937);
     - `[ 2, 3, 1, 3, 3 ]`, Extend values on both sides of the Linker;
     - `[ 1 ]`, a Linker at the start of the text.
   - GB9c does not join:
     - with no Linker (`[ 2, 3 ]`);
     - with a None value after the Linker (`[ 2, 1, 0 ]`);
     - with a Consonant after the Linker (`[ 2, 1, 2 ]`);
     - when the next value is None or Extend (`[ 2, 1 ]`, then 0 or 3);
     - at the start of the text (`[]`).
   - GB11 joins after:
     - `[ 16, 5 ]`, ExtPict ZWJ (for example U+1F468 U+200D before U+1F469);
     - `[ 0, 16, 4, 4, 5 ]`;
     - the chain `[ 16, 5, 16, 5 ]`.
   - GB11 does not join:
     - without the ZWJ (`[ 16, 4 ]`);
     - when the chain starts with Extend (`[ 4, 5 ]`);
     - after Other ZWJ (`[ 0, 5 ]`);
     - with Other between (`[ 16, 0, 5 ]`);
     - with Extend after the ZWJ (`[ 16, 5, 4 ]`);
     - when the next item is not ExtPict (`[ 16, 5 ]`, then 0);
     - at the start of the text.

   A positive witness constructs the decomposition the declarative rule asks
   for. A negative one derives a contradiction from the theorem and the
   checker's computation of the run. Two run facts per rule (for example
   `conjunct_joins (conjunct_run false [ 2, 1 ]) 2 ≡ true`) hold by
   computation.

**What it does not cover.**

- The table lookup that turns a scalar into these codes. That is (b),
  generated data, and the 18.0.0 Indic_Conjunct_Break values are only tested.
- UTF-8 decoding and the iteration over the text.
- The backward reads `state_at` uses for random access
  (`is_grapheme_boundary`, `next_grapheme_boundary`). They rebuild the state
  by scanning back, in code that is unproved and only tested.
- The other rules and their order in `joins` (at that earlier GB9c/GB11
  milestone, GB12/GB13 and ordered combination were not yet proved; they have
  since been proved in `proofs/Regional.antt` and `proofs/Grapheme.antt` and
  linked under `unicode_bounds`). The control check of GB9c and the ZWJ check
  of GB11 in `joins` are covered by the proved `grapheme_joins` helper, while
  the calling Rust-dialect engine remains unproved.
- Values beyond what the model reads. Under profile `uax29-r41` (15.0.0)
  `GB9C` is false and GB9c never applies, whatever these theorems say.
- That the production crate uses these functions. In the default build it
  runs its own copies (COMPARED); with the feature `unicode_bounds` it calls
  them (LINKED), and the calling code is unproved.

**Where the prover was not used (at the GB9c/GB11 milestone).** Nothing was
left unproved inside the statements above. GB12 and GB13 were not attempted
at that earlier milestone; they have since been proved in
`proofs/Regional.antt` and combined in `proofs/Grapheme.antt` (see the
current status matrix at the top of this file).

**Historical GB9c/GB11 milestone results** (logs are not committed):

- During development, after the last change to `proved/src` or
  `proved/proofs` (commit 0901b9b, which made the step lemmas `pub`) and
  again after the header comment of `src/lib.rt` changed, the verified
  build re-ran the crate's theorem and typing actions. "7 processes: 63
  action cache hit, 1 internal, 6 linux-sandbox" means std came from the
  cache and `unicode_bounds` was checked again. It exited 0 in 9 s. No cold build, with std's
  proofs re-checked, was run in this change.
- `python3 -I unicode/qualify.py proof` on that GB9c/GB11 milestone exited 0 in 31 s. The tree had been
  built before, so its verified build was cached ("exited 0 in 0 s").
  `VERIFY_STRICT=1 ./verify.sh` printed "Verified build of cascabel
  0901b9b", the row
  `| //unicode/proved:unicode_bounds | proved | none | none | 0s |`
  (verdict, axioms, unproved modules) and "1 of 1 crates proved". The pass
  also printed "false variants: all 21 of 21 were refused at the theorem"
  and "the restored tree built again (exit 0) and git status is unchanged".
  The final strict run is recorded in (d).
- After a review found that no false variant edited `specs/Lib.antt` (so
  every GB variant was refused by a function contract, which compares the
  code with a restatement of itself, and none by the theorems), five
  variants that edit it were added. `python3 -I
  unicode/qualify.py proof` exited 0 in 44 s. Its verified build
  "exited 0 in 6 s", `VERIFY_STRICT=1 ./verify.sh` printed "Verified build
  of cascabel fd7a2df", the row
  `| //unicode/proved:unicode_bounds | proved | none | none | 0s |` and "1
  of 1 crates proved". It also printed "false variants: all 26 of 26 were
  refused at the theorem" and "the restored tree built again (exit 0) and
  git status is unchanged". This changes no proof: `proved/` is unchanged.

**False variants for this part**: sixteen, each applied, built and restored
by the proof pass of `qualify.py`, which saves each log. Each was refused
with exactly one error at the item named below. These historical line numbers
are from the GB9c/GB11 milestone; `qualify.py` now resolves item lines
dynamically across all 90 false variants.

| Variant | What is wrong | Refused at | Error |
| --- | --- | --- | --- |
| `conjunct_linker_not_required` | `conjunct_step` lets Extend alone start the state (`incb == 1 \|\| incb == 3`) | `conjunct_step` (lib.rt:168) | has goals that its tactic doesn't prove |
| `conjunct_extend_not_allowed` | `conjunct_step` drops `incb == 3 && linker` | `conjunct_step` (lib.rt:168) | the same |
| `conjunct_consonant_not_required` | `conjunct_joins` returns `linker` | `conjunct_joins` (lib.rt:177) | the same |
| `conjunct_state_not_carried` | the loop of `conjunct_joins_after` restarts from `false` at each value | `conjunct_joins_after` (lib.rt:186) | the same (its loop invariant) |
| `step_extend_without_linker` | the induction's step lemma `step-extend` without its `s ≡ true` hypothesis | `step-extend` (Conjunct.antt:21) | `grind`: the goal does not follow |
| `witness_conjunct_refuted` | the negative witness `no-linker` stated for `[ 2, 1 ]`, where GB9c joins | `no-linker` (Conjunct.antt:143) | expected type `false ≡ true`, but this has type `conjunct_joins (conjunct_run false (2 ∷ 1 ∷ [])) 2 ≡ true` |
| `pictographic_any_extend` | `pictographic_step` lets Extend after any scalar start the chain | `pictographic_step` (lib.rt:209) | has goals that its tactic doesn't prove |
| `pictographic_joins_without_zwj` | `pictographic_joins` accepts state 1 (no ZWJ) | `pictographic_joins` (lib.rt:225) | the same |
| `pictographic_state_not_carried` | the loop of `pictographic_joins_after` restarts from 0 | `pictographic_joins_after` (lib.rt:234) | the same |
| `step_one_extend_any` | the step lemma `step-one-extend` without `s ≡ 1`: Extend starts a chain | `step-one-extend` (Pictographic.antt:22) | `grind`: the goal does not follow |
| `witness_extend_starts_chain` | the witness `no-start-by-extend` turned into a claim that `[ 4, 5 ]` joins ExtPict | `no-start-by-extend` (Pictographic.antt:187) | expected type `is_pictographic 4 ≡ true`, but this has type `is_pictographic 4 ≡ is_pictographic 4` |
| `conjunct_none_keeps_linker` | `conjunct_step` in `src/lib.rt` and in `specs/Lib.antt` both keep the linker across InCB=None | `step-true` (Conjunct.antt:15) | `grind`: the goal does not follow |
| `conjunct_joins_extend` | `conjunct_joins` in both files also joins InCB=Extend | `consonant-of` (Conjunct.antt:33) | the same |
| `pictographic_extend_starts_chain` | `pictographic_step` in both files lets Extend start a chain from state 0 | `step-one` (Pictographic.antt:16) | the same |
| `spec_extend_includes_none` | only `specs/Lib.antt`: `every_extend` (the `Extend*` of GB9c) also accepts InCB=None | `run-step`, its where-clause `which` (Conjunct.antt:79, the anchor line) | computed as far as they go, the two types differ only where one has `(is_eq (compare v 3) \|\| is_eq (compare v 0))` (expected) and the other has `is_eq (compare v 3)` (found) |
| `spec_gcb_extend_includes_zwj` | only `specs/Lib.antt`: `every_gcb_extend` (the `Extend*` of GB11) also accepts ZWJ | `extend-head` (Pictographic.antt:31) | `grind`: the goal does not follow |

The last five are the ones that test the theorems. In the first three the
code and the spec step change together, so every function contract still
holds. In the last two the code and its contracts are untouched. Each is
refused inside the induction or by a lemma about the declarative rule.
`qualify.py` refuses to run the proof pass unless each of the two proofs
has at least one variant of each kind (`false_variant_problems`).

Not scripted, and why:

- Inverted Regional_Indicator parity: added subsequently in `Regional.antt`
  and `Word.antt` with false variants in `qualify.py`.
- Changing a theorem's start state (for example `conjunct_run true` in
  `gb9c-decided`): the build refuses it, but at a type mismatch with the
  proof's own helper signatures. That
  is an unrelated reason, so these do not count. The step-lemma and witness
  variants above refuse the same ideas through a counterexample or a
  computation. They do not show that the theorems refuse a wrong
  transition or a wrong declarative rule; the five variants that edit
  `specs/Lib.antt` do that.
- The same holds for changing the conclusion of `run-iff`.

**Historical note on word rules.** Word rules were originally unproved at the
GB9c/GB11 milestone. They have since been proved in `proofs/Word.antt` (WB4
skipped characters, hard-break non-attachment, WB15/WB16 Regional_Indicator
parity, one-item lookahead and EOF specification, lazy lookahead irrelevance,
local rule precedence, and `first_word_break_offset`), and linked under
`cascabel_unicode_word`'s opt-in `unicode_bounds` feature. The Rust-dialect
word engine, `state_at` backward scan, and table lookup remain unproved.

## (b) Generated-table assumptions

`generate.py` derives all eight tables from CPython's `unicodedata` and
refuses to run unless `unidata_version == "15.0.0"` and the implementation is
CPython. It does not check the Python version; in practice that data is
CPython 3.12's. These are assumptions, not proved facts:

- **CPython's data is Unicode 15.0.0: now a tested statement.**
  `generate_ucd.py` builds the same tables from the pinned official 15.0.0
  files (UnicodeData.txt, CaseFolding.txt, CompositionExclusions.txt and
  DerivedNormalizationProps.txt; with `--grapheme` also
  GraphemeBreakProperty.txt and emoji-data.txt) and never imports
  `unicodedata`. On every run with those files, `check-with-rattle.sh`
  requires its output to be byte-for-byte that of `generate.py` (and
  `generate_grapheme.py`), for all nine tables, and to match the existing pin
  files (step 6b). So the claim is exactly this: the tables generated from
  CPython 3.12's `unicodedata` equal the tables that `generate_ucd.py`'s
  derivation gives from the official 15.0.0 files. That derivation is itself
  unproved Python. It covers recursive decomposition with canonical
  ordering, Hangul, Full_Composition_Exclusion from UAX #15's three
  conditions (checked against DerivedNormalizationProps.txt), statuses C and F
  of CaseFolding.txt, and expanded range lines. It also gives
  `str.isspace` an explicit definition, general category Zs or Bidi_Class WS,
  B or S, which matched CPython for every 15.0.0 scalar (the props table is
  byte-identical). This still does not prove that the derivation is UAX #15:
  NormalizationTest.txt (d) remains the independent evidence for that. The
  statement holds for the CPython build that ran the check; another build
  that reports 15.0.0 is accepted only if its output matches the pins.
- **Table contents are pinned.** The generated bytes are pinned by SHA-256:
  - `tests/data.sha256`: props, pairs, nfkd, fold, values. These are unchanged
    since the first version.
  - `tests/data-extra.sha256`: nfd, nfd_values, digits.

  A pin shows that a table is the reviewed one, not that it is right.
- **The generator's assertions hold.** Generation stops if any of these fails:
  - records fit their fixed widths;
  - every Nd scalar has a decimal value, and only Nd scalars have one;
  - the decimal digits form runs of ten consecutive code points starting at
    0, and those runs cover every Nd scalar (68 runs, 680 scalars);
  - no scalar decomposes to more than `MAX_SCALARS_PER_INPUT_BYTE` = 6
    scalars per UTF-8 byte, under NFD or NFKD;
  - composition never lengthens UTF-8;
  - the full canonical decomposition of every composite that composition can
    produce (every pair composite and every Hangul syllable) has at most
    `MAX_DECOMPOSED_PER_OUTPUT_SCALAR` = 4 scalars;
  - case folding maps no scalar to nothing;
  - `src/lib.rs` states the same two constants (6 and 4).

  The allocation bound of `bounded` relies on the expansion assertion, and its
  refusal before the scratch on the last three. These assertions are Python
  checks at generation time.
- **Grapheme table.** `generate_grapheme.py` builds `grapheme.txt` from
  GraphemeBreakProperty.txt and emoji-data.txt (15.0.0), not from CPython. It
  refuses to run unless both files match their pinned SHA-256. These are
  assumptions, checked by generation or by (d), not proved:
  - the two files are the official 15.0.0 ones (the digests also match those
    inside UCD.zip);
  - generation stops on an unknown property value, a scalar listed twice, an
    Extended_Pictographic scalar whose Grapheme_Cluster_Break is not Other (the
    rules in `src/grapheme.rs` rely on it), or a surrogate other than Other or
    Control;
  - `src/grapheme.rs` states the same property codes and Extended_Pictographic
    flag as the generator (generation checks each line);
  - the table bytes are pinned in `tests/data-grapheme.sha256`.
- **Grapheme table, Unicode 18.0.0 (rule profile `uax29-r49`).**
  `generate_grapheme.py ... 18.0.0` (or `generate_ucd.py 18.0.0 --grapheme`)
  builds `grapheme.txt` from the 18.0.0 GraphemeBreakProperty.txt,
  emoji-data.txt and DerivedCoreProperties.txt (Indic_Conjunct_Break), each
  refused unless it matches the digest the profile states, which
  `generate_ucd.py` also requires to equal `versions/18.0.0/sources.sha256`.
  Assumptions, checked by generation or by (d), not proved:
  - the three files are the official 18.0.0 ones (their digests match those
    inside the 18.0.0 UCD.zip, fetched 2026-12-20);
  - besides the 15.0.0 checks, generation stops on an Indic_Conjunct_Break
    value other than Linker, Consonant or Extend, a scalar with two values, an
    Indic_Conjunct_Break scalar that is CR, LF or Control, and a file with no
    Linker or Consonant data; `src/grapheme.rs` must state the
    Indic_Conjunct_Break codes and contain the GB9c rule;
  - UAX #29 revision 49 is the annex Unicode 18.0.0 specifies, and its rules
    differ from revision 41's only by GB9c (compared by reading both
    revisions; USAGE.md, Rule profiles). That comparison is a reading, not a
    check any tool repeats; the 853-line test file passing is the evidence
    that the implemented rules match;
  - Indic_Conjunct_Break occupies bits 5 and 6 of a table value and is 0 in
    every 15.0.0 run, which is why the 15.0.0 table bytes did not change
    (checked by its pin);
  - the 18.0.0 table bytes are pinned in `versions/18.0.0/tables-grapheme.sha256`.
- **Rule profile identity.** `GRAPHEME_RULE_PROFILE` and the private `GB9C`
  are constants that `generate_grapheme.py` checks in `src/grapheme.rs` and
  rewrites, with `UNICODE_VERSION`, in the 18.0.0 copy; the check script
  compares `--profile` with the expected profile. No theorem mentions them.
- **Word table.** `generate_word.py` builds `word.txt` from
  WordBreakProperty.txt and emoji-data.txt (15.0.0), not from CPython. It
  refuses to run unless both files match their pinned SHA-256 (the same
  digests as `versions/15.0.0/sources.sha256`; `generate_ucd.py --word`
  checks that they are equal). These are assumptions, checked by generation
  or by (d), not proved:
  - the two files are the official 15.0.0 ones (the digests also match those
    inside UCD.zip, and the files fetched on 2026-12-20 matched them);
  - generation stops on an unknown property value (the obsolete E_Base,
    E_Modifier, Glue_After_Zwj and E_Base_GAZ included, which 15.0.0
    assigns to no scalar), a scalar listed twice, a scalar listed twice as
    Extended_Pictographic, or a surrogate with a value other than Other.
    Unlike the grapheme table, an Extended_Pictographic scalar may have any
    Word_Break value (U+24C2 is ALetter); the crate reads the two apart;
  - `src/word.rs` states the same property codes and Extended_Pictographic
    flag as the generator (generation checks each line);
  - the table bytes are pinned in `tests/data-word.sha256`;
  - the ASCII values of the data equal those `src/word.rs` answers without
    the table (generation checks every ASCII scalar).
- **Word table of 18.0.0 (word rule profile `uax29-r49`).** The same
  generator and checks, from the 18.0.0 WordBreakProperty.txt and
  emoji-data.txt pinned in `generate_word.PROFILES["18.0.0"]` and in
  `versions/18.0.0/sources.sha256` (`generate_ucd.py --word` checks they are
  equal, and that WordBreakTest.txt is pinned in `fixtures.sha256`). These
  are assumptions, checked by generation or by (d), not proved:
  - the two files are the official 18.0.0 ones (fetched on 2026-12-20 from
    `https://www.unicode.org/Public/18.0.0/ucd/`; their headers name 18.0.0);
  - the rules WB1 to WB999 of UAX #29 revision 49 are those of revision 41,
    so the 15.0.0 code applies unchanged (a line-by-line comparison of the
    two annexes, USAGE.md, Word rule profiles; nothing checks it
    mechanically but WordBreakTest.txt 18.0.0, all of whose lines the crate
    and the rules reference reproduce);
  - 18.0.0 assigns no obsolete Word_Break value and no new one (generation
    refuses an unknown value);
  - the table bytes are pinned in `versions/18.0.0/tables-word.sha256`.
  `generate_ucd.py` refuses `--word` for any version without a word rule
  profile (every version but 15.0.0 and 18.0.0), and for an incomplete
  profile.
- **Word rule profile identity.** `WORD_RULE_PROFILE` is a constant that
  `generate_word.py` checks in `src/word.rs` and rewrites, with
  `UNICODE_VERSION`, in the 18.0.0 copy; the check script compares
  `word_check --profile` with the expected profile, and `tests/word.rs`
  stops on a profile and version that do not belong together. No theorem
  mentions it.
- **Tables of another version (the 18.0.0 demonstration).**
  `generate_ucd.py 18.0.0` builds the eight transform tables from the official
  18.0.0 files pinned in `versions/18.0.0/sources.sha256` (digests also
  match those inside the 18.0.0 UCD.zip). The tables are pinned in
  `versions/18.0.0/tables.sha256`. Every assertion of the list above held
  (expansion at most 6 scalars per byte, composites at most 4, no empty
  fold, 77 runs of ten Nd digits), and the crate states `UNICODE_VERSION`
  18.0.0. Only NormalizationTest.txt is independent of generation; the fold
  and digit checks re-parse the generator's own input files. The 18.0.0
  grapheme table is described above; `generate_ucd.py` refuses `--grapheme`
  for any version without a rule profile (every version but 15.0.0 and
  18.0.0), and for an incomplete profile.
- **NFKC_Casefold table (opt-in, identifier caseless matching).**
  `generate_nfkc_casefold.py` builds `nfkc_cf.txt` and `nfkc_cf_values.txt`
  from DerivedNormalizationProps.txt (15.0.0), refusing unless the file
  matches the SHA-256 in `versions/15.0.0/sources.sha256`, names 15.0.0 in
  its header and has the `<code point>` default for NFKC_CF, and unless the
  output directory's `lib.rs` states `UNICODE_VERSION` 15.0.0. It stops on
  overlapping ranges, surrogates or mappings over 255 bytes, and writes
  nothing when it refuses (`tests/nfkc_casefold_refusals.py`, five cases).
  When it succeeds it also writes `LICENSE-UNICODE` beside the tables (since
  commit 37d3df9; the same test checks it).
  The table bytes are pinned in `tests/data-nfkc-cf.sha256`. That the table
  is the file's NFKC_CF property is tested, not proved: every scalar's D147
  key is compared with an independent parse of the file in (d).
- **Data facts the caseless code relies on.** Some are generator assertions
  listed above (case folding maps no scalar to nothing; at most 4 decomposed
  scalars per composed one). The others are checked by tests on every scalar
  of the 15.0.0 data, not by the generator: each stage of a D145, D146 or
  D147 key has at most `MAX_SCALARS_PER_INPUT_BYTE` = 6 scalars per input
  byte (measured maxima 1.5, 6 and 6; the input-based scratch bound of the
  bounded caseless forms relies on it); within ASCII, folding maps exactly
  A..Z and NFKC_Casefold maps ASCII only to ASCII starters (the ASCII fast
  paths rely on it). They are not checked for any other version.
- **Lookups are correct.** The lookups (`floor` over sorted fixed-width
  records, the hex decoding and the pair lookup for composition) are assumed
  to find the right record. They are unproved code; see (c).
- **Record keys are lowercase hex of fixed width.** `floor` compares a
  record's key digits as bytes (one big-endian load of 8 or 16 bytes) with
  the query encoded into the same lowercase-hex ASCII. That orders keys
  exactly as their values only because every key is written with exactly
  `digits` lowercase hex digits, zero-padded, and every query fits that
  width (a scalar, below 0x110000, in 6 digits; a pair of scalars, below
  2^48, in 12). The generators write the tables that way and the pins fix
  their bytes; nothing in `floor` checks it at run time.

## (c) Unproved Rust-dialect code

Everything in `src/lib.rs` is built with `--unproved`. No theorem covers it:

- **The normalization engine.** `normalize`, the shared engine, covers
  decomposition, Hangul, canonical ordering and composition. `nfc`, `nfkc`,
  `nfkc_then_casefold` and `casefold` use it.
- **The bounded API.** `bounded`, `bounded_utf8` and `fold_chars`, including
  the order of the limit checks and the documented allocation bound
  (scratch = 16·D bytes, D ≤ 6·`max_input_bytes` and D ≤
  4·`max_output_bytes`).
- **Caseless matching and NFD/NFKD.** `nfd`, `nfkd`, the streaming
  iterators `Decomposed` and `Mapped`, the stage builder (`ordered`,
  `stage`), the keys and predicates of D144 to D147, the scalar-count early
  test of the predicates, the ASCII fast paths, the NFKC_CF lookup, and the
  bounded forms with their order of checks and documented allocation (the
  exact key length measured before any scratch for D144 to D146; the early
  ceil(D / 4) check for D147; scratch at most 32 × `max_output_bytes` for
  D145 and D146). The engine refactor that split `normalize_counted` into
  `decompose_counted` and `compose_in_place` is also unproved; the existing
  tests and pins show the old outputs unchanged.
- **The digit lookup.** `decimal_digit_value`: the table lookup plus the
  private `digit_in_run`.
- **The table lookup.** `floor` and its helpers `ascii_key` and
  `ascii_query` (commit f68e556): the binary search, the early return below
  the first key, and the key comparison by ASCII bytes. It replaced a search
  that decoded each probed key from hex; the results are meant to be
  identical and are tested, not proved, to be (see (d)).
- **The original API.** `is_other`, `is_python_whitespace`, `checked_nfkc`,
  `checked_nfkc_then_casefold`.
- **Copies of proved functions (`src/lib.rs`).** In the default build the
  adapter uses standalone unproved copies of the **14 helpers** imported from
  `unicode_bounds` under feature `unicode_bounds`: `ascii_digit_value_of_scalar`,
  `digit_in_run`, `fits`, `floor_record_start` (calls `lex_le_at` transitively),
  `in_inclusive_range` (under `nfkc_casefold`), `decomposed_fits_output_limit`,
  `bounded_add`, `bounded_emit_bytes`, `utf8_scalar_len`, `compose_can_try`,
  `compose_next_last`, `hangul_compose`, `hangul_decomposed_len`, and
  `hangul_decompose` (13 called unconditionally under `unicode_bounds`, plus
  `in_inclusive_range` under `nfkc_casefold`). The proof covers the functions
  in `proved/`, not these copies. `tests/bridge.rs` compares the copies with
  them (see (d)), and `tests/main.rs` compares `ascii_decimal_digit_value` with
  `unicode_bounds::ascii_digit_value` on every byte and with
  `ascii_digit_value_of_scalar` on every scalar. `record_start`,
  `expansion_within_bound`, and `bounded_sum_lens` have no direct production
  counterpart in the adapter. With the feature `unicode_bounds` the copies are
  compiled out and the build calls `unicode_bounds` (the calling `.rs` code
  remains unproved).
- **The grapheme crate (`src/grapheme.rs`).** The Rust-dialect shell is
  unproved: the table lookup (`grapheme.txt`, with its printable ASCII
  shortcut), UTF-8 decoding via Rust's `str::chars().next()`, the
  `text_lengths` loop shell (which in the default build keeps its own loop,
  and under `unicode_bounds` drives `GraphemeCursor` in one pass),
  the backward state reconstruction `state_at` of `next_grapheme_boundary`,
  `grapheme_boundaries_from` and `is_grapheme_boundary`, the
  Indic_Conjunct_Break lookup, the profile constants, and the bounded entry
  points. Its **17 proved items** (`is_utf8_continuation`, `scalar_start`,
  `next_scalar_boundary`, `pair_joins`, `conjunct_step`, `conjunct_joins`,
  `pictographic_step`, `pictographic_joins`, `regional_step`, `regional_joins`,
  `grapheme_joins`, `GraphemeCursor`, `grapheme_cursor_new`,
  `grapheme_cursor_from`, `grapheme_cursor_start_step`, `grapheme_cursor_feed`,
  and `grapheme_cursor_eof`—covering GB3–GB9b, GB9c, GB11, GB12–GB13, ordered
  rule combinations, UTF-8 cursor primitives, and the composed cursor) are
  mirrored by standalone unproved copies in the default build. With feature
  `unicode_bounds`, those copies are compiled out, `GraphemeBoundaries<'a>`
  stores and drives `unicode_bounds::GraphemeCursor` directly (calling
  `grapheme_cursor_new`, `grapheme_cursor_start_step`, `grapheme_cursor_feed`,
  and `grapheme_cursor_eof`), `text_lengths` (and therefore
  `bounded_text_lengths` and `bounded_text_lengths_utf8`) drives
  `GraphemeCursor` in one pass via the same four functions,
  `grapheme_boundaries_from` uses
  `grapheme_cursor_from`, and `is_utf8_continuation` is called directly by
  `previous_scalar_boundary`. The calling `.rs` code around them remains
  unproved (no whole-adapter or whole-library verdict is claimed).
  `tests/grapheme_bridge.rs` compares the default copies and state transitions
  against `unicode_bounds`, the sequence-level reference functions
  (`conjunct_joins_after`, `pictographic_joins_after`, `regional_joins_after`,
  `grapheme_joins_after`), and `collect_grapheme_boundaries`; see (d). These
  are agreement tests, not proof transfer.
- **The word crate (`src/word.rs`).** The Rust-dialect shell is unproved: the
  table lookup (`word.txt`), UTF-8 decoding via Rust's `str::chars().next()`,
  the lookahead loop over the text, the backward state reconstruction
  `state_at` of `next_word_boundary`, `word_boundaries_from` and
  `is_word_boundary`, the word classification, the counts, and the bounded
  entry points. Its **18 proved items** (`is_utf8_continuation`, `scalar_start`,
  `next_scalar_boundary`, `word_is_ignorable`, `word_is_hard`,
  `word_advance_left`, `word_advance_left2`, `word_advance_odd_ri`,
  `word_breaks_locally`, `word_needs_lookahead`, `word_breaks_context`,
  `WordCursor`, `word_cursor_new`, `word_cursor_from`,
  `word_cursor_start_step`, `word_cursor_needs_lookahead`, `word_cursor_feed`,
  and `word_cursor_eof`—with `is_utf8_continuation` and `word_is_hard` called
  transitively via `scalar_start` / `next_scalar_boundary` / `word_advance_*`
  and exposed in `test_bridge`) are mirrored by standalone unproved copies in
  the default build. With feature `unicode_bounds`, those copies are compiled
  out, `WordBoundaries<'a>` stores and drives `unicode_bounds::WordCursor`
  directly (calling `word_cursor_new`, `word_cursor_start_step`,
  `word_cursor_needs_lookahead`, `word_cursor_feed`, and `word_cursor_eof`),
  and `word_boundaries_from` uses `word_cursor_from`. The calling `.rs` code
  remains unproved (no whole-adapter or whole-library verdict is claimed).
  `tests/word_bridge.rs` compares the default copies against `unicode_bounds`,
  the sequence-level reference functions (`word_lookahead`,
  `word_ri_joins_after`, `first_word_break_offset`), and
  `collect_word_boundaries`.
  `tests/word_ucd.py`'s rules reference is unproved Python too; it is trusted
  only because it reproduces every line of WordBreakTest.txt (of 15.0.0 and of
  18.0.0), and the crate is compared with it on a sample, not on all strings.
  The same code serves both word rule profiles; the 18.0.0 crate differs only
  in its table and two constants.
- **The caseless reference and tools (Python).** `generate_nfkc_casefold.py`,
  `tests/caseless_reference.py` (the independent reference, itself checked
  on every NormalizationTest.txt line), `tests/caseless_ucd.py`,
  `tests/caseless_cpython.py`, `tests/caseless_alloc.py` and
  `tests/nfkc_casefold_refusals.py` are unproved; they are listed under (d).
- **The migration report (Python and Rattle).** `migration_report.py` and
  `tests/migration_probe.rs`: the probe's output format, the report's
  parsing, its categories, its changed and per-scalar flags, its summary
  counts, its printed lines and its equality classes (pairs of whole-string
  results compared one by one) are unproved. `tests/migration_fixed.py`
  recomputes them from fresh probe runs with its own parser and checks the normalization and folding results
  against `generate_ucd.py`'s model, which is the generators' own model and
  so not independent evidence about the data (see (d)). The report's
  results are only as good as the two builds it runs; it adds no claim about
  them.
- **The test and demo code.** `tests/main.rs`, `tests/caseless.rs`, `tests/grapheme.rs`, `tests/word.rs`,
  `demo/neutral.rs` and `bench/*.rs` are also unproved builds.
- **Version identity.** `UNICODE_VERSION` in each crate is a string
  constant. Its value is checked at generation time (`generate.py`,
  `generate_grapheme.py`, `generate_word.py`, `generate_ucd.py`) and by the check script
  through `--unicode-version`; no theorem mentions it.
- **Generation and diff tools (Python, not Rattle).** `generate.py`,
  `generate_ucd.py`, `generate_grapheme.py`, `generate_word.py`,
  `version_diff.py` and the test scripts are unproved. `version_diff.py` reuses `generate_ucd.py`'s model, so
  its `--cross-check` against a built library is agreement between two
  readings of the same tables (a test of the model and of the Rattle code),
  not independent evidence about the data. `tests/ucd_tools.py` tests the
  tools themselves (refusal of altered, missing and wrong-version inputs; the
  string model against NormalizationTest.txt; the report on a constructed
  alteration and, for 15.0.0 to 18.0.0, against the stability policies and
  its pinned listing). Those are behavioural tests, listed under (d); no
  theorem covers any of this Python.

## (d) Behavioural tests

**Current proof/control coverage:** `//unicode/proved:unicode_bounds` has 0
axioms, 0 holes, and 0 unproved modules, with **90 named false variants**
(`FALSE_VARIANTS` in `unicode/qualify.py`) across 15 proof modules (10
declarative) and **24 live bypass controls** in `unicode/tests/planted.py`
(6 lib, 10 grapheme, 8 word). The commit-numbered runs recorded below are
historical snapshots superseded by the current status matrix at the top of
this file.

**Qualification (`qualify.py`).** The smoke, full and strict passes are
unproved Python (see USAGE.md, Qualification).

- Before anything runs, they check every pinned input of both versions:
  present, its header naming no other version, and its digest.
- The manifest is derived from the pass logs. A section passes only if it
  started, the pass completed, nothing in it was skipped, it printed every
  required result line, and its counts reach their expectations (exact
  values for pinned fixtures, floors for plants and self-test cases, crates
  proved = crates, false variants refused = false variants). HEAD and
  `git status` must be unchanged after every pass.
- A signal restores the false variant the proof pass applied, and a
  restore record covers an outright kill (USAGE.md, Interrupting a pass).
- This logic is tested, not proved, by:
  - `tests/qualify_fixed.py` (300 fixed cases on constructed inputs, logs,
    files and child processes since the variants of the declarative rules;
    280 before them, 84 before the first review fixes, 266 before the GB9c
    and GB11 proofs);
  - `tests/qualify_negative.py` (9 end-to-end strict runs that must fail
    early with no manifest.json; 8 before the dirty-tree case was added);
  - 45 planted qualification bugs (`tests/planted.py --qualify`; 43 before the two
    plants of `ab.py`'s CPython check; 18 before the first review fixes, 34 before the plant that makes a closed
    witness's variant count as refused with grind's message, 35 before the
    eight plants of the multi-file variants, the anchor and the required
    declarative variants);
  - `tests/bench_refusal.py` (15 bench writers refuse to overwrite, and
    3 cases of `ab.py`'s parity check, which must check every build of
    every tree against CPython).
- `qualify.py full` passed (1114 s). All 23 required
  sections passed, and 142 of 142 planted controls were caught: 101 in
  step 8, 12 GB9c, 11 word profile and generator, and 18 qualification.
- `qualify.py strict`, from a clean tree, passed in
  1148 s (manifest SHA-256
  4ad8c577…). Smoke passed 5 of 5 sections, full 23 of 23 and proof 3 of 3.
  It verified 21 pinned inputs and caught 142 of 142 planted controls.
  On commit 54481b6 (with the dirty-tree case), it passed again in 1148 s,
  with the same counts and 9 negative cases (manifest SHA-256 014ddb0b…).
  Plain `check-with-rattle.sh` exited 0 in 1096 s with both fixture
  variables set and in 248 s with neither.
- After review fixes, `qualify.py strict` passed in
  1205 s (manifest SHA-256 c56dda26…). Smoke passed 5 of 5 sections, full 23 of 23, proof
  3 of 3. It verified 21 pinned inputs, caught 158 of 158 planted
  controls, ran 266 qualify_fixed cases, and found HEAD and git status
  unchanged after every pass. Later commits change only USAGE.md and this
  file.
- The strict mode of `check-with-rattle.sh` changes only the up-front pin
  check, the section lines, and a skip becoming exit 3.
  `UNICODE_CHECK_STRICT` must be `1`, empty or unset (any other value:
  exit 2). Without it, the script runs as before, except that in both modes
  it refuses (exit 3) while a restore record of `qualify.py` exists.

Run `unicode/check-with-rattle.sh` with RATTLE, RATTLE_CHECKOUT,
CASCABEL_SCRATCH and UNICODE_UCD_DIR set (see USAGE.md). With the bridge and
the linked build added, it exited 0 on commit 55f7b88, with all
six fixtures, and printed the same results for every earlier step. (In
milestone 1, before the grapheme crate, the bridge and the linked build, it
exited 0 on the code of commit b3812e6; with the grapheme crate added, it
exited 0 again on the code of commit 03a6def.) With the alloc edge cases, the linked-bridge refusal
and the planted alloc bug added, it exited 0 on commit e1a37c2 and again on
commit 9c64a0f (the code of this follow-up; the later commits of that
follow-up, up to a6781bd, change only documentation: `unicode/*.md` and
`unicode/bench/README.md`), with all six fixtures. With the version work
added (`UNICODE_VERSION`, `generate_ucd.py`, `version_diff.py` and the
18.0.0 demonstration), it exited 0 on the code of commit 29de2e9; the commit
after it, c271fed, changes only documentation (`unicode/*.md` and
`unicode/versions/README.md`), and the run on c271fed printed the same
results apart from the process id of the refused linked bridge and the alloc
RSS measurements. With the review fixes of the version work added (inputs
checked before anything is written, `tests/ucd_tools.py`, the pinned
15.0.0 to 18.0.0 listing and twelve more planted bugs), it exited 0 on the
code of commit 3dfd963 (later commits change only documentation). These
runs had the eight 15.0.0 files of `versions/15.0.0` in UNICODE_UCD_DIR and
the eight 18.0.0 files of `versions/18.0.0` in UNICODE_UPGRADE_UCD_DIR, and
printed the same results for every earlier step. They printed these
results (the run on 3dfd963 also the lines of `tests/ucd_tools.py` and the
listing pin, quoted below):

- **Pins.** All eight tables matched both pin files, and the generated
  `lib.rs` names no Cascabel crate.
- **Fixed regression tests (`--tiny`).** "tiny regression tests passed". These
  cover:
  - NFC keeping compatibility characters;
  - composition exclusions, singletons, canonical ordering and Hangul;
  - a 60k-mark combining run;
  - Arabic-Indic, extended Arabic-Indic, fullwidth, Devanagari and
    mathematical digits;
  - `None` for non-decimal numerics, accents, emoji and multilingual names
    in NFC and NFD forms;
  - NFC blocking by a mark of equal class, no blocking by a lower class, and
    both ends of the Hangul T range;
  - exact output limits and one-byte-under refusals for U+FDFA, for ASCII on
    every transform, and for U+1F82 composed from four scalars;
  - invalid UTF-8 cut at byte boundaries;
  - the old input-only API (`checked_nfkc("\u{fdfa}", 3)` returns the 33-byte
    expansion).
- **Comparison with CPython (`tests/compare.py`).** "1112064 scalars (680 with
  a decimal digit value) and 17375 strings matched for NFC, NFKC and
  NFKC+casefold". The same run checks:
  - `decimal_digit_value` against `unicodedata.decimal` for every scalar;
  - exact-limit acceptance and one-byte-under refusal of every transform, for
    every scalar and string.

  This test shares its data source with the generator.
- **Independent reference test (`tests/ucd.py`, no `unicodedata`).**
  "1112064 scalar folds, 1112064 decimal digit values (680 Nd), 17029 Part 1
  scalars and 1095035 NFC/NFKC-invariant scalars, and 95370 NFC, NFKC and
  folded NFKC triples". The 95,370 triples are the 5 columns of each
  NormalizationTest.txt row. Each of those strings also goes through
  `bounded` and `bounded_utf8` at exact limits and one byte under them, for
  every transform, and must equal the unbounded function that ucd.py checks.
- **Tested refusals stay within the documented scratch bound
  (`tests/alloc.py`).** On a 1,048,575-byte U+FDFA input, each case's peak RSS
  above the floor (the same input, no call) must be at most 64 ×
  `max_output_bytes` plus a 16,384 KiB margin. Cases: input one byte over the
  limit and invalid UTF-8 (bound 0) and output limits 0 and 65,536 (bounds 0
  and 4,096 KiB), each for every transform, all refused before any scratch on
  this input; per normalizing transform the edge limit ceil(D / 4) − 1, the
  largest the early check refuses (bound 0); and an output limit of
  ceil(D / 4) for Nfc, Nfkc and NfkcThenCasefold, refused only after the
  scratch is allocated, whose peak must also reach the computed scratch
  (16 × D bytes) less the margin. Peak memory is the child's own VmHWM. In
  the three runs before the edge cases were added, the early refusals moved −8 to +8 KiB,
  late Nfc 5,460–5,468 KiB and late Nfkc and NfkcThenCasefold
  97,704–97,960 KiB above the floor. In the two runs with the edge cases (commits
  e1a37c2 and 9c64a0f), the log said "every refusal stayed within its
  documented bound plus 16384 KiB, and every late refusal reached its scratch
  less 16384 KiB"; the early and edge refusals moved −4 to +4 KiB, late Nfc
  5,464 KiB and late Nfkc and NfkcThenCasefold 97,440–97,956 KiB above the
  floor. The Nfc scratch on
  this input (5,461 KiB) is below the margin, so the Nfc edge case and the
  lower bound of late Nfc check nothing; the edge and lower-bound checks rest
  on Nfkc and NfkcThenCasefold. Other refusals are not tested, and refusals
  after the early check do allocate the scratch. This is an empirical check
  by RSS, not a proof.
- **Planted bugs (`tests/planted.py`).** "the unchanged copy passed and all 11
  planted bugs were caught by --tiny". The eleven bugs:
  - a wrong `ﬁ` mapping;
  - a dropped `①` mapping;
  - an Nd run test `<= 10`;
  - a missing Arabic-Indic run;
  - NFC using NFKD;
  - recomposing U+0958;
  - a budget off by one;
  - a mark of equal class not blocking composition;
  - a Hangul T range that stops before U+11C2;
  - the ASCII fast path ignoring the output limit;
  - decomposed scalars checked against the output limit one per byte.
- **Grapheme crate (with the three grapheme files in UNICODE_UCD_DIR).**
  - Pin: `grapheme.txt` matched `tests/data-grapheme.sha256`, and
    `grapheme.rs` names no Cascabel crate.
  - Fixed tests (`grapheme_check --tiny`) print "grapheme tiny regression
    tests passed". They cover:
    - the pair rules against the proved `pair_joins` on all 196 property
      pairs;
    - empty input;
    - CR LF and other controls, including a control before Extend;
    - combining marks, including a 100,000-mark run;
    - precomposed against decomposed accents: the same cluster count, with
      different scalar and byte counts;
    - Hangul L, V, T, LV and LVT;
    - Prepend and SpacingMark, and the missing GB9c (`क्ष` is two clusters);
    - flags, including odd runs, a run of 1,001 regional indicators read
      with the cursor, and an Extend inside a run that the backward count
      must stop at;
    - emoji ZWJ sequences, skin-tone modifiers, variation selectors, keycaps
      and doubled ZWJ;
    - GB11 context: Extend and ZWJ after a letter or a virama before an
      emoji (no join), and a SpacingMark between the emoji and the ZWJ (no
      join, and the backward read stops there);
    - ZWJ between non-emoji;
    - byte, scalar and grapheme counts asserted separately;
    - the bounded entry points (input limit first, then UTF-8, no partial
      result): truncated, overlong (C0 80, C1 BF, E0 80 AF, F0 80 80 80),
      surrogate (ED A0 80, ED BF BF) and out-of-range (F4 90 80 80, F5 80 80
      80, FF) sequences, alone and after 6 bytes of valid multi-byte text,
      each with the exact `valid_up_to` from both `_utf8` entry points and
      `InputTooLong` with the limit one byte under the length. This is
      `std::str::from_utf8` behaviour, so it guards against regressions in
      how the crate calls and reports it rather than in a decoder of its own;
    - offsets inside a scalar and past the end.

    For each text up to 4 KiB, every byte offset is checked with the cursor,
    the boundary test and `previous_scalar_boundary`.
  - Independent reference (`tests/grapheme_ucd.py`, its own parser):
    "1112064 scalar properties (3537 Extended_Pictographic; …) and all 602
    GraphemeBreakTest.txt lines (1716 boundaries, exact byte offsets and
    cluster counts)". On each line the binary also checks that the iterators,
    counts, lengths, cursor and boundary test (at every byte offset) and the
    bounded entry points agree.
  - Planted bugs: "the unchanged grapheme copy passed and all 12 planted
    grapheme bugs were caught by grapheme_check --tiny". The twelve bugs are
    GB11 missing, GB12/GB13 without pairing, GB9 without Extend, CR LF split,
    GB9b ignored, GB8 joining V, the backward regional indicator count
    starting odd, U+200D as Other in the table, a dropped
    Extended_Pictographic flag, Extend after any scalar starting the GB11
    chain, the backward GB11 read crossing a SpacingMark, and the backward
    regional indicator count crossing Extend. Five of them (GB9, CR LF, GB9b,
    GB8 and the backward count) are caught first by the 196-pair comparison.
    Before the fixed tests gained the cases that catch them, the last three
    passed both `--tiny` and grapheme_ucd.py (all 602 GraphemeBreakTest.txt
    lines): the official test file alone does not exercise them.
- **Neutral demo (`demo/build.sh`).** "unicode_core (core, std only) matched
  CPython on 9 sample lines".
- **Bridge: the helper copies against `unicode_bounds` (`tests/bridge.rs`).**
  The generated `lib.rs` is built with the test-only feature `test_bridge`,
  which exports the helpers that build really calls (the copies by default),
  not a third copy. Results, from the run on commit 55f7b88:
  - `digit_in_run`: "102943985 pairs agreed (68 table zeros)": every scalar
    0..=0x10FFFF against each of the 68 zeros of the real digit table and
    against zero 0 and u32::MAX − 9; every pair with both below 4,096; every
    pair from the boundary set (0, 1, 9, 10, 11, every table zero, 0x10FFFF,
    the u32::MAX extremes, each with −1, +1, +9, +10, +11); and 4,000,000
    pseudo-random pairs plus 4,000,000 pairs within 16 of the zero.
  - `fits`: "12275605 triples agreed": every triple with all three at most 64;
    boundary triples for limits 0, 1, 2, 64, 65,536, u32::MAX, 2^32,
    usize::MAX / 2, usize::MAX − 1 and usize::MAX, with add and used at 0, 1,
    the exact edge `used + add = limit` and one either side, and usize::MAX − 1
    and usize::MAX; and 12,000,000 pseudo-random triples (full range, small,
    and at the exact boundary or one either side).
  - `ascii_digit_value_of_scalar`: "5115137 values agreed".
  - "bridge: 120334727 comparisons agreed". The samples come from splitmix64
    with a fixed seed, so every run checks the same inputs.

  Built with the feature `unicode_bounds` as well, the bridge would compare
  `unicode_bounds` with itself and pass whatever the copies do (before this
  was fixed it reported "adapter helpers: unicode_bounds (feature
  unicode_bounds)" and full agreement). It now asserts that
  `test_bridge::LINKED` is false and panics otherwise, and
  `check-with-rattle.sh` builds that linked bridge and requires the refusal:
"bridge against the linked adapter: refused (it would compare
  unicode_bounds with itself)" (commits e1a37c2 and 9c64a0f).
- **Linked build (feature `unicode_bounds`).** The self-check built with the
  feature and `unicode_bounds` as a dependency of the adapter printed "tiny
  regression tests passed", the same compare.py line ("1112064 scalars (680
  with a decimal digit value) and 17375 strings matched…") and the same
  ucd.py line as the default build.
- **Planted bridge bugs (`tests/planted.py`).** "the unchanged copy passed the
  bridge and all 3 planted bridge bugs were caught by unicode_bridge":
  - `fits` computing `used + add <= limit`: overflow panic in `lib.rs`;
  - `fits` with `used <= limit.saturating_sub(add)`: "fits(0, 1, 0): adapter
    true, unicode_bounds false";
  - `digit_in_run` without `cp >= zero`: underflow panic in `lib.rs`.

  Run by hand before they were added, the first and the third passed
  `--tiny`: the adapter never calls `fits` near usize::MAX or `digit_in_run`
  with `cp` below the zero, so only the bridge sees them. The second also
  fails `--tiny`.
- **Planted alloc bug (`tests/planted.py`).** The early output check loosened
  to 5 decomposed scalars per output byte (`MAX_DECOMPOSED_PER_OUTPUT_SCALAR`
  4 → 5) still passes `--tiny` (every call is still refused, only later);
  `tests/alloc.py` must fail on it. In the check runs on commits e1a37c2 and
  9c64a0f, the unchanged copy passed `tests/alloc.py` and the loosened copy
  exited 1 with an edge case TOO HIGH (planted.py reports the first, edge
  Nfkc). Run by hand on copies with factor 5 and factor 18, `tests/alloc.py`
  put edge Nfkc and edge NfkcThenCasefold 97,956–97,960 KiB above the floor
  (bound: the 16,384 KiB margin) and exited 1, while the same copies pass
  `--tiny`; before the edge cases were added, the factor-18 copy
  passed `tests/alloc.py` (run by hand; the review reports the same for
  factor 5). A copy with factor 3 (too strict) also passes `--tiny`
  and fails `tests/alloc.py` on the lower bound of late Nfkc and
  NfkcThenCasefold (TOO LOW).

- **Tables from the official files (`generate_ucd.py`, step 6b).**
  "generate_ucd: Unicode 15.0.0: 1920 property runs, 941 composition pairs,
  5857 NFKD and 2061 NFD mappings, 1530 folds, 68 digit runs (680 Nd)", then
  "ucd_tables: all 9 tables and 3 source files are byte-identical
  (props.txt, pairs.txt, nfkd.txt, fold.txt, values.txt, nfd.txt,
  nfd_values.txt, digits.txt, lib.rs, LICENSE-UNICODE, grapheme.txt,
  grapheme.rs)", and every pin file passed again on that output.
- **Version identity.** "UNICODE_VERSION: 15.0.0" from the default build; the
  grapheme build reports 15.0.0 as well (checked, not printed).
- **The diff model against the built library (`version_diff.py
  --cross-check`).** "the model of Unicode 15.0.0 matched the built library
  on 1112064 scalars for nfc, nfkc, casefold, nfkc_then_casefold, is_other,
  is_python_whitespace and decimal_digit_value and the grapheme properties";
  for 18.0.0 the same on 1112064 scalars without the grapheme properties.
- **The UCD tools themselves (`tests/ucd_tools.py`, step 6b; run on
  3dfd963).**
  - Refusals: "all 16 altered, missing or wrong-version inputs were refused
    with the expected message, and generate_ucd.py left no output directory".
    These are each of the six 15.0.0 sources with one byte changed where no
    parser looks, given to `generate_ucd.py --grapheme` and to
    `version_diff.py` (12); a missing emoji-data.txt; the 15.0.0 files under
    a test-only manifest for "15.0.1", to both tools (the version-header
    check, 2); and the 15.0.0 CaseFolding.txt among the 18.0.0 files. Before
    the fix, an altered GraphemeBreakProperty.txt left the transform tables
    of a failed run behind.
  - String model: "Ucd.normalize matched all 19074 lines of the Unicode
    15.0.0 NormalizationTest.txt (NFC and NFKC of all five columns)", and
    "all 20171 lines" of 18.0.0's.
  - Report, constructed case: "the constructed 15.0.0 alteration gave the
    expected report (every class of 8 properties, strings_of_old_scalars and
    invariants)". The expectations follow from in-memory alterations of the
    official 15.0.0 data, not from a run of the code under test.
  - Report, 15.0.0 to 18.0.0: "put every entry in the class its categories
    give, counted 23622 newly assigned scalars, kept the stability
    guarantees, and its listing (1300261 bytes) matched its pin". The
    stability guarantees checked are those of the Unicode Character Encoding
    Stability Policies (no assigned character removed; nothing but
    newly_assigned for nfc, nfkc, casefold and nfkc_then_casefold; all four
    strings_of_old_scalars lists empty). The pin
    (`versions/18.0.0/reports.sha256`) is the value of the reviewed run,
    which a reviewer's independent recomputation matched; it is a snapshot,
    not a derivation.
- **Planted UCD bugs (`tests/planted.py`).** "the unchanged UCD copies
  passed; all 5 UCD generator bugs were caught (4 by tests/ucd_tables.py byte
  equality, 1 by a generator assertion), all 2 version_diff bugs by
  --cross-check, all 12 UCD tool bugs by tests/ucd_tools.py, and all 1
  version bug(s) were caught" (run on 3dfd963; the run on 29de2e9 had no
  tool bugs). The byte-equality
  catches are a range of UnicodeData.txt left unexpanded, whitespace without
  Bidi_Class B, simple instead of full case folding, and composition
  exclusions dropped together with the derived-property check. The generator
  catch is composition exclusions dropped. The version bug keeps
  `UNICODE_VERSION` 15.0.0 in the 18.0.0 output. The twelve tool bugs, each
  caught by its section of `tests/ucd_tools.py`: the digest check removed,
  the version-header check removed, and the grapheme inputs checked only
  after writing (refusals); a mark of equal class not blocking composition
  in `Ucd.normalize` (model); and in the report, newly_assigned and changed
  swapped, casefold differences dropped, changed combining classes,
  changed decompositions, new pairs of old scalars or removed pairs never
  listed, new pairs listed whatever the assignment of their parts, and the
  largest expansion measured in scalars instead of scalars per byte (diff).
  Before `tests/ucd_tools.py`, the reviewers' mutation runs found the
  equivalents of nine of them passing steps 6b and 10 (digest and header
  checks removed, the blocking rule, the class swap, casefold dropped, ccc,
  decomposition and new-pair lists forced empty, the expansion measure);
  the after-writing order was the code itself, which passed the check. The
  other two (new pairs whatever their parts, removed pairs dropped) were not
  run against the old check.
- **The 18.0.0 demonstration (step 10, UNICODE_UPGRADE_UCD_DIR).** The eight
  tables matched `versions/18.0.0/tables.sha256`; "grapheme table for
  Unicode 18.0.0: refused"; `--tiny` passed on the 18.0.0 build;
  "UNICODE_VERSION of the upgrade: 18.0.0"; "Unicode 18.0.0 files matched
  1112064 scalar folds, 1112064 decimal digit values (770 Nd), 17154 Part 1
  scalars and 1094910 NFC/NFKC-invariant scalars, and 100855 NFC, NFKC and
  folded NFKC triples". The 15.0.0 to 18.0.0 report is quoted in USAGE.md
  (Unicode versions); in the run on 3dfd963 its listing matched
  `versions/18.0.0/reports.sha256` ("version-diff-15.0.0.json: OK").

**Caseless matching (commit 63c6b50).** With caseless matching added, the
check exited 0 on commit 63c6b50 with the same fixtures
(UNICODE_UCD_DIR with the eight 15.0.0 files, UNICODE_UPGRADE_UCD_DIR with
the 18.0.0 files). Apart from the added lines (and the line number and
process id of the refused linked bridge, two compiler notes for the two
added builds, the peak RSS figures of `tests/alloc.py`, eight lines, and the
timing lines), its output equals that of the run on a3d0ef7. It printed:

- **Fixed tests.** "caseless tiny regression tests passed", for the default
  build and for the build with the feature `nfkc_casefold`.
- **CPython cross-check (shares the data source).** "nfd, nfkd and the keys
  of D144 to D146 matched CPython 3.12.3 (Unicode 15.0.0) on 1112064 scalars
  and 20023 strings (seed 1220, 7772-scalar pool); D147 not checked (CPython
  has no NFKC_Casefold)".
- **Allocation (`tests/caseless_alloc.py`).** Every early refusal and every
  match with unequal scalar counts within 4 KiB (refusals) or 1,028 KiB (the
  test's own copy of the input) of the floor; every whole key reached its
  last stage's scratch (Canonical 46,428 KiB, Compatibility 201,372 KiB above
  the floor). Figures in USAGE.md, Bounded forms.
- **NFKC_CF generator.** "nfkc_casefold_refusals: all 5 wrong inputs were
  refused without writing a table, and the unchanged inputs succeeded";
  "generate_nfkc_casefold: Unicode 15.0.0: 6091 NFKC_CF lines, 10491 scalars
  mapped (4174 to nothing), 3919 distinct mappings (13298 bytes)"; both
  tables matched `tests/data-nfkc-cf.sha256`.
- **Independent reference (`tests/caseless_ucd.py`).** "the reference passed
  all 19074 NormalizationTest.txt lines (NFC, NFD, NFKC, NFKD) and left
  1095035 scalars not in Part 1 unchanged"; "most key scalars per input byte
  over all scalars (D147 before composition): D144 1.5 (U+0390), D145 1.5
  (U+01D5), D146 6 (U+FDFA), D147 6 (U+FDFA)"; "nfd, nfkd and the keys of
  D144 to D147 matched the reference on 1112064 scalars and 112786 strings
  (95370 NormalizationTest.txt strings, whose nfd and nfkd also equal columns
  3 and 5; 78 hard cases; 17338 sampled strings, seed 20261220)"; "329674
  pairs: every predicate equals the equality of the reference keys"; "each
  relation is reflexive and symmetric on these pairs and transitive on all
  133904 triples ...; D145 implies D146 on every pair"; "D144 does not imply
  D145: 248 ordered pairs match under D144 but not D145, for example
  <U+0345 U+0313> vs <U+0399 U+0313>"; "D146 without D147 (reported, not
  required): 0 ordered pairs".
- **Planted bugs.** "the unchanged caseless copy passed and all 9 planted
  caseless bugs and all 3 identifier (D147) bugs were caught by
  caseless_check --tiny"; "... all 1 planted caseless alloc bug(s) were
  caught by it"; "the unchanged NFKC_CF generator passed and all 2 planted
  generator bugs were caught by tests/nfkc_casefold_refusals.py". The other
  planted counts are unchanged (11, 3, 1, 12, and the UCD tool plants).
- **Without fixtures** (both variables unset), the check also exited 0 on
  63c6b50: the caseless fixed tests, the CPython cross-check and the
  allocation test ran; the identifier step, the independent caseless test,
  the three identifier plants and the two generator plants reported
  themselves skipped.

**Caseless review fixes (commit 37d3df9).** A review found four test gaps,
all in tests rather than in the library's outputs: D146's first folding
(dropping it passed every caseless test), the ASCII fast paths of the D145
and D146 predicates (a case-sensitive one passed every test that runs
without fixtures), the early output check of the bounded D147 forms
(removing it passed every test), and the missing `LICENSE-UNICODE` beside
the NFKC_CF tables. With the added tests and plants the check exited 0 on
commit 37d3df9 with the same fixtures, in 13 min 54 s, and printed for the
caseless steps:

- **Fixed tests.** "caseless tiny regression tests passed" for both builds
  (28 keys, 36 pairs).
- **CPython cross-check (shares the data source).** As before for the keys,
  then "87866 pairs (7819 of two ASCII strings): the D144 to D146 predicates
  equal the equality of CPython's keys".
- **Allocation.** Default, Canonical and Compatibility as before (early
  refusals −4 to +4 KiB, whole keys 46,428 and 201,628 to 201,684 KiB above
  the floor). With `--identifier`: "early Identifier ... above floor 0 KiB",
  the same for `first` and `second`, and "late Identifier ... above floor
  103376 KiB; ... at least 103765 KiB - margin ok".
- **NFKC_CF generator.** "all 5 wrong inputs were refused without writing a
  table, and the unchanged inputs succeeded and wrote LICENSE-UNICODE beside
  the tables".
- **Independent reference.** "nfd, nfkd and the keys of D144 to D147 matched
  the reference on 1112064 scalars and 113592 strings (95370
  NormalizationTest.txt strings ...; 85 hard cases; 18137 sampled strings,
  seed 20261220)"; "347257 pairs: every predicate equals the equality of the
  reference keys"; "transitive on all 136080 triples ...; D145 implies D146
  on every pair"; "D144 does not imply D145: 166 ordered pairs"; "D146 does
  not imply D147: 4 ordered pairs match under D146 but not D147, for example
  <U+0020 U+1ACB U+0345> vs <U+037A U+1ACB>". The run on 63c6b50 reported 0
  such pairs only because its sample held none; D146 does not imply D147
  (USAGE.md, Caseless matching).
- **Planted bugs.** "all 12 planted caseless bugs and all 4 identifier (D147)
  bugs were caught by caseless_check --tiny"; "passed
  tests/caseless_alloc.py --identifier and all 1 planted caseless alloc
  bug(s) and all 3 identifier (D147) alloc bugs were caught by it"; "all 3
  planted generator bugs were caught by tests/nfkc_casefold_refusals.py".
  The other planted counts are unchanged.
- **Without fixtures** the check also exited 0 on 37d3df9 (4 min 8 s): the
  caseless fixed tests, the CPython cross-check with its 87,866 pairs and
  the allocation test ran; the identifier plants, identifier alloc plants
  and generator plants reported themselves skipped.

These are tests: equivalence is checked on the sampled pairs and triples
only, and the reference is unproved Python checked against
NormalizationTest.txt, not a proof of D144 to D147.

**Word boundaries (commits c91962a to 93bb464).** With the word crate
added, the check exited 0 on the code of commit 93bb464 (14 min 35 s) with
UNICODE_UCD_DIR holding the ten 15.0.0 files (the eight before, plus
WordBreakProperty.txt and WordBreakTest.txt) and UNICODE_UPGRADE_UCD_DIR the
18.0.0 files. It had also exited 0 on c91962a and on f3cf0c7, before the
ASCII path of f7a8cd1. It printed for the word steps:

- **Pin.** "generate_word: 1978 runs, 33293 listed scalars, 3537
  Extended_Pictographic"; "word.txt: OK".
- **Fixed tests.** "word tiny regression tests passed"; `--unicode-version`
  15.0.0 (checked, not printed).
- **Independent reference (`tests/word_ucd.py`).** "Unicode 15.0.0 word
  files matched 1112064 scalar properties (3537 Extended_Pictographic; ...)
  and all 1823 WordBreakTest.txt lines (6244 boundaries, exact byte offsets
  and segment counts); the rules reference reproduced every line, and the
  crate equalled it on 30000 sampled strings (seed 20261220, pool of 85
  scalars) and 27 fixed texts; word segments (34595 of 108742) matched the
  classification on every text".
- **Word boundaries inside grapheme clusters (reported, not required to be
  absent).** "in 1313 of 31850 texts (1 of 1823 WordBreakTest.txt lines), so
  not every word boundary is a grapheme cluster boundary under the default
  rules; examples: U+0061 U+1F1E6 U+200D U+1F1E7 U+1F1E8 U+0062 at [12]; ...".
  The five known cases (USAGE.md, Word boundaries and grapheme clusters)
  must be among them.
- **Versioned generator.** "ucd_tables: all 10 tables and 4 source files are
  byte-identical (..., word.txt, word.rs)"; the word pin passed on that
  output too; "ucd_tools: refusals: all 21 altered, missing or wrong-version
  inputs were refused ..." (20 without the 18.0.0 files). The 15.0.0 to
  18.0.0 listing still matched `versions/18.0.0/reports.sha256`.
- **Planted bugs.** "the unchanged word copy passed and all 17 planted word
  bugs were caught by word_check --tiny"; "all 15 UCD tool bugs by
  tests/ucd_tools.py" (the three new ones: word inputs checked after
  writing, `--word` accepted for any version, `generate_word.py`'s digest
  check removed). The other planted counts are unchanged (11, 3, 1, 12
  and 4 caseless, 1 and 3 caseless alloc, 12 grapheme, 3 NFKC_CF generator,
  5 UCD generator, 2 version_diff, 1 version).
- **Without fixtures** (both variables unset) the check also exited 0 on
  93bb464 (4 min 8 s): the word step, the word plants and the UCD plants
  reported themselves skipped, and everything that ran before ran as
  before.

These are tests. The rules reference is unproved Python, trusted because it
reproduces every line of WordBreakTest.txt; agreement with it is checked on
the sample, not on all strings.

**Word review fixes (commits 6548760, 14ed8bb, 528c57d).** A review found
seven minor issues; all were reproduced and fixed. Code: step 6b (and the
UCD plants) no longer require WordBreakProperty.txt, which only `--word`
reads; `is_word_boundary` applies WB3 to WB4 from the scalar before the
offset and the scalar at it before reading any context (same answers);
`breaks_locally` is inlined. Tests: Newline then Extend, WB7b and WB7c with
a Latin letter, regional indicator pairing broken by Other items, every
ASCII scalar's Word_Break value, keycaps and enclosed letters as words, and
runs of 100,000 scalars under a 30-second budget. Claims corrected in
USAGE.md: symbols and emoji can be word segments, and the peak RSS range.
With the code of 528c57d (and the documentation of this change except this
paragraph), the check exited 0 three times:

- **All fixtures** (the ten 15.0.0 files and the 18.0.0 files; 15 min 59
  s): "word tiny regression tests passed"; word_ucd.py printed the same
  counts as above; "ucd_tables: all 10 tables and 4 source files are
  byte-identical"; "ucd_tools: refusals: all 21 altered, missing or
  wrong-version inputs were refused"; "the unchanged word copy passed and
  all 19 planted word bugs were caught by word_check --tiny" (the two new
  ones, which keep every answer but are quadratic, at the time budget, line
  121); "all 15 UCD tool bugs by tests/ucd_tools.py". The other planted
  counts are unchanged.
- **The eight files without WordBreakProperty.txt and WordBreakTest.txt**
  (and the 18.0.0 files; 14 min 19 s): the word crate was skipped, but step
  6b now ran: "ucd_tables: all 9 tables and 3 source files are
  byte-identical"; "ucd_tools: refusals: the 4 --word input cases skipped
  (UCD_DIR lacks WordBreakProperty.txt)" and "all 17 altered, missing or
  wrong-version inputs were refused"; "all 5 UCD generator bugs were caught
  ..., all 2 version_diff bugs by --cross-check, all 13 UCD tool bugs by
  tests/ucd_tools.py (2 --word input bugs skipped: UNICODE_UCD_DIR lacks
  WordBreakProperty.txt), and all 1 version bug(s) were caught". Before
  6548760 this directory skipped step 6b and its 23 plants.
- **Without fixtures** (4 min 8 s): as before, the word step, the word
  plants and the UCD plants reported themselves skipped.

Checks by hand, not in the check script: built against the code of
3498304, the new `tests/word.rs` failed at the time budget after 31 s
(the old `is_word_boundary` at every offset of the Extend run), while the
old tests passed. Of the reviewer's seven mutants that survived `--tiny`
(WB3a without Newline, WB7b accepting any letter, WB7c accepting ALetter
before the quote, FORM FEED as Other, DELETE as Format, `#` as
Extended_Pictographic, and the backward regional indicator count crossing
Other), the new tests catch all seven and the old tests none. A quadratic
iterator that rescans each Format scalar was caught too, but only after
237 s: inside one segment the iterator returns only at its end, so the
budget is checked only then. The time budget is a wall-clock bound with a
large margin (the runs take well under a second), not a proof of
linearity. Bazel was not run for this change; no proof claim changes.

**Unicode 18.0.0 graphemes, rule profile `uax29-r49` (commits 5f6d14c to
e81a8f1).** With the profiles, Indic_Conjunct_Break and GB9c added, the check
exited 0 on the code of e81a8f1 (17 min 59 s) with UNICODE_UCD_DIR holding
the ten 15.0.0 files and UNICODE_UPGRADE_UCD_DIR the 18.0.0 files (now with
DerivedCoreProperties.txt). It printed:

- **15.0.0, behaviour unchanged.** (Corrected after review: the 15.0.0
  `grapheme.txt` and `LICENSE-UNICODE` are byte-identical to base and the
  15.0.0 behaviour is unchanged, but the generated `grapheme.rs`, a verbatim
  copy of `src/grapheme.rs`, is not byte-identical to base: it gained
  `GRAPHEME_RULE_PROFILE`, `IndicConjunctBreak`, `indic_conjunct_break`, a
  fourth `State` field and the GB9c code behind `GB9C = false`. The
  `ucd_tables` line below compares this tree's two generators with each
  other, not this tree with base; the evidence against base is the
  unchanged `tests/data*.sha256` pins.) "generate_grapheme: Unicode 15.0.0, profile
  uax29-r41 (UAX #29 revision 41, no GB9c): 1851 runs, 18003 listed scalars,
  3537 Extended_Pictographic"; "grapheme.txt: OK" against the unchanged
  `tests/data-grapheme.sha256`; "grapheme crate: UNICODE_VERSION 15.0.0, rule
  profile uax29-r41"; grapheme_ucd.py "Indic_Conjunct_Break None for every
  scalar) and all 602 GraphemeBreakTest.txt lines (1716 boundaries ...)";
  "ucd_tables: all 10 tables and 4 source files are byte-identical (...
  grapheme.txt, grapheme.rs ...)"; "all 12 planted grapheme bugs were
  caught".
- **18.0.0 table and crate.** "generate_grapheme: Unicode 18.0.0, profile
  uax29-r49 (UAX #29 revision 49, GB9c): 2183 runs, 18138 listed scalars,
  2830 Extended_Pictographic, Indic_Conjunct_Break Linker 23, Consonant 913,
  Extend 2254"; "grapheme.txt: OK" against
  `versions/18.0.0/tables-grapheme.sha256`; "grapheme tiny regression tests
  passed" (the conjunct cases in seven scripts, the negative cases, the
  600-pair chain checked at every offset, the 20,000-pair and 100,000-mark
  runs); "grapheme crate of the upgrade: UNICODE_VERSION 18.0.0, rule
  profile uax29-r49".
- **Independent reference (`tests/grapheme_ucd.py ... 18.0.0`).** "Unicode
  18.0.0 grapheme files (profile uax29-r49) matched 1112064 scalar
  properties (2830 Extended_Pictographic; ... Indic_Conjunct_Break
  Consonant 913, Extend 2254, Linker 23, ...)"; "Unicode 18.0.0 rules
  reference (GB1 to GB999 with GB9c) agreed with all 853 test lines; the
  crate agreed with it on 40000 seeded strings (seed 20261220; 19 property
  combinations, 49 scalars; 257616 boundaries) and matched the 26 GB9c lines
  of fixtures/grapheme-gb9c-18.0.0.txt". The crate also passed all 853 lines
  directly (iterators, counts, cursor and boundary test at every offset).
  The reference is unproved Python, trusted because it reproduces all 853
  lines; agreement on the sample is a test, not a proof.
- **Planted GB9c bugs.** "the unchanged 18.0.0 grapheme copy (profile
  uax29-r49) passed and all 10 planted GB9c bugs were caught by
  grapheme_check --tiny": the linker not required, InCB=Extend not skipped,
  the run never ending, every Other scalar a consonant, ZWNJ continuing the
  run, the backward read stopping at InCB=Extend, the backward read crossing
  a SpacingMark, `is_grapheme_boundary` never reading back, GB9c off under
  profile `uax29-r49`, and U+094D losing Linker in the table. Before the
  fixed case `क्ि़ष` was added, the SpacingMark crossing passed `--tiny`.
- **Tools.** "version_diff: the model of Unicode 15.0.0 [and 18.0.0] matched
  the built library on 1112064 scalars for ... the grapheme properties
  (Indic_Conjunct_Break included)"; the report lines quoted in USAGE.md
  (profiles 0 of 602 and 0 of 853 wrong, the gap 26 of 853); "listing
  written (1480366 bytes, SHA-256 84eaf88a...)" and
  "version-diff-15.0.0.json: OK" against the repinned
  `versions/18.0.0/reports.sha256` (that listing reused a key with a new
  meaning; it was superseded by the additive listing `516ea6fb...`, see
  "Review fixes" below); "ucd_tools: refusals: all 27 altered,
  missing or wrong-version inputs were refused"; "the constructed 15.0.0
  alteration gave the expected report (every class of 9 properties ...)";
  "all 19 UCD tool bugs by tests/ucd_tools.py". The other planted counts are
  unchanged (11, 3, 1, 12 and 4, 1 and 3, 12, 19, 3, 5, 2, 1).

*Historical note (at that earlier 18.0.0 grapheme milestone):* GB9c was
tested, not yet proved (`unicode_bounds` was unchanged at that commit and
`pair_joins` covered GB3 to GB9b only). GB9c, GB11, GB12–GB13, ordered
combinations, and cursor primitives have since been proved and linked (see the
current status matrix at the top of this file).

**Review fixes to the 18.0.0 graphemes (commits 71d39ee to 877382e).** The
check exited 0 on commit 877382e with a clean tree (the log's first lines:
"tree: commit 877382e4a6aa..." and an empty `git status --short`), both with
UNICODE_UCD_DIR and UNICODE_UPGRADE_UCD_DIR set (17 min 41 s) and with
neither set (4 min 19 s). From the run with both set:

- **GB9c where a conjunct ends.** New fixed cases: KA VIRAMA SSA | KA, a
  chain followed by a consonant, a linker after a linker (U+1CF5, U+11A3A,
  line 177 of the 18.0.0 GraphemeBreakTest.txt) and line 865 of that file.
  "the unchanged 18.0.0 grapheme copy (profile uax29-r49) passed and all 12
  planted GB9c bugs were caught by grapheme_check --tiny": the ten above
  and two that passed `--tiny` before these cases (a joined consonant
  continuing the run, consistently in the iterator, the backward read and
  the cursor; any Indic_Conjunct_Break value but None joining after the run).
  The 15.0.0 crate passes the same cases ("grapheme tiny regression tests
  passed", "all 12 planted grapheme bugs were caught").
- **One Unicode data version per output directory.** "ucd_tools: refusals:
  all 12 runs into a directory holding output of another Unicode version (or
  a lib.rs stating none) were refused and changed no file; the same version
  was accepted again"; the 27 input refusals are unchanged.
- **Additive version_diff listing.** "listing written (1480445 bytes, SHA-256
  516ea6fb...)" and "version-diff-15.0.0.json: OK" against the repinned
  `versions/18.0.0/reports.sha256`; ucd_tools "reported both grapheme
  profiles supported (0 wrong lines) and the 26 gap lines of the fixture, and
  its listing (1480445 bytes) matched its pin". A structural comparison by
  hand of this listing with the reviewed one (`b68c4e82...`) found only
  added keys (`grapheme_rules.profiles`, DerivedCoreProperties.txt among
  the 18.0.0 inputs, the `indic_conjunct_break` property).
- **Planted tool bugs.** "all 22 UCD tool bugs by tests/ucd_tools.py" (the 19
  before, the refusal to mix versions removed from `generate_grapheme.py`
  and from `generate_ucd.py`, and `grapheme_rules.NEW` repurposed). The other
  planted counts are unchanged (11, 3, 1, 12 and 4, 1 and 3, 12, 19, 3, 5,
  2, 1).
- **DerivedCoreProperties.txt.** Checked by hand, not by the check script:
  step 10 run on an 18.0.0 directory without that file exited 0 and ran
  the transform part ("tiny regression tests passed", "UNICODE_VERSION of
  the upgrade: 18.0.0", tests/ucd.py and "the model of Unicode 18.0.0
  matched the built library on 1112064 scalars for nfc, ..."), and printed
  that the grapheme crate, its planted bugs and the report were skipped,
  naming the file.

After that run one more code line changed: the skip message of step 10 now
also names DerivedCoreProperties.txt when it is missing (a branch only the
run with neither variable reaches); the run with neither variable was
repeated on the final commit. No proof claim changes; Bazel was not run.

**Unicode 18.0.0 word boundaries, word rule profile `uax29-r49` (commits
d8cb94c to 71af2a8).** The word rules of UAX #29 revision 49 are those of
revision 41 (USAGE.md, Word rule profiles, lists every difference of the two
word sections; none is in a rule), so the 18.0.0 crate is the same code with
the 18.0.0 table and two constants. `check-with-rattle.sh` on 71af2a8 with
both fixture variables, from a clean generate (exit 0, 18 min 48 s), printed:

- **15.0.0 table and behaviour unchanged.** "word.txt: OK" against
  `tests/data-word.sha256`; "word crate: UNICODE_VERSION 15.0.0, word rule
  profile uax29-r41"; "ucd_tables: all 10 tables and 4 source files are
  byte-identical (..., word.txt, word.rs)" (this compares the output of
  generate_ucd.py with that of generate_word.py in the same run, not with
  earlier output). Only `word.txt` and `LICENSE-UNICODE` are byte-identical
  to the output before this slice: the 15.0.0 `word.rs` is a verbatim copy
  of the new `src/word.rs`, with rewritten doc comments and one additive
  public const (`WORD_RULE_PROFILE`), no code change, and the generator's
  summary line gained a suffix (USAGE.md, Word boundaries, Generating). The
  15.0.0 word_ucd line "all 1823 WordBreakTest.txt
  lines (6244 boundaries, exact byte offsets and segment counts); the rules
  reference reproduced every line, and the crate equalled it on 30000
  sampled strings (seed 20261220, pool of 113 scalars) and 35 fixed texts".
  The sample pool grew (from 27 extra scalars to 57: the scalars whose values
  differ between the versions and the parts of Indic conjuncts), so the
  15.0.0 sample differs from earlier logs.
- **18.0.0 crate.** "generate_word: 2237 runs, 38516 listed scalars, 2830
  Extended_Pictographic (Unicode 18.0.0, profile uax29-r49, UAX #29
  revision 49)"; "word.txt: OK" against
  `versions/18.0.0/tables-word.sha256`; "word tiny regression tests passed";
  "word crate of the upgrade: UNICODE_VERSION 18.0.0, word rule profile
  uax29-r49"; "Unicode 18.0.0 word files (profile uax29-r49) matched 1112064
  scalar properties (2830 Extended_Pictographic; ...) and all 1944
  WordBreakTest.txt lines (6588 boundaries, exact byte offsets and segment
  counts); the rules reference reproduced every line, and the crate equalled
  it on 30000 sampled strings (seed 20261220, pool of 113 scalars) and 35
  fixed texts".
- **Word boundaries inside clusters.** 15.0.0: "in 3296 of 31864 texts (1
  of 1823 WordBreakTest.txt lines)"; 18.0.0: "in 2258 of 31985 texts (1 of
  1944 WordBreakTest.txt lines)"; both fixtures: "all 6 examples matched the
  official test lines they cite or the rules references, and both crates".
- **Planted.** "all 8 planted word profile bugs were caught by word_check
  --tiny; the unchanged generators passed and all 3 planted generate_word.py
  bugs were caught by word_check --tiny on their 18.0.0 output"; "all 24 UCD
  tool bugs by tests/ucd_tools.py" (the 22 before and the two word profile
  bugs); the other counts unchanged (11, 3, 1, 12 and 4, 1 and 3, 3, 12 grapheme,
  19 word, 12 GB9c, 5, 2, 1).
- **Refusals.** "all 35 altered, missing or wrong-version inputs were refused"
  and "all 14 runs into a directory holding output of another Unicode
  version ... were refused" (24 and 4 without `--upgrade`, 29 and 12 with an
  18.0.0 directory lacking the word files; see the review fixes below for
  logs that name their tree).
- **Listing unchanged.** "version-diff-15.0.0.json: OK": adding the 18.0.0
  word files to the manifests did not move the pinned listing.

**Review fixes to the 18.0.0 words (commits e5c8384 to the commit that adds
this paragraph; documentation and doc comments only, no code change).**
`check-with-rattle.sh` on 75fab25 (the doc comment change to `src/word.rs`
included; the later commit changes only USAGE.md and this file), each from a
clean generate and each exit 0:

- both fixture variables (1102 s): the
  counts of the run on 71af2a8 above again, among them "all 24 UCD tool bugs
  by tests/ucd_tools.py", "all 35 altered, missing or wrong-version inputs",
  "all 14 runs into a directory holding output of another Unicode version",
  "all 19 planted word bugs" and "all 8 planted word profile bugs";
- UNICODE_UCD_DIR set and UNICODE_UPGRADE_UCD_DIR an 18.0.0 directory
  without WordBreakProperty.txt and WordBreakTest.txt (1023 s), the first run of the
  check that reaches planted.py's skip of the word profile tool bugs: "(2
  word profile tool bugs skipped: no 18.0.0 WordBreakProperty.txt)", "all 22
  UCD tool bugs by tests/ucd_tools.py (2 word profile bugs skipped: ...)",
  "the 6 cases of the 18.0.0 word rule profile skipped", "all 29 altered,
  missing or wrong-version inputs", "all 12 runs into a directory holding
  output of another Unicode version", and "The 18.0.0 word crate (word rule
  profile uax29-r49) and its planted bugs skipped: UNICODE_UPGRADE_UCD_DIR
  lacks WordBreakProperty.txt WordBreakTest.txt";
- neither variable (247 s).

`tests/ucd_tools.py --only refusals` on the final commit, each log naming its
tree: 35 and 14 with `--upgrade` and the full 18.0.0 directory,
24 and 4 without `--upgrade`, 29 and 12 with the 18.0.0
directory lacking the word files.
The cross-version word counts are summarized in USAGE.md (Word rule profiles).
No proof claim changed at that milestone.

What this shows is behavioural: every line of both official word test files,
every scalar's two properties against an independent parse, the iterator
against `next_word_boundary` and `is_word_boundary` at every byte offset of
every tested text up to 4 KiB, and agreement with an unproved rules
reference on a sample. No lemma was added, no proof claim changes, and Bazel
was not run.

**GB9c and GB11 transitions (commits 19b4f92 to the commit that adds this
paragraph).** `tests/grapheme_bridge.rs` is built against the grapheme
crate with its feature `test_bridge` (and without `unicode_bounds`, on which
it refuses to run). It compares:

- **Historical GB9c/GB11 milestone note:** at that earlier milestone,
  `tests/grapheme_bridge.rs` compared the four GB9c/GB11 copies (132,096
  comparisons) and restated GB12/GB13 in the test; it now also compares the
  remaining grapheme copies (≥67,600 extra comparisons), `regional_*`,
  `grapheme_joins`, and cursor primitives against `unicode_bounds` (see the
  current status matrix at the top of this file).
  - the four private copies with `unicode_bounds` on every input: 132,096
    comparisons;
  - the production `joins` and `advance` with a reference made of the proved
    `pair_joins`, `conjunct_*` and `pictographic_*`, on every combination of
    previous property, pictographic state, Regional_Indicator parity, linker
    flag and table value (262,144). (GB12/GB13 were restated in the test at
    that milestone and have since been proved in `proofs/Regional.antt`.)
    Until that review fix, this pass compared only the previous property,
    pictographic and linker fields of the state `advance` returns, not its
    Regional_Indicator parity. A wrong parity was then caught only by the
    pseudo-random texts. All four fields are compared since then;
- 200,000 pseudo-random texts (seed `0x5eed_2026_1220_0b9c`) drawn from a
  pool with up to eight scalars per table value. One in sixteen is long (64
  to 1,024 scalars). At each position the production state and `joins` are
  compared with `conjunct_joins_after` and `pictographic_joins_after`, the
  functions whose contracts are the declarative rules (on long texts at one
  position in 32). `grapheme_boundaries` and `is_grapheme_boundary` are
  compared at every offset with the reference.

In that `check-with-rattle.sh` run the bridge printed, for each
version:

| Version | Pool | Positions | Compared with the sequence functions | Offsets (boundary functions) | Comparisons in all |
| --- | --- | --- | --- | --- | --- |
| 15.0.0 (profile uax29-r41, GB9c off) | 99 scalars | 11,101,099 | 4,617,239 | 11,501,099 | 27,613,677 |
| 18.0.0 (profile uax29-r49, GB9c on) | 119 scalars | 11,101,099 | 4,617,239 | 11,501,099 | 27,613,677 |

The positions are the same in both versions even though the texts differ.
Characters are drawn by scalar from each version's pool (99 and 119
scalars). But the text lengths, the number of random draws per character
(two) and the one-in-32 choices on long texts do not depend on the pool. The comparisons in all are the 132,096 copy
comparisons, the 262,144 state combinations and the per-position and
per-offset comparisons. Under 15.0.0 the GB9c comparisons hold trivially for
`joins` (GB9C is false), but the copies and `conjunct_joins_after` are still
compared.

Six grapheme bridge plants (`tests/planted.py --grapheme-bridge`) were each
caught on both versions in that run. A seventh,
`gbridge_advance_odd_ignores_parity`, was added with commit 4e79ae3.
Together they:

- drop the linker condition or the Extend case of a copy;
- let any Extend continue the pictographic chain;
- let `pictographic_joins` ignore the state;
- make `joins` ignore whether the next scalar is ExtPict;
- make `advance` drop the pictographic flag;
- (the seventh) make `advance` set the Regional_Indicator parity at every
  Regional_Indicator. It runs the bridge on no pseudo-random texts, so only
  the exhaustive pass can catch it. Before that fix it was NOT CAUGHT. The
  same plant was caught by
  the texts at tests/grapheme_bridge.rs:215 when run on 2,000 of them. After
  the fix all
  7 of 7 were caught on both versions, the seventh at
  tests/grapheme_bridge.rs:125.

`check-with-rattle.sh` on commit 0c81a1d, from a clean generate, exited 0
with both fixture variables set in 18 min 57 s (nothing skipped). For each
version it printed "states: production advance (all four fields) and joins
agreed with the proved transitions (Regional_Indicator parity restated) on
all 262144 (state, value) combinations", the same 11101099 positions and
27613677 comparisons as above, and "all 7 planted grapheme bridge bugs were
caught by grapheme_bridge". With neither variable set it exited 0 in 4 min
13 s, each step
without its files reported as skipped.

The twelve GB9c and GB11 plants of `GRAPHEME_PLANTS`, retargeted to the
copies, were still caught (12 of 12 on 15.0.0, 12 of 12 under
`--grapheme-profile` on 18.0.0).

The linked grapheme self-check (feature `unicode_bounds`) passed the fixed
tests and `tests/grapheme_ucd.py` for 15.0.0 (602 lines, 1,716 boundaries,
30,000 seeded strings) and for 18.0.0 (853 lines, 2,400 boundaries, 40,000
seeded strings, 26 GB9c lines). The bridge refused the linked build. All of
this is agreement, not proof.

`check-with-rattle.sh` runs these steps in steps 6 and 10. On commit db4448c
(before this paragraph's counts were written; later commits change only this
file), from a clean generate, it exited 0:

- with both fixture variables set in 18 min 50 s. Nothing was skipped. The
  linked grapheme self-check matched 1,112,064 scalar properties in each
  version. For 15.0.0 it agreed with all 602 test lines and 30,000 seeded
  strings; for 18.0.0 with all 853 lines, 40,000 seeded strings and the 26
  GB9c lines. Both linked bridges refused. As in the adapter's bridge
  step, the refusal is an abort, which bash reports as "Illegal
  instruction (core dumped)"; the script requires the refusal message;
- with neither variable in 4 min 8 s. The grapheme crate, and
  with it the bridge and the linked grapheme build, were skipped for want
  of fixtures, as before; the script printed which files were missing.

**Lookup change and forward cursors (commits f68e556 to the commit that adds
this paragraph).** `floor` compares keys as ASCII bytes (unproved, (c)); the
grapheme and word crates gain `grapheme_boundaries_from` and
`word_boundaries_from` (unproved, (c)); `next_grapheme_boundary` and
`next_word_boundary` now return the first item of those cursors, with the
same results. Tests added:

- `table_lookup_edges` in `tests/main.rs` (`--tiny`): the first and last
  rows and the gaps of the property, NFKD, NFD, fold, digit and pair tables
  (for example U+0000, U+10FFFF, U+00A0, U+2FA1D, U+1FBF9 and U+1FBFA,
  ";" U+0338 against "<" U+0338). Every scalar still goes through
  `tests/compare.py` and `tests/ucd.py` unchanged.
- Four planted lookup bugs, caught by `--tiny` (log lines
  "lookup_first_key_refused ... caught tests/main.rs:111", ":96", ":94",
  ":270").
- In `tests/grapheme.rs` and `tests/word.rs`: for every text up to 4 KiB,
  the cursor from every byte offset equals the iterator's boundaries at or
  after it (none past the end); up to 256 bytes it also equals repeated
  `next_*_boundary` calls, and a clone continues identically; fixed cases
  for flags, a ZWJ sequence and "ab cd"; a grapheme cursor over 100,000
  regional indicators from offset 4 within a 30 s budget. Through the
  `--ucd` modes this covers every GraphemeBreakTest.txt and
  WordBreakTest.txt line and the seeded strings of both versions. Five
  planted cursor bugs (three grapheme, two word) are caught.

`check-with-rattle.sh` on commit 99cc04f (later commits change only this
file), from a clean generate, exited 0:

- with both fixture variables set in 952 s, nothing skipped:
  "planted: the unchanged copy passed and all 15 planted bugs were caught by
  --tiny"; "all 15 planted grapheme bugs were caught by grapheme_check
  --tiny"; "all 21 planted word bugs were caught by word_check --tiny"; "all
  12 planted GB9c bugs"; "all 8 planted word profile bugs"; "all 5 UCD
  generator bugs were caught ..., all 2 version_diff bugs by --cross-check,
  all 24 UCD tool bugs by tests/ucd_tools.py, and all 1 version bug(s)";
  "ucd_tables: all 10 tables and 4 source files are byte-identical";
- with neither variable in 174 s: "all 15 planted bugs
  were caught by --tiny"; the grapheme, word, UCD and upgrade steps were
  skipped for want of fixtures, and the script named the missing files.

`python3 -I tests/qualify_fixed.py unicode`: "all 300 cases passed";
`tests/bench_refusal.py`: "all 14 bench writers refused an existing output"
(subsequently "all 15
bench writers refused an existing output with exit 2 and changed nothing;
corpus.py wrote a new directory; ab.py's parity check passed 3 cases").
The A/B benchmark (`bench/ab.py`, USAGE.md, Measured lookup change and
cursors) found every dumped output of the old adapter, the engine and this
change equal, by SHA-256 per record, on 8 corpora in dev and at `-O3`
(where CPython checked only the old
adapter's dev build), and again on 11 corpora with every build of every tree
checked against CPython; it is a
benchmark run by hand, not part of `check-with-rattle.sh`.

The measurements in USAGE.md also check every output length against CPython.
The short-input run (`bench/run_short.sh`, USAGE.md, Short inputs) found every
old-API function byte-identical to the baseline 7dde8f5 on 1,024 short items
(32 dumps compared, each 2,304 records for one class of 256 items); it is a benchmark run by
hand, not part of `check-with-rattle.sh`.
They give an empirical check of the allocation bound on one worst-case input.

**Migration report (commits f1ed441 to the commit that adds this
paragraph).** `migration_report.py` and `tests/migration_probe.rs` are new
and unproved ((c)); they change no library code, table or pin. Tests:

- `tests/migration_fixed.py`: "all 5574 cases passed (33 logic, 4550
  report, 984 reference against generate_ucd.py's model, 7 refusals)". The
  report cases recompute every listed result, flag, category list,
  newly assigned scalar and equality pair from fresh runs of the two probes
  (whole strings, pair by pair); the reference cases compare the 15.0.0 and
  18.0.0 `nfc`, `nfd`, `nfkc`, `nfkd`, `casefold` and `nfkc_then_casefold`
  results of the 82 keys with `generate_ucd.py`'s model, which is the
  generators' own model, not independent evidence about the data.
- Seven planted report bugs, all caught by it ("planted: the unchanged
  migration report passed and all 7 planted migration report bugs were
  caught by tests/migration_fixed.py"): casefold under normalization, a word
  boundary change under classification, a whole-string change derived from
  per-scalar results, string equality derived from per-scalar agreement,
  separated and newly colliding pairs swapped, the fixture digest unchecked,
  the probe's version unchecked.
- The listing (512,139 bytes) matched `versions/18.0.0/migration.sha256`
  ("migration-15.0.0-18.0.0.json: OK").
- Nothing in it is a claim about all text: its counts (82 keys, 242
  distinct scalars, 28 keys changed in at least one category, 64 newly
  colliding and 0 separated pairs over 9 key functions, 87 key results and
  20 key pairs changed with every scalar's own result unchanged) describe the
  synthetic fixture under these two builds. The 18.0.0 D145 and D146 keys it
  lists come from code with no 18.0.0 reference test.

Fixing a gap the full pass found: an earlier `qualify.py full` run
failed with "full:
section planted reported skipped: of digits.txt) skips the key's first byte."
The continuation line of the description of the planted lookup bug
`lookup_tail_key_short` (added with the lookup change) said "skips", which
the manifest reads as a skipped step; the migration section itself passed in
that run. Commit 7ea52b2 rewords the description ("ignores the key's first
byte") and adds the `plant descriptions` cases to `tests/qualify_fixed.py`:
no continuation line of any planted bug's description may match
`SKIP_LINE`. With the old wording restored in a scratch copy, the test
failed with "plant descriptions: lookup_tail_key_short has no description
or a continuation line SKIP_LINE matches".

On commit 3a03492, from a clean tree and a clean generate:

- `check-with-rattle.sh` with both fixture variables set exited 0 in
  19 min 8 s; it ran
  step 11 with the lines above;
- with neither variable set it exited 0 in 3 min 55 s; the upgrade demonstration
  and the migration report reported themselves skipped, naming the missing
  files;
- `qualify.py full` passed in 1175 s (manifest.json SHA-256
  7c51fa354f340f3a328dafd3ea4e4dd30f1c17402461a93be6c5f4f83f1e3c52): 24 of
  24 sections passed, among them `migration` with its counts; 199 of 199
  planted controls were caught (7 of them in `migration`); qualify_fixed ran
  513 cases; the tree was clean and unchanged at the end. The proof pass
  (Bazel) was not run in this round, so no strict run is recorded here.
- Earlier, `check-with-rattle.sh` with both variables and with neither exited 0.

**Migration report review fixes (commits bc80d6b to the commit that adds
this paragraph).** A review found that no test checked the report's summary
counts or printed lines, that no test refused a probe stating the right
version with another rule profile, that the listing carried no Unicode
licence, and that `--fixture` accepted only the committed fixture. All four
were reproduced before any change: with the reviewer's mutants against the
unchanged test, a printed separated total taken from the newly colliding
ones ("64 separated pairs and 64 newly colliding pairs"), a printed "16 of
82 keys changed", summary counts taken from per-scalar changes, a reversed
`whole_unchanged_scalar_changed`, a flipped segmentation list,
`unassigned_in_new` read against the old version and the word profile
comparison removed each left `tests/migration_fixed.py` passing ("all 5574
cases passed"). Changes, all in Python
(unproved, (c) and (d)):

- `migration_report.py`: a `licence` field (LICENSE-UNICODE's text and
  SHA-256), the given fixture's name in the listing, `--fixture-pin
  PIN_FILE`, and a refusal of a malformed pin file. The listing moved only
  by the licence field (514,485 bytes; repinned in
  `versions/18.0.0/migration.sha256`).
- `tests/migration_fixed.py`: "all 6213 cases passed (48 logic, 5172
  report, 984 reference against generate_ucd.py's model, 9 refusals)".
  It now recomputes the summary, both versions' equality classes, the four
  demonstration lists, `unassigned_in_new`, the fixture and build facts and
  the licence, compares every printed line with lines it writes from the
  recomputation, runs `describe()` on stub probes that differ in one fact
  each, and runs a fixture of its own with its own pin. With the same eight
  reviewer mutants against the new test, every one failed it. Run against
  the unchanged report (before the tool fix), it failed on the licence and
  on the own-fixture run.
- Sixteen planted report bugs, all caught ("planted: the unchanged migration
  report passed and all 16 planted migration report bugs were caught by
  tests/migration_fixed.py").
- `qualify.py` now requires the exact pinned-fixture value of every count
  the `migration` section records.

`version_diff.py`'s listing has the same licence gap and was not changed in
this round (its listing pin is from an earlier round).

On commit ad9a4e3, from a clean tree and a clean generate, run
concurrently:

- `check-with-rattle.sh` with both fixture variables set ran to its last
  step in 19 min 14 s:
  the listing "wrote migration-15.0.0-18.0.0.json (514485 bytes, SHA-256
  2077b9b4...)", "migration-15.0.0-18.0.0.json: OK", "migration_fixed: all
  6213 cases passed", and all 16 planted migration report bugs caught;
- with neither set it ran to its last step in 3 min 40 s, the upgrade and the
  migration report reported skipped, naming the missing files. (The script
  runs under `set -euo pipefail`; the driver did not record its exit
  status separately);
- `qualify.py full` passed in 1210 s (manifest.json SHA-256
  b1860d3d3929268b18fa0c0de8540c526e3708b149850bdba12feae8840a9952): 24 of
  24 sections, 208 of 208 planted controls (16 in `migration`), 546
  qualify_fixed cases, 45 qualification plants, the tree clean at the end;
  its `migration` section met every new exact expectation (keys 82,
  scalars 242, keys_with_newly_assigned 17, separated_pairs 0,
  newly_colliding_pairs 64, keys_changed 28, whole_unchanged_scalar_changed
  7, segmentation counts 0 and 9, and the seventeen per-function counts as
  printed above). The proof pass was not run (no proof file changed).

These tests do not prove all sequences, locale-specific behaviour or the
allocation bound, and they do not show readiness for release. No reviewed lock
or baseline outside `unicode/` was modified.
