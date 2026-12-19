#!/usr/bin/env python3
"""Planted bugs in cascabel_ratelimit: each must make `bazel build //ratelimit:cascabel_ratelimit` fail.

Copies the crate (src/, specs/, proofs/, BUILD.bazel) into a second lane module (MOD, default
$CASCABEL_SCRATCH/lanes/lib-ratelimit/broken, which needs MODULE.bazel, .bazelrc and
.bazelversion), applies one mutation (to the code, or to the spec and the code together),
builds, and reports. Exit 0 only if every mutant is refused.
"""
import os, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-ratelimit/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
L = "src/lib.rt"
S = "specs/Lib.antt"
MUTANTS = [
    ("sliding window admits one too many",
     [(L, "    if inside.len() < n {", "    if inside.len() <= n {")]),
    ("sliding window records the raw clock, not the limiter's (a step back rewrites history)",
     [(L, "        next.push(t);", "        next.push(now);")]),
    ("an admission leaves the window a millisecond early",
     [(L, "        if t < x || t - x < w {", "        if t < x || t - x + 1 < w {")]),
    ("token bucket tolerates one extra period",
     [(L, "    if tat <= now || tat - now <= tau {", "    if tat <= now || tat - now <= tau + period {")]),
    ("token bucket refills from the old arrival time even when idle",
     [(L, "        (State { log, tat: start + period, failures, until, last }, 0)", "        (State { log, tat: tat + period, failures, until, last }, 0)")]),
    ("backoff ignores the longest lock",
     [(L, "    if d < cap { d } else { cap }", "    d")]),
    ("lockout forgets a failure one millisecond late",
     [(L, "    let counted = if last <= t && t - last >= p.forget { 0 } else { failures };", "    let counted = if last <= t && t - last > p.forget { 0 } else { failures };")]),
    ("the limiter's clock follows a clock that steps back",
     [(L, "        let later = if now > self.clock { now } else { self.clock };", "        let later = now;")]),
    ("eviction takes an entry that is still busy for a millisecond",
     [(L, "        if wait == 0 {\n            return Ok(i);", "        if wait <= 1 {\n            return Ok(i);")]),
    ("Retry-After rounds down",
     [(L, "        let seconds = if self.wait_ms % 1000 > 0 { whole + 1 } else { whole };", "        let seconds = if self.wait_ms % 1000 > 500 { whole + 1 } else { whole };")]),
    ("a full table still takes a new key",
     [(L, "                if self.entries.len() < self.capacity {", "                if self.entries.len() <= self.capacity {")]),
    ("the spec itself allows n + 1, and the code follows it (the window theorem refuses)",
     [(S, "sw_ok n w log now = ltb (length (live w (sw_time log now) log)) n", "sw_ok n w log now = ltb (length (live w (sw_time log now) log)) (n + 1)"),
      (L, "    if inside.len() < n {", "    if inside.len() <= n {")]),
]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)
results = []
for name, edits in MUTANTS:
    shutil.rmtree(MOD + "/ratelimit", ignore_errors=True)
    os.makedirs(MOD + "/ratelimit")
    for part in ("src", "specs", "proofs"):
        shutil.copytree(os.path.join(SRC, part), os.path.join(MOD, "ratelimit", part))
    shutil.copy(os.path.join(SRC, "BUILD.bazel"), os.path.join(MOD, "ratelimit", "BUILD.bazel"))
    for rel, old, new in edits:
        p = os.path.join(MOD, "ratelimit", rel)
        s = open(p).read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", name, "in", rel); sys.exit(2)
        open(p, "w").write(s.replace(old, new))
    r = subprocess.run([BAZEL, "build", "//ratelimit:cascabel_ratelimit"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    lines = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or (l.startswith("error:") and "has goals" not in l)]
    refused = r.returncode != 0
    results.append(refused)
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    for g in lines[:2]:
        print("    " + g[:220])
shutil.rmtree(MOD + "/ratelimit", ignore_errors=True)
print(f"{sum(results)} of {len(results)} planted bugs refused")
sys.exit(0 if all(results) else 1)
