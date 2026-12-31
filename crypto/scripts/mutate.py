#!/usr/bin/env python3
"""Planted bugs in cascabel_crypto: each must make `bazel build //crypto:cascabel_crypto` fail.

Copies this crate (without tests/, examples/, broken/, shell/, scripts/) into a second lane
module (MOD, default $CASCABEL_SCRATCH/lanes/lib-crypto/proof/broken, which needs the lane's
MODULE.bazel, .bazelrc and .bazelversion), applies one change, builds, and reports. Writes the
results as JSON to OUT (default: MOD/mutants.json) for scripts/status.py; what an earlier run
wrote there is removed first. Exit 0 only if every mutant is refused.
"""
import json, os, sys
SRC = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(SRC)), "tools/evidence"))
from refusal import no_old_result, proof_refused
from planted import OwnCopy, build, stop
MOD = os.environ.get("MOD", os.path.join(os.environ.get("CASCABEL_SCRATCH", os.path.expanduser("~/.cache/cascabel")), "lanes/lib-crypto/proof/broken"))
OUT = os.environ.get("OUT", os.path.join(MOD, "mutants.json"))
BAZEL = os.environ.get("BAZEL", "bazel")
no_old_result(OUT)
MUTANTS = [
    ("ct_eq misses bytes that differ by 128", "src/ct.rt",
     "differ += ((x + 256 - y) % 256 + 255) / 256;", "differ += ((x + 256 - y) % 128 + 127) / 128;"),
    ("hex_decode accepts upper case", "src/codec.rt",
     "    } else if c >= 97 && c <= 102 {\n        c - 87\n    } else {\n        16",
     "    } else if c >= 65 && c <= 70 {\n        c - 55\n    } else if c >= 97 && c <= 102 {\n        c - 87\n    } else {\n        16"),
    ("base64url writes + for 62", "src/codec.rt",
     "if url { 45 } else { 43 }", "if url { 43 } else { 43 }"),
    ("base64 decoder skips the canonical re-encoding check", "src/codec.rt",
     "    if !crate::ct::ct_eq(again.as_slice(), text) {\n        return None;\n    }\n", "    let _ = again;\n"),
    ("SealingKey::seal does not advance the counter", "src/keys.rt",
     "        self.next += 1;\n        let mut out: Vec<u8> = Vec::new();\n        push_all(&mut out, nonce.as_slice());",
     "        let mut out: Vec<u8> = Vec::new();\n        push_all(&mut out, nonce.as_slice());"),
    ("SealingKey::seal uses the advanced counter as the nonce", "src/keys.rt",
     "        let nonce = counter_nonce(self.next);\n        let body = aead::seal(self.key.expose(), nonce.as_slice(), context, plaintext);\n        self.next += 1;",
     "        self.next += 1;\n        let nonce = counter_nonce(self.next);\n        let body = aead::seal(self.key.expose(), nonce.as_slice(), context, plaintext);"),
    ("SealingKey::seal without the exhaustion check", "src/keys.rt",
     "        if self.next == 18446744073709551615 {\n            return Err(CryptoError::NonceExhausted);\n        }\n", ""),
    ("XKey::seal writes a zero nonce in front", "src/keys.rt",
     "        push_all(&mut out, n.as_slice());\n        push_all(&mut out, body.as_slice());\n        Ok(out)\n    }\n\n    /// The plaintext of a value `seal` made",
     "        push_all(&mut out, [0u8; 24].as_slice());\n        push_all(&mut out, body.as_slice());\n        Ok(out)\n    }\n\n    /// The plaintext of a value `seal` made"),
    ("XKey::seal without the message length check", "src/keys.rt",
     "        if plaintext.len() > aead::MAX_MESSAGE {\n            return Err(CryptoError::TooLong);\n        }\n        let n = nonce.bytes;",
     "        let n = nonce.bytes;"),
    ("chacha20 xor runs one block too many", "src/chacha.rt", "    while b < blocks {", "    while b <= blocks {"),
    ("chacha20 quarter round rotates by 6 for 7", "src/chacha.rt",
     "    let b2 = (b1 ^ c2).rotate_left(7);", "    let b2 = (b1 ^ c2).rotate_left(6);"),
    ("chacha20 diagonal round takes the wrong word", "src/chacha.rt",
     "    let d1 = quarter(c1[0], c2[1], c3[2], c0[3]);", "    let d1 = quarter(c1[0], c2[1], c3[2], c0[2]);"),
    ("chacha20 block skips the final addition of one word", "src/chacha.rt",
     "    push_le32(&mut out, x[5].wrapping_add(start[5]));", "    push_le32(&mut out, x[5]);"),
    ("chacha20 xor reuses block 0's key stream", "src/chacha.rt",
     "        let ks = block(key, counter + (b as u32), nonce);", "        let ks = block(key, counter, nonce);"),
    ("HChaCha20 takes words 4-7 for 12-15", "src/chacha.rt",
     "    push_le32(&mut out, x[12]);", "    push_le32(&mut out, x[4]);"),
    ("SHA-256 message schedule reads one byte past the block", "src/sha2.rt",
     "    while t < 16 {\n        let i = at + 4 * t;", "    while t < 17 {\n        let i = at + 4 * t;"),
    ("Poly1305 block buffer one byte short", "src/poly.rt", "let mut buf: [u8; 17] = [0; 17];", "let mut buf: [u8; 16] = [0; 16];"),
    ("HKDF expand allows one block more than 255", "src/mac.rt",
     "        if len > HKDF_MAX {\n            return Err(CryptoError::TooLong);\n        }\n        Ok(expand_raw(",
     "        if len > HKDF_MAX + 32 {\n            return Err(CryptoError::TooLong);\n        }\n        Ok(expand_raw("),
    ("AEAD open accepts a sealed value shorter than a tag", "src/aead.rt",
     "    if sealed.len() < TAG_LEN || sealed.len() - TAG_LEN > MAX_MESSAGE {",
     "    if sealed.len() - TAG_LEN > MAX_MESSAGE {"),
]
for f in (".bazelrc", ".bazelversion", "MODULE.bazel"):
    if not os.path.exists(os.path.join(MOD, f)):
        print("no lane module at", MOD, "(copy .bazelrc, .bazelversion, MODULE.bazel into it)"); sys.exit(2)
