# Production lifecycle evidence

This Linux loopback fixture exercises a document approval workflow through
Cascabel's public APIs. Run it from a clean checkout with:

- `RATTLE_CHECKOUT`: path to a clean Rattle checkout directory containing
  `build/rattle` at the commit pinned in `MODULE.bazel`;
- `CASCABEL_SCRATCH`: absolute path to a disk-backed scratch directory
  (default: `~/.cache/cascabel`);
- `bazel` (and `node` for client checks) available via `PATH`;
- Python 3.11+, a C linker, the system SQLite shared library (`LIBSQLITE3`),
  and the pinned SQLite 3.55.0 amalgamation fetched by
  `db/sqlite/scripts/fetch-sqlite.sh` (needed to build the two conditional
  SQLite verdicts).

Each run creates a fresh private directory under `$CASCABEL_SCRATCH` and removes
it on exit. Pick a free loopback port in `39200–39299`.

```sh
export RATTLE_CHECKOUT=/path/to/rattle          # directory containing build/rattle
export CASCABEL_SCRATCH="${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}"
export TMPDIR="$CASCABEL_SCRATCH/production-evidence"
mkdir -p "$TMPDIR"
db/sqlite/scripts/fetch-sqlite.sh
python3 -B tools/evidence/production.py --port 39264 \
  >"$CASCABEL_SCRATCH/production-evidence/report.json"
bash tools/evidence/check-release.sh
```

The last command runs the release evidence gate (`tools/evidence/check-release.sh`)
independently. The three `503` log entries during drain are expected. A
successful lifecycle report contains all ten check names. Any failed command or
inventory drift exits nonzero. Keep stdout reports under `$CASCABEL_SCRATCH`,
outside the checkout.

## What the report establishes

| Check | Observation |
| --- | --- |
| Startup | Compare router registrations, policy table, `ProductionPlan` listener budgets, and both configured dependency graphs with `examples/production_evidence/expected.json`. Read the live `/openapi` operation (`approvalStatus`) and check the 8,192-byte body limit (`413`). |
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

The **web binary** (`//examples/production_evidence:production_evidence`) has a
strict Rattle binary verdict (`_binary`, no `--axiom`), serving exclusively
through `//runtime/production:cascabel_production`. Its manifest and live probes
run against the same Bazel output. The generic **store library**
(`//examples/production_evidence/store:production_store`) receives a separate
strict library theorem (`_library`, no `--axiom`). The report records actual
proof actions, contract lock hashes, dependency edges, and inherited exclusions
for each root, and enforces layer direction across both reachable graphs. The
server's direct dependencies on `accounts` and `flash` are named reviewed
exceptions.

The **SQLite helper is tested only**. Built from
`examples/production_evidence/sqlite.rs` by
`tools/evidence/build-sqlite-fixture.sh`, its foreign image is linked with
Rattle's `--unproved` path from `db/sqlite/c/cascabel_sqlite.c` and the
**system** SQLite shared library (`LIBSQLITE3`). It has no binary verdict of its
own and inherits none from any other executable.

Two other executables in the verified build snapshot (**109 of 121 Bazel targets proved**
in `./verify.sh`) do have conditional SQLite verdicts, and the inventory pins
them so the foreign boundary the helper crosses is the reviewed one:

| What | Status |
|---|---|
| `db_query` and `db_sqlite` (Rattle code) | Proved (`db_query` includes `backend`, `store`, and `selfcheck` with no excluded modules). In Rust-dialect files the proof covers memory safety and callee `requires` clauses, not functional correctness, termination, or panic-freedom. |
| The 26 named foreign assumptions (`SQLITE_AXIOMS` in `db/sqlite/axioms.bzl`, declared with contracts in `db/sqlite/src/ffi.rt`) | Assumed, never proved. `//db/sqlite/verdict:sqlite_verdict` and `//db/sqlite/check:check` share a **conditional** verdict on exactly these 26 assumptions (no wildcards, no logical axioms). |
| The C shim `db/sqlite/c/cascabel_sqlite.c` | Trusted. 25 of the 26 assumptions rest on it. Tested adversarially under ASan, UBSan, and TSan, not proved. |
| SQLite, pinned amalgamation 3.55.0 (`db/sqlite/vendor/`, fetched and SHA3-256 checked) | Trusted. Linked by the two conditional verdicts. |
| SQLite, system shared library (`LIBSQLITE3`) | Trusted, and a different binary from the pinned amalgamation. Linked by the `--unproved` helper and unproved check scripts; no verdict covers any program linked with it. |

The production inventory (`sqlite` in `examples/production_evidence/expected.json`)
keeps three parts separate:

- `fixture`: records the helper (`examples/production_evidence/sqlite.rs`), its
  builder (`tools/evidence/build-sqlite-fixture.sh`), the system-library note,
  and its `tested only, no binary verdict` label.
- `foreign`: pins the SHA-256 of `db/sqlite/src/ffi.rt`, `db/sqlite/axioms.bzl`,
  `db/sqlite/c/cascabel_sqlite.c`, and the committed verdict inventory
  `db/sqlite/verdict/sqlite_verdict.verdict.axioms`, along with all 26
  declaration names and 26 assumption paths.
- `verdicts`: holds the build graph of `//db/sqlite/verdict:sqlite_verdict` and
  `//db/sqlite/check:check`, including the symbols and SHA-256 of the
  `.verdict.axioms` file Bazel generated for each.

`tools/evidence/production.py` refuses to run unless the declared imports, the
reviewed `SQLITE_AXIOMS` list, and both generated `.verdict.axioms` files match
name for name with the committed digest. A missing, unexpected, or changed
assumption fails the gate and requires review.

Remaining assumptions, all outside any proof: SQLite is memory-safe on every
database file it opens **and on every SQL text it is given**; the C shim's
registry, locking, and state checks are correct; a retired handle id stays
refused after slot reuse until that slot has been freed `2^32` times (after
which a stale id could name a newer live handle of the same kind, still memory
safe); the C declarations match their definitions (`db/sqlite/scripts/abi-check.sh`
checks C types); and the compiler, linker, libc, OS, and executable-to-MIR
correspondence hold. [sqlite-verification.md](sqlite-verification.md) has the
full list. No logical axiom and no new proof exception is introduced, and the
web and store roots stay strict: any `--axiom` anywhere in the web or store
graph is refused.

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
Review changes alongside code and contract diffs. After integration, generate a
candidate outside the checkout and inspect changes to both graphs, assumptions,
contracts, routes, policy, and limits before accepting it:

```sh
python3 -B tools/evidence/production.py --candidate \
  >"$CASCABEL_SCRATCH/production-evidence/candidate.json"
diff -u examples/production_evidence/expected.json \
  "$CASCABEL_SCRATCH/production-evidence/candidate.json"
```

Candidate mode runs the builds and manifest inspection only; it cannot issue a
passing lifecycle report or update any baseline.
