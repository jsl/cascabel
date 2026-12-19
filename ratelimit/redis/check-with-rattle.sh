#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
scratch=${CASCABEL_SCRATCH:-"$HOME/.cache/cascabel"}
mkdir -p "$scratch"
case "$(stat -f -c %T "$scratch")" in tmpfs|ramfs) exit 2 ;; esac
out=$(mktemp -d "$scratch/redis-bucket.XXXXXXXX")
lib=${RATTLE_LIBRARY:-"${RATTLE_CHECKOUT:?}/library"}
compiler=${RATTLE:-"${RATTLE_CHECKOUT:?}/build/rattle"}
"$compiler" build --unproved --crate-name redis_check --output "$out/check" \
    --library-crates core,os,access,heap,global,alloc,std \
    core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os" \
    heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core" \
    alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "cascabel_ratelimit=$here/../src/lib.rt,core,std" \
    "cascabel_redis_bucket=$here/src/lib.rs,core,std,cascabel_ratelimit" \
    "redis_check=$here/tests/main.rs,core,std,cascabel_redis_bucket"
"$out/check"
docker run --rm --pull=never --network none --user redis \
    -v "$out/check:/check:ro" -v "$here/tests/live.sh:/live.sh:ro" \
    --entrypoint sh redis@sha256:c6eabf748fc7a61dbb5a705c78bcf3d6377b1127a97d0ce965c11c44ba46896f /live.sh
