#!/usr/bin/env python3
"""Writes testkit/status.json from real results (called by testkit/check-with-rattle.sh).

  status.py OUTDIR REFUSED [PROOF_LOG]

- proved: every contract in src/lib.rt (each `ensures` clause, named by function and clause,
  and each ghost invariant), but only if PROOF_LOG is the log of a `bazel build
  //testkit:cascabel_testkit` that completed successfully; otherwise they are listed under
  "unchecked" (stated, not checked by this run).
- open: every `// OPEN:` line in src/lib.rt (a property stated in prose, not as a contract).
- tested: the pass/fail/skip counts of testkit_check and board_kit (their --json reports)
  and the broken demos refused. This check runs no planted bugs, so planted_bugs is always
  "none run"; `tools/agent/check testkit --planted` runs them and counts its own run.
- axioms, unproved_modules: read from BUILD.bazel.
"""
import hashlib, json, os, re, sys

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

if log and not os.path.isfile(log):
    sys.exit("status.py: no proof log " + log)
raw = open(log, "rb").read() if log else b""
text = raw.decode("utf-8", errors="replace")
sources_path = log + ".sources" if log else ""
paired_ok = False
if log and os.path.isfile(sources_path):
    s_lines = open(sources_path, encoding="utf-8", errors="replace").read().splitlines()
    log_digests = [ln[4:] for ln in s_lines if ln.startswith("log ")]
    paired_ok = len(log_digests) == 1 and hashlib.sha256(raw).hexdigest() == log_digests[0]
proved_ok = (bool(log)
             and text.endswith("\nproved-build.sh: bazel build exited 0\n")
             and paired_ok
             and "Target //testkit:cascabel_testkit up-to-date" in text
             and "Build completed successfully" in text)
if log and not proved_ok:
    print("status.py: %s is not a paired finished proved-build.sh log of //testkit:cascabel_testkit; nothing is listed as proved" % log, file=sys.stderr)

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
        "planted_bugs": "none run",
    },
    "axioms": listed("axioms"),
    "unproved_modules": listed("unproved"),
    "proof_log": log if proved_ok else None,
}
print(json.dumps(status, indent=2))
