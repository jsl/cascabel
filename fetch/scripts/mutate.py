#!/usr/bin/env python3
"""Planted bugs in cascabel_fetch and cascabel_webhook: each must make the verified build fail.

Copies fetch/ (without tests/, scripts/, examples/, broken/) into a second lane module (MOD,
default $CASCABEL_SCRATCH/lanes/lib-fetch/broken, which needs the lane's MODULE.bazel,
.bazelrc, .bazelversion and `core`, `authz` links), applies one mutation, runs
`bazel build` on the mutated crate, and reports. Exit 0 only if every mutant is refused.
"""
import os, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
from refusal import proof_refused
from planted import OwnCopy, build, stop
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-fetch/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
FETCH, HOOK = ("src/lib.rt", "//fetch:cascabel_fetch"), ("webhook/src/lib.rt", "//fetch/webhook:cascabel_webhook")
MUTANTS = [
    (FETCH, "reserved_v4 forgets 169.254.0.0/16 (cloud metadata)",
     "        || within(x, v4(169, 254, 0, 0), 65536)\n", ""),
    (FETCH, "public_v6 judges ::ffff:a.b.c.d as IPv6 (mapped loopback passes)",
     "    if ip / 4294967296 == 65535 {\n        return !reserved_v4((ip % 4294967296) as u32);\n    }\n", ""),
    (FETCH, "address_allowed lets every IPv6 address through",
     "    if internal {\n        return true;\n    }\n    if is_v6 {", "    if internal || is_v6 {\n        return true;\n    }\n    if is_v6 {"),
    (FETCH, "push_encoded passes '#' through into the request target",
     "b == 95 || b == 126 {\n            out.push(b);", "b == 95 || b == 126 || b == 35 {\n            out.push(b);"),
    (FETCH, "close-delimited body drops its size limit",
     "            if (input.len() as u64) > self.max - self.total {\n                self.failed = true;\n                return Err(FetchError::ResponseTooLarge);\n            }\n            push_all(out, input);", "            push_all(out, input);"),
    (FETCH, "header values may contain CR LF",
     "        if !is_value(value) {", "        if value.len() > 8192 {"),
    (HOOK, "verify compares lengths instead of the signature",
     "    if !ct_eq(expected.as_slice(), signature) {", "    if expected.len() != signature.len() {"),
    (HOOK, "verify accepts timestamps up to twice the tolerance in the future",
     "    if ts > now && ts - now > tol {", "    if ts > now && ts - now > tol + tol {"),
    (HOOK, "verify records the signer's time as the receive time",
     "        received_at: now,\n", "        received_at: ts,\n"),
]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel", "core", "authz"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(needs .bazelrc, .bazelversion, MODULE.bazel, core, authz)"); sys.exit(2)
only = sys.argv[1:]
results = []
copy = OwnCopy(os.path.join(MOD, "fetch"))
# The unchanged crates first and again at the end: if they are not proved, no refusal counts.
UNCHANGED = [(t, None, "", "") for t in sorted({m[0] for m in MUTANTS})]
for (path, target), name, old, new in UNCHANGED + MUTANTS + UNCHANGED:
    if only and name is not None and not any(o in name for o in only):
        continue
    copy.fill(SRC, ignore=("tests", "scripts", "examples", "broken", "shell"))
    if name is not None:
        p = os.path.join(copy.path, path)
        if not os.path.isfile(p):
            stop("missing file in copy: " + path)
        with open(p, encoding="utf-8") as fh:
            s = fh.read()
        if s.count(old) != 1:
            print("MUTANT DID NOT APPLY:", name); sys.exit(2)
        copy.write(path, s.replace(old, new))
    code, out = build(BAZEL, MOD, target)
    if name is None:
        if code != 0:
            print(out[-2000:]); print("ERROR: the unchanged crate is not proved here, so a refusal says nothing"); sys.exit(2)
        continue
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ") or "fails" in l]
    edited = os.path.normpath(os.path.join("fetch", path))
    found = proof_refused(code, out, target, edited=edited, module=MOD)
    refused = bool(found)
    results.append((name, refused))
    print(("REFUSED  " if refused else "ACCEPTED ") + name, flush=True)
    if refused:
        print("    refused by: " + ", ".join(found)[:300], flush=True)
    for g in goals[:2]:
        print("    " + g[:240], flush=True)
copy.remove()
print("mutants: %d refused of %d" % (sum(1 for r in results if r[1]), len(results)))
sys.exit(0 if results and all(r[1] for r in results) else 1)
