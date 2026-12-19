# check `gauge`: FAILED

Commit None, full run, 2.0 s. a step failed: see next_actions.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.12 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 0.0 | 1 self-check binaries, 112 counted checks, 0 failed checks, 0 binaries failed |
| broken | passed | 0.0 | 1 of 1 must-not-compile demos refused with the expected error |
| verify | failed | 1.86 | 0 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.0 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_gauge` | fails (contracts) | 0 of 5 | (whole crate) the contracts step failed: nothing is proved until it passes | none | none |

## Diagnostics

- [verify/contract-name] gauge/src/lib.rt:63:24: `specs.clmp`: module `Rattle.cascabel_gauge.specs` has no `clmp` that can be named from here (did you mean `clamp`?) -- did you mean `clamp`?

## Next actions

1. //gauge:cascabel_gauge: the contracts step fails: gauge/src/lib.rt:63: `specs.clmp`: module `Rattle.cascabel_gauge.specs` has no `clmp` that can be named from here (did you mean `clamp`?)
2. gauge has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py gauge
