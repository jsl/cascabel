#!/usr/bin/env python3
"""Planted bugs in cascabel_money: each must make `bazel build //money:cascabel_money` fail.

    python3 -I money/scripts/mutate.py [RESULTS.json]

Copies the crate (src/, specs/, proofs/, BUILD.bazel only) into a second lane module (MOD,
default $CASCABEL_SCRATCH/lanes/lib-money/broken, which needs a MODULE.bazel, .bazelrc
and .bazelversion), applies one change, builds, and reports the first goals the build
leaves open. Exit 0 only if every mutant is refused. Each mutant passes the unproved build.
"""
import json, os, shutil, subprocess, sys

SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-money/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
# The planted bugs are money/planted.json ({"name", "file", "old", "new"}), which
# `tools/agent/check money --planted` reads as well.
with open(os.path.join(SRC, "planted.json"), encoding="utf-8") as fh:
    MUTANTS = [(b["name"], b["file"], b["old"], b["new"]) for b in json.load(fh)]


def main():
    for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
        if not os.path.exists(os.path.join(MOD, f)):
            print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)")
            sys.exit(2)
    results = []
    for name, file, old, new in MUTANTS:
        shutil.rmtree(MOD + "/money", ignore_errors=True)
        os.makedirs(MOD + "/money")
        for d in ("src", "specs", "proofs"):
            shutil.copytree(os.path.join(SRC, d), os.path.join(MOD, "money", d))
        shutil.copy(os.path.join(SRC, "BUILD.bazel"), os.path.join(MOD, "money", "BUILD.bazel"))
        p = os.path.join(MOD, "money", file)
        s = open(p).read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", name)
            sys.exit(2)
        open(p, "w").write(s.replace(old, new))
        r = subprocess.run([BAZEL, "build", "//money:cascabel_money"], cwd=MOD, capture_output=True, text=True)
        out = r.stdout + r.stderr
        goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
        refused = r.returncode != 0
        first = goals[0][:200] if goals else ""
        results.append({"mutant": name, "refused": refused, "goal": first})
        print(("REFUSED  " if refused else "ACCEPTED ") + name)
        if first:
            print("    " + first)
    shutil.rmtree(MOD + "/money", ignore_errors=True)
    if len(sys.argv) > 1:
        with open(sys.argv[1], "w") as f:
            json.dump(results, f, indent=1)
    sys.exit(0 if all(r["refused"] for r in results) else 1)


if __name__ == "__main__":
    main()
