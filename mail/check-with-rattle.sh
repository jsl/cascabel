#!/usr/bin/env bash
# Everything cascabel_mail claims, checked with the real compiler, and status.json written
# from the results.
#
#   OUT=/some/scratch/dir ./mail/check-with-rattle.sh
#
#   1. Unproved builds (types and linearity only) of the self-check, run: 68k checks against
#      an SMTP sink in memory and over a loopback socket on a free port in 4950..5249.
#      Then the in-memory test sink (tests/test_sink_check.rs) through send_job and jobs.
#   2. The examples (examples/invite.rs, examples/test_sink.rs) built and run; USAGE.md must
#      quote each exactly.
#   3. broken/*.rs: each must be refused with its expected error.
#   4. The verified build `bazel build //mail:cascabel_mail` in a lane module (LANE), and
#      scripts/mutate.py (planted bugs; MUTANTS=0 skips it). PROOF=0 skips both, and then
#      status.json lists nothing as proved.
#
# RATTLE           compiler (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle)
# RATTLE_LIBRARY   its library folder
# LANE             a Bazel module with this repository's authz/, core/, json/, mail/ and observe/ linked in and
#                  the shared .bazelrc (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-mail/module;
#                  see ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/PROVING.md)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)   # -P: also when it is started through the link in the module
root=$(cd "$here/.." && pwd)
: "${RATTLE:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}"
: "${RATTLE_LIBRARY:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}"
: "${OUT:?set OUT to a scratch directory (never inside the Rattle checkout)}"
: "${LANE:=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-mail/module}"
: "${BAZEL:=$(command -v bazel || true)}"; export BAZEL
proof_asked=${PROOF:-}
PROOF=${PROOF:-1}
mutants_asked=${MUTANTS:-}
MUTANTS=${MUTANTS:-1}
lib=$RATTLE_LIBRARY
mkdir -p "$OUT"

crates=(
    core="$lib/core/src/lib.rt"
    os="$lib/os/src/lib.rt,core"
    access="$lib/access/src/lib.rt,core,os"
    heap="$lib/heap/src/lib.rt,core,access,os"
    global="$lib/global/src/lib.rt,core"
    alloc="$lib/alloc/src/lib.rt,core,global"
    std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
    cascabel_core="$root/core/src/lib.rt,core,std"
    cascabel_json="$root/json/src/lib.rt,core,std"
    cascabel_authz="$root/authz/src/lib.rt,core,std"
    cascabel_observe="$root/observe/src/lib.rt,core,std,cascabel_json,cascabel_authz"
    cascabel_mail="$here/src/lib.rt,core,std,cascabel_core"
    cascabel_mailer="$here/mailer/src/lib.rs,core,std,cascabel_json,cascabel_mail,cascabel_observe"
    db_schema="$root/db/schema/src/lib.rt,core,std"
    db_query="$root/db/query/src/lib.rt,core,std,db_schema"
    db_sqlite="$root/db/sqlite/src/lib.rs,core,std,db_schema,db_query"
    db_runtime="$root/db/runtime/src/lib.rs,core,std,db_schema,db_query"
    cascabel_jobs="$root/jobs/src/lib.rt,core,std"
    cascabel_jobs_worker="$root/jobs/worker/src/lib.rs,core,std,cascabel_jobs,cascabel_json,cascabel_observe,db_schema,db_query,db_runtime"
    cascabel_mail_queue="$here/queue/src/lib.rs,core,std,cascabel_mail,cascabel_mailer,cascabel_jobs,cascabel_jobs_worker"
)

# build NAME ROOT,DEPS: links a binary over the crates above.
build() {
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$OUT/$1" \
        --library-crates core,os,access,heap,global,alloc,std "${crates[@]}" "$1=$2"
}

echo "== 1. self-check (unproved build)"
build mail_check "$here/tests/self_check.rs,core,std,cascabel_core,cascabel_json,cascabel_mail,cascabel_mailer"
"$OUT/mail_check" | tee "$OUT/mail_check.log" | tail -3

