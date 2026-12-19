#!/usr/bin/env bash
# The back office's check with REAL Rattle, unproved (`rattle build --unproved`: no Bazel, no
# proofs; the type checker, and so linearity and the dialect rules, still runs). Builds every
# crate from source in each `rattle build`, then:
#
#   admin_check        the pure core's self-check (counted checks)
#   backoffice         the example app: --self-check (router.handle, no socket), --review
#   broken/*.rs        each must be refused by the compiler with its expected error
#   planted bugs       each, applied to a copy of web/src, must make backoffice --self-check fail
#
# Set LIVE=1 to also run examples/live.sh (curl against a real socket; PORTS as there).
# status.json is written by `tools/agent/check admin --planted --write-status` (which also runs
# the verified build and planted.json), not by this script.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-admin/check ./admin/check-with-rattle.sh
#
# The last line is `admin check: all passed`, or the script exits non-zero.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
lib=${RATTLE_LIBRARY:-$checkout/library}
db=${CASCABEL_DB:-$root/db}
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-admin/check}
case "$out" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
mkdir -p "$out"
echo "rattle: $RATTLE"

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
    "db_schema=$db/schema/src/lib.rt,core,std"
    "db_query=$db/query/src/lib.rt,core,std,db_schema"
    "db_sqlite=$db/sqlite/src/lib.rs,core,std,db_schema,db_query"
    "db_runtime=$db/runtime/src/lib.rs,core,std,db_schema,db_query"
    "cascabel_config=$root/config/src/lib.rs,core,std,cascabel_authz"
    "cascabel_money=$root/money/src/lib.rt,core,std"
    "cascabel_civil=$root/civil/src/lib.rt,core,std"
    "cascabel_lists=$root/lists/src/lib.rt,core,std,cascabel_authz,db_schema,db_query,cascabel_money,cascabel_civil"
    "cascabel_lists_web=$root/lists/web/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel,cascabel_authz,db_schema,db_query,cascabel_lists"
    "cascabel_admin=$here/src/lib.rt,core,std"
    "cascabel_admin_web=$here/web/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_authz,cascabel,db_schema,db_query,db_runtime,cascabel_lists,cascabel_lists_web,cascabel_admin"
)
build() {   # NAME ROOT DEPS [LOG]
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$out/$1" \
        --library-crates core,os,access,global,alloc,heap,std "${crates[@]}" "$1=$2,$3"
}

echo "== build admin_check (pure core)"
build admin_check "$here/tests/self_check.rs" core,std,cascabel_admin
"$out/admin_check" | tee "$out/admin_check.log"

echo "== build backoffice (example app over the shell)"
app_deps=core,std,cascabel_core,cascabel_json,cascabel_authz,cascabel,db_schema,db_query,db_sqlite,db_runtime,cascabel_config,cascabel_lists,cascabel_lists_web,cascabel_admin,cascabel_admin_web
build backoffice "$here/examples/backoffice/src/main.rs" "$app_deps"
"$out/backoffice" --self-check | tee "$out/backoffice_check.log"
"$out/backoffice" --review > "$out/review.md"
"$out/backoffice" --review-json > "$out/review.json"
grep -q '^| project | index | GET | `/admin/project` | project.admin_view | admin |$' "$out/review.md" ||
    { echo "FAIL: review table lacks the project index row" >&2; exit 1; }

echo "== USAGE.md's example is the example app's code"
python3 - "$here/USAGE.md" "$here/examples/backoffice/src/main.rs" <<'PY'
import sys
usage, main = open(sys.argv[1]).read(), open(sys.argv[2]).read().splitlines()
block = usage.split("<!-- usage:begin -->")[1].split("<!-- usage:end -->")[0]
lines = [l for l in block.splitlines() if l.strip() and not l.startswith("```") and not l.strip().startswith("// …")]
at = 0
for l in lines:
    while at < len(main) and main[at].rstrip() != l.rstrip():
        at += 1
    if at == len(main):
        sys.exit("USAGE.md line not in the example (in order): " + l)
    at += 1
print("USAGE.md: %d lines found in examples/backoffice/src/main.rs, in order" % len(lines))
PY

