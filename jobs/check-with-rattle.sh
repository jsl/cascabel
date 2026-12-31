#!/usr/bin/env bash
# Builds cascabel_jobs (pure, plain Rattle) and cascabel_jobs_worker (shell, Rust dialect)
# with the real compiler, unproved; runs every self-check; checks that each demo in broken/
# is refused with its expected error; builds the worker against the system SQLite and runs
# the suite there, work that goes on after a disk error, plus a process that ends without cleaning up while holding a claim (exit 9) and restart;
# then (unless PROVE=0) runs the verified build of the pure crate, and (with MUTATE=1) the
# planted bugs. Last, it writes jobs/status.json from what actually ran.
#
#   OUT=/some/scratch/dir jobs/check-with-rattle.sh
#
# RATTLE, RATTLE_CHECKOUT, RATTLE_LIBRARY as for ../build.sh (which builds the crates this
# needs into $OUT/crates; root files are not edited). PROVE=0 skips Bazel; otherwise a proof
# that does not run or does not succeed fails this check (scripts/test_proof_step.sh).
# The proof is always that of this repository's //jobs:cascabel_jobs, with RATTLE_CHECKOUT's
# compiler if it is built; PROOF_MODULE, which named another module, is refused. MUTATE=1 also runs scripts/mutate.py (about a minute; it
# needs its own Bazel module, see PROOF-STATUS.md). LIBSQLITE3 as for examples/board/build-sqlite.sh;
# SQLITE=0 skips the SQLite part.
set -euo pipefail
jobs=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$jobs/.." && pwd)
out=${OUT:-$root/build}
case "$out" in /tmp/*) echo "OUT must not be under /tmp" >&2; exit 2;; esac
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
lib=${RATTLE_LIBRARY:-$checkout/library}
export OUT=$out RATTLE
mkdir -p "$out/jobs"
res=$(mktemp -d "$(cd "$out/jobs" && pwd)/results.XXXXXX")
echo "results of this run: $res"

echo "== prerequisite crates (../build.sh board observe_check: std, cascabel_json, cascabel_authz, cascabel_observe, db_*)"
"$root/build.sh" board observe_check > "$res/build.log"
crates=$out/crates
LIBRARY_CRATES=core,os,access,heap,global,alloc,std

# The two crates of this library: NAME ROOT DEPS... (also listed in crates.txt).
step() {
    local name=$1 rootfile=$2; shift 2
    local front=(--lossy-casts "$name" --checks "$name") objects=() d closure
    for d in "$@"; do front+=(--interface "$crates/$d.rti" --codegen-interface "$crates/$d.rtc"); done
    "$RATTLE" interface --library-crates "$LIBRARY_CRATES" --crate-name "$name" --output "$crates/$name.rti" --codegen-output "$crates/$name.rtc" "${front[@]}" "$rootfile"
    "$RATTLE" bodies --library-crates "$LIBRARY_CRATES" --crate-name "$name" --output "$crates/$name.rtb" --export-output "$crates/$name.rtg" "${front[@]}" "$rootfile"
    closure=" $* "
    for d in core os access heap global alloc std; do objects+=("$crates/$d.rtg"); done
    for d in cascabel_json cascabel_authz cascabel_observe db_schema db_query db_runtime cascabel_jobs; do
        if [[ $closure == *" $d "* ]]; then objects+=("$crates/$d.rtg"); fi
    done
    "$RATTLE" object --library-crates "$LIBRARY_CRATES" --crate-name "$name" --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
}
echo "== crate cascabel_jobs (plain Rattle), cascabel_jobs_worker (Rust dialect)"
step cascabel_jobs "$jobs/src/lib.rt" core std
step cascabel_jobs_worker "$jobs/worker/src/lib.rs" core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime

link() {   # NAME MAIN DIRECT-DEPS...
    local name=$1 main=$2; shift 2
    local args=() c direct
    for c in core os access heap global alloc std cascabel_json cascabel_authz cascabel_observe db_schema db_query db_sqlite db_runtime cascabel_jobs cascabel_jobs_worker; do
        args+=("$c=$crates/$c.rti")
    done
    direct=$(tr ' ' ',' <<< "$*")
    "$RATTLE" build --unproved --crate-name "$name" --output "$out/$name" --library-crates "$LIBRARY_CRATES" "${args[@]}" "$name=$main,$direct"
}
echo "== binaries"
link jobs_check "$jobs/tests/self_check.rs" core std cascabel_jobs
link jobs_worker_check "$jobs/worker/tests/self_check.rs" core std cascabel_jobs cascabel_jobs_worker cascabel_json cascabel_observe db_schema db_query db_runtime db_sqlite
link jobs_example "$jobs/examples/minimal.rs" core std cascabel_jobs_worker db_schema db_query db_runtime db_sqlite

# The tenant-scoped write-capable job: also needs cascabel_scope (and the server crates below it).
link_scoped() {   # NAME MAIN DIRECT-DEPS...
    local name=$1 main=$2; shift 2
    local args=() c direct
    for c in core os access heap global alloc std cascabel_json cascabel_authz cascabel_observe db_schema db_query db_sqlite db_runtime \
        cascabel_jobs cascabel_jobs_worker cascabel_core cascabel_ws cascabel_concurrency client_expr cascabel_crypto cascabel_flash \
        cascabel_accounts cascabel_csrf shed_media_type cascabel cascabel_scope_rule cascabel_scope; do
        args+=("$c=$crates/$c.rti")
    done
    direct=$(tr ' ' ',' <<< "$*")
    "$RATTLE" build --unproved --crate-name "$name" --output "$out/$name" --library-crates "$LIBRARY_CRATES" "${args[@]}" "$name=$main,$direct"
}
link_scoped jobs_scoped_check "$jobs/worker/tests/scoped.rs" core std cascabel_jobs_worker cascabel_scope db_schema db_query db_runtime db_sqlite

echo "== self-checks"
"$out/jobs_check" | tee "$res/jobs_check.out"
"$out/jobs_worker_check" | tee "$res/jobs_worker_check.out"
"$out/jobs_example" | tee "$res/jobs_example.out"
"$out/jobs_scoped_check" | tee "$res/jobs_scoped_check.out"
"$out/jobs_example" --describe > "$res/describe.md"
"$out/jobs_example" --json > "$res/describe.json"
grep -q '| `send_invoice` | `u64` | 5 | exponential 30 s to 1 h | 1 min | by payload |' "$res/describe.md" &&
    grep -q '"cron_utc":"0 2 \* \* \*"' "$res/describe.json" || { echo "FAIL: jobs_example --describe/--json" >&2; exit 1; }
echo "jobs_example --describe and --json: as expected"

echo "== what must not compile (jobs/broken)"
refuse() {   # FILE PATTERN  (FILE is under jobs/broken, or a path under jobs/ with a slash)
    local file=$1 pattern=$2 args=() c path direct
    case "$file" in */*) path=$jobs/$file ;; *) path=$jobs/broken/$file ;; esac
    for c in core os access heap global alloc std cascabel_json cascabel_authz cascabel_observe db_schema db_query db_sqlite db_runtime cascabel_jobs cascabel_jobs_worker; do
        args+=("$c=$crates/$c.rti")
    done
    # The demo's direct crates: its `// deps:` header (default: the jobs crates and db).
    direct=$(sed -n 's|^// deps: \(.*\)$|\1|p' "$path" | head -1 | tr ' ' ',')
    if "$RATTLE" build --unproved --crate-name demo --output "$out/jobs/demo" --library-crates "$LIBRARY_CRATES" "${args[@]}" \
        "demo=$path,${direct:-core,std,cascabel_jobs,cascabel_jobs_worker,db_query,db_runtime}" > "$res/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted $path" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$res/demo.log")" = 1 ] && grep -qF "$pattern" "$res/demo.log" ||
        { echo "FAIL: $path: expected one error with: $pattern" >&2; cat "$res/demo.log" >&2; exit 1; }
    echo "jobs/${path#$jobs/}: refused ($(grep -m1 '^error' "$res/demo.log"))" | tee -a "$res/broken.out"
}
refuse drop_claim.rs "a value that can't be dropped is lost here"
refuse settle_twice.rs "this value may have been moved"
refuse forge_settled.rs '`Settled` has no visible field `id`'
refuse wrong_payload.rs 'expected `&u64`, found `&(u64, u64)`'
refuse enqueue_outside_tx.rs '`Enqueued` has no visible field `id`'
refuse forge_posted.rs '`Posted` has no visible field `parcel`'
refuse wrong_parcel.rs 'expected `&Note`, found `&Vec<u8'
# Write-capable jobs (WriteRegistry / WriteJobCx).
refuse worker/broken/readonly_job_writes.rs "this place can't be borrowed as mutable"
refuse write_handler_as_read_only.rs 'expected `fn(&(), u64, Claim) -> Settled`, found `fn(&(), u64, &mut WriteJobCx<B>, Claim) -> Settled`'
refuse write_job_stashes_cx.rs 'a lifetime may not live long enough'
refuse write_job_spawns_cx.rs 'a lifetime may not live long enough'

