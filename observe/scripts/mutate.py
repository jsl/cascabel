#!/usr/bin/env python3
"""Planted bugs in cascabel_observe: the verified build must refuse each one.

Copies the pure crate (src/, specs/, proofs/, BUILD.bazel) into a second lane module (MOD,
default $CASCABEL_SCRATCH/lanes/lib-observe/broken, which needs a MODULE.bazel, .bazelrc,
.bazelversion and `json`, `authz` links like the proving module), applies one mutation, runs
`bazel build //observe:cascabel_observe`, and reports. A mutant is REFUSED when the build reports
a failed check of cascabel_observe itself (its contracts, theorem or typing); cascabel_json's own
open goals fail that build too, so the exit status alone says nothing. Exit 0 only if every mutant
is refused.
"""
import os, re, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-observe/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
MUTANTS = [
    ("line.rt", "push_text writes the text without escaping it (log injection)",
     "    let clean = ascii_only(text);\n    push_string(out, clean.as_slice());",
     "    let clean = ascii_only(text);\n    push_all(out, clean.as_slice());"),
    ("line.rt", "render_log writes a field name raw into the line",
     "        push_key(&mut body, name.as_bytes());",
     "        push_all(&mut body, name.as_bytes());\n        push_byte(&mut body, 58);"),
    ("line.rt", "a secret with a prefix redaction shows its first bytes",
     "            if secret {\n                omitted()\n            } else {\n                prefix(bytes, n)\n            }",
     "            prefix(bytes, n)"),
    ("line.rt", "a secret with a length redaction shows its length",
     "            if secret {\n                omitted()\n            } else {\n                let mut out",
     "            if false {\n                omitted()\n            } else {\n                let mut out"),
    ("line.rt", "prefix forgets the 4-byte cap",
     "    if keep > MAX_PREFIX as usize {\n        keep = MAX_PREFIX as usize;\n    }\n", ""),
    ("line.rt", "mask lets punctuation through",
     "    if (b >= 65 && b <= 90) || (b >= 97 && b <= 122) || (b >= 48 && b <= 57) {\n        b",
     "    if b >= 32 && b < 127 {\n        b"),
    ("line.rt", "a request id may contain a space",
     "|| (b >= 48 && b <= 57) || b == 45 || b == 95\n}",
     "|| (b >= 48 && b <= 57) || b == 45 || b == 95 || b == 32\n}"),
    ("metric.rt", "bucket_index puts a value equal to a bound in the next bucket",
     "while i < bounds.len() && bounds[i] < v {", "while i < bounds.len() && bounds[i] <= v {"),
    ("metric.rt", "observe counts in the bucket but not in the total",
     "        self.counts[i] += 1;\n        self.total += 1;", "        self.counts[i] += 1;"),
    ("metric.rt", "cumulative counts restart at every bucket",
     "            acc += c;\n            out.push(acc);", "            acc = c;\n            out.push(acc);"),
    ("metric.rt", "a label set may have 1,000 values",
     "    if n > MAX_SERIES {", "    if n > 1000 {"),
    ("health.rt", "health counts a missing check result as passing",
     "if critical[i] && !(i < ok.len() && ok[i]) {", "if critical[i] && i < ok.len() && !ok[i] {"),
    ("buffer.rt", "the buffer keeps a line past its capacity",
     "        if self.lines.len() < self.capacity {", "        if self.lines.len() <= self.capacity {"),
]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel", "json", "authz"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(needs", f + ")"); sys.exit(2)
only = sys.argv[1:]

def run(file=None, old=None, new=None):
    shutil.rmtree(MOD + "/observe", ignore_errors=True)
    shutil.copytree(SRC, MOD + "/observe",
                    ignore=shutil.ignore_patterns("tests", "scripts", "shell", "broken", "examples", "*.md", "*.json", "*.sh"))
    if file:
        p = MOD + "/observe/src/" + file
        s = open(p).read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", old[:60]); sys.exit(2)
        open(p, "w").write(s.replace(old, new))
    r = subprocess.run([BAZEL, "build", "//observe:cascabel_observe"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    refused = re.search(r"of //observe:cascabel_observe failed", out) is not None
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
    return refused, goals

# The control: the crate as written must pass its own checks (cascabel_json's goals are listed
# so that they can be left out below).
refused, upstream = run()
if refused:
    print("CONTROL FAILED: the unmutated crate is refused"); sys.exit(2)
print("control: the crate as written passes its own checks (%d upstream cascabel_json goals ignored)" % len(upstream))
upstream = set(upstream)
results = []
for file, name, old, new in MUTANTS:
    if only and not any(o in name for o in only):
        continue
    refused, goals = run(file, old, new)
    results.append((name, refused))
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    for g in [g for g in goals if g not in upstream][:2]:
        print("    " + g[:200])
shutil.rmtree(MOD + "/observe", ignore_errors=True)
print("%d of %d planted bugs refused" % (sum(1 for r in results if r[1]), len(results)))
sys.exit(0 if all(r[1] for r in results) else 1)
