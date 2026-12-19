#!/usr/bin/env python3
"""Writes status.json from real results: proof-results.json (scripts/prove.sh: the verified
build's exit status, its axioms and unproved modules, the planted bugs) and the self-check's
counts (crypto_check --status) and the broken/ demos refused (check-with-rattle.sh).

`proved` lists every contract clause in the plain-Rattle modules (src/*.rt without
#![dialect(Rust)]) when the build exited 0 with no axioms and no unproved module; otherwise
they are all `open`.  Usage: status.py SELFCHECK.json BROKEN.json > status.json
"""
import json, os, re, sys
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
selfcheck = json.load(open(sys.argv[1]))
broken = json.load(open(sys.argv[2]))
proof = json.load(open(os.path.join(here, "proof-results.json")))

clauses = []
for name in sorted(os.listdir(os.path.join(here, "src"))):
    if not name.endswith(".rt"):
        continue
    text = open(os.path.join(here, "src", name)).read()
    if "#![dialect(Rust)]" in text:
        continue
    module = name[:-3]
    fn, owner = None, None
    for line in text.splitlines():
        m = re.match(r"impl(?:<[^>]*>)? (?:\w+(?:<[^>]*>)? for )?(\w+)", line)
        if m:
            owner = m.group(1)
        if re.match(r"(?:pub(?:\(crate\))? )?fn ", line):
            owner = None
        m = re.match(r"\s*(?:pub(?:\(crate\))? )?fn (\w+)", line)
        if m:
            fn = (owner + "::" if owner else "") + m.group(1)
        m = re.match(r"\s*(requires|ensures)\s*(\w+)?\s*\{\s*(.*?)\s*\}\s*$", line)
        if m and fn:
            clauses.append(f"{module}::{fn} {m.group(1)}{' ' + m.group(2) if m.group(2) else ''} {{ {m.group(3)} }}")

ok = proof["build"]["exit"] == 0 and not proof["axioms"] and not proof["unproved_modules"]
mutants = proof.get("mutants") or []
tested = {k: v for k, v in selfcheck.items() if k != "failed"}
tested["self_check_failed"] = selfcheck["failed"]
tested["broken_demos_refused"] = broken["broken_refused"]
tested["planted_bugs_refused"] = sum(1 for m in mutants if m["refused"])
tested["planted_bugs_accepted"] = sum(1 for m in mutants if not m["refused"])
status = {
    "crate": "cascabel_crypto",
    "proved": clauses if ok else [],
    "open": [] if ok else clauses,
    "tested": tested,
    "axioms": proof["axioms"],
    "unproved_modules": proof["unproved_modules"],
    "rests_on_vectors": [
        "sha256/sha512 compute SHA-256/SHA-512", "HMAC, HKDF and PBKDF2 are those functions",
        "specs.block/specs.hchacha (the transcription of RFC 8439 §2.1-2.3 and the XChaCha draft) are the RFC's functions: the code is proved equal to them, the transcription is checked by the vectors",
        "poly1305 computes Poly1305 (its limbs do not wrap)",
        "open(seal(m)) = m, and a changed byte, tag, nonce or context is refused",
        "base64/hex decoders accept every encoder output (completeness)",
    ],
    "build": proof["build"], "proved_on": proof["date"],
}
print(json.dumps(status, indent=1))
