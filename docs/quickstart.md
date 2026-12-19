# Run Cascabel 0.1.0

The starter is a small notes application with typed routes and an in-memory
store. It runs on x86-64 Linux. You need Git, Bash, Python 3.11 or later and
a working Rattle compiler. You can try it without Bazel, a database server or Shed.

## Get the release

[Shed’s Cascabel guide](https://shedpkg.dev/#with-cascabel) shows how to find libraries and use their Bazel targets. For the [Shed CLI](https://github.com/jsl/cascabel/tree/main/tools/shed), use a separate checkout of `main` and follow the [CLI setup](https://shedpkg.dev/#guide). From its root, run `"$shed" plan --root shed/money`. The release tag below predates the CLI.

Run these commands from a directory where you keep source checkouts. Leave
the terminal in the Cascabel checkout for the remaining steps.

```sh
git clone --branch v0.1.0 --depth 1 https://github.com/jsl/cascabel.git
cd cascabel
export CASCABEL_ROOT="$PWD"
export CASCABEL_SCRATCH="$HOME/.cache/cascabel"
mkdir -p "$CASCABEL_SCRATCH"
export TMPDIR="$CASCABEL_SCRATCH"
```

Use a writable, disk-backed scratch directory outside the repository.
The tag checks out a detached commit. Create a branch before committing
application changes.

## Choose a compiler

Cascabel pins Rattle to `3237c1496bb7566637d2bacf51c67d8c984d4e56` in
`MODULE.bazel`. If you already built that revision, set `RATTLE_CHECKOUT`
to the directory containing both `build/rattle` and `library/`. For example,
if the Rattle repository is next to Cascabel, use the following path.

```sh
export RATTLE_CHECKOUT="$CASCABEL_ROOT/../rattle/rattle"
```

If you need to build the compiler, install [rustup](https://rustup.rs/),
Bash 4.4 or newer and GNU coreutils 8.31 or newer. The
[pinned bootstrap guide](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/README.md#building-from-source)
estimates four to six hours on 12 cores with 32 GiB of memory. The bootstrap
needs network access. With the sibling path above and no existing Rattle clone,
run this once.

```sh
git clone https://github.com/anthropics/rattle.git ../rattle
git -C ../rattle checkout --detach 3237c1496bb7566637d2bacf51c67d8c984d4e56
(cd ../rattle/antt && rustup target add x86_64-unknown-linux-musl)
(cd "$RATTLE_CHECKOUT" && ./bootstrap.sh)
```

## Start the notes example

```sh
test -x "$RATTLE_CHECKOUT/build/rattle" &&
  test "$(git -C "$RATTLE_CHECKOUT" rev-parse HEAD)" = 3237c1496bb7566637d2bacf51c67d8c984d4e56 &&
  OUT="$CASCABEL_ROOT/build" ./build.sh hello &&
  ./build/hello --self-check &&
  HOST=127.0.0.1 PORT=39279 ./build/hello
```

Look for `self-check: all passed`. Open [the home page](http://127.0.0.1:39279/)
to add a note, or use a second terminal to try a typed route.

```sh
curl -fsS http://127.0.0.1:39279/hello/world
```

The HTML includes `Hello, world!`. Press Ctrl+C in the server terminal to stop.
Restarting clears the notes. If the port is busy, change it in both commands.
If the first command exits silently, check the compiler path and revision.

## Verify the example

The starter script uses `--unproved`. Its self-check exercises the application.
To check the executable's proof obligations, install Bazel 9.3.1 and run the
following command with the same exported compiler path.

```sh
VERIFY_STRICT=1 ./verify.sh //examples/hello:hello
```

The verified build produces a separate executable. See
[Building](building.md) for the complete toolchain, [Guarantees](guarantees.md)
for what the checks establish and [Production evidence](production-evidence.md)
for durable storage and worker lifecycle tests.

## Create an application

From a writable Cascabel checkout, generate a separate example and run its
fast tests. Choose an unused directory name under `examples/`.

```sh
tools/cli/cascabel new app notebook --port 39280
(cd examples/notebook && ../../tools/cli/cascabel test)
```

Read `examples/notebook/README.md` for its routes, local sign-in settings and
startup instructions. This generated app starts without a verified Bazel
target. The [CLI guide](../tools/cli/README.md) covers the development loop.
Use a separate clean checkout for release evidence.
