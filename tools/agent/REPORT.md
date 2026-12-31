# The `tools/agent/check` report

One JSON document per run (`schema: "cascabel-agent-check/1"`), on stdout by default,
also written with `--out FILE`; `--md` prints the same content as Markdown. The JSON Schema
is [`report.schema.json`](report.schema.json); real reports are in [`samples/`](samples/).
The exit status is the gate: **0** passed, **1** a step failed, **2** usage or environment, or the
`planted` step ended in `error`. With `--planted` or `--write-status` it is also **2**, with a message
that names the files and without a report or a `status.json`, if a source of the checkout changed
during the run (`*.rt`, `*.rs`, `*.antt`, `*.bazel`, `*.bzl`, `*.c`, `*.h`, of any crate, but not in a
folder that is a link). Not looked at: `build/` and `bazel-*` at the top of the checkout, names that
begin with a dot, and the output folder (only its `agent-logs`, if it holds the checkout). An old `FILE` is emptied when the run starts, so a run that is stopped leaves
no old report. A new `status.json` takes the place of the old one at once: a reader finds no part of one, and a run
that is stopped leaves the old one. (One of another user or group, or in a folder without write access, is written in place.)

`--write-status` uses the unique proof entry whose directory matches `DIR`. If zero or several
entries match, the command reports the count on stderr and leaves any existing `DIR/status.json`
in place. The report and gate still describe the checks that ran.

Read it in this order: `gate`, then `next_actions`, then `diagnostics` for the details.

## Top level

| Field | Meaning |
|---|---|
| `target` | The folder checked, relative to the repository root |
| `commit`, `started`, `seconds` | `git rev-parse --short HEAD` (null outside git), UTC start, wall time |
| `mode` | `full`, or `fast` (`--fast`: no verified build, so nothing about contracts is known) |
| `only` | The `--only` names |
| `out` | Where builds and logs went (`CASCABEL_AGENT_OUT`, default `ROOT/build/agent`) |
| `steps` | One entry per step, always all six, in order (below) |
| `proof` | One entry per crate of the folder (below) |
| `diagnostics` | Every diagnostic of every step, with `phase` = the step's name |
| `changed_contracts` | Lock differences (`class` added/removed/changed, `key`, `reason`, `dir`) |
| `lint` | Counts of `warn` and `info` findings |
| `next_actions` | What to do, most blocking first (below) |
| `gate` | `passed`, `failed_steps`, `meaning` |

## Steps

