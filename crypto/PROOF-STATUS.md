# cascabel_crypto: proof status

`crypto/src/` is one crate: nine plain-Rattle modules (`ct`, `codec`, `sha2`, `mac`, `chacha`,
`poly`, `aead`, `keys`, `declare`; about 2,200 lines) and two Rust-dialect modules
(`random.rt`, marked `#![dialect(Rust)]`: getrandom and settings; `vectors.rs`: the published
vectors). The contracts are against `crypto/specs/Lib.antt`; the answers are in
`crypto/proofs/` (four files, about 400 lines) with no axioms, no postulates, no holes and
nothing marked unproved. The committed `status.json` is written by `tools/agent/check crypto --write-status`
and lists every function. `check-with-rattle.sh` overwrites it with the output of `scripts/status.py`, which lists every
clause and takes the proof from the results below.

## What the checker accepted

Run from a lane module that symlinks `crypto/` (`$CASCABEL_SCRATCH/lanes/lib-crypto/proof/module`,
with the `MODULE.bazel`, `.bazelrc` and `.bazelversion` of the other lanes), following
`docs/building.md`, by `crypto/scripts/prove.sh`:

```
bazel run //crypto:cascabel_crypto.dev -- --threads 6
  cascabel_crypto passes its trial, given --threads 6. Only a build checks the rest, and gives a verdict.
bazel build //crypto:cascabel_crypto
  INFO: Build completed successfully, 51 total actions        (exit 0; about 8 s warm)
bazel aquery 'mnemonic("RattleTheorem", //crypto:cascabel_crypto)'
  no --axiom, no --unproved-module
```

The recorded run of 2026-12-31 has `"seconds": 0` for this build: the crate was unchanged, and Bazel took its proof from a
disk cache.