echo "== must not compile (admin/broken)"
refused=0
refuse() {   # FILE PATTERN
    local file=$1 pattern=$2
    if build demo "$here/broken/$file" "$app_deps" > "$out/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted admin/broken/$file" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$out/demo.log")" = 1 ] && grep -qF "$pattern" "$out/demo.log" ||
        { echo "FAIL: admin/broken/$file: expected one error with: $pattern" >&2; cat "$out/demo.log" >&2; exit 1; }
    echo "admin/broken/$file: refused ($(grep -m1 '^error' "$out/demo.log"))"
    refused=$((refused + 1))
}
refuse forge_plan.rs '`AdminPlan` has no visible field `declared`'
refuse unguarded_admin_page.rs 'has no method `page`'
refuse forge_entity_decl.rs 'has no visible field `account`'
refuse reach_store.rs 'has no visible field `store`'
refuse forge_admin_route.rs '`AdminRoute0` has no visible field `route`'
refuse row_link_without_id.rs 'this call takes 1 argument, but has 0'

echo "== planted bugs in the typed routes (the self-check must refuse each)"
# Each bug is applied to a copy of web/src under $out; the shell and the example are rebuilt
# against the copy and `backoffice --self-check` must fail with the expected FAIL line.
planted=0
plant() {   # NAME FILE OLD NEW EXPECTED-FAIL-SUBSTRING
    local name=$1 file=$2 old=$3 new=$4 expect=$5 copy="$out/planted/web/src"
    rm -rf "$out/planted" && mkdir -p "$copy" && cp -R "$here/web/src/." "$copy/"
    python3 - "$copy/$file" "$old" "$new" <<'PY'
import sys
path, old, new = sys.argv[1:4]
text = open(path).read()
if text.count(old) != 1:
    sys.exit("planted bug no longer applies (expected the old text once): " + old)
open(path, "w").write(text.replace(old, new))
PY
    local saved=("${crates[@]}")
    crates=("${crates[@]/#cascabel_admin_web=$here\/web\/src\/lib.rs/cascabel_admin_web=$copy/lib.rs}")
    build backoffice_planted "$here/examples/backoffice/src/main.rs" "$app_deps" > "$out/planted.log" 2>&1 ||
        { echo "FAIL: planted bug '$name' does not build" >&2; cat "$out/planted.log" >&2; exit 1; }
    crates=("${saved[@]}")
    if "$out/backoffice_planted" --self-check > "$out/planted_check.log" 2>&1; then
        echo "FAIL: planted bug '$name' was ACCEPTED by backoffice --self-check" >&2; exit 1
    fi
    grep -F "FAIL " "$out/planted_check.log" | grep -qF "$expect" ||
        { echo "FAIL: planted bug '$name': self-check failed without: $expect" >&2; cat "$out/planted_check.log" >&2; exit 1; }
    echo "planted '$name': refused ($(grep -F "FAIL " "$out/planted_check.log" | grep -F "$expect" | head -1))"
    planted=$((planted + 1))
}
plant "register forgets the export page (a route for a page the router does not mount)" lib.rs \
    'PAGE_EXPORT => b.get_for(path, guard, pages::export::<S>),' 'PAGE_EXPORT => b,' \
    'project Export: /admin/project/export is a mounted GET'
plant "route ignores which page was asked (task New/Export answered from Index)" routes.rs \
    'let (name, action) = self.planned(entity, page.code())?;
        let route = fixed_route(' 'let (name, action) = self.planned(entity, PAGE_INDEX)?;
        let route = fixed_route(' \
    'task Export: a route only for a declared page'
plant "an undeclared entity falls back to the first entity" routes.rs \
    'let k = self.entities.iter().position(|e| e.name == entity)?;' \
    'let k = self.entities.iter().position(|e| e.name == entity).unwrap_or(0);' \
    'undeclared entity "invoice": no route'
plant "audit_route names the index pattern" routes.rs \
    'Some(AdminRoute0 { route: audit(), rule: self.audit })' \
    'Some(AdminRoute0 { route: root().lit("admin"), rule: self.audit })' \
    'the audit route /admin is a mounted GET'

if [ "${LIVE:-0}" = 1 ]; then
    echo "== live (curl against a real socket)"
    OUT="$out" "$here/examples/live.sh" | tee "$out/live.log"
fi

echo "admin check: all passed ($refused must-not-compile demos refused, $planted planted bugs refused)"