echo "== 1b. the outbox through jobs, and the logging seam (unproved build)"
build mail_queue_check "$here/tests/queue_check.rs,core,std,cascabel_mail,cascabel_mailer,cascabel_mail_queue,cascabel_jobs,cascabel_jobs_worker,cascabel_observe,db_schema,db_query,db_runtime,db_sqlite"
"$OUT/mail_queue_check" | tee "$OUT/mail_queue_check.log" | tail -2

echo "== 1c. the in-memory test sink, through send_job and the jobs worker (unproved build)"
build mail_test_sink_check "$here/tests/test_sink_check.rs,core,std,cascabel_core,cascabel_mail,cascabel_mailer,cascabel_mail_queue,cascabel_jobs,cascabel_jobs_worker,db_schema,db_query,db_runtime,db_sqlite"
"$OUT/mail_test_sink_check" | tee "$OUT/mail_test_sink_check.log" | tail -2

echo "== 2. example and USAGE.md"
build invite "$here/examples/invite.rs,core,std,cascabel_mail,cascabel_mailer"
"$OUT/invite" > "$OUT/invite.log"
grep -q '^| `team_invite` | Invites a person to join a team. |' "$OUT/invite.log"
grep -q '^Subject: =?UTF-8?B?Sm9pbiBDYWbDqSBjcmV3?=$' "$OUT/invite.log"
sed -n '/^\/\/ usage:begin$/,/^\/\/ usage:end$/p' "$here/examples/invite.rs" | sed '1d;$d' > "$OUT/usage.example"
awk '/^```rust$/{on=1; next} /^```$/{if(on){exit}} on' "$here/USAGE.md" > "$OUT/usage.quoted"
if ! cmp -s "$OUT/usage.example" "$OUT/usage.quoted"; then
    echo "FAIL: USAGE.md's example is not examples/invite.rs" >&2
    diff "$OUT/usage.example" "$OUT/usage.quoted" >&2 || true
    exit 1
fi
echo "examples/invite.rs runs; USAGE.md quotes it exactly"
build test_sink "$here/examples/test_sink.rs,core,std,cascabel_mail,cascabel_mailer"
"$OUT/test_sink" > "$OUT/test_sink.log"
grep -q '^1 sent, 2 attempts$' "$OUT/test_sink.log"
sed -n '/^\/\/ usage:begin$/,/^\/\/ usage:end$/p' "$here/examples/test_sink.rs" | sed '1d;$d' > "$OUT/usage-sink.example"
awk '/^<!-- example: examples\/test_sink.rs -->$/{m=1; next} m && /^```rust$/{on=1; next} on && /^```$/{exit} on' "$here/USAGE.md" > "$OUT/usage-sink.quoted"
if ! cmp -s "$OUT/usage-sink.example" "$OUT/usage-sink.quoted"; then
    echo "FAIL: USAGE.md's test-sink example is not examples/test_sink.rs" >&2
    diff "$OUT/usage-sink.example" "$OUT/usage-sink.quoted" >&2 || true
    exit 1
fi
echo "examples/test_sink.rs runs; USAGE.md quotes it exactly"

echo "== 3. what must not compile (broken/)"
refused=0
refuse() {
    local file=$1 pattern=$2 deps=${3:-cascabel_core,cascabel_mail}
    if build demo "$here/broken/$file,core,std,$deps" > "$OUT/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$file" >&2; exit 1
    fi
    grep -q -- "$pattern" "$OUT/demo.log" ||
        { echo "FAIL: broken/$file: expected an error with: $pattern" >&2; cat "$OUT/demo.log" >&2; exit 1; }
    echo "broken/$file: refused ($(grep -m1 '^error' "$OUT/demo.log"))"
    refused=$((refused + 1))
}
refuse forge_text.rs '`Text` has no visible field `bytes`'
refuse subject_from_str.rs 'expected `Text`, found `&str`'
refuse raw_html_body.rs 'expected `Html`, found `Vec<u8'
refuse forge_body.rs '`Body` has no visible field'
refuse raw_header_bytes.rs '`Folded` has no method `push_clean`'
refuse relay_with_credentials.rs "this doesn't match how a struct or a variant is declared"
refuse log_address.rs "a value is dropped while it is borrowed" cascabel_mail,cascabel_mailer
refuse forge_reply_code.rs '`ReplyCode` has no visible field `code`' cascabel_mail,cascabel_mailer
refuse forge_captured.rs '`Captured` has no visible field `sender`' cascabel_mail,cascabel_mailer
refuse forge_mem_transport.rs '`MemTransport` has no visible field `sink`' cascabel_mail,cascabel_mailer
refuse sink_without_mailer.rs '`MemSink` has no method `connect`' cascabel_mail,cascabel_mailer

