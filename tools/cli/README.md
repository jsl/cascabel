# tools/cli: `cascabel`, one entry point

`tools/cli/cascabel` is the single command for building apps and crates on Cascabel. It is
written for agents first: every subcommand takes `--json` and prints one object with a stable
schema, the exit status is the gate, every error has a stable `code` and a one-line `next`
action, and nothing ever prompts. Python 3 standard library only.

It is a layer **over** [`tools/agent`](../agent/README.md), whose `agentkit` package it imports
as a library (scaffolds, the unproved build, self-checks, must-not-compile demos, the verified
build through the root `verify.sh`, the contract tools, the status table). It adds one manifest
per app with the crate graph resolved for you, `dev` (watch, rebuild, restart), the `migrate`
command surface, `doctor`, and guards against false passes. The root scripts (`build.sh`,
`verify.sh`, ...) are read or called, never edited.

```sh
tools/cli/cascabel new app shop            # examples/shop/: builds and passes its self-check as generated
cd examples/shop
../../tools/cli/cascabel dev               # build, run on its port, rebuild + restart on every edit
../../tools/cli/cascabel test              # build + self-checks + must-not-compile demos (~2 s warm)
../../tools/cli/cascabel check             # the full gate before you stop
```

(Put `tools/cli` on `PATH`, or symlink `tools/cli/cascabel` into it: the script finds its
checkout through the symlink.)

## Commands

| Command | What it does | Built on |
|---|---|---|
| `cascabel new app NAME [--dir D] [--port P]` | Scaffold a minimal app on the secure router (default `examples/NAME`), with a `crates.txt` that also tells `dev` what to run | `tools/agent/new app` + `#!` lines below |
| `cascabel new crate NAME [--dir D]` | Scaffold a plain-Rattle crate that builds and proves as generated | `tools/agent/new crate` |
| `cascabel build [DIR] [--only NAME]` | Unproved build of the folder's crates and binaries (types and linearity only) | `agentkit.rattlebuild` |
| `cascabel dev [DIR] [--port P]` | Build, run, watch; rebuild and restart on change; on a build error the old process keeps serving | this tool |
| `cascabel test [DIR] [--only NAME]` | Unproved build, self-checks, must-not-compile demos (`check --fast`) | `agentkit.check` |
| `cascabel verify [DIR] [--only TARGET]` | Verified build of the folder's Bazel targets: `proved` / `failed` / `blocked` / ... per target | `agentkit.verify` → root `verify.sh` |
| `cascabel check [DIR] [--planted] [--write-status]` | The full gate: build, self-checks, demos, verified build, contract tools | `agentkit.check` |
| `cascabel migrate [DIR] status\|plan\|apply` | Schema migration through the app's `--migrate-*` **convention** (not yet wired to `db/`) | this tool + the app |
| `cascabel status [DIR...]` | Every crate's proof/test status, and the folder's resolved crate graph | `agentkit.status` |
| `cascabel doctor` | What the host has and lacks: compiler, Bazel, `.bazelrc.user`, Node, Chromium, memory, output folder | this tool |
| `cascabel help [COMMAND]` | The table above, or one command's options | |

Options on every command: `--json`, `--root CHECKOUT`, `--out DIR`. Others:
`dev --interval S --debounce S --ready-timeout S --max-cycles N --exit-after S`;
`check --strict-lint --planted --write-status --bazel-shutdown --wait S`;
`verify --accept-unproved --bazel-shutdown --wait S`;
`migrate --db PATH --allow-destructive --bin PATH --timeout S`.

**Where it runs.** `DIR` defaults to the nearest folder at or above the working directory that
holds a `crates.txt`, so every command works from anywhere inside an app. The checkout is
`--root`, else `CASCABEL_ROOT`, else the one holding `DIR` or the working directory, else the
one holding this tool (so an app folder *outside* the checkout works: see `$app` below).

