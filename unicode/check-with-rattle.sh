#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
scratch=${CASCABEL_SCRATCH:-"$HOME/.cache/cascabel"}
mkdir -p "$scratch"
case "$(stat -f -c %T "$scratch")" in tmpfs|ramfs) exit 2 ;; esac
out=$(mktemp -d "$scratch/unicode.XXXXXXXX")
lib=${RATTLE_LIBRARY:-"${RATTLE_CHECKOUT:?}/library"}
compiler=${RATTLE:-"${RATTLE_CHECKOUT:?}/build/rattle"}
python3 "$here/generate.py" "$out"
(cd "$out" && sha256sum -c "$here/tests/data.sha256")
"$compiler" build --unproved --crate-name unicode_check --output "$out/unicode_check" \
    --library-crates core,os,access,heap,global,alloc,std \
    core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os" \
    heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core" \
    alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "cascabel_unicode=$out/lib.rs,core,std" "unicode_check=$here/tests/main.rs,core,std,cascabel_unicode"
python3 "$here/tests/compare.py" "$out/unicode_check"
if [ -n "${UNICODE_UCD_DIR:-}" ]; then
    python3 "$here/tests/ucd.py" "$out/unicode_check" "$UNICODE_UCD_DIR"
else
    echo "Independent Unicode fixtures skipped. Set UNICODE_UCD_DIR to run them."
fi
