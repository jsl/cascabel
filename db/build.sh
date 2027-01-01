#!/usr/bin/env bash
# Builds every cascabel-db crate, each crate's self-check, the runtime integration test and the
# examples/notes program with the real Rattle compiler, UNPROVED (no Bazel, no proofs, no verdict).
#
#   ./build.sh [TARGET] [--run]
#
# TARGET  all     (default) everything below
#         libs    `rattle build --unproved` of the binaries that need no foreign code:
#                 check_schema, check_query, check_runtime, integration (db_runtime over
#                 db_sqlite::MemBackend) and check_sqlite_mem (db_sqlite without its `sqlite`
#                 feature: MemBackend only)
#         sqlite  check_sqlite with `--feature db_sqlite/sqlite`, joined to SQLite
#         notes   the end-to-end example examples/notes, joined to SQLite
# --run   run each binary right after building it (the self-checks print "all passed (N
#         checks)"; notes runs both backends); stops at the first failure.
#
# Environment:
#   RATTLE          the compiler (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle if present,
#                   else build/stage2/rattle of the same checkout)
#   RATTLE_LIBRARY  the `library` folder of the same checkout (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library)
#   OUT             output directory (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/unproved; never /tmp)
#   RATTLE_FLAGS    extra flags for `build` and, on the SQLite route, for `object` only (the
#                   other steps refuse -O3: "only `build`, `object` and `verdict` take `--fuel`,
#                   `-O3` or `--baseline`"), e.g. "-O3"
#   SQLITE          auto (default) | amalgamation | system. auto compiles the amalgamation in if
#                   SQLITE_AMALGAMATION (default sqlite/vendor/sqlite3.c) exists, else links the
#                   system library. sqlite/scripts/fetch-sqlite.sh DEST fetches and hash-checks one.
#   LIBSQLITE3      the library for SQLITE=system (default /usr/lib/x86_64-linux-gnu/libsqlite3.so.0)
#   CASCABEL_DB_SCRATCH  where --run puts database files (default $OUT/run)
#
# Why two routes: `rattle build` cannot join foreign code (it reports that the program "needs an
# `--image`", and `build --image` is refused: only `link` and `verdict` take one). Binaries that
# call SQLite therefore go through the per-crate steps of bazel/rules.bzl by hand: interface,
# codegen-interface, bodies (+ export), object; then `imports`, `cc` for the image, and
# `link --unproved --image`. See RATTLE-FINDINGS.md.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
build=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$build/rattle" ]; then RATTLE=$build/rattle; else RATTLE=$build/stage2/rattle; fi
fi
lib=${RATTLE_LIBRARY:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/unproved}
target=all
run=0
for a in "$@"; do
    case $a in
        --run) run=1 ;;
        all|libs|sqlite|notes) target=$a ;;
        *) echo "build.sh: unknown argument $a (all | libs | sqlite | notes, --run)" >&2; exit 2 ;;
    esac
