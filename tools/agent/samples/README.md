# Sample reports (real runs, 2026-12-18)

Each `X.json` is the report of one `tools/agent/check` run and `X.md` the same run as
Markdown (`--md`). Commit `ea7ce0d` of this branch for the repository's own crates; the
others ran in the scratch module `/workspace/scratch/lanes/lib-agentkit/mod` (symlinks to
this checkout plus a real copy of the folder being changed), so their `commit` is null.

| Sample | Command | Gate |
|---|---|---|
| `core`, `ws`, `authz` | `tools/agent/check core` (ws, authz) | passed; core has 5 lint warnings (the bounds-only parsers) |
| `json` | `tools/agent/check json` | failed: `decode`, `decode_with` have 7 open goals |
| `examples-board` | `tools/agent/check examples/board` | failed: its BUILD.bazel is not analysed (known, docs/building.md) |
| `ws-fast` | `tools/agent/check ws --fast` | passed, with no contract checked |
| `ws-two-bugs` | a copy of `ws` with two planted bugs | failed: self-check (5 FAIL lines), `close_code_ok` goal false with values shown, `unmask` loop invariant |
| `new-crate-gauge` | `tools/agent/new crate gauge`, then `check gauge --planted --write-status` | passed: 5 of 5 proved, 3 of 3 planted bugs refused, demo refused |
| `compile-error` | gauge with a type error in `Level::get` | failed at build; later steps skipped with the reason |
| `contract-name-error` | gauge citing `specs.clmp` | failed at the contracts step, hint "did you mean `clamp`?" |
| `contract-changed` | gauge locked, then `MAX_LEVEL` 100 → 200 | failed: five lock differences, each a `review-contract-change` action |
| `new-app-notes` | `tools/agent/new app notes`, then `check apps/notes` | passed: 15 self-check checks; nothing to prove (Rust dialect) |
| `status.md`, `status.json` | `tools/agent/status` on this checkout | (no gate) |
| `status-new-crate-gauge.json` | the `status.json` that `--write-status` wrote for gauge | |

These reports predate 2026-12-19, when the `broken` step began to fail on a demo without a
valid `// expect:` header. In `authz` and `json` that step shows `skipped` with "(4
unchecked)" and "(1 unchecked)"; the same runs today fail the `broken` step with
`demo-unchecked` actions (and `authz` fails its gate) until those folders' demos get headers.
