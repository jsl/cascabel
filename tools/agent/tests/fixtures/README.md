# Fixtures: real output, captured 2026-12-18

Compiler `/workspace/rattle/rattle/build/rattle` (Rattle `3237c1496`), Bazel 9.3.1,
`antt` from the same checkout. Nothing here is hand-written. Scratch paths
(`/workspace/scratch/lanes/lib-agentkit/...`) are normalized examples.

| File | How it was made |
|---|---|
| `bazel-theorem-returns.log` | `verify.sh //ws:cascabel_ws` on a copy of `ws/` with `close_code_ok` accepting 1004..1005 (goal `returns`, with values that break it) |
| `bazel-theorem-overflow.log` | the same with `unmask`'s key index left unbounded (`i = i + 1`): goal `loop-b-preserved` |
| `bazel-contracts-unknown-name.log` | `specs.b64_char` misspelt `specs.b64_chr` in an `ensures`: the contracts step |
| `bazel-antt-unknown-name.log` | `base64-length` misspelt in `ws/proofs/Lib.antt`'s rule set: the theorem step |
| `bazel-not-analysed.log` | `verify.sh //examples/board:board` (a historical visibility error) |
| `dev-two-functions.log` | `bazel run //ws:cascabel_ws.dev -- --threads 8` with both `ws` bugs above |
| `verify-table.txt` | `verify.sh` on ws, json, board, server and client/runtime: proved, FAILS, not analysed, blocked |
| `build-linearity.txt`, `build-private-field.txt` | `rattle build --unproved` of a probe crate: a lost linear value; a private field set from a `.rs` main |
| `bodies-types.txt`, `interface-layout.txt` | `rattle bodies` (type mismatch, unknown name) and `rattle interface` (multi-line contract) of a probe crate |
| `antt-check.txt` | `antt check` of a scratch project (a false `refl`, an unknown name, a hole); the standard library's own summary lines removed |
| `selfcheck-*.txt` | `ws_check`, `authz_check`, `board --self-check`, and `ws_check` built from the two-bug `ws` copy; `selfcheck-crypto.txt`, `-ratelimit.txt`, `-testkit.txt`: the last lines of `crypto_check`, `ratelimit_check`, `testkit_check` (2026-12-19, `tools/agent/check DIR --fast`) |
