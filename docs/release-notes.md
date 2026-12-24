# Cascabel 0.2.2

This release makes servers recover better from faults. A text comparison of the public function signatures with 0.2.0 found none removed or changed; "Changed behaviour" lists what can still need a change in your code. It includes the security fix of 0.2.1. Shed CLI keeps the version number 0.2.0.

Cascabel is an experimental web server and framework for [Rattle](https://github.com/anthropics/rattle), an experimental language. [Run the notes example](quickstart.md) on x86-64 Linux.

## Fixed in 0.2.2

- **Database:** a worker thread of the pool replaces a broken PostgreSQL connection. Before, it kept failing until a restart. If a connection breaks while idle, the next job on it still fails, and later jobs reconnect. The pool never repeats a transaction because its connection died. `transaction_reported` says what is known about the outcome: only a failure with `commit_tried` false is certain to have written nothing. With `commit_tried` true and `session_lost` true the outcome is unknown.
- **Jobs:** a job registered with `register_tx` is retried, within its declared attempts, when the database session was lost before the commit and the job returned the error of the lost connection. Before, it failed for good. A job that refuses with another error of its own, such as `DbError::Rule`, still fails for good; as before, `DbError::Busy` is retried. So is a `DbError::Rule` with a code that is reserved for the jobs API: `jobs.store_busy` and `jobs.lease_lost` always, `jobs.store_failed` if the session was lost before the commit. Do not use these codes for a refusal. Its own `DbError::Io` or `DbError::Timeout` looks the same as a lost connection, so if the session is lost at the same moment, the job is retried. In two cases no result can be stored, and the job runs again when its lease ends if it has attempts left: the session is lost during the commit and the commit did not take effect, or the server is still down when the result, even a refusal, has to be stored.
- **PostgreSQL:** a cleanup with an expected row count waits for a writer that is changing one of the rows. Before, it could miss that row. The deletion is no longer limited to 65 rows: a wrong count still rolls everything back, but only after all rows were matched.
- **PostgreSQL session pool:** with `with_validate_on_checkout(true)`, the pool could open more sessions than its limit after a failed check. The limit now holds.
- **Redis scripts:** a kept `ScriptChannel` connection that has closed or has unread bytes is dropped before use. Before, a stray reply could be taken as the answer to the next call. A small window remains (see Known limits).
- **Server:** waking the server from another thread while it stops can no longer write into an unrelated file or socket. This was seen only in a test with an added delay.
- **FCOS detector:** the engine checks every status of the model runtime, checks the shapes and the element type of the outputs, and accepts frames with padded rows.

## Changed behaviour

- **Mail:** connecting to a mail server gives up after 30 seconds for all addresses together (`CONNECT_LIMIT`). `connect_starttls_timeout` now tries every address, not only the first, and shares its limit between them. The name lookup and the TLS handshake are not covered.
- **Supervisor:** once a worker has been ready, `supervise.py` no longer exits when a service fails too often. It prints `throttled` and waits longer before each restart: the wait doubles from `--backoff` to at most `--max-backoff`. A `--backoff` larger than `--max-backoff` is used as it is. Use `--escalate` for the old behaviour. Alert on `throttled`.
- **FCOS detector:** a model must have float32 outputs and at most 4,096 classes. `detect` refuses any other with a runtime error.
- **Your own database backend:** implement `Connection::is_broken` if the pool should replace broken connections. The default is `false`.
- **Your own compiler scripts:** add `db_runtime` to the crates of `cascabel_scoped_jobs`.
- **Repository scripts:** `jobs/check-with-rattle.sh` fails when the proof cannot run; set `PROVE=0` to work without Bazel. It always proves this checkout and refuses `PROOF_MODULE`. `db/sqlite/scripts/build-ffi.sh` fails when the recorded check count is stale. `jobs/scripts/mutate.py` counts a planted bug only if the expected proof fails, and so does `tools/agent/check --planted`, which first proves the unchanged crate. `db/postgres/scripts/planted.sh` needs the expected failure too. That script, the FCOS scripts, and `build-ffi.sh`, `verdict-report.sh` and `fetch-sqlite.sh` of `db/sqlite` work in new folders of their own and leave your other files alone. `fetch-sqlite.sh` does not replace another `sqlite3.c` or `sqlite3.h`, `mutate.py` refuses a `MOD` that has a `jobs` folder, and `tls/scripts/make-certs.sh` a folder with files that it did not make. The results of `jobs/check-with-rattle.sh` are now in a new folder for each run, which it names. A TLS wrapper that does not compile is a failure, not a skipped check. A PostgreSQL live check that was asked for but cannot run is a failure too. `pg_check` ends sessions, so its live checks run only on a loopback address, in a database named `cascabel_disposable`, on a server started with `cluster_name=cascabel-disposable`. `pg_tls_check` needs that database name too for its live checks. `db/postgres/check-with-rattle.sh` takes only `127.0.0.1` or `::1` with that database, and always a schema of its own. `verify.sh` and `tools/evidence/check.py` exit with 2 if Bazel succeeds without naming the target as built. The FCOS engine does not compile against the test headers in `tests/fake`, except in its own tests, and `vision/fcos/scripts/build-ffi.sh` always builds everything; it replaces an `fde_d` only if an earlier run made it.
- **`NativeValue`** has two new variants, so a `match` without a wildcard arm needs them.

## New in 0.2.2

- `cascabel_scoped_jobs::post` puts the tenant into the key of an outbox message. A proof shows that two different pairs of tenant and key never give the same key bytes; that `post` uses these bytes is tested, not proved. Raw `Jobs::post` is unchanged: two tenants that use the same key for the same kind still share one message.
- For PostgreSQL, a versioned update can grow or keep a stored JSONB array (`JsonbAppend`, `KeepJsonb`). You can also page through due keys and replay pages within limits, and change ordinary rows in one transaction.
- `connect_within` and `connect_any` in `cascabel_mailer` connect with a time limit.
- Cascabel Unicode is an optional library with a release of its own.
- Shed no longer requires a maintainer's recorded consent to list a package.

## Known limits

- A kept `ScriptChannel` checks its connection just before it sends. A stray reply that arrives after that check is still taken as the answer. A connection that the server closes after the check fails the call. The default `script.run` opens a connection for each call and has neither problem. In both modes, a call that loses its reply may still have run.
- PostgreSQL: one JSONB, text or varchar value in a native call (`NativeValue`) is limited to 1 MiB. A larger one is refused with `DbError::Misuse`, and nothing is stored. A stored JSONB array can grow past that with `JsonbAppend`, up to 16 MiB.
- The check of the production listener usually fails, also on a quiet machine: at full capacity, a few new connections are closed without a reply. In our tests that was about 1 in 10,000 requests on a machine with free processors, and up to about 1 in 140 when the processors were overloaded. Earlier releases are affected too.
- PostgreSQL session pool: one unexplained timeout in a wake-up test on another machine, not reproduced in 2,600 runs. The test ran on a later development version of the pool, whose waiting code works the same way: a caller timed out although the only session slot was free again. By reading, we found no lost wake-up; the caller may instead have been slow to open its own session.
- The setting `handshake_timeout_ms` of a production plan is checked and shown, but not used yet. `cascabel_tls` ends a TLS handshake after its own limit, 10 seconds by default.
- Run a production server under a supervisor that restarts it, and send its standard error to a file or to a log service that outlives the server.
- The PostgreSQL backend looks up its host name once. If a failover moves the name to another address, restart the process.

The release verification run proved 109 of 121 Bazel targets. Proof scope varies by target. See [project status](status.md) for exceptions and [guarantees](guarantees.md) for assumptions.

# Cascabel 0.2.1

A security update: a malformed multipart form could stop the server process. It is included in 0.2.2.

# Cascabel 0.2.0 and Shed CLI 0.2.0

## What changed in 0.2.0

- Choose how a busy WebSocket server handles messages before admission. The overload hook and bounded first-frame deferral are opt-in. Existing applications keep their default close behavior.
- Reuse PostgreSQL sessions through a bounded pool. Checkout can validate idle sessions within the acquisition deadline. The experimental commit evidence API distinguishes an unknown outcome from a definite refusal. An unknown commit must be reconciled before retrying.
- Build packages with multiple crates using [Shed CLI](https://github.com/jsl/cascabel/tree/v0.2.0/tools/shed). Inspect public functions and contract gaps. Existing v1 manifests still work.
- If you maintain your own direct compiler scripts, include `shed_media_type` from `media_type/src/lib.rt` as in the repository build scripts. Allow for `Vary: Accept` on negotiated error responses.

The release verification run proved 108 of 120 Bazel targets. Proof scope varies by target. See [project status](status.md) for exceptions and [guarantees](guarantees.md) for assumptions.

# Cascabel 0.1.0

This experimental release targets x86-64 Linux. [Start with a notes app](quickstart.md)
or [build the full framework](building.md). Cascabel builds from source against
a pinned Rattle checkout. Shed is a separate package-management experiment.

## What you can try

- Render HTML from typed values, register typed routes and validate form
  submissions. The optional [CSS linker](css.md) checks class declarations
  against an ordinary stylesheet.
- Compile client islands to WebAssembly and send updates over WebSockets.
  The [client guide](wasm.md) describes the remaining proof obligations.
- Connect a secure router to sessions, object guards and an optional
  [second-factor gate](mfa.md). The gate requires explicit installation.
- Run the [production example](production-evidence.md) through two tenants,
  durable writes, job delivery, worker replacement, drain, migration and
  backup restoration.

## What was checked

The release tree passed the root Rattle self-check, the release evidence
gate and ten production scenarios. The full Bazel report recorded 102 of
114 targets proved. [Project status](status.md) lists the remaining twelve.
Read [Guarantees](guarantees.md) for the scope of the proofs.

Two SQLite binaries have conditional verdicts with 26 named foreign
assumptions. The production example's system SQLite helper is tested only.
The JavaScript compiler and Fernet implementation still have open proofs.
Evaluate the relevant trust boundaries before using the framework with real data.

## Reproduce the checks

From a clean checkout with the [build prerequisites](building.md) installed
and the scratch environment set up, run the following commands.

```sh
db/sqlite/scripts/fetch-sqlite.sh
./check-with-rattle.sh
./verify.sh
bash tools/evidence/check-release.sh
python3 -B tools/evidence/production.py --port 39264
```

The full verification report includes unresolved targets. For an individual
proof gate, use `VERIFY_STRICT=1` with the specific target. Keep reports and
generated apps outside the checkout used for release evidence.

[Contributions](../CONTRIBUTING.md) from people working with AI agents are welcome.
The [model credits](../MODELS.md) describe how the project was built.