**Environment.** `RATTLE`, `RATTLE_CHECKOUT`, `RATTLE_LIBRARY`, `RATTLE_FLAGS` mean what they
mean to `build.sh`; `CASCABEL_AGENT_OUT` (then `OUT`) is the output folder (default
`ROOT/build/agent`, git-ignored), as for `tools/agent`. An output folder under `/tmp` or inside
the Rattle checkout is refused. `BAZEL` and `NODE` override those tools.
`CASCABEL_MIN_FREE_GIB` (default 12) and `CASCABEL_VERIFY_LOCK` are described under `verify`.

## Exit status and the JSON envelope

Exit **0** ok; **1** a gate did not pass (build, test, proof, refused migration); **2** usage or
environment. With `--json`, stdout carries exactly one object (`dev`: JSON Lines, see below);
schema [`cli.schema.json`](cli.schema.json) (`cascabel-cli/1`):

| Field | Meaning |
|---|---|
| `schema` | `"cascabel-cli/1"` |
| `command` | `new`, `build`, `dev`, `test`, `check`, `verify`, `migrate`, `status`, `doctor`, `help` (`cascabel` for an unknown command) |
| `ok`, `exit` | the gate, and the process's exit status (`ok` ⇔ `exit == 0`) |
| `code` | `null` when ok; otherwise a stable code (below) |
| `message` | one line |
| `next` | one line, the action to take next (`null` when there is none) |
| `root`, `dir` | the checkout, and the folder acted on (relative to `root` when inside it) |
| `data` | per command: `#/$defs/data_COMMAND` in the schema |

