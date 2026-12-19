#!/usr/bin/env bash
# Checks `cascabel_deploy` and `cascabel_deploy_shell` with real Rattle:
#   1. unproved builds (`rattle build --unproved`) of `deploy_check`, `deploy_shell_check`,
#      and `deploy_example`, all run;
#   2. USAGE.md example parity check;
#   3. every file in `broken/*.rs` MUST be refused with its `// expect:` error;
#   4. unless `VERIFY=0`: `VERIFY_STRICT=1 ./verify.sh //deploy:cascabel_deploy //deploy/shell:cascabel_deploy_shell`;
#   5. `python3 -B tools/contracts/lock.py deploy --check`.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/deploy-ops/check ./deploy/check-with-rattle.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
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
    cascabel_deploy="$here/src/lib.rt,core,std"
    cascabel_deploy_shell="$here/shell/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel,cascabel_observe,cascabel_observe_shell,cascabel_deploy"
)
all_deps="core,std,cascabel_core,cascabel_json,cascabel,cascabel_observe,cascabel_observe_shell,cascabel_deploy,cascabel_deploy_shell"

build_bin() {   # NAME ROOT DEPS
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$OUT/$1" \
        --library-crates core,os,access,heap,global,alloc,std "${std[@]}" "${crates[@]}" \
        "$1=$2,$3"
}

echo "== deploy: unproved builds and self-checks"
build_bin deploy_check "$here/tests/self_check.rs" "core,std,cascabel_deploy"
(cd "$OUT" && "$OUT/deploy_check") | tee "$OUT/deploy_check.out"
grep -qE '^deploy self-check: [0-9]+ checks, 0 failed$' "$OUT/deploy_check.out" ||
    { echo "FAIL: deploy_check summary" >&2; exit 1; }

build_bin deploy_shell_check "$here/shell/tests/shell_check.rs" "$all_deps"
(cd "$OUT" && "$OUT/deploy_shell_check") | tee "$OUT/deploy_shell_check.out"
grep -qE '^deploy_shell self-check: [0-9]+ checks, 0 failed$' "$OUT/deploy_shell_check.out" ||
    { echo "FAIL: deploy_shell_check summary" >&2; exit 1; }

build_bin deploy_example "$here/examples/minimal.rs" "$all_deps"
"$OUT/deploy_example" > "$OUT/deploy_example.out"
grep -q '^client=203\.0\.113\.5 https=true host=app\.example\.com$' "$OUT/deploy_example.out" &&
    grep -q '^livez=200 readyz=200 draining_readyz=503 can_exit=true$' "$OUT/deploy_example.out" &&
    grep -q '^prune_indices=\[0, 1, 2\]$' "$OUT/deploy_example.out" ||
    { echo "FAIL: examples/minimal.rs output" >&2; cat "$OUT/deploy_example.out" >&2; exit 1; }
echo "deploy_example: output verified"

awk '/^## A complete example/{f=1} f&&/^```rust$/{p=1; next} p&&/^```$/{exit} p' "$here/USAGE.md" > "$OUT/minimal-from-md.rs"
cmp -s "$OUT/minimal-from-md.rs" "$here/examples/minimal.rs" ||
    { echo "FAIL: USAGE.md and examples/minimal.rs differ" >&2; diff -u "$OUT/minimal-from-md.rs" "$here/examples/minimal.rs" >&2; exit 1; }
echo "USAGE.md shows examples/minimal.rs exactly"

echo "== deploy: must-not-compile demos (broken/)"
refused=0
for f in "$here"/broken/*.rs; do
    name=$(basename "$f" .rs)
    want=$(sed -n 's/^\/\/[ \t]*expect:[ \t]*//p' "$f")
    [ -n "$want" ] || { echo "FAIL: broken/$name.rs has no // expect: header" >&2; exit 1; }
    if build_bin "broken_$name" "$f" "$all_deps" > "$OUT/broken_$name.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$name.rs" >&2; exit 1
    fi
    while IFS= read -r line; do
        grep -qF -- "$line" "$OUT/broken_$name.log" ||
            { echo "FAIL: broken/$name.rs missing \"$line\"" >&2; cat "$OUT/broken_$name.log" >&2; exit 1; }
    done <<< "$want"
    echo "broken/$name.rs: refused ($want)"
    refused=$((refused + 1))
done
echo "broken demos refused: $refused"

echo "== deploy: contracts lock check"
python3 -B "$root/tools/contracts/lock.py" "$here" --check

if [ "${VERIFY:-1}" != 0 ]; then
    echo "== deploy: verified build (VERIFY_STRICT=1)"
    LOGS="$OUT/verify" VERIFY_STRICT=1 "$root/verify.sh" //deploy:cascabel_deploy //deploy/shell:cascabel_deploy_shell
fi

echo "deploy check: all passed"
