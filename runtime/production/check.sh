#!/usr/bin/env bash
# Runs the production runtime conformance suite, supervised restart e2e check,
# contract lock check, and (unless VERIFY=0) strict Bazel proof verification.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/production-contract/prod ./runtime/production/check.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
: "${RATTLE:=$checkout/build/rattle}"
: "${RATTLE_LIBRARY:=$checkout/library}"
: "${OUT:?set OUT to a scratch directory (never inside /tmp or the Rattle checkout)}"
case "$OUT" in /tmp/*|"$checkout"/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2 ;; esac
mkdir -p "$OUT"
lib=$RATTLE_LIBRARY

std=(
    core="$lib/core/src/lib.rt"
    os="$lib/os/src/lib.rt,core"
    access="$lib/access/src/lib.rt,core,os"
    heap="$lib/heap/src/lib.rt,core,access,os"
    global="$lib/global/src/lib.rt,core"
    alloc="$lib/alloc/src/lib.rt,core,global"
    std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
)
crates=(
    cascabel_core="$root/core/src/lib.rt,core,std"
    cascabel_json="$root/json/src/lib.rt,core,std"
    cascabel_ws="$root/ws/src/lib.rt,core,std"
    cascabel_authz="$root/authz/src/lib.rt,core,std"
    cascabel_concurrency="$root/concurrency/src/lib.rt,core,std"
    client_expr="$root/client/expr/src/lib.rt,core,std,cascabel_core"
    cascabel_crypto="$root/crypto/src/lib.rt,core,std"
    cascabel_flash="$root/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    cascabel_accounts="$root/accounts/src/lib.rt,core,std,cascabel_crypto"
    cascabel_csrf="$root/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    shed_media_type="$root/media_type/src/lib.rt,core,std"
    cascabel="$root/server/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
    cascabel_observe="$root/observe/src/lib.rt,core,std,cascabel_json,cascabel_authz"
    cascabel_observe_shell="$root/observe/shell/src/lib.rs,core,std,cascabel_json,cascabel_authz,cascabel_observe"
    cascabel_deploy="$root/deploy/src/lib.rt,core,std"
    cascabel_deploy_shell="$root/deploy/shell/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel,cascabel_observe,cascabel_observe_shell,cascabel_deploy"
    cascabel_dispatch="$root/runtime/dispatch/src/lib.rs,core,std,cascabel_concurrency,cascabel"
    cascabel_worker="$root/runtime/supervision/src/lib.rs,core,std"
    cascabel_production="$here/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_observe,cascabel_observe_shell,cascabel_deploy,cascabel_deploy_shell,cascabel,cascabel_dispatch,cascabel_worker"
)
all_deps="core,std,cascabel_core,cascabel_json,cascabel_observe,cascabel_observe_shell,cascabel_deploy,cascabel_deploy_shell,cascabel,cascabel_dispatch,cascabel_worker,cascabel_production"

echo "== production: building production_conformance"
"$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name production_conformance \
    --output "$OUT/production_conformance" \
    --library-crates core,os,access,heap,global,alloc,std \
    "${std[@]}" "${crates[@]}" \
    "production_conformance=$here/tests/conformance.rs,$all_deps"

echo "== production: running conformance checks"
(cd "$OUT" && "$OUT/production_conformance") | tee "$OUT/conformance.out"
grep -qE '^production conformance: [0-9]+ checks, 0 failed$' "$OUT/conformance.out" ||
    { echo "FAIL: production_conformance summary" >&2; exit 1; }

echo "== production: running supervised worker restart e2e"
OUT="$OUT" python3 -B "$here/tests/supervised_e2e.py"

echo "== production: contracts lock check"
python3 -B "$root/tools/contracts/lock.py" "$here" --check

if [ "${VERIFY:-1}" != 0 ]; then
    echo "== production: verified build (VERIFY_STRICT=1)"
    LOGS="$OUT/verify" VERIFY_STRICT=1 "$root/verify.sh" //runtime/production:cascabel_production
fi

echo "production check: all passed"