results = []
copy = OwnCopy(os.path.join(MOD, "crypto"))
# The unchanged crate first and again at the end: if it is not proved, no refusal counts.
for name, path, old, new in [(None, "", "", "")] + MUTANTS + [(None, "", "", "")]:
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
    code, out = build(BAZEL, MOD, "//crypto:cascabel_crypto")
    if name is None:
        if code != 0:
            print(out[-2000:]); print("ERROR: the unchanged crate is not proved here, so a refusal says nothing"); sys.exit(2)
        continue
    goals = [l.strip() for l in out.splitlines() if l.strip().startswith("goal ")]
    errs = [l.strip() for l in out.splitlines() if l.startswith("error")]
    edited = os.path.normpath(os.path.join("crypto", path))
    found = proof_refused(code, out, "//crypto:cascabel_crypto", edited=edited, module=MOD)
    refused = bool(found)
    first = (goals[:1] or errs[:1] or [""])[0]
    results.append({"mutant": name, "file": path, "refused": refused, "evidence": first[:200]})
    print(("REFUSED  " if refused else "ACCEPTED ") + name)
    if refused:
        print("    refused by: " + ", ".join(found)[:300])
    print("    " + first[:200])
copy.remove()
with open(OUT, "w", encoding="utf-8") as fh:
    json.dump(results, fh, indent=1)
sys.exit(0 if results and all(r["refused"] for r in results) else 1)
