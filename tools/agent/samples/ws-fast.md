# check `ws`: PASSED

Commit ea7ce0d, fast run, 0.2 s. unproved build, self-checks and demos only (--fast): no contract was checked.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.17 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 0.01 | 1 self-check binaries, 42147 counted checks, 0 failed checks, 0 binaries failed |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` |
| verify | skipped | 0.0 | skipped by --fast: nothing about contracts is known from this run |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.02 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_ws` | not_run | 0 of 28 | - | none | none |

## Next actions

1. ws has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py ws
