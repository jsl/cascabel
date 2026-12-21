"""Planted bugs: the fixed regression tests (`--tiny`) must fail on each.

Usage: python3 -I tests/planted.py GENERATED_DIR OUT_DIR
       python3 -I tests/planted.py --grapheme-profile GENERATED_18_DIR OUT_DIR
       python3 -I tests/planted.py --word-profile GENERATED_18_DIR OUT_DIR
       python3 -I tests/planted.py --qualify OUT_DIR
       python3 -I tests/planted.py --grapheme-bridge GENERATED_GRAPHEME_DIR OUT_DIR
       python3 -I tests/planted.py --migration OLD_PROBE NEW_PROBE OUT_DIR
with RATTLE (or RATTLE_CHECKOUT) set. The third form runs only the word bugs of what differs
between the two word rule profiles (WORD_PROFILE_PLANTS: the version and profile lines and the
18.0.0 data), planted in the word.rs or word.txt of a Unicode 18.0.0 word crate (profile
uax29-r49, with the 18.0.0 grapheme crate beside it), each of which must fail `word_check --tiny`;
with UNICODE_UPGRADE_UCD_DIR holding the 18.0.0 files, also WORD_GENERATOR_PLANTS, planted in a
copy of generate_word.py, whose 18.0.0 output (generate_ucd.py 18.0.0 --grapheme --word) must
fail `word_check --tiny`. The second form runs only the GB9c bugs (GRAPHEME_PROFILE_PLANTS),
planted in the grapheme.rs or grapheme.txt of a Unicode 18.0.0 grapheme crate (profile uax29-r49),
each of which must fail `grapheme_check --tiny` built against it. GENERATED_DIR is the output of generate.py, already checked
against the pinned checksums. For each bug, a copy of it is changed (a table or the copied
lib.rs), the check binary is rebuilt from that copy and `--tiny` is run. The unchanged copy must
pass first. Nothing in the repository is modified. Exit status 0 means the unchanged copies
passed and every planted bug was caught.

When GENERATED_DIR also holds the output of the opt-in generate_grapheme.py (grapheme.rs and
grapheme.txt), the grapheme bugs below are planted the same way in grapheme.rs or grapheme.txt
and must each fail `grapheme_check --tiny` (tests/grapheme.rs). Otherwise they are reported as
skipped.

When GENERATED_DIR also holds the output of the opt-in generate_word.py (word.rs and word.txt)
and of generate_grapheme.py (tests/word.rs uses the grapheme crate to compare), the word bugs
below are planted in word.rs or word.txt and must each fail `word_check --tiny` (tests/word.rs).
Otherwise they are reported as skipped.

The bridge bugs below are planted in the adapter's own copies of the helpers that unicode_bounds
proves, and must each make the agreement test (tests/bridge.rs, `unicode_bridge`) fail: either a
failed comparison in tests/bridge.rs or an overflow panic in the copied lib.rs on the bridge's
inputs. The unchanged copy must pass it first.

The alloc bugs below loosen the early output check of the bounded API, which no fixed test can
see (the call is refused with OutputTooLong either way, only later). Each must make the peak-RSS
test (tests/alloc.py) report an edge case TOO HIGH; the unchanged copy must pass it first.

The caseless bugs below are planted in the copied lib.rs (or, for the identifier bugs, also in
nfkc_cf.txt) and must each fail `caseless_check --tiny` (tests/caseless.rs). The identifier bugs
run only when GENERATED_DIR holds the output of the opt-in generate_nfkc_casefold.py
(nfkc_cf.txt and nfkc_cf_values.txt), with caseless_check built with the feature nfkc_casefold;
otherwise they are reported as skipped. The caseless alloc bug makes a bounded key build its
scratch before measuring the key, which no fixed test can see; tests/caseless_alloc.py must
report an early case TOO HIGH. With the NFKC_CF tables, the identifier alloc bugs remove or
loosen the early output check of the bounded identifier key or match (refused either way, only
later); tests/caseless_alloc.py --identifier must report an Identifier early, first or second
case TOO HIGH.

The fifth form runs only the grapheme bridge bugs (GRAPHEME_BRIDGE_PLANTS), planted in the
grapheme.rs of a grapheme crate of either version (15.0.0 or 18.0.0): in its copies of the GB9c and
GB11 transitions that unicode_bounds proves, or in how `joins` and `advance` call them. Each must
make the agreement test (tests/grapheme_bridge.rs, `grapheme_bridge`, run on 2,000 sequences, or
on none for a plant whose `sequences` attribute says "0", so that only the exhaustive comparison of
every state and value can catch it) fail with a failed comparison in tests/grapheme_bridge.rs; the
unchanged copy must pass it first.

The fourth form runs only the qualification bugs (QUALIFY_PLANTS), planted in a copy of qualify.py,
check-with-rattle.sh, bench/, versions/ and proved/; each must fail the small fixed test its entry names:
"fixed" is tests/qualify_fixed.py, "bench" is tests/bench_refusal.py, run against the copy (the
unchanged copy must pass both first). It needs no Rattle build and no generated directory.

The sixth form runs only the migration report bugs (MIGRATION_PLANTS), planted in a copy of
migration_report.py (with the files it reads: generate_ucd.py, generate_grapheme.py,
generate_word.py, src/, versions/, LICENSE-UNICODE and the fixture
tests/fixtures/migration-keys.txt with its pin). OLD_PROBE and NEW_PROBE are migration_probe builds of Unicode 15.0.0 and 18.0.0, and
UNICODE_UCD_DIR and UNICODE_UPGRADE_UCD_DIR hold the two versions' files. Each bug must make
tests/migration_fixed.py, run against the planted copy, fail with a "migration_fixed: FAILED"
line; the unchanged copy must pass it first.

The UCD bugs below are planted in a copy of generate_ucd.py or version_diff.py (with the files
they read: src/, versions/, generate_grapheme.py, LICENSE-UNICODE), when UNICODE_UCD_DIR holds
every file of versions/15.0.0/sources.sha256 but WordBreakProperty.txt (which only --word reads;
without it the two tool bugs that only its --word cases catch are reported as skipped). A
generator bug must be caught as its entry says: "tables" by tests/ucd_tables.py (the 15.0.0
output differs byte for byte from GENERATED_DIR, the CPython output), or "generator" by an assertion of generate_ucd.py itself. A version_diff.py bug
must make `version_diff.py --cross-check 15.0.0` fail against GENERATED_DIR's unicode_check and
grapheme_check. A UCD tool bug must make the section of tests/ucd_tools.py named in its entry
fail (run against the planted copy; the unchanged copy must pass every section). The version bug
needs UNICODE_UPGRADE_UCD_DIR (the 18.0.0 files): the library built from the planted copy's
18.0.0 output must not report UNICODE_VERSION 18.0.0. Each unchanged copy must pass first.
Without the files they are reported as skipped.
"""

