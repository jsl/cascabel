#!/usr/bin/env bash
# The test kit's checks with the real Rattle compiler, unproved (`rattle build --unproved`):
#   1. the root build.sh builds every crate the board needs (the kit's dependencies);
#   2. the kit's two crates are stepped like build.sh steps a crate (interface, bodies, object):
#      cascabel_testkit (plain Rattle, testkit/src) and cascabel_testkit_shell (testkit/shell);
#   3. testkit_check (testkit/tests/self_check.rs) is linked and run: counted checks of both;
#   4. board_kit (testkit/examples/board_kit.rs) is linked against the board's own source and
#      run: the board tested through the kit (see "the board's source" below);
#   5. every demo in testkit/broken/ must be refused with the expected error;
#   6. status.json is written from the results (and from PROOF_LOG, the last verified build's
#      log, if given).
#
#   OUT=/some/scratch/dir testkit/check-with-rattle.sh
#   PROOF_LOG=$OUT/testkit/proof.log  (optional; from scripts/prove.sh, which also writes PROOF_LOG.sources: the check
#                                      fails if a source or the log has changed since)
#
# The board's source: examples/board/src/main.rs is a binary whose items are private, so it
# cannot be imported. This script copies it to $OUT/testkit/board_kit/board.rs with `pub` added
# to its top-level items (sed below: visibility only, nothing else changes) and builds the
# worked example beside it. testkit/crates.txt asks the integration to make those items public
# (or move them to a library module) so the copy can go.
set -euo pipefail
kit=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$kit/.." && pwd)
out=${OUT:-$root/build}
export OUT=$out
mkdir -p "$out"
"$root/build.sh" board authz_check > "$out/testkit-deps.log" 2>&1 || { cat "$out/testkit-deps.log" >&2; exit 1; }
RATTLE=$(cat "$out/rattle.path")
crates=$out/crates
lib_crates=core,os,access,heap,global,alloc,std
mkdir -p "$out/testkit"

closure() {   # the named crates and the standard library's, in build order
    local want=" core os access heap global alloc std $* " all=(core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel db_schema cascabel_testkit cascabel_testkit_shell)
    for c in "${all[@]}"; do [[ $want == *" $c "* ]] && echo "$c"; done
}
step() {   # NAME ROOT DEPS...  (the deps' closure must already be stepped)
    local name=$1 rootf=$2; shift 2
    # Both kit crates are outside the standard library, which build.sh already stepped.
    local front=(--lossy-casts "$name" --checks "$name") objects=() c
    for c in "$@"; do front+=(--interface "$crates/$c.rti" --codegen-interface "$crates/$c.rtc"); done
    local common=(--library-crates "$lib_crates" --crate-name "$name")
    "$RATTLE" interface "${common[@]}" --output "$crates/$name.rti" --codegen-output "$crates/$name.rtc" "${front[@]}" "$rootf"
    "$RATTLE" bodies "${common[@]}" --output "$crates/$name.rtb" --export-output "$crates/$name.rtg" "${front[@]}" "$rootf"
    for c in "$@"; do objects+=("$crates/$c.rtg"); done
    "$RATTLE" object "${common[@]}" --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
}
shell_deps="core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel db_schema cascabel_testkit"
echo "== crate cascabel_testkit"
step cascabel_testkit "$kit/src/lib.rt" $(closure db_schema)
echo "== crate cascabel_testkit_shell"
step cascabel_testkit_shell "$kit/shell/src/lib.rs" $(closure $shell_deps)

link() {   # BINARY ROOT DIRECT-DEPS...
    local bin=$1 rootf=$2; shift 2
    local args=() spec="$bin=$rootf" c
    for c in $(closure "$@"); do args+=("$c=$crates/$c.rti"); done
    for c in "$@"; do spec+=",$c"; done
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$bin" --output "$out/$bin" --library-crates "$lib_crates" "${args[@]}" "$spec"
}
echo "== rattle build --unproved testkit_check"
link testkit_check "$kit/tests/self_check.rs" core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel db_schema cascabel_testkit cascabel_testkit_shell

echo "== rattle build --unproved testkit_minimal (the USAGE.md example)"
link testkit_minimal "$kit/examples/minimal.rs" core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel db_schema cascabel_testkit cascabel_testkit_shell
python3 - "$kit/USAGE.md" "$kit/examples/minimal.rs" <<'PY'
import sys
usage, example = open(sys.argv[1]).read(), open(sys.argv[2]).read()
block = usage.split("```rust\n", 1)[1].split("```", 1)[0]
if block != example:
    sys.exit("FAIL: the example in USAGE.md differs from testkit/examples/minimal.rs")
