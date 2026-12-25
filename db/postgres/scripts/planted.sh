#!/usr/bin/env bash
# Planted bugs, refused by the SELF-CHECK (tested, not proved): applies each mutation of
# planted-selfcheck.json to a copy of db/postgres, builds pg_check from the copy, and requires
# it to FAIL. Mutations marked "live" need the CASCABEL_PG_* variables (and are skipped, and
# counted as skipped, without them). Mutations with "binary": "pg_tls_check" are built by
# scripts/build-tls.sh against an existing TLS build (PG_TLS_BASE, an OUT of build-tls.sh) and
# run with the test PKI in PG_TLS_PKI (tls/scripts/make-certs.sh); skipped without both.
#
# A refusal counts only when the check caught the mutation:
# - first the UNMUTATED copy is built and checked the same way (offline; live when a live
#   mutation will run; TLS when a TLS mutation will run). If that baseline does not build or
#   does not pass, nothing is counted and the script exits 2: a broken toolchain or server must
#   never read as "refused";
# - a mutation that does not build is INVALID (exit 2): a planted bug for the self-check must
#   compile, or it says nothing about the self-check;
# - a mutation counts as refused only if the check ends with its own failure status (1) and prints
#   the `FAIL` line that the mutation names in "refused_by" (a part of that line that the baseline
#   does not print). Any other failure is an ERROR (exit 2): another FAIL line, for example of a
#   time limit on a busy machine, a crash, a refused server, a run that does not end.
#   So "refused_by" must include what the check saw, where a slow or missing server would print the
#   same check with another outcome.
# - every build starts with an empty output folder and must leave a program there, so the check never
#   runs an older one. A mutation whose program equals the baseline's cannot count as refused.
# All FAIL lines of every mutation go to OUT/planted-results.json.
# Works in a new folder OUT/planted.XXXXXX, removed at the end; writes nothing else in OUT.
# Prints one line per mutation and a summary `planted: R refused, A accepted, S skipped`;
# exits 1 if any mutation was accepted, 2 on a baseline failure, an invalid mutation or an error.
# scripts/planted-selftest.sh checks these rules.
#
#   db/postgres/scripts/planted.sh [OUT]     (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/planted)
#   PLANTED_FILE=list.json ...               another mutation list (planted-selftest.sh)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/planted}}
case "$out" in /tmp/*) echo "planted: refusing /tmp (RAM-backed)" >&2; exit 2 ;; esac
mkdir -p "$out"; out=$(cd "$out" && pwd)
work=$(mktemp -d "$out/planted.XXXXXX"); trap 'rm -rf "$work"' EXIT
live=0
[ -n "${CASCABEL_PG_HOST:-}" ] && [ -n "${CASCABEL_PG_PASSWORD:-}" ] && live=1
python3 - "$here" "$work" "$live" "$out/planted-results.json" <<'PY'
import hashlib, json, os, shutil, subprocess, sys
here, out, live, results_file = sys.argv[1], sys.argv[2], sys.argv[3] == "1", sys.argv[4]
tls_base, tls_pki = os.environ.get("PG_TLS_BASE", ""), os.environ.get("PG_TLS_PKI", "")
muts = json.load(open(os.environ.get("PLANTED_FILE") or os.path.join(here, "planted-selfcheck.json")))

def skip_reason(m):
    if m.get("live") and not live:
        return "SKIPPED (needs a server)"
    if m.get("binary") == "pg_tls_check" and not (tls_base and tls_pki):
        return "SKIPPED (needs PG_TLS_BASE and PG_TLS_PKI)"
    return None

def fresh_copy():
    copy = os.path.join(out, "src-copy")
    shutil.rmtree(copy, ignore_errors=True)
    for d in ("src", "shell", "tests", "examples", "specs"):
        shutil.copytree(os.path.join(here, d), os.path.join(copy, d))
    return copy

def program(tls):
    return os.path.join(out, "tls", "pg_tls_check") if tls else os.path.join(out, "bin", "pg_check")

def digest(tls):
    return hashlib.sha256(open(program(tls), "rb").read()).hexdigest()

def build(copy, tls):
    shutil.rmtree(os.path.dirname(program(tls)), ignore_errors=True)   # inside our own folder
    r = compile_copy(copy, tls)
    if r.returncode == 0 and not os.path.isfile(program(tls)):
        return subprocess.CompletedProcess(r.args, 1, r.stdout, "the build made no " + os.path.basename(program(tls)))
    return r

def compile_copy(copy, tls):
    if tls:
        env = dict(os.environ, PG_DIR=copy, TLS_BASE=tls_base, OUT=os.path.join(out, "tls"))
        return subprocess.run([os.path.join(here, "scripts/build-tls.sh")], env=env, capture_output=True, text=True)
    env = dict(os.environ, PG_DIR=copy, ONLY="pg_check")
    return subprocess.run([os.path.join(here, "scripts/build-unproved.sh"), os.path.join(out, "bin")], env=env, capture_output=True, text=True)

def check(tls, is_live):
    if tls:
        args = [program(tls), tls_pki]
    else:
        args = [program(tls)] + ([] if is_live else ["--offline"])
    try:
        return subprocess.run(args, capture_output=True, text=True, errors="replace", timeout=900)
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess(args, -1, "", "still running after 900 s")

def fails(r):
    return [l for l in r.stdout.splitlines() if l.startswith("FAIL")]

def tail(r):
    return " | ".join((r.stdout + r.stderr).strip().splitlines()[-3:])[:300]

# Baselines: the unmutated copy must build and pass every check a mutation will be judged by.
kinds = sorted({(m.get("binary") == "pg_tls_check", bool(m.get("live"))) for m in muts if skip_reason(m) is None})
def write_results():
    json.dump(results, open(results_file + ".new", "w"), indent=1, ensure_ascii=False)
    os.replace(results_file + ".new", results_file)

results = []
write_results()  # so that the file never holds an earlier run
baseline_lines = {}
baseline_digest = {}
for tls, is_live in kinds:
    label = ("pg_tls_check" if tls else "pg_check") + (" live" if is_live else "")
    b = build(fresh_copy(), tls)
    if b.returncode != 0:
        print(f"ERROR baseline ({label}): the unmutated copy does not build (exit {b.returncode}): {tail(b)}")
        print("planted: nothing counted (the baseline does not build)"); sys.exit(2)
    r = check(tls, is_live)
    if r.returncode != 0:
        print(f"ERROR baseline ({label}): the unmutated copy's check fails (exit {r.returncode}): {tail(r)}")
        print("planted: nothing counted (the baseline check fails)"); sys.exit(2)
    baseline_lines[(tls, is_live)] = r.stdout
    baseline_digest[tls] = digest(tls)
    print(f"baseline ({label}): builds and passes")

def verdict(m, result, detail, r=None):
    results.append({"name": m["name"], "refused_by": m.get("refused_by"), "result": result,
                    "exit": r.returncode if r else None, "program_sha256": digest(m.get("binary") == "pg_tls_check") if r else None,
                    "fail_lines": fails(r) if r else []})
    print(f"{result} {m['name']}" + (f"  ({detail})" if detail else ""))

refused = accepted = skipped = errors = 0
for m in muts:
    tls = m.get("binary") == "pg_tls_check"
    why = skip_reason(m)
    if why:
        verdict(m, why, ""); skipped += 1; continue
    copy = fresh_copy()
    path = os.path.join(copy, m["file"])
    text = open(path).read()
    if text.count(m["old"]) != 1:
        print(f"ERROR {m['name']}: 'old' occurs {text.count(m['old'])} times in {m['file']}"); sys.exit(2)
    open(path, "w").write(text.replace(m["old"], m["new"]))
    b = build(copy, tls)
    if b.returncode != 0:
        verdict(m, "INVALID (does not build; the baseline did)", tail(b)); errors += 1; continue
    is_live = bool(m.get("live"))
    r = check(tls, is_live)
    lines, want = fails(r), m.get("refused_by")
    named = next((l for l in lines if want and want in l), None)
    if lines and lines[0].startswith("FAIL pg_check refuses this server"):
        # The check did not run, so it says nothing about the planted bug.
        verdict(m, "ERROR", lines[0][:200], r); errors += 1
    elif r.returncode == 0 and not lines:
        verdict(m, "ACCEPTED", "", r); accepted += 1
    elif not want:
        verdict(m, "ERROR", "the list does not name the check that must fail (refused_by)", r); errors += 1
    elif digest(tls) == baseline_digest[tls]:
        verdict(m, "ERROR", "the program is the same as without the mutation", r); errors += 1
    elif want in baseline_lines[(tls, is_live)]:
        verdict(m, "ERROR", "the baseline prints the text of refused_by too", r); errors += 1
    elif r.returncode == 1 and named:
        verdict(m, "REFUSED", named, r); refused += 1
    else:
        verdict(m, "ERROR", f"exit {r.returncode}, without \"{want}\" but with {lines[:3] or tail(r)}", r); errors += 1
write_results()
print(f"planted: {refused} refused, {accepted} accepted, {skipped} skipped" + (f", {errors} errors" if errors else ""))
sys.exit(2 if errors else (1 if accepted else 0))
PY
