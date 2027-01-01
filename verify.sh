#!/usr/bin/env bash
# The verified build of every Cascabel crate, one `bazel build` each, and a table of
# what the build itself says: the verdict, the axioms its theorem may use (`--axiom`)
# and the modules its theorem leaves out (`--unproved-module`). Nothing in the table is
# hand-written: the verdict is the exit status of `bazel build`, the other two columns
# are read from the theorem and binary verdict actions (`bazel aquery`).
#
#   ./verify.sh                    every crate in //... (libraries and binaries)
#   ./verify.sh //core:cascabel_core //db/schema:db_schema
#
# BAZEL            the Bazel binary (default bazel, else `bazel`)
# RATTLE_CHECKOUT  a clean, pinned Rattle checkout's `rattle` folder with build/rattle, passed as
#                  --override_module=rattle=... (default: what .bazelrc.user says, else the
#                  commit pinned in MODULE.bazel, which has no compiler: docs/building.md)
# LOGS             where each build's log goes (default build/verify; never /tmp)
# VERIFY_STRICT=1  exit 1 unless every crate is proved. Missing evidence exits 2 in either mode.
#
# Verdicts:
#   proved          `bazel build` exit 0: contracts, theorem (every requires, ensures,
#                   invariant, index, overflow and #[total] outside the unproved modules)
#                   and typing of the crate and its .tests; a binary also has its verdict.
#   built unproved  the selected rules disable default proof checking.
#   FAILS (STEP)    this crate's own STEP (contracts, theorem, typing, ...) failed.
#   blocked         its own steps did not fail, but a crate below it did (named).
#   not analysed    Bazel could not analyse it (e.g. a label that does not resolve).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"

if [ -z "${BAZEL:-}" ]; then
    BAZEL=bazel
fi
export BAZEL
metadata() { python3 -B tools/evidence/metadata.py "$@"; }

checkout=${RATTLE_CHECKOUT:-}
override=()
if [ -n "$checkout" ]; then
    pin=$(metadata checkout "$checkout") || exit 2
    override=(--override_module=rattle="$checkout")
fi
logs=${LOGS:-$here/build/verify}
case "$logs" in /tmp/*) echo "LOGS must not be under /tmp" >&2; exit 2 ;; esac
mkdir -p "$logs" || exit 2

bz() { "$BAZEL" "$1" "${override[@]}" "${@:2}"; }

catalogue=$(metadata list "$@") || exit 2
base=$("$BAZEL" info output_base) || exit 2
[[ $base = /* ]] || { echo "verify: expected an absolute Bazel output base" >&2; exit 2; }
module=$base/external/rattle+
# A user file or wrapper can choose a different module for the build or aquery.
same_checkout() {
    if ! [[ $module -ef $checkout ]]; then
        echo "verify: Bazel selected a different Rattle module than $checkout (see $module)" >&2
        exit 2
    fi
}
rows=()
proved=0
while read -r t kind crate tests enabled declared; do
    log=$logs/$(echo "${t#//}" | tr '/:' '__').log
    start=$(date +%s)
    # A bazelrc can ask for less than the proof, or for no build at all, and Bazel still exits 0.
    bz build --build --build_tag_filters= --nobuild_tests_only --run_validations \
        --output_groups=default --show_result=1 "$t" > "$log" 2>&1
    status=$?
    if [ $status -eq 0 ] && ! grep -qF "Target $t up-to-date" "$log"; then
        echo "verify: Bazel exits 0 without building $t (see $log and your bazelrc files)" >&2; exit 2
    fi
    seconds=$(( $(date +%s) - start ))
    if grep -q "missing input file '@@rattle+//:build/rattle'" "$log"; then
        echo "The Rattle module has no compiler (build/rattle is not in git)." >&2
        echo "Set RATTLE_CHECKOUT, or add --override_module to .bazelrc.user (docs/building.md)." >&2
        exit 2
    fi
    if [ -z "$checkout" ]; then
        checkout=$(realpath -e -- "$module") || exit 2
        pin=$(metadata checkout "$checkout") || exit 2
    fi
    same_checkout
    pkg=${t%%:*}; pkg=${pkg#//}
    axioms=unknown unproved=unknown
    if [ $status -eq 0 ]; then
        if [ "$enabled" = 0 ]; then
            verdict="built unproved (default proofs disabled)"
        else
            flags=$(metadata direct "$t" "$kind" "$crate" "$tests" "$declared") || exit 2
            same_checkout
            readarray -t columns <<< "$flags"
            axioms=${columns[0]} unproved=${columns[1]}
            verdict="proved"; proved=$((proved + 1))
        fi
    else
        own=$(grep -oE "^ERROR: [^ ]*/$pkg/BUILD.bazel:[0-9:]+ [A-Z][a-z]+ the [a-z]+ of $t(\.tests)? failed" "$log" |
              sed -E 's/.* the ([a-z]+) of .*/\1/' | sort -u | paste -sd, -)
        if [ -n "$own" ]; then
            verdict="FAILS ($own)"
        elif grep -qE "Analysis of target '$t'|no such package|Visibility error" "$log" && ! grep -q "Checking the" "$log"; then
            verdict="not analysed"
        else
            below=$(grep -oE "Checking the [a-z]+ of //[^ ]+ failed" "$log" | awk '{print $5}' | sed 's/\.tests$//' | sort -u | paste -sd' ' -)
            # Otherwise the first failed action, e.g. "Compiling db/sqlite/vendor/sqlite3.c".
            [ -n "$below" ] || below=$(sed -nE 's/^ERROR: [^ ]+:[0-9]+:[0-9]+: (.*) failed: .*/\1/p' "$log" | head -1)
            verdict="blocked by ${below:-a dependency (see $log)}"
        fi
    fi
    rows+=("| \`$t\` | $verdict | $axioms | $unproved | ${seconds}s |")
done <<< "$catalogue"

# An edit during a long table run also invalidates the result.
final_pin=$(metadata checkout "$checkout") || exit 2
[[ $final_pin == "$pin" ]] || { echo "verify: Rattle pin changed during the build" >&2; exit 2; }
commit=$(git -C "$here" rev-parse --short HEAD 2>/dev/null || echo "?")
pin=${pin:0:12}
echo
echo "Verified build of cascabel $commit, Rattle pinned at $pin (local: $checkout), $(date -u +%Y-%m-%dT%H:%MZ)"
echo
echo "The pin identifies the source checkout. Only the release evidence checks verify the compiler bytes."
echo
echo "| Crate | Verdict | Axioms | Unproved modules | Time |"
echo "|---|---|---|---|---|"
printf '%s\n' "${rows[@]}"
echo
echo "Axioms and unproved modules cover only the crate and its tests. See tools/evidence/README.md for transitive exclusions, including those in Rattle's core, alloc and std."
echo
echo "$proved of ${#rows[@]} crates proved. Logs: $logs"
if [ "${VERIFY_STRICT:-0}" = 1 ] && [ "$proved" -ne ${#rows[@]} ]; then exit 1; fi
exit 0
