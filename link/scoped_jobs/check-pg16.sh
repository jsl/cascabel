#!/usr/bin/env bash
# Runs the scoped outbox regression suite against a disposable PostgreSQL 16 container.
# Uses cached `postgres:16-alpine` (`--pull=never`), binds `127.0.0.1::5432`, and
# removes the container, PGDATA, and build tree in `trap cleanup EXIT`.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
compiler=${RATTLE:-$checkout/build/rattle}
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-$root/build}/scoped-outbox-pg16

case "$out" in
    /tmp/*|"$checkout"/*) echo "OUT must not be under /tmp or checkout: $out" >&2; exit 2 ;;
esac
[ -x "$compiler" ] || { echo "no Rattle compiler at $compiler" >&2; exit 2; }
[ -d "$lib/core" ] || { echo "no Rattle library at $lib" >&2; exit 2; }

pg_image="postgres:16-alpine@sha256:e7642ac3e515e24afb33f63eb6a21f3326e4c0ae6110129f5ef206ee48502c93"
docker image inspect "$pg_image" >/dev/null 2>&1 || { echo "missing cached $pg_image" >&2; exit 2; }

mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d "$out/build.XXXXXXXX")
pgdata="$work/pgdata"
mkdir "$pgdata"

cid=""
cname="cascabel-scoped-outbox-$$"

cleanup() {
    if [ -n "$cid" ]; then
        docker rm -f "$cid" >/dev/null 2>&1 || true
    fi
    if [ -d "$pgdata" ]; then
        rm -rf "$pgdata" >/dev/null 2>&1 || \
            docker run --rm --pull=never --user 0 --entrypoint rm \
                -v "$pgdata:/pgdata" "$pg_image" -rf /pgdata/pgdata >/dev/null 2>&1 || true
        rm -rf "$pgdata" >/dev/null 2>&1 || true
    fi
    rm -rf -- "$work" >/dev/null 2>&1 || echo "warning: could not remove $work" >&2
}
trap cleanup EXIT

cd "$work"
library_crates=core,os,access,global,alloc,heap,std
common=(--library-crates "$library_crates")
declare -A below=()
objects=()

compile() {
    local name=$1 source=$2 closure="" d
    shift 2
    local interfaces=() exports=()
    for d in "$@"; do
        interfaces+=(--interface "$d.rti" --codegen-interface "$d.rtc")
        closure+=" $d ${below[$d]}"
    done
    closure=$(tr ' ' '\n' <<< "$closure" | sort -u | tr '\n' ' ')
    below[$name]=$closure
    for d in $closure; do exports+=("$d.rtg"); done
    # Match build --unproved when the compiler reads the source.
    local args=("${common[@]}" --crate-name "$name" --lossy-casts "$name" "${interfaces[@]}")
    [[ ",$library_crates," == *",$name,"* ]] || args+=(--checks "$name")
    "$compiler" interface "${args[@]}" --output "$name.rti" --codegen-output "$name.rtc" "$source"
    "$compiler" bodies "${args[@]}" --output "$name.rtb" --export-output "$name.rtg" "$source"
    "$compiler" object "${common[@]}" --crate-name "$name" --output "$name.rto" "$name.rtb" "${exports[@]}"
    objects+=("$name.rto")
}

echo "== building pg16_scoped_outbox"
compile core "$lib/core/src/lib.rt"
compile os "$lib/os/src/lib.rt" core
compile access "$lib/access/src/lib.rt" core os
compile global "$lib/global/src/lib.rt" core
compile alloc "$lib/alloc/src/lib.rt" core global
compile heap "$lib/heap/src/lib.rt" core access os
compile std "$lib/std/src/lib.rt" core access alloc global heap os
compile cascabel_crypto "$root/crypto/src/lib.rt" core std
compile db_schema "$root/db/schema/src/lib.rt" core std
compile db_query "$root/db/query/src/lib.rt" core std db_schema
compile db_runtime "$root/db/runtime/src/lib.rs" core std db_schema db_query
compile db_postgres_wire "$root/db/postgres/src/lib.rt" core std db_schema db_query cascabel_crypto
compile db_postgres "$root/db/postgres/shell/src/lib.rs" core std db_schema db_query cascabel_crypto db_postgres_wire
compile cascabel_authz "$root/authz/src/lib.rt" core std
compile cascabel_json "$root/json/src/lib.rt" core std
compile cascabel_observe "$root/observe/src/lib.rt" core std cascabel_json cascabel_authz
compile cascabel_jobs "$root/jobs/src/lib.rt" core std
compile cascabel_jobs_worker "$root/jobs/worker/src/lib.rs" core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime
compile cascabel_scoped_jobs "$root/link/scoped_jobs/src/lib.rs" core std cascabel_authz db_query db_runtime cascabel_jobs_worker
compile pg16_scoped_outbox "$here/tests/pg16_scoped_outbox.rs" core std cascabel_scoped_jobs cascabel_authz db_schema db_query db_runtime db_postgres cascabel_jobs_worker

"$compiler" link --unproved "${common[@]}" --crate-name pg16_scoped_outbox \
    --output pg16_scoped_outbox "${objects[@]}"
chmod +x pg16_scoped_outbox

echo "== starting disposable PG16 ($pg_image)"
cid=$(docker run -d --pull=never --name "$cname" \
    -e POSTGRES_HOST_AUTH_METHOD=trust \
    -e POSTGRES_DB=postgres \
    -e POSTGRES_USER=postgres \
    -e PGDATA=/var/lib/postgresql/data/pgdata \
    -v "$pgdata:/var/lib/postgresql/data" \
    -p 127.0.0.1::5432 \
    "$pg_image")

pg_port=$(docker port "$cid" 5432/tcp | head -n 1 | awk -F: '{print $NF}')
[ -n "$pg_port" ] || { echo "failed to get PG16 ephemeral port" >&2; exit 1; }
echo "disposable PG16 container=$cname port=$pg_port"

ready=0
for _ in $(seq 1 80); do
    if docker exec "$cid" pg_isready -h 127.0.0.1 -U postgres -d postgres >/dev/null 2>&1 \
        && docker exec "$cid" psql -h 127.0.0.1 -U postgres -d postgres -tAc "SELECT 1" >/dev/null 2>&1; then
        ready=1
        break
    fi
    sleep 0.25
done
[ "$ready" -eq 1 ] || { echo "PG16 did not become ready" >&2; exit 1; }

echo "== running pg16_scoped_outbox"
./pg16_scoped_outbox "$pg_port"
