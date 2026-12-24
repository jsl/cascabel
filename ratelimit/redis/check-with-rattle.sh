#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
scratch=${CASCABEL_SCRATCH:-"$HOME/.cache/cascabel"}
mkdir -p "$scratch"
case "$(stat -f -c %T "$scratch")" in tmpfs|ramfs) exit 2 ;; esac
out=$(mktemp -d "$scratch/redis-bucket.XXXXXXXX")
lib=${RATTLE_LIBRARY:-"${RATTLE_CHECKOUT:?}/library"}
compiler=${RATTLE:-"${RATTLE_CHECKOUT:?}/build/rattle"}
# build LIB OUTPUT: the tests over the adapter in LIB.
build() {
"$compiler" build --unproved --crate-name redis_check --output "$2" \
    --library-crates core,os,access,heap,global,alloc,std \
    core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os" \
    heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core" \
    alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "cascabel_ratelimit=$here/../src/lib.rt,core,std" \
    "cascabel_redis_bucket=$1,core,std,cascabel_ratelimit" \
    "redis_check=$here/tests/main.rs,core,std,cascabel_redis_bucket"
}
build "$here/src/lib.rs" "$out/check"
"$out/check"
# Planted faults: the tests of a kept connection must refuse each one.
planted() {
    mkdir "$out/$1"
    cp "$here/src/"* "$out/$1/"
    sed -i "$2" "$out/$1/lib.rs"
    if cmp -s "$here/src/lib.rs" "$out/$1/lib.rs"; then echo "planted $1: does not apply" >&2; exit 1; fi
    build "$out/$1/lib.rs" "$out/$1/check"
    if (ulimit -c 0; "$out/$1/check" --kept) > "$out/$1/log" 2>&1; then
        echo "planted $1: not refused" >&2; exit 1
    fi
    # The failures must be the ones that this fault causes: "$3" $4 times and, with "only", no other.
    [ "$(grep -c "^FAILED: .*$3" "$out/$1/log")" = "$4" ] && { [ -z "${5:-}" ] || ! grep '^FAILED: ' "$out/$1/log" | grep -qv "$3"; } ||
        { echo "planted $1: failed in another way" >&2; cat "$out/$1/log" >&2; exit 1; }
    echo "planted $1: refused"
}
planted no-check 's/existing\.filter(is_quiet)/existing/' 'second run: Ok' 3
planted left-non-blocking 's/stream\.set_nonblocking(false)\.is_ok() && nothing/nothing/' 'third run: Err' 4 only
docker run --rm --pull=never --network none --user redis \
    -v "$out/check:/check:ro" -v "$here/tests/live.sh:/live.sh:ro" \
    --entrypoint sh redis@sha256:c6eabf748fc7a61dbb5a705c78bcf3d6377b1127a97d0ce965c11c44ba46896f /live.sh
