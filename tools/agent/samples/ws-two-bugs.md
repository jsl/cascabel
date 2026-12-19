# check `ws`: FAILED

Commit None, full run, 5.81 s. a step failed: see next_actions.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.19 | 1 crates stepped, 1 binaries linked (unproved: types and linearity only) |
| selfcheck | failed | 0.01 | 1 self-check binaries, 42147 counted checks, 5 failed checks, 1 binaries failed |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` |
| verify | failed | 5.58 | 0 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.03 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_ws` | fails (theorem) | 26 of 28 | unmask: loop-b-preserved; close_code_ok: returns | none | none |

## Diagnostics

- [verify/open-goals] ws/src/lib.rt:466:1: `unmask` has goals that its tactic doesn't prove -- Read each goal: if the checker shows values that break it, the goal is false (fix the code, its contract or an invariant; never weaken the contract). Otherwise give the loop an invariant, strengthen a callee's ensures, or answer the goal in proofs/ with the text printed in the log.
  - goal `loop-b-preserved` line 472: unmask.loop-b { this-call = this-call; args = args; payload = args.payload; mask = args.mask; offset = args.offset; out = borrow-push.new; i = i-2.result; b-iterator = borrow-next.new; out-initial = n
- [verify/open-goals] ws/src/lib.rt:486:1: `close_code_ok` has goals that its tactic doesn't prove -- Read each goal: if the checker shows values that break it, the goal is false (fix the code, its contract or an invariant; never weaken the contract). Otherwise give the loop an invariant, strengthen a callee's ensures, or answer the goal in proofs/ with the text printed in the log.
  - goal `returns` line 489: ⟦result ≡ specs.close_code_ok code⟧ where code = args.code, result = after-if-code-ge1000.value

## Next actions

1. self-check ws_check failed (5 failed checks): FAIL unmask Hello: got [72, 101, 108, 108, 101], want [72, 101, 108, 108, 111]
2. function unmask has 1 open goal(s): loop-b-preserved (line 472); add a loop invariant, strengthen a callee's ensures, or answer it in proofs/
3. function close_code_ok has 1 open goal(s): returns (line 489); the checker shows values that break returns: fix the code or the contract (never weaken it)
4. ws has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py ws
