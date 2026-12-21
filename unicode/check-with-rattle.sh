#!/usr/bin/env bash
# Everything for unicode/ with the real Rattle compiler (unproved builds), in this order (after
# printing the commit and `git status --short` of the tree it runs on):
#   1. generate the tables from CPython (source table generation) and check both pin files;
#   2. build the self-check against `cascabel_unicode=$out/lib.rs,core,std` (as consumers do)
#      and the plain-Rattle `unicode_bounds` crate;
#   3. the fixed regression tests (--tiny), and UNICODE_VERSION is 15.0.0;
#   4. tests/compare.py: every scalar and 17,375 strings against CPython (shares the data source);
#   5. tests/ucd.py: the independent reference test against the official files, when
#      UNICODE_UCD_DIR names a directory holding the three pinned files;
#   5b. tests/bridge.rs: the adapter's own copies of digit_in_run, fits and
#      ascii_digit_value_of_scalar (exported by the test-only feature `test_bridge`) against the
#      proved unicode_bounds functions, exhaustively on small and table domains, at every
#      boundary and the integer extremes, and on 4,000,000 pseudo-random samples each (agreement,
#      not proof); a bridge built against the linked adapter must refuse to run (it would
#      compare unicode_bounds with itself); then the opt-in linked build (feature `unicode_bounds`, unicode_bounds added to
#      the adapter's dependencies), which calls unicode_bounds instead of the copies, with the
#      fixed tests, compare.py and (with UNICODE_UCD_DIR) ucd.py on it;
#   5c. caseless matching: tests/caseless.rs built against the same lib.rs (`caseless_check`), its
#      fixed tests, tests/caseless_cpython.py (every scalar and 20,023 strings against CPython for
#      NFD, NFKD and the keys of D144 to D146, and the predicates of D144 to D146 on 87,866 pairs,
#      7,819 of them two ASCII strings; shares the data source) and tests/caseless_alloc.py
#      (peak RSS of bounded caseless keys and matches against their documented bounds);
#   6. the opt-in grapheme crate, when UNICODE_UCD_DIR also holds its three pinned files:
#      generate_grapheme.py into the same directory, its pin, the build of tests/grapheme.rs
#      against `cascabel_unicode_grapheme=$out/grapheme.rs,core,std`, its fixed tests,
#      UNICODE_VERSION 15.0.0 and rule profile uax29-r41, and tests/grapheme_ucd.py (every
#      scalar's properties, every GraphemeBreakTest.txt line, a rules reference on seeded strings);
#      then tests/grapheme_bridge.rs (feature test_bridge): the crate's own GB9c and GB11
#      transitions and its production joins and advance against the proved unicode_bounds ones,
#      exhaustively on every state and value, and on 200,000 pseudo-random texts against the
#      proved conjunct_joins_after and pictographic_joins_after (agreement, not proof), its six
#      planted bugs (tests/planted.py --grapheme-bridge), the refusal of a bridge built against the
#      linked crate, and the opt-in linked build (feature unicode_bounds), which calls
#      unicode_bounds instead of the copies, with the fixed tests and tests/grapheme_ucd.py;
#   6d. the opt-in word boundary crate, when step 6 ran and UNICODE_UCD_DIR also holds
#      WordBreakProperty.txt and WordBreakTest.txt: generate_word.py into the same directory, its
#      pin (tests/data-word.sha256), the build of tests/word.rs against
#      `cascabel_unicode_word=$out/word.rs,core,std` (and the grapheme crate, which only the test
#      uses), its fixed tests, UNICODE_VERSION 15.0.0 and word rule profile uax29-r41, and
#      tests/word_ucd.py (every scalar's properties, every WordBreakTest.txt line, a rules reference
#      on a seeded sample, the word classification, the word boundaries that fall inside a grapheme
#      cluster, reported, and the examples of tests/fixtures/word-in-grapheme-15.0.0.txt);
#   6c. identifier caseless matching (D147), when UNICODE_UCD_DIR also holds
#      DerivedNormalizationProps.txt: tests/nfkc_casefold_refusals.py (wrong inputs are refused
#      and write no table; the unchanged inputs write LICENSE-UNICODE beside the tables),
#      generate_nfkc_casefold.py into the same directory, its pin
#      (tests/data-nfkc-cf.sha256), a build with the feature nfkc_casefold, its fixed tests and
#      tests/caseless_ucd.py, the independent reference test of NFD, NFKD and all four keys (every
#      scalar, every NormalizationTest.txt column, hard cases, a seeded sample) and of the
#      predicates (equality of keys, reflexive, symmetric, transitive, D145 implies D146, and the
#      known pairs showing that D144 does not imply D145 and D146 does not imply D147); then
#      tests/caseless_alloc.py --identifier: the bounded identifier key and match refused by the
#      early check (ceil(D / 4) > max_output_bytes) must stay at the floor, and a key refused only
#      after it must reach its scratch;
#   6b. generate_ucd.py, when UNICODE_UCD_DIR holds every file of versions/15.0.0/sources.sha256
#      but WordBreakProperty.txt (which only --word reads): all tables again from the official files alone (no unicodedata) into a separate directory
#      (with --word when step 6d ran), which must be byte-for-byte the output of steps 1, 6 and 6d
#      (tests/ucd_tables.py) and match
#      the same pin files; then version_diff.py's per-scalar model of 15.0.0 against the built
#      unicode_check and grapheme_check on every scalar (--cross-check); then tests/ucd_tools.py:
#      altered, missing and wrong-version inputs must be refused by generate_ucd.py (leaving no
#      output directory) and by version_diff.py (with the 18.0.0 files too, when present), every
#      generator must refuse to write into a directory holding output of another Unicode version, and
#      generate_ucd.py's string model (Ucd.normalize) must match every NormalizationTest.txt line,
#      and version_diff.py's report must be right on a constructed alteration of the 15.0.0 data
#      (and, with the 18.0.0 files, keep the stability guarantees and match its listing pin);
#   7. tests/alloc.py: peak RSS of bounded refusals on about 1 MiB of U+FDFA, each against a bound
#      from the documented formula plus a 16 MiB RSS margin. Only these refusals are tested: input
#      one byte over the limit, invalid UTF-8, and output limits 0 and 65,536 (on this input every
#      one is refused before any scratch, so the bound is the margin, or 64 x 65,536 bytes more);
#      per normalizing transform, the largest output limit the early check (D > 4 x limit) must
#      refuse before any scratch (bound: the margin; a looser check allocates about 96 MiB for
#      Nfkc and NfkcThenCasefold); and, per normalizing transform, an output limit that passes the
#      early check, which refuses only after the scratch is allocated (upper bound
#      64 x max_output_bytes, lower bound the scratch 16 x D less the margin). Refusals after the
#      early check still allocate the scratch; nothing here shows that other inputs avoid it;
#   8. tests/planted.py: fifteen planted bugs, each must fail the fixed tests, twelve caseless bugs
#      (plus four identifier bugs when step 6c ran) that must fail caseless_check --tiny, one
#      caseless allocation bug (plus three identifier allocation bugs when step 6c ran) that must
#      fail tests/caseless_alloc.py, three generate_nfkc_casefold.py
#      bugs that must fail tests/nfkc_casefold_refusals.py (when step 6c ran), three bugs in the
#      helper copies that must fail the bridge, one bug that loosens the early output check and
#      must fail tests/alloc.py, plus twelve grapheme bugs that must fail the
#      grapheme fixed tests when step 6 ran, nineteen word bugs that must fail the word fixed tests
#      when step 6d ran (two of them by its time budget); when step 6b ran, five generate_ucd.py bugs (four
#      caught by the byte equality of tests/ucd_tables.py, one by a generator assertion) and two
#      version_diff.py bugs caught by --cross-check, and twenty-four UCD tool bugs (twelve refusals, three
#      of them for --word, two for grapheme rule profiles, two for the 18.0.0 word rule profile and two
#      that let one output directory mix Unicode versions, one string-model and eleven version_diff.py
#      report bugs) each caught by its section of
#      tests/ucd_tools.py, run with --upgrade when UNICODE_UPGRADE_UCD_DIR holds the 18.0.0 files (two of
#      the --word ones are skipped without WordBreakProperty.txt, and four that need the 18.0.0 grapheme
#      profile and report without the 18.0.0 files, and the word profile ones without the 18.0.0
#      WordBreakProperty.txt); with UNICODE_UPGRADE_UCD_DIR, one bug that keeps UNICODE_VERSION
#      15.0.0 in the 18.0.0 output;
#   9. demo/build.sh: the neutral import demonstration (`unicode_core`, core and std only);
#  10. the demonstration upgrade, when UNICODE_UPGRADE_UCD_DIR holds the official Unicode 18.0.0
#      files of versions/18.0.0/sources.sha256 and fixtures.sha256: generate_ucd.py 18.0.0
#      --grapheme into a separate directory, its own pins (versions/18.0.0/tables.sha256 and
#      tables-grapheme.sha256), a build of tests/main.rs against it, its fixed tests,
#      UNICODE_VERSION 18.0.0, and tests/ucd.py against the 18.0.0 files; the 18.0.0 grapheme
#      crate (rule profile uax29-r49, GB9c): the build of tests/grapheme.rs against it, its fixed
#      tests, UNICODE_VERSION 18.0.0 and profile uax29-r49, tests/grapheme_ucd.py 18.0.0 (every
#      scalar's properties with Indic_Conjunct_Break, all 853 GraphemeBreakTest.txt lines, a rules
#      reference on seeded strings, the GB9c fixture lines) and tests/planted.py
#      --grapheme-profile (twelve GB9c bugs, each must fail its fixed tests), and the same bridge,
#      planted bugs and linked build as step 6 on the 18.0.0 crate; then version_diff.py's
#      model of 18.0.0 against both builds (--cross-check) and, when step 6b ran, the 15.0.0 to
#      18.0.0 report (counts printed; the machine-readable listing, written to
#      $next/version-diff-15.0.0.json, must match versions/18.0.0/reports.sha256). When only
#      DerivedCoreProperties.txt is missing (it is read only by the 18.0.0 grapheme rule profile),
#      the transform part still runs (generate_ucd.py 18.0.0 without --grapheme, its tables pin,
#      the main.rs build, its fixed tests, UNICODE_VERSION, tests/ucd.py and --cross-check of the
#      transforms); the grapheme crate, its planted bugs, the report and the 18.0.0 cases of
#      tests/ucd_tools.py and tests/planted.py are reported as skipped, naming the file. The 18.0.0
#      word crate (word rule profile uax29-r49), when the grapheme crate of the upgrade ran and
#      UNICODE_UPGRADE_UCD_DIR also holds WordBreakProperty.txt and WordBreakTest.txt (read only by
#      --word and its test; without them the rest still runs and the word part is reported as
#      skipped, naming the files): generate_ucd.py 18.0.0 --grapheme --word, its pin
#      (versions/18.0.0/tables-word.sha256), the build of tests/word.rs against it and the 18.0.0
#      grapheme crate, its fixed tests, UNICODE_VERSION 18.0.0 and profile uax29-r49,
#      tests/word_ucd.py 18.0.0 (every scalar's properties, all 1944 WordBreakTest.txt lines, the
#      rules reference on seeded strings, the examples of tests/fixtures/word-in-grapheme-18.0.0.txt)
#      and tests/planted.py --word-profile (the word bugs of what differs between the profiles, each
#      must fail its fixed tests).
#  11. the migration report, when the 15.0.0 word and identifier (D147) steps and the 18.0.0 word
#      crate ran: tests/migration_probe.rs built against each version's lib.rs, grapheme.rs and
#      word.rs (two separate programs, one data version each; the 15.0.0 one with the identifier
#      key), migration_report.py on tests/fixtures/migration-keys.txt (its listing, written to
#      $next/migration-15.0.0-18.0.0.json, must match versions/18.0.0/migration.sha256),
#      tests/migration_fixed.py (the comparison logic and the probe check on stub probes, every
#      listed result, summary count and printed line recomputed from fresh runs of both probes, a
#      fixture with its own pin file, the normalization and folding results against
#      generate_ucd.py's model, and the refusals) and tests/planted.py --migration (sixteen report
#      bugs, each must fail it).
# The verified build of unicode/proved is separate (see PROOF-STATUS.md); it needs Bazel.
#
# Without UNICODE_CHECK_STRICT this is the lightweight check: every step whose files are absent
# reports itself skipped and the rest runs. UNICODE_CHECK_STRICT=1 (what `qualify.py full` sets;
# see USAGE.md, Qualification) changes three things and nothing else: before anything runs, every
# file of versions/15.0.0/{sources,fixtures}.sha256 must be in UNICODE_UCD_DIR and every file of
# versions/18.0.0/{sources,fixtures}.sha256 in UNICODE_UPGRADE_UCD_DIR, each matching its SHA-256
# (else exit 3); each step prints a line "@@ section NAME" when it starts and the last line is
# "@@ complete"; and a step that would report itself skipped stops the run with exit 3 instead.
# UNICODE_CHECK_STRICT must be 1, empty or unset; any other value (0 included) stops it with exit 2.
#
# In both modes the script refuses (exit 3) to run while the restore record of qualify.py exists
# (unicode-qualify-restore.json in the git directory): a proof pass that was killed may have left a
# false variant in unicode/proved. `python3 -I unicode/qualify.py restore` puts the file back.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
strict=${UNICODE_CHECK_STRICT:-}
case "$strict" in
    ""|1) ;;
    *)
        echo "UNICODE_CHECK_STRICT is '$strict': set it to 1 for the strict mode, or leave it unset or empty for the lightweight check" >&2
        exit 2
        ;;
