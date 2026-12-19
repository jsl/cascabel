#!/usr/bin/env python3
"""Planted bugs in cascabel_jobs: each must make `bazel build //jobs:cascabel_jobs` fail.

Copies this crate's proved part (src/, specs/, proofs/, BUILD.bazel) into a second lane module
(MOD, default $CASCABEL_SCRATCH/lanes/lib-jobs/proof/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion), applies one mutation, builds, and reports.
Writes a JSON summary to OUT_JSON if set. Exit 0 only if every mutant is refused.
"""
import json, os, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-jobs/proof/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
MUTANTS = [
    ("claim takes over a claimed job (valid lease or not)",
     "if self.state != READY || self.run_at > now || now >= MAX_TIME_MS || lease_ms == 0 {",
     "if self.state > CLAIMED || self.run_at > now || now >= MAX_TIME_MS || lease_ms == 0 {"),
    ("claim does not use up an attempt (the stale holder's token would still match)",
     "            attempts: self.attempts + 1,\n            max_attempts: self.max_attempts,\n            run_at: self.run_at,",
     "            attempts: self.attempts,\n            max_attempts: self.max_attempts,\n            run_at: self.run_at,"),
    ("reap ignores the lease's end (reaps a job under a valid lease)",
     "if self.state != CLAIMED || self.lease_until > now {\n            return *self;",
     "if self.state != CLAIMED {\n            return *self;"),
    ("settle ignores the lease token (a late decision overwrites the new holder's)",
     "if self.state != CLAIMED || self.attempts != decision.attempt {",
     "if self.state != CLAIMED {"),
    ("settle retries a job that has no attempt left",
     "if decision.outcome == 1 && a < m {", "if decision.outcome == 1 {"),
    ("exponential backoff doubles past the cap",
     "            if d > self.cap / 2 {\n                d = self.cap;\n            } else {\n                d = d * 2;\n            }",
     "            d = d * 2;"),
    ("retry_after may come sooner than the declared backoff",
     "let delay = if asked > declared { asked } else { declared };", "let delay = asked;"),
    ("cursor fires missed ticks in a burst (does not move past now)",
     "        self.next = match schedule.next_after(now) {", "        self.next = match schedule.next_after(tick) {"),
    ("an interval schedule lands one interval early (never fires)",
     "let next = (after_ms / self.interval + 1) * self.interval;", "let next = (after_ms / self.interval) * self.interval;"),
    ("step drops the jobs after the one it changes",
     "    out.push(transition(&one[0], event));\n    push_jobs(&mut out, tail);", "    out.push(transition(&one[0], event));"),
    ("census counts a dead job as done",
     "        } else {\n            c.dead += 1;", "        } else {\n            c.done += 1;"),
    ("restore accepts a ready job with no attempt left",
     "        if state == READY && attempts >= max_attempts {\n            return None;\n        }\n", ""),
]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)
results = []
for name, old, new in MUTANTS:
    shutil.rmtree(MOD + "/jobs", ignore_errors=True)
    shutil.copytree(SRC, MOD + "/jobs", ignore=shutil.ignore_patterns("tests", "scripts", "worker", "broken", "examples"))
    p = MOD + "/jobs/src/lib.rt"
    s = open(p).read()
    if s.count(old) != 1:
        print("MUTANT DID NOT APPLY:", name); sys.exit(2)
    open(p, "w").write(s.replace(old, new))
    r = subprocess.run([BAZEL, "build", "//jobs:cascabel_jobs"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or l.startswith("error: `")]
    refused = r.returncode != 0
    results.append({"mutant": name, "refused": refused, "first_goal": goals[0][:200] if goals else ""})
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    for g in goals[:2]:
        print("    " + g[:240])
shutil.rmtree(MOD + "/jobs", ignore_errors=True)
if os.environ.get("OUT_JSON"):
    json.dump(results, open(os.environ["OUT_JSON"], "w"), indent=1)
sys.exit(0 if all(r["refused"] for r in results) else 1)
