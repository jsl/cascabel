#!/usr/bin/env bash
# Build db_sqlite's two conditional-verdict targets. Check each NAME.verdict.axioms against
# its executable and compare the two inventories after their executable headers. The report
# includes both files verbatim, the commands, Bazel's exit status and the programs' output.
#
#   db/sqlite/scripts/verdict-report.sh           # rewrite VERDICT.txt and both inventories
#   db/sqlite/scripts/verdict-report.sh --check   # compare all three files with the committed copies
#
# Needs: db/sqlite/vendor/ (scripts/fetch-sqlite.sh), and a clean Rattle checkout at the pinned commit
# (.bazelrc.user: common --override_module=rattle=...). BAZEL overrides the bazel binary;
# SCRATCH (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/sqlite-ffi/verdict-report) is where the database files go:
# into a new folder verdict.XXXXXX, removed after a good run and kept after a failure. Nothing else in SCRATCH changes.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
bazel=${BAZEL:-bazel}
scratch=${SCRATCH:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/sqlite-ffi/verdict-report}
check=0
if [ "$#" -ne 0 ]; then
    [[ $# == 1 && $1 == --check ]] || { echo "usage: $0 [--check]" >&2; exit 2; }
    check=1
fi

cd "$root"
[ -f db/sqlite/vendor/sqlite3.c ] || { echo "verdict-report: db/sqlite/vendor/sqlite3.c is missing; run db/sqlite/scripts/fetch-sqlite.sh" >&2; exit 1; }
mkdir -p "$scratch"; scratch=$(mktemp -d "$(cd "$scratch" && pwd)/verdict.XXXXXX")
trap '[ $? != 0 ] || rm -rf "$scratch"' EXIT
log=$scratch/bazel-build.log

targets=(//db/sqlite:db_sqlite //db/query:db_query //db/sqlite/verdict:sqlite_verdict //db/sqlite/check:check)
# A bazelrc can suppress the build or select fewer targets and still give exit 0.
flags=(--color=no --curses=no --build --build_tag_filters= --nobuild_tests_only
       --run_validations --output_groups=default --show_result="${#targets[@]}")
set +e
"$bazel" build "${flags[@]}" "${targets[@]}" >"$log" 2>&1
status=$?
set -e
if [ "$status" != 0 ]; then
    tail -40 "$log" >&2
    echo "verdict-report: bazel build failed (exit $status); full log in $log. No report written." >&2
    exit 1
fi

command_failed() {
    echo "verdict-report: $1 failed (exit $2). No report written. Scratch files in $scratch." >&2
    exit "$2"
}

# Old outputs can survive a skipped target. Check each target's own result block,
# since db_sqlite can also list db_query's proof as a dependency.
# A wrapper can also select another configuration just for build. Require
# Bazel's reported output directory to be the one we will read and run from.
bazel_info() {
    local status log=$scratch/info-$1.log
    "$bazel" info "$1" 2>"$log" || {
        status=$?
        tail -40 "$log" >&2
        command_failed "bazel info $1" "$status"
    }
}
bin=$(bazel_info bazel-bin)
base=$(bazel_info output_base)

# Check the module Bazel selected, including overrides in .bazelrc.user or a wrapper.
rattle_pin=$(python3 -IB - "$base" "$bin" <<'EOF'
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, "tools/evidence")
import check

try:
    base, bin_dir = map(Path, sys.argv[1:])
    if not base.is_absolute() or not bin_dir.resolve(strict=True).is_relative_to(base.resolve(strict=True)):
        raise ValueError("bazel-bin is outside output_base")
    print(check.checked_checkout((base / "external/rattle+").resolve(strict=True)))
except (OSError, ValueError, subprocess.SubprocessError) as error:
    sys.exit(f"verdict-report: cannot verify Rattle checkout: {error}")
EOF
)

require_output() {
    local target=$1 output=$2 file
    while IFS= read -r file; do
        # -ef also accepts a bazel-bin symlink to this directory.
        if [[ $file == */"$output" && ${file%/"$output"} -ef "$bin" ]]; then
            return 0
        fi
    done < <(awk -v heading="Target $target up-to-date:" '
        !/^  / { active = ($0 == heading); next }
        active { print substr($0, 3) }
    ' "$log")
    echo "verdict-report: Bazel did not report $output for $target in $bin (see $log). No report written." >&2
    exit 1
}
app=db/sqlite/verdict/sqlite_verdict
suite=db/sqlite/check/check
inventories=("$app.verdict.axioms" "$suite.verdict.axioms")
require_output "${targets[0]}" db/sqlite/db_sqlite.typing
require_output "${targets[1]}" db/query/db_query.typing
require_output "${targets[2]}" "$app"
require_output "${targets[2]}" "$app.verdict.axioms"
require_output "${targets[3]}" "$suite"
require_output "${targets[3]}" "$suite.verdict.axioms"

# Verify both headers before running either program. The remaining bytes must match
# exactly and list each full path in SQLITE_AXIOMS once, without logical axioms.
count=$(python3 -IB - "$here/axioms.bzl" "$bin/$app" "$bin/$suite" <<'EOF'
import ast
from collections import Counter
from pathlib import Path
import re
import sys

sys.path.insert(0, "tools/evidence")
import verdict

def inventory(executable):
    try:
        data = Path(executable + ".verdict.axioms").read_bytes()
        return verdict.validate(data, Path(executable).read_bytes())
    except (OSError, ValueError) as error:
        sys.exit(f"verdict-report: {executable}: {error}")

body = inventory(sys.argv[2])
if body != inventory(sys.argv[3]):
    sys.exit("verdict-report: check and sqlite_verdict rest on different axioms")
if b"its proofs may use these axioms" in body:
    sys.exit("verdict-report: the verdict lists logical axioms")

tree = ast.parse(Path(sys.argv[1]).read_bytes())
lists = [node.value for node in tree.body if isinstance(node, ast.Assign)
         and [getattr(t, "id", None) for t in node.targets] == ["SQLITE_AXIOMS"]]
if len(lists) != 1:
    sys.exit("verdict-report: expected one SQLITE_AXIOMS list")
names = ast.literal_eval(lists[0])
if not isinstance(names, list) or not names or not all(
        isinstance(n, str) and re.fullmatch(r"db_sqlite::ffi::\w+", n) for n in names):
    sys.exit("verdict-report: SQLITE_AXIOMS must name individual SQLite imports")
if len(names) != len(set(names)):
    sys.exit("verdict-report: duplicate entry in SQLITE_AXIOMS")
got = []
for line in body.decode().splitlines():
    if line.startswith("axiom "):
        match = re.fullmatch(r"axiom ([^,]+), of the symbol `[^`]+`", line)
        if not match:
            sys.exit(f"verdict-report: malformed axiom: {line}")
        got.append(match[1])
actual, expected = Counter(got), Counter(names)
if actual != expected:
    sys.exit("verdict-report: the verdict's axioms differ from SQLITE_AXIOMS, "
             f"missing {sorted(expected - actual)}, extra {sorted(actual - expected)}")
print(len(got))
EOF
)

# Run the verified executables on fresh files.
app_out=$("$bin/$app" "$scratch/app.sqlite3") || command_failed "$app (first run)" "$?"
app_out2=$("$bin/$app" "$scratch/app.sqlite3") || command_failed "$app (second run)" "$?"
check_out=$(CASCABEL_DB_SCRATCH=$scratch "$bin/$suite" | tail -1) || command_failed "$suite" "$?"
case "$check_out" in "self-check: all passed ("*) ;; *) echo "verdict-report: self-check failed: $check_out" >&2; exit 1 ;; esac

sqlite_version=$(sed -n 's/^#define SQLITE_VERSION  *"\(.*\)"/\1/p' db/sqlite/vendor/sqlite3.h)
sqlite_source=$(sed -n 's/^#define SQLITE_SOURCE_ID  *"\(.*\)"/\1/p' db/sqlite/vendor/sqlite3.h)
# The vendored files are git-ignored and fetch-sqlite.sh checks them only when it downloads, so
# their digests go into the report: --check then catches a locally edited sqlite3.c or sqlite3.h.
sha3() { python3 -I -c 'import hashlib, sys; print(hashlib.sha3_256(open(sys.argv[1], "rb").read()).hexdigest())' "$1"; }
sqlite_c_sha3=$(sha3 db/sqlite/vendor/sqlite3.c)
sqlite_h_sha3=$(sha3 db/sqlite/vendor/sqlite3.h)
shim_sha3=$(sha3 db/sqlite/c/cascabel_sqlite.c)

out=$scratch/VERDICT.txt
{
    echo "db_sqlite: conditional verdict report"
    echo "Generated by db/sqlite/scripts/verdict-report.sh; do not edit by hand."
    echo "Review the axioms below with docs/sqlite-verification.md, which justifies each one and"
    echo "names the rest of the trusted computing base."
    echo
    echo "Rattle (MODULE.bazel pin): $rattle_pin"
    echo "SQLite amalgamation:       $sqlite_version ($sqlite_source)"
    echo "  SHA3-256 vendor/sqlite3.c: $sqlite_c_sha3"
    echo "  SHA3-256 vendor/sqlite3.h: $sqlite_h_sha3"
    echo "Trusted C shim SHA3-256 c/cascabel_sqlite.c: $shim_sha3"
    echo "Compile defines:           $(sed -n 's/^ *"\(-DSQLITE_[A-Z_]*[=0-9]*\)",/\1/p' db/sqlite/BUILD.bazel | tr '\n' ' ' | sed 's/ $//')"
    echo
    echo "\$ bazel build ${flags[*]} ${targets[*]}"
    echo "exit status: $status"
    echo
    echo "Targets and their checked outputs:"
    echo "  //db/sqlite:db_sqlite               the crate theorem (no axiom, no unproved module)"
    echo "  //db/query:db_query                 the crate theorem (no axiom, no unproved module)"
    echo "  //db/sqlite/verdict:sqlite_verdict  CONDITIONAL verdict, the minimal application"
    echo "  //db/sqlite/check:check             CONDITIONAL verdict, the behavioural self-check"
    echo
    echo "Inventory checks:"
    echo "  foreign assumptions in the verdict:  $count, each named by its full path"
    echo "  equal to SQLITE_AXIOMS (axioms.bzl): yes"
    echo "  wildcard entries:                    none"
    echo "  logical axioms (\"proofs may use\"):   none"
    echo "  headers match their executables:     yes"
    echo "  inventories after headers identical: yes"
    echo
    echo "What the verdict also rests on, beyond the printed clauses (none of it is checked by"
    echo "Rattle; docs/sqlite-verification.md, \"The trusted computing boundary\"):"
    echo "  - c/cascabel_sqlite.c, the C side of 25 of the axioms: it validates every handle id"
    echo "    against its registry, serializes each connection under its own mutex, and checks"
    echo "    column reads and the statement state before clear_bindings, so each axiom holds"
    echo "    at every argument and on any threads at once"
    echo "    (tested adversarially by scripts/shim-test.sh, not proved);"
    echo "  - SQLite itself (the amalgamation above, with those defines), libc and the loader;"
    echo "  - the x86-64 System V ABI correspondence of each signature: &[u8] / &mut [u8] as"
    echo "    (pointer, size_t), &mut u64 as uint64_t *, u64 as uint64_t, c_int as int, i64 as"
    echo "    int64_t, f64 as double, usize as size_t (the 25 shim prototypes are not compiled"
    echo "    against a header of ours; sqlite3_libversion_number's is int(void));"
    echo "  - foreign_stack = 1048576 bytes being enough for SQLite."
    echo
    echo "\$ sqlite_verdict FRESH.sqlite3        (run twice on the same file)"
    echo "$app_out"
    echo "$app_out2"
    echo
    echo "\$ check"
    echo "$check_out"
    for file in "${inventories[@]}"; do
        echo
        echo "==== bazel-bin/$file (verbatim) ===="
        cat "$bin/$file"
    done
} >"$out"

if [ "$check" = 1 ]; then
    rc=0
    cmp -s "$out" db/sqlite/VERDICT.txt || { echo "verdict-report: db/sqlite/VERDICT.txt is stale" >&2; diff db/sqlite/VERDICT.txt "$out" >&2 || true; rc=1; }
    for file in "${inventories[@]}"; do
        cmp -s "$bin/$file" "$file" || { echo "verdict-report: $file is stale" >&2; rc=1; }
    done
    [ "$rc" = 0 ] && echo "verdict-report: VERDICT.txt and both committed inventories are current ($count foreign assumptions)"
    exit "$rc"
fi
cp "$out" db/sqlite/VERDICT.txt
for file in "${inventories[@]}"; do
    cp "$bin/$file" "$file"
done
chmod u+w db/sqlite/VERDICT.txt "${inventories[@]}"
echo "verdict-report: wrote db/sqlite/VERDICT.txt ($count foreign assumptions; $check_out)"
