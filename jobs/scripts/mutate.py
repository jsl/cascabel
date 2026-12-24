#!/usr/bin/env python3
"""Planted bugs in cascabel_jobs (planted.json): each must make the verified build fail, and in
the proof that the entry names.

Copies this crate's proved part (src/, specs/, proofs/, BUILD.bazel) into a second lane module
(MOD, default $CASCABEL_SCRATCH/lanes/lib-jobs/proof/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion, and no jobs/ yet: this script makes MOD/jobs, removes only
what it made, and refuses a MOD that has one). First the copy must build unchanged: otherwise a
failure says nothing about the planted bug. Then each bug is applied to a fresh copy and built. It
is refused only if the proof step ran and failed at the proof in `refused_by`. Any other failure is reported as such and fails this check.
Writes a JSON summary to OUT_JSON if set. Exit 0 only if every planted bug is refused.
"""
import atexit, json, os, re, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-jobs/proof/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)


COPY = os.path.join(os.path.realpath(MOD), "jobs")
try:
    os.mkdir(COPY)  # fails if anything is there, also a link: it is not ours
except FileExistsError:
    print(COPY, "exists. This script does not replace it; a killed run can leave one, which you can remove by hand"); sys.exit(2)
atexit.register(shutil.rmtree, COPY, ignore_errors=True)


def fresh():
    shutil.rmtree(COPY)
    shutil.copytree(SRC, COPY, ignore=shutil.ignore_patterns("tests", "scripts", "worker", "broken", "examples"))


def build():
    r = subprocess.run([BAZEL, "build", "--build", "--build_tag_filters=", "--nobuild_tests_only",
                        "--run_validations", "--output_groups=default", "--show_result=1", "//jobs:cascabel_jobs"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    # Bazel can exit 0 without building the target (--nobuild in a bazelrc).
    if r.returncode == 0 and "Target //jobs:cascabel_jobs up-to-date" not in out:
        return None, out
    return r.returncode, out


def why(code, out):
    """("refused", proofs) when the proof step failed; proofs are the theorems with an open goal,
    and FILE: LINE of each proof in proofs/ that fails. Else what happened instead."""
    if code is None:
        return "not built", []
    if code == 0:
        return "accepted", []
    lines = out.splitlines()
    if "Checking the theorem of //jobs:cascabel_jobs failed" not in out:
        return "failed for another reason", [l for l in lines if l.lower().startswith("error")]
    found = []
    for i, line in enumerate(lines):
        m = re.match(r"error: `(\S+)` has goals that its tactic doesn't prove$", line)
        if m:
            found.append(m.group(1))
        elif line.startswith("error") and ("found no proof" in line or "the goal does not follow" in line):
            at = re.match(r"\s*--> (\S+?):\d+", lines[i + 1])
            code_line = re.match(r"\s*\d+ \| (.*)", lines[i + 3])
            if at and code_line:
                found.append(at.group(1) + ": " + code_line.group(1).strip())
    return "refused" if found else "failed for another reason", found


fresh()
code, out = build()
if code != 0:
    print(out[-3000:]); print("FAIL: the unchanged crate is not built and proved here"); sys.exit(1)
print("CONTROL  the unchanged crate is proved")
results = []
for bug in json.load(open(os.path.join(SRC, "planted.json"))):
    fresh()
    p = os.path.join(COPY, bug["file"])
    s = open(p).read()
    if s.count(bug["old"]) != 1:
        print("PLANTED BUG DOES NOT APPLY:", bug["name"]); sys.exit(2)
    open(p, "w").write(s.replace(bug["old"], bug["new"]))
    result, found = why(*build())
    if result == "refused" and bug.get("refused_by") not in found:
        result = "refused by another proof"
    results.append({"mutant": bug["name"], "refused": result == "refused", "result": result, "refused_by": found})
    print("%-8s %s\n    %s" % (result.upper(), bug["name"], ", ".join(found)[:300]))
fresh()
code, out = build()
if code != 0:
    print(out[-3000:]); print("FAIL: the unchanged crate no longer builds"); sys.exit(1)
if os.environ.get("OUT_JSON"):
    json.dump(results, open(os.environ["OUT_JSON"], "w"), indent=1)
refused = sum(r["refused"] for r in results)
print("planted bugs: %d of %d refused by the expected proof" % (refused, len(results)))
sys.exit(0 if results and refused == len(results) else 1)
