#!/usr/bin/env python3
"""Writes status.json from real results: proof-results.json (scripts/prove.sh: the verified
build's exit status, its axioms and unproved modules, the planted bugs) and the self-check's
counts (crypto_check --status) and the broken/ demos refused (check-with-rattle.sh).

`proved` lists every contract clause in the plain-Rattle modules (src/*.rt without
#![dialect(Rust)]) when the build exited 0 with no axioms and no unproved module; otherwise
they are all `open`. They are `open` too when the result is not of the sources that are here now,
or lacks a part, or when there is a proof-failed.json: prove.sh did not prove the crate. The build,
its axioms and the planted bugs of the result are then not repeated either.
Usage: status.py SELFCHECK.json BROKEN.json > status.json
"""
import json, os, re, sys
sys.dont_write_bytecode = True   # nothing of ours in the checkout
from proof_sources import digest
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
selfcheck = json.load(open(sys.argv[1]))
broken = json.load(open(sys.argv[2]))

def read(name):
    """The object in the file NAME of this crate, or {} if there is none that can be read."""
    try:
        with open(os.path.join(here, name), encoding="utf-8") as f:
            found = json.load(f)
        return found if isinstance(found, dict) else {}
    except (OSError, ValueError):
        return {}

proof, why = read("proof-results.json"), None
if os.path.lexists(os.path.join(here, "proof-failed.json")):   # also if it cannot be read
    why = "scripts/prove.sh did not prove the crate (proof-failed.json)"
elif proof.get("sources") != digest() or not {"build", "axioms", "unproved_modules", "mutants", "date"} <= proof.keys():
    why = "proof-results.json is not a whole result of these sources; run scripts/prove.sh"
if why:
    print("crypto: %s. Nothing is listed as proved." % why, file=sys.stderr)
    # null: not known. It is not "no axioms".
    proof = {**{k: read("proof-failed.json").get(k) for k in ("build", "axioms", "unproved_modules")}, "mutants": "none run", "date": None}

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

ok = not why and proof["build"]["exit"] == 0 and not proof["axioms"] and not proof["unproved_modules"]
mutants = proof["mutants"]
tested = {k: v for k, v in selfcheck.items() if k != "failed"}
tested["self_check_failed"] = selfcheck["failed"]
tested["broken_demos_refused"] = broken["broken_refused"]
if isinstance(mutants, list) and mutants:
    tested["planted_bugs_refused"] = sum(1 for m in mutants if m["refused"])
    tested["planted_bugs_accepted"] = sum(1 for m in mutants if not m["refused"])
else:
    tested["planted_bugs"] = "none run"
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
