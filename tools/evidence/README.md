# Check the libraries behind a command

The first step in [the Board command proposal](../../docs/command-boundary.md)
is a local check of the persistence libraries. Run from the Cascabel root with
Python 3, Bazel and a bootstrapped Rattle checkout at the pin in MODULE.bazel.

```sh
export RATTLE_CHECKOUT="$HOME/src/rattle/rattle"
python3 tools/evidence/check.py
python3 -B -m unittest discover -s tools/evidence
```

Set BAZEL to override the executable. Exit 0 means a successful default build
with matching inventory, 1 means the inventory changed, and 2 means evidence
was unavailable (including a failed build or stale contract lock). The tool
leaves verify.sh and its Markdown format alone.

## What to review

The database runtime itself currently lists no theorem exclusions, and neither
does its query dependency: backend, store and selfcheck are now in db_query's
theorem (memory safety only for those Rust-dialect files). Schema excludes selfcheck.
The Rattle standard libraries have exclusions too. See [db-runtime.json](db-runtime.json)
for the complete list, including separate test labels. A matching baseline
acknowledges those limits. It does not establish transaction semantics.

The check builds the requested library, then reads Bazel's JSON action graph
for its dependencies, including test variants. It checks the planned theorem
arguments for axioms and excluded modules. The build supplies the verdict.
The action graph supplies metadata, including actions Bazel may have cached
or planned without running. For each local package with CONTRACTS.lock we
also run the existing text-based lock check and record the lock file digest.
The runtime itself currently has no such lock.

## Changes and integration

Generate a candidate separately. Never redirect a candidate over the baseline.

```sh
mkdir -p build/evidence
python3 tools/evidence/check.py --candidate //db/runtime:db_runtime > build/evidence/candidate.json
diff -u tools/evidence/db-runtime.json build/evidence/candidate.json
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
working tree during the run and trusted build tools. It checks the source pin,
not the provenance of the bootstrapped compiler. It does not cover linked
programs, foreign verdict files, application behavior or the strength of a
specification. Keep running the application tests and contract mutation checks.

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
mkdir -p build/evidence
python3 -B tools/evidence/release.py //examples/hello:hello --candidate > build/evidence/hello.json
python3 -B tools/evidence/release.py //examples/hello:hello --baseline tools/evidence/baselines/hello.json
```

A match exits 0. Any inventory difference exits 1 for review, including a
removed exception. An unavailable build or query, unproved target, inconsistent
metadata, stale lock or wrong baseline target exits 2. Hosted unproved
binaries cannot pass. Candidate generation alone carries no release approval.

The inventory records the compiler source pin, declared dependency edges,
proof owners including test variants, theorem and verdict exceptions, local
C and Rust library labels, and digests of checked contract locks where present.
A conditional binary also records the symbols and SHA-256 of the generated
verdict assumptions file. Review the [TLS assumptions](../../tls/AXIOMS.md)
alongside its nine imported symbols. The jobs example retains the schema
exception. All five include standard library exclusions.

The gate compares Bazel's declared graph with configured proof actions at
the pinned rule version. A library build covers its own default checks.
Native rule names do not attest to native code contents. Unlocked packages
have no contract digest. The gate cannot detect every semantic weakening,
authenticate the compiler, or establish listener behavior or deployment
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
mkdir -p build/evidence
python3 -B tools/evidence/application.py > build/evidence/application.json
```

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

production.py records three separate things under `sqlite`, and keeps them apart:

- `fixture`: the helper the harness runs. Built by build-sqlite-fixture.sh with
  `link --unproved` from the C shim and the **system** SQLite library. Tested only,
  no binary verdict.
- `foreign`: the 26 foreign assumptions. SHA-256 of `db/sqlite/src/ffi.rt` (the
  declarations and their contracts), `db/sqlite/axioms.bzl` (the reviewed list),
  `db/sqlite/c/cascabel_sqlite.c` (the trusted C shim) and the committed verdict
  inventory, plus the declaration names and assumption paths.
- `verdicts`: the graphs of `//db/sqlite/verdict:sqlite_verdict` and
  `//db/sqlite/check:check`, the only executables with a SQLite verdict. Both are
  conditional on the 26 assumptions and link the pinned amalgamation in
  `db/sqlite/vendor/` (run `db/sqlite/scripts/fetch-sqlite.sh` first).

The run is refused when an import has no reviewed assumption, when the list or a
generated verdict names an assumption with no import, or when a generated
assumptions file differs from the committed one. test_production.py covers each
case. A verdict never transfers from those two executables to the fixture.
See [docs/sqlite-verification.md](../../docs/sqlite-verification.md).
