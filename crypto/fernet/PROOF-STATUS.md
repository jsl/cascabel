# cascabel_fernet: proof status

`crypto/fernet/src/` is one crate: five plain-Rattle modules (`aes`, `cbc`, `b64`, `token`,
`declare`; about 1,100 lines) and two Rust-dialect modules (`random.rt`, OS randomness for IVs
and keys; `vectors.rs`, the test vectors). `shell/` (cascabel_fernet_shell: environment,
clock, review table) is a Rust-dialect crate of its own.

**Nothing in this crate is proved.** The contracts in `src/` (`requires`/`ensures` on lengths
in `cbc`, `token::open_parsed`, `aes::expand`, `UnixTime`) are **drafted**: an unproved build
does not read them, and the verified build has not passed. There are no loop invariants, no
specs and no answers yet; `proofs/Lib.antt` holds only the default tactic.

The contracts are also thin. Counting `requires`/`ensures` lines: `aes.rt` 2 (only the key
length of `expand`; nothing on `encrypt_block` or `decrypt_block`, whose `[u8; 16]` types
carry the block length), `cbc.rt` 9 (lengths only), `token.rt` 5, `b64.rt` 1, `declare.rt` 0.
There is no `specs/` transcription of FIPS-197. So "AES-128 and CBC/PKCS #7 with contracts"
is met only as drafted length contracts; AES and CBC correctness rests on tests (FIPS-197 and
SP 800-38A vectors, the differential cases and the pyca cross-check), not on any proof.

## What the verified build said

Run three times, from this worktree, with the shared disk cache (cascabel_crypto and the standard
library came from the cache, already proved):

```
flock $CASCABEL_SCRATCH/gaps/bazel.lock bazel build //crypto/fernet:cascabel_fernet
  run 1, no proofs/ at all:                 found 45 errors  ERROR: Build did NOT complete successfully
  run 2, proofs/Lib.antt (default tactic):  found 28 errors  (25 functions with unanswered goals)
  run 3, + `ensures long` on token::parse:  found 27 errors  ERROR: Build did NOT complete successfully
```

After run 3 these 25 functions still have unanswered goals: `aes::{add_round_key,
decrypt_block, encrypt_block, expand, inv_mix_columns, last_round_key, mix_columns,
Schedule::drop}`, `b64::{decode, encode}`, `cbc::{decrypt_blocks, encrypt_blocks,
load_block, pad, push_block, unpad, xor_block}`, `declare::{check, load_list, same_text}`,
`token::{load_be64, FernetKey::encrypt, FernetKey::from_base64url, FernetKey::open_parsed,
FernetKeys::decrypt}`. Every one of them has a loop. The `ensures long` clause added in run 3
type-checks and closed the `requires` of `open_parsed` at the call in `FernetKey::decrypt`;
the call inside `FernetKeys::decrypt`'s loop still needs an invariant. A failed build is not
evidence for the functions that had no goal left, so none is listed as proved.

The open goals are the routine obligations of plain Rattle, for every loop (`loop-*-init`,
`-preserved`, `-smaller`: no invariant or measure is written), the array indices that depend
on a loop counter (`in_bounds-*`), the additions and multiplications on loop counters
(`overflow_*`), and the `requires` of calls into `aes::expand`, `cbc::unpad` and
`token::open_parsed` (from `vectors.rs` too). The three open `returns` goals (the drafted length `ensures` of `cbc::pad`,
`encrypt_blocks` and `decrypt_blocks`) are open because their loops have no invariant, not
because the checker showed them false; until the build passes, that is not evidence either way.

What proving would add: no index out of bounds, no overflow and termination for AES, CBC and
the token parser, and the drafted length contracts. Functional correctness of AES against a
transcription of FIPS-197 (as cascabel_crypto does for ChaCha20) would be a further step.

## status.json

`status.json` is written by `tools/agent/check --fast --write-status` (run by
`check-with-rattle.sh`). `--fast` never runs the verified build, so its `verdict` is
`not_run` and its `commit` is the commit checked out when it ran (the commit before the one
that stores it). It does **not** record the three failed verified builds above; this file
is the only record of them. The last verified result is: fails (27 errors). `BUILD.bazel`
declares `//crypto/fernet:cascabel_fernet`, so a full `./verify.sh` will list it as failing
until the loop invariants are written.