`data` by command: `build` → `status`, `binaries[{name,path}]`, `order` (every crate the folder
needs, dependencies first), `stepped`, `failed`, `diagnostics[]` (agentkit's diagnostic objects:
`file`, `line`, `kind`, `message`, `hint`), `notes`, `commands`, `log`. `test`/`check` →
`report` (the `tools/agent/check` report, **unchanged**: [REPORT.md](../agent/REPORT.md)),
`order`, `notes`; on failure `code` is the report's first `next_actions[].action`
(`fix-compile-error`, `demo-accepted`, `open-goals`, ...) and `next` its text. `verify` →
`targets[]` (`target`, `verdict`, `failed_step`, `blocked_by`, `axioms`, `unproved_modules`,
`open_goals`, `log`), `counts`, `proof[]` (per crate: `contracted`, `proved`, `open`),
`next_actions[]`, `diagnostics[]`. `dev` → `stats`, `pids` (every app process it started),
`leftover` (those alive at exit: always empty unless something is badly wrong), `log`, `state`.
`migrate` → `wired_to: "convention"`, `result` (the app's object), `argv`, `exit_code`,
`stderr_tail`, `build`. `status` → `crates[]` (`tools/agent/status` rows), `manifests[]`.
`doctor` → `checks[]` (`name`, `status` ok/warn/missing, `detail`, `fix`, `needed_for`), `can_run`.

What `doctor` says of the compiler and Bazel (anything `missing` makes it exit 1, and
`can_run` is false for the commands that need it). CHECKOUT is `RATTLE_CHECKOUT`, or the
default checkout when neither it nor `.bazelrc.user` is there:

| Host | Check that is `missing` | `can_run` is false for |
|---|---|---|
| compiler and Bazel work | none (exit 0) | none |
| the same with `RATTLE_CHECKOUT` set, and a `.bazelrc.user` that names no checkout or one without a compiler | none (exit 0); `bazelrc-user` is a `warn` | none |
| `RATTLE_CHECKOUT` unset, and such a `.bazelrc.user` | `bazelrc-user` | `verify`, `check` |
| `RATTLE` names no compiler, CHECKOUT`/build/rattle` is there | `compiler` | all but `verify`, which does not read `RATTLE` |
| `RATTLE` names a compiler, CHECKOUT`/build/rattle` is not there | `bazelrc-user` (where the verified build gets its compiler) | `verify`, `check` |
| no compiler | `compiler`, `bazelrc-user` | all |
| no Bazel | `bazel`: `no Bazel found ...` | `verify`, `check` |
| Bazel is there, `--version` fails, prints nothing or takes over 20 s | `bazel`: `PATH is there, but ...`, with what the call did | `verify`, `check` |

`verify.sh` passes a nonempty `RATTLE_CHECKOUT` to Bazel and reads a relative path from
the module root. If the variable is empty or unset, `cascabel verify` leaves the choice
to Bazel when `.bazelrc.user` exists. Otherwise it passes the default checkout. A plain
`bazel build` and the planted builds in `check --planted` read the file when present.

`doctor` checks for an executable `build/rattle` at the expected path. It reads override
lines as text and does not resolve Bazel settings or check Git. Even with
`can_run.verify` true, verification can stop with `verify-error` if Bazel selects a
different checkout or the checkout is dirty or at the wrong revision. Follow the
[build setup](../../docs/building.md#environment) to align the paths and revision.

### Error codes

| Code | Exit | When |
|---|---|---|
| `usage` | 2 | bad arguments |
| `not-a-checkout`, `no-such-dir`, `no-manifest` | 2 | `--root` has no `build.sh`; `DIR` missing; no `crates.txt` at or above the cwd |
| `out-in-tmp`, `out-in-rattle-checkout` | 2 | the output folder is under `/tmp` or inside the Rattle checkout |
| `no-compiler`, `toolchain-failed` | 2 | no compiler at `RATTLE`/`RATTLE_CHECKOUT`; the standard library build failed |
| `manifest-syntax`, `duplicate-name` | 2 | a bad `crates.txt` line (file:line in `message`) |
| `unknown-crate` | 2 | a dependency no `build.sh` entry or `crates.txt` declares; `data` has `crate`, `needed_by`, `file`, `line`, `suggestions` |
| `missing-source`, `crate-cycle`, `duplicate-crate` | 2 | a crate root file is missing; crates depend on each other in a cycle; two `crates.txt` declare one name with different roots |
| `nothing-to-build` | 1 | the folder declares nothing to build |
| `build-failed` | 1 | a compiler error; `message` and `next` name the first `file:line` |
| (report action codes) | 1 | `test`/`check`: the report's first next action (`fix-compile-error`, `fix-selfcheck`, `demo-wrong-error`, `open-goals`, `false-goal`, ...) |
| `verify-not-covered` | 1 | `check --only` kept no Bazel target, so nothing was verified |
| `unknown-target` | 2 | an `--only` name that is not exactly a crate/binary (or, for `verify`, a Bazel target) of the folder |
| `nothing-to-verify`, `no-module` | 1, 2 | no `rattle_*` rule in `DIR/BUILD.bazel` (apps are Rust dialect); no Bazel module above `DIR` |
| `verify-failed`, `verify-blocked`, `verify-not-analysed`, `verify-unproved`, `target-not-covered` | 1 | a requested target's verdict is not `proved` (`target-not-covered`: `verify.sh` printed no row for it) |
| `verify-error` | 2 | `verify.sh` printed no table |
| `low-memory`, `verify-busy` | 2 | under `CASCABEL_MIN_FREE_GIB` available, or another verified build holds the lock (`--wait S` waits) |
| `port-in-use`, `no-runnable-binary`, `ambiguous-binary` | 2 | `dev`: the port already answers; no binary to run; several (add `#! run`) |
| `leftover-process` | 1 | `dev` exited but a process it started is still alive (`next` names the pids) |
| `migrate-not-declared` | 2 | no `#! migrate NAME` in `crates.txt` |
| `migrate-unsupported`, `migrate-bad-output`, `migrate-timeout` | 2 | the binary does not implement the contract, printed something else, or ran past `--timeout` |
| `migrate-refused`, `migrate-failed` | 1 | the app refused (e.g. destructive without `--allow-destructive`), or reported an error |
| `bad-name`, `exists`, `outside-checkout`, `new-failed` | 2 | `new`: unusable name; target folder not empty; `--dir` outside the checkout |
| `doctor-missing` | 1 | `doctor`: something required is missing (`next` is its fix) |
| `internal-error` | 2 | a bug in this tool (`data.traceback`) |

## The manifest: `crates.txt`

One file per app or crate folder, in **exactly** the format `tools/agent` and the root
`build.sh` integrator already use, plus `#!` lines they ignore. A test reads every
`crates.txt` in the checkout both ways and requires the same result.

```
# comment
bin shop examples/shop/src/main.rs core std cascabel_core cascabel client_expr client_runtime db_schema ...
crate cascabel_hours examples/shop/hours/src/lib.rt core std
#! selfcheck shop --self-check          # tools/agent: self-check arguments (`skip`: build only)
#! expect shop shop self-check:         # tools/agent: the self-check must print this
#! run shop                             # cascabel: the binary `dev` runs [ARG...]
#! port 4900                            # cascabel: PORT for `dev`
#! dev-env DANGEROUSLY_INSECURE_COOKIES=1
#! dev-env SESSION_KEY=random-hex:32    # 32 random bytes, hex, drawn once per dev session
#! dev-env DEMO_PASSWORD=hex:demo-pass  # the hex of these bytes
#! watch ../shared                      # cascabel: more paths for `dev` to watch (from this folder)
#! migrate shop                         # cascabel: this binary implements the migrate contract
```

| Line | Meaning |
|---|---|
| `[crate\|bin\|binary] NAME PATH DEP...` | A crate or binary; `PATH` from the checkout root (`$here`, `$lib`, `$db` as in `build.sh`). Without the keyword, a path ending in `src/lib.rt`/`src/lib.rs` is a crate. `DEP...` are the crates its root **uses directly** |
| `$app/...` in `PATH` | (cascabel only) the folder holding this `crates.txt`: an app outside the checkout. `tools/agent/check` cannot read such a line; `cascabel build/test/check` can |
| `#! selfcheck`, `#! expect`, `#! count-lines`, `#! link`, `#! fixture`, `#! left-out` | as in [tools/agent](../agent/README.md#what-a-folder-declares-for-the-tools). `build`, `test`, `check`, `dev` and `migrate` run the scripts of `link` lines, and `test` and `check` those of `fixture` lines; each must be a file inside the checkout or the app's own folder (`$app/...`) |
| `#! run NAME [ARG...]` | the binary `dev` runs; default: the only non-`*check*` binary, or the one named like the folder |
| `#! port N` | `PORT` for `dev` (after `--port` and the environment's `PORT`) |
| `#! dev-env KEY=VALUE` | environment for `dev` and `migrate`; the caller's environment wins; values are never printed (`random-hex:N`, `hex:TEXT`) |
| `#! watch PATH...` | extra paths `dev` polls |
| `#! migrate NAME` | `NAME` implements the migrate contract (below); without it `migrate` refuses |

**The crate graph is resolved, never typed.** A line lists only the crates its root uses
directly. Everything below them comes from the root `build.sh` (its `CRATES` table, parsed as
text) and from every library folder's own `crates.txt` (which may be ahead of `build.sh`:
e.g. `cascabel_mail_queue` is only in `mail/crates.txt` today; a library's line wins over
`build.sh`'s, and `notes` says so), then the folder's own lines. The order is computed
(dependencies first, `build.sh` order where free), so the order of lines does not matter. A
dependency nobody declares stops with `unknown-crate`, naming the line that needs it and the
closest known names:

```
cascabel build: FAILED [unknown-crate]: shop/crates.txt:2: `shop` depends on `cascabel_jsn`, which no build.sh entry or crates.txt declares
next: did you mean `cascabel_json`? fix the dependency on shop/crates.txt:2, or declare `crate cascabel_jsn PATH DEP...` in a crates.txt
```

`cascabel status DIR` (or `build --json`'s `data.order`) prints the resolved order.

## `dev`

1. Builds (`build`), copies the binary to `OUT/dev/NAME.PID.GEN`, and starts the copy with the
   manifest's `dev-env`, `PORT`, its own process group, and output to `OUT/dev/NAME.log`. It
   then waits (`--ready-timeout`) until the port answers. Running a copy means a rebuild never
   touches the file that is running.
2. Polls the folder (and its own crates' folders and `#! watch` paths; not `build/`, dot files,
   logs or `status.json`) every `--interval` seconds; after a change it waits until nothing has
   changed for `--debounce` seconds, then rebuilds.
3. Build passed: stops the running process (SIGTERM to its group, SIGKILL after 5 s), starts the
   new one. Build failed: **the old process keeps serving**, and the line shows the first error.
   The app exiting on its own is reported; the next change starts it again.
4. Exit (`--max-cycles`, `--exit-after`, Ctrl-C, SIGTERM, SIGHUP): stops the process it started,
   removes the copies, and reports `leftover: []`. It never signals a process it did not start.
   On Linux the app also gets SIGTERM if `dev` itself is killed (`PR_SET_PDEATHSIG`); copies a
   killed run left behind are removed by the next run.

One line per cycle (`dev #2 change: shop/src/main.rs; built in 0.8 s; restarted shop
generation 2 pid 4242 on http://127.0.0.1:4900/: listening`). With `--json`, one JSON object
per line (`cascabel-cli-dev/1`, `#/$defs/dev_event`: `watching`, `started`, `restarted`,
`build-failed` with `running` and `diagnostics`, `child-exited`, `port-in-use`), and the last
line is the envelope. `OUT/dev/NAME.state.json` always holds `dev_pid`, `child_pid`, `port`,
`generation` and `status`, for an agent that started `dev` in the background.

## `verify` and false passes

`verify` runs `verify.sh` on the exact `//PKG:NAME` labels of the folder's `rattle_*` rules and
reads its table. A target is `proved` only if `verify.sh` printed a row for **that exact
label** with verdict `proved` (its `bazel build` exited 0 in this run). Guards:

- `--only NAME` must be exactly one of the folder's target names: a prefix, a binary name or a
  typo is `unknown-target` (exit 2), never a filter that keeps nothing and passes.
- A requested target missing from the table is `target-not-covered`, not a pass; no target at
  all is `nothing-to-verify` (exit 1).
- `built unproved` (`proved = False`) fails unless `--accept-unproved`, and is never counted
  as proved.
- `check --only` that keeps no Bazel target of a folder that has some fails with
  `verify-not-covered`: `check` is the full gate.
- Shared host: refuses to start under `CASCABEL_MIN_FREE_GIB` (default 12) GiB available, and
  takes a lock (`CASCABEL_VERIFY_LOCK`, default `OUT/verify.lock`) so one verified build runs
  at a time per output folder; `--wait S` waits for either. `--bazel-shutdown` stops the
  module's Bazel server afterwards.

## The migrate contract

`cascabel migrate` is **wired to a convention, not to `db/`**: a sibling lane is building
migration plan/preview/apply in `db/`; once it lands, the app (or a `db/` helper it calls)
implements this contract and nothing in `cascabel` changes.

- The app's `crates.txt` says `#! migrate NAME` (an app that does not implement the flags would
  ignore them and start serving, so `migrate` refuses without the line).
- `cascabel migrate [DIR] ACTION` builds `NAME` (or runs `--bin PATH`) as
  `NAME --migrate-status | --migrate-plan | --migrate-apply [--migrate-allow-destructive]`,
  with the manifest's `dev-env` and, with `--db PATH`, `CASCABEL_DB=PATH`. It is stopped after
  `--timeout` (300 s).
- The binary prints **exactly one JSON object on stdout** (logs on stderr), schema
  [`migrate.schema.json`](migrate.schema.json) (`cascabel-migrate/1`): `action`, `database`,
  `current`/`target` (schema fingerprints), `pending`, `steps[]` (`id`, `kind`, `entity`,
  `detail`, `destructive`, `rows_affected`), `destructive`, and for `apply` `applied[]`,
  `backup` (where the database was copied before the first step), `refused {code, reason}`,
  `error {code, message}`.
- Exit 0 done; 1 error (with `error`); 3 refused (with `refused`; nothing changed). `apply`
  must refuse destructive steps unless `--migrate-allow-destructive`, and back up first.
- `status` and `plan` never write.

The tests drive a fake app (`tests/fixtures/fake_migrate_app.py`) through status, plan, a
refused apply, an allowed apply with backup, garbage output, a missing implementation, an
error and a hang, and build a real Rattle binary that implements `--migrate-status`.

## How `cascabel` calls `tools/agent`

It imports `agentkit` and never forks its logic. It resolves the crate graph (including library
`crates.txt` files) and passes the resolved `table=` directly to `rattlebuild.build` and
`check.check`, and `root=` to `check.check` for app folders outside the checkout (no global
monkey-patching).

Also note: `buildtable.merged` still only reads `build.sh` plus the target folder's
`crates.txt` (so standalone `tools/agent/check` cannot build a folder that uses
`cascabel_mail_queue`, because it is only in `mail/crates.txt`).

## Tests

```sh
python3 -m unittest discover -s tools/cli/tests -v                     # 46 tests, ~20-30 s warm
CASCABEL_CLI_VERIFY=1 python3 -m unittest discover -s tools/cli/tests  # + verified builds (Bazel)
```

Unit: every `crates.txt` read identically by both parsers; the extensions; manifest errors;
resolution (order across `build.sh` and library `crates.txt`, `unknown-crate` with line and
suggestion, transitive unknown, cycle, missing source); envelopes against the schema; `/tmp`
refusal; `doctor` on a made-up host, in each state of the table above; usage errors as JSON;
`status`; the migrate convention against the fake app. These run without a compiler too: they
resolve crate graphs against a stand-in Rattle checkout.

End to end: these compile, so without a compiler they are skipped, with the reason. They scaffold
into a scratch module of symlinks under `$CASCABEL_SCRATCH/cli/tests`, never the repository:
`new app`, `build` (from inside the app) and `test` (from elsewhere); a compile error located;
`dev`: edit → rebuild → restart with the old pid gone and new text served, a build error keeping
the old pid serving, a fix restarting, Ctrl-C leaving no process and no copy; a taken port
refused; SIGTERM; SIGKILL of `dev` taking the app with it; `--max-cycles`; `migrate` building a
real binary; an app outside the checkout (`$app`) using `cascabel_mail_queue`; `new crate` →
`test` (demo refused) → (`CASCABEL_CLI_VERIFY=1`) `verify` proved, a planted bug `verify-failed`,
`check --only BINARY` → `verify-not-covered`, `check` proved. Ports 4810-4812
(`CASCABEL_CLI_PORTS`).

## Honest limits

- **The unproved build re-steps every non-std crate each time** (agentkit's builder has no
  per-crate cache): about 0.8 s for the scaffolded app here, so a `dev` cycle is about a second.
- `dev` polls; it does not use inotify. Edits inside `build/`, dot files and `*.log` are ignored.
- `test`/`check`'s report says the checkout's commit, also for an app outside the checkout.
- `migrate` is a convention with a fake app behind it; no Cascabel app implements it yet.
- `doctor` reports what it finds; it installs nothing. The Chromium/Node checks only say whether
  the live tests (`live-with-rattle.sh`) could run; `cascabel` does not run them.
- No `cascabel` command runs `live-with-rattle.sh`, the rustc proxy or `tools/contracts/mutate.py`.
