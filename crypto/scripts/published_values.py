import hashlib, hmac, struct, sys
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
from cryptography.hazmat.primitives.poly1305 import Poly1305
H=bytes.fromhex
def poly(k,m):
    p=Poly1305(k); p.update(m); return p.finalize().hex()
z16=bytes(16)
r1=H('01')+bytes(15); r2=H('02')+bytes(15)
cases=[
 (r2+z16, b'\xff'*16, '03000000000000000000000000000000'),
 (r2+b'\xff'*16, H('02')+bytes(15), '03000000000000000000000000000000'),
 (r1+z16, b'\xff'*16+H('f0ffffffffffffffffffffffffffffff')+H('11000000000000000000000000000000'), '05000000000000000000000000000000'),
 (r1+z16, b'\xff'*16+H('fbfefefefefefefefefefefefefefefe')+H('01010101010101010101010101010101'), '00000000000000000000000000000000'),
 (r2+z16, H('fdffffffffffffffffffffffffffffff'), 'faffffffffffffffffffffffffffffff'),
 (H('01000000000000000400000000000000')+z16, H('e33594d7505e43b90000000000000000')+H('3394d7505e4379cd0100000000000000')+z16+H('01000000000000000000000000000000'), '14000000000000005500000000000000'),
 (H('01000000000000000400000000000000')+z16, H('e33594d7505e43b90000000000000000')+H('3394d7505e4379cd0100000000000000')+z16, '13000000000000000000000000000000'),
]
for k,m,t in cases:
    print(poly(k,m)==t, k.hex(), m.hex(), t)
def ch(key,nonce,ctr,m):
    return Cipher(algorithms.ChaCha20(key, struct.pack('<I',ctr)+nonce),mode=None).encryptor().update(m)
print("block231", ch(bytes(range(32)), H('000000090000004a00000000'), 1, bytes(64)).hex())
sun=b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it."
print("ks242", ch(bytes(range(32)), H('000000000000004a00000000'), 1, sun).hex())
print("polykey262", ch(bytes(range(0x80,0xa0)), H('000000000001020304050607'), 0, bytes(32)).hex())
print("aead282", ChaCha20Poly1305(bytes(range(0x80,0xa0))).encrypt(H('070000004041424344454647'), sun, H('50515253c0c1c2c3c4c5c6c7')).hex())
for name,hf in (('256',hashlib.sha256),('512',hashlib.sha512)):
    cs=[(b'\x0b'*20,b'Hi There'),(b'Jefe',b'what do ya want for nothing?'),(b'\xaa'*20,b'\xdd'*50),(bytes(range(1,26)),b'\xcd'*50),(b'\xaa'*131,b'Test Using Larger Than Block-Size Key - Hash Key First'),(b'\xaa'*131,b'This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.')]
    for k,m in cs: print('hmac'+name, hmac.new(k,m,hf).hexdigest())
for m in [b'', b'abc', b'abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq', b'abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu', b'a'*1000000]:
    print('sha', len(m), hashlib.sha256(m).hexdigest(), hashlib.sha512(m).hexdigest())