import os
import re
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def replace_once(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise SystemExit(f"planted: {old!r} does not occur exactly once in {path.name}")
    path.write_text(text.replace(old, new))


def rows(path, width):
    text = path.read_text()
    return [text[i:i + width] for i in range(0, len(text), width)]


def wrong_fi(d):
    """NFKC table: U+FB01 LATIN SMALL LIGATURE FI maps to "fl" instead of "fi"."""
    for row in rows(d / "nfkd.txt", 14):
        if row.startswith("00fb01"):
            start, length = int(row[6:12], 16), int(row[12:], 16)
            values = bytearray((d / "values.txt").read_bytes())
            if values[start:start + length] != b"fi":
                raise SystemExit("planted: unexpected U+FB01 mapping")
            values[start + 1:start + 2] = b"l"
            (d / "values.txt").write_bytes(values)
            return
    raise SystemExit("planted: no U+FB01 row")


def drop_circled_one(d):
    """NFKC table: the compatibility mapping of U+2460 CIRCLED DIGIT ONE is missing."""
    kept = [r for r in rows(d / "nfkd.txt", 14) if not r.startswith("002460")]
    (d / "nfkd.txt").write_text("".join(kept))


def nd_off_by_one(d):
    """Nd lookup: the run test admits an eleventh code point (`< 10` became `<= 10`)."""
    replace_once(d / "lib.rs", "if cp >= zero && cp - zero < 10 {", "if cp >= zero && cp - zero <= 10 {")


def drop_arabic_indic(d):
    """Nd table: the Arabic-Indic run (U+0660..U+0669) is missing."""
    kept = [r for r in rows(d / "digits.txt", 6) if r != "000660"]
    (d / "digits.txt").write_text("".join(kept))


def nfc_uses_compatibility(d):
    """NFC decomposes with the compatibility table."""
    replace_once(d / "lib.rs", "        mapping_in(NFD, NFD_VALUES, ch)\n", "        mapping(NFKD, ch)\n")


def recompose_exclusion(d):
    """Composition: U+0915 U+093C recomposes to the excluded U+0958 DEVANAGARI LETTER QA."""
    pairs = rows(d / "pairs.txt", 18) + ["00091500093c000958"]
    (d / "pairs.txt").write_text("".join(sorted(pairs)))


def budget_off_by_one(d):
    """Budget check: an output exactly at the limit is refused."""
    replace_once(d / "lib.rs", "add <= limit && used <= limit - add", "add <= limit && used < limit - add")


def blocking_ignores_equal_class(d):
    """Composition: a kept mark of the same class no longer blocks (`last_ccc < cur_ccc` became `<=`)."""
    replace_once(d / "lib.rs", "has_starter && (last_ccc == 0 || last_ccc < cur_ccc)", "has_starter && last_ccc <= cur_ccc")


def hangul_t_range_short(d):
    """Composition: the Hangul T range stops before U+11C2 (`..=` became `..`)."""
    replace_once(d / "lib.rs", "(0x11a8..=0x11c2)", "(0x11a8..0x11c2)")


def ascii_output_unchecked(d):
    """Budget check: the ASCII fast path of Nfc and Nfkc ignores the output limit."""
    replace_once(d / "lib.rs", "if !fits(0, text.len(), limits.max_output_bytes) {", "if false {")


def output_precheck_too_strict(d):
    """Budget check: decomposed scalars are checked against the output limit one per byte."""
    replace_once(d / "lib.rs", "const MAX_DECOMPOSED_PER_OUTPUT_SCALAR: usize = 4;",
                 "const MAX_DECOMPOSED_PER_OUTPUT_SCALAR: usize = 1;")


def output_precheck_too_loose(d):
    """Alloc: the early check allows 5 decomposed scalars per output byte instead of 4."""
    replace_once(d / "lib.rs", "const MAX_DECOMPOSED_PER_OUTPUT_SCALAR: usize = 4;",
                 "const MAX_DECOMPOSED_PER_OUTPUT_SCALAR: usize = 5;")


ALLOC_PLANTS = [output_precheck_too_loose]


def gb11_missing(d):
    """Grapheme GB11: an emoji ZWJ sequence no longer joins."""
    replace_once(d / "grapheme.rs", "cur_val & PICTOGRAPHIC_ITEM) {\n        return true; // GB11",
                 "cur_val & PICTOGRAPHIC_ITEM) {\n        return false; // GB11")


def gb12_ignores_parity(d):
    """Grapheme GB12/GB13: every Regional_Indicator joins the previous one (no pairing)."""
    replace_once(d / "grapheme.rs", "    regional_joins(p, odd_regional, c) // GB12, GB13",
                 "    p == REGIONAL_INDICATOR && c == REGIONAL_INDICATOR // GB12, GB13")


def gb9_extend_breaks(d):
    """Grapheme GB9: Extend no longer joins the scalar before it."""
    replace_once(d / "grapheme.rs", "    cur == EXTEND || cur == ZWJ ||", "    cur == ZWJ ||")


def gb3_crlf_breaks(d):
    """Grapheme GB3: CR LF is split."""
    replace_once(d / "grapheme.rs", "return true; // GB3", "return false; // GB3")


def gb9b_prepend_ignored(d):
    """Grapheme GB9b: Prepend no longer joins the scalar after it."""
    replace_once(d / "grapheme.rs", "cur == SPACINGMARK || prev == PREPEND", "cur == SPACINGMARK")


def gb8_lvt_joins_v(d):
    """Grapheme GB8: LVT and T also join a following V."""
    replace_once(d / "grapheme.rs", "if (prev == LVT || prev == T) && cur == T {",
                 "if (prev == LVT || prev == T) && (cur == T || cur == V) {")


def backward_regional_parity(d):
    """Grapheme cursor: the backward count of Regional_Indicator starts at odd."""
    replace_once(d / "grapheme.rs", "    let mut odd_regional = false;\n    if p == REGIONAL_INDICATOR {",
                 "    let mut odd_regional = true;\n    if p == REGIONAL_INDICATOR {")


def gb11_extend_starts_chain(d):
    """Grapheme GB11: Extend after any scalar, not only after Extended_Pictographic, starts the chain."""
    replace_once(d / "grapheme.rs", "} else if item == EXTEND && pictographic == 1 {", "} else if item == EXTEND {")


def backward_extend_scan_crosses_spacingmark(d):
    """Grapheme cursor: the backward GB11 scan reads through SpacingMark as if it were Extend."""
    replace_once(d / "grapheme.rs", "            if v & 15 != EXTEND {\n                break;",
                 "            if v & 15 != EXTEND && v & 15 != SPACINGMARK {\n                break;")


def backward_regional_scan_crosses_extend(d):
    """Grapheme cursor: the backward Regional_Indicator count reads through Extend."""
    replace_once(d / "grapheme.rs", "            if value(c) & 15 != REGIONAL_INDICATOR {\n                break;",
                 "            if value(c) & 15 != REGIONAL_INDICATOR && value(c) & 15 != EXTEND {\n"
                 "                break;")


def zwj_table_other(d):
    """Grapheme table: U+200D ZERO WIDTH JOINER is Other instead of ZWJ."""
    text = (d / "grapheme.txt").read_text()
    if text.count("00200d05") != 1:
        raise SystemExit("planted: no U+200D ZWJ record")
    (d / "grapheme.txt").write_text(text.replace("00200d05", "00200d00"))


def pictographic_flag_dropped(d):
    """Grapheme table: the run holding U+1F4BB loses Extended_Pictographic."""
    records = rows(d / "grapheme.txt", 8)
    index = max(i for i, r in enumerate(records) if int(r[:6], 16) <= 0x1F4BB)
    if int(records[index][6:], 16) != 16:
        raise SystemExit("planted: U+1F4BB is not in an Extended_Pictographic run")
    records[index] = records[index][:6] + "00"
    (d / "grapheme.txt").write_text("".join(records))


def grapheme_cursor_past_end_yields_end(d):
    """Grapheme cursor: from an offset past the end it still yields the end."""
    replace_once(d / "grapheme.rs",
                 "return GraphemeBoundaries { text, pos: text.len(), state: start_state(OTHER), started: true, done: true };",
                 "return GraphemeBoundaries { text, pos: text.len(), state: start_state(OTHER), started: true, done: false };")


def grapheme_cursor_state_not_read(d):
    """Grapheme cursor: from an offset inside the text it starts from the state at the start of a
    text instead of reading the context before the offset."""
    replace_once(d / "grapheme.rs",
                 "let state = if at == text.len() { start_state(OTHER) } else { state_at(text, at) };",
                 "let state = start_state(OTHER);")


def grapheme_cursor_rereads_regional_run(d):
    """Grapheme cursor: the state is read back from the text after each Regional_Indicator (right
    answers, but quadratic in a long run of them)."""
    replace_once(d / "grapheme.rs", "            self.state = advance(self.state, cur);\n",
                 "            self.state = advance(self.state, cur);\n"
                 "            if cur & 15 == REGIONAL_INDICATOR {\n"
                 "                self.state = state_at(self.text, at + ch.len_utf8());\n            }\n")


def grapheme_cursor_next_boundary_stuck(d):
    """Grapheme cursor: next_scalar_boundary skips one extra scalar past a continuation run."""
    replace_once(d / "grapheme.rs",
                 "    while at < bytes.len() && is_utf8_continuation(bytes[at]) {\n        at += 1;\n    }\n    at",
                 "    while at < bytes.len() && is_utf8_continuation(bytes[at]) {\n        at += 1;\n    }\n"
                 "    if at > offset && at < bytes.len() {\n"
                 "        at += 1;\n"
                 "        while at < bytes.len() && is_utf8_continuation(bytes[at]) { at += 1; }\n"
                 "    }\n"
                 "    at")


GRAPHEME_PLANTS = [gb11_missing, gb12_ignores_parity, gb9_extend_breaks, gb3_crlf_breaks, gb9b_prepend_ignored,
                   gb8_lvt_joins_v, backward_regional_parity, zwj_table_other, pictographic_flag_dropped,
                   gb11_extend_starts_chain, backward_extend_scan_crosses_spacingmark,
                   backward_regional_scan_crosses_extend, grapheme_cursor_past_end_yields_end,
                   grapheme_cursor_state_not_read, grapheme_cursor_rereads_regional_run,
                   grapheme_cursor_next_boundary_stuck]


# GB9c bugs, planted in the Unicode 18.0.0 grapheme crate (profile uax29-r49) and caught by its
# fixed tests (`grapheme_check --tiny` built against it); run by --grapheme-profile.
def gb9c_linker_not_required(d):
    """Grapheme GB9c: an InCB=Consonant joins after any scalar, linker or not."""
    replace_once(d / "grapheme.rs", "    linker && i == INCB_CONSONANT\n", "    i == INCB_CONSONANT\n")


def gb9c_extend_not_skipped(d):
    """Grapheme GB9c: an InCB=Extend after the linker ends the run instead of continuing it."""
    replace_once(d / "grapheme.rs", "    i == INCB_LINKER || (i == INCB_EXTEND && linker)\n", "    i == INCB_LINKER\n")


def gb9c_run_never_ends(d):
    """Grapheme GB9c: once a linker is seen, any later scalar continues the run (no reset at InCB=None)."""
    replace_once(d / "grapheme.rs", "    i == INCB_LINKER || (i == INCB_EXTEND && linker)\n", "    i == INCB_LINKER || linker\n")


def gb9c_wrong_consonant_set(d):
    """Grapheme GB9c: every Grapheme_Cluster_Break=Other scalar counts as a consonant after the linker."""
    replace_once(d / "grapheme.rs", "if gb9c && conjunct_joins(linker, incb(cur_val))",
                 "if gb9c && linker && c == OTHER")


def gb9c_zwnj_extends(d):
    """Grapheme GB9c: Grapheme_Cluster_Break=Extend (ZWNJ included) continues the run, not InCB=Extend."""
    replace_once(d / "grapheme.rs", "let linker = GB9C && conjunct_step(state.linker, incb(cur));",
                 "let linker = GB9C && (conjunct_step(state.linker, incb(cur)) || (c == EXTEND && state.linker));")


def gb9c_backward_extend_not_skipped(d):
    """Grapheme cursor: the backward GB9c read stops at the first InCB=Extend instead of reading over it."""
    replace_once(d / "grapheme.rs", "        } else if i == INCB_EXTEND {\n            let mut at = start;",
                 "        } else if false {\n            let mut at = start;")


def gb9c_backward_scan_crosses_spacingmark(d):
    """Grapheme cursor: the backward GB9c read reads over a SpacingMark as if it were InCB=Extend."""
    replace_once(d / "grapheme.rs", "                if j != INCB_EXTEND {\n                    break;",
                 "                if j != INCB_EXTEND && value(c) & 15 != SPACINGMARK {\n                    break;")


def gb9c_cursor_skips_backward_read(d):
    """Grapheme cursor: is_grapheme_boundary never reads back for GB9c."""
    replace_once(d / "grapheme.rs", "    if conjunct\n        || (p == ZWJ && !is_control(cur & 15)",
                 "    if false\n        || (p == ZWJ && !is_control(cur & 15)")


def gb9c_profile_off(d):
    """Grapheme profile: the 18.0.0 crate states profile uax29-r49 but leaves GB9c off."""
    replace_once(d / "grapheme.rs", "const GB9C: bool = true;", "const GB9C: bool = false;")


def gb9c_virama_not_linker(d):
    """Grapheme table: U+094D DEVANAGARI SIGN VIRAMA loses Indic_Conjunct_Break=Linker."""
    records = rows(d / "grapheme.txt", 8)
    index = max(i for i, r in enumerate(records) if int(r[:6], 16) <= 0x094D)
    if records[index] != "00094d24" or not records[index + 1].startswith("00094e"):
        raise SystemExit("planted: U+094D is not a one-scalar Extend+Linker run")
    records[index] = "00094d04"
    (d / "grapheme.txt").write_text("".join(records))


def gb9c_consonant_continues_run(d):
    """Grapheme GB9c: a joined InCB=Consonant continues the run, so the next consonant joins too."""
    # Consistently in the iterator, the backward read and the cursor's fast path.
    replace_once(d / "grapheme.rs", "    i == INCB_LINKER || (i == INCB_EXTEND && linker)\n",
                 "    i == INCB_LINKER || ((i == INCB_EXTEND || i == INCB_CONSONANT) && linker)\n")
    replace_once(d / "grapheme.rs", "        } else if i == INCB_EXTEND {\n            let mut at = start;",
                 "        } else if i == INCB_EXTEND || i == INCB_CONSONANT {\n            let mut at = start;")
    replace_once(d / "grapheme.rs", "                if j != INCB_EXTEND {\n                    break;",
                 "                if j != INCB_EXTEND && j != INCB_CONSONANT {\n                    break;")
    replace_once(d / "grapheme.rs", "(incb(pv) == INCB_LINKER || incb(pv) == INCB_EXTEND)",
                 "(incb(pv) == INCB_LINKER || incb(pv) == INCB_EXTEND || incb(pv) == INCB_CONSONANT)")


def gb9c_any_incb_joins(d):
    """Grapheme GB9c: any InCB value but None joins after the run (U+1CF5 joins after a linker)."""
    # In the iterator and in the cursor's fast path.
    replace_once(d / "grapheme.rs", "    linker && i == INCB_CONSONANT\n", "    linker && i != 0\n")
    replace_once(d / "grapheme.rs", "let conjunct = GB9C && incb(cur) == INCB_CONSONANT",
                 "let conjunct = GB9C && incb(cur) != 0")


GRAPHEME_PROFILE_PLANTS = [gb9c_linker_not_required, gb9c_extend_not_skipped, gb9c_run_never_ends,
                           gb9c_wrong_consonant_set, gb9c_zwnj_extends, gb9c_backward_extend_not_skipped,
                           gb9c_backward_scan_crosses_spacingmark, gb9c_cursor_skips_backward_read, gb9c_profile_off,
                           gb9c_virama_not_linker, gb9c_consonant_continues_run, gb9c_any_incb_joins]


# Grapheme bridge bugs, planted in the grapheme crate's copies of the proved GB9c and GB11
# transitions or in the calls of `joins` and `advance`; each caught by tests/grapheme_bridge.rs
# (`grapheme_bridge 2000`) on a crate of either version; run by --grapheme-bridge.
def gbridge_conjunct_linker_not_required(d):
    """Grapheme bridge: the GB9c copy starts a conjunct at InCB=Extend without a linker."""
    replace_once(d / "grapheme.rs", "    i == INCB_LINKER || (i == INCB_EXTEND && linker)\n",
                 "    i == INCB_LINKER || i == INCB_EXTEND\n")


def gbridge_conjunct_extend_not_allowed(d):
    """Grapheme bridge: the GB9c copy ends the conjunct at InCB=Extend after the linker."""
    replace_once(d / "grapheme.rs", "    i == INCB_LINKER || (i == INCB_EXTEND && linker)\n", "    i == INCB_LINKER\n")


def gbridge_pictographic_any_extend(d):
    """Grapheme bridge: the GB11 copy lets Extend after any scalar start the chain."""
    replace_once(d / "grapheme.rs", "} else if item == EXTEND && pictographic == 1 {", "} else if item == EXTEND {")


def gbridge_pictographic_joins_any_state(d):
    """Grapheme bridge: the GB11 copy joins ExtPict after ExtPict Extend* without the ZWJ."""
    replace_once(d / "grapheme.rs", "    item >= EXTENDED_PICTOGRAPHIC && pictographic == 2\n",
                 "    item >= EXTENDED_PICTOGRAPHIC && pictographic != 0\n")


def gbridge_joins_ignores_next_pictographic(d):
    """Grapheme bridge: production joins applies GB11 without asking whether the next scalar is ExtPict."""
    replace_once(d / "grapheme.rs",
                 "if p == ZWJ && !is_control(c) && pictographic_joins(pictographic, cur_val & PICTOGRAPHIC_ITEM) {",
                 "if p == ZWJ && !is_control(c) && pictographic == 2 {")


def gbridge_advance_drops_pictographic_flag(d):
    """Grapheme bridge: production advance passes the GB11 step the property code without the ExtPict flag."""
    replace_once(d / "grapheme.rs", "pictographic_step(state.pictographic, cur & PICTOGRAPHIC_ITEM);",
                 "pictographic_step(state.pictographic, cur & 15);")


def gbridge_advance_odd_ignores_parity(d):
    """Grapheme bridge: production advance sets the Regional_Indicator parity at every RI (run on no sequences: states() alone)."""
    replace_once(d / "grapheme.rs",
                 "let odd_regional = regional_step(state.prev & 15, state.odd_regional, c);",
                 "let odd_regional = c == REGIONAL_INDICATOR;")


# Run with 0 pseudo-random sequences, so that only the exhaustive comparison of every (state, value)
# combination (states() in tests/grapheme_bridge.rs) can catch it: the sequences would catch it too.
gbridge_advance_odd_ignores_parity.sequences = "0"


def gbridge_regional_step_always_true(d):
    """Grapheme bridge: the GB12/GB13 regional_step copy ignores previous parity."""
    replace_once(d / "grapheme.rs",
                 "    cur_gcb == REGIONAL_INDICATOR && !(prev_gcb == REGIONAL_INDICATOR && odd_regional)\n",
                 "    cur_gcb == REGIONAL_INDICATOR\n")


def gbridge_grapheme_joins_ignores_gb9c_flag(d):
    """Grapheme bridge: the grapheme_joins copy ignores the gb9c flag."""
    replace_once(d / "grapheme.rs",
                 "    if gb9c && conjunct_joins(linker, incb(cur_val)) && !is_control(p) && !is_control(c) {",
                 "    if conjunct_joins(linker, incb(cur_val)) && !is_control(p) && !is_control(c) {")


def gbridge_next_scalar_boundary_stuck(d):
    """Grapheme bridge: the next_scalar_boundary copy returns offset without advancing."""
    replace_once(d / "grapheme.rs",
                 "    while at < bytes.len() && is_utf8_continuation(bytes[at]) {\n        at += 1;\n    }",
                 "    let _ = is_utf8_continuation;\n")


GRAPHEME_BRIDGE_PLANTS = [gbridge_conjunct_linker_not_required, gbridge_conjunct_extend_not_allowed,
                          gbridge_pictographic_any_extend, gbridge_pictographic_joins_any_state,
                          gbridge_joins_ignores_next_pictographic, gbridge_advance_drops_pictographic_flag,
                          gbridge_advance_odd_ignores_parity, gbridge_regional_step_always_true,
                          gbridge_grapheme_joins_ignores_gb9c_flag, gbridge_next_scalar_boundary_stuck]


def wb4_not_attached(d):
    """Word WB4: Extend, Format and ZWJ no longer attach to the item before them."""
    replace_once(d / "word.rs",
                 "fn word_advance_left(prev: u8, left: u8, cur: u8) -> u8 {\n"
                 "    let c = cur & PROPERTY;\n"
                 "    if word_is_ignorable(c) && !word_is_hard(prev) {\n",
                 "fn word_advance_left(prev: u8, left: u8, cur: u8) -> u8 {\n"
                 "    let c = cur & PROPERTY;\n"
                 "    if false {\n")


def wb4_lookahead_not_skipping(d):
    """Word WB4 in the lookahead of WB6, WB7b and WB12: Extend, Format and ZWJ are not skipped."""
    replace_once(d / "word.rs", "        if !is_ignorable(p) {\n            return p;", "        if true {\n            return p;")


def wb4_backward_not_skipping(d):
    """Word cursor: the backward read of an item does not cross Extend, Format and ZWJ."""
    replace_once(d / "word.rs", "        if is_ignorable(p) {\n            first = (p, start);",
                 "        if false {\n            first = (p, start);")


def wb6_without_lookahead(d):
    """Word WB6: a letter joins a following MidLetter or MidNumLetQ whatever comes after it."""
    replace_once(d / "word.rs", "(c == MIDLETTER || is_midnumletq(c)) && is_ahletter(next_item)",
                 "(c == MIDLETTER || is_midnumletq(c))")


def wb12_lookahead_wrong_value(d):
    """Word WB12: the lookahead after the separator accepts a letter instead of a digit."""
    replace_once(d / "word.rs", "(c == MIDNUM || is_midnumletq(c)) && next_item == NUMERIC",
                 "(c == MIDNUM || is_midnumletq(c)) && is_ahletter(next_item)")


def wb7b_without_lookahead(d):
    """Word WB7b: a Hebrew letter joins a following Double_Quote whatever comes after it."""
    replace_once(d / "word.rs", "c == DOUBLE_QUOTE && next_item == HEBREW_LETTER",
                 "c == DOUBLE_QUOTE")


def wb11_uses_last_item(d):
    """Word WB11: the digit before the separator is looked for in the last item, not the one before it."""
    replace_once(d / "word.rs", "if l2 == NUMERIC && (l == MIDNUM", "if l == NUMERIC && (l == MIDNUM")


def wb15_ignores_parity(d):
    """Word WB15/WB16: every Regional_Indicator joins the previous one (no pairing)."""
    replace_once(d / "word.rs", "c == REGIONAL_INDICATOR && odd_regional {", "c == REGIONAL_INDICATOR {")


def wb16_parity_reset_by_extend(d):
    """Word WB16: the count of Regional_Indicator restarts after an attached Extend, Format or ZWJ."""
    replace_once(d / "word.rs",
                 "fn word_advance_odd_ri(prev: u8, left: u8, odd_ri: bool, cur: u8) -> bool {\n"
                 "    let c = cur & PROPERTY;\n"
                 "    if word_is_ignorable(c) && !word_is_hard(prev) {\n"
                 "        odd_ri\n",
                 "fn word_advance_odd_ri(prev: u8, left: u8, odd_ri: bool, cur: u8) -> bool {\n"
                 "    let c = cur & PROPERTY;\n"
                 "    if word_is_ignorable(c) && !word_is_hard(prev) {\n"
                 "        false\n")


def word_backward_regional_parity(d):
    """Word cursor: the backward count of Regional_Indicator starts at odd."""
    replace_once(d / "word.rs", "    let mut odd_regional = false;\n    if left == REGIONAL_INDICATOR {",
                 "    let mut odd_regional = true;\n    if left == REGIONAL_INDICATOR {")


def wb3c_missing(d):
    """Word WB3c: ZWJ no longer joins a following Extended_Pictographic scalar."""
    replace_once(d / "word.rs", "        return Some(false); // WB3c", "        return Some(true); // WB3c")


def wb3d_missing(d):
    """Word WB3d: horizontal whitespace is split."""
    replace_once(d / "word.rs", "        return Some(false); // WB3d", "        return Some(true); // WB3d")


def wb13b_missing(d):
    """Word WB13b: ExtendNumLet no longer joins a following letter, digit or Katakana."""
    replace_once(d / "word.rs", "        return false; // WB13b", "        return true; // WB13b")


def word_katakana_not_word(d):
    """Word classification: a Katakana segment is not a word."""
    replace_once(d / "word.rs", "p == ALETTER || p == HEBREW_LETTER || p == NUMERIC || p == KATAKANA",
                 "p == ALETTER || p == HEBREW_LETTER || p == NUMERIC")


def word_table_apostrophe_other(d):
    """Word table: U+2018 and U+2019 (curly single quotation marks) are Other instead of MidNumLet."""
    text = (d / "word.txt").read_text()
    if text.count("0020180d") != 1:
        raise SystemExit("planted: no U+2018 MidNumLet record")
    (d / "word.txt").write_text(text.replace("0020180d", "00201800"))


def word_ascii_colon_midnum(d):
    """Word ASCII path: U+003A COLON is MidNum instead of MidLetter."""
    replace_once(d / "word.rs", "        b':' => MIDLETTER,", "        b':' => MIDNUM,")


def word_pictographic_flag_dropped(d):
    """Word table: the run holding U+1F4BB loses Extended_Pictographic."""
    records = rows(d / "word.txt", 8)
    index = max(i for i, r in enumerate(records) if int(r[:6], 16) <= 0x1F4BB)
    if int(records[index][6:], 16) != 32:
        raise SystemExit("planted: U+1F4BB is not in an Extended_Pictographic run")
    records[index] = records[index][:6] + "00"
    (d / "word.txt").write_text("".join(records))


def word_boundary_reads_context_first(d):
    """Word cursor: is_word_boundary reads the context back before WB3 to WB4 (right answers, but
    quadratic over every offset of a long Extend run)."""
    replace_once(d / "word.rs", "    if let Some(answer) = breaks_locally(value(before) & PROPERTY, cur) {\n"
                 "        return answer;\n    }\n    breaks(state_at", "    let _ = before;\n    breaks(state_at")


def word_iterator_recounts_regional_run(d):
    """Word iterator: the state is read back from the text after each Regional_Indicator (right
    answers, but quadratic in a long run of them)."""
    replace_once(d / "word.rs", "            self.state = advance(self.state, cur);\n",
                 "            self.state = advance(self.state, cur);\n"
                 "            if cur & PROPERTY == REGIONAL_INDICATOR {\n"
                 "                self.state = state_at(self.text, after);\n            }\n")


def word_cursor_past_end_yields_end(d):
    """Word cursor: from an offset past the end it still yields the end."""
    replace_once(d / "word.rs", "        return at_end(text.len(), true);\n", "        return at_end(text.len(), false);\n")


def word_cursor_state_not_read(d):
    """Word cursor: from an offset inside the text it starts from the state at the start of a text
    instead of reading the context before the offset."""
    replace_once(d / "word.rs", "    WordBoundaries { state: state_at(text, at), ..at_end(at, false) }\n",
                 "    at_end(at, false)\n")


WORD_PLANTS = [wb4_not_attached, wb4_lookahead_not_skipping, wb4_backward_not_skipping, wb6_without_lookahead,
               wb12_lookahead_wrong_value, wb7b_without_lookahead, wb11_uses_last_item, wb15_ignores_parity,
               wb16_parity_reset_by_extend, word_backward_regional_parity, wb3c_missing, wb3d_missing,
               wb13b_missing, word_katakana_not_word, word_table_apostrophe_other, word_ascii_colon_midnum,
               word_pictographic_flag_dropped, word_boundary_reads_context_first,
               word_iterator_recounts_regional_run, word_cursor_past_end_yields_end, word_cursor_state_not_read]


# Word bugs of what differs between the word rule profiles: each must fail the fixed tests
# (`word_check --tiny` built against a Unicode 18.0.0 word crate); run by --word-profile.
def set_word_value(d, cp, value):
    """word.txt with scalar `cp` alone given table value `value` (its run split around it)."""
    records = rows(d / "word.txt", 8)
    index = max(i for i, r in enumerate(records) if int(r[:6], 16) <= cp)
    old = records[index][6:]
    after = [] if index + 1 < len(records) and int(records[index + 1][:6], 16) == cp + 1 else [f"{cp + 1:06x}{old}"]
    if int(records[index][:6], 16) == cp:
        records[index:index + 1] = [f"{cp:06x}{value:02x}", *after]
    else:
        records[index + 1:index + 1] = [f"{cp:06x}{value:02x}", *after]
    (d / "word.txt").write_text("".join(records))


def word_profile_keeps_r41(d):
    """Word profile: the 18.0.0 crate states WORD_RULE_PROFILE uax29-r41."""
    replace_once(d / "word.rs", 'pub const WORD_RULE_PROFILE: &str = "uax29-r49";',
                 'pub const WORD_RULE_PROFILE: &str = "uax29-r41";')


def word_version_keeps_15(d):
    """Word profile: the 18.0.0 crate states UNICODE_VERSION 15.0.0."""
    replace_once(d / "word.rs", 'pub const UNICODE_VERSION: &str = "18.0.0";', 'pub const UNICODE_VERSION: &str = "15.0.0";')


def word18_prepend_still_format(d):
    """Word table 18.0.0: U+0600 ARABIC NUMBER SIGN is Format (the 15.0.0 value) instead of Numeric."""
    set_word_value(d, 0x600, 7)


def word18_cedilla_other(d):
    """Word table 18.0.0: U+00B8 CEDILLA is Other (the 15.0.0 value) instead of ALetter."""
    set_word_value(d, 0xB8, 0)


def word18_syriac_mark_format(d):
    """Word table 18.0.0: U+070F SYRIAC ABBREVIATION MARK is Format (the 15.0.0 value) instead of ALetter."""
    set_word_value(d, 0x70F, 7)


def word18_vertical_comma_midnum(d):
    """Word table 18.0.0: U+FE10 PRESENTATION FORM FOR VERTICAL COMMA is MidNum (the 15.0.0 value)."""
    set_word_value(d, 0xFE10, 15)


def word18_tham_digit_other(d):
    """Word table 18.0.0: U+19DA NEW TAI LUE THAM DIGIT ONE is Other (the 15.0.0 value) instead of Numeric."""
    set_word_value(d, 0x19DA, 0)


def word18_scissors_pictographic(d):
    """Word table 18.0.0: U+2701 UPPER BLADE SCISSORS is Extended_Pictographic (the 15.0.0 value)."""
    set_word_value(d, 0x2701, 32)


WORD_PROFILE_PLANTS = [word_profile_keeps_r41, word_version_keeps_15, word18_prepend_still_format,
                       word18_cedilla_other, word18_syriac_mark_format, word18_vertical_comma_midnum,
                       word18_tham_digit_other, word18_scissors_pictographic]


# Bugs in generate_word.py that only its 18.0.0 output shows: the crate built from a planted copy's
# generate_ucd.py 18.0.0 --grapheme --word output must fail `word_check --tiny`.
def word_generator_copies_source(d):
    """generate_word.py: the 18.0.0 word.rs is an unchanged copy of src/word.rs (15.0.0, uax29-r41)."""
    replace_once(d / "generate_word.py", "    if version == VERSION:\n        shutil.copyfile(source, out / \"word.rs\")",
                 "    if True:\n        shutil.copyfile(source, out / \"word.rs\")")


def word_generator_keeps_profile(d):
    """generate_word.py: the 18.0.0 word.rs states UNICODE_VERSION 18.0.0 but keeps profile uax29-r41."""
    replace_once(d / "generate_word.py",
                 "(PROFILE_LINE.format(PROFILES[VERSION][\"profile\"]), PROFILE_LINE.format(profile[\"profile\"]))",
                 "(PROFILE_LINE.format(PROFILES[VERSION][\"profile\"]), PROFILE_LINE.format(PROFILES[VERSION][\"profile\"]))")


def word_generator_drops_last_entry(d):
    """generate_word.py: the last data line of WordBreakProperty.txt is ignored."""
    replace_once(d / "generate_word.py", "    for first, last, name in word:\n",
                 "    for first, last, name in word[:-1]:\n")


WORD_GENERATOR_PLANTS = [word_generator_copies_source, word_generator_keeps_profile, word_generator_drops_last_entry]


def fits_sum_overflows(d):
    """Bridge: the budget check adds `used + add`, which overflows near usize::MAX."""
    replace_once(d / "lib.rs", "add <= limit && used <= limit - add", "used + add <= limit")


def fits_saturates(d):
    """Bridge: the budget check drops `add <= limit` and saturates `limit - add` at zero."""
    replace_once(d / "lib.rs", "add <= limit && used <= limit - add", "used <= limit.saturating_sub(add)")


def digit_in_run_drops_lower_check(d):
    """Bridge: the run lookup drops `cp >= zero`, so `cp - zero` underflows below the zero."""
    replace_once(d / "lib.rs", "if cp >= zero && cp - zero < 10 {", "if cp - zero < 10 {")


BRIDGE_PLANTS = [fits_sum_overflows, fits_saturates, digit_in_run_drops_lower_check]


def lookup_first_key_refused(d):
    """Table lookup: the query equal to a table's first key is answered "below the first key"."""
    replace_once(d / "lib.rs", "if high > 0 && ascii_key(bytes, 0, digits) > query {",
                 "if high > 0 && ascii_key(bytes, 0, digits) >= query {")


def lookup_query_letters_shifted(d):
    """Table lookup: the query writes the digits a to f one letter too far ('b' for 10)."""
    replace_once(d / "lib.rs", "let ascii = if digit < 10 { b'0' + digit } else { b'a' + digit - 10 };",
                 "let ascii = if digit < 10 { b'0' + digit } else { b'a' + digit - 9 };")


def lookup_pair_key_too_wide(d):
    """Table lookup: a 12-digit key read with one byte of the next field (pairs.txt)."""
    replace_once(d / "lib.rs", "return u128::from_be_bytes(word) >> (8 * (16 - digits));",
                 "return u128::from_be_bytes(word) >> (8 * (15 - digits));")


def lookup_tail_key_short(d):
    """Table lookup: the byte loop for a record too near the end for one load (only the last record
    of digits.txt) ignores the key's first byte."""
    replace_once(d / "lib.rs", "    for &b in &bytes[start..start + digits] {\n",
                 "    for &b in &bytes[start + 1..start + digits] {\n")


PLANTS = [wrong_fi, drop_circled_one, nd_off_by_one, drop_arabic_indic, nfc_uses_compatibility,
          recompose_exclusion, budget_off_by_one, blocking_ignores_equal_class, hangul_t_range_short,
          ascii_output_unchecked, output_precheck_too_strict, lookup_first_key_refused, lookup_query_letters_shifted,
          lookup_pair_key_too_wide, lookup_tail_key_short]



def caseless_skips_inner_ordering(d):
    """Caseless D145: folds the decomposition of X before putting it in canonical order."""
    replace_once(d / "lib.rs", "    let nfd = decompose_counted(text, false, decomposed_len(text, false));\n    stage(&nfd, fold_of, false)\n",
                 "    ordered(canonical_unordered(text), canonical_unordered(text).count())\n")


def caseless_compatibility_folds_once(d):
    """Caseless D146: the outer NFKD is not preceded by a second case folding."""
    replace_once(d / "lib.rs", "    stage(&inner, fold_of, true)\n}", "    stage(&inner, |_| None, true)\n}")


def caseless_compatibility_skips_first_fold(d):
    """Caseless D146: the inner NFKD is not preceded by the first case folding."""
    replace_once(d / "lib.rs", "        stage(&nfd, fold_of, true)\n", "        stage(&nfd, |_| None, true)\n")


def caseless_canonical_ascii_match_case_sensitive(d):
    """Caseless D145 match: the ASCII fast path compares case-sensitively."""
    replace_once(d / "lib.rs", "        return first.eq_ignore_ascii_case(second);\n    }\n    if canonical_unordered",
                 "        return first == second;\n    }\n    if canonical_unordered")


def caseless_compatibility_ascii_match_case_sensitive(d):
    """Caseless D146 match: the ASCII fast path compares case-sensitively."""
    replace_once(d / "lib.rs", "        return first.eq_ignore_ascii_case(second);\n    }\n    if compatibility_unordered",
                 "        return first == second;\n    }\n    if compatibility_unordered")


def caseless_default_match_prefix(d):
    """Caseless D144 match: returns true once the first folding ends, ignoring the rest of the second."""
    replace_once(d / "lib.rs", "        let x = a.next();\n        if x != b.next() {",
                 "        let x = a.next();\n        if x.is_none() {\n            return true;\n        }\n"
                 "        if x != b.next() {")


def caseless_prefilter_compares_input_lengths(d):
    """Caseless D145 match: the early test compares input byte lengths instead of key scalar counts."""
    replace_once(d / "lib.rs", "    if canonical_unordered(first).count() != canonical_unordered(second).count() {",
                 "    if first.len() != second.len() {")


def caseless_output_check_one_over(d):
    """Caseless bounded D145 key: the measured key may be one byte longer than the output limit."""
    replace_once(d / "lib.rs", "        measure(canonical_unordered(text), limits.max_output_bytes)\n    } else {",
                 "        measure(canonical_unordered(text), limits.max_output_bytes + 1)\n    } else {")


def caseless_wrong_operand(d):
    """Caseless bounded match: a second key over the output limit is reported as the first operand's."""
    replace_once(d / "lib.rs", "let b = measure_key(kind, second, limits.max_output_bytes).map_err(|e| refused(Operand::Second, e))?;",
                 "let b = measure_key(kind, second, limits.max_output_bytes).map_err(|e| refused(Operand::First, e))?;")


def caseless_utf8_second_length_unchecked(d):
    """Caseless bounded match of bytes: the second input's length is not checked before validity."""
    replace_once(d / "lib.rs", "fn utf8_pair<'a, 'b>(first: &'a [u8], second: &'b [u8], limits: Limits) -> "
                 "Result<(&'a str, &'b str), CaselessMatchError> {\n    if first.len() > limits.max_input_bytes {\n"
                 "        return Err(refused(Operand::First, BoundedError::InputTooLong));\n    }\n"
                 "    if second.len() > limits.max_input_bytes {",
                 "fn utf8_pair<'a, 'b>(first: &'a [u8], second: &'b [u8], limits: Limits) -> "
                 "Result<(&'a str, &'b str), CaselessMatchError> {\n    if first.len() > limits.max_input_bytes {\n"
                 "        return Err(refused(Operand::First, BoundedError::InputTooLong));\n    }\n"
                 "    if false {")


def caseless_hangul_count_drops_t(d):
    """Caseless: the streaming decomposition drops the trailing consonant of an LVT syllable."""
    replace_once(d / "lib.rs", "                self.jamo_count = 2;", "                self.jamo_count = 1;")


def nfd_uses_compatibility(d):
    """NFD: decomposes with the compatibility table."""
    replace_once(d / "lib.rs", "    collect(&decompose_counted(text, false, decomposed_len(text, false)))",
                 "    collect(&decompose_counted(text, true, decomposed_len(text, true)))")


def identifier_keeps_ignorables(d):
    """Caseless D147: an NFKC_Casefold mapping to nothing is treated as no mapping."""
    replace_once(d / "lib.rs", "    let start = hex(&row[12..18]) as usize;\n    Some(&NFKC_CF_VALUES",
                 "    if hex(&row[18..]) == 0 {\n        return None;\n    }\n"
                 "    let start = hex(&row[12..18]) as usize;\n    Some(&NFKC_CF_VALUES")


def identifier_ascii_match_case_sensitive(d):
    """Caseless D147 match: the ASCII fast path compares the inputs without their NFKC_Casefold mappings."""
    replace_once(d / "lib.rs", "        return same_chars(Mapped::new(first.chars(), nfkc_casefold_of), "
                 "Mapped::new(second.chars(), nfkc_casefold_of));", "        return first == second;")


def identifier_not_composed(d):
    """Caseless D147: the key is not normalized to NFC after the mapping."""
    replace_once(d / "lib.rs", "    let mut entries = stage(&nfd, nfkc_casefold_of, false);\n    compose_in_place(&mut entries);\n",
                 "    let entries = stage(&nfd, nfkc_casefold_of, false);\n")


def nfkc_cf_fullwidth_a_dropped(d):
    """NFKC_CF table: the record of U+FF21 FULLWIDTH LATIN CAPITAL LETTER A (to "a") is missing."""
    kept = [r for r in rows(d / "nfkc_cf.txt", 20) if not r.startswith("00ff2100ff21")]
    if len(kept) + 1 != len(rows(d / "nfkc_cf.txt", 20)):
        raise SystemExit("planted: no U+FF21 NFKC_CF record")
    (d / "nfkc_cf.txt").write_text("".join(kept))


def caseless_scratch_before_output_check(d):
    """Caseless alloc: the bounded key builds its stage vectors before measuring the key."""
    replace_once(d / "lib.rs", "    let measured = if kind == CaselessMatch::Canonical {\n",
                 "    let _early = if kind == CaselessMatch::Canonical { canonical_entries(text) } "
                 "else { compatibility_entries(text) };\n    let measured = if kind == CaselessMatch::Canonical {\n")


def identifier_key_skips_early_check(d):
    """Caseless alloc D147: the bounded identifier key has no early output check."""
    replace_once(d / "lib.rs", "    identifier_early_check(text, limits.max_output_bytes)?;\n", "")


def identifier_match_skips_early_check(d):
    """Caseless alloc D147: the bounded identifier match has no early output checks."""
    replace_once(d / "lib.rs", "    identifier_early_check(first, limits.max_output_bytes).map_err(|e| refused(Operand::First, e))?;\n"
                 "    identifier_early_check(second, limits.max_output_bytes).map_err(|e| refused(Operand::Second, e))?;\n", "")


def identifier_early_check_one_over(d):
    """Caseless alloc D147: the early output check admits ceil(D / 4) one byte over the limit."""
    replace_once(d / "lib.rs",
                 "fn identifier_early_check(text: &str, max_output_bytes: usize) -> Result<(), BoundedError> {\n"
                 "    let decomposed = identifier_unordered(text).count();\n"
                 "    if !decomposed_fits_output_limit(decomposed, max_output_bytes) {",
                 "fn identifier_early_check(text: &str, max_output_bytes: usize) -> Result<(), BoundedError> {\n"
                 "    let decomposed = identifier_unordered(text).count();\n"
                 "    if !decomposed_fits_output_limit(decomposed.saturating_sub(MAX_DECOMPOSED_PER_OUTPUT_SCALAR), max_output_bytes) {")


CASELESS_PLANTS = [caseless_skips_inner_ordering, caseless_compatibility_folds_once,
                   caseless_compatibility_skips_first_fold, caseless_canonical_ascii_match_case_sensitive,
                   caseless_compatibility_ascii_match_case_sensitive, caseless_default_match_prefix,
                   caseless_prefilter_compares_input_lengths, caseless_output_check_one_over, caseless_wrong_operand,
                   caseless_utf8_second_length_unchecked, caseless_hangul_count_drops_t, nfd_uses_compatibility]
# These need the opt-in NFKC_CF tables (generate_nfkc_casefold.py) and the feature nfkc_casefold.
IDENTIFIER_PLANTS = [identifier_keeps_ignorables, identifier_not_composed, nfkc_cf_fullwidth_a_dropped,
                     identifier_ascii_match_case_sensitive]
CASELESS_ALLOC_PLANTS = [caseless_scratch_before_output_check]
# These need the NFKC_CF tables too; tests/caseless_alloc.py --identifier must report an Identifier
# case refused by the early check TOO HIGH.
IDENTIFIER_ALLOC_PLANTS = [identifier_key_skips_early_check, identifier_match_skips_early_check,
                           identifier_early_check_one_over]


def nfkc_casefold_digest_unchecked(d):
    """NFKC_CF generator: the input's SHA-256 is not compared with its pin."""
    replace_once(d / "generate_nfkc_casefold.py", "    if hashlib.sha256(contents).hexdigest() != pinned_digest():",
                 "    if False:")


def nfkc_casefold_version_unchecked(d):
    """NFKC_CF generator: writes the 15.0.0 table beside a lib.rs of another Unicode version."""
    replace_once(d / "generate_nfkc_casefold.py", "    f'pub const UNICODE_VERSION: &str = \"{VERSION}\";',\n", "")


# Caught by tests/nfkc_casefold_refusals.py, run against a planted copy of the generator.
def nfkc_casefold_license_not_written(d):
    """NFKC_CF generator: writes the derived tables without LICENSE-UNICODE beside them."""
    replace_once(d / "generate_nfkc_casefold.py", '    shutil.copyfile(HERE / "LICENSE-UNICODE", out / "LICENSE-UNICODE")\n', "")


NFKC_CF_GENERATOR_PLANTS = [nfkc_casefold_digest_unchecked, nfkc_casefold_version_unchecked,
                            nfkc_casefold_license_not_written]


def nfkc_cf_generator_runs(out):
    """The NFKC_CF generator plants; returns the number of unexpected results."""
    ucd = os.environ.get("UNICODE_UCD_DIR", "")
    if not ucd or not (Path(ucd) / "DerivedNormalizationProps.txt").exists():
        print(f"planted: {len(NFKC_CF_GENERATOR_PLANTS)} NFKC_CF generator bugs skipped (UNICODE_UCD_DIR lacks "
              "DerivedNormalizationProps.txt)")
        return 0
    failures = 0
    for plant in [None, *NFKC_CF_GENERATOR_PLANTS]:
        name = plant.__name__ if plant else "unchanged-nfkc-cf-generator"
        root = out / name / "unicode"
        if root.parent.exists():
            shutil.rmtree(root.parent)
        root.mkdir(parents=True)
        for item in ["generate_nfkc_casefold.py", "src", "versions", "LICENSE-UNICODE"]:
            source = HERE.parent / item
            (shutil.copytree if source.is_dir() else shutil.copyfile)(source, root / item)
        if plant:
            plant(root)
        status, text = run([sys.executable, "-I", str(HERE / "nfkc_casefold_refusals.py"), str(root), ucd,
                            str(root.parent / "scratch")])
        caught = "refusals" if status != 0 and "nfkc_casefold_refusals: case" in text else None
        failures += report(plant, status, caught, "refusals", text.strip().splitlines()[-1:], name)
    if not failures:
        print(f"planted: the unchanged NFKC_CF generator passed and all {len(NFKC_CF_GENERATOR_PLANTS)} planted "
              f"generator bugs were caught by tests/nfkc_casefold_refusals.py")
    return failures

def range_lines_not_expanded(d):
    """UCD generator: a "<..., First>".."<..., Last>" range of UnicodeData.txt sets only its Last code point."""
    replace_once(d / "generate_ucd.py",
                 'span = range(first, cp + 1) if name.endswith(", Last>") else range(cp, cp + 1)',
                 "span = range(cp, cp + 1)")


def whitespace_without_bidi_b(d):
    """UCD generator: str.isspace omits Bidi_Class B (U+000A, U+000D, U+001C..U+001E, U+0085, U+2029)."""
    replace_once(d / "generate_ucd.py", 'self.bidi[cp] in ("WS", "B", "S")', 'self.bidi[cp] in ("WS", "S")')


def fold_simple_instead_of_full(d):
    """UCD generator: case folding takes statuses C and S (simple) instead of C and F (full)."""
    replace_once(d / "generate_ucd.py", 'if fields[1] in ("C", "F"):', 'if fields[1] in ("C", "S"):')


def exclusions_ignored(d):
    """UCD generator: CompositionExclusions.txt is not applied (U+0958 and others would recompose)."""
    replace_once(d / "generate_ucd.py", "excluded.update(code_range(fields[0]))", "pass")


def exclusions_ignored_unchecked(d):
    """UCD generator: CompositionExclusions.txt is not applied and the derived-property check is gone."""
    replace_once(d / "generate_ucd.py", "excluded.update(code_range(fields[0]))", "pass")
    replace_once(d / "generate_ucd.py", "if excluded != derived:", "if False:")


# (plant, the check that must catch it)
UCD_PLANTS = [(range_lines_not_expanded, "tables"), (whitespace_without_bidi_b, "tables"),
              (fold_simple_instead_of_full, "tables"), (exclusions_ignored_unchecked, "tables"),
              (exclusions_ignored, "generator")]


def diff_fold_after_nfc(d):
    """version_diff model: nfkc_then_casefold folds the NFC form instead of the NFKC form."""
    replace_once(d / "version_diff.py", '"nfkc_then_casefold": u.casefold(nfkc),',
                 '"nfkc_then_casefold": u.casefold(self.normalized(cp, False)),')


def diff_ignores_pictographic(d):
    """version_diff model: the grapheme property drops Extended_Pictographic."""
    replace_once(d / "version_diff.py", '("+Extended_Pictographic" if cp in self.pictographic else "")', '""')


DIFF_PLANTS = [diff_fold_after_nfc, diff_ignores_pictographic]


def digest_check_removed(d):
    """UCD generator: an input is no longer checked against its SHA-256 pin."""
    replace_once(d / "generate_ucd.py", "if hashlib.sha256(contents).hexdigest() != pins[name]:", "if False:")


def header_check_removed(d):
    """UCD generator: an input whose header names another Unicode version is accepted."""
    replace_once(d / "generate_ucd.py", "if header and header.group(2) != version:", "if False:")


def grapheme_inputs_checked_after_writing(d):
    """UCD generator: the --grapheme inputs are checked only after the transform tables are written."""
    replace_once(d / "generate_ucd.py",
                 "grapheme_module = check_grapheme_sources(version, directory) if grapheme else None",
                 "grapheme_module = None")
    replace_once(d / "generate_ucd.py",
                 "    if grapheme_module:\n        grapheme_module.generate(out, Path(directory), version)",
                 "    if grapheme:\n        check_grapheme_sources(version, directory).generate(out, Path(directory), version)")


def word_inputs_checked_after_writing(d):
    """UCD generator: the --word inputs are checked only after the transform tables are written."""
    replace_once(d / "generate_ucd.py",
                 "word_module = check_word_sources(version, directory) if word else None",
                 "word_module = None")
    replace_once(d / "generate_ucd.py",
                 "    if word_module:\n        word_module.generate(out, Path(directory), version)",
                 "    if word:\n        check_word_sources(version, directory).generate(out, Path(directory), version)")


def word_rules_any_version(d):
    """UCD generator: --word is accepted for a version whose word rules src/word.rs does not implement."""
    replace_once(d / "generate_ucd.py", "    if word and version not in WORD_RULES:", "    if False:")


def word_digest_unchecked(d):
    """generate_word.py: an input is no longer checked against its SHA-256 pin."""
    replace_once(d / "generate_word.py", "if hashlib.sha256(contents).hexdigest() != pins[path.name]:", "if False:")


def model_blocking_ignores_equal_class(d):
    """UCD model: in Ucd.normalize a mark of the same class no longer blocks composition."""
    replace_once(d / "generate_ucd.py", "(last != 0 and last < cls)", "(last != 0 and last <= cls)")


def diff_classes_swapped(d):
    """version_diff report: differences of scalars assigned in both are listed as newly_assigned and vice versa."""
    replace_once(d / "version_diff.py",
                 '("changed" if now else "unassigned_in_new") if was else '
                 '("newly_assigned" if now else "unassigned_both")',
                 '("newly_assigned" if now else "unassigned_in_new") if was else '
                 '("changed" if now else "unassigned_both")')


def diff_casefold_not_compared(d):
    """version_diff report: casefold differences are dropped."""
    replace_once(d / "version_diff.py", "            if a[p] != b[p]:",
                 '            if a[p] != b[p] and p != "casefold":')


def diff_ccc_never_changed(d):
    """version_diff report: changed canonical combining classes are never listed."""
    replace_once(d / "version_diff.py", "if o.ccc[cp] != n.ccc[cp]]", "if False]")


def diff_decomposition_never_changed(d):
    """version_diff report: changed decomposition mappings are never listed."""
    replace_once(d / "version_diff.py", "if o.decomposition.get(cp) != n.decomposition.get(cp)]", "if False]")


def diff_new_pairs_dropped(d):
    """version_diff report: new composition pairs of old scalars are never listed."""
    replace_once(d / "version_diff.py", "if (a, b) not in o.compose_pairs and o.assigned(a) and o.assigned(b)]",
                 "if False]")


def diff_new_pairs_ignore_assignment(d):
    """version_diff report: a new pair with a part unassigned in OLD is listed as a pair of old scalars."""
    replace_once(d / "version_diff.py", "if (a, b) not in o.compose_pairs and o.assigned(a) and o.assigned(b)]",
                 "if (a, b) not in o.compose_pairs]")


def diff_removed_pairs_dropped(d):
    """version_diff report: removed or retargeted composition pairs are never listed."""
    replace_once(d / "version_diff.py", "if n.compose_pairs.get((a, b)) != c]", "if False]")


def diff_expansion_ignores_bytes(d):
    """version_diff report: the largest expansion is taken in scalars, not scalars per UTF-8 byte."""
    replace_once(d / "version_diff.py", "if n * expansion[1] > expansion[0] * size:", "if n > expansion[0]:")


def grapheme_profile_any_version(d):
    """UCD generator: --grapheme is accepted for a version with no grapheme rule profile."""
    replace_once(d / "generate_ucd.py", "    if grapheme and version not in GRAPHEME_RULES:", "    if False:")


def grapheme_profile_fixture_unchecked(d):
    """UCD generator: a grapheme profile whose GraphemeBreakTest.txt is not pinned counts as complete."""
    replace_once(d / "generate_ucd.py", '    if "GraphemeBreakTest.txt" not in manifest(version, "fixtures"):',
                 "    if False:")


def diff_incb_dropped(d):
    """version_diff model: Indic_Conjunct_Break is None for every scalar."""
    replace_once(d / "version_diff.py", '"indic_conjunct_break": self.incb.get(cp, "None"),',
                 '"indic_conjunct_break": "None",')


def diff_gap_uses_new_rules(d):
    """version_diff report: the rules gap applies NEW's profile instead of OLD's (it reports no gap)."""
    replace_once(d / "version_diff.py", "grapheme_rules_failures(new, tests[new.version], old.profile[\"gb9c\"])",
                 "grapheme_rules_failures(new, tests[new.version], new.profile[\"gb9c\"])")


def diff_gap_key_repurposed(d):
    """version_diff report: grapheme_rules.NEW holds NEW's own profile result instead of OLD's rules with NEW's properties."""
    replace_once(d / "version_diff.py",
                 'new.version: {"lines": new_lines, "wrong": len(new_failures), "wrong_lines": new_failures},',
                 'new.version: {"lines": new_lines, "wrong": 0, "wrong_lines": []},')


def word_profile_fixture_unchecked(d):
    """UCD generator: a word profile whose WordBreakTest.txt is not pinned counts as complete."""
    replace_once(d / "generate_ucd.py", '    if "WordBreakTest.txt" not in manifest(version, "fixtures"):',
                 "    if False:")


def word_profile_pin_unchecked(d):
    """UCD generator: --word accepts a manifest pin that differs from generate_word.py's profile."""
    replace_once(d / "generate_ucd.py", '        if profile["pins"][name] != pins[name]:\n'
                 '            raise UcdError(f"generate_ucd: {name} pin differs between generate_word.py and "',
                 '        if False:\n'
                 '            raise UcdError(f"generate_ucd: {name} pin differs between generate_word.py and "')


def grapheme_mixes_versions(d):
    """generate_grapheme.py: writes into a directory holding output of another Unicode version."""
    replace_once(d / "generate_grapheme.py", '    refuse_mixed_versions(out, version, "generate_grapheme")\n', "")


def ucd_mixes_versions(d):
    """UCD generator: generate_ucd.py writes into a directory holding output of another Unicode version."""
    replace_once(d / "generate_ucd.py", '    mixed = load("generate_grapheme").mixed_versions(out, version)\n',
                 "    mixed = None\n")


# (plant, the section of tests/ucd_tools.py that must catch it)
TOOLS_PLANTS = [(grapheme_profile_any_version, "refusals"), (grapheme_profile_fixture_unchecked, "refusals"),
                (diff_incb_dropped, "diff"), (diff_gap_uses_new_rules, "diff"),
                (digest_check_removed, "refusals"), (header_check_removed, "refusals"),
                (grapheme_inputs_checked_after_writing, "refusals"), (word_inputs_checked_after_writing, "refusals"),
                (word_rules_any_version, "refusals"), (word_digest_unchecked, "refusals"),
                (model_blocking_ignores_equal_class, "model"),
                (diff_classes_swapped, "diff"), (diff_casefold_not_compared, "diff"), (diff_ccc_never_changed, "diff"),
                (diff_decomposition_never_changed, "diff"), (diff_new_pairs_dropped, "diff"),
                (diff_new_pairs_ignore_assignment, "diff"), (diff_removed_pairs_dropped, "diff"),
                (diff_expansion_ignores_bytes, "diff"), (grapheme_mixes_versions, "refusals"),
                (ucd_mixes_versions, "refusals"), (diff_gap_key_repurposed, "diff"),
                (word_profile_fixture_unchecked, "refusals"), (word_profile_pin_unchecked, "refusals")]

# The tool bugs that only tests/ucd_tools.py's cases altering or removing WordBreakProperty.txt
# can catch; skipped when UNICODE_UCD_DIR lacks that file (ucd_tools.py then skips those cases).
WORD_INPUT_TOOLS_PLANTS = [word_inputs_checked_after_writing, word_digest_unchecked]
# The tool bugs that only tests/ucd_tools.py's --upgrade cases (the 18.0.0 grapheme profile and
# report) can catch; skipped when UNICODE_UPGRADE_UCD_DIR lacks the 18.0.0 files.
UPGRADE_TOOLS_PLANTS = [grapheme_profile_fixture_unchecked, diff_incb_dropped, diff_gap_uses_new_rules,
                        diff_gap_key_repurposed, word_profile_fixture_unchecked, word_profile_pin_unchecked]
# Of those, the ones that need the 18.0.0 WordBreakProperty.txt too (tests/ucd_tools.py's word
# profile cases); skipped when UNICODE_UPGRADE_UCD_DIR lacks it.
UPGRADE_WORD_TOOLS_PLANTS = [word_profile_fixture_unchecked, word_profile_pin_unchecked]


def upgrade_keeps_old_version(d):
    """UCD generator: the 18.0.0 lib.rs keeps UNICODE_VERSION 15.0.0."""
    replace_once(d / "generate_ucd.py", "VERSION_LINE.format(version))", 'VERSION_LINE.format("15.0.0"))')


VERSION_PLANTS = [upgrade_keeps_old_version]
UCD_FILES = ["generate.py", "generate_ucd.py", "generate_grapheme.py", "generate_word.py", "version_diff.py",
             "LICENSE-UNICODE", "src", "versions"]


def ucd_copy(out, name, plant):
    copy = out / name
    if copy.exists():
        shutil.rmtree(copy)
    root = copy / "unicode"
    root.mkdir(parents=True)
    for item in UCD_FILES:
        source = HERE.parent / item
        (shutil.copytree if source.is_dir() else shutil.copyfile)(source, root / item)
    if plant:
        plant(root)
    return copy, root


def run(args, timeout=1200):
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
    return result.returncode, result.stdout.decode(errors="replace")


def ucd_case(generated, out, plant, catcher, ucd):
    """Exit status and what caught it, for one generator copy."""
    copy, root = ucd_copy(out, plant.__name__ if plant else "unchanged-ucd", plant)
    word = ["--word"] if (generated / "word.txt").exists() else []
    status, text = run([sys.executable, "-I", str(root / "generate_ucd.py"), "15.0.0", str(copy / "out"), ucd,
                        "--grapheme", *word])
    if status != 0:
        found = "generate_ucd" in text
        return status, ("generator" if found else None), text.strip().splitlines()[-1:]
    status, text = run([sys.executable, "-I", str(HERE / "ucd_tables.py"), str(generated), str(copy / "out")])
    return status, ("tables" if status != 0 and "differs" in text else None), text.strip().splitlines()[-1:]


def diff_case(generated, out, plant, ucd):
    copy, root = ucd_copy(out, plant.__name__ if plant else "unchanged-diff", plant)
    status, text = run([sys.executable, "-I", str(root / "version_diff.py"), "--cross-check", "15.0.0", ucd,
                        str(generated / "unicode_check"), str(generated / "grapheme_check")])
    return status, ("cross-check" if status != 0 and "disagree" in text else None), text.strip().splitlines()[-1:]


# Read only by the 18.0.0 word crate and its tests: not needed for the other 18.0.0 cases.
UPGRADE_WORD_FILES = ["WordBreakProperty.txt", "WordBreakTest.txt"]


def upgrade_files_present(upgrade):
    """Whether UPGRADE holds every file of versions/18.0.0/sources.sha256 and fixtures.sha256 but
    the word files (UPGRADE_WORD_FILES)."""
    names = [line.split("  ")[1] for kind in ("sources", "fixtures")
             for line in (HERE.parent / f"versions/18.0.0/{kind}.sha256").read_text().splitlines()]
    return bool(upgrade) and all((Path(upgrade) / n).exists() for n in names if n not in UPGRADE_WORD_FILES)


def tools_case(out, plant, section, ucd, upgrade=None):
    """tests/ucd_tools.py (one section, or all for the unchanged copy) against one copy, with
    --upgrade when the 18.0.0 files are given."""
    copy, root = ucd_copy(out, plant.__name__ if plant else "unchanged-tools", plant)
    args = [sys.executable, "-I", str(HERE / "ucd_tools.py"), str(root), ucd, str(copy)]
    if upgrade:
        args += ["--upgrade", upgrade]
    status, text = run(args + (["--only", section] if plant else []))
    caught = f"tools {section}" if status != 0 and f"ucd_tools: {section}:" in text else None
    return status, caught, text.strip().splitlines()[-1:]


def version_case(out, plant, upgrade_ucd):
    copy, root = ucd_copy(out, plant.__name__ if plant else "unchanged-version", plant)
    status, text = run([sys.executable, "-I", str(root / "generate_ucd.py"), "18.0.0", str(copy / "out"),
                        upgrade_ucd])
    if status != 0:
        return status, None, text.strip().splitlines()[-1:]
    build(copy / "out", copy / "unicode_check", "main")
    status, text = run([str(copy / "unicode_check"), "--unicode-version"])
    reported = text.strip().splitlines()[-1:] or ["-"]
    return (0 if status == 0 and reported == ["18.0.0"] else 1), ("version" if reported != ["18.0.0"] else None), \
        reported


def ucd_runs(generated, out):
    """The UCD, version_diff and version plants; returns the number of unexpected results."""
    ucd = os.environ.get("UNICODE_UCD_DIR", "")
    # generate_ucd.py without --word reads every 15.0.0 source but WordBreakProperty.txt.
    names = [line.split("  ")[1] for line in (HERE.parent / "versions/15.0.0/sources.sha256").read_text().splitlines()
             if not line.endswith("  WordBreakProperty.txt")]
    if not ucd or not all((Path(ucd) / n).exists() for n in names) or not (generated / "grapheme_check").exists():
        print(f"planted: {len(UCD_PLANTS)} UCD generator, {len(DIFF_PLANTS)} version_diff, {len(TOOLS_PLANTS)} UCD "
              f"tool and {len(VERSION_PLANTS)} version bugs skipped (UNICODE_UCD_DIR lacks the 15.0.0 sources, "
              "or no grapheme_check)")
        return 0
    failures = 0
    cases = [(None, "tables"), *UCD_PLANTS]
    for plant, catcher in cases:
        status, caught, last = ucd_case(generated, out, plant, catcher, ucd)
        failures += report(plant, status, caught, catcher, last, "unchanged-ucd")
    for plant in [None, *DIFF_PLANTS]:
        status, caught, last = diff_case(generated, out, plant, ucd)
        failures += report(plant, status, caught, "cross-check", last, "unchanged-diff")
    tools_plants = TOOLS_PLANTS
    tools_skipped = ""
    if not (Path(ucd) / "WordBreakProperty.txt").exists():
        tools_plants = [(p, s) for p, s in TOOLS_PLANTS if p not in WORD_INPUT_TOOLS_PLANTS]
        tools_skipped = (f" ({len(TOOLS_PLANTS) - len(tools_plants)} --word input bugs skipped: UNICODE_UCD_DIR "
                         "lacks WordBreakProperty.txt)")
        print(f"planted:{tools_skipped}")
    upgrade = os.environ.get("UNICODE_UPGRADE_UCD_DIR", "")
    tools_upgrade = upgrade if upgrade_files_present(upgrade) else None
    if not tools_upgrade:
        skipped = len([p for p, s in tools_plants if p in UPGRADE_TOOLS_PLANTS])
        tools_plants = [(p, s) for p, s in tools_plants if p not in UPGRADE_TOOLS_PLANTS]
        tools_skipped += (f" ({skipped} grapheme and word profile and report bugs skipped: UNICODE_UPGRADE_UCD_DIR "
                          "lacks the 18.0.0 files)")
        print(f"planted: ({skipped} grapheme and word profile and report tool bugs skipped: no 18.0.0 files)")
    elif not (Path(tools_upgrade) / "WordBreakProperty.txt").exists():
        skipped = len([p for p, s in tools_plants if p in UPGRADE_WORD_TOOLS_PLANTS])
        tools_plants = [(p, s) for p, s in tools_plants if p not in UPGRADE_WORD_TOOLS_PLANTS]
        tools_skipped += (f" ({skipped} word profile bugs skipped: UNICODE_UPGRADE_UCD_DIR lacks the 18.0.0 "
                          "WordBreakProperty.txt)")
        print(f"planted: ({skipped} word profile tool bugs skipped: no 18.0.0 WordBreakProperty.txt)")
    for plant, section in [(None, None), *tools_plants]:
        status, caught, last = tools_case(out, plant, section, ucd, tools_upgrade)
        failures += report(plant, status, caught, f"tools {section}", last, "unchanged-tools")
    if upgrade and (Path(upgrade) / "UnicodeData.txt").exists():
        for plant in [None, *VERSION_PLANTS]:
            status, caught, last = version_case(out, plant, upgrade)
            failures += report(plant, status, caught, "version", last, "unchanged-version")
        versions = f"all {len(VERSION_PLANTS)} version bug(s) were caught"
    else:
        versions = f"{len(VERSION_PLANTS)} version bug(s) skipped (UNICODE_UPGRADE_UCD_DIR not set)"
    if not failures:
        print(f"planted: the unchanged UCD copies passed; all {len(UCD_PLANTS)} UCD generator bugs were caught "
              f"({sum(c == 'tables' for _, c in UCD_PLANTS)} by tests/ucd_tables.py byte equality, "
              f"{sum(c == 'generator' for _, c in UCD_PLANTS)} by a generator assertion), all {len(DIFF_PLANTS)} "
              f"version_diff bugs by --cross-check, all {len(tools_plants)} UCD tool bugs by tests/ucd_tools.py"
              f"{tools_skipped}, and {versions}")
    return failures


def report(plant, status, caught, catcher, last, unchanged):
    name = plant.__name__ if plant else unchanged
    ok = status == 0 if plant is None else status != 0 and caught == catcher
    verdict = ("passes" if ok else "FAILS") if plant is None else ("caught" if ok else "NOT CAUGHT")
    print(f"{name:42} exit {status:3}  {verdict:10}  {(caught or '-'):22}  "
          f"{plant.__doc__ if plant else 'the unchanged copy'}")
    if not ok:
        print(f"    last output: {last}")
    return not ok


BINARIES = {"main": "unicode_check", "grapheme": "grapheme_check", "grapheme_bridge": "grapheme_bridge",
            "word": "word_check", "word_bridge": "word_bridge", "bridge": "unicode_bridge",
            "alloc": "unicode_check", "caseless": "caseless_check", "caseless_alloc": "caseless_check"}


def build(generated, binary, kind):
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    features = []
    if kind == "grapheme":
        crates = [f"cascabel_unicode_grapheme={generated}/grapheme.rs,core,std",
                  f"grapheme_check={HERE}/grapheme.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"]
    elif kind == "grapheme_bridge":
        features = ["--feature", "cascabel_unicode_grapheme/test_bridge"]
        crates = [f"cascabel_unicode_grapheme={generated}/grapheme.rs,core,std",
                  f"grapheme_bridge={HERE}/grapheme_bridge.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"]
    elif kind == "word_bridge":
        features = ["--feature", "cascabel_unicode_word/test_bridge"]
        crates = [f"cascabel_unicode_word={generated}/word.rs,core,std",
                  f"word_bridge={HERE}/word_bridge.rs,core,std,cascabel_unicode_word,unicode_bounds"]
    elif kind == "word":
        crates = [f"cascabel_unicode_word={generated}/word.rs,core,std",
                  f"cascabel_unicode_grapheme={generated}/grapheme.rs,core,std",
                  f"word_check={HERE}/word.rs,core,std,cascabel_unicode_word,cascabel_unicode_grapheme"]
    elif kind == "caseless":
        if (generated / "nfkc_cf.txt").exists():
            features = ["--feature", "cascabel_unicode/nfkc_casefold", "--feature", "caseless_check/nfkc_casefold"]
        crates = [f"cascabel_unicode={generated}/lib.rs,core,std",
                  f"caseless_check={HERE}/caseless.rs,core,std,cascabel_unicode"]
    elif kind == "bridge":
        features = ["--feature", "cascabel_unicode/test_bridge"]
        crates = [f"cascabel_unicode={generated}/lib.rs,core,std",
                  f"unicode_bridge={HERE}/bridge.rs,core,std,cascabel_unicode,unicode_bounds"]
    else:
        crates = [f"cascabel_unicode={generated}/lib.rs,core,std",
                  f"unicode_check={HERE}/main.rs,core,std,cascabel_unicode,unicode_bounds"]
    subprocess.run(
        [compiler, "build", "--unproved", "--crate-name", BINARIES[kind], *features,
         "--output", str(binary),
         "--library-crates", "core,os,access,heap,global,alloc,std",
         f"core={lib}/core/src/lib.rt", f"os={lib}/os/src/lib.rt,core",
         f"access={lib}/access/src/lib.rt,core,os", f"heap={lib}/heap/src/lib.rt,core,access,os",
         f"global={lib}/global/src/lib.rt,core", f"alloc={lib}/alloc/src/lib.rt,core,global",
         f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
         f"unicode_bounds={HERE.parent}/proved/src/lib.rt,core,std", *crates],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def alloc(binary):
    """Exit status of tests/alloc.py and the first edge case it reports TOO HIGH, if any."""
    run = subprocess.run([sys.executable, "-I", str(HERE / "alloc.py"), str(binary)],
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
    found = re.search(r"alloc: (edge \S+) .* TOO HIGH", run.stdout.decode(errors="replace"))
    return run.returncode, found.group(1) if found else None


def caseless_alloc(binary, identifier, plant):
    """Exit status of tests/caseless_alloc.py (with --identifier when the NFKC_CF tables exist) and
    the first case refused by an early check that it reports TOO HIGH, if any. An identifier plant
    counts only when that case is an Identifier one."""
    run = subprocess.run([sys.executable, "-I", str(HERE / "caseless_alloc.py"), str(binary),
                          *(["--identifier"] if identifier else [])],
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=1200)
    found = re.search(r"caseless_alloc: ((?:early|first|second)\s+\S+) .* TOO HIGH", run.stdout.decode(errors="replace"))
    where = re.sub(r"\s+", " ", found.group(1)) if found else None
    if plant in IDENTIFIER_ALLOC_PLANTS and where and not where.endswith("Identifier"):
        where = None
    return run.returncode, where


def tiny(binary, source, sequences="2000"):
    """Exit status and the test-source line of the failed assertion, if any. For the bridge, a
    panic in the copied lib.rs (an overflow on the bridge's inputs) also counts. The grapheme
    bridge runs on SEQUENCES pseudo-random texts."""
    args = ([str(binary)] if source == "bridge"
            else [str(binary), sequences] if source in ("grapheme_bridge", "word_bridge")
            else [str(binary), "--tiny"])
    run = subprocess.run(args, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=120)
    where = r"tests/bridge\.rs:\d+|lib\.rs:\d+" if source == "bridge" else rf"tests/{source}\.rs:\d+"
    found = re.search(rf"panicked at \S*?/({where})", run.stderr.decode(errors="replace"))
    return run.returncode, found.group(1) if found else None


def grapheme_profile_main(generated, out):
    """--grapheme-profile: the GB9c bugs, planted in a Unicode 18.0.0 grapheme crate (generated by
    generate_ucd.py 18.0.0 --grapheme or generate_grapheme.py ... 18.0.0), each caught by
    grapheme_check --tiny; the unchanged copy must pass and report profile uax29-r49 first."""
    failures = 0
    for plant in [None, *GRAPHEME_PROFILE_PLANTS]:
        name = plant.__name__ if plant else "unchanged-grapheme-profile"
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        copy.mkdir(parents=True)
        for item in ("grapheme.rs", "grapheme.txt"):
            shutil.copyfile(generated / item, copy / item)
        if plant:
            plant(copy)
        binary = copy / "grapheme_check"
        build(copy, binary, "grapheme")
        if plant is None:
            reported = subprocess.run([str(binary), "--profile"], stdout=subprocess.PIPE, timeout=120).stdout
            if reported.decode().strip() != "uax29-r49":
                raise SystemExit(f"planted: {generated} is not a uax29-r49 grapheme crate ({reported!r})")
        status, where = tiny(binary, "grapheme")
        ok = status == 0 if plant is None else status != 0 and where is not None
        failures += not ok
        verdict = ("passes" if ok else "FAILS") if plant is None else ("caught" if ok else "NOT CAUGHT")
        print(f"{name:42} exit {status:3}  {verdict:10}  {where or '-':22}  "
              f"{plant.__doc__ if plant else 'the generated 18.0.0 grapheme crate as is'}")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected result(s)")
    print(f"planted: the unchanged 18.0.0 grapheme copy (profile uax29-r49) passed and all "
          f"{len(GRAPHEME_PROFILE_PLANTS)} planted GB9c bugs were caught by grapheme_check --tiny")


def linked_break_pair_joins(lib_rt):
    """Linked control: pair_joins returns false on CR LF (GB3)."""
    replace_once(lib_rt, "    if prev == 1 && cur == 2 {\n        return true;",
                 "    if prev == 1 && cur == 2 {\n        return false;")


def linked_break_regional_step(lib_rt):
    """Linked control: regional_step ignores previous parity."""
    replace_once(lib_rt, "    cur_gcb == 6 && !(prev_gcb == 6 && odd_regional)\n",
                 "    cur_gcb == 6\n")


def linked_break_grapheme_joins(lib_rt):
    """Linked control: grapheme_joins returns false instead of regional_joins."""
    replace_once(lib_rt, "    regional_joins(p, odd_regional, c)\n}",
                 "    false\n}")


def linked_break_next_scalar_boundary(lib_rt):
    """Linked control: next_scalar_boundary returns offset without advancing."""
    replace_once(lib_rt,
                 "    while at < bytes.len() && is_utf8_continuation(bytes[at]) {\n        at += 1;\n    }",
                 "    let _ = is_utf8_continuation;\n")


def linked_break_grapheme_cursor_start_step(lib_rt):
    """Linked control: grapheme_cursor_start_step emits 1 instead of 0 (GB1)."""
    replace_once(lib_rt,
                 "                linker: next_linker,\n                started: true,\n                done: false,\n            },\n            0,",
                 "                linker: next_linker,\n                started: true,\n                done: false,\n            },\n            1,")


def linked_break_grapheme_cursor_feed(lib_rt):
    """Linked control: grapheme_cursor_feed inverts boundary emission."""
    replace_once(lib_rt,
                 "    let emitted = if joined { None } else { Some(c.pos) };",
                 "    let emitted = if joined { Some(c.pos) } else { None };")


def linked_break_grapheme_cursor_eof(lib_rt):
    """Linked control: grapheme_cursor_eof omits EOF boundary (GB2)."""
    replace_once(lib_rt,
                 "                linker: c.linker,\n                started: true,\n                done: true,\n            },\n            Some(c.text_len),\n        )\n    }\n}",
                 "                linker: c.linker,\n                started: true,\n                done: true,\n            },\n            None,\n        )\n    }\n}")


def linked_break_grapheme_cursor_from(lib_rt):
    """Linked control: grapheme_cursor_from jumps to bytes.len() instead of aligned offset."""
    replace_once(lib_rt,
                 "            pos: at,\n            prev,\n            pictographic,",
                 "            pos: bytes.len(),\n            prev,\n            pictographic,")


def linked_break_text_lengths_cursor_feed(lib_rt):
    """Linked control: grapheme_cursor_feed inverts boundary emission (text_lengths-only driver)."""
    linked_break_grapheme_cursor_feed(lib_rt)


def linked_break_text_lengths_cursor_eof(lib_rt):
    """Linked control: grapheme_cursor_eof omits EOF boundary (text_lengths-only driver)."""
    linked_break_grapheme_cursor_eof(lib_rt)


LINKED_CONTROL_PLANTS = [linked_break_pair_joins, linked_break_regional_step,
                         linked_break_grapheme_joins, linked_break_next_scalar_boundary,
                         linked_break_grapheme_cursor_start_step, linked_break_grapheme_cursor_feed,
                         linked_break_grapheme_cursor_eof, linked_break_grapheme_cursor_from,
                         linked_break_text_lengths_cursor_feed, linked_break_text_lengths_cursor_eof]


LINKED_CONTROL_DRIVER = """
use cascabel_unicode_grapheme::{grapheme_boundaries, grapheme_boundaries_from, grapheme_count};

fn main() {
    assert_eq!(grapheme_count("\\r\\n"), 1);
    assert_eq!(grapheme_boundaries("\\u{1f1fa}\\u{1f1f8}\\u{1f1e9}").collect::<Vec<usize>>(), vec![0, 8, 12]);
    assert_eq!(grapheme_count("\\u{1f1fa}\\u{1f1f8}"), 1);
    assert_eq!(grapheme_boundaries_from("\\u{1f642}x", 1).collect::<Vec<usize>>(), vec![4, 5]);
    assert_eq!(grapheme_boundaries_from("a", 9).collect::<Vec<usize>>(), vec![]);
    println!("linked control driver passed");
}
"""

TEXT_LENGTHS_LINKED_CONTROL_DRIVER = """
use cascabel_unicode_grapheme::{
    bounded_text_lengths, bounded_text_lengths_utf8, text_lengths, GraphemeLimits, TextLengths,
};

fn main() {
    assert_eq!(text_lengths(""), TextLengths { utf8_bytes: 0, scalars: 0, graphemes: 0 });
    assert_eq!(text_lengths("a"), TextLengths { utf8_bytes: 1, scalars: 1, graphemes: 1 });
    assert_eq!(text_lengths("\\r\\n"), TextLengths { utf8_bytes: 2, scalars: 2, graphemes: 1 });
    assert_eq!(text_lengths("e\\u{0301}b"), TextLengths { utf8_bytes: 4, scalars: 3, graphemes: 2 });
    assert_eq!(
        text_lengths("\\u{1f1fa}\\u{1f1f8}\\u{1f1e9}"),
        TextLengths { utf8_bytes: 12, scalars: 3, graphemes: 2 }
    );
    assert_eq!(
        bounded_text_lengths("e\\u{0301}b", GraphemeLimits { max_input_bytes: 4 }),
        Ok(TextLengths { utf8_bytes: 4, scalars: 3, graphemes: 2 })
    );
    assert_eq!(
        bounded_text_lengths_utf8(b"\\r\\n", GraphemeLimits { max_input_bytes: 2 }),
        Ok(TextLengths { utf8_bytes: 2, scalars: 2, graphemes: 1 })
    );
    println!("text_lengths linked control driver passed");
}
"""

linked_break_text_lengths_cursor_feed.driver = TEXT_LENGTHS_LINKED_CONTROL_DRIVER
linked_break_text_lengths_cursor_eof.driver = TEXT_LENGTHS_LINKED_CONTROL_DRIVER


def build_with_bounds(generated, bounds_rt, binary, linked, driver_source=LINKED_CONTROL_DRIVER):
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    driver = generated / "driver.rs"
    driver.write_text(driver_source)
    features = ["--feature", "cascabel_unicode_grapheme/unicode_bounds"] if linked else []
    bounds_dep = [f"unicode_bounds={bounds_rt},core,std"] if linked else []
    grapheme_deps = f"cascabel_unicode_grapheme={generated}/grapheme.rs,core,std" + (",unicode_bounds" if linked else "")
    subprocess.run(
        [compiler, "build", "--unproved", "--crate-name", "grapheme_control", *features,
         "--output", str(binary),
         "--library-crates", "core,os,access,heap,global,alloc,std",
         f"core={lib}/core/src/lib.rt", f"os={lib}/os/src/lib.rt,core",
         f"access={lib}/access/src/lib.rt,core,os", f"heap={lib}/heap/src/lib.rt,core,access,os",
         f"global={lib}/global/src/lib.rt,core", f"alloc={lib}/alloc/src/lib.rt,core,global",
         f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
         *bounds_dep,
         grapheme_deps,
         f"grapheme_control={driver},core,std,cascabel_unicode_grapheme"],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def grapheme_linked_control_main(generated, out):
    """--grapheme-linked-control: mutate a scratch copy of unicode/proved/src/lib.rt and prove
    that (1) the linked grapheme build fails the live consumer driver (proving it executes the
    proved helper) and (2) the default standalone build still passes (proving standalone fallback
    isolation)."""
    failures = 0
    src_rt = HERE.parent / "proved" / "src" / "lib.rt"
    for plant in LINKED_CONTROL_PLANTS:
        name = plant.__name__
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        copy.mkdir(parents=True)
        for item in ("grapheme.rs", "grapheme.txt"):
            shutil.copyfile(generated / item, copy / item)
        mut_rt = copy / "lib.rt"
        shutil.copyfile(src_rt, mut_rt)
        plant(mut_rt)
        driver_source = getattr(plant, "driver", LINKED_CONTROL_DRIVER)
        linked_bin = copy / "grapheme_control_linked"
        standalone_bin = copy / "grapheme_control_standalone"
        build_with_bounds(copy, mut_rt, linked_bin, linked=True, driver_source=driver_source)
        build_with_bounds(copy, mut_rt, standalone_bin, linked=False, driver_source=driver_source)
        l_run = subprocess.run([str(linked_bin)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=120)
        s_run = subprocess.run([str(standalone_bin)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=120)
        found = re.search(r"panicked at \S*?/(driver\.rs:\d+|grapheme\.rs:\d+)", l_run.stderr.decode(errors="replace"))
        l_where = found.group(1) if found else None
        l_ok = l_run.returncode != 0 and l_where is not None
        s_ok = s_run.returncode == 0
        ok = l_ok and s_ok
        failures += not ok
        verdict = "caught" if ok else "NOT CAUGHT"
        print(f"{name:42} exit {l_run.returncode:3}  {verdict:10}  {l_where or '-':22}  "
              f"{plant.__doc__} (standalone exit {s_run.returncode})")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected linked-control result(s)")
    print(f"planted: all {len(LINKED_CONTROL_PLANTS)} grapheme linked-control mutations broke the linked build "
          f"and left the standalone fallback passing")


def grapheme_bridge_main(generated, out):
    """--grapheme-bridge: the grapheme bridge bugs, planted in a grapheme crate of either version,
    each caught by tests/grapheme_bridge.rs; the unchanged copy must pass it first."""
    failures = 0
    for plant in [None, *GRAPHEME_BRIDGE_PLANTS]:
        name = plant.__name__ if plant else "unchanged-grapheme-bridge"
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        copy.mkdir(parents=True)
        for item in ("grapheme.rs", "grapheme.txt"):
            shutil.copyfile(generated / item, copy / item)
        if plant:
            plant(copy)
        binary = copy / "grapheme_bridge"
        build(copy, binary, "grapheme_bridge")
        status, where = tiny(binary, "grapheme_bridge", getattr(plant, "sequences", "2000"))
        ok = status == 0 if plant is None else status != 0 and where is not None
        failures += not ok
        verdict = ("passes" if ok else "FAILS") if plant is None else ("caught" if ok else "NOT CAUGHT")
        print(f"{name:42} exit {status:3}  {verdict:10}  {where or '-':22}  "
              f"{plant.__doc__ if plant else 'the generated grapheme crate as is'}")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected result(s)")
    print(f"planted: the unchanged grapheme copy passed the grapheme bridge and all {len(GRAPHEME_BRIDGE_PLANTS)} "
          f"planted grapheme bridge bugs were caught by grapheme_bridge")


# Word bridge bugs, planted in the word crate's fallback copies or calls; each caught by
# tests/word_bridge.rs (`word_bridge 2000`) on a crate of either version; run by --word-bridge.
def wbridge_ignorable_drops_zwj(d):
    """Word bridge: the word_is_ignorable copy omits ZWJ."""
    replace_once(d / "word.rs", "    p == EXTEND || p == FORMAT || p == ZWJ\n",
                 "    p == EXTEND || p == FORMAT\n")


def wbridge_hard_drops_newline(d):
    """Word bridge: the word_is_hard copy omits Newline."""
    replace_once(d / "word.rs", "    p == SOT || p == CR || p == LF || p == NEWLINE\n",
                 "    p == SOT || p == CR || p == LF\n")


def wbridge_advance_odd_ignores_parity(d):
    """Word bridge: the word_advance_odd_ri copy ignores previous RI parity."""
    replace_once(d / "word.rs", "        c == REGIONAL_INDICATOR && !(left == REGIONAL_INDICATOR && odd_ri)\n",
                 "        c == REGIONAL_INDICATOR\n")


def wbridge_breaks_locally_wb3(d):
    """Word bridge: the word_breaks_locally copy splits CR LF (WB3)."""
    replace_once(d / "word.rs", "    if p == CR && c == LF {\n        return Some(false); // WB3",
                 "    if p == CR && c == LF {\n        return Some(true); // WB3")


def wbridge_needs_lookahead_drops_wb7b(d):
    """Word bridge: the word_needs_lookahead copy omits WB7b."""
    replace_once(d / "word.rs", "        || (left == HEBREW_LETTER && cur_prop == DOUBLE_QUOTE)\n",
                 "        || false\n")


def wbridge_context_drops_wb15(d):
    """Word bridge: the word_breaks_context copy ignores odd_regional in WB15/WB16."""
    replace_once(d / "word.rs", "    if l == REGIONAL_INDICATOR && c == REGIONAL_INDICATOR && odd_regional {\n",
                 "    if l == REGIONAL_INDICATOR && c == REGIONAL_INDICATOR {\n")


WORD_BRIDGE_PLANTS = [wbridge_ignorable_drops_zwj, wbridge_hard_drops_newline,
                      wbridge_advance_odd_ignores_parity, wbridge_breaks_locally_wb3,
                      wbridge_needs_lookahead_drops_wb7b, wbridge_context_drops_wb15]


def word_bridge_main(generated, out):
    """--word-bridge: the word bridge bugs, planted in a word crate of either version,
    each caught by tests/word_bridge.rs; the unchanged copy must pass it first."""
    failures = 0
    for plant in [None, *WORD_BRIDGE_PLANTS]:
        name = plant.__name__ if plant else "unchanged-word-bridge"
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        copy.mkdir(parents=True)
        for item in ("word.rs", "word.txt"):
            shutil.copyfile(generated / item, copy / item)
        if plant:
            plant(copy)
        binary = copy / "word_bridge"
        build(copy, binary, "word_bridge")
        status, where = tiny(binary, "word_bridge", getattr(plant, "sequences", "2000"))
        ok = status == 0 if plant is None else status != 0 and where is not None
        failures += not ok
        verdict = ("passes" if ok else "FAILS") if plant is None else ("caught" if ok else "NOT CAUGHT")
        print(f"{name:42} exit {status:3}  {verdict:10}  {where or '-':22}  "
              f"{plant.__doc__ if plant else 'the generated word crate as is'}")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected result(s)")
    print(f"planted: the unchanged word copy passed the word bridge and all {len(WORD_BRIDGE_PLANTS)} "
          f"planted word bridge bugs were caught by word_bridge")


def word_linked_break_locally(lib_rt):
    """Word linked control: word_breaks_locally returns Some(true) on CR LF (WB3)."""
    replace_once(lib_rt, "    if prev == 1 && c == 2 {\n        return Some(false);",
                 "    if prev == 1 && c == 2 {\n        return Some(true);")


def word_linked_break_advance_odd_ri(lib_rt):
    """Word linked control: word_advance_odd_ri ignores previous RI parity."""
    replace_once(lib_rt, "        c == 6 && !(left == 6 && odd_ri)\n",
                 "        c == 6\n")


def word_linked_break_context(lib_rt):
    """Word linked control: word_breaks_context breaks on WB5 (ALetter x ALetter)."""
    replace_once(lib_rt, "    if l_ah && c_ah {\n        return false;",
                 "    if l_ah && c_ah {\n        return true;")


def word_linked_break_next_scalar_boundary(lib_rt):
    """Word linked control: next_scalar_boundary returns offset without advancing."""
    replace_once(lib_rt,
                 "    while at < bytes.len() && is_utf8_continuation(bytes[at]) {\n        at += 1;\n    }",
                 "    let _ = is_utf8_continuation;\n")


def word_linked_break_word_cursor_start_step(lib_rt):
    """Word linked control: word_cursor_start_step emits 1 instead of 0 (WB1)."""
    replace_once(lib_rt,
                 "                odd_regional: next_odd,\n                started: true,\n                done: false,\n            },\n            0,",
                 "                odd_regional: next_odd,\n                started: true,\n                done: false,\n            },\n            1,")


def word_linked_break_word_cursor_feed(lib_rt):
    """Word linked control: word_cursor_feed inverts boundary emission."""
    replace_once(lib_rt,
                 "    let emitted = if boundary { Some(c.pos) } else { None };",
                 "    let emitted = if boundary { None } else { Some(c.pos) };")


def word_linked_break_word_cursor_eof(lib_rt):
    """Word linked control: word_cursor_eof omits EOF boundary (WB2)."""
    replace_once(lib_rt,
                 "                odd_regional: c.odd_regional,\n                started: true,\n                done: true,\n            },\n            Some(c.text_len),",
                 "                odd_regional: c.odd_regional,\n                started: true,\n                done: true,\n            },\n            None,")


def word_linked_break_word_cursor_from(lib_rt):
    """Word linked control: word_cursor_from jumps to bytes.len() instead of aligned offset."""
    replace_once(lib_rt,
                 "            text_len: bytes.len(),\n            pos: at,\n            prev,\n            left,\n            left2,",
                 "            text_len: bytes.len(),\n            pos: bytes.len(),\n            prev,\n            left,\n            left2,")


WORD_LINKED_CONTROL_PLANTS = [word_linked_break_locally, word_linked_break_advance_odd_ri,
                              word_linked_break_context, word_linked_break_next_scalar_boundary,
                              word_linked_break_word_cursor_start_step,
                              word_linked_break_word_cursor_feed,
                              word_linked_break_word_cursor_eof,
                              word_linked_break_word_cursor_from]


WORD_LINKED_CONTROL_DRIVER = """
use cascabel_unicode_word::{word_boundaries, word_boundaries_from, segment_count};

fn main() {
    assert_eq!(segment_count("\\r\\n"), 1);
    assert_eq!(word_boundaries("\\u{1f1fa}\\u{1f1f8}\\u{1f1e9}").collect::<Vec<usize>>(), vec![0, 8, 12]);
    assert_eq!(word_boundaries("ab").collect::<Vec<usize>>(), vec![0, 2]);
    assert_eq!(word_boundaries_from("\\u{1f642}x", 1).collect::<Vec<usize>>(), vec![4, 5]);
    assert_eq!(word_boundaries_from("a", 9).collect::<Vec<usize>>(), vec![]);
    println!("word linked control driver passed");
}
"""


def build_word_with_bounds(generated, bounds_rt, binary, linked):
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    driver = generated / "driver.rs"
    driver.write_text(WORD_LINKED_CONTROL_DRIVER)
    features = ["--feature", "cascabel_unicode_word/unicode_bounds"] if linked else []
    bounds_dep = [f"unicode_bounds={bounds_rt},core,std"] if linked else []
    word_deps = f"cascabel_unicode_word={generated}/word.rs,core,std" + (",unicode_bounds" if linked else "")
    subprocess.run(
        [compiler, "build", "--unproved", "--crate-name", "word_control", *features,
         "--output", str(binary),
         "--library-crates", "core,os,access,heap,global,alloc,std",
         f"core={lib}/core/src/lib.rt", f"os={lib}/os/src/lib.rt,core",
         f"access={lib}/access/src/lib.rt,core,os",
         f"heap={lib}/heap/src/lib.rt,core,access,os", f"global={lib}/global/src/lib.rt,core",
         f"alloc={lib}/alloc/src/lib.rt,core,global",
         f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
         *bounds_dep,
         word_deps,
         f"word_control={driver},core,std,cascabel_unicode_word"],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def word_linked_control_main(generated, out):
    """--word-linked-control: mutate a scratch copy of unicode/proved/src/lib.rt and prove
    that (1) the linked word build fails the live consumer driver (proving it executes the
    proved helper) and (2) the default standalone build still passes (proving standalone fallback
    isolation)."""
    failures = 0
    src_rt = HERE.parent / "proved" / "src" / "lib.rt"
    for plant in WORD_LINKED_CONTROL_PLANTS:
        name = plant.__name__
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        copy.mkdir(parents=True)
        for item in ("word.rs", "word.txt"):
            shutil.copyfile(generated / item, copy / item)
        mut_rt = copy / "lib.rt"
        shutil.copyfile(src_rt, mut_rt)
        plant(mut_rt)
        linked_bin = copy / "word_control_linked"
        standalone_bin = copy / "word_control_standalone"
        build_word_with_bounds(copy, mut_rt, linked_bin, linked=True)
        build_word_with_bounds(copy, mut_rt, standalone_bin, linked=False)
        l_run = subprocess.run([str(linked_bin)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=120)
        s_run = subprocess.run([str(standalone_bin)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=120)
        found = re.search(r"panicked at \S*?/(driver\.rs:\d+|word\.rs:\d+)", l_run.stderr.decode(errors="replace"))
        l_where = found.group(1) if found else None
        l_ok = l_run.returncode != 0 and l_where is not None
        s_ok = s_run.returncode == 0
        ok = l_ok and s_ok
        failures += not ok
        verdict = "caught" if ok else "NOT CAUGHT"
        print(f"{name:42} exit {l_run.returncode:3}  {verdict:10}  {l_where or '-':22}  "
              f"{plant.__doc__} (standalone exit {s_run.returncode})")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected word linked-control result(s)")
    print(f"planted: all {len(WORD_LINKED_CONTROL_PLANTS)} word linked-control mutations broke the linked build "
          f"and left the standalone fallback passing")


def lctrl_floor_record_start(rt):
    """Linked control: break floor_record_start in unicode_bounds/src/lib.rt."""
    replace_once(rt, "    Some((low - 1) * width)\n", "    None\n")


def lctrl_decomposed_fits_output_limit(rt):
    """Linked control: break decomposed_fits_output_limit in unicode_bounds/src/lib.rt."""
    replace_once(rt, "    let least = decomposed / 4 + if decomposed % 4 == 0 { 0 } else { 1 };\n",
                 "    let least = decomposed;\n")


def lctrl_bounded_add(rt):
    """Linked control: break bounded_add in unicode_bounds/src/lib.rt."""
    replace_once(rt, "    if fits(used, add, limit) {\n        Some(used + add)\n",
                 "    if false {\n        Some(used + add)\n")


def lctrl_bounded_emit_bytes(rt):
    """Linked control: break bounded_emit_bytes in unicode_bounds/src/lib.rt."""
    replace_once(rt, "        out.extend_from_bytes(chunk);\n        true\n",
                 "        out.extend_from_bytes(chunk);\n        false\n")


def lctrl_compose_can_try(rt):
    """Linked control: break compose_can_try in unicode_bounds/src/lib.rt."""
    replace_once(rt, "    has_starter && (last_ccc == 0 || last_ccc < cur_ccc)\n",
                 "    has_starter && last_ccc <= cur_ccc\n")


def lctrl_hangul_compose(rt):
    """Linked control: break hangul_compose in unicode_bounds/src/lib.rt."""
    replace_once(rt, "&& b >= 0x11A8 && b <= 0x11C2 {", "&& b >= 0x11A8 && b < 0x11C2 {")


LIB_LINKED_CONTROL_PLANTS = [
    lctrl_floor_record_start,
    lctrl_decomposed_fits_output_limit,
    lctrl_bounded_add,
    lctrl_bounded_emit_bytes,
    lctrl_compose_can_try,
    lctrl_hangul_compose,
]

LIB_LINKED_CONTROL_DRIVER = """\
use cascabel_unicode::{bounded, decimal_digit_value, nfc, Limits, Transform};

fn main() {
    assert_eq!(decimal_digit_value('\\u{0663}'), Some(3));
    assert_eq!(
        bounded(Transform::Nfc, "\\u{1f82}", Limits { max_input_bytes: 16, max_output_bytes: 3 }),
        Ok("\\u{1f82}".to_string())
    );
    assert_eq!(
        bounded(Transform::Nfc, "a\\u{0301}", Limits { max_input_bytes: 16, max_output_bytes: 4 }),
        Ok("\\u{00e1}".to_string())
    );
    assert_eq!(nfc("a\\u{030d}\\u{0301}"), "a\\u{030d}\\u{0301}");
    assert_eq!(nfc("\\u{1100}\\u{1161}\\u{11c2}"), "\\u{ac1b}");
    println!("lib linked control driver passed");
}
"""

LIB_TABLE_FILES = (
    "lib.rs", "props.txt", "pairs.txt", "nfkd.txt", "fold.txt",
    "values.txt", "nfd.txt", "nfd_values.txt", "digits.txt",
)


def build_lib_with_bounds(generated, bounds_rt, binary, linked):
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    driver = generated / "driver.rs"
    driver.write_text(LIB_LINKED_CONTROL_DRIVER)
    features = ["--feature", "cascabel_unicode/unicode_bounds"] if linked else []
    bounds_dep = [f"unicode_bounds={bounds_rt},core,std"] if linked else []
    lib_deps = f"cascabel_unicode={generated}/lib.rs,core,std" + (",unicode_bounds" if linked else "")
    subprocess.run(
        [compiler, "build", "--unproved", "--crate-name", "lib_control", *features,
         "--output", str(binary),
         "--library-crates", "core,os,access,heap,global,alloc,std",
         f"core={lib}/core/src/lib.rt", f"os={lib}/os/src/lib.rt,core",
         f"access={lib}/access/src/lib.rt,core,os",
         f"heap={lib}/heap/src/lib.rt,core,access,os", f"global={lib}/global/src/lib.rt,core",
         f"alloc={lib}/alloc/src/lib.rt,core,global",
         f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
         *bounds_dep,
         lib_deps,
         f"lib_control={driver},core,std,cascabel_unicode"],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def lib_linked_control_main(generated, out):
    """--lib-linked-control: mutate a scratch copy of unicode/proved/src/lib.rt and prove
    that (1) the linked cascabel_unicode build fails the live consumer driver (proving it executes
    the proved helper) and (2) the default standalone build still passes (proving standalone
    fallback isolation)."""
    failures = 0
    src_rt = HERE.parent / "proved" / "src" / "lib.rt"
    for plant in LIB_LINKED_CONTROL_PLANTS:
        name = plant.__name__
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        copy.mkdir(parents=True)
        for item in LIB_TABLE_FILES:
            shutil.copyfile(generated / item, copy / item)
        mut_rt = copy / "lib.rt"
        shutil.copyfile(src_rt, mut_rt)
        plant(mut_rt)
        linked_bin = copy / "lib_control_linked"
        standalone_bin = copy / "lib_control_standalone"
        build_lib_with_bounds(copy, mut_rt, linked_bin, linked=True)
        build_lib_with_bounds(copy, mut_rt, standalone_bin, linked=False)
        l_run = subprocess.run([str(linked_bin)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=120)
        s_run = subprocess.run([str(standalone_bin)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=120)
        found = re.search(r"panicked at \S*?/(driver\.rs:\d+|lib\.rs:\d+)", l_run.stderr.decode(errors="replace"))
        l_where = found.group(1) if found else None
        l_ok = l_run.returncode != 0 and l_where is not None
        s_ok = s_run.returncode == 0
        ok = l_ok and s_ok
        failures += not ok
        verdict = "caught" if ok else "NOT CAUGHT"
        print(f"{name:42} exit {l_run.returncode:3}  {verdict:10}  {l_where or '-':22}  "
              f"{plant.__doc__} (standalone exit {s_run.returncode})")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected lib linked-control result(s)")
    print(f"planted: all {len(LIB_LINKED_CONTROL_PLANTS)} lib linked-control mutations broke the linked build "
          f"and left the standalone fallback passing")


def word_generator_case(out, plant, upgrade):
    """Exit status and the failed test line, for word_check --tiny built against the 18.0.0 word
    crate that a (planted) copy of the generators writes."""
    copy, root = ucd_copy(out, plant.__name__ if plant else "unchanged-word-generator", plant)
    status, text = run([sys.executable, "-I", str(root / "generate_ucd.py"), "18.0.0", str(copy / "out"), upgrade,
                        "--grapheme", "--word"])
    if status != 0:
        return status, None, text.strip().splitlines()[-1:]
    build(copy / "out", copy / "word_check", "word")
    status, where = tiny(copy / "word_check", "word")
    return status, where, []


def word_profile_main(generated, out):
    """--word-profile: the word bugs of what differs between the word rule profiles, planted in a
    Unicode 18.0.0 word crate (with its grapheme crate), each caught by word_check --tiny; the
    unchanged copy must pass and report profile uax29-r49 first. With UNICODE_UPGRADE_UCD_DIR, the
    generator bugs too."""
    failures = 0
    for plant in [None, *WORD_PROFILE_PLANTS]:
        name = plant.__name__ if plant else "unchanged-word-profile"
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        copy.mkdir(parents=True)
        for item in ("word.rs", "word.txt", "grapheme.rs", "grapheme.txt"):
            shutil.copyfile(generated / item, copy / item)
        if plant:
            plant(copy)
        binary = copy / "word_check"
        build(copy, binary, "word")
        if plant is None:
            reported = subprocess.run([str(binary), "--profile"], stdout=subprocess.PIPE, timeout=120).stdout
            if reported.decode().strip() != "uax29-r49":
                raise SystemExit(f"planted: {generated} is not a uax29-r49 word crate ({reported!r})")
        status, where = tiny(binary, "word")
        ok = status == 0 if plant is None else status != 0 and where is not None
        failures += not ok
        verdict = ("passes" if ok else "FAILS") if plant is None else ("caught" if ok else "NOT CAUGHT")
        print(f"{name:42} exit {status:3}  {verdict:10}  {where or '-':22}  "
              f"{plant.__doc__ if plant else 'the generated 18.0.0 word crate as is'}")
    upgrade = os.environ.get("UNICODE_UPGRADE_UCD_DIR", "")
    generators = bool(upgrade) and all((Path(upgrade) / n).exists() for n in UPGRADE_WORD_FILES)
    if generators:
        for plant in [None, *WORD_GENERATOR_PLANTS]:
            status, where, last = word_generator_case(out, plant, upgrade)
            failures += report(plant, status, "word tiny" if where else None, "word tiny", last or [where],
                               "unchanged-word-generator")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected result(s)")
    print(f"planted: the unchanged 18.0.0 word copy (profile uax29-r49) passed and all {len(WORD_PROFILE_PLANTS)} "
          f"planted word profile bugs were caught by word_check --tiny"
          + (f"; the unchanged generators passed and all {len(WORD_GENERATOR_PLANTS)} planted generate_word.py bugs "
             "were caught by word_check --tiny on their 18.0.0 output" if generators else
             f" ({len(WORD_GENERATOR_PLANTS)} generate_word.py bugs skipped: UNICODE_UPGRADE_UCD_DIR lacks the 18.0.0 "
             "word files)"))


# Migration report bugs: planted in a copy of migration_report.py, each caught by
# tests/migration_fixed.py.


def migration_casefold_as_normalization(d):
    """migration report: casefold is listed (and counted) under normalization, not case folding."""
    replace_once(d / "migration_report.py", '"normalization": ["nfc", "nfd", "nfkc", "nfkd"],',
                 '"normalization": ["nfc", "nfd", "nfkc", "nfkd", "casefold"],')
    replace_once(d / "migration_report.py", '"case_folding": ["casefold", "default_caseless_key",',
                 '"case_folding": ["default_caseless_key",')


def migration_word_change_as_classification(d):
    """migration report: a key whose word boundaries changed is listed as changed in classification."""
    replace_once(d / "migration_report.py",
                 '            "categories_changed": [c for c in CATEGORIES if any(results[c][f]["changed"] for f in '
                 'CATEGORIES[c]\n',
                 '            "categories_changed": [("classification" if c == "segmentation" and '
                 'results[c]["word_boundaries"]["changed"] else c) for c in CATEGORIES if any(results[c][f]["changed"] '
                 'for f in CATEGORIES[c]\n')


def migration_whole_from_scalars(d):
    """migration report: a key's result is called changed only when a scalar's own result changed."""
    replace_once(d / "migration_report.py", "        whole = old[text][f] != new[text][f]\n",
                 "        whole = not all(old[c][f] == new[c][f] for c in text)\n")


def migration_equality_from_scalars(d):
    """migration report: equality classes take a key's old result when every scalar's own result agrees."""
    replace_once(d / "migration_report.py",
                 "found = equality_changes(ids, [old[k[2]][f] for k in keys], [new[k[2]][f] for k in keys])",
                 "found = equality_changes(ids, [old[k[2]][f] for k in keys], [old[k[2]][f] if all(old[c][f] == "
                 "new[c][f] for c in k[2]) else new[k[2]][f] for k in keys])")


def migration_pairs_swapped(d):
    """migration report: separated and newly colliding pairs are swapped."""
    replace_once(d / "migration_report.py", "            if before and not after:\n",
                 "            if after and not before:\n")
    replace_once(d / "migration_report.py", "            elif after and not before:\n",
                 "            elif before and not after:\n")


def migration_fixture_unchecked(d):
    """migration report: the fixture is read without checking its pinned SHA-256."""
    replace_once(d / "migration_report.py", "    if sha256(data) != pins[name]:", "    if False:")


def migration_version_unchecked(d):
    """migration report: a probe's stated Unicode version and profiles are not compared."""
    replace_once(d / "migration_report.py", "        if facts[name] != value:", "        if False:")


def migration_console_total_wrong(d):
    """migration report: the printed total of separated pairs is the total of newly colliding pairs."""
    replace_once(d / "migration_report.py", "f\"{sum(len(eq[f]['separated']) for f in compared)} separated pairs and \"",
                 "f\"{sum(len(eq[f]['newly_colliding']) for f in compared)} separated pairs and \"")


def migration_console_changed_keys_wrong(d):
    """migration report: the printed count of changed keys counts only keys changed in two categories or more."""
    replace_once(d / "migration_report.py", 'changed = sum(1 for k in keys if k["categories_changed"])',
                 'changed = sum(1 for k in keys if len(k["categories_changed"]) > 1)')


def migration_summary_counts_scalar_changes(d):
    """migration report: the summary counts a key as changed when only a scalar's own result changed."""
    replace_once(d / "migration_report.py", "                if whole:\n                    summary",
                 "                if whole or not alone:\n                    summary")


def migration_demonstration_reversed(d):
    """migration report: whole_unchanged_scalar_changed lists unchanged keys whose scalars are all unchanged."""
    replace_once(d / "migration_report.py", "                if not whole and not alone:",
                 "                if not whole and alone:")


def migration_unassigned_from_old(d):
    """migration report: unassigned_in_new lists the scalars unassigned in the old version."""
    replace_once(d / "migration_report.py", 'if ord(c) not in assigned["new"]]', 'if ord(c) not in assigned["old"]]')


def migration_grapheme_profile_unchecked(d):
    """migration report: a probe's stated grapheme rule profile is not compared."""
    replace_once(d / "migration_report.py", '"grapheme_rule_profile": grapheme, "word_rule_profile": word}',
                 '"word_rule_profile": word}')


def migration_word_profile_unchecked(d):
    """migration report: a probe's stated word rule profile is not compared."""
    replace_once(d / "migration_report.py", '"grapheme_rule_profile": grapheme, "word_rule_profile": word}',
                 '"grapheme_rule_profile": grapheme}')


def migration_fixture_name_fixed(d):
    """migration report: the listing names the committed fixture whatever fixture was given."""
    replace_once(d / "migration_report.py", '"fixture": {"name": fixture[0],', '"fixture": {"name": FIXTURE.name,')


def migration_licence_dropped(d):
    """migration report: the listing carries no Unicode licence."""
    replace_once(d / "migration_report.py", '"format": FORMAT, "licence": licence(),', '"format": FORMAT,')


MIGRATION_PLANTS = [migration_casefold_as_normalization, migration_word_change_as_classification,
                    migration_whole_from_scalars, migration_equality_from_scalars, migration_pairs_swapped,
                    migration_fixture_unchecked, migration_version_unchecked, migration_console_total_wrong,
                    migration_console_changed_keys_wrong, migration_summary_counts_scalar_changes,
                    migration_demonstration_reversed, migration_unassigned_from_old,
                    migration_grapheme_profile_unchecked, migration_word_profile_unchecked,
                    migration_fixture_name_fixed, migration_licence_dropped]
MIGRATION_FILES = ["migration_report.py", "generate_ucd.py", "generate_grapheme.py", "generate_word.py", "src",
                   "versions", "LICENSE-UNICODE", "tests/fixtures/migration-keys.txt",
                   "tests/fixtures/migration-keys.sha256"]


def migration_main(old_probe, new_probe, out):
    """--migration: each migration report bug must fail tests/migration_fixed.py; the unchanged
    copy must pass it first."""
    old_ucd, new_ucd = os.environ.get("UNICODE_UCD_DIR", ""), os.environ.get("UNICODE_UPGRADE_UCD_DIR", "")
    if not old_ucd or not new_ucd:
        raise SystemExit("planted: --migration needs UNICODE_UCD_DIR and UNICODE_UPGRADE_UCD_DIR")
    failures = 0
    for plant in [None, *MIGRATION_PLANTS]:
        name = plant.__name__ if plant else "unchanged-migration"
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        root = copy / "unicode"
        for item in MIGRATION_FILES:
            source, target = HERE.parent / item, root / item
            target.parent.mkdir(parents=True, exist_ok=True)
            (shutil.copytree if source.is_dir() else shutil.copyfile)(source, target)
        if plant:
            plant(root)
        status, text = run([sys.executable, "-I", str(HERE / "migration_fixed.py"), str(root), str(old_probe),
                            old_ucd, str(new_probe), new_ucd, str(copy / "work")])
        caught = "migration_fixed" if status != 0 and "migration_fixed: FAILED" in text else None
        failures += report(plant, status, caught, "migration_fixed", text.strip().splitlines()[-1:],
                           "unchanged-migration")
    if failures:
        raise SystemExit(f"planted: {failures} unexpected result(s)")
    print(f"planted: the unchanged migration report passed and all {len(MIGRATION_PLANTS)} planted migration report "
          "bugs were caught by tests/migration_fixed.py")


# Qualification bugs: planted in a copy of qualify.py, check-with-rattle.sh, bench/, versions/ and proved/,
# each caught by the fixed test named second (tests/qualify_fixed.py or tests/bench_refusal.py);
# run by --qualify.
def qualify_missing_input_ignored(d):
    """Qualification inputs: a missing pinned file is ignored instead of refused."""
    replace_once(d / "qualify.py", "            if missing:\n                problems.append(", "            if False:\n                problems.append(")


def qualify_digest_unchecked(d):
    """Qualification inputs: a file is no longer compared with its pinned SHA-256."""
    replace_once(d / "qualify.py", "                if digest != pinned:", "                if False:")


def qualify_header_unchecked(d):
    """Qualification inputs: a file whose header names another Unicode version is not named as such."""
    replace_once(d / "qualify.py", "                if not version_agrees(stated, version):", "                if False:")


def qualify_emoji_version_ignored(d):
    """Qualification inputs: the emoji version of emoji-data.txt is not compared with the selected version."""
    replace_once(d / "qualify.py", "    if stated.count(\".\") == 1:\n        return version.split(\".\")[:2] == stated.split(\".\")",
                 "    if stated.count(\".\") == 1:\n        return True")


def qualify_generated_version_unchecked(d):
    """Qualification smoke: a generated crate stating another UNICODE_VERSION than the selected one passes."""
    replace_once(d / "qualify.py", "        if found[0] != version:", "        if False:")


def qualify_generated_profile_unchecked(d):
    """Qualification smoke: a generated crate stating another rule profile passes."""
    replace_once(d / "qualify.py", "            if profile != [PROFILES[version]]:", "            if False:")


def qualify_skipped_section_passes(d):
    """Qualification manifest: a section that reported itself skipped counts as passed."""
    replace_once(d / "qualify.py", "        elif skips:\n", "        elif False:\n")


def qualify_missing_section_passes(d):
    """Qualification manifest: a required section that never started counts as passed."""
    replace_once(d / "qualify.py", '            record["status"] = "missing"\n            problems.append(f"section {name} never started")\n',
                 '            record["status"] = "passed"\n')


def qualify_no_result_passes(d):
    """Qualification manifest: a section that printed none of its result lines counts as passed."""
    replace_once(d / "qualify.py", "        elif unmatched:\n", "        elif False:\n")


def qualify_incomplete_run_passes(d):
    """Qualification manifest: a log without its completion line counts as complete."""
    replace_once(d / "qualify.py", "    finished = exit_code == 0 and complete\n", "    finished = exit_code == 0\n")
    replace_once(d / "qualify.py", "    elif not complete:\n", "    elif False:\n")


def qualify_exit_status_ignored(d):
    """Qualification manifest: a non-zero exit status of a pass is ignored."""
    replace_once(d / "qualify.py", "    finished = exit_code == 0 and complete\n", "    finished = complete\n")
    replace_once(d / "qualify.py", "    if exit_code != 0:\n        problems.append", "    if False:\n        problems.append")


def qualify_not_caught_passes(d):
    """Qualification manifest: a planted control NOT CAUGHT is not a problem."""
    replace_once(d / "qualify.py", '            if verdict in ("NOT CAUGHT", "FAILS"):', "            if False:")


def qualify_manifest_on_failure(d):
    """Qualification result: a failed run writes manifest.json too."""
    replace_once(d / "qualify.py", "    if not passed:\n        (out / \"failed.json\")", "    if False:\n        (out / \"failed.json\")")


def check_strict_presence_unchecked(d):
    """check-with-rattle.sh strict: missing fixture files are not refused before the first step."""
    replace_once(d / "check-with-rattle.sh", '                [ -f "$pin_dir/$name" ] || {', '                true || {')


def check_strict_digest_unchecked(d):
    """check-with-rattle.sh strict: the fixture files are not compared with their pins before the first step."""
    replace_once(d / "check-with-rattle.sh", '(cd "$pin_dir" && sha256sum --quiet -c "$here/versions/$pin_version/$kind.sha256") || {',
                 'true || {')


def qualify_signal_unhandled(d):
    """Qualification proof: SIGTERM and SIGHUP kill the run outright, leaving the false variant in the tree."""
    replace_once(d / "qualify.py", "    for interrupt in INTERRUPTS:\n        signal.signal(interrupt, on_signal)\n",
                 "    pass\n")


def qualify_log_run_orphans(d):
    """Qualification: an interrupted run leaves the step Log.run started running."""
    replace_once(d / "qualify.py", "            # Interrupted: the child must not outlive this run.\n            process.terminate()\n",
                 "            raise\n")


def qualify_restore_record_skipped(d):
    """Qualification proof: no restore record is written before a false variant, so a SIGKILL leaves no way back."""
    replace_once(d / "qualify.py", '    write_atomically(record, (json.dumps(entry, indent=1) + "\\n").encode())\n',
                 "    pass\n")
    replace_once(d / "qualify.py", "                write_atomically(target, original)\n            record.unlink()\n",
                 "                write_atomically(target, original)\n            record.unlink(missing_ok=True)\n")


def qualify_repair_skips_restore(d):
    """Qualification restore: the record is removed but the false variant stays in the tree."""
    replace_once(d / "qualify.py", "    for target, original, name in restore:\n        write_atomically(target, original)\n",
                 "    for target, original, name in restore:\n        pass\n")


def qualify_restore_record_ignored(d):
    """Qualification: a pass starts (and a second variant is applied) while a restore record exists."""
    replace_once(d / "qualify.py", "    if Path(record).exists():\n        raise Refusal(", "    if False:\n        raise Refusal(")


def qualify_tree_commit_unchecked(d):
    """Qualification manifest: a commit made during the run is not noticed."""
    replace_once(d / "qualify.py", '    if now["commit"] != start["commit"]:', "    if False:")


def qualify_tree_status_unchecked(d):
    """Qualification manifest: a change to git status during the run is not noticed."""
    replace_once(d / "qualify.py", '    if now["status"] != start["status"]:', "    if False:")


def qualify_bazelrc_user_allowed(d):
    """Qualification proof: the git-ignored .bazelrc.user is read by the proof build."""
    replace_once(d / "qualify.py", "    if user.exists() or user.is_symlink():", "    if False:")


def qualify_expectations_ignored(d):
    """Qualification manifest: a count short of its expectation (fewer plants, cases or fixture lines) passes."""
    replace_once(d / "qualify.py", "        elif short:\n", "        elif False:\n")


def qualify_skipping_unseen(d):
    """Qualification manifest: a line saying a step is "skipping" something is not a skip."""
    replace_once(d / "qualify.py", 'SKIP_LINE = re.compile(r"\\bskip(s|ped|ping)?\\b", re.I)',
                 'SKIP_LINE = re.compile(r"\\bskipped\\b", re.I)')


def qualify_proof_versions_problem(d):
    """Qualification result: a passed proof-only run lists the versions it did not build as a problem."""
    replace_once(d / "qualify.py", '    if passed and pass_name != "proof" and set(record["unicode_versions"])',
                 '    if passed and set(record["unicode_versions"])')
    replace_once(d / "qualify.py", "        passed = False\n    return passed\n",
                 "        passed = passed and pass_name == \"proof\"\n    return passed\n")


def qualify_refusal_any_failure(d):
    """Qualification proof: any failed build counts as the false variant refused at its theorem."""
    replace_once(d / "qualify.py", '        return "the build exited 0"\n', '        return "the build exited 0"\n    return None\n')


def qualify_refusal_location_ignored(d):
    """Qualification proof: a false variant refused at another function or lemma counts as refused."""
    replace_once(d / "qualify.py", '    if where is None or f"{where.group(1)}:{where.group(2)}" != location:',
                 "    if False:")


def check_strict_any_value(d):
    """check-with-rattle.sh: UNICODE_CHECK_STRICT=0 turns the strict mode on instead of being refused."""
    replace_once(d / "check-with-rattle.sh", '    ""|1) ;;', "    *) ;;")


def check_strict_fixtures_unchecked(d):
    """check-with-rattle.sh strict: only sources.sha256 is checked up front, not fixtures.sha256."""
    replace_once(d / "check-with-rattle.sh", "for kind in sources fixtures; do", "for kind in sources; do")


def check_restore_record_ignored(d):
    """check-with-rattle.sh: runs while a restore record says a false variant may be in unicode/proved."""
    replace_once(d / "check-with-rattle.sh", 'if [ -e "$restore_record" ]; then', "if false; then")


def qualify_witness_message_ignored(d):
    """Qualify: a closed witness's false variant counts as refused with grind's message, not only its own exact one."""
    replace_once(d / "qualify.py", "    if (path, item) in REFUSAL_MESSAGES:\n", "    if False:\n")


def qualify_variant_applies_first_file_only(d):
    """Qualification proof: a false variant of two files is written only to its first file."""
    replace_once(d / "qualify.py", "        for target, (original, variant) in contents.items():\n            target.write_bytes(variant)\n",
                 "        for target, (original, variant) in list(contents.items())[:1]:\n            target.write_bytes(variant)\n")


def qualify_variant_restores_first_file_only(d):
    """Qualification proof: after a false variant of two files, only its first file is restored."""
    replace_once(d / "qualify.py",
                 "            for target, (original, variant) in contents.items():\n                write_atomically(target, original)\n",
                 "            for target, (original, variant) in list(contents.items())[:1]:\n"
                 "                write_atomically(target, original)\n")


def qualify_variant_unchanged_file_allowed(d):
    """Qualification proof: a false variant that leaves one of its files unchanged is applied anyway."""
    replace_once(d / "qualify.py", "        if variant == original:\n            raise Refusal(f\"the false variant changes nothing",
                 "        if False:\n            raise Refusal(f\"the false variant changes nothing")


def qualify_repair_first_file_only(d):
    """Qualification restore: only the first file of a restore record is put back."""
    replace_once(d / "qualify.py", '    files = entry["files"] if "files" in entry else [entry]\n',
                 '    files = entry["files"][:1] if "files" in entry else [entry]\n')


def qualify_repair_writes_before_checking(d):
    """Qualification restore: a file is put back before the next one is checked, so a refused repair changes the tree."""
    replace_once(d / "qualify.py", '        restore.append((target, original, item["file"]))\n',
                 '        write_atomically(target, original)\n        restore.append((target, original, item["file"]))\n')


def qualify_refusal_anchor_ignored(d):
    """Qualification proof: a variant with an anchor must be refused at the item's defining line, not the anchor's."""
    replace_once(d / "qualify.py", "    if start is None or anchor is None:\n        return start\n",
                 "    if True:\n        return start\n")


def qualify_refusal_anchor_anywhere(d):
    """Qualification proof: an anchor outside the item it must lie in still names the refusal's line."""
    replace_once(d / "qualify.py", "    return found[0] if start < found[0] < end else None\n", "    return found[0]\n")


def qualify_declarative_variants_unchecked(d):
    """Qualification proof: the proof pass runs without a variant of the declarative rules (spec alone, or spec and code)."""
    replace_once(d / "qualify.py", "    for proof_file in DECLARATIVE_PROOFS:\n", "    for proof_file in ():\n")


def bench_new_dir_reuses(d):
    """Bench: new_dir accepts an existing directory, so a run writes into earlier output."""
    replace_once(d / "bench" / "fresh.py", "path.mkdir(parents=True, exist_ok=False)", "path.mkdir(parents=True, exist_ok=True)")


def bench_check_new_disabled(d):
    """Bench: summarize.py and compare_short.py no longer refuse an existing output file before working."""
    replace_once(d / "bench" / "fresh.py", "    if Path(path).exists():\n        refuse(path)", "    if False:\n        refuse(path)")


def bench_run_sh_reuses(d):
    """Bench: run.sh accepts an existing UNICODE_BENCH_OUT directory."""
    replace_once(d / "bench" / "run.sh", 'if [ -e "$out" ]; then', 'if false; then')


def bench_ab_cpython_first_build_only(d):
    """Bench: ab.py checks only the first tree's first build against CPython, so a function only later trees have is never checked."""
    replace_once(d / "bench" / "ab.py", "               for (name, b), records in per.items()}",
                 "               for (name, b), records in list(per.items())[:1]}")


def bench_ab_cpython_unchecked_function(d):
    """Bench: ab.py's CPython check leaves out NFC."""
    replace_once(d / "bench" / "ab.py", '''                "nfc": unicodedata.normalize("NFC", text), "nfd"''', '''                "nfd"''')


QUALIFY_PLANTS = [(qualify_witness_message_ignored, "fixed"), (qualify_missing_input_ignored, "fixed"), (qualify_digest_unchecked, "fixed"),
                  (qualify_header_unchecked, "fixed"), (qualify_emoji_version_ignored, "fixed"),
                  (qualify_generated_version_unchecked, "fixed"), (qualify_generated_profile_unchecked, "fixed"),
                  (qualify_skipped_section_passes, "fixed"), (qualify_missing_section_passes, "fixed"),
                  (qualify_no_result_passes, "fixed"), (qualify_incomplete_run_passes, "fixed"),
                  (qualify_exit_status_ignored, "fixed"), (qualify_not_caught_passes, "fixed"),
                  (qualify_manifest_on_failure, "fixed"), (check_strict_presence_unchecked, "fixed"),
                  (check_strict_digest_unchecked, "fixed"), (qualify_signal_unhandled, "fixed"),
                  (qualify_log_run_orphans, "fixed"), (qualify_restore_record_skipped, "fixed"),
                  (qualify_repair_skips_restore, "fixed"), (qualify_restore_record_ignored, "fixed"),
                  (qualify_tree_commit_unchecked, "fixed"), (qualify_tree_status_unchecked, "fixed"),
                  (qualify_bazelrc_user_allowed, "fixed"), (qualify_expectations_ignored, "fixed"),
                  (qualify_skipping_unseen, "fixed"), (qualify_proof_versions_problem, "fixed"),
                  (qualify_refusal_any_failure, "fixed"), (qualify_refusal_location_ignored, "fixed"),
                  (check_strict_any_value, "fixed"), (check_strict_fixtures_unchecked, "fixed"),
                  (check_restore_record_ignored, "fixed"), (qualify_variant_applies_first_file_only, "fixed"),
                  (qualify_variant_restores_first_file_only, "fixed"), (qualify_variant_unchanged_file_allowed, "fixed"),
                  (qualify_repair_first_file_only, "fixed"), (qualify_repair_writes_before_checking, "fixed"),
                  (qualify_refusal_anchor_ignored, "fixed"), (qualify_refusal_anchor_anywhere, "fixed"),
                  (qualify_declarative_variants_unchecked, "fixed"), (bench_new_dir_reuses, "bench"),
                  (bench_check_new_disabled, "bench"), (bench_run_sh_reuses, "bench"),
                  (bench_ab_cpython_first_build_only, "bench"), (bench_ab_cpython_unchecked_function, "bench")]
QUALIFY_FILES = ["qualify.py", "check-with-rattle.sh", "bench", "versions", "proved"]  # and tests/*.sha256


def qualify_case(out, name, plant, test):
    """Exit status and the last line of the fixed test TEST run against a (planted) copy."""
    copy = out / name
    if copy.exists():
        shutil.rmtree(copy)
    root = copy / "unicode"
    root.mkdir(parents=True)
    for item in QUALIFY_FILES:
        source = HERE.parent / item
        if source.is_dir():
            shutil.copytree(source, root / item, ignore=shutil.ignore_patterns("__pycache__"))
        else:
            shutil.copy2(source, root / item)
    (root / "tests").mkdir()
    for pins in sorted((HERE.parent / "tests").glob("*.sha256")):
        shutil.copy2(pins, root / "tests" / pins.name)
    if plant:
        plant(root)
    if test == "fixed":
        status, text = run([sys.executable, "-I", str(HERE / "qualify_fixed.py"), str(root)], timeout=300)
    else:
        status, text = run([sys.executable, "-I", str(HERE / "bench_refusal.py"), str(root), str(copy / "work")],
                           timeout=300)
    failed = [l for l in text.splitlines() if l.startswith(("qualify_fixed: FAILED", "bench_refusal: FAILED"))]
    return status, failed[:1] or text.strip().splitlines()[-1:] or [""]


def qualify_main(out):
    """--qualify: the qualification bugs, each caught by its fixed test; the unchanged copy must pass both."""
    failures = 0
    for test in ("fixed", "bench"):
        status, last = qualify_case(out, f"unchanged-qualify-{test}", None, test)
        failures += report(None, status, None, None, last, f"unchanged-qualify-{test}")
    for plant, test in QUALIFY_PLANTS:
        status, last = qualify_case(out, plant.__name__, plant, test)
        caught = test if status != 0 and ": FAILED: " in last[0] else None
        failures += report(plant, status, caught, test, last, None)
    if failures:
        raise SystemExit(f"planted: {failures} unexpected result(s)")
    print(f"planted: the unchanged qualification copy passed and all {len(QUALIFY_PLANTS)} planted qualification "
          f"bugs were caught ({sum(t == 'fixed' for _, t in QUALIFY_PLANTS)} by tests/qualify_fixed.py, "
          f"{sum(t == 'bench' for _, t in QUALIFY_PLANTS)} by tests/bench_refusal.py)")


def main():
    if sys.argv[1:2] == ["--qualify"]:
        out = Path(sys.argv[2]).resolve()
        out.mkdir(parents=True, exist_ok=True)
        qualify_main(out)
        return
    if sys.argv[1:2] == ["--grapheme-profile"]:
        grapheme_profile_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
        return
    if sys.argv[1:2] == ["--grapheme-bridge"]:
        grapheme_bridge_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
        return
    if sys.argv[1:2] == ["--grapheme-linked-control"]:
        grapheme_linked_control_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
        return
    if sys.argv[1:2] == ["--word-bridge"]:
        word_bridge_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
        return
    if sys.argv[1:2] == ["--word-linked-control"]:
        word_linked_control_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
        return
    if sys.argv[1:2] == ["--lib-linked-control"]:
        lib_linked_control_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
        return
    if sys.argv[1:2] == ["--migration"]:
        out = Path(sys.argv[4]).resolve()
        out.mkdir(parents=True, exist_ok=True)
        migration_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve(), out)
        return
    if sys.argv[1:2] == ["--word-profile"]:
        word_profile_main(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
        return
    generated, out = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    with_grapheme = (generated / "grapheme.rs").exists() and (generated / "grapheme.txt").exists()
    runs = [(None, "main"), *[(p, "main") for p in PLANTS]]
    runs += [(None, "bridge"), *[(p, "bridge") for p in BRIDGE_PLANTS]]
    runs += [(None, "alloc"), *[(p, "alloc") for p in ALLOC_PLANTS]]
    if with_grapheme:
        runs += [(None, "grapheme"), *[(p, "grapheme") for p in GRAPHEME_PLANTS]]
    with_word = with_grapheme and (generated / "word.rs").exists() and (generated / "word.txt").exists()
    if with_word:
        runs += [(None, "word"), *[(p, "word") for p in WORD_PLANTS]]
    with_identifier = (generated / "nfkc_cf.txt").exists() and (generated / "nfkc_cf_values.txt").exists()
    caseless_plants = CASELESS_PLANTS + (IDENTIFIER_PLANTS if with_identifier else [])
    runs += [(None, "caseless"), *[(p, "caseless") for p in caseless_plants]]
    caseless_alloc_plants = CASELESS_ALLOC_PLANTS + (IDENTIFIER_ALLOC_PLANTS if with_identifier else [])
    runs += [(None, "caseless_alloc"), *[(p, "caseless_alloc") for p in caseless_alloc_plants]]
    failures = 0
    for plant, source in runs:
        name = plant.__name__ if plant else {"main": "unchanged", "grapheme": "unchanged-grapheme",
                                             "word": "unchanged-word",
                                             "bridge": "unchanged-bridge", "alloc": "unchanged-alloc",
                                             "caseless": "unchanged-caseless",
                                             "caseless_alloc": "unchanged-caseless-alloc"}[source]
        copy = out / name
        if copy.exists():
            shutil.rmtree(copy)
        shutil.copytree(generated, copy)
        if plant:
            plant(copy)
        binary = copy / BINARIES[source]
        build(copy, binary, {"alloc": "main", "caseless_alloc": "caseless"}.get(source, source))
        if source == "alloc":
            status, where = alloc(binary)
        elif source == "caseless_alloc":
            status, where = caseless_alloc(binary, with_identifier, plant)
        else:
            status, where = tiny(binary, source)
        # A planted bug counts as caught only by a failed assertion in the test source (for
        # alloc: an edge case reported TOO HIGH).
        ok = status == 0 if plant is None else status != 0 and where is not None
        failures += not ok
        verdict = ("passes" if ok else "FAILS") if plant is None else ("caught" if ok else "NOT CAUGHT")
        print(f"{name:42} exit {status:3}  {verdict:10}  {where or '-':22}  "
              f"{plant.__doc__ if plant else 'the generated crate as is'}")
    failures += ucd_runs(generated, out)
    failures += nfkc_cf_generator_runs(out)
    if failures:
        raise SystemExit(f"planted: {failures} unexpected result(s)")
    print(f"planted: the unchanged copy passed and all {len(PLANTS)} planted bugs were caught by --tiny")
    print(f"planted: the unchanged copy passed the bridge and all {len(BRIDGE_PLANTS)} planted bridge bugs "
          f"were caught by unicode_bridge")
    print(f"planted: the unchanged copy passed tests/alloc.py and all {len(ALLOC_PLANTS)} planted alloc bug(s) "
          f"were caught by it")
    identifier = (f"and all {len(IDENTIFIER_PLANTS)} identifier (D147) bugs" if with_identifier else
                  f"({len(IDENTIFIER_PLANTS)} identifier bugs skipped: no nfkc_cf.txt and nfkc_cf_values.txt in "
                  f"{generated.name}; run generate_nfkc_casefold.py)")
    print(f"planted: the unchanged caseless copy passed and all {len(CASELESS_PLANTS)} planted caseless bugs "
          f"{identifier} were caught by caseless_check --tiny")
    identifier_alloc = (f" and all {len(IDENTIFIER_ALLOC_PLANTS)} identifier (D147) alloc bugs" if with_identifier else
                        f" ({len(IDENTIFIER_ALLOC_PLANTS)} identifier alloc bugs skipped: no NFKC_CF tables)")
    print(f"planted: the unchanged caseless copy passed tests/caseless_alloc.py"
          f"{' --identifier' if with_identifier else ''} and all {len(CASELESS_ALLOC_PLANTS)} planted caseless "
          f"alloc bug(s){identifier_alloc} were caught by it")
    if with_grapheme:
        print(f"planted: the unchanged grapheme copy passed and all {len(GRAPHEME_PLANTS)} planted grapheme bugs "
              f"were caught by grapheme_check --tiny")
    else:
        print(f"planted: {len(GRAPHEME_PLANTS)} grapheme bugs skipped (no grapheme.rs and grapheme.txt in "
              f"{generated.name}; run generate_grapheme.py)")
    if with_word:
        print(f"planted: the unchanged word copy passed and all {len(WORD_PLANTS)} planted word bugs were caught by "
              f"word_check --tiny")
    else:
        print(f"planted: {len(WORD_PLANTS)} word bugs skipped (no word.rs and word.txt, or no grapheme.rs and "
              f"grapheme.txt, in {generated.name}; run generate_word.py and generate_grapheme.py)")


if __name__ == "__main__":
    main()
