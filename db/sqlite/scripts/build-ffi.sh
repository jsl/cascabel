#!/usr/bin/env bash
# The Rattle route WITH SQLite linked in (DESIGN.md 6.4 step 3), following
# rattle/compiler/backend/abi/ffi/README.md ("Building") and the per-crate steps of
# rattle/bootstrap/steps.sh (source_step / compile / link):
#   1. per crate: `interface`, `codegen-interface` and `object --baseline` (unproved), each given
#      the interface and codegen interface of every crate below it,
#   2. `rattle imports` writes imports.o for the extern blocks in src/ffi.rt,
#   3. `cc imports.o c/cascabel_sqlite.c <sqlite> -o image` builds the C side,
#   4. `rattle link --unproved --image image` joins the Rattle program to it.
# db_sqlite is compiled with `--feature db_sqlite/sqlite`, which turns the SQLite backend on.
# RUN 2026-12-29 with build/rattle (SQLITE=system, SQLITE=amalgamation, MODE=o3): the binary
# prints `self-check: all passed (7540 checks)`, as the proxy and //db/sqlite/check do.
# For a CONDITIONAL verdict on the same program use Bazel: //db/sqlite/check:check
# (docs/sqlite-verification.md); this script's output is unproved.
#
# SQLITE selects the C side:
#   SQLITE=amalgamation (default)  compile vendor/sqlite3.c (scripts/fetch-sqlite.sh) into the image
#   SQLITE=system                   link the system's /usr/lib/x86_64-linux-gnu/libsqlite3.so.0
#                                   (a dynamic image; no C source needed)
# Foreign code runs on the caller's stack with `--foreign-stack` bytes of room (100 KiB by
# default); 1 MiB is passed for SQLite. Foreign contracts are axioms: the result has no verdict.
#
# Usage: scripts/build-ffi.sh [RATTLE_BINARY] [RATTLE_CHECKOUT] [OUTPUT_DIR]
# Everything goes to a new folder OUTPUT_DIR/ffi.XXXXXX, which stays; other files there are left alone.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$here/.." && pwd)
rattle=${1:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
checkout=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
out=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite/ffi}
sqlite=${SQLITE:-amalgamation}
lib=$checkout/rattle/library
amalgamation=${SQLITE_AMALGAMATION:-$here/vendor/sqlite3.c}
[ -x "$rattle" ] || { echo "build-ffi: no Rattle compiler at $rattle" >&2; exit 2; }
if [ "$sqlite" = amalgamation ]; then
    [ -f "$amalgamation" ] || { echo "build-ffi: missing $amalgamation (run scripts/fetch-sqlite.sh)" >&2; exit 2; }
fi
mkdir -p "$out"; out=$(mktemp -d "$(cd "$out" && pwd)/ffi.XXXXXX")
rattle=$(realpath "$rattle"); lib=$(realpath "$lib")   # absolute: this script changes folder
[ "$sqlite" != amalgamation ] || amalgamation=$(realpath "$amalgamation")
[ -z "${LIBSQLITE3:-}" ] || LIBSQLITE3=$(realpath "$LIBSQLITE3")
echo "building in $out"
cd "$out"

# name root deps... (in dependency order)
crates=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "heap $lib/heap/src/lib.rt core access os"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "db_schema $repo/schema/src/lib.rt core std"
    "db_query $repo/query/src/lib.rt core std db_schema"
    "db_sqlite $here/src/lib.rs core std db_schema db_query"
    "check $here/check/src/main.rs core std db_sqlite"
)
library_crates=core,os,access,global,alloc,heap,std
common=(--library-crates "$library_crates" --feature db_sqlite/sqlite)

