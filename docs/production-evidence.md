# Production lifecycle evidence

This Linux loopback fixture exercises a document approval workflow through
Cascabel's public APIs. The [saved inventory](../examples/production_evidence/expected.json)
records the [Rattle Foundation pin](../MODULE.bazel) for all four graphs.
Both the lifecycle check and `--candidate` require a separate inventory for
each SQLite executable, including its header.

Set up the [build environment](building.md#environment) in a clean Cascabel
checkout. Use a clean `RATTLE_CHECKOUT` containing `build/rattle` at the commit
pinned in `MODULE.bazel`. Set `CASCABEL_SCRATCH` to an absolute path on disk
outside the checkout. The harness needs Python 3.11+, Bazel, a C linker, the
system SQLite shared library (`LIBSQLITE3`) and the pinned SQLite 3.55.0
amalgamation. Client checks also need Node on `PATH`.

Each run creates a fresh private directory under `$CASCABEL_SCRATCH` and removes
it on exit. Pick a free loopback port in `39200–39299`. From the repository
root, first [check the SQLite report](sqlite-verification.md#reproducing).

```sh
export CASCABEL_SCRATCH="${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}"
export TMPDIR="$CASCABEL_SCRATCH/production-evidence"
mkdir -p "$TMPDIR" &&
  db/sqlite/scripts/fetch-sqlite.sh &&
  db/sqlite/scripts/verdict-report.sh --check &&
  out=$(mktemp -d "$TMPDIR/run.XXXXXX") &&
  python3 -B tools/evidence/production.py --port 39264 >"$out/report.json" &&
  printf 'Report saved in %s\n' "$out/report.json"
```

The three `503` log entries during drain are expected. A
successful lifecycle report contains all ten check names. Any failed command or
inventory drift exits nonzero. Keep stdout reports under `$CASCABEL_SCRATCH`,
outside the checkout.

Run the release evidence gate independently.

```sh
bash tools/evidence/check-release.sh
```

## What the report establishes

| Check | Observation |
| --- | --- |
| Startup | Compare router registrations, policy table, `ProductionPlan` listener budgets, and all four dependency graphs with `examples/production_evidence/expected.json`. Read the live `/openapi` operation (`approvalStatus`) and check the 8,192-byte body limit (`413`). |
| Authorization | Issue four sessions in two tenants with two roles (`member`, `manager`). Check object access on GET and POST, including wrong tenant, wrong owner, and read-only manager with their own valid CSRF tokens. Reject missing and mismatched CSRF tokens (`403`). Advance a principal's epoch and verify two prior sessions are rejected (`401`). |
| Commit | Submit a typed HTML form. Compare the reply, approval row, receipt identity, encoded result, pending intent, and `/api/approval` JSON totals. Upload a private PDF fixture and check its SHA-256 digest and tenant boundary. |
| Replay | Repeat the same approval (`replayed 1`) and compare both tables with their first committed state. |
| Delivery | Exit (`42`) after durable enqueue and before receipt acknowledgement. Fork both databases (`app.sqlite3`, `queue.sqlite3`). Remove delegated authority in one fork and verify the claimed job produces no effect. In the original, resume, repeat, and require one parcel and one keyed effect (`command_42_1`). |
| Replacement | Kill the supervised HTTP worker via pidfd (`SIGKILL`). Require a different ready PID, sign in again, repeat the command, read totals, and compare uploaded bytes. |
| Drain | Pause an admitted database read, signal the supervisor (`SIGTERM`), observe three `/readyz` (`503`, `not_ready`, `in_flight == 1`), `/livez` (`200`), and admission refusal (`503`) probes, then release the read. Require its success, timely exit within the drain bound, and a closed listener. |
| Migration | Apply a previewed nullable-column addition using `db_sqlite::migration`. Compare all prior approval and receipt values, inspect the pre-migration backup (`before.sqlite3`), and replay against the new schema. |
| Restore | Keep a WAL connection open with a committed update. Use `deploy/shell` `sqlite_backup_with` with Python's online SQLite backup callback. Run `PRAGMA integrity_check` and `PRAGMA foreign_key_check` and compare data after `restore_backup`. |
| Binding | Require the same clean Git `HEAD`, web binary, SQLite helper, selected system SQLite library, C shim, `ffi.rt`, and `expected.json` digests before and after the live probes. |

## Assurance boundary

The **web binary** (`//examples/production_evidence:production_evidence`) requires a
strict Rattle binary verdict (`_binary`, no `--axiom`), serving exclusively
through `//runtime/production:cascabel_production`. Its manifest and live probes
run against the same Bazel output. The generic **store library**
(`//examples/production_evidence/store:production_store`) requires a separate
strict library theorem (`_library`, no `--axiom`). The harness checks the planned
proof actions and records contract lock hashes, dependency edges and inherited
exclusions for each root. It enforces layer direction across both graphs. The
server's direct dependencies on `accounts` and `flash` are named reviewed
exceptions.

The **SQLite helper is tested only**. Built from
`examples/production_evidence/sqlite.rs` by
`tools/evidence/build-sqlite-fixture.sh`, its foreign image is linked with
Rattle's `--unproved` path from `db/sqlite/c/cascabel_sqlite.c` and the
**system** SQLite shared library (`LIBSQLITE3`). It has no binary verdict of its
own and inherits none from any other executable.

The earlier [verification snapshot](status.md#verification-snapshot)
(**109 of 121 Bazel targets proved** in `./verify.sh`) included separate
conditional SQLite verdicts for two other executables.

| What | Status |
|---|---|
| `db_query` and `db_sqlite` (Rattle code) | Proved (`db_query` includes `backend`, `store`, and `selfcheck` with no excluded modules). In Rust-dialect files the proof covers memory safety and callee `requires` clauses, not functional correctness, termination, or panic-freedom. |
| The 26 named foreign assumptions (`SQLITE_AXIOMS` in `db/sqlite/axioms.bzl`, declared with contracts in `db/sqlite/src/ffi.rt`) | Assumed, never proved. The verdicts for `//db/sqlite/verdict:sqlite_verdict` and `//db/sqlite/check:check` depend on exactly these 26 assumptions (no wildcards, no logical axioms). |
| The C shim `db/sqlite/c/cascabel_sqlite.c` | Trusted. 25 of the 26 assumptions rest on it. Tested adversarially under ASan, UBSan, and TSan, not proved. |
| SQLite, pinned amalgamation 3.55.0 (`db/sqlite/vendor/`, fetched and SHA3-256 checked) | Trusted. Linked by the two conditional verdicts. |
| SQLite, system shared library (`LIBSQLITE3`) | Trusted, and a different binary from the pinned amalgamation. Linked by the `--unproved` helper and unproved check scripts; no verdict covers any program linked with it. |

The [production inventory](../tools/evidence/README.md#sqlite-in-the-production-evidence)
keeps the helper (`sqlite.fixture`), foreign declarations and source digests
(`sqlite.foreign`) and the two conditional build graphs (`sqlite.verdicts`)
separate. The web, store and both SQLite graphs must use the same Rattle revision.

Rattle Foundation gives each `.verdict.axioms` file an executable header.
The checker recomputes the size and hashes from each executable. All bytes
after the first line must match between the two inventories. The imports,
`SQLITE_AXIOMS` and both verdicts must agree on every name.
Each graph's `foreign_verdict.sha256` must match the SHA-256 of that target's
**whole reviewed file**, including the header. `sqlite.foreign.inventory_sha256`
continues to identify the minimal application's inventory. The archived
graphs at `3237c1496` used one headerless file for both programs.

Remaining assumptions, all outside any proof: SQLite is memory-safe on every
database file it opens **and on every SQL text it is given**; the C shim's
registry, locking, and state checks are correct; a retired handle id stays
refused after slot reuse until that slot has been freed `2^32` times (after
which a stale id could name a newer live handle of the same kind, still memory
safe); the C declarations match their definitions (`db/sqlite/scripts/abi-check.sh`
checks C types); and the compiler, linker, libc, OS, and executable-to-MIR
correspondence hold. [sqlite-verification.md](sqlite-verification.md) has the
full list. The harness refuses any `--axiom` anywhere in the web or store
graph. Review changes to proof exclusions separately.

To give the helper a conditional verdict, make it a Bazel `rattle_binary` with
`axioms = SQLITE_AXIOMS`, link `//db/sqlite:sqlite3_c` (the pinned
amalgamation), pin its digest in `production.py`, and run that exact Bazel
output. Until then the `tested only, no binary verdict` label stays.

### Fixture scope limits

The harness invokes the helper in a separate process per operation over a
private mailbox accepting only fixed operations (including a single authorized
approval tuple). Credentials are random per run. Fixture login, local HTTP
cookies (`dangerously_insecure_cookies` on loopback), file-backed membership and
epoch state, a fixed document catalogue, a one-slot attachment, and a manual job
clock are test infrastructure. The in-process session registry is re-established
after worker replacement by signing in again. The attachment test exercises
`files/` multipart validation and SHA-256 digesting plus a local atomic rename.
The backup snapshot covers the application database only; queue, attachment
store, and identity data must be backed up and tested separately before making a
whole-deployment recovery claim. The delivery check covers a local idempotent
receiver and at-least-once delivery.

## Integration points

* **Serving** uses `serve_supervised_production` and a validated `ProductionPlan`.
  The runner verifies that the requested loopback port matches the manifest and
  the supervisor's listener; only the loopback port varies in the reviewed bind
  address. The runtime owns readiness and admission: during drain, the held read
  finishes and `/livez` stays `200` while `/readyz` and new application requests
  return `503`.
* **Storage** uses strict classification for the approval table, system receipts,
  and separate system queue. The fixture checks that omitting a table fails and
  that scoped reads cannot access receipts. The writable receiver resolves the
  grant again, checks delegated authority, and verifies the lease in a
  transaction. The idempotent marker is written to disk separately; a
  transactional business effect still needs a scoped write within the worker's
  transaction.
* **Object authorization** in the fixture uses `document.enter` plus a local
  `authorize` call; production apps should replace that with object guards and
  secondary queries from the router policy while preserving epoch and CSRF
  checks. The fixture uses only the session cookie; recheck typed library
  cookies separately when flash and OAuth are wired in.
* **PostgreSQL** can reuse `production_store::run` and the HTTP probes by
  supplying a backend adapter, isolated stores, row inspection, and
  backend-specific migration and recovery. The SQLite WAL check is intentionally
  backend-specific.

## Reviewing changes

The reviewed expectations live in `examples/production_evidence/expected.json`.
Review changes alongside code and contract diffs. After the SQLite inventories
have been reviewed, use the scratch environment above to generate a candidate
outside the checkout. Inspect all four graphs, assumptions, contracts, routes,
policy and limits before accepting any change.

```sh
out=$(mktemp -d "${TMPDIR:?}/review.XXXXXX") &&
  python3 -B tools/evidence/production.py --candidate >"$out/candidate.json" &&
  diff -u examples/production_evidence/expected.json "$out/candidate.json"
```

Candidate mode runs the builds and checks the manifest and inventories.
It skips the live probes and cannot issue a passing lifecycle report or
update any baseline.