esac
section() { [ -z "$strict" ] || echo "@@ section $1"; }
# A skipped step: the same message as always; in strict mode the run stops there.
skipped() {
    echo "$1"
    if [ -n "$strict" ]; then
        echo "strict: a required step was skipped (the line above); stopping" >&2
        exit 3
    fi
}
# Which tree this log is of: the commit and any uncommitted change, first.
if git -C "$here" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "tree: commit $(git -C "$here" rev-parse HEAD)"
    echo "tree: git status --short (empty when clean):"
    git -C "$here" status --short
    echo "tree: end of git status"
    restore_record=$(git -C "$here" rev-parse --path-format=absolute --git-path unicode-qualify-restore.json)
else
    echo "tree: not a git checkout"
    restore_record="$here/.unicode-qualify-restore.json"
fi
if [ -e "$restore_record" ]; then
    echo "$restore_record exists: an interrupted qualify.py proof pass may have left a false variant in unicode/proved; run python3 -I unicode/qualify.py restore first" >&2
    exit 3
fi
if [ -n "$strict" ]; then
    # Every pinned input of both versions, present and matching its digest, before anything runs.
    for pair in "15.0.0:${UNICODE_UCD_DIR:-}:UNICODE_UCD_DIR" "18.0.0:${UNICODE_UPGRADE_UCD_DIR:-}:UNICODE_UPGRADE_UCD_DIR"; do
        IFS=: read -r pin_version pin_dir pin_variable <<<"$pair"
        [ -n "$pin_dir" ] || { echo "strict: $pin_variable is not set" >&2; exit 3; }
        for kind in sources fixtures; do
            for name in $(cut -d' ' -f3 "$here/versions/$pin_version/$kind.sha256"); do
                [ -f "$pin_dir/$name" ] || {
                    echo "strict: $pin_variable lacks $name (versions/$pin_version/$kind.sha256)" >&2
                    exit 3
                }
            done
            (cd "$pin_dir" && sha256sum --quiet -c "$here/versions/$pin_version/$kind.sha256") || {
                echo "strict: a file in $pin_variable does not match versions/$pin_version/$kind.sha256" >&2
                exit 3
            }
        done
    done
    echo "strict: every file of versions/15.0.0 and versions/18.0.0 (sources, fixtures) is present and matches its pin"
