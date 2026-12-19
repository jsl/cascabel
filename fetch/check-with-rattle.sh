#!/usr/bin/env bash
# Builds cascabel_fetch, cascabel_webhook and cascabel_fetch_shell with real Rattle, unproved
# (`rattle build --unproved`: types and linearity only; contracts are not read, and plain
# Rattle has no run-time bounds checks), runs the self-check (`fetch_check`, which also runs
# a local HTTP sink on 127.0.0.1), builds and runs the USAGE example, checks that every demo
# in broken/ is refused with its expected error, and writes status.json from the results.
#
#   OUT=/some/scratch/dir fetch/check-with-rattle.sh
#
# RATTLE          the compiler (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle)
# RATTLE_LIBRARY  the library folder (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library)
# PROOF_LOG       optional: a log of `bazel build //fetch:cascabel_fetch //fetch/webhook:cascabel_webhook`;
#                 status.json lists the crates as proved only if that log says the build succeeded
# MUTANT_LOG      optional: the output of fetch/scripts/mutate.py, counted into status.json
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
RATTLE=${RATTLE:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
lib=${RATTLE_LIBRARY:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}
out=${OUT:-$root/build/fetch}
mkdir -p "$out"

std=(core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os"
     heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core"
     alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os")
crates=(cascabel_core="$root/core/src/lib.rt,core,std"
        cascabel_json="$root/json/src/lib.rt,core,std"
        cascabel_authz="$root/authz/src/lib.rt,core,std"
        cascabel_fetch="$here/src/lib.rt,core,std,cascabel_core"
        cascabel_webhook="$here/webhook/src/lib.rt,core,std,cascabel_core,cascabel_authz"
        cascabel_observe="$root/observe/src/lib.rt,core,std,cascabel_json,cascabel_authz"
        cascabel_fetch_shell="$here/shell/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_authz,cascabel_fetch,cascabel_webhook,cascabel_observe"
        db_schema="$root/db/schema/src/lib.rt,core,std"
        db_query="$root/db/query/src/lib.rt,core,std,db_schema"
        db_sqlite="$root/db/sqlite/src/lib.rs,core,std,db_schema,db_query"
        db_runtime="$root/db/runtime/src/lib.rs,core,std,db_schema,db_query"
        cascabel_jobs="$root/jobs/src/lib.rt,core,std"
        cascabel_jobs_worker="$root/jobs/worker/src/lib.rs,core,std,cascabel_jobs,cascabel_json,cascabel_observe,db_schema,db_query,db_runtime"
        cascabel_fetch_queue="$here/queue/src/lib.rs,core,std,cascabel_fetch,cascabel_webhook,cascabel_fetch_shell,cascabel_jobs,cascabel_jobs_worker")
deps=core,std,cascabel_core,cascabel_json,cascabel_authz,cascabel_fetch,cascabel_webhook,cascabel_fetch_shell,cascabel_observe

build() {   # NAME ROOT [extra rattle flags...]
    local name=$1 rootfile=$2; shift 2
    "$RATTLE" build --unproved "$@" --crate-name "$name" --output "$out/$name" \
        --library-crates core,os,access,heap,global,alloc,std "${std[@]}" "${crates[@]}" "$name=$rootfile,$deps"
}

echo "== build (rattle build --unproved)"
build fetch_check "$here/tests/self_check.rs"
build fetch_example "$here/examples/minimal.rs"
deps=$deps,cascabel_fetch_queue,cascabel_jobs,cascabel_jobs_worker,db_schema,db_query,db_runtime,db_sqlite build fetch_queue_check "$here/tests/queue_check.rs"
echo "built $out/fetch_check $out/fetch_example $out/fetch_queue_check"

echo "== self-check"
"$out/fetch_check" | tee "$out/fetch_check.out" | tail -3
grep -q '^fetch_check: [0-9]* passed, 0 failed' "$out/fetch_check.out"
"$out/fetch_queue_check" | tee "$out/fetch_queue_check.out" | tail -2
grep -q '^fetch queue self-check: [0-9]* passed, 0 failed' "$out/fetch_queue_check.out"

echo "== USAGE example (examples/minimal.rs)"
"$out/fetch_example" | tee "$out/fetch_example.out" | tail -2
grep -q '^example: ok' "$out/fetch_example.out"

echo "== USAGE.md code is examples/minimal.rs"
python3 "$here/scripts/sync-usage.py" --check

echo "== must not compile (broken/)"
refused=0
refuse() {   # FILE PATTERN
    local file=$1 pattern=$2
    if build demo "$here/broken/$file" > "$out/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$file" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$out/demo.log")" = 1 ] && grep -qF "$pattern" "$out/demo.log" ||
        { echo "FAIL: broken/$file: expected one error with: $pattern" >&2; cat "$out/demo.log" >&2; exit 1; }
    echo "broken/$file: refused ($(grep -m1 '^error' "$out/demo.log"))"
    refused=$((refused + 1))
}
refuse undeclared_host.rs 'has no method `get`'
refuse forge_endpoint_id.rs '`EndpointId` has no visible field `index`'
refuse forge_checked_addr.rs '`CheckedAddr` has no visible field'
refuse unverified_body.rs '`Body` has no visible field `bytes`'
refuse forge_verified.rs '`Verified` has no visible field'
deps=$deps,cascabel_fetch_queue,cascabel_jobs,cascabel_jobs_worker,db_schema,db_query,db_runtime refuse stored_header.rs '`Call` has no method `header`'
refuse log_url.rs 'a value is dropped while it is borrowed'

echo "== status.json"
passed=$(sed -n 's/^fetch_check: \([0-9]*\) passed.*/\1/p' "$out/fetch_check.out")
live=$(grep -cE '^live (ok|FAIL)' "$out/fetch_check.out" || true)
# PROOF_LOG: the log of `bazel build //fetch:cascabel_fetch //fetch/webhook:cascabel_webhook`.
# SHELL_LOG: the log of `bazel run //fetch/shell:cascabel_fetch_shell.dev` (its gate build
# needs //json:cascabel_json to pass its own build first; see PROOF-STATUS.md).
shell_open='"cascabel_fetch_shell: safety (Rust dialect) not checked"'
if [ -n "${SHELL_LOG:-}" ] && grep -q 'cascabel_fetch_shell passes its trial' "$SHELL_LOG"; then
    shell_open='"cascabel_fetch_shell: safety passes its trial (.dev); the gate build waits on //json:cascabel_json, which fails its own build"'
fi
proved='[]'; open="[\"cascabel_fetch: no verified build given (PROOF_LOG)\", \"cascabel_webhook: no verified build given (PROOF_LOG)\", $shell_open]"
if [ -n "${PROOF_LOG:-}" ] && grep -q 'Build completed successfully' "$PROOF_LOG" && ! grep -q 'FAILED' "$PROOF_LOG"; then
    proved='["cascabel_fetch", "cascabel_webhook"]'; open="[$shell_open]"
fi
mut_refused=0; mut_total=0
if [ -n "${MUTANT_LOG:-}" ] && [ -f "$MUTANT_LOG" ]; then
    mut_refused=$(grep -c '^REFUSED' "$MUTANT_LOG" || true); mut_total=$(grep -cE '^(REFUSED|ACCEPTED)' "$MUTANT_LOG" || true)
fi
cat > "$here/status.json" <<JSON
{"crate": "cascabel_fetch", "crates": ["cascabel_fetch", "cascabel_webhook", "cascabel_fetch_shell"],
 "proved": $proved,
 "open": $open,
 "tested": {"self_checks": $passed, "live_sink_checks": $live, "must_not_compile": $refused, "planted_bugs_refused": $mut_refused, "planted_bugs_total": $mut_total},
 "axioms": [],
 "unproved_modules": [],
 "behaviour_tested_not_proved": ["serializer output", "response head parsing", "chunked decoding", "redirect resolution", "HMAC is HMAC-SHA-256 of the canonical string", "replay refusal", "sockets, DNS, retries, deliver"]}
JSON
cat "$here/status.json"
echo "fetch check: all passed"
