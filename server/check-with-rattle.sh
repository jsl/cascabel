#!/usr/bin/env bash
# The `cascabel` (server) lane's check with REAL Rattle, unproved
# (`rattle build --unproved`: no Bazel, no proofs; the type checker, and so
# linearity and the dialect rules, still run). Every crate is built from source in
# each `rattle build`, in the order of DESIGN-SERVER-CALLS.md §0:
# cascabel_core, cascabel_json, client_expr, then crypto, flash, accounts and csrf (which the
# server depends on, as in the root build.sh), cascabel.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabelserver/check ./server/check-with-rattle.sh
#
# Binaries, each then run:
#   server_check  (server/check/main.rs)        --self-check: the framework's existing
#                 checks (cascabel::tests) + the procedure/push checks
#                 (cascabel::tests_calls); then --hub-threads (8 publisher threads)
#   hello         (examples/hello)              --self-check (unchanged app)
# then, with LIVE=1 (default), server/scripts/live-with-rattle.sh against the built
# server_check on PORT (default 4711: curl -N on the event stream, procedures over a
# socket, Node's scripts/sse_client.js), and the existing hello smoke test
# (scripts/smoke-with-rattle.sh, on SMOKE_PORT, default 4712).
#
# client_expr is the real crate (client/expr/src/lib.rt); the lane's development stub
# was removed at integration. The last line is `server check: all passed`.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
: "${RATTLE_LIBRARY:=$checkout/library}"
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabelserver/check}
lib=$RATTLE_LIBRARY
case "$out" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
mkdir -p "$out"
echo "rattle: $RATTLE"

expr_root="$root/client/expr/src/lib.rt"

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
    "client_expr=$expr_root,core,std,cascabel_core"
    "cascabel_crypto=$root/crypto/src/lib.rt,core,std"
    "cascabel_flash=$root/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "cascabel_accounts=$root/accounts/src/lib.rt,core,std,cascabel_crypto"
    "cascabel_csrf=$here/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "shed_media_type=$root/media_type/src/lib.rt,core,std"
    "cascabel=$here/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
)
build() {   # NAME ROOT
    echo "== rattle build --unproved $1"
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$out/$1" \
        --library-crates core,os,access,heap,global,alloc,std \
        "${crates[@]}" "$1=$2,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type,cascabel"
}
build server_check "$here/check/main.rs"
build hello "$root/examples/hello/src/main.rs"

echo "== run"
"$out/server_check" --self-check
"$out/server_check" --hub-threads
for flag in --duplicate-proc --duplicate-chan; do
    if (ulimit -c 0; "$out/server_check" $flag) > "$out/dup.log" 2>&1; then echo "FAIL: server_check $flag did not panic" >&2; exit 1; fi
    grep -q "duplicate" "$out/dup.log" || { echo "FAIL: $flag: no duplicate message" >&2; cat "$out/dup.log" >&2; exit 1; }
    echo "server_check $flag: panicked as required ($(grep -o 'duplicate.*' "$out/dup.log" | head -1))"
done
"$out/hello" --self-check
if [ "${LIVE:-1}" = 1 ]; then
    python3 "$here/scripts/http_pool.py" "$out/server_check"
    python3 -B "$here/scripts/close_after_reply.py" "$out/server_check"
    python3 "$here/scripts/membership_live.py" "$out/server_check"
    BIN="$out/server_check" OUT="$out" PORT="${PORT:-4711}" "$here/scripts/live-with-rattle.sh"
    HELLO="$out/hello" OUT="$out/smoke" "$here/scripts/smoke-with-rattle.sh" "${SMOKE_PORT:-4712}" | tail -1
fi
echo "server check: all passed"