| `name` | What runs | `failed` when |
|---|---|---|
| `build` | The unproved build: `build.sh core_check` for the standard library, then `interface`/`bodies`/`object` for each crate the folder needs (build.sh's table plus the folder's `crates.txt`) and `rattle build --unproved` (or the script of its `#! link` line) for each binary | any compiler step exits non-zero (`error`: the environment is broken, e.g. no compiler) |
| `selfcheck` | Each self-check binary of the folder (all of `crates.txt`'s; of build.sh's, those named `*check*` and the examples with `--self-check`) | non-zero exit, a `FAIL` line, `M failed` with M > 0, a `#! expect` text missing, no check counted for a binary with `#! count-lines`, or a total of 0 checks (a binary that prints no total is judged by its exit status) |
| `broken` | Each `broken/*.rs`/`*.rt`, built as a binary when it has a valid `// expect: TEXT` header ([format](README.md#must-not-compile-demos-the--expect-header)) | any demo is not `refused`: it compiles (`accepted`), is refused without every TEXT or with another error count than `// errors: N` (`wrong-error`), has no header (`unchecked`), a malformed one (`bad-header`), or cannot be built (`error`: also when a crate it needs does not build). Crates the demos need and the `build` step did not step are stepped first |
| `verify` | `./verify.sh //DIR:TARGET...` for each `rattle_*` rule in the folder's `BUILD.bazel` | a target is not `proved` (or `built unproved` for `proved = False`). `error`: `verify.sh` failed or printed no table, or the folder has such rules (with `--only`: one that it keeps) but no Bazel module with a `verify.sh` is at or above it |
| `planted` | With `--planted`: `bazel build` of a copy inside the module, unchanged and then with each bug of `planted.json` | the unchanged copy is not proved, or a bug is `accepted`, `invalid` (failed, but not at a proof of this crate, or not at the one in `refused_by`) or `did-not-apply` (`old` is not exactly once in `file`, or the copy has no such file). `error`, with no results: the run stopped because its copy, a source of the checkout or the module changed meanwhile, a folder of a separate module differs from the checkout at the start, a file could not be read, or a `refused_by` in `planted.json` is no text or a blank one; `status.json` is not written then. A `skipped` step fails the gate if `--planted` was given (no `planted.json`, no target, `--fast`, or a crate that is not proved, also because `--only` left it out) |
| `contracts` | `tools/contracts`: surface counts, `lint`, `lock --check` | the lock differs, a tool crashed, or (`--strict-lint`) a lint warning |

Each step has `status` (`passed`, `failed`, `error`, `skipped`), `seconds`, a one-line
`summary`, its `diagnostics`, and step-specific fields: `build.log`, `build.commands` and, only when there are any, `build.ignored_lines[]` (`file`, `line`,
`text`, `why`: a `#!` line of the folder's `crates.txt` that does nothing);
`selfcheck.results[]` (`binary`, `args`, `exit`, `checks` (null when no check was counted), `failed`, `failures`, `log`; a `{fixture}` in `args` stands for the folder of that run) and
`selfcheck.left_out[]` (`what`, `why`, `status` `skipped`: the folder's checks that this command
does not run; also named in `summary` and `gate.meaning`); `broken.results[]` (`file`, `status`
`refused`/`accepted`/`wrong-error`/`unchecked`/`bad-header`/`error`, `expect`, `missing`,
`first_error`, `reason`), `broken.crates` (stepped for the demos only; their commands are in
`broken.log`) and `broken.counts` (`total` and one count per status, `-` as `_`);
`verify.crates[]` (as `proof` below, plus `log`); `planted.results[]` (`name`, `status`, and for a bug that was
built `named` (the entry's `refused_by`, null without one), `refused_by` (every proof of the crate that failed) and
`first_goal_or_error`) and `planted.without_refused_by` (how many entries of `planted.json` have no `refused_by`; `summary` says it too.
They are allowed, but `refused` then says only that some proof of the crate failed); `contracts.crates[]` (`surface`, `lint[]`, `lock`, `trust`).
A skipped step says why in `summary` (`--fast`, no BUILD.bazel, the build failed first).

## Diagnostics

| Field | Meaning |
|---|---|
| `tool` | `rattle` (compiler, and the `contracts`/`theorem` steps inside Bazel), `antt`, `bazel`, and from the output of a `#! link` script `rustc`, `cargo` (an error in a Cargo file) or `script` (the script failed, and no compiler refused any code) |
| `file`, `line`, `column` | From the `-->` line (relative to the repository or module root); null when the tool printed none. `rustc` prints paths from its own folder: they are changed to the file they mean, and null when no such file is found |
| `kind` | Stable classification, below |
| `code` | The tool's own code where it prints one (antt: `TypeMismatch`, `Scope`, ...) |
| `message` | The first line, verbatim |
| `hint` | `did you mean ...`, the compiler's `note:` lines, or a fixed hint for the kind |
| `step`, `target` | The Bazel step (`contracts`, `theorem`, ...) and target, or the build step (`interface`, `bodies`, `object`, `link`) |
| `function`, `goals[]` | For `open-goals`: the function's theorem name (`impl-Level-new`) and each goal: `name`, `line` (null in a derived function), `statement`, the checker's first `advice` line, and `counterexample` (true when the checker printed values for which the hypotheses hold and the goal fails: the goal is false as written) |

Kinds: `open-goals`, `linearity`, `type-mismatch`, `contract-name`, `contract-layout`,
`unresolved-name`, `private-field`, `no-method`, `missing-trait`, `visibility`, `dialect`,
`include`, `not-analysed`, `antt-<code>` for antt, and `error` for any message the parser
does not know (kept verbatim, never dropped).

## Proof status (`proof[]`)

| Field | Meaning |
|---|---|
| `crate`, `dir`, `target` | Crate (Bazel target) name, folder, label |
| `verdict` | `proved`, `built_unproved` (`proved = False`), `fails`, `blocked`, `not_analysed`, `not_run` (fast, or the build failed), `no_build_file` |
| `failed_step` | For `fails`: `contracts`, `theorem`, `typing`, ... (comma-separated when several) |
| `blocked_by` | For `blocked`: the crates below that failed |
| `axioms`, `unproved_modules` | Read by verify.sh from the theorem command Bazel runs; from BUILD.bazel when verify did not run |
| `open_goals` | `{function: [goal]}`, deduplicated (the `.tests` crate repeats the crate's goals) |
| `contracted` | Every `.rt` function with `requires`/`ensures`/`#[total]` and every struct with a ghost invariant |
| `proved` | All of `contracted` when the verdict is `proved`; when only the theorem step failed and every failure is a goal, those without an open goal; else empty |
| `open` | One line per function with open goals, or why the whole crate is open |

`proved` means: a verified build of this target exited 0 in this run. It is never inferred
from text.

## Next actions

Objects `{action, text}` plus `file`, `line`, `function`, `goals`, `kind` where they apply.
`action` codes, stable for tooling: `nothing-to-build`, `fix-compile-error`,
`fix-build-script` (the script of a `#! link` line failed and no compiler refused any code), `fix-build`,
`fix-selfcheck`, `ignored-line` (a `#!` line of `crates.txt` that does nothing: misspelt, or for a binary
without a `bin` line), `demo-accepted`, `demo-wrong-error`, `demo-unchecked`, `demo-bad-header`,
`demo-error`, `false-goal` (the checker printed
values that break a goal), `open-goals`, `step-fails`, `blocked`, `not-analysed`,
`review-trust` (axioms or unproved modules), `verify-not-run`, `planted-accepted`,
`planted-invalid`, `planted-stale`, `tool-error`, `review-contract-change` (a person must
approve, then `lock.py` re-locks), `lint-warning`, `adopt-lock`.

## Gate

`gate.passed` is true when the build passed, no step `failed` or ended in `error`, and `planted` was not
skipped if `--planted` was given.
Lint warnings and a missing lock do not fail it (they become next actions) unless
`--strict-lint`. An `ignored-line` action does not fail it either. In `--fast` mode `gate.meaning` says that no contract was checked: a fast
pass is evidence of types and linearity only.
