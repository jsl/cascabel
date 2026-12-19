# Cryptography (`crypto/`)

`cascabel_crypto` is the framework's symmetric cryptography: the primitives other libraries
and apps need, behind declarations a reviewer can read. The guide for app authors is
[crypto/USAGE.md](../crypto/USAGE.md); what is proved is
[crypto/PROOF-STATUS.md](../crypto/PROOF-STATUS.md).

## Purposes, not algorithms

An app declares each key by what it is for (`KeyDecl::encrypt_cookies`, `sign_tokens`,
`verify_webhooks`, `derive_keys`, `encrypt_at_rest`, `encrypt_ephemeral`). The purpose fixes
the algorithm and the Rust type the key loads as, so "which cipher" is never an app decision
and a cookie key cannot be used to sign (a type error). `describe_markdown` and the shell's
`describe_json` render the declaration; `check` refuses a name or setting used twice.

## Nonces

Nonce reuse is the classic way to break an AEAD, so no public function takes a nonce:

- `XKey` (XChaCha20-Poly1305) is for configured, long-lived keys. Each `seal` consumes a
  `Nonce` of 24 bytes from the OS; `Nonce` has no public constructor and no `Clone`, so a value
  cannot be written by hand or used twice. Random 192-bit nonces do not collide in practice.
- `SealingKey` (ChaCha20-Poly1305) uses a 64-bit counter, proved to advance on every seal and
  never to wrap. A counter restarts with the process, so a `SealingKey` is made only from a
  `FreshKey` (random, made in this process): the type rules out the configured-key restart
  that would repeat nonces.

Every seal takes a context (associated data) such as `b"session v1"`, so a value sealed for one
use is refused for another.

## TLS

Not here. Inbound TLS terminates in a reverse proxy; outbound TLS, when needed, is a separate
shell over vendored, audited C (see the libraries report). Writing TLS in Rattle now is too
large for the gain, and nothing in this crate should be used to assemble a protocol.

## Password hashing

PBKDF2-HMAC-SHA-256 with 600,000 iterations, in the same stored format as `cascabel_authz`
(each verifies the other's hashes). Argon2id (with BLAKE2b, RFC 9106) was not built in this
lane: the code is about 300 lines, but on this host the only independent check would be the
single RFC 9106 vector (no Argon2 implementation is installed to compare against), and its
data-dependent memory indexing would roughly double the proof work. PBKDF2 stays the
documented password hash until an Argon2id crate can be held to the same standard.

## What is proved and what is not

Proved for every plain module: bounds, overflow, termination, totality; the codecs against
their specs (canonical decoding); `ct_eq`; the counter-nonce discipline and the sealed layout.
ChaCha20 and HChaCha20 are proved equal to a transcription of RFC 8439 §2.1–2.4 in
`crypto/specs/Lib.antt` (block function and key-stream xor). Not proved: that SHA-2, HMAC,
HKDF and Poly1305 are those functions, and that `open(seal(m)) = m` with tampering refused.
Those rest on published vectors, 763 differential cases against independent implementations,
and exhaustive single-bit tamper tests. The next step is Poly1305: a spec as arithmetic modulo
2^130 − 5 and a proof that the 26-bit-limb code computes it; with that, the AEAD round trip
follows from the ChaCha20 result plus an `xor_bytes` involution lemma.

## Consolidating with `authz`

`authz/src/lib.rt` carries its own SHA-256, HMAC-SHA-256, PBKDF2, `ct_eq` and hex. They are
the same algorithms and formats (the crypto self-check compares them), so the plan is:

1. Move the lemmas `authz` needs about hex (`hex-append`, `hex-length`, `hex-take`,
   `hex-take-split`, `mismatches-zero`) into `crypto/specs/` (a crate's `proofs/` cannot be
   imported by another crate).
2. Make `cascabel_authz` depend on `cascabel_crypto`; replace its `sha256`, `Hmac`,
   `hmac_sha256`, `pbkdf2_sha256`, `ct_eq`, `hex_encode`/`hex_decode` with re-exports or thin
   wrappers (`Hmac` becomes `HmacKey`; `Hmac::new` accepted any key length, `HmacKey::new`
   refuses under 16 bytes, which the board's `SESSION_KEY` already meets), and its specs
   `hex`/`mismatches` with crypto's.
3. Keep in `authz` what is about access: the policy, `Allowed`, `Tenant`, sessions and the
   signed-token format (`seal`/`unseal` over `HmacKey`), and `Secret`.
4. Re-run both verified builds and both mutant sets; nothing in `authz`'s contracts changes.
