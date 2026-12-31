# cascabel_authz: proof status

`authz/src/lib.rt` is plain Rattle. All 39 of its public functions are `#[total]`, and
each carries the contract listed below. The contracts are drafted in `authz/specs/Lib.antt`.
Their answers are in `authz/proofs/` (four files, 1,041 lines, with no axioms, no postulates,
no holes, and nothing marked unproved).

## What the checker accepted

Run from a lane module that symlinks `authz/` (`$CASCABEL_SCRATCH/lanes/authz/proof/module`
with the shared `MODULE.bazel`, `.bazelrc` and `.bazelversion`), following
`docs/building.md`:

```
bazel run //authz:cascabel_authz.dev -- --threads 8
  cascabel_authz passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
bazel build //authz:cascabel_authz
  INFO: Build completed successfully, 51 total actions        (exit 0)
```

After `Secret::password_hash` was added, `bazel build //authz:cascabel_authz` was run again
and also exited 0 (9 actions).

| Function | Proved (checked by `bazel build`) |
|---|---|
| `decide` | `result ≡ specs.allowed rules subject target`: true exactly when the accounts are equal and some rule grants. With no rule it is false (deny by default). |
| `grants` | `≡ specs.grants`: resource, action, role (`ANY_ROLE` or equal), and owner when `owner_only`. |
| `authorize` | `None ↔ allowed ≡ false`. `Some a` carries this subject and target. |
| `Allowed` (ghost) | Every `Allowed` that exists has `grants rule subject target` and `subject.account ≡ target.account`. Only `authorize` constructs one. |
| `Allowed::tenant` / `Tenant` | The tenant is the subject's account, which is also the target's account. |
| `own_collection` | The target is in the subject's own account, with no object and no owner. |
| `ct_eq` | `result ↔ a ≡ b`. The body has no data-dependent branch: it accumulates `((x+256−y)%256+255)/256` over the bytes. |
| `hex_encode` / `hex_decode` | Encoding is `≡ specs.hex` with length 2n. Decoding is complete (`is_some ↔ hex_ok text`) and exact (`Some b ↔ hex b ≡ text`), refusing upper case or any non-canonical spelling. |
| `seal` / `unseal` | A token has length 2(n + 32); its first 2n characters are the payload's hex and the rest is the hex of `specs.hmac_tag_states` of the payload under the key's two states. `unseal` is an exact match against `specs.unseal_token`: canonical hex of at least 32 bytes whose last 32 equal the MAC recomputed over the rest, which it returns. |
| `session_payload` / `issue_session` | `≡ specs.session_bytes` (42 bytes). The cookie is 148 hex chars. Its first 84 are the payload's hex and the other 64 are the hex of `specs.hmac_tag_states` of that payload under the key's two states, the function that `specs.open_session_spec` compares the tag with. Not stated as a theorem: that `open_session` accepts every such cookie. |
| `open_session` | Exact match against `specs.open_session_spec` (including unsealing via `key`, checking 42-byte payload length, nonce, big-endian `read_be64` expiry `now < expires`, `0 < principal`), plus `148`-byte cookie and `16`-byte nonce. |
| `sha256`, `Hmac::new`, `Hmac::tag`, `hmac_sha256`, `pbkdf2_sha256` | Exact functional agreement against `specs.sha256`, `specs.hmac_init`, `specs.hmac_tag`, `specs.hmac_sha256`, and `specs.pbkdf2_sha256` (using `unfoldable pub` spec definitions in `specs/Lib.antt`), plus 32-byte output length, bounds, overflow, and totality. |
| `hash_password` / `Secret::password_hash` | Length 106 (version, iterations, salt, key, as hex). |
| `verify_password` | Exact match against `specs.verify_password_spec` (checks length 106, `b"pb1$"` prefix, `hex_decode`, 4-byte iteration bounds `600_000..=10_000_000`, 16-byte salt, 32-byte PBKDF2-SHA-256 digest equality), plus `true → length stored ≡ 106`. |

## Planted bugs: the build must refuse each

`authz/scripts/mutate.py` copies the crate into a second lane module, applies one change,
runs `bazel build`, and restores. It was last run on 2026-12-18:

