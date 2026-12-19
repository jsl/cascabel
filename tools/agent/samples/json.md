# check `json`: FAILED

Commit ea7ce0d, full run, 5.7 s. a step failed: see next_actions.

| Step | Status | Seconds | Summary |
|---|---|---|---|
| build | passed | 0.26 | 1 crates stepped, 3 binaries linked (unproved: types and linearity only) |
| selfcheck | passed | 0.25 | 1 self-check binaries, 281036 counted checks, 0 failed checks, 0 binaries failed |
| broken | skipped | 0.0 | no must-not-compile demo with `// expect:` (1 unchecked) |
| verify | failed | 5.11 | 0 of 1 targets proved |
| planted | skipped | 0.0 |  |
| contracts | passed | 0.06 | 1 crates: 0 lint warnings, 0 with CONTRACTS.lock, 0 contract changes against the lock |

## Proof status

| Crate | Verdict | Proved | Open | Axioms | Unproved modules |
|---|---|---|---|---|---|
| `cascabel_json` | fails (theorem) | 65 of 67 | decode: returns-clause-accepted, returns-clause-rejected; decode_with: returns-then-pos-len-clause-rejected, returns-in-Fail-clause-rejected, returns-in-Refused-clause-rejected, returns-then-end-len-clause-rejected, returns-in-Root-clause-accepted | none | none |

## Diagnostics

- [verify/open-goals] json/src/lib.rt:1006:1: `decode` has goals that its tactic doesn't prove -- Read each goal: if the checker shows values that break it, the goal is false (fix the code, its contract or an invariant; never weaken the contract). Otherwise give the loop an invariant, strengthen a callee's ensures, or answer the goal in proofs/ with the text printed in the log.
  - goal `returns-clause-accepted` line 1011: ⟦(v : JValue) → result ≡ Ok v → Accepts default_limits input.now v⟧ where input = args.input, result = decode_with.result
  - goal `returns-clause-rejected` line 1011: ⟦(e : types.Error) → result ≡ Err e → Rejects default_limits input.now⟧ where input = args.input, result = decode_with.result
- [verify/open-goals] json/src/lib.rt:1022:1: `decode_with` has goals that its tactic doesn't prove -- Read each goal: if the checker shows values that break it, the goal is false (fix the code, its contract or an invariant; never weaken the contract). Otherwise give the loop an invariant, strengthen a callee's ensures, or answer the goal in proofs/ with the text printed in the log.
  - goal `returns-then-pos-len-clause-rejected` line 1037: ⟦(e : types.Error) → result ≡ Err e → Rejects limits input.now⟧ where input = args.input, limits = args.limits, result = fail.result
  - goal `returns-in-Fail-clause-rejected` line 1044: ⟦(e : types.Error) → result ≡ Err e → Rejects limits input.now⟧ where input = args.input, limits = args.limits, result = fail-in-Fail.result
  - goal `returns-in-Refused-clause-rejected` line 1050: ⟦(e : types.Error) → result ≡ Err e → Rejects limits input.now⟧ where input = args.input, limits = args.limits, result = fail-in-Refused.result
  - goal `returns-then-end-len-clause-rejected` line 1055: ⟦(e : types.Error) → result ≡ Err e → Rejects limits input.now⟧ where input = args.input, limits = args.limits, result = fail-then-end-len.result
  - goal `returns-in-Root-clause-accepted` line 1058: ⟦(v : JValue) → result ≡ Ok v → Accepts limits input.now v⟧ where input = args.input, limits = args.limits, result = result-Result-make-Ok Json-Value Error-Value in-Root.field-0

## Next actions

1. function decode has 2 open goal(s): returns-clause-accepted (line 1011), returns-clause-rejected (line 1011); add a loop invariant, strengthen a callee's ensures, or answer it in proofs/
2. function decode_with has 5 open goal(s): returns-then-pos-len-clause-rejected (line 1037), returns-in-Fail-clause-rejected (line 1044), returns-in-Refused-clause-rejected (line 1050), returns-then-end-len-clause-rejected (line 1055), returns-in-Root-clause-accepted (line 1058); add a loop invariant, strengthen a callee's ensures, or answer it in proofs/
3. json has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py json
