# cascabel_scope: proof status

Crate `//scope:cascabel_scope` (`src/lib.rs`, `src/scoped.rs`, Rust dialect). The tenant rule it
applies is the proved plain-Rattle crate `//scope/rule:cascabel_scope_rule`
(scope/rule/PROOF-STATUS.md); scoped commands are `//scope/command` (its own status).

| What | Status | Evidence |
|---|---|---|
| Verified build of `//scope:cascabel_scope` (the Rust dialect's safety proof; no contracts of its own, no axioms, no unproved module) | **proved** | `bazel build //scope:all //scope/rule:all //scope/command:all` passed on 2026-12-19 (lane tenant-scope, through the build machine's `bz` wrapper), after `ScopedTx::within` was added |
| Every statement of a `ScopedTx` (from `scoped_transaction` or `ScopedTx::within`) and `ScopedRead` goes through the rule; Refs to owned entities are probed in the tenant on insert and update | **tested** | `scope/check-with-rattle.sh`: `scope/tests/scoped.rs`, 107 checks on the in-memory backend and real SQLite (insert, update, global_insert and global_update each attempt a cross-tenant Ref). The tenant behaviour of the shell is tested, not proved; only the rule it calls (`scope/rule`) is proved |
| The self-check notices a dropped Ref check or stored-row check | **tested** (planted bugs) | `PLANTED=1 scope/check-with-rattle.sh`: the seven bugs of `scope/planted-selfcheck.json` (Ref check dropped from insert, update, global_insert and global_update; probe skipped; empty probe accepted; update's stored-row check dropped) are each planted in a copy of `src/`, rebuilt, and the self-check must fail (all seven did on 2026-12-19). These bugs are refused by tests, not by a proof: the crate has no proved contract, so its verified build accepts them, and `tools/agent/check scope --planted` finds no proof list to run |
| `ScopedTx::within`: no access to the unscoped transaction, no use of it while the view lives, the view cannot outlive the borrow | **enforced by types** | `scope/broken/within_*.rs`, refused by both `scope/check-with-rattle.sh` and the root `check-with-rattle.sh` |
| The three tenant paths (direct write, Ref, write-capable job) in one program | **tested** | `scope/usage/tenant_jobs.rs`, built and run by `scope/check-with-rattle.sh`, output compared with `scope/usage/tenant_jobs.expected` |

Commands (from the repository root, unproved): `OUT=<scratch> scope/check-with-rattle.sh`,
`PLANTED=1 OUT=<scratch> scope/check-with-rattle.sh`. Verified: `./verify.sh //scope:cascabel_scope`
or `bazel build //scope:all`.
