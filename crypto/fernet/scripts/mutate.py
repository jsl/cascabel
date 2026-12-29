#!/usr/bin/env python3
"""Planted bugs in cascabel_fernet, run against the SELF-CHECK (tested, not proved).

This crate is not proved (PROOF-STATUS.md), so its list is planted-selfcheck.json, not the
planted.json that `tools/agent/check --planted` gives the verified build. This script applies
each bug to a copy of src/ (in a new folder under OUT, never in the checkout), builds `fernet_check`
against the copy with `rattle build --unproved` and runs it. A bug counts as refused only if the
self-check exits 1 and prints the `FAIL` line that the bug names in "refused_by". One that
does not build is invalid: it says nothing about the self-check.
Writes OUT/mutants.json, unless it stops before (an old one is removed); exit 0 only if every bug is
refused and the unmutated copy passes, before the first bug and after the last one.

    OUT=$CASCABEL_SCRATCH/... python3 crypto/fernet/scripts/mutate.py
RATTLE_CHECKOUT (default $RATTLE_CHECKOUT).
"""
import json, os, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tools/evidence"))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
from planted import OwnCopy, same_sources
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


def build_and_run(copy, programs):
    """(None, [last line]) if the self-check of COPY passes, ("selfcheck", its failed checks) if it exits 1 and prints
    some, and ("invalid", [why]) for everything else: that says nothing about a bug."""
    binary = os.path.join(programs, "fernet_check")
    cmd = [RATTLE, "build", "--unproved", "--crate-name", "fernet_check", "--output", binary,
           "--library-crates", "core,os,access,heap,global,alloc,std"] + STD + [
        "cascabel_crypto=%s/crypto/src/lib.rt,core,std" % ROOT,
        "cascabel_fernet=%s/src/lib.rt,core,std,cascabel_crypto" % copy.path,
        "fernet_check=%s/tests/self_check.rs,core,std,cascabel_crypto,cascabel_fernet" % copy.path]
    if os.path.lexists(binary):
        os.unlink(binary)   # never the program of an earlier bug
    try:
        b = subprocess.run(cmd, capture_output=True, text=True, errors="replace")
        copy.check()   # the program is of what this run made
        if b.returncode != 0:
            return "invalid", [next((l for l in b.stderr.splitlines() + b.stdout.splitlines() if l.startswith("error")), "build failed")]
        r = subprocess.run([binary], capture_output=True, text=True, errors="replace", timeout=600)
    except OSError as e:
        return "invalid", [str(e)]
    if r.returncode != 0:
        fails = [l for l in r.stdout.splitlines() if l.startswith("FAIL ")]
        return ("selfcheck", fails) if fails and r.returncode == 1 else ("invalid", ["exit %d, %d failed checks" % (r.returncode, len(fails))])
    return None, (r.stdout.strip().splitlines() or ["no output"])[-1:]


def main():
    with open(os.path.join(HERE, "planted-selfcheck.json"), encoding="utf-8") as f:
        planted = json.load(f)
    os.makedirs(OUT, exist_ok=True)
    if os.path.lexists(os.path.join(OUT, "mutants.json")):
        os.unlink(os.path.join(OUT, "mutants.json"))   # that of an earlier run: this one may not get to its end
    copy = OwnCopy(tempfile.mktemp(prefix="run.", dir=OUT))   # its mkdir decides whether the name is free
    programs = tempfile.mkdtemp(prefix="bin.", dir=OUT)       # the compiler writes here, not into the copy
    try:
        return run(planted, copy, programs)
    finally:
        try:   # only what we made
            if os.path.lexists(os.path.join(programs, "fernet_check")):
                os.unlink(os.path.join(programs, "fernet_check"))
            os.rmdir(programs)
        except OSError as e:
            print("not removed: %s" % e, file=sys.stderr)


def run(planted, copy, programs):
    def unchanged(when):
        copy.fill(HERE, only=("src", "tests"))
        how, what = build_and_run(copy, programs)
        same_sources()   # each copy is of the same checkout
        print("clean copy, %s the bugs: %s" % (when, what[0]) if how is None else
              "FAIL: the unmutated copy does not pass %s the bugs: %s %s" % (when, how, what[0]))
        return how is None

    if not unchanged("before"):
        return 1
    results = []
    for m in planted:
        copy.fill(HERE, only=("src", "tests"))
        with open(os.path.join(copy.path, m["file"]), encoding="utf-8") as f:
            text = f.read()
        if text.count(m["old"]) != 1:
            results.append({"name": m["name"], "status": "stale", "by": None, "detail": "old text not found exactly once"})
            print("STALE    %s" % m["name"])
            continue
        copy.write(m["file"], text.replace(m["old"], m["new"]))
        how, what = build_and_run(copy, programs)
        named = how == "selfcheck" and "FAIL " + m["refused_by"] in what
        status = "accepted" if how is None else "refused" if named else "invalid"
        detail = "FAIL " + m["refused_by"] if named else what[0]
        results.append({"name": m["name"], "status": status, "by": how, "detail": detail})
        print("%-8s %-58s %s" % (status.upper(), m["name"], (how or "") + ": " + detail[:90]))
    if not unchanged("after"):
        return 1
    refused = sum(1 for r in results if r["status"] == "refused")
    with open(os.path.join(OUT, "mutants.json"), "w", encoding="utf-8") as f:
        json.dump({"refused_by": "self-check (tested, not the verified build)", "refused": refused,
                   "total": len(results), "results": results}, f, indent=2)
    print("planted bugs refused by the self-check: %d of %d" % (refused, len(results)))
    return 0 if results and refused == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