print("USAGE.md example: identical to testkit/examples/minimal.rs")
PY

# The worked example, against the board's own source (visibility raised, see above).
ex=$out/testkit/board_kit
rm -rf "$ex"; mkdir -p "$ex"
sed -E 's/^(fn|struct|const|mod) /pub \1 /' "$root/examples/board/src/main.rs" > "$ex/board.rs"
cp "$kit/examples/board_kit.rs" "$ex/main.rs"
board_deps="core std cascabel_core cascabel_json cascabel_authz client_expr cascabel client_runtime client_shim db_schema db_query db_sqlite db_runtime cascabel_forms cascabel_config cascabel_scope cascabel_testkit cascabel_testkit_shell"
echo "== rattle build --unproved board_kit"
link_all() {   # like link, but with the board's crates (stepped by build.sh)
    local bin=$1 rootf=$2; shift 2
    local args=() spec="$bin=$rootf" c
    for c in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency cascabel_config client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel client_js client_runtime client_wasm client_shim db_schema db_query db_sqlite db_runtime cascabel_forms cascabel_scope_rule cascabel_scope cascabel_testkit cascabel_testkit_shell; do
        args+=("$c=$crates/$c.rti")
    done
    for c in "$@"; do spec+=",$c"; done
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$bin" --output "$out/$bin" --library-crates "$lib_crates" "${args[@]}" "$spec"
}
link_all board_kit "$ex/main.rs" $board_deps

echo "== run"
"$out/testkit_minimal" > "$out/testkit/minimal.json"
python3 -c "import json,sys; r=json.load(open(sys.argv[1])); print('testkit_minimal: %d passed, %d failed' % (r['passed'], r['failed'])); sys.exit(1 if r['failed'] or r['passed'] < 4 else 0)" "$out/testkit/minimal.json"
"$out/testkit_check" --json "$out/testkit/testkit_check.json" | tee "$out/testkit/testkit_check.out"
"$out/board_kit" --json "$out/testkit/board_kit.json" --plan "$out/testkit/board_plan.md" | tee "$out/testkit/board_kit.out"

echo "== what must not compile (testkit/broken)"
refused=0
refuse() {   # FILE PATTERN
    local file=$1 pattern=$2 args=() spec c
    for c in $(closure $shell_deps cascabel_testkit_shell); do args+=("$c=$crates/$c.rti"); done
    spec="demo=$kit/broken/$file,core,std,cascabel_core,cascabel,client_expr,db_schema,cascabel_testkit,cascabel_testkit_shell"
    if "$RATTLE" build --unproved --crate-name demo --output "$out/testkit/demo" --library-crates "$lib_crates" "${args[@]}" "$spec" > "$out/testkit/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted testkit/broken/$file" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$out/testkit/demo.log")" = 1 ] && grep -qF "$pattern" "$out/testkit/demo.log" ||
        { echo "FAIL: testkit/broken/$file: expected one error with: $pattern" >&2; cat "$out/testkit/demo.log" >&2; exit 1; }
    echo "testkit/broken/$file: refused ($(grep -m1 '^error' "$out/testkit/demo.log"))"
    refused=$((refused + 1))
}
refuse forge_session.rs '`Session` has no visible field `cookie`'
refuse unseeded_rng.rs '`Rng` has no visible field `state`'
refuse forged_shrink.rs '`Shrink` has no visible field `lo`'
refuse wrong_arg_kind.rs 'expected `&Session`, found `&String`'

echo "== status.json"
log=${PROOF_LOG:-}
[ -z "$log" ] || "${PYTHON:-python3}" "$kit/../tools/evidence/sources.py" check "$log.sources" || { echo "FAIL: a source or log changed since the proof" >&2; log=; }
"$kit/scripts/status.py" "$out/testkit" "$refused" "$log" > "$out/testkit/status.new.json"
cat "$out/testkit/status.new.json" > "$kit/status.json"   # only when status.py ended well
cat "$kit/status.json"
[ -z "${PROOF_LOG:-}" ] || python3 -c 'import json, sys; sys.exit(not json.load(open(sys.argv[1]))["proof_log"])' "$out/testkit/status.new.json" ||
    { echo "FAIL: PROOF_LOG is refused (see above), so status.json lists nothing as proved" >&2; exit 1; }
echo "testkit check: all passed"
