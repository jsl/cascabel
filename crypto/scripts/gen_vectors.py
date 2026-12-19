#!/usr/bin/env python3
"""Writes crypto/tests/differential.txt: random cases for every primitive, computed by
independent implementations (Python's hashlib and hmac, the `cryptography` package's
ChaCha20, Poly1305 and ChaCha20-Poly1305, and a direct Python HChaCha20 from the draft's
pseudocode), for the self-check to compare against. Before writing anything it checks those
implementations against published values (RFC 8439, RFC 4231, RFC 5869,
draft-irtf-cfrg-xchacha-03), so a wrong reference cannot slip in.

Line format (hex fields, `-` for empty):  ALG FIELD... EXPECTED
  sha256 MSG OUT | sha512 MSG OUT | hmac256 KEY MSG OUT | hmac512 KEY MSG OUT
  hkdf SALT IKM INFO LEN OUT | poly KEY MSG OUT | chacha KEY NONCE COUNTER MSG OUT
  aead KEY NONCE AD MSG OUT | xaead KEY XNONCE AD MSG OUT | b64 MSG STD URL
Deterministic (seeded), so the file is reproducible: python3 gen_vectors.py > ../tests/differential.txt
"""
import base64, hashlib, hmac, random, struct, sys
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
from cryptography.hazmat.primitives.poly1305 import Poly1305

def rotl(x, n): return ((x << n) | (x >> (32 - n))) & 0xffffffff
def qr(s, a, b, c, d):
    s[a] = (s[a] + s[b]) & 0xffffffff; s[d] = rotl(s[d] ^ s[a], 16)
    s[c] = (s[c] + s[d]) & 0xffffffff; s[b] = rotl(s[b] ^ s[c], 12)
    s[a] = (s[a] + s[b]) & 0xffffffff; s[d] = rotl(s[d] ^ s[a], 8)
    s[c] = (s[c] + s[d]) & 0xffffffff; s[b] = rotl(s[b] ^ s[c], 7)
def hchacha(key, n16):
    s = [0x61707865, 0x3320646e, 0x79622d32, 0x6b206574] + list(struct.unpack('<8I', key)) + list(struct.unpack('<4I', n16))
    for _ in range(10):
        qr(s,0,4,8,12); qr(s,1,5,9,13); qr(s,2,6,10,14); qr(s,3,7,11,15)
        qr(s,0,5,10,15); qr(s,1,6,11,12); qr(s,2,7,8,13); qr(s,3,4,9,14)
    return struct.pack('<8I', *(s[0:4] + s[12:16]))
def xaead(key, xn, ad, m):
    return ChaCha20Poly1305(hchacha(key, xn[:16])).encrypt(b'\0\0\0\0' + xn[16:], m, ad)
def chacha(key, nonce, counter, m):
    c = Cipher(algorithms.ChaCha20(key, struct.pack('<I', counter) + nonce), mode=None).encryptor()
    return c.update(m)
def poly(key, m):
    p = Poly1305(key); p.update(m); return p.finalize()
def hkdf(salt, ikm, info, n):
    prk = hmac.new(salt, ikm, hashlib.sha256).digest()
    out, t, i = b'', b'', 1
    while len(out) < n:
        t = hmac.new(prk, t + info + bytes([i]), hashlib.sha256).digest(); out += t; i += 1
    return out[:n]
H = bytes.fromhex
# Published values, checked first.
lad = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it."
k80 = bytes(range(0x80, 0xa0))
assert poly(H('85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b'), b'Cryptographic Forum Research Group').hex() == 'a8061dc1305136c6c22b8baf0c0127a9'
assert ChaCha20Poly1305(k80).encrypt(H('070000004041424344454647'), lad, H('50515253c0c1c2c3c4c5c6c7'))[-16:].hex() == '1ae10b594f09e26a7e902ecbd0600691'
assert hchacha(bytes(range(32)), H('000000090000004a0000000031415927')).hex() == '82413b4227b27bfed30e42508a877d73a0f9e4d58a74a853c12ec41326d3ecdc'
assert xaead(k80, H('404142434445464748494a4b4c4d4e4f5051525354555657'), H('50515253c0c1c2c3c4c5c6c7'), lad)[-16:].hex() == 'c0875924c1c7987947deafd8780acf49'
assert hmac.new(b'Jefe', b'what do ya want for nothing?', hashlib.sha256).hexdigest() == '5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843'
assert hkdf(H('000102030405060708090a0b0c'), b'\x0b' * 22, H('f0f1f2f3f4f5f6f7f8f9'), 42).hex() == '3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865'

rnd = random.Random(20261218)
def rb(n): return bytes(rnd.getrandbits(8) for _ in range(n))
def x(b): return b.hex() if b else '-'
lens = list(range(0, 70)) + [111, 112, 113, 127, 128, 129, 191, 192, 193, 255, 256, 257, 300, 1000]
out = []
for n in lens:
    m = rb(n)
    out.append(f"sha256 {x(m)} {hashlib.sha256(m).hexdigest()}")
    out.append(f"sha512 {x(m)} {hashlib.sha512(m).hexdigest()}")
    k = rb(rnd.choice([16, 20, 32, 64, 65, 128, 129, 131]))
    out.append(f"hmac256 {x(k)} {x(m)} {hmac.new(k, m, hashlib.sha256).hexdigest()}")
    out.append(f"hmac512 {x(k)} {x(m)} {hmac.new(k, m, hashlib.sha512).hexdigest()}")
    out.append(f"poly {x(k32 := rb(32))} {x(m)} {poly(k32, m).hex()}")
    key, nonce, ad = rb(32), rb(12), rb(rnd.choice([0, 1, 12, 16, 17, 40]))
    ctr = rnd.choice([0, 1, 7, 0xfffffff0])
    if ctr + (n + 63) // 64 <= 2**32:
        out.append(f"chacha {x(key)} {x(nonce)} {ctr} {x(m)} {x(chacha(key, nonce, ctr, m))}")
    out.append(f"aead {x(key)} {x(nonce)} {x(ad)} {x(m)} {ChaCha20Poly1305(key).encrypt(nonce, m, ad).hex()}")
    xn = rb(24)
    out.append(f"xaead {x(key)} {x(xn)} {x(ad)} {x(m)} {xaead(key, xn, ad, m).hex()}")
    out.append(f"b64 {x(m)} {base64.b64encode(m).decode() or '-'} {base64.urlsafe_b64encode(m).decode().rstrip('=') or '-'}")
for n in [0, 1, 31, 32, 33, 100, 8160]:
    salt, ikm, info = rb(rnd.choice([0, 13, 32, 80])), rb(rnd.choice([1, 22, 80])), rb(rnd.choice([0, 10, 80]))
    out.append(f"hkdf {x(salt)} {x(ikm)} {x(info)} {n} {x(hkdf(salt, ikm, info, n))}")
sys.stdout.write("\n".join(out) + "\n")
