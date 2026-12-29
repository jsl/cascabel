#!/usr/bin/env python3
"""Planted bugs in cascabel_fernet, run against the SELF-CHECK (tested, not proved).

This crate is not proved (PROOF-STATUS.md), so its list is planted-selfcheck.json, not the
planted.json that `tools/agent/check --planted` gives the verified build. This script applies
each bug to a copy of src/ (under OUT, never in the checkout), builds `fernet_check` against
the copy with `rattle build --unproved` and runs it. A bug counts as refused only if the
self-check exits 1 and prints the `FAIL` line that the bug names in "refused_by". One that
does not build is invalid: it says nothing about the self-check.
Writes OUT/mutants.json; exit 0 only if every bug is refused and the unmutated copy passes.

    OUT=$CASCABEL_SCRATCH/... python3 crypto/fernet/scripts/mutate.py
RATTLE_CHECKOUT (default $RATTLE_CHECKOUT).
"""
import json, os, shutil, subprocess, sys

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ROOT = os.path.dirname(os.path.dirname(HERE))
CHECKOUT = os.environ.get("RATTLE_CHECKOUT", os.path.expanduser("~/src/rattle/rattle"))
RATTLE = os.path.join(CHECKOUT, "build", "rattle")
LIB = os.path.join(CHECKOUT, "library")
OUT = os.environ.get("OUT", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "gaps/fernet/mutants"))
if OUT.startswith("/tmp"):
    raise SystemExit("OUT must not be under /tmp")

STD = ["core=%s/core/src/lib.rt" % LIB, "os=%s/os/src/lib.rt,core" % LIB,
       "access=%s/access/src/lib.rt,core,os" % LIB, "heap=%s/heap/src/lib.rt,core,access,os" % LIB,
       "global=%s/global/src/lib.rt,core" % LIB, "alloc=%s/alloc/src/lib.rt,core,global" % LIB,
       "std=%s/std/src/lib.rt,core,access,alloc,global,heap,os" % LIB]


def build_and_run(src, tag):
    work = os.path.join(OUT, tag)
    binary = os.path.join(work, "fernet_check")
    cmd = [RATTLE, "build", "--unproved", "--crate-name", "fernet_check", "--output", binary,
           "--library-crates", "core,os,access,heap,global,alloc,std"] + STD + [
        "cascabel_crypto=%s/crypto/src/lib.rt,core,std" % ROOT,
        "cascabel_fernet=%s/lib.rt,core,std,cascabel_crypto" % src,
        "fernet_check=%s/tests/self_check.rs,core,std,cascabel_crypto,cascabel_fernet" % work]
    b = subprocess.run(cmd, capture_output=True, text=True)
    if b.returncode != 0:
        first = next((l for l in b.stderr.splitlines() + b.stdout.splitlines() if l.startswith("error")), "build failed")
        return "build", [first]
    r = subprocess.run([binary], capture_output=True, text=True, timeout=600)
    if r.returncode != 0:
        fails = [l for l in r.stdout.splitlines() if l.startswith("FAIL ")]
        return "selfcheck" if r.returncode == 1 else "exit %d" % r.returncode, fails or ["no FAIL line"]
    return None, r.stdout.strip().splitlines()[-1:]


def prepare(tag):
    work = os.path.join(OUT, tag)
    shutil.rmtree(work, ignore_errors=True)
    shutil.copytree(os.path.join(HERE, "src"), os.path.join(work, "src"))
    shutil.copytree(os.path.join(HERE, "tests"), os.path.join(work, "tests"))
    return work


def main():
    planted = json.load(open(os.path.join(HERE, "planted-selfcheck.json")))
    os.makedirs(OUT, exist_ok=True)
    work = prepare("clean")
    how, what = build_and_run(os.path.join(work, "src"), "clean")
    if how is not None:
        print("FAIL: the unmutated copy does not pass: %s: %s" % (how, what[0]))
        return 1
    print("clean copy: %s" % what[0])
    results = []
    for i, m in enumerate(planted):
        tag = "m%02d" % i
        work = prepare(tag)
        path = os.path.join(work, m["file"])
        text = open(path).read()
        if text.count(m["old"]) != 1:
            results.append({"name": m["name"], "status": "stale", "by": None, "detail": "old text not found exactly once"})
            print("STALE    %s" % m["name"])
            continue
        open(path, "w").write(text.replace(m["old"], m["new"]))
        how, what = build_and_run(os.path.join(work, "src"), tag)
        named = how == "selfcheck" and "FAIL " + m["refused_by"] in what
        status = "accepted" if how is None else "refused" if named else "invalid"
        detail = "FAIL " + m["refused_by"] if named else what[0]
        results.append({"name": m["name"], "status": status, "by": how, "detail": detail})
        print("%-8s %-58s %s" % (status.upper(), m["name"], (how or "") + ": " + detail[:90]))
        shutil.rmtree(work, ignore_errors=True)
    refused = sum(1 for r in results if r["status"] == "refused")
    json.dump({"refused_by": "self-check (tested, not the verified build)", "refused": refused,
               "total": len(results), "results": results}, open(os.path.join(OUT, "mutants.json"), "w"), indent=2)
    print("planted bugs refused by the self-check: %d of %d" % (refused, len(results)))
    return 0 if refused == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
