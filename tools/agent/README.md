# tools/agent: the agent kit

External tooling for agents building with Cascabel. It reads Rattle's own artifacts and
output (compiler diagnostics, the theorem step's goals, `antt`, `verify.sh`, self-check
lines, `tools/contracts`); there is no change to the language and no macro. Python 3,
standard library only. The guide an agent reads first is [`AGENTS-APP.md`](../../AGENTS-APP.md).

| Command | What it does |
|---|---|
| `tools/agent/check DIR` | Unproved build, self-checks, must-not-compile demos, verified build (root `verify.sh`), contract tools; one JSON report ([REPORT.md](REPORT.md), [schema](report.schema.json)); exit status is the gate |
| `tools/agent/check DIR --fast` | Unproved build, self-checks and demos only (about a second warm) |
| `tools/agent/check DIR --planted --write-status` | Also the planted bugs of `planted.json`, and writes `DIR/status.json` from the run |
| `tools/agent/status [--json] [DIR...]` | Every crate's `status.json` (or what is known without one) in one table |
| `tools/agent/new crate NAME` | A crate in the house layout that builds and proves as generated |
| `tools/agent/new app NAME` | A minimal app on the secure router that builds and passes its self-check |
| `tools/agent/build DIR` | Just the unproved build of DIR, as `build.sh` would do it |

Other flags of `check`: `--only NAME` (a crate or binary, repeatable), `--md`, `--out FILE`,
`--strict-lint`, `--bazel-shutdown`. Builds and logs go to `CASCABEL_AGENT_OUT` (default
`ROOT/build/agent`, git-ignored; `/tmp` is refused). `RATTLE`, `RATTLE_CHECKOUT` and
`RATTLE_FLAGS` mean what they mean to `build.sh`; without `.bazelrc.user`, `check` passes
`RATTLE_CHECKOUT` (default `~/src/rattle/rattle`) to `verify.sh`.

## What a folder declares for the tools

- **`crates.txt`**: the lines the root `build.sh` would need, one per line, so a new crate or
  app is checked before an integrator merges it: `crate NAME PATH DEP...` and
  `bin NAME PATH DEP...` (paths from the repository root; without the keyword, a path ending
  in `src/lib.rt`/`src/lib.rs` is a crate). Tool directives: `#! selfcheck NAME ARG...`
  (arguments; `skip` to only build), `#! expect NAME TEXT` (the self-check must print TEXT).
  Folders already in `build.sh` need none, unless a binary's self-check needs arguments: repeat
  its `bin` line and add `#! selfcheck` (`server/crates.txt` does this for `server_check`; a
  directive for a binary without a `bin` line in the same file has no effect).
  Such a line, a malformed `#! selfcheck` or `#! expect`, and an unknown directive (`#! links`) do not fail
  the check; the report names each as a next action, `ignored-line`. The directives of
  [`cascabel`](../cli/README.md), such as `#! run`, are known and passed over.
  Four more are for binaries that need more than `rattle build` and a plain run (`tls/crates.txt`
  uses them all); a malformed one, or one that names a binary without a `bin` line in the same file, is an error:
  - `#! link NAME SCRIPT`: NAME joins foreign code, so `SCRIPT NAME...` builds it into `$OUT` (one
    run for all binaries of a script, from the root of the checkout). Any exit status but 0, also a script's own
    "skipped", fails the build step.
  - `#! fixture NAME SCRIPT`: `SCRIPT DIR` fills a new folder for one run, for example with
    certificates; `{fixture}` in the self-check's arguments is that folder. It is removed after the run.
  - `#! count-lines NAME`: NAME prints no total that the tool reads, so its lines that start with
    `ok ` and its `FAIL` lines are counted. A run with nothing to count fails.
  - `#! left-out WHAT: WHY`: checks of the folder that this command does not run, such as those that
    need a server. The report names them as skipped; they do not fail the gate.

  **The scripts that `#! link` lines name are run by `check`, `build` and `cascabel build`, `test`, `check`, `dev` and
  `migrate`, and those of `#! fixture` lines by `check` and `cascabel test` and `check`**, with your rights and your
  environment, so read the `crates.txt` of a folder that you do not trust before you check or build it. Only the folder's
  own `crates.txt` counts, not those of the crates it uses. SCRIPT is one word: a path from the root of the checkout like
  every other PATH, or from `$app`, the folder of the `crates.txt`. It must be a file inside the checkout or, for an
  application outside it, inside the application's own folder. Links and `..` are followed first; a script that is
  anywhere else, or is no file, is refused with a message, and nothing is built or run. A script is started with a list
  of arguments, never through a shell. The rule is about where the script is, not about what it does.

  The order of the lines does not matter: `check` steps dependencies first, and a dependency cycle is an error.
