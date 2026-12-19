#!/usr/bin/env python3
"""Planted bugs in cascabel_ws: each must make `bazel build //ws:cascabel_ws` fail.
Copies the ws crate into broken/ws, applies one mutation, builds, restores."""
import os, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "proofs/cascabel-ws/broken")
BAZEL = "bazel"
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
results = []
for name, old, new in MUTANTS:
    shutil.rmtree(MOD + "/ws", ignore_errors=True)
    shutil.copytree(SRC, MOD + "/ws", ignore=shutil.ignore_patterns("tests"))
    p = MOD + "/ws/src/lib.rt"
    s = open(p).read()
    if s.count(old) != 1:
        print("MUTANT DID NOT APPLY:", name); sys.exit(2)
    open(p, "w").write(s.replace(old, new))
    r = subprocess.run([BAZEL, "build", "//ws:cascabel_ws"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
    refused = r.returncode != 0
    results.append((name, refused, goals[:2]))
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    for g in goals[:2]:
        print("    " + g[:230])
shutil.rmtree(MOD + "/ws", ignore_errors=True)
sys.exit(0 if all(r[1] for r in results) else 1)