## Enforced by types (unproved build; `broken/`, refused by the real compiler)

| Guarantee | How | Demo |
|---|---|---|
| One IV encrypts at most one token | `Iv` is moved into `encrypt` | `reuse_iv.rs` |
| IVs come only from the OS | `Iv` has no public field or constructor; `random::iv()` is the only maker | `fixed_iv.rs`, `iv_new.rs` |
| Keys are not printed or copied | `FernetKey` has no `Display`, `Debug`, `Clone` | `print_key.rs`, `copy_key.rs` |
| Keys are typed | `FernetKeys::new` and every encrypt/decrypt call take a `FernetKey`, not text. Key text is accepted only by the parsers `FernetKey::from_base64url`, `load_list` and `FernetKeyDecl::load`, which return a typed key or `BadKey`; the demo does not show more than that | `string_key.rs` |
| Every read states its age policy | `decrypt` takes a `Freshness`, made only by `unchecked()`/`max_age()` | `no_freshness.rs`, `forge_time.rs` |
| (not enforced) the clock is injected | `max_age(ttl, now)` and `UnixTime::from_seconds` are public, so any `now` can be passed without a `Clock`; using the shell's `Clock` is a convention | none |
| No unauthenticated decryption API | `aes` and `cbc` are crate-private | `raw_aes.rs` |
| A rotation is never empty | `FernetKeys` starts from one key; no other constructor | (by construction) |

`tools/agent/check crypto/fernet --fast`: 9 of 9 demos refused with the expected error.

## Tested (`check-with-rattle.sh`)

| What | Result |
|---|---|
| FIPS-197 A.1 (last round key), B, C.1 (AES-128, both directions) | pass |
| NIST SP 800-38A F.2.1/F.2.2 (CBC-AES128, four blocks, both directions) | pass |
| Fernet spec `generate.json`, `verify.json` | pass: token reproduced byte for byte |
| Fernet spec `invalid.json`: the eight case names, tokens re-derived | each refused with the expected typed reason |
| Strictness: unpadded, extra `=`, newline, standard alphabet, empty, version 0x81, TTL and skew edges | pass |
| 460 differential cases (100 AES, 60 CBC, 300 Fernet) from pyca/cryptography 50.0.2 (`tests/differential.txt`) | pass |
| Every one-character change, every truncation, 200 random strings, another key | refused |
| Rotation, declaration, errors, random key generation | pass |
| `tests/cross_check.py`: 3,000 fresh random pyca tokens read and re-made here, and 3,000 tokens made here read by pyca | 0 mismatches (seed printed each run) |
| `scripts/mutate.py`: 22 planted bugs (`planted-selfcheck.json`) applied to a copy; each must build and fail the self-check at the check it names in `refused_by` | 22 of 22 refused **by the self-check** (tested, not proved) |

There is no `planted.json`: that list is for bugs that a proof refuses, and no proof here
passes. So `tools/agent/check crypto/fernet --planted` exits 1 at its `verify` step, as the
full check does without `--planted`, and counts no planted bug.

About the vectors: `generate.json` and `verify.json` were written from memory of the
published files (no network here) and confirmed byte for byte by recomputing the token with
pyca/cryptography; FIPS-197 and SP 800-38A values were confirmed the same way. The
`invalid.json` tokens are **not** the published strings: they are re-derived by
`scripts/gen_vectors.py` from each case's name, with the spec's secret, IV and time, and
pyca/cryptography refuses every one. The independent implementation is pyca/cryptography
50.0.2 from an existing virtualenv on this machine (nothing was installed).

## Trusted

- cascabel_crypto (proved there): `HmacKey::verify` (constant-time comparison), the
  canonical base64url decoder, and `random::fill` (getrandom; Rust dialect, trusted).
- `random.rt` and `vectors.rs` (Rust dialect) and cascabel_fernet_shell: tested, not proved.
- Constant time: **AES here is not constant time** (S-box lookups indexed by secret bytes).
  The MAC comparison is cascabel_crypto's `ct_eq`; `cbc::unpad` visits the whole last block,
  but runs only after the MAC has passed. Nothing about timing is stated by a contract.
- Key material is wiped on drop (the AES schedule, the decoded key bytes): best effort, as in
  cascabel_crypto. The padded plaintext buffer inside `cbc::decrypt` is not wiped.
