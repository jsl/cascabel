# check `core`: PASSED

Commit ea7ce0d, full run, 0.79 s. every step that ran passed.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.28 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 0.0 | 1 self-check binaries, 58 counted checks, 0 failed checks, 0 binaries failed |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` |
| verify | passed | 0.46 | 1 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.04 | 1 crates: 5 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_core` | proved | 108 of 108 | - | none | none |

## Next actions

1. lint: 5 warning(s) in core; first: core/src/lib.rt:367 bounds-only-ensures split_urlencoded: every `ensures` only bounds the output (lengths, offsets, limits); none says what was parsed
2. core has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py core