if [ "${SQLITE:-1}" = 1 ]; then
    echo "== real SQLite: per-crate route with --feature db_sqlite/sqlite (as examples/board/build-sqlite.sh)"
    so=${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}
    [ -f "$so" ] || { echo "missing $so (set LIBSQLITE3, or SQLITE=0)" >&2; exit 2; }
    ffi=$out/jobs/ffi
    mkdir -p "$ffi"
    sqlite_library_crates=core,os,access,global,alloc,heap,std
    common=(--library-crates "$sqlite_library_crates" --feature db_sqlite/sqlite)
    declare -A below=()
    objects=()
    while read -r name rootfile deps; do
        front=(--lossy-casts "$name"); closure=""
        [[ ",$sqlite_library_crates," == *",$name,"* ]] || front+=(--checks "$name")
        for d in $deps; do front+=(--interface "$ffi/$d.rti" --codegen-interface "$ffi/$d.rtc"); closure+=" $d ${below[$d]}"; done
        closure=$(tr ' ' '\n' <<< "$closure" | grep . | sort -u | tr '\n' ' ' || true)
        below[$name]=$closure
        "$RATTLE" interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rti" "${front[@]}" "$rootfile"
        "$RATTLE" codegen-interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtc" "${front[@]}" "$rootfile"
        "$RATTLE" bodies "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtb" --export-output "$ffi/$name.rtg" "${front[@]}" "$rootfile"
        exports=(); for d in $closure; do exports+=("$ffi/$d.rtg"); done
        "$RATTLE" object "${common[@]}" --crate-name "$name" --output "$ffi/$name.rto" "$ffi/$name.rtb" "${exports[@]}"
        objects+=("$ffi/$name.rto")
    done <<EOF