```
REFUSED  decide allows by default (no rule matched)          goal returns, line 493
REFUSED  decide skips the tenant comparison                  goal returns-then-grants, line 487
REFUSED  authorize skips the tenant comparison               goal invariant_of-result (the Allowed ghost), line 516
REFUSED  grants ignores owner_only                           goal returns, line 476
REFUSED  grants lets any role through                        goal returns, line 476
REFUSED  ct_eq misses bytes that differ by 128               ct_eq-loop-i-preserved (grind finds no proof)
REFUSED  hex_decode accepts upper case                       goal returns, line 292
REFUSED  open_session accepts a cookie at its expiry second  goal returns-clause-fresh, line 704
REFUSED  authorize records another object (0) in the evidence goal returns-then-grants-clause-evidence, line 519
```

The build refused all nine (exit 0 from the script). The run log is at
`$CASCABEL_SCRATCH/lanes/authz/proof/mutate2.log`.

These nine and two more are in `authz/planted.json`, which `tools/agent/check authz --planted` builds. Each entry
names the proof that has to fail, chosen from the contract that the bug breaks. That is the function, but for `ct_eq` the line
of `proofs/Answers.antt` that proves its loop step: the step was predicted from the contract, its line was filled in after the
first run, which reports a step that is proved by hand by its line. Last run on 2026-12-31, 11 of 11 refused by the proof that they name.
The two more:

```
issue_session signs under a fixed key         goal returns-clause-tag of issue_session
seal signs only the first half of the payload goal returns-clause-tag of seal
```

In the Wave 4 mutation run on `lane/forms-and-survivors` (`tools/contracts/samples/mutate/authz.md`,
40 mutants across `decide`, `grants`, `authorize`, `ct_eq`, `hex_decode`, `open_session`,
`verify_password`): 26 killed, 13 refused without a goal, and 1 survivor
(`hex_decode` `2` → `1` at line 328, equivalent because `length text % 2 ≡ 0` and `i % 2 ≡ 0`
make `length text - i` always even).
**Superseded, do not quote these mutation counts** ([why](../tools/contracts/samples/README.md#mutate-is-superseded)).
`CONTRACTS.lock`: `59 items, 43 spec definitions, 5 constants/types`.

## Tested, not proved

- **KAT differential against FIPS 180-4 / RFC 4231 / RFC 7914 & tampered cookies/tokens.**
  While the functional contracts now relate `sha256`, `hmac_sha256`, `pbkdf2_sha256`,
  `unseal`, `open_session`, and `verify_password` to their AnTT specs in `authz/specs/Lib.antt`,
  independent validation against Python's `hashlib` and RFC/FIPS vectors lives in
  `authz/tests/self_check.rs` (run as `authz_check`, 274 checks, 0 failed):
  - FIPS 180-4 vectors, including the million-`a` message, and 15 padding-boundary lengths
    checked against Python's hashlib.
  - RFC 4231 cases 1–4, 6 and 7.
  - PBKDF2 per RFC 7914 §11, plus 600,000 iterations against hashlib (about 0.3 s per hash).
  - Every one-byte change of 4 tokens (2,030 changes) and of a session cookie (815 changes)
    is refused.
  - The decision is compared with an independently written reference over a grid of
    1,440 cases.
- **Timing.** `ct_eq` has no data-dependent branch in its source. Nothing here proves what
  the compiled code does on a real CPU.

## Trusted

- The Rattle compiler and checker, and AnTT.
- The `/dev/urandom` read in `server/src/access.rs`, which supplies nonces and salts.
- The server glue (`server/`, `config/`, `scope/`), which is Rust dialect: proved memory
  safe only ([docs/guarantees.md](../docs/guarantees.md)); its behaviour is tested, not proved.

## Reproduce

```
cd $CASCABEL_SCRATCH/lanes/authz/proof/module    # MODULE.bazel etc. + symlink authz -> the worktree's authz/
bazel run //authz:cascabel_authz.dev -- --threads 8
bazel build //authz:cascabel_authz
python3 $CASCABEL_ROOT/authz/scripts/mutate.py   # MOD=… for another broken-copy module
```
