#!/usr/bin/env python3
"""Planted bugs in cascabel_jobs (planted.json): each must make the verified build fail, and in
the proof that the entry names.

Copies this crate's proved part (src/, specs/, proofs/, BUILD.bazel) into a second lane module
(MOD, default $CASCABEL_SCRATCH/lanes/lib-jobs/proof/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion, and no jobs/ yet: this script makes MOD/jobs, removes only
what it made, and refuses a MOD that has one). First the copy must build unchanged: otherwise a
failure says nothing about the planted bug. Then each bug is applied to a fresh copy and built. It
is refused only if the proof step ran and failed at the proof in `refused_by`. Any other failure is reported as such and fails this check.
Writes a JSON summary to OUT_JSON if set, at the end; that of an earlier run is removed first. Exit 0 only if every planted bug is refused.
"""
import json, os, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
import planted
from refusal import no_old_result, refused_proofs
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-jobs/proof/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
if os.environ.get("OUT_JSON"):
    no_old_result(os.environ["OUT_JSON"])
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)


copy = planted.OwnCopy(os.path.join(MOD, "jobs"))


def fresh():
    copy.fill(SRC, ignore=("tests", "scripts", "worker", "broken", "examples"))


def build():
    return planted.build(BAZEL, MOD, "//jobs:cascabel_jobs")


def why(code, out, edited):
    """("refused", proofs) when a whole proof-step report of //jobs:cascabel_jobs names a failed proof;
    proofs are the theorems with an open goal and FILE: LINE of each refused proof. Else what happened instead."""
    if code == 0:
        return "accepted", []
    found = refused_proofs(code, out, "//jobs:cascabel_jobs", edited=edited, module=MOD)
    if found:
        return "refused", found
    return "failed for another reason", [l for l in out.splitlines() if l.lower().startswith("error")]


fresh()
code, out = build()
if code != 0:
    print(out[-3000:]); print("FAIL: the unchanged crate is not built and proved here"); sys.exit(1)
print("CONTROL  the unchanged crate is proved")
results = []
for bug in json.load(open(os.path.join(SRC, "planted.json"))):
    fresh()
    p = os.path.join(copy.path, bug["file"])
    if not os.path.isfile(p):
        planted.stop("missing file in copy: " + bug["file"])
    with open(p, encoding="utf-8") as fh:
        s = fh.read()
    if s.count(bug["old"]) != 1:
        print("PLANTED BUG DOES NOT APPLY:", bug["name"]); sys.exit(2)
    copy.write(bug["file"], s.replace(bug["old"], bug["new"]))
    edited = os.path.normpath(os.path.join("jobs", bug["file"]))
    result, found = why(*build(), edited)
    if result == "refused" and bug.get("refused_by") not in found:
        result = "refused by another proof"
    results.append({"mutant": bug["name"], "refused": result == "refused", "result": result, "refused_by": found})
    print("%-8s %s\n    %s" % (result.upper(), bug["name"], ", ".join(found)[:300]))
fresh()
code, out = build()
if code != 0:
    print(out[-3000:]); print("FAIL: the unchanged crate no longer builds"); sys.exit(1)
copy.remove()
if os.environ.get("OUT_JSON"):
    with open(os.environ["OUT_JSON"], "w", encoding="utf-8") as fh:
        json.dump(results, fh, indent=1)
refused = sum(r["refused"] for r in results)
print("planted bugs: %d of %d refused by the expected proof" % (refused, len(results)))
sys.exit(0 if results and refused == len(results) else 1)