fi
scratch=${CASCABEL_SCRATCH:-"$HOME/.cache/cascabel"}
mkdir -p "$scratch"
case "$(stat -f -c %T "$scratch")" in tmpfs|ramfs) exit 2 ;; esac
out=$(mktemp -d "$scratch/unicode.XXXXXXXX")
lib=${RATTLE_LIBRARY:-"${RATTLE_CHECKOUT:?}/library"}
compiler=${RATTLE:-"${RATTLE_CHECKOUT:?}/build/rattle"}
export PYTHONDONTWRITEBYTECODE=1
section generate
python3 "$here/generate.py" "$out"
(cd "$out" && sha256sum -c "$here/tests/data.sha256" && sha256sum -c "$here/tests/data-extra.sha256")
# The adapter must stay framework-independent: no Cascabel crate is named.
if grep -nE '(use|extern crate)[[:space:]]+cascabel' "$out/lib.rs"; then
    echo "lib.rs names a Cascabel crate" >&2
    exit 1
fi
section build
"$compiler" build --unproved --crate-name unicode_check --output "$out/unicode_check" \
    --library-crates core,os,access,heap,global,alloc,std \
    core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os" \
    heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core" \
    alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "unicode_bounds=$here/proved/src/lib.rt,core,std" \
    "cascabel_unicode=$out/lib.rs,core,std" \
    "unicode_check=$here/tests/main.rs,core,std,cascabel_unicode,unicode_bounds"
