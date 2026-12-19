#!/usr/bin/env python3
"""Writes testkit/status.json from real results (called by testkit/check-with-rattle.sh).

  status.py OUTDIR REFUSED [PROOF_LOG]

- proved: every contract in src/lib.rt (each `ensures` clause, named by function and clause,
  and each ghost invariant), but only if PROOF_LOG is the log of a `bazel build
  //testkit:cascabel_testkit` that completed successfully; otherwise they are listed under
  "unchecked" (stated, not checked by this run).
- open: every `// OPEN:` line in src/lib.rt (a property stated in prose, not as a contract).
- tested: the pass/fail/skip counts of testkit_check and board_kit (their --json reports),
  the broken demos refused, and the planted bugs the verified build refused (mutants.log).
- axioms, unproved_modules: read from BUILD.bazel.
"""
import json, os, re, sys

kit = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
out, refused = sys.argv[1], int(sys.argv[2])
log = sys.argv[3] if len(sys.argv) > 3 else ""

src = open(os.path.join(kit, "src", "lib.rt")).read()
contracts, opens = [], []
fn = None
owner = None
for line in src.splitlines():
    m = re.match(r"impl (\w+) \{", line)
    if m:
        owner = m.group(1)
    elif line.startswith("}"):
        owner = None
    m = re.match(r"\s*(?:pub )?(?:fn|struct) (\w+)", line)
    if m:
        fn = (owner + "::" if owner and "fn" in line else "") + m.group(1)
    m = re.match(r"\s*ensures(?: (\w+))? \{", line)
    if m and fn:
        contracts.append(f"{fn}: ensures {m.group(1) or len([c for c in contracts if c.startswith(fn + ':')]) + 1}")
    m = re.match(r"\s*ghost (\w+): \{", line)
    if m and fn:
        contracts.append(f"{fn}: invariant {m.group(1)}")
    m = re.match(r"\s*// OPEN: (.*)", line)
    if m:
        opens.append(m.group(1).strip())

proved_ok = bool(log) and os.path.exists(log) and "Build completed successfully" in open(log).read()

def counts(name):
    path = os.path.join(out, name)
    if not os.path.exists(path):
        return None
    r = json.load(open(path))
    return {"passed": r["passed"], "failed": r["failed"], "skipped": r["skipped"]}

build = open(os.path.join(kit, "BUILD.bazel")).read()
def listed(key):
    m = re.search(key + r"\s*=\s*\[([^\]]*)\]", build)
    return re.findall(r'"([^"]+)"', m.group(1)) if m else []

mutants = os.path.join(out, "mutants.log")
planted = None
if os.path.exists(mutants):
    lines = [l for l in open(mutants).read().splitlines() if l.startswith(("REFUSED", "ACCEPTED"))]
    planted = {"refused": sum(l.startswith("REFUSED") for l in lines), "accepted": sum(l.startswith("ACCEPTED") for l in lines)}

status = {
    "crate": "cascabel_testkit",
    "proved": contracts if proved_ok else [],
    "unchecked": [] if proved_ok else contracts,
    "open": opens,
    "tested": {
        "testkit_check": counts("testkit_check.json"),
        "board_kit": counts("board_kit.json"),
        "usage_example": counts("minimal.json"),
        "broken_demos_refused": refused,
        "planted_bugs": planted,
    },
    "axioms": listed("axioms"),
    "unproved_modules": listed("unproved"),
    "proof_log": log if proved_ok else None,
}
print(json.dumps(status, indent=2))
