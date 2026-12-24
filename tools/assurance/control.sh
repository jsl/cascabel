#!/usr/bin/env bash
# Reproduce the blind spot in throwaway trees. Requires the usual proof setup.
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${TMPDIR:?set TMPDIR to disk-backed scratch storage}"
# The throwaway trees are copies of the commit, so uncommitted changes would go untested.
[ -z "$(git status --porcelain --untracked-files=no)" ] || { echo "control: commit your changes first; this tests HEAD" >&2; exit 2; }
echo "Testing commit $(git rev-parse HEAD)"
work=$(mktemp -d "$TMPDIR/append-check.XXXXXXXX")
echo "Evidence directory $work"
for variant in correct weak-fault strong-fault; do
    tree="$work/$variant"
    mkdir "$tree"
    git archive HEAD | tar -xf - -C "$tree"
    if [[ -d db/sqlite/vendor ]]; then cp -R db/sqlite/vendor "$tree/db/sqlite/"; fi
    (
        cd "$tree"
        python3 - "$variant" <<'PY'
from pathlib import Path
import sys
p = Path("db/postgres/src/jsonb_append.rt")
s = p.read_text()
variant = sys.argv[1]
if variant == "weak-fault":
    start = s.index("    ensures no_false_mismatch {")
    end = s.index("\n    }\n", start) + len("\n    }\n")
    s = s[:start] + s[end:]
if variant != "correct":
    old = "_ => AppendFit::OverLimit,"
    if s.count(old) != 1:
        raise SystemExit("Control no longer matches the source")
    s = s.replace(old, "_ => AppendFit::LengthMismatch,")
p.write_text(s)
PY
        if VERIFY_STRICT=1 LOGS="$work/logs-$variant" ./verify.sh //db/postgres:db_postgres_wire >"$work/$variant.log" 2>&1; then
            [[ $variant != strong-fault ]]
            grep -Fq '| proved | none | none |' "$work/$variant.log"
        else
            [[ $variant == strong-fault ]]
            grep -Fq 'FAILS (theorem)' "$work/$variant.log"
            grep -Fq 'goal returns-clause-no_false_mismatch' "$work/logs-$variant/db_postgres_db_postgres_wire.log"
        fi
        echo "$variant produced the expected proof verdict"
    )
done
