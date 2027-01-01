# Check the libraries behind a command

The first step in [the Board command proposal](../../docs/command-boundary.md)
is a local check of the persistence libraries. From the Cascabel root, set up
the [build environment](../../docs/building.md#environment) with a clean
Rattle checkout at the pin in `MODULE.bazel`.

The baselines record Rattle Foundation `v0.1.0-preview.4` at the
[module pin](../../MODULE.bazel) (`9e5782279`).

```sh
python3 -B -m unittest discover -s tools/evidence &&
  python3 -B tools/evidence/check.py
```

Set `BAZEL` to override the executable. For `check.py`, exit 0 means a successful
default build with matching inventory, 1 means the inventory changed, and 2
means evidence was unavailable (including a failed build or stale contract
lock). The tool leaves verify.sh and its Markdown format alone.

## What to review

The database runtime itself currently lists no theorem exclusions, and neither
does its query dependency: backend, store and selfcheck are now in db_query's
theorem (memory safety only for those Rust-dialect files). Schema excludes selfcheck.

The Foundation inventories list five more upstream `--unproved-module`
exclusions than the inventories at `3237c1496`. The additions apply to the
libraries and their test variants. They are `ptr-unproved` in `core` and
`os-unproved`, `process-child`, `process-launch` and `process-spawn` in
`std`. The `alloc` exclusions are unchanged. See [db-runtime.json](db-runtime.json)
for the full lists. A matching baseline acknowledges these limits. It does
not establish transaction semantics.

The five modules hold volatile pointer access and process launching, which
the library at `3237c1496` did not have. Cascabel's Rattle sources call none
of them. The optional `supervise` feature forks workers through libc instead,
and such a build gets no verdict. A library theorem would not flag a later
call into these modules. A program whose runtime code can reach one gets no
verdict. Upstream makes an exception for constants computed while compiling.

The check builds the requested library, then reads Bazel's JSON action graph
for its dependencies, including test variants. It checks the planned theorem
arguments for axioms and excluded modules. A library verdict requires a
successful build and the requested target's up-to-date heading. The checker
does not inspect library output files.
The action graph supplies metadata, including actions Bazel may have cached
or planned without running. For each local package with CONTRACTS.lock we
also run the existing text-based lock check and record the lock file digest.
The runtime itself currently has no such lock.

## Changes and integration

Generate a candidate separately. Never redirect a candidate over the baseline.

```sh
mkdir -p build/evidence &&
  out=$(mktemp -d build/evidence/runtime.XXXXXX) &&
  python3 -B tools/evidence/check.py --candidate //db/runtime:db_runtime > "$out/candidate.json" &&
  diff -u tools/evidence/db-runtime.json "$out/candidate.json"
```

Review the source contracts and lock diff when the migration planner changes
db/query. Explain any new dependency, changed trust assumption or removed
check. Update the baseline only after review and rerun on the assembled tree.
For another library, use its label with --candidate and pass the reviewed file
with --baseline. Candidate mode only collects evidence.

## Scope

This first check supports Rattle library targets at the pinned rules version.
It rejects unsupported target kinds. It compares the set of libraries and
exceptions, without tracking individual dependency edges. It assumes a stable
working tree during the run and trusted build tools. It does not cover linked
programs, foreign verdict files, application behavior or the strength of a
specification. Keep running the application tests and contract mutation checks.

Before building, `check.py`, `release.py`, `application.py` and `production.py`
require a clean Rattle checkout at the pin and an executable `build/rattle`
matching the [published compiler](../../docs/building.md#install-rattle) by
SHA-256 and exact version string, including commit and target. This applies
to candidates too. The hash is a rule in `check.py`. The records store the
source revision. They do not include this hash. The check identifies the
bytes before the build. It assumes the compiler stays unchanged during
the build and trusts how it was built.

After the build and each query, the evidence tools check that Bazel's
`external/rattle+` points to that same checkout. Use one Bazel output base
throughout the run. A `BAZEL` wrapper must preserve the Rattle override.
Avoid concurrent builds that change the module in that output base.

## Local release check

Run from the Cascabel root with the same pinned checkout as above.

```sh
tools/evidence/check-release.sh
```

This runs the regression tests, the original database check and five separate
comparisons against the JSON files in baselines/. The selected roots exercise
an application binary, a conditional TLS binary, route linking, durable commands
with jobs and bounded dispatch. Server and scoped commands are included through
dependencies. See [the ordered work](../../docs/architecture-roadmap.md).

For a new application, write the candidate outside the reviewed inventory.
Check the exit status before reading it. Review its declarations and assumptions
before adopting a baseline. Run the comparison with the expected target supplied
independently of the file.

```sh
mkdir -p build/evidence &&
  out=$(mktemp -d build/evidence/hello.XXXXXX) &&
  python3 -B tools/evidence/release.py //examples/hello:hello --candidate > "$out/hello.json" &&
  python3 -B tools/evidence/release.py //examples/hello:hello --baseline tools/evidence/baselines/hello.json
```

A match exits 0. Any inventory difference exits 1 for review, including a
removed exception. An unavailable build or query, unproved target, inconsistent
metadata, stale lock or wrong baseline target exits 2. Hosted unproved
binaries cannot pass. Candidate generation alone carries no release approval.

The inventory records the compiler source pin, declared dependency edges,
proof owners including test variants, theorem and verdict exceptions, local
C and Rust library labels, and digests of checked contract locks where present.
The jobs example retains the schema exception. All five include standard
library exclusions.

For a conditional binary such as `//tls/verdict:tls_verdict`, `release.py`
requires one executable and its matching `.verdict.axioms` file. The paths
reported by `bazel build` and `bazel cquery` must agree after resolving
symlinks. The [checker](verdict.py) recomputes the executable's byte count
and both 64-bit hashes in the header. The first is FNV-1a. The second uses
a different starting value and multiplier. This non-cryptographic check can
catch a file mix-up. It does not authenticate either file.
A missing or mismatched header makes evidence unavailable (exit 2).
`foreign_verdict.symbols` lists the assumption paths. `foreign_verdict.sha256`
covers the **entire assumptions file**, including the header. This field
does not hash the executable directly. Even if all nine TLS imports stay the
same, a changed header changes the inventory (exit 1 against an older baseline).

For `//tls/verdict:tls_verdict`, once the generated graph matches the
[JSON baseline](baselines/tls_verdict.json), `release.py --baseline`
also checks the [committed file](../../tls/verdict/tls_verdict.verdict.axioms).
Its full SHA-256 must match the generated inventory's digest (exit 1 on
drift). A missing or unreadable file, symlink or nonregular file gives exit 2.
`--candidate` checks the build independently of the committed file.
Review the [TLS assumptions](../../tls/AXIOMS.md) alongside any change.

The committed inventories were built on Ubuntu 26.10 with GCC 15.3.0,
GNU ld 2.47 and glibc 2.44. For TLS and SQLite, a different host C compiler,
linker or libc can change the executable and its header at the same source
pin. Investigate header differences even when the clauses match. Keep the
header in every comparison against a baseline.

The gate compares Bazel's declared graph with configured proof actions at
the pinned rule version. A library build covers its own default checks.
Native rule names do not attest to native code contents. Unlocked packages
have no contract digest. The gate cannot detect every semantic weakening,
establish compiler correctness, or verify listener behavior or deployment
configuration. A change to an unlocked contract may leave the inventory
unchanged. Keep application tests and semantic review in the release process.

## Reading verify.sh

The ordinary table shows direct exceptions across a target and its test
variant. Binary rows also include verdict assumptions. Disabled or failed
proofs display unknown. Strict mode exits 1 for incomplete proofs. Missing
or conflicting metadata exits 2 in both modes. Focused runs query only
the selected packages, while repository discovery requires a complete
successful query. Full discovery includes negative fixtures.

## Application evidence

After the six package comparisons the release script runs the supervised
reference service check. To collect its JSON alone on Linux with Python
3.11+, a clean Git checkout and the pinned Rattle toolchain, run

```sh
mkdir -p build/evidence &&
  out=$(mktemp -d build/evidence/application.XXXXXX) &&
  python3 -B tools/evidence/application.py > "$out/application.json"
```

Both this gate and the production harness require the single application
executable reported by `bazel cquery` to resolve to the same file reported
by `bazel build` before reading the manifest or starting the service.

The gate builds //examples/evidence:evidence, reads the manifest emitted
by that program, starts the same executable through the supervisor on an
ephemeral loopback port, exercises real requests and replaces its test
worker. It checks clean revision and executable digest again before
issuing a report. A failing check exits nonzero. Never consume a report
from a failed invocation.

The reference service exercises public routes and a volatile counter over
bounded plaintext TCP. It has no production data, database or TLS listener.
Its POST is intentionally non-idempotent so the test observes process state.
The manifest prints connection, handshake, stream, worker and request limits,
then reply bytes and request, transport and drain timeouts in milliseconds.
Rows after the listener are the ordered endpoint declaration manifest.

The report binds this application, its reviewed manifest, build assumptions
and eight required live observations. The other release checks retain their
own scopes. A production app needs its own target, reviewed inventory, routes,
authorization expectations, listener settings and probes. Treat generated
candidate output as input to review. No gate should update its own baseline.
The digest identifies the executable tested locally. It does not authenticate
a remote deployment or establish correctness of the compiler or OS.

## SQLite in the production evidence

The [production harness](../../docs/production-evidence.md) records three
parts under `sqlite`.

- `fixture` describes the helper linked with `--unproved` against the C shim
  and **system** SQLite. It is tested only and has no binary verdict.
- `foreign` lists the 26 declarations and assumption paths, with SHA-256
  digests of `db/sqlite/src/ffi.rt`, `db/sqlite/axioms.bzl` and
  `db/sqlite/c/cascabel_sqlite.c`. Its `inventory_sha256` covers the complete
  reviewed `db/sqlite/verdict/sqlite_verdict.verdict.axioms` file.
- `verdicts` holds a graph for each conditional executable linked against
  the pinned amalgamation. Each graph's `foreign_verdict.sha256` must match
  the SHA-256 of its own reviewed file, header included. The self-check uses
  `db/sqlite/check/check.verdict.axioms`.

Start with the [SQLite report check](../../docs/sqlite-verification.md#reproducing).
The checker validates each executable header. The inventories must agree
byte for byte from the conditional heading onward. The imports, `SQLITE_AXIOMS`
and both verdicts must name the same assumptions. All four production graphs
must use the same Rattle revision. Only the archived graphs at `3237c1496`
use one headerless inventory. With Foundation, even `production.py --candidate`
requires both reviewed inventories.
