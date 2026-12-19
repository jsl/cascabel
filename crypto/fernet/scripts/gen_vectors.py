#!/usr/bin/env python3
"""Test data for cascabel_fernet from an independent implementation (pyca/cryptography).

    PY=python3   (any interpreter with `cryptography` installed)
    $PY -I crypto/fernet/scripts/gen_vectors.py differential [SEED] [N] > crypto/fernet/tests/differential.txt
    $PY -I crypto/fernet/scripts/gen_vectors.py invalid

`differential` writes N (default 300) random Fernet cases plus AES-128 block and CBC cases,
one per line:
    aes    KEY PT CT                 (hex; AES-128 ECB of one block)
    cbc    KEY IV PT CT              (hex; whole blocks, no padding)
    fernet KEYTEXT IV NOW PT TOKEN   (key text and token as written; IV/PT hex; NOW decimal; PT "-" if empty)
`invalid` prints the derived invalid.json cases (see src/vectors.rs) as Rust constants.
No network, nothing installed: run with an interpreter that already has `cryptography`.
"""
import base64, os, random, sys
from cryptography.fernet import Fernet
from cryptography.hazmat.primitives import hashes, hmac, padding
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes


def aes_ecb(key, block):
    e = Cipher(algorithms.AES(key), modes.ECB()).encryptor()
    return e.update(block) + e.finalize()


def cbc(key, iv, data):
    e = Cipher(algorithms.AES(key), modes.CBC(iv)).encryptor()
    return e.update(data) + e.finalize()


def sign(key32, data):
    h = hmac.HMAC(key32[:16], hashes.SHA256())
    h.update(data)
    return h.finalize()


def token_from_parts(key32, ts, iv, ciphertext, tag=None):
    body = b"\x80" + ts.to_bytes(8, "big") + iv + ciphertext
    return base64.urlsafe_b64encode(body + (tag if tag is not None else sign(key32, body))).decode()


def differential(seed, n):
    rng = random.Random(seed)
    rb = lambda k: bytes(rng.getrandbits(8) for _ in range(k))
    for _ in range(100):
        k, p = rb(16), rb(16)
        print("aes", k.hex(), p.hex(), aes_ecb(k, p).hex())
    for _ in range(60):
        k, iv, p = rb(16), rb(16), rb(16 * rng.randint(1, 5))
        print("cbc", k.hex(), iv.hex(), p.hex(), cbc(k, iv, p).hex())
    for i in range(n):
        key = base64.urlsafe_b64encode(rb(32))
        iv = rb(16)
        now = rng.choice([0, 1, 499162800, 1700000000, rng.getrandbits(32), rng.getrandbits(63)])
        plen = rng.choice([0, 1, 15, 16, 17, 31, 32, 33, rng.randint(0, 120)])
        pt = rb(plen)
        tok = Fernet(key)._encrypt_from_parts(pt, now, iv).decode()
        print("fernet", key.decode(), iv.hex(), now, pt.hex() or "-", tok)


def invalid():
    # The spec's fixed inputs (generate.json / verify.json): this secret, IV 0..15, and
    # 1985-10-26T01:20:00-07:00 = 499162800.
    secret = "cw_0x689RpI-jtRR7oE8h_eQsKImvJapLeSbXpwF4e4="
    key32 = base64.urlsafe_b64decode(secret)
    iv = bytes(range(16))
    ts = 499162800
    f = Fernet(secret)
    good = f._encrypt_from_parts(b"hello", ts, iv)
    body = base64.urlsafe_b64decode(good)
    pad = padding.PKCS7(128).padder()
    ct = cbc(key32[16:], iv, pad.update(b"hello") + pad.finalize())
    cases = []
    # incorrect mac: the last tag byte changed.
    bad_tag = bytearray(body); bad_tag[-1] ^= 1
    cases.append(("incorrect mac", base64.urlsafe_b64encode(bytes(bad_tag)).decode(), ts + 1, 60, "Forged"))
    # too short: version, timestamp, IV and a tag, no ciphertext block.
    short = body[:25] + body[-32:]
    cases.append(("too short", base64.urlsafe_b64encode(short).decode(), ts + 1, 60, "Malformed"))
    # invalid base64: characters outside the alphabet.
    cases.append(("invalid base64", "%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%", ts + 1, 60, "Malformed"))
    # payload size not multiple of block size: 17 ciphertext bytes (long enough to pass the
    # minimum length), correctly signed, so only the whole-block check refuses it.
    cases.append(("payload size not multiple of block size", token_from_parts(key32, ts, iv, ct + ct[:1]), ts + 1, 60, "Malformed"))
    # payload padding error: a block whose plaintext ends in 0x00, correctly signed.
    ct_bad = cbc(key32[16:], iv, b"hello" + b"\x00" * 11)
    cases.append(("payload padding error", token_from_parts(key32, ts, iv, ct_bad), ts + 1, 60, "BadPadding"))
    # far-future timestamp: ten hours ahead of now, correctly signed.
    cases.append(("far-future TS (unacceptable clock skew)", token_from_parts(key32, ts + 36000, iv, ct), ts + 1, 60, "NotYetValid"))
    # expired TTL: the good token read 90 s later with a 60 s TTL.
    cases.append(("expired TTL", good.decode(), ts + 90, 60, "Expired"))
    # incorrect IV: the last IV byte changed and the token re-signed; in CBC that byte is
    # xored into the last padding byte, so the padding comes out wrong.
    iv2 = iv[:15] + bytes([iv[15] ^ 1])
    cases.append(("incorrect IV (causes padding error)", token_from_parts(key32, ts, iv2, ct), ts + 1, 60, "BadPadding"))
    # Each is refused by the reference implementation as well.
    for name, tok, now, ttl, _ in cases:
        try:
            f.decrypt_at_time(tok.encode(), ttl, now)
            raise SystemExit("reference ACCEPTED invalid case: " + name)
        except Exception as e:
            if type(e).__name__ not in ("InvalidToken",):
                raise
    print("// Derived from invalid.json's case names by scripts/gen_vectors.py (pyca/cryptography refuses each).")
    print("const INVALID: [(&str, &str, u64, u64, &str); %d] = [" % len(cases))
    for name, tok, now, ttl, why in cases:
        print('    ("%s", "%s", %d, %d, "%s"),' % (name, tok, now, ttl, why))
    print("];")


if __name__ == "__main__":
    what = sys.argv[1] if len(sys.argv) > 1 else "differential"
    if what == "differential":
        differential(int(sys.argv[2]) if len(sys.argv) > 2 else 20261219, int(sys.argv[3]) if len(sys.argv) > 3 else 300)
    elif what == "invalid":
        invalid()
    else:
        raise SystemExit(__doc__)