# 1. Per crate, as bazel/rules.bzl `_compile` and bootstrap/steps.sh do it: `interface` and
#    `codegen-interface`, each given those of the crate's direct dependencies, then its object.
#    MODE=dev (default) is what `rattle build` links: `bodies` (which also writes the crate's
#    export), then `object BODIES EXPORT...` with the exports of every crate below it.
#    MODE=baseline is `object --baseline ROOT` (the baseline generator only, no bodies step).
#    MODE=o3 is `object BODIES BODIES-BELOW... -O3`.
mode=${MODE:-dev}
declare -A below=()
objects=()
for line in "${crates[@]}"; do
    read -r name root deps <<<"$line"
    # Match build --unproved on every step that reads source, including object --baseline.
    front=(--lossy-casts "$name")
    [[ ",$library_crates," == *",$name,"* ]] || front+=(--checks "$name")
    closure=""
    for d in $deps; do
        front+=(--interface "$out/$d.rti" --codegen-interface "$out/$d.rtc")
        closure+=" $d ${below[$d]}"
    done
    closure=$(tr ' ' '\n' <<<"$closure" | grep . | sort -u | tr '\n' ' ' || true)
    below[$name]=$closure
    "$rattle" interface "${common[@]}" --crate-name "$name" --output "$out/$name.rti" "${front[@]}" "$root"
    "$rattle" codegen-interface "${common[@]}" --crate-name "$name" --output "$out/$name.rtc" "${front[@]}" "$root"
    case $mode in
        baseline)
            "$rattle" object "${common[@]}" --baseline --crate-name "$name" --output "$out/$name.rto" "${front[@]}" "$root" ;;
        dev|o3)
            "$rattle" bodies "${common[@]}" --crate-name "$name" --output "$out/$name.rtb" \
                --export-output "$out/$name.rtg" "${front[@]}" "$root"
            inputs=()
            if [ "$mode" = dev ]; then
                for d in $closure; do inputs+=("$out/$d.rtg"); done
                "$rattle" object "${common[@]}" --crate-name "$name" --output "$out/$name.rto" "$out/$name.rtb" "${inputs[@]}"
            else
                for d in $closure; do inputs+=("$out/$d.rtb"); done
                "$rattle" object "${common[@]}" -O3 --crate-name "$name" --output "$out/$name.rto" "$out/$name.rtb" "${inputs[@]}"
            fi ;;
        *) echo "build-ffi: MODE must be dev, baseline or o3" >&2; exit 2 ;;
    esac
    objects+=("$out/$name.rto")
done

# 2. The import adapters for src/ffi.rt.
"$rattle" imports "${common[@]}" --crate-name check --output "$out/imports.o" "${objects[@]}"

# 3. The image. The defines are those of DESIGN.md 6.4; SQLITE_THREADSAFE=2 is multi-thread
#    mode (opened with NOMUTEX; c/cascabel_sqlite.c serializes each connection itself).
case $sqlite in
    amalgamation)
        cc -O2 -DSQLITE_THREADSAFE=2 -DSQLITE_DQS=0 -DSQLITE_OMIT_SHARED_CACHE \
            -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_DEFAULT_FOREIGN_KEYS=1 \
            ${SQLITE_CFLAGS:-} -c "$amalgamation" -o "$out/sqlite3.o"
        # db_sqlite's own C functions (src/ffi.rt's second block), checked against sqlite3.h.
        cc -O2 -Wall -Werror -DCASCABEL_SQLITE_HEADER -I"$(dirname "$amalgamation")" \
            -c "$here/c/cascabel_sqlite.c" -o "$out/cascabel_sqlite.o"
        cc ${IMAGE_LDFLAGS:-} "$out/imports.o" "$out/cascabel_sqlite.o" "$out/sqlite3.o" -lpthread -lm -o "$out/image" ;;
    system)
        # No sqlite3.h on this host: c/cascabel_sqlite.c declares the prototypes it uses.
        cc -O2 -Wall -Werror -c "$here/c/cascabel_sqlite.c" -o "$out/cascabel_sqlite.o"
        cc ${IMAGE_LDFLAGS:-} "$out/imports.o" "$out/cascabel_sqlite.o" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o "$out/image" ;;
    *) echo "build-ffi: SQLITE must be amalgamation or system" >&2; exit 2 ;;
esac

# 4. Join the program to the image.
"$rattle" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name check --output "$out/check" \
    --image "$out/image" "${objects[@]}"
chmod +x "$out/check"

export CASCABEL_DB_SCRATCH=${CASCABEL_DB_SCRATCH:-$out/run}
"$out/check" | tee "$out/check.log"
"$here/scripts/verdict-count-check.sh" "$out/check.log"
