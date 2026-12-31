#!/usr/bin/env python3
"""Planted bugs in cascabel_ratelimit: each must make `bazel build //ratelimit:cascabel_ratelimit` fail.

Copies the crate (src/, specs/, proofs/, BUILD.bazel) into a second lane module (MOD, default
$CASCABEL_SCRATCH/lanes/lib-ratelimit/broken, which needs MODULE.bazel, .bazelrc and
.bazelversion), applies one mutation (to the code, or to the spec and the code together),
builds, and reports. Exit 0 only if every mutant is refused.
"""
import os, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
from refusal import proof_refused
from planted import OwnCopy, build, stop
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
copy = OwnCopy(os.path.join(MOD, "ratelimit"))
# The unchanged crate first and again at the end: if it is not proved, no refusal counts.
for name, edits in [(None, [])] + MUTANTS + [(None, [])]:
    copy.fill(SRC, only=("src", "specs", "proofs", "BUILD.bazel"))
    for rel, old, new in edits:
        p = os.path.join(copy.path, rel)
        if not os.path.isfile(p):
            stop("missing file in copy: " + rel)
        with open(p, encoding="utf-8") as fh:
            s = fh.read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", name, "in", rel); sys.exit(2)
        copy.write(rel, s.replace(old, new))
    code, out = build(BAZEL, MOD, "//ratelimit:cascabel_ratelimit")
    if name is None:
        if code != 0:
            print(out[-2000:]); print("ERROR: the unchanged crate is not proved here, so a refusal says nothing"); sys.exit(2)
        continue
    lines = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or (l.startswith("error:") and "has goals" not in l)]
    edited = [os.path.normpath(os.path.join("ratelimit", rel)) for rel, _, _ in edits]
    found = proof_refused(code, out, "//ratelimit:cascabel_ratelimit", edited=edited, module=MOD)
    refused = bool(found)
    results.append(refused)
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    if refused:
        print("    refused by: " + ", ".join(found)[:300])
    for g in lines[:2]:
        print("    " + g[:220])
copy.remove()
print(f"{sum(results)} of {len(results)} planted bugs refused")
sys.exit(0 if results and all(results) else 1)
