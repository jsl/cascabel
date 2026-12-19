# check `ws`: PASSED

Commit ea7ce0d, full run, 0.53 s. every step that ran passed.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.15 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 0.0 | 1 self-check binaries, 42147 counted checks, 0 failed checks, 0 binaries failed |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` |
| verify | passed | 0.36 | 1 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.01 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_ws` | proved | 28 of 28 | - | none | none |

## Next actions

1. ws has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py ws
