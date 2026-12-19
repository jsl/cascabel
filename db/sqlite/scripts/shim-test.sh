#!/usr/bin/env bash
# Adversarial test of c/cascabel_sqlite.c (the trusted C side of every SQLite axiom): forged,
# stale and wrong-kind handle ids, double finalize and close, column reads off a row or out of
# range, a close with live statements, and eight threads hammering one connection while they
# race to finalize and close it. Built against the vendored amalgamation with the same defines
# as //db/sqlite:sqlite3_c, and run twice: under AddressSanitizer + UndefinedBehaviorSanitizer
# (with leak checking), and under ThreadSanitizer. Not a Rattle build and not a proof: it is
# evidence for the review of the C side (docs/sqlite-verification.md).
#
#   scripts/shim-test.sh [SCRATCH]     SCRATCH defaults to ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite/shim
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite/shim}
amalgamation=$here/vendor/sqlite3.c
[ -f "$amalgamation" ] || { echo "shim-test: missing $amalgamation (run scripts/fetch-sqlite.sh)" >&2; exit 2; }
mkdir -p "$scratch"
defines=(-DSQLITE_THREADSAFE=2 -DSQLITE_DQS=0 -DSQLITE_OMIT_SHARED_CACHE -DSQLITE_OMIT_LOAD_EXTENSION
    -DSQLITE_DEFAULT_FOREIGN_KEYS=1)
for san in address,undefined thread; do
    tag=${san%%,*}
    out=$scratch/$tag
    rm -rf "$out"
    mkdir -p "$out/run"
    flags=(-O1 -g -fno-omit-frame-pointer "-fsanitize=$san")
    [ "$tag" = address ] && flags+=(-fno-sanitize-recover=undefined)
    cc "${flags[@]}" "${defines[@]}" -c "$amalgamation" -o "$out/sqlite3.o"
    cc "${flags[@]}" -Wall -Wextra -Werror -DCASCABEL_SQLITE_HEADER -I"$here/vendor" \
        -c "$here/c/cascabel_sqlite.c" -o "$out/cascabel_sqlite.o"
    cc "${flags[@]}" -Wall -Wextra -Werror -c "$here/c/shim_test.c" -o "$out/shim_test.o"
    cc "${flags[@]}" "$out/shim_test.o" "$out/cascabel_sqlite.o" "$out/sqlite3.o" -lpthread -lm -o "$out/shim_test"
    echo "== shim_test under -fsanitize=$san"
    # ThreadSanitizer refuses the address layout of current kernels' high ASLR entropy
    # ("unexpected memory mapping"), so it runs with randomization off.
    run=("$out/shim_test")
    [ "$tag" = thread ] && run=(setarch "$(uname -m)" -R "$out/shim_test")
    ASAN_OPTIONS=detect_leaks=1:abort_on_error=1 TSAN_OPTIONS=halt_on_error=1 \
        "${run[@]}" "$out/run"
done
