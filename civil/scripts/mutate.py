#!/usr/bin/env python3
"""Planted bugs in cascabel_civil and cascabel_civil_tz: the verified build must refuse each.

Copies the two proved crates (src, specs, proofs, BUILD.bazel; no tests or shell) into a second
lane module (MOD, default $CASCABEL_SCRATCH/lanes/lib-civil/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion), applies one mutation, runs
`bazel build //civil:cascabel_civil //civil/tz:cascabel_civil_tz`, and reports. Prints one
REFUSED/ACCEPTED line per mutant and a summary line `mutants: R refused, A accepted`. Exit 0
only if every mutant is refused.
"""
import json, os, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
from refusal import proof_refused
from planted import OwnCopy, build, stop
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
copy = OwnCopy(os.path.join(MOD, "civil"))
# The unchanged crate first and again at the end: if it is not proved, no refusal counts.
for path, name, old, new in [("", None, "", "")] + MUTANTS + [("", None, "", "")]:
    if only and name is not None and not any(o in name for o in only):
        continue
    copy.fill(SRC, ignore=("tests", "scripts", "shell", "examples", "broken", "*.md", "*.json", "*.sh"))
    if name is not None:
        p = os.path.join(copy.path, path)
        if not os.path.isfile(p):
            stop("missing file in copy: " + path)
        with open(p, encoding="utf-8") as fh:
            s = fh.read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", name); sys.exit(2)
        copy.write(path, s.replace(old, new))
    code, out = build(BAZEL, MOD, "//civil:cascabel_civil", "//civil/tz:cascabel_civil_tz")
    if name is None:
        if code != 0:
            print(out[-2000:]); print("ERROR: the unchanged crate is not proved here, so a refusal says nothing"); sys.exit(2)
        continue
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or "grind" in l and "no proof" in l]
    edited = os.path.normpath(os.path.join("civil", path))
    found = proof_refused(code, out, "//civil:cascabel_civil", "//civil/tz:cascabel_civil_tz", edited=edited, module=MOD)
    refused = bool(found)
    refused_n += refused
    accepted_n += not refused
    print(("REFUSED  " if refused else "ACCEPTED ") + name, flush=True)
    if refused:
        print("    refused by: " + ", ".join(found)[:300], flush=True)
    for g in goals[:2]:
        print("    " + g[:240], flush=True)
copy.remove()
print("mutants: %d refused, %d accepted" % (refused_n, accepted_n))
sys.exit(0 if refused_n and accepted_n == 0 else 1)