| Module | Proved (checked by `bazel build`) |
|---|---|
| all plain modules | Every index in bounds, no arithmetic overflow, no cast that does not fit, every loop terminates (a measure for each), every function `#[total]`, every `requires` of every call (including calls from the two Rust-dialect modules) |
| `ct` | `ct_eq`: `result ≡ true ↔ a ≡ b` (via `specs.mismatches`) |
| `codec` | `hex_encode`: `≡ specs.hex`, length `2n`, `canonical` (`specs.hex_ok result ≡ true`: lowercase hex bytes `'0'..'9'` / `'a'..'f'`), and `round_trip` (`specs.hex_decode_spec result ≡ Some bytes`). `hex_decode`: `canonical` (`Some b → hex b ≡ text`), `complete` (`None ↔ specs.hex_ok text ≡ false`), `exact` (`≡ specs.hex_decode_spec text`), and `round_trip` (`specs.all_bytes b ≡ true → text ≡ hex b → result ≡ Some b`); `specs/Lib.antt` exports `hex-is-hex_ok`, `hex_decode_spec-hex`, `hex-injective`, `each-bytes`. `b64_char`, `b64_value`, the two tails and `b64_encode` `≡ specs.b64 url` for both alphabets (`base64_encode`, `base64url_encode`). `b64_decode` canonical: `Some b → specs.b64 url b ≡ text`, so `=`/no-`=`, the other alphabet and non-zero padding bits are refused. The base64 proof is by construction: decode loosely, encode again, compare with `ct_eq` |
| `keys` | `SealingKey::seal`: on `Ok v`, `take 12 v ≡ 0∷0∷0∷0∷le8 next`, `next` becomes `next + 1`, `length v ≡ length m + 28`; on `Err` the counter does not move; at `2^64 − 1` it refuses (the `+ 1` cannot overflow). So the nonces of one `SealingKey` are distinct. `XKey::seal`: `take 24 v ≡ nonce`, `length v ≡ length m + 40`. Both `open`s: `length p + overhead ≡ length sealed`. `Tag::new` (`result.bytes ≡ bytes`), `Tag::as_bytes` (`result.now ≡ self.now.bytes`), `Tag::to_hex` (`≡ specs.hex`, length `2n`, `hex_ok`), `Tag::to_base64url` (`≡ specs.b64 true`), `Tag::ct_eq ↔` equality. `counter_nonce ≡ 0000 ‖ le8` |
| `mac` | `HmacKey::sign`: `length result.bytes ≡ 32` (`HmacKey512::sign`: 64); `HmacKey::verify` true → tag is 32 bytes (`HmacKey512`: 64); `verify_hex` true → 64 lowercase hex chars (`length ≡ 64` and `specs.hex_ok`). Output lengths of `hmac_sha256` (32), `hmac_sha512` (64), `pbkdf2_sha256` (32), `expand_raw` (exactly `len`, which `requires len ≤ 8160`) |
| `sha2` | Output lengths 32 and 64; `push_be32`/`push_be64` `≡ specs.be4/be8` |
| `chacha` | **Functional.** `block(key, ctr, nonce) ≡ specs.block key ctr nonce` and `hchacha(key, nonce) ≡ specs.hchacha key nonce`, where `specs/Lib.antt` transcribes RFC 8439 §2.1–2.3 (quarter round on words mod 2^32 with `core`'s `rotate_left`, the column and diagonal double round, ten double rounds, the initial state, the final addition, little-endian output) and draft-irtf-cfrg-xchacha-03 §2.2. `xor(key, ctr, nonce, data) ≡ specs.xor_bytes data (specs.keystream key ctr nonce ⌈n/64⌉)` (§2.4), length `n`, given `counter + blocks ≤ 2^32` (callers prove it from `MAX_MESSAGE`). `load_le32 ≡ specs.word_at` |
| `poly`, `aead` | `poly1305` 16 bytes; `seal` length `m + 16`; `push_le32`/`push_le64 ≡ specs.le4/le8` |

## Planted bugs: the build must refuse each

`crypto/scripts/mutate.py` copies the crate into a second lane module, applies one change, runs
`bazel build`, restores, and writes `mutants.json` (a full run of `prove.sh` copies it into `proof-results.json`):

```
REFUSED  ct_eq misses bytes that differ by 128             grind finds no proof (ct_eq loop step)
REFUSED  hex_decode accepts upper case                     goal returns: result ≡ specs.hex_value c
REFUSED  base64url writes + for 62                         goal returns: result ≡ specs.b64_char url v
REFUSED  base64 decoder skips the canonical re-encoding    goal returns-clause-canonical
REFUSED  SealingKey::seal does not advance the counter     goal returns-clause-advances
REFUSED  SealingKey::seal uses the advanced counter        goal returns-clause-nonce
REFUSED  SealingKey::seal without the exhaustion check     goal overflow_add-next: next + 1 < 2^64
REFUSED  XKey::seal writes a zero nonce in front           goal returns-clause-nonce
REFUSED  XKey::seal without the message length check      goal xseal-body-requires
REFUSED  chacha20 xor runs one block too many              step fits: the key stream so far is no longer than the data
REFUSED  chacha20 quarter round rotates by 6 for 7          goal returns: result ≡ specs.quarter a b c d
REFUSED  chacha20 diagonal round takes the wrong word       goal returns: result ≡ specs.double_round s
REFUSED  chacha20 block skips one word's final addition     goal returns: result ≡ specs.block key ctr nonce
REFUSED  chacha20 xor reuses block 0's key stream           step bv: the block is made with the counter `counter + b`
REFUSED  HChaCha20 takes words 4-7 for 12-15                goal returns: result ≡ specs.hchacha key nonce
REFUSED  SHA-256 schedule reads one byte past the block    goal in_bounds-bytes
REFUSED  Poly1305 block buffer one byte short              goal loop-n-init (the invariant's 17-byte buffer)
REFUSED  HKDF expand allows one block more than 255        goal expand_raw-requires: len ≤ 8160
REFUSED  AEAD open accepts a value shorter than a tag      goal overflow_sub-len: 16 ≤ len
REFUSED  HmacKey::sign returns an empty tag                 goal returns: length result.bytes ≡ 32
REFUSED  Tag::as_bytes returns empty slice                  goal returns: result.now ≡ self.now.bytes
REFUSED  hex_decode always returns None                     goals of clauses complete, exact, round_trip at the early return
```

22 of 22 refused (`crypto/planted.json`, verified via `tools/agent/check crypto --planted`).

A bug counts only when a goal, or a step of a proof, cannot be proved: not when a name is missing or a type does not
fit in the text of a proof, and not when a tactic stops at its own limit. For three entries `refused_by` names what
has to fail, because each of them once failed, in part or only, for such a reason:

- `chacha20 xor reuses block 0's key stream`: `block-at` turns the step into an equation of two counters. It fails at
  `b` = 1, with 65 bytes of data.
- `chacha20 xor runs one block too many`: `omega` decides the steps about lengths. `fits` fails at `b` = 1, with one
  byte of data. The goals `cast-ks`, `overflow_add-ks`, `xor_chunk-requires` and `loop-b-smaller` are open as well.
- `hex_decode always returns None`: the early return for an odd length has no answer of its own, whose name would
  follow the condition in the code. The default tactic proves it by `hex_ok-odd` and `hex_decode_spec-odd`.

## Tested, not proved

A call's result is opaque in a proof beyond its `ensures`, and the specs hold no functional
model of SHA-2 or Poly1305 (as `ws/` with SHA-1 and `authz/` with SHA-256). So these rest on
tests in `crypto_check` (1,983 checks, `check-with-rattle.sh`):

- **SHA-2, HMAC, HKDF, PBKDF2 and Poly1305 compute the standard functions; and the ChaCha20
  transcription in `specs/Lib.antt` is RFC 8439's** (the code is proved equal to the
  transcription; that the transcription has no typo is what the RFC vectors check). 47 published vectors (`src/vectors.rs`):
  FIPS 180-4 SHA-256/512 including a million `a`s; RFC 4231 cases 1–4, 6, 7 for HMAC-SHA-256 and
  -512; RFC 5869 A.1–A.3; RFC 8439 §2.3.2, §2.4.2, §2.5.2, §2.6.2, §2.8.2 and the Poly1305
  reduction edge cases A.3 #5–#11; draft-irtf-cfrg-xchacha-03 §2.2.1 and A.3.1; RFC 4648 §10.
  763 differential cases at every length 0–69 and around block boundaries, against independent
  implementations (Python `hashlib`/`hmac`, the `cryptography` package, a Python HChaCha20),
  each of which `scripts/gen_vectors.py` first checks against the published values.
