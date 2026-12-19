# check `gauge`: FAILED

Commit None, full run, 0.63 s. a step failed: see next_actions.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.21 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 0.0 | 1 self-check binaries, 212 counted checks, 0 failed checks, 0 binaries failed |
| broken | passed | 0.0 | 1 of 1 must-not-compile demos refused with the expected error |
| verify | passed | 0.41 | 1 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | failed | 0.01 | 1 crates: 0 lint warnings, 1 with CONTRACTS.lock, 5 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_gauge` | proved | 5 of 5 | - | none | none |

## Next actions

1. contract of item Level changed (cited type:MAX_LEVEL changed): needs review by a person; after approval run python3 tools/contracts/lock.py gauge
2. contract of item Level::get changed (cited type:MAX_LEVEL changed): needs review by a person; after approval run python3 tools/contracts/lock.py gauge
3. contract of item Level::new changed (cited type:MAX_LEVEL changed): needs review by a person; after approval run python3 tools/contracts/lock.py gauge
4. contract of item MAX_LEVEL changed (its own text changed): needs review by a person; after approval run python3 tools/contracts/lock.py gauge
5. contract of type MAX_LEVEL changed: needs review by a person; after approval run python3 tools/contracts/lock.py gauge
