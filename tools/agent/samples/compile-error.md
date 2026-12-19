# check `gauge`: FAILED

Commit None, full run, 0.17 s. a step failed: see next_actions.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | failed | 0.17 | 2 compiler errors in cascabel_gauge |
| selfcheck | skipped | 0.0 | not built, so not run: gauge_check |
| broken | skipped | 0.0 | skipped: the unproved build failed, so the crates the demos link against are missing |
| verify | skipped | 0.0 | skipped: the unproved build failed; the verified build would stop at the same errors |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.0 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_gauge` | not_run | 0 of 5 | - | none | none |

## Diagnostics

- [build/type-mismatch] gauge/src/lib.rt:55:23: expected `bool`, found `u64` -- The types disagree; the building block's type is the guarantee, so convert through its constructor.
- [build/type-mismatch] gauge/src/lib.rt:56:9: expected `u64`, found `bool` -- The types disagree; the building block's type is the guarantee, so convert through its constructor.

## Next actions

1. fix 2 compiler error(s) first; the first: gauge/src/lib.rt:55: expected `bool`, found `u64` (hint: The types disagree; the building block's type is the guarantee, so convert through its constructor.)
2. gauge has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py gauge
