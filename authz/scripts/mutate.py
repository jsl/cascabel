#!/usr/bin/env python3
"""Planted bugs in cascabel_authz: each must make `bazel build //authz:cascabel_authz` fail.

Copies this crate (without tests/) into a second lane module (MOD, default
$CASCABEL_SCRATCH/lanes/authz/proof/broken, which needs the lane's MODULE.bazel, .bazelrc and
.bazelversion), applies one mutation, builds, and reports. Exit 0 only if every mutant is refused.
"""
import os, shutil, subprocess, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/authz/proof/broken"))
BAZEL = os.environ.get("BAZEL", "bazel")
MUTANTS = [
    ("decide allows by default (no rule matched)",
     "            return true;\n        }\n    }\n    false\n}", "            return true;\n        }\n    }\n    true\n}"),
    ("decide skips the tenant comparison",
     "    if subject.account != target.account {\n        return false;\n    }\n    let rules = policy.rules.as_slice();\n    for &r in rules {\n        if grants(&r, subject, target) {",
     "    let rules = policy.rules.as_slice();\n    for &r in rules {\n        if grants(&r, subject, target) {"),
    ("authorize skips the tenant comparison",
     "    if subject.account != target.account {\n        return None;\n    }\n",
     ""),
    ("grants ignores owner_only",
     "        && (!rule.owner_only || (target.owner > 0 && subject.principal == target.owner))",
     "        && (!rule.owner_only || target.owner > 0)"),
    ("grants lets any role through",
     "(rule.role == ANY_ROLE || rule.role == subject.role)", "(rule.role == ANY_ROLE || rule.role >= subject.role)"),
    ("ct_eq misses bytes that differ by 128",
     "differ += ((x + 256 - y) % 256 + 255) / 256;", "differ += ((x + 256 - y) % 128 + 127) / 128;"),
    ("hex_decode accepts upper case",
     "    } else if c >= 97 && c <= 102 {\n        c - 87", "    } else if c >= 65 && c <= 70 {\n        c - 55\n    } else if c >= 97 && c <= 102 {\n        c - 87"),
    ("open_session accepts a cookie at its expiry second",
     "if principal == 0 || expires <= now {", "if principal == 0 || expires < now {"),
    ("authorize records another object (0) in the evidence",
     "return Some(Allowed { subject, target, rule: r });",
     "return Some(Allowed { subject, target: Target { resource: target.resource, action: target.action, object: 0, account: target.account, owner: target.owner }, rule: r });"),
]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)
results = []
for name, old, new in MUTANTS:
    shutil.rmtree(MOD + "/authz", ignore_errors=True)
    shutil.copytree(SRC, MOD + "/authz", ignore=shutil.ignore_patterns("tests", "scripts"))
    p = MOD + "/authz/src/lib.rt"
    s = open(p).read()
    if s.count(old) != 1:
        print("MUTANT DID NOT APPLY:", name); sys.exit(2)
    open(p, "w").write(s.replace(old, new))
    r = subprocess.run([BAZEL, "build", "//authz:cascabel_authz"], cwd=MOD, capture_output=True, text=True)
    out = r.stdout + r.stderr
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
    refused = r.returncode != 0
    results.append((name, refused))
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    for g in goals[:2]:
        print("    " + g[:240])
shutil.rmtree(MOD + "/authz", ignore_errors=True)
sys.exit(0 if all(r[1] for r in results) else 1)
