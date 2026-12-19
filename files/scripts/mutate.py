#!/usr/bin/env python3
"""Planted bugs in cascabel_files: each must make `bazel build //files:cascabel_files` fail.

Copies this crate (without tests/, store/, broken/, examples/, scripts/) into a second lane
module (MOD, default $CASCABEL_SCRATCH/lanes/lib-files/proof/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion, and authz/ and ws/ beside it), applies one
mutation, builds, and reports. Exit 0 only if every mutant is refused.
"""
import os, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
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
for idx, (name, file, old, new) in enumerate(MUTANTS):
    if only and str(idx) not in only:
        continue
    shutil.rmtree(MOD + "/files", ignore_errors=True)
    shutil.copytree(SRC, MOD + "/files", ignore=shutil.ignore_patterns("tests", "store", "broken", "examples", "scripts"))
    p = os.path.join(MOD, "files", file)
    s = open(p).read()
    if s.count(old) != 1:
        print("MUTANT DID NOT APPLY:", name); sys.exit(2)
    open(p, "w").write(s.replace(old, new))
    r = subprocess.run([BAZEL, "build", "//files:cascabel_files"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or "error" in l.lower()]
    refused = r.returncode != 0
    results.append((name, refused))
    print(("REFUSED  " if refused else "ACCEPTED ") + name, flush=True)
    for g in goals[:2]:
        print("    " + g[:240], flush=True)
shutil.rmtree(MOD + "/files", ignore_errors=True)
print("%d of %d mutants refused" % (sum(1 for r in results if r[1]), len(results)))
sys.exit(0 if all(r[1] for r in results) else 1)
