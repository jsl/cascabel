#!/usr/bin/env python3
"""Planted bugs in cascabel_civil and cascabel_civil_tz: the verified build must refuse each.

Copies the two proved crates (src, specs, proofs, BUILD.bazel; no tests or shell) into a second
lane module (MOD, default $CASCABEL_SCRATCH/lanes/lib-civil/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion), applies one mutation, runs
`bazel build //civil:cascabel_civil //civil/tz:cascabel_civil_tz`, and reports. Prints one
REFUSED/ACCEPTED line per mutant and a summary line `mutants: R refused, A accepted`. Exit 0
only if every mutant is refused.
"""
import json, os, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-civil/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
# The planted bugs are civil/planted.json and civil/tz/planted.json ({"name", "file", "old",
# "new"}, file relative to that folder), which `tools/agent/check civil --planted` and
# `tools/agent/check civil/tz --planted` read as well. (Tried and dropped: "the offset parser
# accepts +24:00" is accepted, and rightly: it is an equivalent mutant, since Offset::east
# refuses a whole day anyway, with the same error.)
MUTANTS = []
for sub in ("", "tz"):
    with open(os.path.join(SRC, sub, "planted.json"), encoding="utf-8") as fh:
        MUTANTS += [(os.path.join(sub, b["file"]), b["name"], b["old"], b["new"]) for b in json.load(fh)]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)
only = sys.argv[1:]
refused_n = accepted_n = 0
for path, name, old, new in MUTANTS:
    if only and not any(o in name for o in only):
        continue
    shutil.rmtree(MOD + "/civil", ignore_errors=True)
    shutil.copytree(SRC, MOD + "/civil", ignore=shutil.ignore_patterns("tests", "scripts", "shell", "examples", "broken", "*.md", "*.json", "*.sh"))
    p = os.path.join(MOD, "civil", path)
    s = open(p).read()
    if s.count(old) != 1:
        print("MUTANT DID NOT APPLY:", name); sys.exit(2)
    open(p, "w").write(s.replace(old, new))
    r = subprocess.run([BAZEL, "build", "//civil:cascabel_civil", "//civil/tz:cascabel_civil_tz"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or "grind" in l and "no proof" in l]
    refused = r.returncode != 0
    refused_n += refused
    accepted_n += not refused
    print(("REFUSED  " if refused else "ACCEPTED ") + name, flush=True)
    for g in goals[:2]:
        print("    " + g[:240], flush=True)
shutil.rmtree(MOD + "/civil", ignore_errors=True)
print("mutants: %d refused, %d accepted" % (refused_n, accepted_n))
sys.exit(0 if accepted_n == 0 else 1)