proof=not-run; mailer=not-run
mutants_json='null'
if [ "$PROOF" = 1 ] && { [ -n "$proof_asked" ] || [ -f "$LANE/MODULE.bazel" ]; }; then
    echo "== 4. verified build (bazel build //mail:cascabel_mail in $LANE)"
    # proved-build.sh owns proof.log, proof-mailer.log and their .sources under their .lock files.
    code=0; "$root/tools/evidence/proved-build.sh" "$LANE" "$OUT/proof.log" //mail:cascabel_mail || code=$?
    [ $code != 2 ] || { echo "FAIL: no proof ran, so status.json is not written" >&2; exit 1; }
    if [ $code = 0 ]; then
        proof=proved
        echo "bazel build //mail:cascabel_mail: exit 0"
    else
        proof=failed
        echo "bazel build //mail:cascabel_mail: FAILED (see $OUT/proof.log)"
        [ ! -f "$OUT/proof.log" ] || grep -E '^error' "$OUT/proof.log" | head -20 || true
    fi
    mcode=0; "$root/tools/evidence/proved-build.sh" "$LANE" "$OUT/proof-mailer.log" //mail/mailer:cascabel_mailer || mcode=$?
    [ $mcode != 2 ] || { echo "FAIL: no proof ran, so status.json is not written" >&2; exit 1; }
    if [ $mcode = 0 ]; then mailer=proved; else mailer=failed; fi
    if [ "$MUTANTS" = 1 ] && [ $proof = proved ]; then
        python3 "$here/scripts/mutate.py" | tee "$OUT/mutate.log"
        mutants_json=$(grep '^MUTANTS ' "$OUT/mutate.log" | sed 's/^MUTANTS //')
    fi
fi

echo "== status.json"
for log in $([ $proof != proved ] || echo proof.log) $([ $mailer != proved ] || echo proof-mailer.log); do
    "${PYTHON:-python3}" "$root/tools/evidence/sources.py" check "$OUT/$log.sources" || { echo "FAIL: a source changed since the proof, so status.json is not written" >&2; exit 1; }
done
python3 - "$here" "$OUT" "$proof" "$refused" "$mutants_json" "$mailer" <<'PY'
import json, re, sys, os, glob
here, out, proof, refused, mutants = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), json.loads(sys.argv[5])
mailer = sys.argv[6]
# Every contract in src/: functions with requires/ensures, and ghost invariants of types.
contracts = []
for path in sorted(glob.glob(os.path.join(here, "src", "*.rt"))):
    mod = os.path.basename(path)[:-3]
    lines = open(path).read().split("\n")
    impl, struct = None, None
    for i, line in enumerate(lines):
        mi = re.match(r"^impl(?:<[^>]*>)?\s+(\w+)", line)
        if mi:
            impl = mi.group(1)
        ms = re.match(r"^pub\s+struct\s+(\w+)", line)
        if ms:
            struct = ms.group(1)
        if line == "}":
            impl, struct = None, None
        mg = re.match(r"^\s+ghost\s+(\w+)\s*:", line)
        if mg and struct:
            contracts.append(f"{mod}::{struct} (ghost {mg.group(1)})")
        mf = re.match(r"^\s*(?:pub(?:\(crate\))?\s+)?fn\s+(\w+)", line)
        if mf:
            block, j = [], i
            while j < len(lines) and j <= i + 12:
                block.append(lines[j])
                if lines[j].rstrip().endswith("{"):
                    break
                j += 1
            clause = any(re.match(r"^\s+(requires|ensures)\b", l) for l in block[1:])
            owner = impl + "::" if impl and line.startswith("    ") else ""
            if clause:
                contracts.append(f"{mod}::{owner}{mf.group(1)}")
