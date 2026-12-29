#!/usr/bin/env python3
"""Planted bugs: each must be refused by the verified build.

Copies testkit/ into a second lane module (MOD, default
$CASCABEL_SCRATCH/lanes/lib-testkit/proof/mutant, with MODULE.bazel, .bazelrc and
.bazelversion copied from the main lane module), applies one change at a time to the copy's
src/lib.rt, runs `bazel build //testkit:cascabel_testkit`, and prints REFUSED (with the first
goal named), ACCEPTED, or SKIPPED if the text to change is not in the source exactly once.
Exit 1 if any mutant was accepted or skipped, 2 if there is none to try or the unchanged copy
is not proved. The worktree is never modified.
"""
import os, re, shutil, subprocess, sys

kit = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
lane = os.environ.get("LANE", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-testkit/proof/module"))
mod = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-testkit/proof/mutant"))
bazel = os.environ.get("BAZEL", "bazel")

MUTANTS = [
    ("below can return n itself", "self.next_u64() % n\n", "self.next_u64() % n + (if n < 18446744073709551615 { 1 } else { 0 })\n"),
    ("between draws one past hi", "lo + self.below(span + 1)", "lo + self.below(span + 1) / 2 * 2 + (if span > 1 { 1 } else { 0 })"),
    ("int_between widens the upper bound", "unbias(rng.between(bias(lo), bias(hi)))", "unbias(rng.between(bias(lo), bias(hi).saturating_add(1)))"),
    ("Shrink::record keeps the interval on a failure", "Shrink { lo: self.lo, hi: mid }", "Shrink { lo: self.lo, hi: self.hi }"),
    ("letters writes one letter too many", "        out.push((97 + r) as u8 as char);\n", "        out.push((97 + r) as u8 as char);\n        if i == 0 { out.push('a'); }\n"),
    ("typical_len ignores max", "let cap = if max - min > TYPICAL_LEN { min + TYPICAL_LEN } else { max };", "let cap = if min < 1000 { min + TYPICAL_LEN } else { max };"),
    ("valid_row returns the first candidate unchecked", "        if conforms(def, &values) {\n            return Some(values);", "        if conforms(def, &values) || t == 0 {\n            return Some(values);"),
    ("invalid_row keeps a conforming row", "if conforms(def, &row) { None } else { Some(row) }", "if conforms(def, &row) && at > 0 { None } else { Some(row) }"),
    ("expect hides a same-account refusal", "    } else if !same_account {\n        Expect::Hidden", "    } else if !same_account || !decision {\n        Expect::Hidden"),
    ("bias is off by one for negatives", "9223372036854775807 - below\n", "9223372036854775806 - below\n"),
]

def setup():
    os.makedirs(os.path.join(mod, "db"), exist_ok=True)
    for f in ["MODULE.bazel", ".bazelrc", ".bazelversion", "MODULE.bazel.lock", "user.bazelrc"]:
        if os.path.exists(os.path.join(lane, f)):
            shutil.copy(os.path.join(lane, f), os.path.join(mod, f))
    link = os.path.join(mod, "db", "schema")
    if not os.path.islink(link):
        os.symlink(os.path.join(os.path.dirname(kit), "db", "schema"), link)
    dst = os.path.join(mod, "testkit")
    if os.path.exists(dst):
        shutil.rmtree(dst)
    shutil.copytree(kit, dst, ignore=shutil.ignore_patterns("shell", "tests", "examples", "broken", "*.md", "status.json"))

def build():
    p = subprocess.run([bazel, "build", "//testkit:cascabel_testkit"], cwd=mod, capture_output=True, text=True)
    text = p.stdout + p.stderr
    goal = re.search(r"goal ([^\s,]+), line (\d+)", text)
    err = re.search(r"error: `([^`]+)` has goals", text)
    return p.returncode, (f"{err.group(1) if err else '?'}: goal {goal.group(1)}, line {goal.group(2)}" if goal else (text.strip().splitlines() or ["?"])[-1])

if not MUTANTS:
    print("ERROR: there is no planted bug to try", file=sys.stderr)
    sys.exit(2)
setup()
path = os.path.join(mod, "testkit", "src", "lib.rt")
orig = open(path).read()
code, why = build()
print(("BASELINE proved" if code == 0 else "BASELINE FAILS: " + why), flush=True)
if code != 0:
    sys.exit(2)
accepted = skipped = 0
for name, old, new in MUTANTS:
    if orig.count(old) != 1:
        print(f"SKIPPED  {name} (pattern found {orig.count(old)} times)", flush=True)
        skipped += 1
        continue
    open(path, "w").write(orig.replace(old, new))
    code, why = build()
    if code == 0:
        accepted += 1
        print(f"ACCEPTED {name}", flush=True)
    else:
        print(f"REFUSED  {name:50} {why}", flush=True)
open(path, "w").write(orig)
subprocess.run([bazel, "shutdown"], cwd=mod, capture_output=True)
sys.exit(1 if accepted or skipped else 0)
