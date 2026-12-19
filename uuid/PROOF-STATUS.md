# shed_uuid: proved vs tested

Pilot, 2026-12-19, Rattle `3237c1496bb7566637d2bacf51c67d8c984d4e56` (the commit pinned in
../MODULE.bazel). Contracts are `candidate-unreviewed`; there is no `CONTRACTS.lock`.

On 2026-12-19 the verified build (`bazel --batch build --jobs=4 --override_module=rattle=...
//uuid:shed_uuid`) passed: `tools/agent/check uuid --planted` reports **19 of 19 functions
proved, axioms: none, unproved modules: none**, and `verify.sh //uuid:shed_uuid` says
`proved | none | none`. All 4 bugs in `planted.json` were refused by the verified build. A
deliberately false statement of `digit-roundtrip` was also refused (so proofs/Lemmas.antt is
really checked). The self-check passed 140,344 checks and the Python differential 160,273
checks (seed 20261219), 0 failed.

## Proved (contracts in src/lib.rt against specs/Lib.antt, checked by the verified build)

"Proved" means `bazel build //uuid:shed_uuid` exited 0. Nothing more is claimed.

| Claim | Where |
|---|---|
| `hex_value c` ≡ `specs.hex_value c` (`0-9`, `a-f`, `A-F` and nothing else) | `hex_value` |
| `hex_digit n` ≡ `specs.hex_digit n` for `n < 16` (lower case only) | `hex_digit` |
| `order_u64`/`compare` ≡ `specs.order` / `specs.order128` on the (hi, lo) words | `order_u64`, `Uuid::compare` |
| `nil` is (0, 0), `max` is (2^64-1, 2^64-1); `is_nil`, `is_max`, `equals` are word equality | `Uuid::nil/max/is_nil/is_max/equals` |
| `version()` < 16 | `Uuid::version` |
| `parse` of a text whose length is not 36 is `Err(BadLength)` | `Uuid::parse` |
| `format` is 36 bytes; `push_to` appends exactly 36 bytes | `Uuid::format`, `push_to`, `push_hex4` |
| Every function is `#[total]`: it ends, no arithmetic overflow, out-of-bounds index or panic (this covers every `text[i]` in `parse` and every array index in `from_bytes`) | src/lib.rt |
| Spec lemma `digit-roundtrip`: `n < 16 → hex_value (hex_digit n) ≡ Some n` (one digit: format then parse gives back the value) | proofs/Lemmas.antt |
| Spec lemma `lower-digit-roundtrip`: `48 ≤ c ≤ 57 → hex_digit (c - 48) ≡ c` (decimal digits only: parse then format gives back the byte) | proofs/Lemmas.antt |

These two lemmas are about the **specs**, one digit at a time. They are the only part of
parse/format agreement that is proved. They are not a theorem about `Uuid::parse` or
`Uuid::format`.

The contracts are proved by the default tactic (`auto`) alone; the two lemmas by `grind`.
No new axioms, holes, trusted lemmas, `unproved` modules, exclusions, locks or baselines.

## Tested only (not proved)

| Claim | Where | Result |
|---|---|---|
| **parse/format agreement**: `parse(format(u)) == u` and `format(parse(t)) == lowercase(t)` for accepted `t` | `tests/self_check.rs` (20,000 seeded values, lower and upper case), `scripts/differential.py` | tested, 0 failures |
| `as_bytes(from_bytes(b)) == b` (the words are an exact 16-byte bijection) | `tests/self_check.rs`, 20,000 seeded values | tested |
| `parse` accepts exactly the canonical form, and refuses with the documented code and order | `vectors/good.txt` (8), `vectors/bad.txt` (18), self-check lists | tested |
| Agreement with Python's `uuid` module (gated by a strict canonical regex) on Python-generated values and mutations and on Rattle-generated inputs | `scripts/differential.py`, seed 20261219 | 160,273 checks, 0 failed |
| `compare` equals byte-wise lexicographic order; `equals` equals byte equality; `version` equals `byte6 >> 4`; variant table on byte 8 | `tests/self_check.rs` | tested |
| `hex_value` on all 256 bytes, `hex_digit` on all 16 nibbles | `tests/self_check.rs` | tested |
| `Uuid`'s words cannot be set from outside the crate | `broken/forge_uuid.rs` | refused (`has no visible field \`hi\``) |

## Not covered

- No contract says what `parse` returns for a 36-byte text, or what bytes `format` writes. The
  parse/format agreement theorem was **not** attempted at the contract level in this pilot:
  it needs a list-level spec of the canonical text and contracts linking `text[i]` and the
  shifted words to it. It is tested only (above).
- `from_bytes`, `as_bytes` and `variant` have no `ensures`; they are total, and tested.
- `Error::code` has no `ensures`; the codes are tested.
- The USAGE.md example is not compiled by any script.
- Only 4 planted bugs; there was no systematic mutation run (`tools/contracts/mutate.py`).
- `CONTRACTS.lock` does not exist; a person must review the contracts and adopt one.

## How to check

From the repository root (Bazel and the compiler as in ../docs/building.md):

```sh
CASCABEL_AGENT_OUT=$TMPDIR/uuid RATTLE_CHECKOUT=/path/to/rattle/rattle uuid/check-with-rattle.sh
FAST=1 CASCABEL_AGENT_OUT=$TMPDIR/uuid uuid/check-with-rattle.sh    # no verified build
```
