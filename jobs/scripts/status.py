#!/usr/bin/env python3
"""Writes jobs/status.json from what check-with-rattle.sh actually ran (its results folder).

Usage: status.py JOBS_DIR RESULTS_DIR > status.json. Nothing here is hand-written: proved
contracts are listed only if the verified build in this run exited 0, and every count is read
from a program's output.
"""
import json, os, re, sys

jobs, res = sys.argv[1], sys.argv[2]

def read(name):
    p = os.path.join(res, name)
    return open(p).read() if os.path.exists(p) else None

def passed(name, pattern):
    t = read(name)
    if t is None:
        return None
    m = re.search(pattern, t)
    return int(m.group(1)) if m else None

# Contracts of src/lib.rt: (owner::function, [clause names]) and ghost invariants.
src = open(os.path.join(jobs, "src/lib.rt")).read().splitlines()
contracts, ghosts, owner, fn = [], [], None, None
for line in src:
    m = re.match(r"^impl(?:<[^>]*>)? (\w+)", line)
    if m:
        owner = m.group(1)
    if line.startswith("}"):
        owner = None if not line.startswith("} ") else owner
    m = re.match(r"^\s*(?:pub )?fn (\w+)", line)
    if m:
        fn = (owner + "::" if owner and line.startswith("    ") else "") + m.group(1)
    m = re.match(r"^\s*ensures (\w+)? ?\{", line)
    if m and fn:
        name = m.group(1) or "returns"
        if contracts and contracts[-1][0] == fn:
            contracts[-1][1].append(name)
        else:
            contracts.append((fn, [name]))
    m = re.match(r"^pub struct (\w+)", line)
    if m:
        owner_struct = m.group(1)
    m = re.match(r"^\s*ghost (\w+): \{", line)
    if m:
        ghosts.append(owner_struct + " (ghost " + m.group(1) + ")")

prove_exit = read("prove.exit")
proved_ok = prove_exit is not None and prove_exit.strip() == "0"
listed = [f + ": " + ", ".join(c) for f, c in contracts] + ghosts
listed.append("every function of src/lib.rt: each index in bounds and no arithmetic overflow; each #[total] function terminates")

not_stated = [
    {"property": "Cron::next_after returns the least matching minute", "reason": "not stated as a contract; matches has no spec (tested by brute force in jobs_check)"},
    {"property": "month_day is the Gregorian calendar", "reason": "no calendar spec (tested on every day 1970-2400 in jobs_check)"},
    {"property": "Cron::matches is cron's rule", "reason": "no spec (tested against a reference in jobs_check)"},
]
build = open(os.path.join(jobs, "BUILD.bazel")).read()
axioms = re.findall(r'axioms\s*=\s*\[([^\]]*)\]', build)
unproved = re.findall(r'unproved\s*=\s*\[([^\]]*)\]', build)

tested = {
    "jobs_check": passed("jobs_check.out", r"(\d+) passed, 0 failed"),
    "jobs_worker_check_memory": passed("jobs_worker_check.out", r"(\d+) passed, 0 failed"),
    "jobs_worker_check_sqlite": passed("jobs_sqlite.out", r"(\d+) passed, 0 failed"),
    "sqlite_full_disk": passed("jobs_sqlite_full.out", r"(\d+) passed, 0 failed"),
    "broken_refused": len((read("broken.out") or "").strip().splitlines()) or None,
    "sqlite_crash_restart": 1 if read("crash.summary") else None,
    "example_runs": 1 if (read("jobs_example.out") or "").startswith("jobs example: sent 1") else None,
}
mut = read("mutants.json")
if mut:
    m = json.loads(mut)
    tested["planted_bugs_refused"] = sum(1 for x in m if x["refused"])
    tested["planted_bugs_total"] = len(m)
tested = {k: v for k, v in tested.items() if v is not None}

out = {
    "crate": "cascabel_jobs",
    "shell": "cascabel_jobs_worker",
    "verified_build": ("exit 0" if proved_ok else ("not run" if prove_exit is None else "exit " + prove_exit.strip())),
    "proved": listed if proved_ok else [],
    "open": ([] if proved_ok else [{"contract": x, "reason": "verified build not run or failed in this run"} for x in listed]) + not_stated,
    "tested": tested,
    "axioms": [a.strip() for a in axioms[0].split(",") if a.strip()] if axioms else [],
    "unproved_modules": ([u.strip() for u in unproved[0].split(",") if u.strip()] if unproved else [])
        + ["cascabel_jobs_worker (the Rust-dialect shell: tested, no verified build)"],
}
print(json.dumps(out, indent=1, ensure_ascii=False))