- **`broken/*.rs`, `broken/*.rt`**: must-not-compile demos, each with a header saying which
  error must refuse it; see [Must-not-compile demos](#must-not-compile-demos-the--expect-header)
  below. Every demo is built or counted; none is passed over.
- **`planted.json`**: `[{"name", "file", "old", "new", "refused_by"}]`, each a bug the verified
  build must refuse. `old` must occur exactly once in `file`. The unchanged copy must be proved
  first. A bug counts as refused only if a proof of this crate fails; with the optional
  `refused_by` (a function, or `FILE: LINE` of a proof in `proofs/`), only if that one does.
- **`BUILD.bazel`**: every `rattle_*` rule is a target for `verify.sh`.

## Must-not-compile demos: the `// expect:` header

Each file `DIR/broken/*.rs` or `DIR/broken/*.rt` is a demo (other files in `broken/`, and
subfolders, are ignored). Its header is made of whole comment lines, anywhere in the file
(by convention at the top, after the `// Must NOT compile: why` comment):

```rust
// Must NOT compile: `Level`'s field is private, so nothing outside the crate can forge one.
// expect: has no visible field `value`
// errors: 1
// deps: core std cascabel_gauge
use cascabel_gauge::Level;
```

| Line | Count | Meaning |
|---|---|---|
| `// expect: TEXT` | one or more (required) | The compiler's output must contain TEXT, verbatim (a plain substring, not a pattern; case matters). Every `expect` line must match |
| `// errors: N` | at most one | The output must have exactly N lines starting with `error` (the refusal is that error and nothing else) |
| `// deps: CRATE...` | at most one | The demo's direct dependencies, space-separated. Default: `core std` plus every crate of the folder |

Exact form, as `check` reads it (`agentkit/check.py`, `demo_header`): the line starts at
column 0 with `//`, then optional spaces or tabs, then the keyword **in lower case**, then
`:` immediately after it, then the value; spaces and tabs around the value are trimmed,
nothing else is. The value must not be empty, and `N` is decimal digits. A `.rt` demo without
`fn main` gets an empty one appended before it is built. The demo is built as a binary with
`rattle build --unproved` against the folder's unproved build, so the folder must build first.
A crate the demo needs (its `// deps:` and all they need, from the crate table) that the folder's
own build did not step is stepped into the same output folder before the demo; nothing has to be
built by hand. `authz`, for example, is below the `server` crate its demos use, so its check
steps that too, on every run. If such a crate does not build, the demo is an `error` that names it.

Each demo ends in one status (`broken.results[].status`), counted in `broken.counts`:

| Status | When | Gate |
|---|---|---|
| `refused` | refused with every TEXT (and N errors, if given) | passes |
| `accepted` | it compiled | fails (`demo-accepted`) |
| `wrong-error` | refused, but a TEXT is missing or the error count differs | fails (`demo-wrong-error`) |
| `unchecked` | no `// expect:` line | fails (`demo-unchecked`) |
| `bad-header` | a line that looks like a header but is not in the exact form (`// EXPECT:`, `// expect :`, `// expect:` with nothing after it, `// errors: one`, two `errors`/`deps` lines, `errors`/`deps` without `expect`) | fails (`demo-bad-header`) |
| `error` | the demo could not be built (a crate it needs is not in the table, or does not build) | fails (`demo-error`) |

The `broken` step passes only when **every** demo is `refused`; it is `skipped` only when the
folder has no demo at all, or the build failed first (its summary then says how many demos
were not run). `--write-status` records `must_not_compile_refused`, `must_not_compile_total`
(demos with a valid header) and `must_not_compile_unchecked` (`unchecked` + `bad-header`).
To find the TEXT for a new demo: give it a placeholder `// expect: PLACEHOLDER`, run `check DIR --fast`,
and read its `wrong-error` result's `first_error` (the first `error` line, verbatim); copy the
distinctive part of it, the part that names the guarantee, never a file path or line number.

## Honest limits

- **Text-level parsing.** Diagnostics are parsed from what the tools print, against the
  formats in `tests/fixtures/` (captured from real runs on 2026-12-18, Rattle `3237c1496`).
  A new format falls through as kind `error` with its message kept; a changed format can
  still be misread. **The proof checker is the authority**: `proved` in a report means only
  that `bazel build` of that target exited 0 during the run, read from `verify.sh`'s table.
- **`proved` per function** is inferred when only the theorem step failed: every contracted
  function without an open goal. If any theorem error is not a goal, nothing is counted.
- **The unproved build** re-implements `build.sh`'s per-crate steps in Python (the standard
  library is still built by `build.sh` itself). If `build.sh` changes how it steps crates,
  `rattlebuild.py` must follow. The crate table is read from `build.sh` as text.
- **Self-checks** are recognised by name and convention (`*check*` binaries, examples with
  `--self-check`); counts come from `N checks, M failed` lines (or, failing those, the libraries'
  `NAME: N passed, M failed` lines at the start of a line). A binary that prints no
  count is judged by its exit status. What a folder's `#! left-out` lines name is not run.
- **Scaffolds are templates**, not derivations: `new crate` and `new app` copy files with
  names filled in. They are kept small and are checked end to end (tests, samples), but a
  generator that adds one declaration (an entity, a route) to an existing app does not exist.
- **The verified build needs a Bazel module** above the folder (`MODULE.bazel` and
  `verify.sh`); a scratch module of symlinks to the checkout works (the end-to-end test does
  this; there a `#! link` or `#! fixture` script is refused when a link leads it out of both the module and
  the checked folder, as in `tls/client`). Planted bugs are built in a copy under `MODULE/build/agent-planted/`, removed after.
- **Not covered**: `live-with-rattle.sh` (servers and browsers), Node checks, the rustc
  proxy, `tools/contracts/mutate.py` (run it yourself for a mutation score).

## Tests

```sh
python3 -m unittest discover -s tools/agent/tests -v          # 61 tests, ~10 s warm, builds ws, docs and a scratch crate with --fast
AGENTKIT_E2E=1 python3 -m unittest discover -s tools/agent/tests   # + new crate -> full check in a scratch module
```

`tests/fixtures/` are real outputs (see its README); `samples/` are real reports (see its
README for the commands that made them).
