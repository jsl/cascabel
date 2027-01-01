#!/usr/bin/env bash
# Everything for mfa/: the unproved build with the real compiler, the self-checks (RFC vectors,
# the state machine, the shell suite on memory, the examples), the must-not-compile demos, the
# verified build (through the root verify.sh), the planted bugs, and the contract tools (all
# through tools/agent/check, which writes status.json); then, unless SQLITE=0, the shell suite,
# the end-to-end example and the concurrent code submissions (tests/web_sqlite.rs) on real
# SQLite (the per-crate route with --feature db_sqlite/sqlite, as accounts/check-with-rattle.sh
# does). mfa_web_check binds 127.0.0.1:$MFA_WEB_PORT (default 4818) for its socket checks.
#
#   mfa/check-with-rattle.sh            everything (Markdown report)
#   FAST=1 mfa/check-with-rattle.sh     unproved build, self-checks and demos only
#   SQLITE=0 ...                        skip the real-SQLite part
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... ...    where builds and logs go (never /tmp)
#   LIBSQLITE3=/path/libsqlite3.so.0    the system SQLite (default: Debian's path)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out=${CASCABEL_AGENT_OUT:-$root/build/agent}
case "$out" in /tmp/*) echo "CASCABEL_AGENT_OUT must not be under /tmp" >&2; exit 2;; esac
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
RATTLE=${RATTLE:-$checkout/build/rattle}
lib=${RATTLE_LIBRARY:-$checkout/library}

status=0
if [ "${FAST:-0}" = 1 ]; then
    "$root/tools/agent/check" "$here" --fast --md "$@" || status=$?
else
    "$root/tools/agent/check" "$here" --planted --write-status --md "$@" || status=$?
fi

# USAGE.md shows examples/minimal.rs exactly (the ```rust block after "## A complete example").
mkdir -p "$out"
awk '/^## A complete example/{f=1} f&&/^```rust$/{p=1; next} p&&/^```$/{exit} p' "$here/USAGE.md" > "$out/mfa-usage-from-md.rs"
if cmp -s "$out/mfa-usage-from-md.rs" "$here/examples/minimal.rs"; then
    echo "USAGE.md: the example is examples/minimal.rs, byte for byte"
else
    echo "FAIL: USAGE.md's example differs from examples/minimal.rs" >&2; status=1
fi

if [ "${SQLITE:-1}" = 1 ]; then
    echo
    echo "== real SQLite: mfa_sqlite (the shell suite), mfa_example_sqlite (the end-to-end example), mfa_web_sqlite (two simultaneous code submissions through the gated router)"
    so=${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}
    [ -f "$so" ] || { echo "missing $so (set LIBSQLITE3, or SQLITE=0)" >&2; exit 2; }
    ffi=$out/mfa-sqlite
    mkdir -p "$ffi"
    library_crates=core,os,access,global,alloc,heap,std
    common=(--library-crates "$library_crates" --feature db_sqlite/sqlite)
    declare -A below=()
    declare -A object=()
    order=()
    while read -r name rootfile deps; do
        # Match build --unproved while reading source, before the final link.
        front=(--lossy-casts "$name"); closure=""
        [[ ",$library_crates," == *",$name,"* ]] || front+=(--checks "$name")
        for d in $deps; do front+=(--interface "$ffi/$d.rti" --codegen-interface "$ffi/$d.rtc"); closure+=" $d ${below[$d]}"; done
        closure=$(tr ' ' '\n' <<< "$closure" | grep . | sort -u | tr '\n' ' ' || true)
        below[$name]=$closure
        "$RATTLE" interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rti" "${front[@]}" "$rootfile"
        "$RATTLE" codegen-interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtc" "${front[@]}" "$rootfile"
        "$RATTLE" bodies "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtb" --export-output "$ffi/$name.rtg" "${front[@]}" "$rootfile"
        exports=(); for d in $closure; do exports+=("$ffi/$d.rtg"); done
        "$RATTLE" object "${common[@]}" --crate-name "$name" --output "$ffi/$name.rto" "$ffi/$name.rtb" "${exports[@]}"
        object[$name]=$ffi/$name.rto
        order+=("$name")
    done <<LIST
core $lib/core/src/lib.rt
os $lib/os/src/lib.rt core
access $lib/access/src/lib.rt core os
global $lib/global/src/lib.rt core
alloc $lib/alloc/src/lib.rt core global
heap $lib/heap/src/lib.rt core access os
std $lib/std/src/lib.rt core access alloc global heap os
cascabel_json $root/json/src/lib.rt core std
cascabel_authz $root/authz/src/lib.rt core std
cascabel_crypto $root/crypto/src/lib.rt core std
db_schema $root/db/schema/src/lib.rt core std
db_query $root/db/query/src/lib.rt core std db_schema
db_sqlite $root/db/sqlite/src/lib.rs core std db_schema db_query
db_runtime $root/db/runtime/src/lib.rs core std db_schema db_query
cascabel_observe $root/observe/src/lib.rt core std cascabel_json cascabel_authz
cascabel_ratelimit $root/ratelimit/src/lib.rt core std
cascabel_ws $root/ws/src/lib.rt core std
cascabel_accounts $root/accounts/src/lib.rt core std cascabel_crypto
cascabel_mfa $here/src/lib.rt core std cascabel_crypto cascabel_ws cascabel_accounts
cascabel_mfa_shell $here/shell/src/lib.rs core std cascabel_accounts cascabel_crypto cascabel_ratelimit cascabel_observe db_schema db_query db_runtime cascabel_mfa
cascabel_core $root/core/src/lib.rt core std
cascabel_concurrency $root/concurrency/src/lib.rt core std
client_expr $root/client/expr/src/lib.rt core std cascabel_core
cascabel_flash $root/flash/src/lib.rt core std cascabel_core cascabel_crypto
cascabel_csrf $root/server/csrf/src/lib.rt core std cascabel_core cascabel_crypto
shed_media_type $root/media_type/src/lib.rt core std
cascabel $root/server/src/lib.rs core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type
cascabel_jobs $root/jobs/src/lib.rt core std
cascabel_jobs_worker $root/jobs/worker/src/lib.rs core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime
cascabel_mail $root/mail/src/lib.rt core std cascabel_core
cascabel_mailer $root/mail/mailer/src/lib.rs core std cascabel_json cascabel_mail cascabel_observe
cascabel_mail_queue $root/mail/queue/src/lib.rs core std cascabel_mail cascabel_mailer cascabel_jobs cascabel_jobs_worker
cascabel_accounts_shell $root/accounts/shell/src/lib.rs core std cascabel_accounts cascabel_crypto cascabel_authz cascabel_ratelimit cascabel_observe cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime
cascabel_accounts_web $root/accounts/web/src/lib.rs core std cascabel cascabel_accounts cascabel_accounts_shell db_query db_runtime
cascabel_mfa_web $here/web/src/lib.rs core std cascabel cascabel_mfa
mfa_web_sqlite $here/tests/web_sqlite.rs core std cascabel cascabel_accounts cascabel_accounts_shell cascabel_accounts_web cascabel_crypto cascabel_mailer cascabel_mail_queue cascabel_jobs_worker db_schema db_query db_runtime db_sqlite cascabel_mfa cascabel_mfa_shell cascabel_mfa_web
mfa_sqlite $here/tests/shell_sqlite.rs core std cascabel_accounts cascabel_crypto cascabel_mfa cascabel_mfa_shell db_schema db_query db_runtime db_sqlite
mfa_example_sqlite $here/examples/end_to_end_sqlite.rs core std cascabel_accounts cascabel_crypto cascabel_mfa cascabel_mfa_shell db_schema db_query db_runtime db_sqlite
LIST
    link() {   # a binary and the crates below it
        local bin=$1 objects=() n
        for n in "${order[@]}"; do
            if [ "$n" = "$bin" ] || [[ " ${below[$bin]} " == *" $n "* ]]; then objects+=("${object[$n]}"); fi
        done
        "$RATTLE" imports "${common[@]}" --crate-name "$bin" --output "$ffi/$bin.imports.o" "${objects[@]}"
        cc "$ffi/$bin.imports.o" "$root/db/sqlite/c/cascabel_sqlite.c" "$so" -o "$ffi/$bin.image"
        "$RATTLE" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name "$bin" \
            --output "$out/$bin" --image "$ffi/$bin.image" "${objects[@]}"
        chmod +x "$out/$bin"
    }
    link mfa_sqlite
    link mfa_example_sqlite
    link mfa_web_sqlite
    mkdir -p "$ffi/db"
    "$out/mfa_sqlite" "$ffi/db" | tee "$ffi/mfa_sqlite.out" | tail -3 || status=1
    grep -q ', 0 failed$' "$ffi/mfa_sqlite.out" || status=1
    "$out/mfa_example_sqlite" "$ffi/db/example.sqlite3" > "$ffi/mfa_example_sqlite.out" || status=1
    tail -1 "$ffi/mfa_example_sqlite.out"
    grep -q '^mfa example: enrol, confirm, sign-in, replay refused, recovery, disable$' "$ffi/mfa_example_sqlite.out" || status=1
    "$out/mfa_web_sqlite" "$ffi/db" | tee "$ffi/mfa_web_sqlite.out" | tail -3 || status=1
    grep -q ', 0 failed$' "$ffi/mfa_web_sqlite.out" || status=1
fi
exit $status
