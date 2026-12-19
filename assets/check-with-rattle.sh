#!/usr/bin/env bash
# Checks `cascabel_assets` and `cascabel_assets_shell` with real Rattle:
#   1. unproved builds (`rattle build --unproved`) of `assets_check`, `assets_shell_check`,
#      and `assets_example`, all run;
#   2. USAGE.md example parity check;
#   3. every file in `broken/*.rs` MUST be refused with its `// expect:` error;
#   4. unless `VERIFY=0`: `VERIFY_STRICT=1 ./verify.sh //assets:cascabel_assets //assets/shell:cascabel_assets_shell`;
#   5. `python3 -B tools/contracts/lock.py assets --check`.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/assets-and-http/check ./assets/check-with-rattle.sh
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
    cascabel_assets="$here/src/lib.rt,core,std,cascabel_crypto"
    cascabel_assets_shell="$here/shell/src/lib.rs,core,std,cascabel_core,cascabel_crypto,cascabel,cascabel_assets"
)
pure_deps="core,std,cascabel_crypto,cascabel_assets"
all_deps="core,std,cascabel_core,cascabel_crypto,cascabel,cascabel_assets,cascabel_assets_shell"

build_bin() {   # NAME ROOT DEPS
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$OUT/$1" \
        --library-crates core,os,access,heap,global,alloc,std "${std[@]}" "${crates[@]}" \
        "$1=$2,$3"
}

echo "== assets: unproved builds and self-checks"
build_bin assets_check "$here/tests/self_check.rs" "$pure_deps"
(cd "$OUT" && "$OUT/assets_check") | tee "$OUT/assets_check.out"
grep -qE '^assets self-check: [0-9]+ checks, 0 failed$' "$OUT/assets_check.out" ||
    { echo "FAIL: assets_check summary" >&2; exit 1; }

build_bin assets_shell_check "$here/shell/tests/shell_check.rs" "$all_deps"
(cd "$OUT" && "$OUT/assets_shell_check") | tee "$OUT/assets_shell_check.out"
grep -qE '^assets_shell self-check: [0-9]+ checks, 0 failed$' "$OUT/assets_shell_check.out" ||
    { echo "FAIL: assets_shell_check summary" >&2; exit 1; }

build_bin assets_example "$here/examples/minimal.rs" "$all_deps"
"$OUT/assets_example" > "$OUT/assets_example.out"
grep -qE '^fingerprinted=/assets/app-[0-9a-f]{16}\.css$' "$OUT/assets_example.out" &&
    grep -q '^cc_fp=public, max-age=31536000, immutable$' "$OUT/assets_example.out" &&
    grep -q '^cond_status=304$' "$OUT/assets_example.out" &&
    grep -q '^gzip_enc=gzip$' "$OUT/assets_example.out" &&
    grep -q '^range_status=206 content_range=bytes 0-5/18$' "$OUT/assets_example.out" ||
    { echo "FAIL: examples/minimal.rs output" >&2; cat "$OUT/assets_example.out" >&2; exit 1; }
echo "assets_example: output verified"

awk '/^## A complete example/{f=1} f&&/^```rust$/{p=1; next} p&&/^```$/{exit} p' "$here/USAGE.md" > "$OUT/minimal-from-md.rs"
cmp -s "$OUT/minimal-from-md.rs" "$here/examples/minimal.rs" ||
    { echo "FAIL: USAGE.md and examples/minimal.rs differ" >&2; diff -u "$OUT/minimal-from-md.rs" "$here/examples/minimal.rs" >&2; exit 1; }
echo "USAGE.md shows examples/minimal.rs exactly"

echo "== assets: must-not-compile demos (broken/)"
refused=0
for f in "$here"/broken/*.rs; do
    name=$(basename "$f" .rs)
    want=$(sed -n 's/^\/\/[ \t]*expect:[ \t]*//p' "$f")
    [ -n "$want" ] || { echo "FAIL: broken/$name.rs has no // expect: header" >&2; exit 1; }
    if build_bin "broken_$name" "$f" "$pure_deps" > "$OUT/broken_$name.log" 2>&1; then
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

echo "== assets: contracts lock check"
python3 -B "$root/tools/contracts/lock.py" "$here" --check

if [ "${VERIFY:-1}" != 0 ]; then
    echo "== assets: verified build (VERIFY_STRICT=1)"
    LOGS="$OUT/verify" VERIFY_STRICT=1 "$root/verify.sh" //assets:cascabel_assets //assets/shell:cascabel_assets_shell
fi

echo "assets check: all passed"
