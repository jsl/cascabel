# Run Cascabel 0.2.2

These steps use the compiler pinned by the Cascabel v0.2.2 tag. For the
current sources, follow [Install Rattle](building.md#install-rattle).

Build a small notes application and fetch a page from it, starting from an
x86-64 Linux machine with nothing installed. The steps download a prebuilt
Rattle compiler that a third party published, not Cascabel or the Rattle
project, and check that its SHA-256 is the one printed here. If you would
rather not run it, [build the compiler yourself](#build-the-compiler-yourself).

**This quick path checks no proof.** It is an unproved build: types and
linearity are checked, contracts are not. To check the proofs, continue with
[Verify the example](#verify-the-example).

Measured on 2026-12-28 in a fresh `ubuntu:24.04` container (4 CPUs, 12 GiB
memory limit): **21 to 36 seconds** for all the steps in six of seven runs by a
script on a fast connection. In the other, step 4 took 3 minutes 42 seconds
and the whole run 4 minutes 5 seconds. Half to two thirds of a fast run is
downloading, so your time depends on your network.

## Before you start

- x86-64 Linux. Rattle asks for a processor with AVX2. The commands are tested
  on Ubuntu 24.04; elsewhere, install the same three packages your own way.
- About 1.3 GB of disk and 340 MB of downloads. The build used under 2 GB of memory.
- Bash. You do not need Bazel, Python, Node, a C compiler, a database server
  or Shed for the steps below.

Open a terminal in the directory where you keep source checkouts, and stay in
that terminal through step 6.

## Steps

**1. Make an empty directory and enter it. Then install Git, curl and the
certificates they use.** If you are already root and have no `sudo`, leave
that word out. If `mkdir` says that the directory exists, stop and choose
another name: the later steps change and delete files under `rattle/` in the
current directory.

<!-- check: directory -->
```sh
mkdir cascabel-quickstart && cd cascabel-quickstart
```

<!-- check: packages -->
```sh
sudo apt-get update &&
  sudo apt-get install -y --no-install-recommends ca-certificates curl git
```

**2. Fetch Rattle at the commit Cascabel v0.2.2 pins in `MODULE.bazel`.** The build
reads the standard library from this checkout.

<!-- check: rattle -->
```sh
git init -q rattle
git -C rattle fetch --depth 1 https://github.com/rattle-foundation/rattle.git 3237c1496bb7566637d2bacf51c67d8c984d4e56
git -C rattle checkout -q --detach 3237c1496bb7566637d2bacf51c67d8c984d4e56
```

**3. Download the compiler and check its hash.** Look for
`rattle/rattle/build/rattle: OK`. If the hash does not match, the file is
removed; stop. The file is a third party's build. Read
[where it comes from and what the hash does not show](#the-compiler-you-downloaded)
before you run it.

<!-- check: compiler -->
```sh
mkdir -p rattle/rattle/build
rm -f rattle/rattle/build/rattle
curl --proto '=https' -fL -o rattle/rattle/build/rattle https://github.com/jtrefry/rattle-framework-api/releases/download/rattle-3237c14/rattle
echo "f33002fbf311d44a0c1d4df229dbcbed5bdb06e401a992fb12f615fdc35747e0  rattle/rattle/build/rattle" | sha256sum -c &&
  chmod +x rattle/rattle/build/rattle ||
  { rm -f rattle/rattle/build/rattle; false; }
```

**4. Get Cascabel and point it at the compiler.** The tag checks out a
detached commit. Create a branch before committing application changes. This
checkout contains an older quickstart page; keep following this one. `unset`
clears any compiler, library and x86 model overrides from other checkouts.

<!-- check: cascabel -->
```sh
git clone --branch v0.2.2 --depth 1 https://github.com/jsl/cascabel.git
cd cascabel
unset RATTLE RATTLE_LIBRARY X86_MODEL
export RATTLE_CHECKOUT="$(cd ../rattle/rattle && pwd)"
```

**5. Build the `hello` example and run its self-check.** Look for
`self-check: all passed`. These are tests, not proofs.

<!-- check: build -->
```sh
./build.sh hello &&
  ./build/hello --self-check
```

**6. Start the server.** It prints `listening on http://127.0.0.1:39279` and
keeps this terminal; Ctrl+C stops it.

<!-- check: serve -->
```sh
HOST=127.0.0.1 PORT=39279 ./build/hello
```

**7. Ask for a page from a second terminal.** The HTML includes
`Hello, world!`.

<!-- check: request -->
```sh
curl -fsS http://127.0.0.1:39279/hello/world
```

To add a note, open [the home page](http://127.0.0.1:39279/) in a browser on
the same machine; the server does not answer other machines. Restarting clears
the notes. If the port is busy, change it in both commands.

`tools/quickstart/check.sh` in the repository's `main` branch reads these
commands from this page and runs them, with the server in the background, and
fails if any of them does.

## The compiler you downloaded

The file is the asset `rattle` of
[release rattle-3237c14](https://github.com/jtrefry/rattle-framework-api/releases/tag/rattle-3237c14)
in jtrefry/rattle-framework-api, with thanks to its publisher. The release
carries Rattle's licence (Apache 2.0) and notice. It is not published by
Cascabel or by the Rattle project.

That this binary is what a bootstrap of Rattle `3237c1496bb7` produces is an
assumption, with this evidence and no more:

- One publisher's asset has the full hash.
- A second project reports the same first 12 digits from its own bootstrap.
- Cascabel's own bootstrap has not reproduced it: Cascabel has not yet run a
  bootstrap of its own to compare.

The hash check shows that you have the same file, not that the file is
trustworthy. The verified build below uses this compiler too, so it rests on
the same assumption.

### Build the compiler yourself

To avoid the download, replace step 3 with Rattle's bootstrap. The
[pinned bootstrap guide](https://github.com/rattle-foundation/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/README.md#building-from-source)
estimates four to six hours on 12 cores with 32 GiB of memory, and lists what
to install first. We have not run this path for this page.

```sh
(cd rattle/antt && rustup target add x86_64-unknown-linux-musl)
(cd rattle/rattle && ./bootstrap.sh)
```

## What this does not show

- No contract or proof is checked in steps 1 to 7. The compiler says so while
  it builds: `note: this build checks no proof, so no theorem covers it`.
- An unproved build also omits bounds and overflow checks. Rattle makes no
  guarantees for such builds, and says that even safe code in them can corrupt
  memory, so keep this one on your own machine.
- The notes live in memory. Storage, sign-in and deployment are not part of
  this example.

## Verify the example

The build above used `--unproved`, and its self-check only runs tests. To check
the executable's proofs, install Bazel 9.3.1 as `bazel`, Python 3.11 or later
and gcc. On Ubuntu 24.04 this command installs Python 3.12.

```sh
sudo apt-get install -y --no-install-recommends python3
```

Stop the server with Ctrl+C and use that first terminal. It is in the Cascabel
checkout and has `RATTLE_CHECKOUT` set.

```sh
VERIFY_STRICT=1 ./verify.sh //examples/hello:hello
```

Look for `proved` in the table and exit status 0. On 2026-12-28 this proved the
example; Bazel reported 2 minutes 43 seconds on 12 cores, from an empty build
cache, using its `processwrapper-sandbox`. Its processes used 8.8 GiB of memory
at the highest sample, and 14.4 GiB with the file cache; allow 16 GiB and about
10 GB of disk. We measured it on a development machine with Bazel's downloads
already present, not in the fresh container. The verified build produces a
separate executable and leaves `build/hello` as it was.

See [Building](building.md) for the complete toolchain, [Guarantees](guarantees.md)
for what the checks establish and [Production evidence](production-evidence.md)
for durable storage and worker lifecycle tests.

## Create an application

This needs Python 3.11 or later as well; the command that installs it is in
[Verify the example](#verify-the-example). Stop the server with Ctrl+C and use
that first terminal, which is in the Cascabel checkout and has
`RATTLE_CHECKOUT` set. Generate a separate example and run its fast tests.
Choose an unused directory name under `examples/`.

```sh
tools/cli/cascabel new app notebook --port 39280
(cd examples/notebook && ../../tools/cli/cascabel test)
```

Read `examples/notebook/README.md` for its routes, local sign-in settings and
startup instructions. This generated app starts without a verified Bazel
target. The [CLI guide](../tools/cli/README.md) covers the development loop.
Use a separate clean checkout for release evidence.