done
[ -x "$RATTLE" ] || { echo "build.sh: no Rattle compiler at $RATTLE (set RATTLE)" >&2; exit 2; }
[ -f "$lib/std/src/lib.rt" ] || { echo "build.sh: no Rattle library at $lib (set RATTLE_LIBRARY)" >&2; exit 2; }
mkdir -p "$out"
out=$(cd "$out" && pwd)
case $out in /tmp|/tmp/*) echo "build.sh: OUT must not be under /tmp" >&2; exit 2 ;; esac
export CASCABEL_DB_SCRATCH=${CASCABEL_DB_SCRATCH:-$out/run}
mkdir -p "$CASCABEL_DB_SCRATCH"
echo "build.sh: compiler $RATTLE, output $out"

# --------------------------------------------------------------------------- crate table
# name root direct-dependencies..., in dependency order.
crates=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "heap $lib/heap/src/lib.rt core access os"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "db_schema $here/schema/src/lib.rt core std"
    "db_query $here/query/src/lib.rt core std db_schema"
    "db_sqlite $here/sqlite/src/lib.rs core std db_schema db_query"
    "db_runtime $here/runtime/src/lib.rs core std db_schema db_query"
)
library_crates=core,os,access,global,alloc,heap,std

run_bin() {   # binary, args...
    [ "$run" = 1 ] || return 0
    echo "-- run $*"
    "$@"
}

# ----------------------------------------------------------------- route 1: rattle build
plain() {   # binary name, root, direct dependencies...
    local name=$1 root=$2; shift 2
    local deps line n r d args=()
    deps=$(IFS=,; echo "$*")
    for line in "${crates[@]}"; do
        read -r n r d <<<"$line"
        args+=("$n=$r${d:+,${d// /,}}")
    done
    echo "== rattle build --unproved $name"
    local t0=$SECONDS
    # shellcheck disable=SC2086
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$name" --output "$out/$name" \
        --library-crates "$library_crates" "${args[@]}" "$name=$root,$deps"
    echo "built $out/$name ($(stat -c %s "$out/$name") bytes, $((SECONDS - t0)) s)"
}

# ------------------------------------------- route 2: per-crate steps, joined to SQLite
ffi=$out/ffi
common=(--library-crates "$library_crates" --feature db_sqlite/sqlite)
declare -A below=()
ffi_ready=0
sqlite_link=()

ffi_crate() {   # name root deps...: interface, codegen interface, bodies + export, object
    local name=$1 root=$2; shift 2
    # Match build --unproved when reading source, before the link step.
    local front=(--lossy-casts "$name") closure="" d
    [[ ,$library_crates, == *",$name,"* ]] || front+=(--checks "$name")
    for d in "$@"; do
        front+=(--interface "$ffi/$d.rti" --codegen-interface "$ffi/$d.rtc")
        closure+=" $d ${below[$d]}"
    done
    closure=$(tr ' ' '\n' <<<"$closure" | grep . | sort -u | tr '\n' ' ' || true)
    below[$name]=$closure
    "$RATTLE" interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rti" "${front[@]}" "$root"
    "$RATTLE" codegen-interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtc" "${front[@]}" "$root"
    "$RATTLE" bodies "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtb" \
        --export-output "$ffi/$name.rtg" "${front[@]}" "$root"
    # Unoptimized, `object` takes the exports (.rtg) of every crate below; with -O3 it takes their
    # bodies (.rtb) instead, as bazel/rules.bzl `_optimize` does.
    local exports=() ext=rtg
    case " ${RATTLE_FLAGS:-} " in *" -O3 "*) ext=rtb ;; esac
    for d in $closure; do exports+=("$ffi/$d.$ext"); done
    # shellcheck disable=SC2086
    "$RATTLE" object "${common[@]}" ${RATTLE_FLAGS:-} --crate-name "$name" --output "$ffi/$name.rto" \
        "$ffi/$name.rtb" "${exports[@]}"
}

sqlite_object() {   # the C side, once
    local amalgamation=${SQLITE_AMALGAMATION:-$here/sqlite/vendor/sqlite3.c}
    local mode=${SQLITE:-auto}
    if [ "$mode" = auto ]; then
        if [ -f "$amalgamation" ]; then mode=amalgamation; else mode=system; fi
    fi
    case $mode in
        amalgamation)
            [ -f "$amalgamation" ] || { echo "build.sh: missing $amalgamation (sqlite/scripts/fetch-sqlite.sh)" >&2; exit 2; }
            if [ ! -f "$ffi/sqlite3.o" ] || [ "$amalgamation" -nt "$ffi/sqlite3.o" ]; then
                echo "-- cc -O2 -c $amalgamation"
                # The defines of DESIGN.md 6.4; THREADSAFE=2 is multi-thread mode (NOMUTEX).
                # shellcheck disable=SC2086
                cc -O2 -DSQLITE_THREADSAFE=2 -DSQLITE_DQS=0 -DSQLITE_OMIT_SHARED_CACHE \
                    -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_DEFAULT_FOREIGN_KEYS=1 \
                    ${SQLITE_CFLAGS:-} -c "$amalgamation" -o "$ffi/sqlite3.o"
            fi
            sqlite_link=("$here/sqlite/c/cascabel_sqlite.c" "$ffi/sqlite3.o" -lpthread -lm) ;;
        system)
            local so=${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}
            [ -f "$so" ] || { echo "build.sh: missing $so (set LIBSQLITE3 or SQLITE=amalgamation)" >&2; exit 2; }
            sqlite_link=("$here/sqlite/c/cascabel_sqlite.c" "$so") ;;
        *) echo "build.sh: SQLITE must be auto, amalgamation or system" >&2; exit 2 ;;
    esac
    echo "-- SQLite: $mode"
}

ffi_libs() {   # every library crate once, shared by all FFI binaries
    [ "$ffi_ready" = 1 ] && return 0
    mkdir -p "$ffi"
    echo "== per-crate steps (--feature db_sqlite/sqlite) for ${#crates[@]} library crates"
    local t0=$SECONDS line name root deps
    for line in "${crates[@]}"; do
        read -r name root deps <<<"$line"
        # shellcheck disable=SC2086
        ffi_crate "$name" "$root" $deps
    done
    sqlite_object
    echo "   library crates done in $((SECONDS - t0)) s"
    ffi_ready=1
}

ffi_bin() {   # binary name, root, direct dependencies...
    local name=$1 root=$2; shift 2
    ffi_libs
    echo "== per-crate steps + link --unproved --image: $name"
    local t0=$SECONDS
    ffi_crate "$name" "$root" "$@"
    local objects=() line n r d
    for line in "${crates[@]}"; do read -r n r d <<<"$line"; objects+=("$ffi/$n.rto"); done
    objects+=("$ffi/$name.rto")
    "$RATTLE" imports "${common[@]}" --crate-name "$name" --output "$ffi/$name.imports.o" "${objects[@]}"
    # shellcheck disable=SC2086
    cc ${IMAGE_LDFLAGS:-} "$ffi/$name.imports.o" "${sqlite_link[@]}" -o "$ffi/$name.image"
    # Foreign code runs on the caller's stack; 1 MiB of room is a guaranteed minimum for SQLite.
    "$RATTLE" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name "$name" \
        --output "$out/$name" --image "$ffi/$name.image" "${objects[@]}"
    chmod +x "$out/$name"
    echo "built $out/$name ($(stat -c %s "$out/$name") bytes, $((SECONDS - t0)) s)"
}

# --------------------------------------------------------------------------- targets
libs() {
    plain check_schema "$here/schema/check/src/main.rs" core std db_schema
    run_bin "$out/check_schema"
    plain check_query "$here/query/check/src/main.rs" core std db_schema db_query
    run_bin "$out/check_query"
    plain check_runtime "$here/runtime/check/src/main.rs" core std db_runtime
    run_bin "$out/check_runtime"
    plain integration "$here/runtime/integration/src/main.rs" core std db_schema db_query db_sqlite db_runtime
    run_bin "$out/integration"
    plain check_sqlite_mem "$here/sqlite/check/src/main.rs" core std db_sqlite
    run_bin "$out/check_sqlite_mem"
}
sqlite() {
    ffi_bin check_sqlite "$here/sqlite/check/src/main.rs" core std db_sqlite
    run_bin "$out/check_sqlite"
}
notes() {
    ffi_bin notes "$here/examples/notes/src/main.rs" core std db_schema db_query db_sqlite db_runtime
    run_bin "$out/notes" both "$CASCABEL_DB_SCRATCH"
}

case $target in
    all) libs; sqlite; notes ;;
    libs) libs ;;
    sqlite) sqlite ;;
    notes) notes ;;
esac
echo "build.sh: $target done (unproved: no theorem covers these binaries)"
