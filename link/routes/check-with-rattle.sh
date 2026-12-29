#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
export OUT=${OUT:-$root/build}/route-check
REUSE=1 ./build.sh server_check
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
build() {
    "$compiler" build --unproved --crate-name route_check --library-crates core,os,access,global,alloc,heap,std \
        --output "$OUT/route_check" "${args[@]}" \
        cascabel_routes=link/routes/src/lib.rt,core,std \
        cascabel_link=link/routes/web/src/lib.rs,core,std,cascabel,cascabel_routes \
        "route_check=$1,core,std,cascabel,cascabel_routes,cascabel_link"
}
build link/routes/tests/main.rs
"$OUT/route_check"
# As in tools/agent/check: one error, whose text has every `// expect:` line of the demo.
want=$(sed -n 's|^// expect: *||p' link/routes/broken/forge.rs)
[ -n "$want" ] || { echo "forge.rs has no // expect: line" >&2; exit 1; }
if build link/routes/broken/forge.rs >"$OUT/forge.log" 2>&1; then
    echo "forged Linked accepted" >&2
    exit 1
fi
while IFS= read -r text; do
    if ! grep -Fq -- "$text" "$OUT/forge.log" || ! grep -Fxq 'found 1 error' "$OUT/forge.log"; then
        echo "forge.rs: expected one error with: $text" >&2
        cat "$OUT/forge.log" >&2
        exit 1
    fi
done <<< "$want"
echo "forge.rs refused as expected"
