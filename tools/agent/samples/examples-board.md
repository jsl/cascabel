# check `examples/board`: FAILED

Commit ea7ce0d, full run, 6.06 s. a step failed: see next_actions.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 1.43 | 15 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 4.18 | 1 self-check binaries, 0 counted checks, 0 failed checks, 0 binaries failed; board printed no `N checks, M failed` line (judged by exit status) |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` |
| verify | failed | 0.4 | 0 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.02 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `board` | not_analysed | 0 of 0 | - | none | none |

## Diagnostics

- [verify/not-analysed] (no location): /workspace/cascabel/examples/board/BUILD.bazel:6:14: in rust_library rule //examples/board:board_shims_crate: Visibility error: -- Bazel could not analyse the target: check its BUILD.bazel labels.

## Next actions

1. //examples/board:board is not analysed by Bazel: fix its BUILD.bazel labels (log: /workspace/scratch/lanes/lib-agentkit/agent-out/agent-logs/verify/examples_board_board.log)