core $lib/core/src/lib.rt
os $lib/os/src/lib.rt core
access $lib/access/src/lib.rt core os
global $lib/global/src/lib.rt core
alloc $lib/alloc/src/lib.rt core global
heap $lib/heap/src/lib.rt core access os
std $lib/std/src/lib.rt core access alloc global heap os
cascabel_json $root/json/src/lib.rt core std
db_schema $root/db/schema/src/lib.rt core std
db_query $root/db/query/src/lib.rt core std db_schema
db_sqlite $root/db/sqlite/src/lib.rs core std db_schema db_query
db_runtime $root/db/runtime/src/lib.rs core std db_schema db_query
cascabel_authz $root/authz/src/lib.rt core std
cascabel_observe $root/observe/src/lib.rt core std cascabel_json cascabel_authz
cascabel_jobs $jobs/src/lib.rt core std
cascabel_jobs_worker $jobs/worker/src/lib.rs core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime
jobs_sqlite $jobs/worker/tests/sqlite.rs core std cascabel_jobs cascabel_jobs_worker cascabel_json db_schema db_query db_runtime db_sqlite
EOF
    "$RATTLE" imports "${common[@]}" --crate-name jobs_sqlite --output "$ffi/jobs_sqlite.imports.o" "${objects[@]}"
    cc "$ffi/jobs_sqlite.imports.o" "$root/db/sqlite/c/cascabel_sqlite.c" "$so" -o "$ffi/jobs_sqlite.image"
    "$RATTLE" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name jobs_sqlite \
        --output "$out/jobs_sqlite" --image "$ffi/jobs_sqlite.image" "${objects[@]}"
    chmod +x "$out/jobs_sqlite"
    mkdir "$res/sqlite"
    "$out/jobs_sqlite" suite "$res/sqlite" | tee "$res/jobs_sqlite.out"
    echo "== a file that cannot grow, on SQLite (file size limit 1 MiB, SIGXFSZ ignored)"
    (trap '' XFSZ; ulimit -f 1024; exec "$out/jobs_sqlite" full "$res/sqlite") | tee "$res/jobs_sqlite_full.out"
    echo "== real crash and restart on SQLite"
    f=$res/crash.sqlite3
    t=1700000000000
    set +e; "$out/jobs_sqlite" crash "$f" $t > "$res/crash.out" 2>&1; code=$?; set -e
    [ "$code" = 9 ] && grep -q '^enqueued 1$' "$res/crash.out" ||
        { echo "FAIL: the crash phase (exit $code)" >&2; cat "$res/crash.out" >&2; exit 1; }
    "$out/jobs_sqlite" resume "$f" $((t + 29999)) > "$res/early.out"
    grep -q '^nothing due$' "$res/early.out" && grep -q 'row id=1 state=1 attempts=1 lease_until=1700000030000 code=claimed' "$res/early.out" ||
        { echo "FAIL: a restarted process took a job under a valid lease" >&2; cat "$res/early.out" >&2; exit 1; }
    "$out/jobs_sqlite" resume "$f" $((t + 30000)) > "$res/resume.out"
    grep -q '^ran id=1 attempt=2 stored=2$' "$res/resume.out" && grep -q 'row id=1 state=2 attempts=2 lease_until=0 code=ok' "$res/resume.out" ||
        { echo "FAIL: the restarted process did not recover the job" >&2; cat "$res/resume.out" >&2; exit 1; }
    echo "ended (exit 9) while holding a claim; restart 1 ms before expiry: job left alone; at expiry: reaped and done as attempt 2" | tee "$res/crash.summary"
