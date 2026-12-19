# check `authz`: PASSED

Commit ea7ce0d, full run, 1.96 s. every step that ran passed.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.22 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 1.34 | 1 self-check binaries, 274 counted checks, 0 failed checks, 0 binaries failed |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` (4 unchecked) |
| verify | passed | 0.37 | 1 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.02 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_authz` | proved | 46 of 46 | - | none | none |

## Next actions

1. authz has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py authz
