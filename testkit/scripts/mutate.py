#!/usr/bin/env python3
"""Planted bugs: each must be refused by the verified build.

Copies testkit/ into a second lane module (MOD, default
$CASCABEL_SCRATCH/lanes/lib-testkit/proof/mutant, with MODULE.bazel, .bazelrc and
.bazelversion copied from the main lane module), applies one change at a time to the copy's
src/lib.rt, runs `bazel build //testkit:cascabel_testkit`, and prints REFUSED (with the first
goal named), ACCEPTED, or SKIPPED if the text to change is not in the source exactly once.
Exit 1 if any mutant was accepted or skipped, 2 if there is none to try, if the unchanged copy
is not proved (it is built first, and again at the end), or if a build fails without naming a
refused proof. Nothing in MOD is replaced: a testkit/ folder there, or a module file or
db/schema link that is not LANE's or this checkout's, ends the script with 2. The worktree is
never modified.
"""
import filecmp, os, re, shutil, subprocess, sys

kit = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(kit)), "tools/evidence"))
from refusal import proof_refused
import planted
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
    copy = planted.OwnCopy(os.path.join(mod, "testkit"))
    for f in ["MODULE.bazel", ".bazelrc", ".bazelversion", "MODULE.bazel.lock", "user.bazelrc"]:
        there, wanted = os.path.join(mod, f), os.path.join(lane, f)
        if os.path.exists(wanted) and not os.path.lexists(there):
            shutil.copy(wanted, there)
        elif os.path.exists(wanted) and f != "MODULE.bazel.lock" and not (
                os.path.exists(there) and filecmp.cmp(wanted, there, shallow=False)):
            planted.stop("%s is not %s; this script does not replace it: remove it, or set MOD to another folder" % (there, wanted))
    schema, link = os.path.join(os.path.dirname(os.path.realpath(kit)), "db", "schema"), os.path.join(mod, "db", "schema")
    if not os.path.lexists(link):
        os.symlink(schema, link)
    elif os.path.realpath(link) != schema:
        planted.stop("%s is not a link to %s; this script does not replace it: remove it, or set MOD to another folder" % (link, schema))
    copy.fill(kit, ignore=("shell", "tests", "examples", "broken", "*.md", "status.json"))
    return copy

def build(edited=None):
    code, text = planted.build(bazel, mod, "//testkit:cascabel_testkit")
    found = []
    if edited is not None:
        found = proof_refused(code, text, "//testkit:cascabel_testkit", edited=edited, module=mod)
    elif code != 0:
        print(text[-2000:], flush=True)
    goal = re.search(r"goal ([^\s,]+), line (\d+)", text)
    err = re.search(r"error: `([^`]+)` has goals", text)
    return code, found, (f"{err.group(1) if err else '?'}: goal {goal.group(1)}, line {goal.group(2)}" if goal else (text.strip().splitlines() or ["?"])[-1])

if not MUTANTS:
    print("ERROR: there is no planted bug to try", file=sys.stderr)
    sys.exit(2)
copy = setup()
src_path = os.path.join(copy.path, "src", "lib.rt")
if not os.path.isfile(src_path):
    planted.stop("missing file in copy: src/lib.rt")
with open(src_path, encoding="utf-8") as fh:
    orig = fh.read()
code, _, why = build()
print(("BASELINE proved" if code == 0 else "BASELINE FAILS: " + why), flush=True)
if code != 0:
    sys.exit(2)
accepted = skipped = tried = 0
for name, old, new in MUTANTS:
    if orig.count(old) != 1:
        print(f"SKIPPED  {name} (pattern found {orig.count(old)} times)", flush=True)
        skipped += 1
        continue
    tried += 1
    copy.write("src/lib.rt", orig.replace(old, new))
    code, found, why = build(edited="testkit/src/lib.rt")
    if code == 0:
        accepted += 1
        print(f"ACCEPTED {name}", flush=True)
    else:
        print(f"REFUSED  {name:50} {why}", flush=True)
        print("    refused by: " + ", ".join(found)[:300], flush=True)
if tried:
    copy.write("src/lib.rt", orig)
    if build()[0] != 0:
        planted.stop("the unchanged crate is not proved any more at the end, so no refusal counts")
copy.remove()
subprocess.run([bazel, "shutdown"], cwd=mod, capture_output=True)
sys.exit(1 if accepted or skipped else 0)
