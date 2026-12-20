#!/usr/bin/env bash
# Stream lifecycle conformance suite (README.md in this directory).
#
#   OUT=/abs/scratch RATTLE_CHECKOUT=/abs/rattle/checkout server/tests/stream_lifecycle/run.sh
#
# 1. builds probe.rs with `rattle build --unproved` (types and linearity only) into $OUT;
# 2. runs `--hub-check` (in-process, no sockets);
# 3. starts `--serve` on 127.0.0.1:$PORT (39210..=39219), runs client.py (SSE and
#    WebSocket over loopback, synthetic principals), restarts once on $PORT2 for the
#    epoch cases, and stops every server it started by PID;
# 4. grades every RESULT line against cases.json (grade.py).
#
# Exit status (grade.py): 0 every guarantee holds and no known gap is open;
#   3 every guarantee holds but known gaps are open (NOT green; ALLOW_KNOWN_GAPS=1 maps it
#   to 0 for a CI lane that tracks gaps separately); 1 a guarantee failed or a documented
#   limit changed; 2 a known gap closed (update cases.json) or a case did not run.
#
# Environment: OUT (required; never /tmp), RATTLE_CHECKOUT or RATTLE + RATTLE_LIBRARY,
# PORT (default 39210), PORT2 (default 39211), PYTHON (default python3, run with -I),
# BUILD=0 to reuse $OUT/stream_lifecycle_probe, RATTLE_FLAGS (e.g. "--threads 4").
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
: "${RATTLE:=$checkout/build/rattle}"
: "${RATTLE_LIBRARY:=$checkout/library}"
: "${OUT:?set OUT to a scratch directory (never under /tmp or the Rattle checkout)}"
: "${PYTHON:=python3}"
: "${PORT:=39210}"
: "${PORT2:=39211}"
case "$OUT" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
for p in "$PORT" "$PORT2"; do
    if [ "$p" -lt 39210 ] || [ "$p" -gt 39299 ]; then echo "port $p outside 39210..39299" >&2; exit 2; fi
done
[ "$PORT" != "$PORT2" ] || { echo "PORT and PORT2 must differ" >&2; exit 2; }
mkdir -p "$OUT"
lib=$RATTLE_LIBRARY
bin=$OUT/stream_lifecycle_probe
results=$OUT/stream_lifecycle.results

if [ "${BUILD:-1}" = 1 ]; then
    echo "== build (rattle build --unproved)"
    crates=(
        "core=$lib/core/src/lib.rt"
        "os=$lib/os/src/lib.rt,core"
        "access=$lib/access/src/lib.rt,core,os"
        "global=$lib/global/src/lib.rt,core"
        "alloc=$lib/alloc/src/lib.rt,core,global"
        "heap=$lib/heap/src/lib.rt,core,access,os"
        "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
        "cascabel_core=$root/core/src/lib.rt,core,std"
        "cascabel_json=$root/json/src/lib.rt,core,std"
        "cascabel_ws=$root/ws/src/lib.rt,core,std"
        "cascabel_authz=$root/authz/src/lib.rt,core,std"
        "cascabel_concurrency=$root/concurrency/src/lib.rt,core,std"
        "client_expr=$root/client/expr/src/lib.rt,core,std,cascabel_core"
        "cascabel_crypto=$root/crypto/src/lib.rt,core,std"
        "cascabel_flash=$root/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
        "cascabel_accounts=$root/accounts/src/lib.rt,core,std,cascabel_crypto"
        "cascabel_csrf=$root/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
        "shed_media_type=$root/media_type/src/lib.rt,core,std"
        "cascabel=$root/server/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
    )
    deps=core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type,cascabel
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name stream_lifecycle_probe --output "$bin" \
        --library-crates core,os,access,heap,global,alloc,std "${crates[@]}" \
        "stream_lifecycle_probe=$here/probe.rs,$deps" > "$OUT/build.log" 2>&1 \
        || { tail -40 "$OUT/build.log" >&2; echo "FAIL: build (see $OUT/build.log)" >&2; exit 2; }
    echo "built $bin"
fi

: > "$results"
echo "== hub check (in-process)"
"$bin" --hub-check | tee -a "$results"

pids=()
cleanup() {
    for pid in "${pids[@]:-}"; do
        [ -n "$pid" ] && kill "$pid" 2>/dev/null && wait "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT

echo "== live (SSE and WebSocket on 127.0.0.1:$PORT, restart on :$PORT2)"
"$PYTHON" -I "$here/client.py" --bin "$bin" --port "$PORT" --port2 "$PORT2" --log "$OUT/server" | tee -a "$results"

echo "== grade"
"$PYTHON" -I "$here/grade.py" --self-test > "$OUT/grade-selftest.log" || { cat "$OUT/grade-selftest.log" >&2; echo "FAIL: grader self-test" >&2; exit 2; }
tail -1 "$OUT/grade-selftest.log"
set +e
"$PYTHON" -I "$here/grade.py" "$here/cases.json" "$results"
status=$?
set -e
if [ "$status" = 3 ] && [ "${ALLOW_KNOWN_GAPS:-0}" = 1 ]; then
    echo "ALLOW_KNOWN_GAPS=1: known gaps are open; exiting 0 for this lane (the gaps are NOT closed)"
    exit 0
fi
exit "$status"
