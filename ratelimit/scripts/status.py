#!/usr/bin/env python3
"""Writes ratelimit/status.json from the results of check-with-rattle.sh (stdout).

argv: CRATE_DIR VERIFIED PASSED FAILED BROKEN_REFUSED MUTANTS MUTATE_LOG
- "proved" lists every function of src/lib.rt with an `ensures` clause (by clause name) and every
  theorem of proofs/Trace.antt, but only when the verified build passed in this run.
- "open" lists the public functions of src/lib.rt that carry no `ensures` (their safety and
  totality are still proved, their result is not specified), and the claims that are argued
  or tested but not proved (from the "Open" table of PROOF-STATUS.md, rows starting `| open |`).
- "axioms" and "unproved_modules" are read from BUILD.bazel.
"""
import json, os, re, sys

crate, verified, passed, failed, refused, mutants, mutate_log = sys.argv[1:8]
src = open(os.path.join(crate, "src/lib.rt")).read()
fns = []   # (name, public, [clause names])
impl = None
for line in src.splitlines():
    m = re.match(r"^impl (\w+)", line)
    if m:
        impl = m.group(1)
    elif line.startswith("}"):
        impl = None
    m = re.match(r"^\s*(pub )?fn (\w+)", line)
    if m:
        name = (impl + "::" if impl and line.startswith("    ") else "") + m.group(2)
        fns.append([name, bool(m.group(1)), []])
        continue
    m = re.match(r"^\s*ensures(?: (\w+))? \{", line)
    if m and fns:
        fns[-1][2].append(m.group(1) or "value")
trace = re.findall(r"^pub ([A-Za-z0-9_-]+) :", open(os.path.join(crate, "proofs/Trace.antt")).read(), re.M)
proved = []
if verified == "proved":
    for n, _, cs in fns:
        seen = {}
        for c in cs:
            seen[c] = seen.get(c, 0) + 1
            proved.append(f"{n}: {c}" + (f" {seen[c]}" if seen[c] > 1 else ""))
    proved += [f"theorem {t}" for t in trace]
    proved.append("every function: no overflow, no out-of-bounds index, terminates (#[total])")
    proved.append("ghost invariants of Params, State, Decision, RetryAfter, Table (table size <= capacity)")
open_items = [f"{n}: no ensures (safety and totality only)" for n, pub, cs in fns if pub and not cs]
status_md = os.path.join(crate, "PROOF-STATUS.md")
if os.path.exists(status_md):
    for line in open(status_md).read().splitlines():
        m = re.match(r"^\| open \| (.*?) \|", line)
        if m:
            open_items.append(m.group(1))
build = open(os.path.join(crate, "BUILD.bazel")).read()
def listed(key):
    m = re.search(key + r"\s*=\s*\[(.*?)\]", build, re.S)
    return re.findall(r'"([^"]+)"', m.group(1)) if m else []
mut = {}
if mutants != "not run" and os.path.exists(mutate_log):
    log = open(mutate_log).read()
    mut = {"refused": log.count("REFUSED "), "accepted": log.count("ACCEPTED ")}
out = {
    "crate": "cascabel_ratelimit",
    "verified_build": verified,
    "proved": proved,
    "open": open_items,
    "tested": {
        "self_check_passed": int(passed or 0),
        "self_check_failed": int(failed or 0),
        "broken_refused": int(refused or 0),
        "planted_bugs": mut if mut else mutants,
    },
    "axioms": listed("axioms"),
    "unproved_modules": listed("unproved"),
}
print(json.dumps(out, indent=2))
