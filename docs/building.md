# Building

This page covers builds and verification from the current sources. The
[quickstart](quickstart.md) uses Cascabel v0.2.2 and its older compiler.

Cascabel builds two ways: script builds with `rattle build --unproved` (fast;
types and linearity are checked, contracts are not) and verified builds with
Bazel (every contract proved, or the build fails). The persistence crates are
in `db/`.

## Requirements

- x86-64 Linux with AVX2.
- [Rattle Foundation](https://github.com/rattle-foundation/rattle) sources,
  compiler and AnTT checker at the revision pinned in `MODULE.bazel`.
- `bazel` (9.3.1) and `node` on `PATH`. Use Node 24 for the live WebSocket
  checks. The reconnect tests rely on a close event after a failed connection.
  Node 22.16.0 failed those cases locally. The root check skips the JavaScript
  tests if Node is missing.
- Python 3.11 or later, a C compiler and, for script builds that use SQLite, the system
  `libsqlite3`.

## Install Rattle

From the Cascabel root, use Git, curl, GNU tar, xz and `sha256sum` to install
[v0.1.0-preview.4](https://github.com/rattle-foundation/rattle/releases/tag/v0.1.0-preview.4).
This uses a separate directory so the v0.2.2 quickstart can keep `../rattle`.
To use a clean checkout you already have, set `rattle_src` to its path here
and under [Environment](#environment). Keep the whole checkout together for
the standard library sources, AnTT and the x86 model.

If both matching tools are already installed, skip to [Environment](#environment).
Otherwise start with no `rattle/build` directory in the checkout. Choose a new
path if you want to keep an existing build.

```sh
(
  set -eu
  rattle_src=../rattle-v0.1.0-preview.4
  if [ ! -e "$rattle_src/.git" ]; then
    git clone --depth 1 --branch v0.1.0-preview.4 https://github.com/rattle-foundation/rattle.git "$rattle_src"
  fi
  cd "$rattle_src"
  test "$(git rev-parse HEAD)" = 9e57822798fe1ee3dd8db771fc9cd88ac631c053
  mkdir rattle/build
  cd rattle/build
  archive=rattle-x86_64-linux.tar.xz
  curl --proto '=https' --proto-redir '=https' -fL -o "$archive" \
    "https://github.com/rattle-foundation/rattle/releases/download/v0.1.0-preview.4/$archive"
  echo "28c8ecdd1abdf68c17d87b962b176458b3c00cf6e19b6eb7bab692b1baa77ef8  $archive" | sha256sum -c -
  tar -xJOf "$archive" rattle-x86_64-linux/rattle > rattle
  echo "92172bca5632c6940f13a93da7af946df35c637191c1d41e501b0d5a80ff3570  rattle" | sha256sum -c -
  mkdir -p cargo/release
  tar -xJOf "$archive" rattle-x86_64-linux/antt > cargo/release/antt
  echo "2365be130781cfd2298f9dddd064ef1c8bce86f654443d206b49bd784651ebe6  cargo/release/antt" | sha256sum -c -
  chmod +x rattle cargo/release/antt
)
```

Stop if any command fails. The hashes identify the archive and both executables.
Script builds and proofs trust the compiler. Standalone spec checks such as
`civil/scripts/check-specs.sh` use AnTT at
`$RATTLE_CHECKOUT/build/cargo/release/antt`.
To build both tools yourself, replace the steps from `mkdir rattle/build`
onward with `cd rattle` and the commands in the
[pinned bootstrap guide](https://github.com/rattle-foundation/rattle/blob/9e57822798fe1ee3dd8db771fc9cd88ac631c053/rattle/README.md#building-from-source).

## Environment

From the Cascabel root, check the revision and set the paths used by the
examples and package proof reports. Stop if the check fails.

```sh
export CASCABEL_ROOT="$PWD"
export CASCABEL_SCRATCH="$HOME/.cache/cascabel"
unset RATTLE_CHECKOUT RATTLE RATTLE_LIBRARY X86_MODEL ANTT ANTT_LIB
rattle_src=../rattle-v0.1.0-preview.4
if [ "$(git -C "$rattle_src" rev-parse HEAD)" = 9e57822798fe1ee3dd8db771fc9cd88ac631c053 ] &&
   [ -x "$rattle_src/rattle/build/rattle" ] &&
   [ -x "$rattle_src/rattle/build/cargo/release/antt" ]; then
  export RATTLE_CHECKOUT="$(cd "$rattle_src/rattle" && pwd)"
else
  echo "Check the Rattle revision and both executables before continuing." >&2
  false
fi
```

- `RATTLE_CHECKOUT` is the directory that contains `build/rattle` and
  `library/`. Scripts take the compiler and the standard library from it.
- `CASCABEL_SCRATCH` is an absolute path to a writable directory on a real disk,
  **outside the repository**, for package scratch files. It defaults to
  `$HOME/.cache/cascabel`. Root scripts also use the ignored `build/` directory.
  Bazel uses its own cache by default. Set `TMPDIR` inside `CASCABEL_SCRATCH`
  for the production harness if your environment already exports it.

Put the line printed by this command in `.bazelrc.user` at the repository
root. Replace any previous Rattle override. Bazel reads this file last.
Keep it out of git.

```sh
printf 'common --override_module=rattle=%s\n' "${RATTLE_CHECKOUT:?Check the Rattle checkout first}"
```

Without the override a direct Bazel build
stops at once with `missing input file '@@rattle+//:build/rattle'`; it never
starts a bootstrap. When the pin in `MODULE.bazel` moves, bring the checkout
to the new commit and install the matching compiler and AnTT checker.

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

By default (`REUSE=1`), `build.sh` builds each library crate once, with Rattle's
`interface`, `bodies` and `object` steps, as Bazel's rules do, then links every
binary against those `.rti` files. The standard library is rebuilt only when
the compiler or the library changes. `REUSE=0` builds each binary from source
in a single command instead.

With `REUSE=1` or `REUSE=0`, `build.sh` checks types and linearity and skips
contract proofs. By default, it also checks bounds and arithmetic overflow
at run time outside the standard library. A narrowing integer cast keeps
the low bits. Use the verified build below to check contracts.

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
from the actions Bazel plans (`bazel aquery`). `VERIFY_STRICT=1` makes it exit 1
unless every crate is proved. Missing evidence exits 2 in either mode.
Go by exit status. An old executable stays in `bazel-bin` after a failed build.

With a nonempty `RATTLE_CHECKOUT`, `verify.sh` requires a clean Git checkout
at the full `MODULE.bazel` pin and an executable `build/rattle`. Untracked
files count unless ignored. If a check fails, the script exits 2 before
querying Bazel. If the checks pass, it supplies the override to Bazel.
An empty or unset variable leaves the choice to Bazel. In that case the
first build must resolve to a clean, pinned checkout too. In both cases
`verify.sh` follows `external/rattle+` under Bazel's output base after each
build and action query. It exits 2 without a table if Bazel uses a different
directory. It checks the checkout again before printing the table.
These checks assume ordinary Bazel and Git, one output base for all
commands and a checkout that stays unchanged throughout the run.
Only the [release evidence checks](../tools/evidence/README.md) require
the published compiler's exact bytes.

The v0.2.2 run with Rattle `3237c149` proved **109 of 121** targets. Two of them,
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
assumptions, contract locks) with reviewed baselines. The
[evidence tools](../tools/evidence/README.md) also require `build/rattle`
to match the [published x86-64 Linux compiler](#install-rattle) by SHA-256
and version. A local bootstrap may produce different bytes. The checks
cannot establish how the compiler was built or certify behaviour beyond
the tests they run.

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
