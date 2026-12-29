# Building

For a first run, follow the [quickstart](quickstart.md). This page covers full builds and verification.

Cascabel builds two ways: script builds with `rattle build --unproved` (fast;
types and linearity are checked, contracts are not) and verified builds with
Bazel (every contract proved, or the build fails). The persistence crates are
in `db/`.

## Requirements

- x86-64 Linux.
- A bootstrapped [Rattle](https://github.com/anthropics/rattle) checkout at the
  commit pinned in `MODULE.bazel`. The compiler, `build/rattle`, is produced by
  Rattle's bootstrap (hours, several GB) and is not in git. The
  [quickstart](quickstart.md#the-compiler-you-downloaded) shows how to use a
  third party's prebuilt compiler instead, and what is known about it.
- `bazel` (9.3.1) and `node` on `PATH`. Node runs the JavaScript checks; they
  are skipped without it.
- Python 3.11 or later, a C compiler and, for script builds that use SQLite, the system
  `libsqlite3`.

## Environment

From the repository root, set the paths used by the examples and package proof reports.

```sh
export CASCABEL_ROOT="$PWD"
export RATTLE_CHECKOUT=/abs/path/to/rattle/rattle   # contains build/rattle and library/
export CASCABEL_SCRATCH=/abs/path/to/scratch        # default: $HOME/.cache/cascabel
```

- `RATTLE_CHECKOUT` is the directory that contains `build/rattle` and
  `library/`. Scripts take the compiler and the standard library from it.
- `CASCABEL_SCRATCH` is an absolute path to a writable directory on a real disk,
  **outside the repository**, for package scratch files. It defaults to
  `$HOME/.cache/cascabel`. Root scripts also use the ignored `build/` directory.
  Bazel uses its own cache by default. Set `TMPDIR` inside `CASCABEL_SCRATCH`
  for the production harness if your environment already exports it.

Then create `.bazelrc.user` at the repository root (read last by `.bazelrc`;
never commit it). It holds one line, and nothing else is needed:

```
common --override_module=rattle=/abs/path/to/rattle/rattle
```

Use the same absolute path as `RATTLE_CHECKOUT`. Without it a Bazel build
stops at once with `missing input file '@@rattle+//:build/rattle'`; it never
starts a bootstrap. When the pin in `MODULE.bazel` moves, bring the checkout
to the new commit and rebuild its compiler.

## Rattle, unproved (no Bazel)

```sh
./build.sh                       # every crate and binary
./build.sh stopwatch             # just one binary
./check-with-rattle.sh           # build + every self-check + linearity regression + Node side
./live-with-rattle.sh            # curl + two-tab Chromium, stopwatch and board (needs CHROME_LIBS)
examples/board/build-sqlite.sh   # the board with SQLite
examples/todo/build-sqlite.sh    # todo with SQLite
examples/todo/smoke-with-rattle.sh 4823         # live server + curl smoke test, todo
examples/stopwatch/smoke-with-rattle.sh 4823    # the same, stopwatch
server/scripts/smoke-with-rattle.sh 4823        # the same, hello
client/runtime/test/browser.sh   # headless Chromium against the built stopwatch
```

`OUT` picks a different output directory for one run. `RATTLE_FLAGS` passes
flags such as `-O3` or `--threads 8` to every final link. `WITH_TLS=1` adds the
binaries that link `rustls` (needs cargo).

By default `build.sh` builds each library crate once, with Rattle's
`interface`, `bodies` and `object` steps, as Bazel's rules do, then links every
binary against those `.rti` files. The standard library is rebuilt only when
the compiler or the library changes. `REUSE=0` builds each binary from source
in a single command instead.

An unproved build checks types and linearity but ignores contracts and omits
bounds and overflow checks, so it rests on the tests it runs.

## Rattle, proved (Bazel)

The repository is one Bazel module (`MODULE.bazel` at the root). Every crate is
a package: `//core:cascabel_core`, `//json:cascabel_json`,
`//db/schema:db_schema`, `//examples/stopwatch`, and so on. `MODULE.bazel`
pins Rattle's sources with `git_override`; `.bazelrc.user` supplies the
compiler from your checkout of the same commit. The disk cache is reused only
while the toolchain block in `MODULE.bazel`, the rules_rust channel in
`.bazelrc` and the Rattle commit stay the same.

### Commands

```sh
./verify.sh                                         # every crate: verdict, axioms, unproved modules
./verify.sh //core:cascabel_core //db/schema:db_schema
bazel build //core:cascabel_core                    # proved when this exits 0
bazel run //core:cascabel_core.dev                  # fast trial that lists open goals; no verdict
bazel shutdown                                      # when finished for a while
```

`verify.sh` runs one `bazel build` per crate and prints a table. The verdict is
the build's exit status (`proved`, `built unproved`, `FAILS (step)`, `blocked
by` a crate below, or `not analysed`). Axioms and unproved modules are read
from the actions Bazel plans (`bazel aquery`). With `RATTLE_CHECKOUT` exported
it passes the override itself. `VERIFY_STRICT=1` makes it exit 1 unless every
crate is proved; missing evidence exits 2 in either mode. Go by exit status:
an old executable stays in `bazel-bin` after a failed build.

The latest recorded run proved **109 of 121** targets. Two of them,
`//db/sqlite/verdict:sqlite_verdict` and `//db/sqlite/check:check`, are binaries
with conditional verdicts on 26 named foreign assumptions about the C shim and
SQLite. The twelve not proved are `client/js` and three targets blocked by it,
`crypto/fernet`, `db/schema/check`, two contract-tool fixtures (negative tests)
and four targets built unproved by default. Run `./verify.sh` for the current
table; [guarantees.md](guarantees.md) explains each guarantee.

### SQLite

The Bazel SQLite targets (`//db/sqlite`, its verdict and check binaries, and the
examples that use SQLite) compile the pinned amalgamation in
`db/sqlite/vendor/`, which is not in git. Fetch it first, and always before
collecting production evidence:

```sh
db/sqlite/scripts/fetch-sqlite.sh    # SQLite 3.55.0, checked against the published SHA3-256
```

Script builds instead link the system `libsqlite3`, together with the C shim
`db/sqlite/c/cascabel_sqlite.c`. A verdict belongs to one executable: the
script-built binaries and the production evidence's SQLite helper have none
and are tested only. See [sqlite-verification.md](sqlite-verification.md).

### Release evidence

```sh
tools/evidence/check-release.sh                       # reviewed baselines and the reference application
python3 -B tools/evidence/production.py --port 39264  # production evidence (fetch SQLite first)
```

These compare the build's inventory (dependencies, proof exceptions, foreign
assumptions, contract locks) with reviewed baselines. They do not authenticate
the compiler or certify behaviour beyond the tests they run. See
[the evidence tools](../tools/evidence/README.md).

## Proxy check with rustc and Node

```sh
./check-with-rustc.sh
```

It strips contracts and ghost items from the plain-Rattle crates, compiles them
and the examples with rustc (edition 2024), runs every self-check, then, if
`node` is on `PATH`, runs the JavaScript side: the primitives against BigInt,
the JS string-literal escape check, `node --check` on every compiled island,
and the differential test. It catches type and logic errors; it says nothing
about linearity, `#[total]` or proofs. Per-crate scripts add the `antt` checks:
`client/expr/check-with-rustc.sh`, `client/js/check-specs.sh`, and the JSON
projects described in `json/DEVELOPMENT.md`.