totals = sum(open(p).read().count("#[total]") for p in glob.glob(os.path.join(here, "src", "*.rt")))
contracts.append(f"every #[total] function ({totals}): no panic, no overflow, every index in bounds, ends")
log = open(os.path.join(out, "proof.log")).read() if os.path.exists(os.path.join(out, "proof.log")) else ""
failing = sorted(set(re.findall(r"^error: `([^`]+)` has goals", log, re.M)))
if proof == "proved":
    proved, open_ = contracts, []
elif proof == "failed":
    bad = [f.replace("-impl-", "::").replace("-", "::") for f in failing]
    open_ = [c for c in contracts if any(c.startswith(b) for b in bad)] or failing
    proved = []
else:
    proved, open_ = [], ["verified build not run (PROOF=0 or no LANE)"]
check_log = open(os.path.join(out, "mail_check.log")).read()
sections = json.loads(re.search(r"^STATUS-TESTED (\{.*\})$", check_log, re.M).group(1))
m = re.search(r"^mail self-check: (\d+) passed, (\d+) failed$", check_log, re.M)
build = open(os.path.join(here, "BUILD.bazel")).read()
axioms = re.findall(r'"(Prim\.Axiom\.[^"]+)"', build)
unproved = re.findall(r"unproved\s*=\s*\[([^\]]*)\]", build)
holes = [p for p in glob.glob(os.path.join(here, "proofs", "*.antt")) + glob.glob(os.path.join(here, "specs", "*.antt"))
         if re.search(r"\bpostulate\b|\baxiom\b|\bsorry\b|\{!", open(p).read())]
ml = os.path.join(out, "proof-mailer.log")
shell = {"crate": "cascabel_mailer", "dialect": "Rust", "proved": False, "verified_build": "not-run"}
if mailer != "not-run":
    t = open(ml).read() if os.path.exists(ml) else ""
    if mailer == "proved":
        shell.update(proved=True, verified_build="proved")
    else:
        own = re.findall(r"Checking the (\w+) of //mail/mailer:cascabel_mailer failed", t)
        deps = sorted(set(re.findall(r"Checking the \w+ of (//(?!mail/mailer)[^ ]+) failed", t)))
        shell["verified_build"] = "failed" if own else "blocked"
        shell["own_steps_failed"] = own
        shell["blocked_by"] = deps
tested = {
    "self_check_passed": int(m.group(1)), "self_check_failed": int(m.group(2)),
    "sections": sections, "broken_refused": refused,
    "planted_bugs": {"planted": mutants.get("planted", 0), "refused": mutants.get("refused", 0)} if mutants is not None else "none run",
}
status = {
    "crate": "cascabel_mail",
    "verified_build": proof,
    "proved": proved,
    "open": open_,
    "tested": tested,
    "axioms": axioms + [os.path.relpath(h, here) + " (hole)" for h in holes],
    "unproved_modules": [u.strip().strip('"') for u in unproved if u.strip()],
    "shell": shell,
}
open(os.path.join(here, "status.json"), "w").write(json.dumps(status, indent=2) + "\n")
planted_str = f"{mutants.get('refused', 0)}/{mutants.get('planted', 0)} planted bugs refused" if mutants is not None else "planted bugs: none run"
print(f"status.json: {proof}; {len(proved)} contracts proved, {len(open_)} open; "
      f"{status['tested']['self_check_passed']} checks; {refused} refused demos; {planted_str}")
PY
[ "$mutants_asked" != 1 ] || [ $proof = proved ] || { echo "FAIL: MUTANTS=1 needs the verified build" >&2; exit 1; }
[ $proof != failed ] || { echo "FAIL: the verified build of cascabel_mail" >&2; exit 1; }
[ $mailer != failed ] || { echo "FAIL: the verified build of cascabel_mailer" >&2; exit 1; }
echo "mail check: all passed (verified build: $proof)"
