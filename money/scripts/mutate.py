#!/usr/bin/env python3
"""Planted bugs in cascabel_money: each must make `bazel build //money:cascabel_money` fail.

    python3 -I money/scripts/mutate.py [RESULTS.json]

Copies the crate (src/, specs/, proofs/, BUILD.bazel only) into a second lane module (MOD,
default $CASCABEL_SCRATCH/lanes/lib-money/broken, which needs a MODULE.bazel, .bazelrc
and .bazelversion), applies one change, builds, and reports the first goals the build
leaves open. RESULTS.json of an earlier run is removed first, and written only at the end. Exit 0
only if every mutant is refused. Each mutant passes the unproved build.
"""
import json, os, sys

SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
from refusal import no_old_result, proof_refused
from planted import OwnCopy, build, stop
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-money/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
# The planted bugs are money/planted.json ({"name", "file", "old", "new"}), which
# `tools/agent/check money --planted` reads as well.
with open(os.path.join(SRC, "planted.json"), encoding="utf-8") as fh:
    MUTANTS = [(b["name"], b["file"], b["old"], b["new"]) for b in json.load(fh)]


def main():
    if len(sys.argv) > 1:
        no_old_result(sys.argv[1])
    for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
        if not os.path.exists(os.path.join(MOD, f)):
            print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)")
            sys.exit(2)
    results = []
    copy = OwnCopy(os.path.join(MOD, "money"))
    # The unchanged crate first and again at the end: if it is not proved, no refusal counts.
    for name, file, old, new in [(None, "", "", "")] + MUTANTS + [(None, "", "", "")]:
        copy.fill(SRC, only=("src", "specs", "proofs", "BUILD.bazel"))
        if name is not None:
            p = os.path.join(copy.path, file)
            if not os.path.isfile(p):
                stop("missing file in copy: " + file)
            with open(p, encoding="utf-8") as fh:
                s = fh.read()
            if s.count(old) != 1:
                print("MUTANT DID NOT APPLY:", name)
                sys.exit(2)
            copy.write(file, s.replace(old, new))
        code, out = build(BAZEL, MOD, "//money:cascabel_money")
        if name is None:
            if code != 0:
                print(out[-2000:])
                print("ERROR: the unchanged crate is not proved here, so a refusal says nothing")
                sys.exit(2)
            continue
        goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
        edited = os.path.normpath(os.path.join("money", file))
        found = proof_refused(code, out, "//money:cascabel_money", edited=edited, module=MOD)
        refused = bool(found)
        first = goals[0][:200] if goals else ""
        results.append({"mutant": name, "refused": refused, "goal": first})
        print(("REFUSED  " if refused else "ACCEPTED ") + name)
        if refused:
            print("    refused by: " + ", ".join(found)[:300])
        if first:
            print("    " + first)
    copy.remove()
    if len(sys.argv) > 1:
        with open(sys.argv[1], "w", encoding="utf-8") as f:
            json.dump(results, f, indent=1)
    sys.exit(0 if results and all(r["refused"] for r in results) else 1)


if __name__ == "__main__":
    main()