fi

# The proof was asked for unless PROVE=0, so without a proved result the check fails. The status
# file is still written first: it then lists every contract as open.
proof="proofs not checked (PROVE=0)"
failed=""
if [ "${PROVE:-1}" = 0 ] && [ "${MUTATE:-0}" = 1 ]; then
    failed="the planted bugs did not run: MUTATE=1 needs the proof, but PROVE=0"
fi
if [ "${PROVE:-1}" != 0 ]; then
    echo "== verified build of cascabel_jobs (Bazel)"
    bazel=$(command -v "${BAZEL:-bazel}" || true)
    override=()
    if [ -x "$checkout/build/rattle" ]; then override=(--override_module=rattle="$checkout"); fi
    if [ -n "${PROOF_MODULE:-}" ]; then
        failed="the proof did not run: PROOF_MODULE is no longer supported, because a proof in another module says nothing about this checkout"
    elif [ -z "$bazel" ]; then
        failed="the proof did not run: no Bazel at ${BAZEL:-bazel} (set BAZEL, or PROVE=0 to skip the proof)"
    elif [ ! -f "$root/MODULE.bazel" ]; then
        failed="the proof did not run: no Bazel module at $root (set PROVE=0 to skip the proof)"
    else
        # A user's or the system's bazelrc can ask for less than the proof (--output_groups=code) or for
        # nothing at all (--nobuild, a tag filter), and Bazel still exits 0. So the output group is named
        # here, and Bazel must say that this very target was built.
        "${PYTHON:-python3}" "$root/tools/evidence/sources.py" save "$res/prove.log.sources" jobs
        set +e; (cd "$root" && "$bazel" build "${override[@]}" --build --build_tag_filters= --nobuild_tests_only --run_validations --output_groups=default --show_result=1 //jobs:cascabel_jobs) > "$res/prove.log" 2>&1; code=$?; set -e
        if [ "$code" = 0 ] && ! grep -q '^Target //jobs:cascabel_jobs up-to-date' "$res/prove.log"; then
            failed="the proof did not run: Bazel exits 0 without building //jobs:cascabel_jobs (see $res/prove.log and your bazelrc files)"
        elif echo "$code" > "$res/prove.exit"; [ "$code" = 0 ]; then
            echo "bazel build //jobs:cascabel_jobs: exit 0 (proved)"
            proof="proof included"
        else
            failed="bazel build //jobs:cascabel_jobs: exit $code (see $res/prove.log)"
        fi
    fi
    if [ "${MUTATE:-0}" = 1 ] && [ -z "$failed" ]; then
        OUT_JSON=$res/mutants.json python3 "$jobs/scripts/mutate.py" | tee "$res/mutate.out"
    fi
fi

[ ! -f "$res/prove.log.sources" ] || "${PYTHON:-python3}" "$root/tools/evidence/sources.py" check "$res/prove.log.sources" || { echo "FAIL: a source changed since the proof, so status.json is not written" >&2; exit 1; }
python3 "$jobs/scripts/status.py" "$jobs" "$res" > "$res/status.json"
cat "$res/status.json" > "$jobs/status.json"
echo "wrote jobs/status.json"
if [ -n "$failed" ]; then echo "jobs check: FAIL: $failed" >&2; exit 1; fi
echo "jobs check: all passed, $proof"
