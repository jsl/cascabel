# check `apps/notes`: PASSED

Commit None, full run, 2.6 s. every step that ran passed.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 1.42 | 15 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 1.16 | 1 self-check binaries, 15 counted checks, 0 failed checks, 0 binaries failed |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` |
| verify | skipped | 0.0 | no BUILD.bazel with a rattle rule in this folder: nothing is proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.01 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `notes` | no_build_file | 0 of 0 | - | none | none |

## Next actions

None.
