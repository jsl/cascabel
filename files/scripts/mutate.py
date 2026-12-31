#!/usr/bin/env python3
"""Planted bugs in cascabel_files: each must make `bazel build //files:cascabel_files` fail.

Copies this crate (without tests/, store/, broken/, examples/, scripts/) into a second lane
module (MOD, default $CASCABEL_SCRATCH/lanes/lib-files/proof/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion, and authz/ and ws/ beside it), applies one
mutation, builds, and reports. Exit 0 only if every mutant is refused.
"""
import os, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
from refusal import proof_refused
from planted import OwnCopy, build, stop
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-files/proof/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
# The planted bugs are files/planted.json ({"name", "file", "old", "new"}), which
# `tools/agent/check files --planted` reads as well.
import json
with open(os.path.join(SRC, "planted.json"), encoding="utf-8") as fh:
    MUTANTS = [(b["name"], b["file"], b["old"], b["new"]) for b in json.load(fh)]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel", "authz", "ws"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("lane module", MOD, "lacks", f); sys.exit(2)
only = sys.argv[1:]
results = []
copy = OwnCopy(os.path.join(MOD, "files"))
# The unchanged crate first and again at the end: if it is not proved, no refusal counts.
for idx, (name, file, old, new) in enumerate([(None, "", "", "")] + MUTANTS + [(None, "", "", "")], -1):
    if only and name is not None and str(idx) not in only:
        continue
    copy.fill(SRC, ignore=("tests", "store", "broken", "examples", "scripts"))
    if name is not None:
        p = os.path.join(copy.path, file)
        if not os.path.isfile(p):
            stop("missing file in copy: " + file)
        with open(p, encoding="utf-8") as fh:
            s = fh.read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", name); sys.exit(2)
        copy.write(file, s.replace(old, new))
    code, out = build(BAZEL, MOD, "//files:cascabel_files")
    if name is None:
        if code != 0:
            print(out[-2000:]); print("ERROR: the unchanged crate is not proved here, so a refusal says nothing"); sys.exit(2)
        continue
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or "error" in l.lower()]
    edited = os.path.normpath(os.path.join("files", file))
    found = proof_refused(code, out, "//files:cascabel_files", edited=edited, module=MOD)
    refused = bool(found)
    results.append((name, refused))
    print(("REFUSED  " if refused else "ACCEPTED ") + name, flush=True)
    if refused:
        print("    refused by: " + ", ".join(found)[:300], flush=True)
    for g in goals[:2]:
        print("    " + g[:240], flush=True)
copy.remove()
print("%d of %d mutants refused" % (sum(1 for r in results if r[1]), len(results)))
sys.exit(0 if results and all(r[1] for r in results) else 1)