"$out/unicode_check" --tiny
version=$("$out/unicode_check" --unicode-version)
[ "$version" = 15.0.0 ] || { echo "UNICODE_VERSION is $version, not 15.0.0" >&2; exit 1; }
echo "UNICODE_VERSION: $version"
section compare
python3 "$here/tests/compare.py" "$out/unicode_check"
if [ -n "${UNICODE_UCD_DIR:-}" ]; then
    section ucd
    python3 "$here/tests/ucd.py" "$out/unicode_check" "$UNICODE_UCD_DIR"
else
    skipped "Independent Unicode fixtures skipped. Set UNICODE_UCD_DIR to run them."
fi
std_crates=(--library-crates core,os,access,heap,global,alloc,std
    core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os"
    heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core"
    alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os")
# The grapheme crate in DIR (Unicode VERSION, rule profile PROFILE): its own GB9c and GB11
# transitions against the proved unicode_bounds ones (tests/grapheme_bridge.rs; agreement, not
# proof) and the planted bugs that test must catch; a bridge built against the linked crate must
# refuse to run; then the opt-in linked build (feature unicode_bounds), whose joins and advance
# call unicode_bounds instead of the copies, with the fixed tests and tests/grapheme_ucd.py
# (arguments after PROFILE).
grapheme_proved_transitions() {
    local dir=$1 version=$2 profile=$3
    shift 3
    "$compiler" build --unproved --crate-name grapheme_bridge --output "$dir/grapheme_bridge" \
        --feature cascabel_unicode_grapheme/test_bridge "${std_crates[@]}" \
        "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode_grapheme=$dir/grapheme.rs,core,std" \
        "grapheme_bridge=$here/tests/grapheme_bridge.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"
    "$dir/grapheme_bridge"
    mkdir -p "$dir.planted-gbridge"
    python3 -I "$here/tests/planted.py" --grapheme-bridge "$dir" "$dir.planted-gbridge"
    "$compiler" build --unproved --crate-name grapheme_bridge --output "$dir/grapheme_bridge_linked" \
        --feature cascabel_unicode_grapheme/test_bridge --feature cascabel_unicode_grapheme/unicode_bounds \
        "${std_crates[@]}" "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode_grapheme=$dir/grapheme.rs,core,std,unicode_bounds" \
        "grapheme_bridge=$here/tests/grapheme_bridge.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"
    if "$dir/grapheme_bridge_linked" 10 >"$dir/grapheme_bridge_linked.out" 2>&1; then
        echo "the grapheme bridge ran against the linked crate instead of refusing" >&2
        exit 1
    fi
    grep -q "would compare unicode_bounds with itself" "$dir/grapheme_bridge_linked.out" || {
        cat "$dir/grapheme_bridge_linked.out" >&2
        echo "the grapheme bridge against the linked crate failed for another reason" >&2
        exit 1
    }
    echo "grapheme bridge against the linked crate: refused (it would compare unicode_bounds with itself)"
    "$compiler" build --unproved --crate-name grapheme_check --output "$dir/grapheme_check_linked" \
        --feature cascabel_unicode_grapheme/unicode_bounds "${std_crates[@]}" \
        "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode_grapheme=$dir/grapheme.rs,core,std,unicode_bounds" \
        "grapheme_check=$here/tests/grapheme.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"
    "$dir/grapheme_check_linked" --tiny
    [ "$("$dir/grapheme_check_linked" --unicode-version)" = "$version" ] || { echo "linked grapheme crate: not $version" >&2; exit 1; }
    [ "$("$dir/grapheme_check_linked" --profile)" = "$profile" ] || { echo "linked grapheme crate: not $profile" >&2; exit 1; }
    python3 -I "$here/tests/grapheme_ucd.py" "$dir/grapheme_check_linked" "$@"
    mkdir -p "$dir.planted-glinked"
    python3 -I "$here/tests/planted.py" --grapheme-linked-control "$dir" "$dir.planted-glinked"
    echo "linked grapheme crate (feature unicode_bounds): Unicode $version, rule profile $profile: the fixed tests and tests/grapheme_ucd.py passed"
}
# The word crate in DIR (Unicode VERSION, word rule profile PROFILE): its own fallback helpers
# against unicode_bounds (tests/word_bridge.rs; agreement, not proof) and the planted bugs that
# test must catch; a bridge built against the linked crate must refuse to run; then the opt-in
# linked build (feature unicode_bounds) with the fixed tests and tests/word_ucd.py, and the
# linked-control mutations (tests/planted.py --word-linked-control).
word_proved_transitions() {
    local dir=$1 version=$2 profile=$3 ucd_dir=$4 grapheme_check=$5
    shift 5
    "$compiler" build --unproved --crate-name word_bridge --output "$dir/word_bridge" \
        --feature cascabel_unicode_word/test_bridge "${std_crates[@]}" \
        "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode_word=$dir/word.rs,core,std" \
        "word_bridge=$here/tests/word_bridge.rs,core,std,cascabel_unicode_word,unicode_bounds"
    "$dir/word_bridge"
    mkdir -p "$dir.planted-wbridge"
    python3 -I "$here/tests/planted.py" --word-bridge "$dir" "$dir.planted-wbridge"
    "$compiler" build --unproved --crate-name word_bridge --output "$dir/word_bridge_linked" \
        --feature cascabel_unicode_word/test_bridge --feature cascabel_unicode_word/unicode_bounds \
        "${std_crates[@]}" "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode_word=$dir/word.rs,core,std,unicode_bounds" \
        "word_bridge=$here/tests/word_bridge.rs,core,std,cascabel_unicode_word,unicode_bounds"
    if "$dir/word_bridge_linked" 10 >"$dir/word_bridge_linked.out" 2>&1; then
        echo "the word bridge ran against the linked crate instead of refusing" >&2
        exit 1
    fi
    grep -q "would compare unicode_bounds with itself" "$dir/word_bridge_linked.out" || {
        cat "$dir/word_bridge_linked.out" >&2
        echo "the word bridge against the linked crate failed for another reason" >&2
        exit 1
    }
    echo "word bridge against the linked crate: refused (it would compare unicode_bounds with itself)"
    "$compiler" build --unproved --crate-name word_check --output "$dir/word_check_linked" \
        --feature cascabel_unicode_word/unicode_bounds "${std_crates[@]}" \
        "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode_word=$dir/word.rs,core,std,unicode_bounds" \
        "cascabel_unicode_grapheme=$dir/grapheme.rs,core,std" \
        "word_check=$here/tests/word.rs,core,std,cascabel_unicode_word,cascabel_unicode_grapheme"
    "$dir/word_check_linked" --tiny
    [ "$("$dir/word_check_linked" --unicode-version)" = "$version" ] || { echo "linked word crate: not $version" >&2; exit 1; }
    [ "$("$dir/word_check_linked" --profile)" = "$profile" ] || { echo "linked word crate: not $profile" >&2; exit 1; }
    python3 -I "$here/tests/word_ucd.py" "$dir/word_check_linked" "$ucd_dir" "$grapheme_check" "$@"
    mkdir -p "$dir.planted-wlinked"
    python3 -I "$here/tests/planted.py" --word-linked-control "$dir" "$dir.planted-wlinked"
    echo "linked word crate (feature unicode_bounds): Unicode $version, word rule profile $profile: the fixed tests and tests/word_ucd.py passed"
}
section bridge
"$compiler" build --unproved --crate-name unicode_bridge --output "$out/unicode_bridge" \
    --feature cascabel_unicode/test_bridge "${std_crates[@]}" \
    "unicode_bounds=$here/proved/src/lib.rt,core,std" \
    "cascabel_unicode=$out/lib.rs,core,std" \
    "unicode_bridge=$here/tests/bridge.rs,core,std,cascabel_unicode,unicode_bounds"
"$out/unicode_bridge"
# A bridge built against the linked adapter would compare unicode_bounds with itself; it must
# refuse to run rather than report agreement.
"$compiler" build --unproved --crate-name unicode_bridge --output "$out/unicode_bridge_linked" \
    --feature cascabel_unicode/test_bridge --feature cascabel_unicode/unicode_bounds "${std_crates[@]}" \
    "unicode_bounds=$here/proved/src/lib.rt,core,std" \
    "cascabel_unicode=$out/lib.rs,core,std,unicode_bounds" \
    "unicode_bridge=$here/tests/bridge.rs,core,std,cascabel_unicode,unicode_bounds"
if "$out/unicode_bridge_linked" 1 >"$out/bridge_linked.out" 2>&1; then
    echo "the bridge ran against the linked adapter instead of refusing" >&2
    exit 1
fi
grep -q "would compare unicode_bounds with itself" "$out/bridge_linked.out" || {
    cat "$out/bridge_linked.out" >&2
    echo "the bridge against the linked adapter failed for another reason" >&2
    exit 1
}
echo "bridge against the linked adapter: refused (it would compare unicode_bounds with itself)"
section linked
"$compiler" build --unproved --crate-name unicode_check --output "$out/unicode_check_linked" \
    --feature cascabel_unicode/unicode_bounds "${std_crates[@]}" \
    "unicode_bounds=$here/proved/src/lib.rt,core,std" \
    "cascabel_unicode=$out/lib.rs,core,std,unicode_bounds" \
    "unicode_check=$here/tests/main.rs,core,std,cascabel_unicode,unicode_bounds"
echo "linked build (feature unicode_bounds):"
"$out/unicode_check_linked" --tiny
python3 "$here/tests/compare.py" "$out/unicode_check_linked"
if [ -n "${UNICODE_UCD_DIR:-}" ]; then
    python3 "$here/tests/ucd.py" "$out/unicode_check_linked" "$UNICODE_UCD_DIR"
fi
python3 -I "$here/tests/alloc.py" "$out/unicode_check_linked"
"$compiler" build --unproved --crate-name caseless_check --output "$out/caseless_check_linked" \
    --feature cascabel_unicode/unicode_bounds "${std_crates[@]}" \
    "unicode_bounds=$here/proved/src/lib.rt,core,std" \
    "cascabel_unicode=$out/lib.rs,core,std,unicode_bounds" \
    "caseless_check=$here/tests/caseless.rs,core,std,cascabel_unicode"
"$out/caseless_check_linked" --tiny
python3 -I "$here/tests/caseless_alloc.py" "$out/caseless_check_linked"
mkdir -p "$out.planted-llinked"
python3 -I "$here/tests/planted.py" --lib-linked-control "$out" "$out.planted-llinked"
# Caseless matching (D144 to D146) and NFD/NFKD need no new table: the same lib.rs, built as
# consumers build it, under tests/caseless.rs.
section caseless
"$compiler" build --unproved --crate-name caseless_check --output "$out/caseless_check" "${std_crates[@]}" \
    "cascabel_unicode=$out/lib.rs,core,std" \
    "caseless_check=$here/tests/caseless.rs,core,std,cascabel_unicode"
"$out/caseless_check" --tiny
python3 -I "$here/tests/caseless_cpython.py" "$out/caseless_check"
python3 -I "$here/tests/caseless_alloc.py" "$out/caseless_check"
grapheme_files="GraphemeBreakProperty.txt emoji-data.txt GraphemeBreakTest.txt"
missing=""
for name in $grapheme_files; do
    [ -n "${UNICODE_UCD_DIR:-}" ] && [ -f "$UNICODE_UCD_DIR/$name" ] || missing="$missing $name"
done
if [ -z "$missing" ]; then
    section grapheme
    python3 "$here/generate_grapheme.py" "$out" "$UNICODE_UCD_DIR"
    (cd "$out" && sha256sum -c "$here/tests/data-grapheme.sha256")
    if grep -nE '(use|extern crate)[[:space:]]+cascabel' "$out/grapheme.rs"; then
        echo "grapheme.rs names a Cascabel crate" >&2
        exit 1
    fi
    "$compiler" build --unproved --crate-name grapheme_check --output "$out/grapheme_check" \
        --library-crates core,os,access,heap,global,alloc,std \
        core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os" \
        heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core" \
        alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
        "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode_grapheme=$out/grapheme.rs,core,std" \
        "grapheme_check=$here/tests/grapheme.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"
    "$out/grapheme_check" --tiny
    version=$("$out/grapheme_check" --unicode-version)
    [ "$version" = 15.0.0 ] || { echo "grapheme UNICODE_VERSION is $version, not 15.0.0" >&2; exit 1; }
    profile=$("$out/grapheme_check" --profile)
    [ "$profile" = uax29-r41 ] || { echo "grapheme rule profile is $profile, not uax29-r41" >&2; exit 1; }
    echo "grapheme crate: UNICODE_VERSION $version, rule profile $profile"
    python3 -I "$here/tests/grapheme_ucd.py" "$out/grapheme_check" "$UNICODE_UCD_DIR"
    grapheme_proved_transitions "$out" 15.0.0 uax29-r41 "$UNICODE_UCD_DIR"
else
    skipped "Grapheme crate skipped: UNICODE_UCD_DIR lacks$missing (see USAGE.md, Grapheme clusters)."
fi
word_files="WordBreakProperty.txt emoji-data.txt WordBreakTest.txt"
missing=""
for name in $word_files; do
    [ -n "${UNICODE_UCD_DIR:-}" ] && [ -f "$UNICODE_UCD_DIR/$name" ] || missing="$missing $name"
done
[ -e "$out/grapheme_check" ] || missing="$missing (the grapheme step's files)"
if [ -z "$missing" ]; then
    section word
    python3 -I "$here/generate_word.py" "$out" "$UNICODE_UCD_DIR"
    (cd "$out" && sha256sum -c "$here/tests/data-word.sha256")
    if grep -nE '(use|extern crate)[[:space:]]+cascabel' "$out/word.rs"; then
        echo "word.rs names a Cascabel crate" >&2
        exit 1
    fi
    "$compiler" build --unproved --crate-name word_check --output "$out/word_check" "${std_crates[@]}" \
        "cascabel_unicode_word=$out/word.rs,core,std" \
        "cascabel_unicode_grapheme=$out/grapheme.rs,core,std" \
        "word_check=$here/tests/word.rs,core,std,cascabel_unicode_word,cascabel_unicode_grapheme"
    "$out/word_check" --tiny
    version=$("$out/word_check" --unicode-version)
    [ "$version" = 15.0.0 ] || { echo "word UNICODE_VERSION is $version, not 15.0.0" >&2; exit 1; }
    profile=$("$out/word_check" --profile)
    [ "$profile" = uax29-r41 ] || { echo "word rule profile is $profile, not uax29-r41" >&2; exit 1; }
    echo "word crate: UNICODE_VERSION $version, word rule profile $profile"
    python3 -I "$here/tests/word_ucd.py" "$out/word_check" "$UNICODE_UCD_DIR" "$out/grapheme_check"
    word_proved_transitions "$out" 15.0.0 uax29-r41 "$UNICODE_UCD_DIR" "$out/grapheme_check"
else
    skipped "Word boundary crate skipped: UNICODE_UCD_DIR lacks$missing (see USAGE.md, Word boundaries)."
fi
caseless_files="DerivedNormalizationProps.txt UnicodeData.txt CaseFolding.txt NormalizationTest.txt"
missing=""
for name in $caseless_files; do
    [ -n "${UNICODE_UCD_DIR:-}" ] && [ -f "$UNICODE_UCD_DIR/$name" ] || missing="$missing $name"
done
if [ -z "$missing" ]; then
    section identifier
    python3 -I "$here/tests/nfkc_casefold_refusals.py" "$here" "$UNICODE_UCD_DIR" "$out.nfkc-cf-refusals"
    python3 -I "$here/generate_nfkc_casefold.py" "$out" "$UNICODE_UCD_DIR"
    (cd "$out" && sha256sum -c "$here/tests/data-nfkc-cf.sha256")
    "$compiler" build --unproved --crate-name caseless_check --output "$out/caseless_check_identifier" \
        --feature cascabel_unicode/nfkc_casefold --feature caseless_check/nfkc_casefold "${std_crates[@]}" \
        "cascabel_unicode=$out/lib.rs,core,std" \
        "caseless_check=$here/tests/caseless.rs,core,std,cascabel_unicode"
    "$out/caseless_check_identifier" --tiny
    python3 -I "$here/tests/caseless_ucd.py" "$out/caseless_check_identifier" "$UNICODE_UCD_DIR" --identifier
    python3 -I "$here/tests/caseless_alloc.py" "$out/caseless_check_identifier" --identifier
else
    skipped "Identifier caseless matching (D147) and the independent caseless test skipped: UNICODE_UCD_DIR lacks$missing (see USAGE.md, Caseless matching)."
fi
upgrade=18.0.0
# DerivedCoreProperties.txt is read only by the 18.0.0 grapheme rule profile (and the report and
# tool cases that use it): without it the rest of the upgrade demonstration still runs. Likewise
# WordBreakProperty.txt and WordBreakTest.txt are read only by the 18.0.0 word crate and its tests.
upgrade_missing=""
upgrade_grapheme_missing=""
upgrade_word_missing=""
for name in $(cut -d' ' -f3 "$here/versions/$upgrade/sources.sha256" "$here/versions/$upgrade/fixtures.sha256"); do
    if [ -n "${UNICODE_UPGRADE_UCD_DIR:-}" ] && [ -f "$UNICODE_UPGRADE_UCD_DIR/$name" ]; then
        continue
    elif [ "$name" = DerivedCoreProperties.txt ]; then
        upgrade_grapheme_missing=" $name"
    elif [ "$name" = WordBreakProperty.txt ] || [ "$name" = WordBreakTest.txt ]; then
        upgrade_word_missing="$upgrade_word_missing $name"
    else
        upgrade_missing="$upgrade_missing $name"
    fi
done
upgrade_args=()
if [ -z "$upgrade_missing$upgrade_grapheme_missing" ]; then
    upgrade_args=(--upgrade "$UNICODE_UPGRADE_UCD_DIR")
elif [ -z "$upgrade_missing" ]; then
    skipped "The $upgrade cases of tests/ucd_tools.py and tests/planted.py skipped: UNICODE_UPGRADE_UCD_DIR lacks$upgrade_grapheme_missing."
fi
missing=""
# generate_ucd.py without --word reads every source but WordBreakProperty.txt, so that file is not
# required here: --word (and its pin) is added only when step 6d ran.
for name in $(cut -d' ' -f3 "$here/versions/15.0.0/sources.sha256"); do
    [ "$name" != WordBreakProperty.txt ] || continue
    [ -n "${UNICODE_UCD_DIR:-}" ] && [ -f "$UNICODE_UCD_DIR/$name" ] || missing="$missing $name"
done
if [ -z "$missing" ]; then
    section ucd-tools
    word_args=()
    [ ! -e "$out/word.txt" ] || word_args=(--word)
    python3 -I "$here/generate_ucd.py" 15.0.0 "$out.ucd" "$UNICODE_UCD_DIR" --grapheme ${word_args[@]+"${word_args[@]}"}
    python3 -I "$here/tests/ucd_tables.py" "$out" "$out.ucd"
    (cd "$out.ucd" && sha256sum -c "$here/tests/data.sha256" && sha256sum -c "$here/tests/data-extra.sha256" \
        && sha256sum -c "$here/tests/data-grapheme.sha256")
    [ ! -e "$out/word.txt" ] || (cd "$out.ucd" && sha256sum -c "$here/tests/data-word.sha256")
    if [ -e "$out/grapheme_check" ]; then
        python3 -I "$here/version_diff.py" --cross-check 15.0.0 "$UNICODE_UCD_DIR" "$out/unicode_check" \
            "$out/grapheme_check"
    fi
    python3 -I "$here/tests/ucd_tools.py" "$here" "$UNICODE_UCD_DIR" "$out.tools" \
        ${upgrade_args[@]+"${upgrade_args[@]}"}
else
    skipped "UCD-only generation skipped: UNICODE_UCD_DIR lacks$missing (see USAGE.md, Unicode versions)."
fi
section alloc
python3 -I "$here/tests/alloc.py" "$out/unicode_check"
section planted
mkdir -p "$out.planted"
python3 -I "$here/tests/planted.py" "$out" "$out.planted"
section demo
bash "$here/demo/build.sh" "$out"
if [ -z "$upgrade_missing" ]; then
    section upgrade
    next="$out.$upgrade"
    grapheme_args=()
    [ -n "$upgrade_grapheme_missing" ] || grapheme_args=(--grapheme)
    # The 18.0.0 word crate is tested with the 18.0.0 grapheme crate (tests/word.rs compares them).
    [ -n "$upgrade_grapheme_missing$upgrade_word_missing" ] || grapheme_args+=(--word)
    python3 -I "$here/generate_ucd.py" "$upgrade" "$next" "$UNICODE_UPGRADE_UCD_DIR" ${grapheme_args[@]+"${grapheme_args[@]}"}
    (cd "$next" && sha256sum -c "$here/versions/$upgrade/tables.sha256")
    if [ -z "$upgrade_grapheme_missing" ]; then
        section upgrade-grapheme
        (cd "$next" && sha256sum -c "$here/versions/$upgrade/tables-grapheme.sha256")
        if grep -nE '(use|extern crate)[[:space:]]+cascabel' "$next/grapheme.rs"; then
            echo "the $upgrade grapheme.rs names a Cascabel crate" >&2
            exit 1
        fi
        "$compiler" build --unproved --crate-name grapheme_check --output "$next/grapheme_check" "${std_crates[@]}" \
            "unicode_bounds=$here/proved/src/lib.rt,core,std" \
            "cascabel_unicode_grapheme=$next/grapheme.rs,core,std" \
            "grapheme_check=$here/tests/grapheme.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"
        "$next/grapheme_check" --tiny
        version=$("$next/grapheme_check" --unicode-version)
        [ "$version" = "$upgrade" ] || { echo "grapheme UNICODE_VERSION is $version, not $upgrade" >&2; exit 1; }
        profile=$("$next/grapheme_check" --profile)
        [ "$profile" = uax29-r49 ] || { echo "grapheme rule profile is $profile, not uax29-r49" >&2; exit 1; }
        echo "grapheme crate of the upgrade: UNICODE_VERSION $version, rule profile $profile"
        python3 -I "$here/tests/grapheme_ucd.py" "$next/grapheme_check" "$UNICODE_UPGRADE_UCD_DIR" "$upgrade"
        mkdir -p "$next.planted"
        python3 -I "$here/tests/planted.py" --grapheme-profile "$next" "$next.planted"
        grapheme_proved_transitions "$next" "$upgrade" uax29-r49 "$UNICODE_UPGRADE_UCD_DIR" "$upgrade"
        if [ -z "$upgrade_word_missing" ]; then
            section upgrade-word
            (cd "$next" && sha256sum -c "$here/versions/$upgrade/tables-word.sha256")
            if grep -nE '(use|extern crate)[[:space:]]+cascabel' "$next/word.rs"; then
                echo "the $upgrade word.rs names a Cascabel crate" >&2
                exit 1
            fi
            "$compiler" build --unproved --crate-name word_check --output "$next/word_check" "${std_crates[@]}" \
                "cascabel_unicode_word=$next/word.rs,core,std" \
                "cascabel_unicode_grapheme=$next/grapheme.rs,core,std" \
                "word_check=$here/tests/word.rs,core,std,cascabel_unicode_word,cascabel_unicode_grapheme"
            "$next/word_check" --tiny
            version=$("$next/word_check" --unicode-version)
            [ "$version" = "$upgrade" ] || { echo "word UNICODE_VERSION is $version, not $upgrade" >&2; exit 1; }
            profile=$("$next/word_check" --profile)
            [ "$profile" = uax29-r49 ] || { echo "word rule profile is $profile, not uax29-r49" >&2; exit 1; }
            echo "word crate of the upgrade: UNICODE_VERSION $version, word rule profile $profile"
            python3 -I "$here/tests/word_ucd.py" "$next/word_check" "$UNICODE_UPGRADE_UCD_DIR" "$next/grapheme_check" \
                "$upgrade"
            mkdir -p "$next.planted-word"
            python3 -I "$here/tests/planted.py" --word-profile "$next" "$next.planted-word"
            word_proved_transitions "$next" "$upgrade" uax29-r49 "$UNICODE_UPGRADE_UCD_DIR" "$next/grapheme_check" "$upgrade"
        else
            skipped "The $upgrade word crate (word rule profile uax29-r49) and its planted bugs skipped: UNICODE_UPGRADE_UCD_DIR lacks$upgrade_word_missing (see USAGE.md, Word boundaries)."
        fi
    else
        skipped "The $upgrade grapheme crate (rule profile uax29-r49), its planted GB9c bugs and the 15.0.0 to $upgrade report skipped: UNICODE_UPGRADE_UCD_DIR lacks$upgrade_grapheme_missing (see USAGE.md, Unicode versions)."
        echo "The $upgrade word crate (word rule profile uax29-r49) skipped: it is tested with the $upgrade grapheme crate, which did not run."
    fi
    section upgrade-transforms
    "$compiler" build --unproved --crate-name unicode_check --output "$next/unicode_check" "${std_crates[@]}" \
        "unicode_bounds=$here/proved/src/lib.rt,core,std" \
        "cascabel_unicode=$next/lib.rs,core,std" \
        "unicode_check=$here/tests/main.rs,core,std,cascabel_unicode,unicode_bounds"
    "$next/unicode_check" --tiny
    version=$("$next/unicode_check" --unicode-version)
    [ "$version" = "$upgrade" ] || { echo "UNICODE_VERSION is $version, not $upgrade" >&2; exit 1; }
    echo "UNICODE_VERSION of the upgrade: $version"
    python3 "$here/tests/ucd.py" "$next/unicode_check" "$UNICODE_UPGRADE_UCD_DIR" "$upgrade"
    grapheme_binary=()
    [ ! -e "$next/grapheme_check" ] || grapheme_binary=("$next/grapheme_check")
    python3 -I "$here/version_diff.py" --cross-check "$upgrade" "$UNICODE_UPGRADE_UCD_DIR" "$next/unicode_check" \
        ${grapheme_binary[@]+"${grapheme_binary[@]}"}
    if [ -d "$out.ucd" ] && [ -z "$upgrade_grapheme_missing" ]; then
        section upgrade-report
        python3 -I "$here/version_diff.py" 15.0.0 "$UNICODE_UCD_DIR" "$upgrade" "$UNICODE_UPGRADE_UCD_DIR" \
            --json "$next/version-diff-15.0.0.json"
        (cd "$next" && sha256sum -c "$here/versions/$upgrade/reports.sha256")
    fi
    migration_missing=""
    [ -e "$out/word_check" ] || migration_missing="$migration_missing the 15.0.0 word crate,"
    [ -e "$out/caseless_check_identifier" ] || migration_missing="$migration_missing the 15.0.0 identifier (D147) tables,"
    [ -e "$next/word_check" ] || migration_missing="$migration_missing the $upgrade word crate,"
    if [ -z "$migration_missing" ]; then
        section migration
        for dir in "$out" "$next"; do
            features=()
            [ ! -e "$dir/nfkc_cf.txt" ] || features=(--feature cascabel_unicode/nfkc_casefold --feature migration_probe/nfkc_casefold)
            "$compiler" build --unproved --crate-name migration_probe --output "$dir/migration_probe" \
                ${features[@]+"${features[@]}"} "${std_crates[@]}" \
                "cascabel_unicode=$dir/lib.rs,core,std" "cascabel_unicode_grapheme=$dir/grapheme.rs,core,std" \
                "cascabel_unicode_word=$dir/word.rs,core,std" \
                "migration_probe=$here/tests/migration_probe.rs,core,std,cascabel_unicode,cascabel_unicode_grapheme,cascabel_unicode_word"
        done
        python3 -I "$here/migration_report.py" 15.0.0 "$out/migration_probe" "$UNICODE_UCD_DIR" \
            "$upgrade" "$next/migration_probe" "$UNICODE_UPGRADE_UCD_DIR" --json "$next/migration-15.0.0-$upgrade.json"
        (cd "$next" && sha256sum -c "$here/versions/$upgrade/migration.sha256")
        python3 -I "$here/tests/migration_fixed.py" "$here" "$out/migration_probe" "$UNICODE_UCD_DIR" \
            "$next/migration_probe" "$UNICODE_UPGRADE_UCD_DIR" "$next.migration-fixed"
        mkdir -p "$next.planted-migration"
        python3 -I "$here/tests/planted.py" --migration "$out/migration_probe" "$next/migration_probe" \
            "$next.planted-migration"
    else
        skipped "Migration report (15.0.0 to $upgrade) skipped: it needs${migration_missing%,} (see USAGE.md, Migration report)."
    fi
else
    skipped "Upgrade demonstration ($upgrade) and the migration report skipped: UNICODE_UPGRADE_UCD_DIR lacks$upgrade_missing$upgrade_grapheme_missing$upgrade_word_missing (see USAGE.md, Unicode versions)."
fi
[ -z "$strict" ] || echo "@@ complete"