- **Poly1305's limbs do not wrap.** Its arithmetic is `wrapping_*`, so no overflow goal arises;
  that the standard 26-bit-limb bounds keep it from wrapping is the vectors' and edge cases' job.
- **`open(seal(m)) = m`, and any change is refused.** The ChaCha20 half is now one lemma away
  (`xor_bytes (xor_bytes d k) k ≡ d` with the proved `xor`); the open part is Poly1305, whose
  result is opaque, so `open` cannot be shown to recompute `seal`'s tag. For both keys, every length 0–200 tested:
  round trip; another context refused; every single-bit change (low and high bit of every
  byte) of nonce, ciphertext and tag refused (`Forged`); truncation and extension refused;
  another key refused. That a forgery is *infeasible* is Poly1305's security, not a property
  of this code; this library does not claim the cipher is secure.
- **Base64 decoders are complete** (`decode(encode b) = Some b`): 300 random round trips per codec and
  every 2-, 3- and 4-character base64(url) text over the alphabet plus `=` and `+` (`hex_decode(hex_encode b) = Some b` is now proved above).
- Password hashes: same format as `cascabel_authz`, cross-verified both ways; a stored hash
  under 600,000 iterations is `WeakHash`.
- Declarations: duplicates refused, the Markdown table and the JSON (`--review`), the typed load
  errors.

## Constant time: how it is argued

By construction and review, not by a contract (Rattle has no timing model, and nothing here
checks the compiled code): ChaCha20 and SHA-2 use only add, rotate, xor and fixed indices;
Poly1305 uses multiplies, shifts and masks on fixed limbs and selects the reduced value with
`ct_select_u64` (a mask, no branch); `ct_eq` visits every byte with no early exit (its
*result* is proved; its branch-freedom is read from the source). Every tag comparison goes
through `ct_eq`. The codecs branch on characters and are not constant time; they are used on
public text and on configured keys at start-up.

## Trusted

- The Rattle compiler and checker, and AnTT.
- `src/random.rt` (Rust dialect): getrandom(2) and environment variables.
- `cascabel_crypto_shell` (Rust dialect, the JSON describe): verified build passes (`//crypto/shell:cascabel_crypto_shell` `proved`, 0 axioms, 0 unproved modules), and the example's `--review` check passes.
- Zeroising on drop is best effort (`Key`'s `Drop` writes zeros; copies made by moves, the
  optimiser or the allocator are not covered).

## Reproduce

```
cd $CASCABEL_SCRATCH/lanes/lib-crypto/proof/module   # MODULE.bazel etc. + symlink crypto -> the worktree's crypto/
crypto/scripts/prove.sh                                 # trial, build, aquery, planted bugs -> proof-results.json
SKIP_MUTANTS=1 crypto/scripts/prove.sh                  # without the planted bugs; proof-results.json stays as it is
OUT=/some/scratch crypto/check-with-rattle.sh           # unproved build, self-check, example, broken/, status.json
```

`check-with-rattle.sh` proves nothing itself: `scripts/status.py` takes the proof from `proof-results.json`, and only if

- the `sources` there, a hash of `BUILD.bazel` and the source files in `src/`, `specs/`, `lemmas/` and `proofs/`, is
  that of the files that are here now. The committed file is the result of a full run on 2026-12-31 and names the
  sources of that day. When one of them changes, the status that this script writes lists nothing as proved until the
  result of a new full run is committed. `tools/agent/check crypto` does not read that file;
- there is no `proof-failed.json`. `prove.sh` writes it, in either kind of run, when the build fails or the proof has an
  axiom or an unproved module, and removes it in the next run that proves the crate without them. Git does not
  ignore it, so it shows in `git status`. It is not to be committed.
