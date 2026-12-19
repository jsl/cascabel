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
# - a failing check counts as refused only with a `FAIL` line in its output; a crash or a
#   non-zero exit without one is an ERROR (exit 2).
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
mkdir -p "$out"
live=0
[ -n "${CASCABEL_PG_HOST:-}" ] && [ -n "${CASCABEL_PG_PASSWORD:-}" ] && live=1
python3 - "$here" "$out" "$live" <<'PY'
import json, os, shutil, subprocess, sys
here, out, live = sys.argv[1], sys.argv[2], sys.argv[3] == "1"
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

def build(copy, tls):
    if tls:
        env = dict(os.environ, PG_DIR=copy, TLS_BASE=tls_base, OUT=os.path.join(out, "tls"))
        return subprocess.run([os.path.join(here, "scripts/build-tls.sh")], env=env, capture_output=True, text=True)
    env = dict(os.environ, PG_DIR=copy, ONLY="pg_check")
    return subprocess.run([os.path.join(here, "scripts/build-unproved.sh"), os.path.join(out, "bin")], env=env, capture_output=True, text=True)

def check(tls, is_live):
    if tls:
        args = [os.path.join(out, "tls", "pg_tls_check"), tls_pki]
    else:
        args = [os.path.join(out, "bin", "pg_check")] + ([] if is_live else ["--offline"])
    return subprocess.run(args, capture_output=True, text=True, timeout=900)

def tail(r):
    return " | ".join((r.stdout + r.stderr).strip().splitlines()[-3:])[:300]

# Baselines: the unmutated copy must build and pass every check a mutation will be judged by.
kinds = sorted({(m.get("binary") == "pg_tls_check", bool(m.get("live"))) for m in muts if skip_reason(m) is None})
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
    print(f"baseline ({label}): builds and passes")

refused = accepted = skipped = errors = 0
for m in muts:
    tls = m.get("binary") == "pg_tls_check"
    why = skip_reason(m)
    if why:
        print(f"{why} {m['name']}"); skipped += 1; continue
    copy = fresh_copy()
    path = os.path.join(copy, m["file"])
    text = open(path).read()
    if text.count(m["old"]) != 1:
        print(f"ERROR {m['name']}: 'old' occurs {text.count(m['old'])} times in {m['file']}"); sys.exit(2)
    open(path, "w").write(text.replace(m["old"], m["new"]))
    b = build(copy, tls)
    if b.returncode != 0:
        print(f"INVALID (does not build; the baseline did) {m['name']}: {tail(b)}"); errors += 1; continue
    r = check(tls, bool(m.get("live")))
    first = next((l for l in r.stdout.splitlines() if l.startswith("FAIL")), "")
    if r.returncode != 0 and first:
        print(f"REFUSED {m['name']}  ({first[:120]})"); refused += 1
    elif r.returncode != 0:
        print(f"ERROR {m['name']}: the check exited {r.returncode} without a FAIL line: {tail(r)}"); errors += 1
    else:
        print(f"ACCEPTED {m['name']}"); accepted += 1
shutil.rmtree(os.path.join(out, "src-copy"), ignore_errors=True)
print(f"planted: {refused} refused, {accepted} accepted, {skipped} skipped" + (f", {errors} errors" if errors else ""))
sys.exit(2 if errors else (1 if accepted else 0))
PY
