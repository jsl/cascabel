# check `gauge`: PASSED

Commit None, full run, 6.56 s. every step that ran passed.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.3 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 0.0 | 1 self-check binaries, 112 counted checks, 0 failed checks, 0 binaries failed |
| broken | passed | 0.01 | 1 of 1 must-not-compile demos refused with the expected error |
| verify | passed | 0.8 | 1 of 1 targets proved |
| planted | passed | 5.45 | 3 of 3 planted bugs refused by the verified build |
| contracts | passed | 0.0 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_gauge` | proved | 5 of 5 | - | none | none |

## Next actions

1. gauge has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py gauge
