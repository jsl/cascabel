#!/usr/bin/env python3
"""Planted bugs in cascabel_ws: each must make `bazel build //ws:cascabel_ws` fail.

Copies the ws crate (without tests/) into a second lane module (MOD, default
$CASCABEL_SCRATCH/proofs/cascabel-ws/broken, which needs the lane's MODULE.bazel, .bazelrc and
.bazelversion), applies one mutation, builds with BAZEL (default bazel), and reports. The copy is
removed at the end. Exit 0 only if every mutant is refused.
"""
import os, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
from refusal import proof_refused
from planted import OwnCopy, build, stop
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "proofs/cascabel-ws/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
MUTANTS = [
    ("parse_header accepts a 16-bit length that is not minimal",
     "        if len < 126 {\n            return Parsed::Refused(CLOSE_PROTOCOL);\n        }\n        size = 4;",
     "        size = 4;"),
    ("parse_header lets a fragmented control frame through",
     "    if opcode >= 8 && (!fin || short > 125) {", "    if opcode >= 8 && short > 125 {"),
    ("Assembler accepts text cut inside a character at the final fragment",
     "if s == UTF8_REJECT || (h.fin && s != UTF8_ACCEPT) {", "if s == UTF8_REJECT {"),
    ("close_code_ok accepts 1005",
     "(code >= 1000 && code <= 1003)", "(code >= 1000 && code <= 1005)"),
    ("base64_char maps 62 to '-' (the URL alphabet)",
     "    } else if v == 62 {\n        43", "    } else if v == 62 {\n        45"),
    ("unmask restarts the key every 3 bytes",
     "i = if i == 3 { 0 } else { i + 1 };", "i = if i == 2 { 0 } else { i + 1 };"),
]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)
results = []
copy = OwnCopy(os.path.join(MOD, "ws"))
# The unchanged crate first and again at the end: if it is not proved, no refusal counts.
for name, old, new in [(None, "", "")] + MUTANTS + [(None, "", "")]:
    copy.fill(SRC, ignore=("tests",))
    if name is not None:
        p = os.path.join(copy.path, "src/lib.rt")
        if not os.path.isfile(p):
            stop("missing file in copy: src/lib.rt")
        with open(p, encoding="utf-8") as fh:
            s = fh.read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", name); sys.exit(2)
        copy.write("src/lib.rt", s.replace(old, new))
    code, out = build(BAZEL, MOD, "//ws:cascabel_ws")
    if name is None:
        if code != 0:
            print(out[-2000:]); print("ERROR: the unchanged crate is not proved here, so a refusal says nothing"); sys.exit(2)
        continue
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
    found = proof_refused(code, out, "//ws:cascabel_ws", edited="ws/src/lib.rt", module=MOD)
    refused = bool(found)
    results.append((name, refused, goals[:2]))
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    if refused:
        print("    refused by: " + ", ".join(found)[:300])
    for g in goals[:2]:
        print("    " + g[:230])
copy.remove()
sys.exit(0 if results and all(r[1] for r in results) else 1)
