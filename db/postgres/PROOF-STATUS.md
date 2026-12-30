# db_postgres_wire and db_postgres (plain and TLS builds): proof status

**`db_postgres_wire` has a passing verified build; what it proves is narrow.**
`bazel build //db/postgres:db_postgres_wire` (target in `BUILD.bazel`, proofs in `proofs/`)
passed on 2026-12-19 on the build machine (`Build completed successfully`; the contracts step
and the theorem step both pass). Every guarantee below is labelled **proved** (that build),
**enforced by types** (the unproved build checks types and linearity), **tested** (with the
command), or **drafted** (written, never checked).

| Crate | Path | Language | Verdict |
|---|---|---|---|
| `db_postgres_wire` | `src/` (frame, value, page, scram, sql, pgddl, errmap, pgevolve, pool_policy, jsonb_append, row_change) | plain Rattle (.rt) | **verified build passes** (see "Proved" and "`PgPool` acquisition deadline & handoff disposition") |
| `db_postgres` (plain build) | `shell/src/lib.rs` (config, stream, wire, conn, pool, migration) | Rust dialect (.rs) | none: Rust-dialect shell, no verified build; no TLS |
| `db_postgres` (TLS build) | `shell/src/lib_tls.rs` (the same modules plus `tls`: `PgTlsRoots` over `cascabel_tls`) | Rust dialect (.rs) | none; links rustls (foreign code) through `cascabel_tls` |

No axioms, no `proved = False`, no unproved modules. `proofs/` holds loop invariants and
measures, the recursion size of `push_check`/`push_check_junction`, one list lemma
(`cback_sizes`, the same proof as `db/query/proofs/Sizes.antt`), the checked `PgPool`
acquisition/handoff/counter lemmas (`proofs/PoolAcquireLemmas.antt`), and the default tactic.

## JSONB array append (plain Rattle, 2026-12-23)

`src/jsonb_append.rt` decides which `NativeValue::JsonbAppend` calls are kept. `bazel build
//db/postgres:db_postgres_wire` (Rattle `3237c149`, 0 axioms, 0 holes) proves for every input,
without overflow (`proofs/JsonbAppendLemmas.antt` has further lemmas about `append_fit` only):

- `append_allowed`: true exactly when `0 < added` and `before + added <= max_items`;
- `append_fit`: `Fits` exactly when the new length is `before + added`, at most `max_items`, and the
  new size is at most `max_bytes`; `LengthMismatch` exactly when the length is another one;
- `both_fit`, for a row with several appends: `Fits` exactly when both are, and `LengthMismatch` exactly when
  at least one input has that result. All other pairs give `OverLimit`. The shell folds it over the appends of the row; the fold itself is only tested.

Tested only (`tests/jsonb_append.rs`): the statement (`page::project_append_sql`), that the shell
rolls back on every other answer, and equality with a full rewrite. Trusted: the length and the
size that PostgreSQL returns for the updated row.

## Row changes by key (plain Rattle, 2026-12-23)

`src/row_change.rt`. Proved for every input: `row_count_allowed` is true exactly for 1 to 64;
`still_exact` is true exactly when everything before was exact and this change matched one row; the
statement builders end without a panic. Tested only (`tests/row_change.rs`): the statements, the
catalog check of the table in the shell, that the shell folds `still_exact` over all changes and rolls
back, and the outcomes. Trusted: the catalog and the number of rows that PostgreSQL reports.

## Session reset between two uses (2026-12-30)

**Proved** is the decision, for every input (`bazel build //db/postgres:db_postgres_wire`, Rattle `3237c149`,
0 axioms, 0 holes):

- `pool_policy::session_reset_disposition` is `Reuse` exactly when the shell reports that every command of the reset
  was confirmed, that the session's own settings and current user were reported as at opening, that the connection
  has not failed, and status `'I'`. It is `Discard` exactly when at least one of these is missing.
- `pool_policy::clean_session` gives a `CleanSession` in exactly the first case. The verified build refuses a
  `CleanSession` that holds any other values, also inside this crate.

The four inputs are what `PgConn::clear_session` reports. Nothing proves that a report is true, that the reset was
sent, or that a session is clean: that part is tested or trusted, below.

**Enforced by types:** each entry of the pool's idle list holds a `CleanSession`, or is marked as never leased. The one
place that uses the mark is a session that finished opening after its caller's deadline. The type does not stop an
edit of `pool.rs` that sets the mark for a used session, that calls `clean_session` with constants instead of a
report, or that keeps the evidence of an earlier reset. The self-check refuses these when they take the place of the reset, with a fake server that counts
the resets ("one reset for each return"); the first two are in `planted-selfcheck.json`, the third was tried by hand.
Nor does the proof stop code inside the wire crate that makes a `CleanSession` of the four good constants. A
`CleanSession` does not say which session it is for; `pool.rs` keeps the two together. The workers of `db_runtime`'s
`Db` have their own pool: they go through the same decision (`Connection::reset_session`) but get no evidence.

**Refused by the proof** (`planted.json`, `tools/agent/check db/postgres --planted`): a decision that accepts an
unconfirmed reset, a decision that does not need the settings, and a `clean_session` that gives a `CleanSession`
where the decision is `Discard`.

**Tested only:** wrong, missing or late confirmations of parts of the reset, not of every combination, with a
fake server (`tests/pool_checks.rs`); that the limit of a reset does not stay on a session that then sits idle
for longer, and that the pool's lock is free during a reset (the same file); and the state that a trigger or a view leaves
in a session, live (`tests/session_reset.rs`). Not tested: that `Wire::bounded` gives the socket its ordinary
read and write timeouts back after a reset (the review's mutation that leaves them out passes the self-check), and
a login with a default role on a real server. Trusted: that `DISCARD ALL` does what PostgreSQL documents.

The run in `status.json` had no PostgreSQL server with TLS: its `tls_checks` are the checks against fake servers only.

## A failed undo of a statement (2026-12-29)

Nothing is proved: the code is in the shell. Tested only (`tests/undo.rs`). With a fake server: when `ROLLBACK TO
SAVEPOINT` fails, with each transaction status after it and also when `ROLLBACK` is refused too, no later statement
runs outside the caller's transaction, `commit` is an error and no row is kept; through `Connection`, and through
`Db::transaction`, `transaction_reported` and `Db::read`. If the session is idle after that, the next transaction can
be rolled back or committed, also after `reset_session`. Live: PostgreSQL 16 refuses the undo (3B001) after a query on
a column altered to `character(20)`, which the driver does not decode; nothing is stored, through `Connection` and
`Db::transaction_reported`. Not tested on a real server: any other reason for a refused undo, and a refused `ROLLBACK`.
Not changed: after a `COMMIT` that the server refuses with an SQLSTATE that means "not committed" (next section),
`rollback` of a later transaction on the same `Connection` still returns "ROLLBACK did not return to idle" although it
did.

## An error as the answer to COMMIT (2026-12-29)

Tested only, with a fake server (`tests/pool_checks.rs`): which SQLSTATEs of an `ErrorResponse` to `COMMIT` leave
the outcome unknown (40003, 08\*, 57P\*, XX\*), what `commit_with_evidence`, `commit` and `Db::transaction_reported`
then report, that the session is not used again, and that `Db` waits between new connections if every `COMMIT` ends
so. The proved classifier (`pool_policy::classify_commit_outcome`)
does not see the SQLSTATE: the shell maps these codes to its `LostOrCorruptReply`. Not tested here: the jobs worker with
this backend, and a migration whose `COMMIT` ends so (`MigrationError::Db`).

Together with a failed statement, also tested only, with the fake server of `tests/undo.rs`. If the undo failed, `commit`
sends no `COMMIT`, so nothing was committed: an idle session stays open and works, and `Db` reports `session_lost`
false. If the undo worked, the answer to `COMMIT` counts as in any other transaction, and so it does in the next
transaction of a session whose earlier one was lost. If the server refused the undo and `ROLLBACK` and
the session is not idle afterwards, it is closed and `Db` reports `session_lost`, although no `COMMIT` was sent. Not tested, because no public call was
found that reaches it: `commit_with_evidence` on a session that reports no open transaction.

## `PgPool` acquisition deadline & handoff disposition (plain Rattle, 2026-12-20)

`bazel build //db/postgres:db_postgres_wire` (Rattle `3237c149`, 0 axioms, 0 holes) proves
the pure acquisition, post-open handoff, bounded occupancy counter, and waiter-queue policy
functions in `src/pool_policy.rt`, tied by `ensures matches_spec` clauses directly to their
AnTT specifications in `specs/Lib.antt` and accompanied by 32 checked AnTT lemmas in
`proofs/PoolAcquireLemmas.antt`:

- **`acquire_disposition`** (`AcquireAction`: `ReturnClosed`, `ReturnTimeout`, `TakeIdle`,
  `OpenNew`, `RejectQueueFull`, `Wait`): exact strict precedence `pool_closed` >
  `deadline_expired` > `has_idle` > `active_plus_opening < max_conns` >
  `!already_waiting && waiters >= max_waiters` > `Wait`.
- **`post_open_disposition`** (`PostOpenAction`: `ReturnClosedDiscard`,
  `ReturnTimeoutDiscard`, `ReturnCorruptDiscard`, `HandOff`): exact strict precedence
  `pool_closed` > `deadline_expired` > `!conn_idle_clean` > `HandOff`.
- **`apply_counter_step`** (`PoolCounters { in_use, opening, idle }`, `CounterStep`): total
  overflow-safe transition function preserving `in_use + opening + idle <= max_conns`, exact
  active/total conservation for `TakeIdle`, `OpenToInUse`, `OpenToIdle`, `ReleaseToIdle`,
  strict cap preservation for `ReserveOpen`, and strict decrement for `OpenDiscard`,
  `ReleaseDiscard`, `EvictIdle`.
- **`waiter_enter` / `waiter_leave`**: admits a waiter iff `!already_waiting && waiters <
  max_waiters` (keeping `next <= max_waiters`, no overflow) and decrements only when
  `waiters > 0` (no underflow).
- **Checked AnTT lemmas (`proofs/PoolAcquireLemmas.antt`)**: shutdown precedence
  (`acquire_closed_always_returns_closed`, `post_open_closed_always_returns_closed_discard`,
  `post_open_closed_never_hands_off`), deadline precedence and impossible handoff after
  observed expiry (`acquire_expired_always_timeouts_when_open`,
  `acquire_expired_never_takes_idle`, `acquire_expired_never_opens`,
  `acquire_expired_never_rejects_full`, `acquire_expired_never_waits`,
  `post_open_expired_always_timeouts_when_open`, `post_open_expired_never_hands_off`), exact
  branch characterizations (`TakeIdle`, `OpenNew`, `RejectQueueFull`, `Wait`, `HandOff`,
  `ReturnCorruptDiscard`), waiter bounds, and bounded counter conservation theorems.

**Shell wiring (`shell/src/pool.rs`):** `PgPool::acquire` refreshes `now = Instant::now()`
inside the mutex on every iteration (including iteration 1) and executes `acquire_disposition`
for both the pre-drain shutdown/deadline check and the final dispatch; `Slot::NeedOpen`
evaluates `is_idle_clean` and `post_open_disposition`, refusing any late or dirty handoff.
The shell does not call `apply_counter_step`, `waiter_enter` or `waiter_leave`: it changes its
counters itself, under the mutex. Their theorems say nothing about the running pool, whose
bounds are tested, not proved.

**Trusted observations (outside the theorem):** `Instant::now() >= deadline`, monotonicity
of `std::time::Instant`, and the `sub.state` fields read under `sub.state`'s `Mutex`.

**Explicit non-claims:** this does NOT prove OS scheduling, thread fairness, `Mutex`/`Condvar`
wake ordering, socket I/O, DNS/TLS handshakes, PostgreSQL server behavior, or liveness.

**Mutation falsification (strict Bazel `//db/postgres:db_postgres_wire`):** 5/5 refused:
- M1 (`active_plus_opening < max_conns` → `<=`): failed
  `pool_policy-acquire_disposition-returns-clause-{open_new,reject_full,wait_already,wait_room,matches_spec}`.
- M2 (`waiters >= max_waiters` → `>`): failed
  `pool_policy-acquire_disposition-returns-clause-{reject_full,matches_spec}`.
- M3 (drop `deadline_expired` in `acquire_disposition`): failed
  `pool_policy-acquire_disposition-returns-clause-{timeout,take_idle,open_new,reject_full,matches_spec}`.
- M4 (drop `deadline_expired` in `post_open_disposition`): failed
  `pool_policy-post_open_disposition-returns-clause-{timeout,corrupt,handoff,matches_spec}`.
- M5 (false theorem in `proofs/PoolAcquireLemmas.antt`): failed type-checking at
  `acquire_expired_always_timeouts_when_open` (`ReturnTimeout ≡ TakeIdle` vs `ReturnTimeout ≡ ReturnTimeout`).

## Ordered reads

The verified wire build also passed on 2026-12-20 with the typed
`sql::select_text` renderer. Its totality proof covers termination, checked
arithmetic, indexing and callee preconditions. The shell uses this renderer
for SELECT. It preserves explicit null placement for field keys and ends
the order at the first unique, non-null ID key. This lets PostgreSQL use
the primary-key index when its planner chooses that path.

SQL and parameter equivalence are tested in `tests/select_order.rs`, including
live ordered-row comparisons. The build does not prove SQL equivalence,
a particular query plan, or the shell's behavior.

## Proved (verified build of `db_postgres_wire`, 2026-12-19)

Command: `$CASCABEL_SCRATCH/gaps2/rb postgres-tls bz build //db/postgres:db_postgres_wire`
(Bazel with the real Rattle toolchain on the build machine). What it establishes, for every
function in `src/`:

- **Totality** (`#[total]` everywhere): every loop and the `push_check` recursion end; no
  integer overflow; every index and slice is in bounds; every callee's `requires` holds
  (including those of `db_schema`, `db_query` and `cascabel_crypto`). In an unproved build
  these are run-time guards at best; here they are theorems for this crate's code.
- **The stated `ensures`**: `push_u32`/`push_u16` append the big-endian bytes (`specs.be32`,
  `specs.be16`); `push_all` appends exactly its input; `push_cstr` appends text and one NUL
  when it succeeds; `be64` is 8 bytes; `split` gives `start ≤ end ≤ length buf`; `ssl_answer`
  is `Accept` only for the byte `S` (83); `pg_name_ok` implies at most 63 bytes.

Last run: 2026-12-19, after merging main (identity ids, `seq_name`) and moving the evolve
executor onto identity columns (`pgevolve::backup_tables` added, with its two loop measures in
`proofs/Invariants.antt`): `INFO: Build completed successfully, 4 total actions`. The first
attempt failed (no measure for `backup_tables`' loops, a stale one for `backup_texts`); the
fix added measures only, no contract was changed. Run again on 2026-12-19 after the sealing
follow-up, which added `pgevolve::drift_verdict`, `verify_backup`, `backup_counts_text` and
`push_names` and removed `count_text` and `empty_copy_text`. The first attempt failed for lack
of loop invariants and measures for `drift_verdict` and `verify_backup`. Adding them
(`proofs/Invariants.antt`; invariants `⊤`, measures `length - counter`) made it pass:
`INFO: Build completed successfully, 4 total actions`. No contract was changed.
`pgevolve::backup_mismatch`, `backup_tables`, `backup_counts_text`, `drift_verdict`,
`verify_backup` and `errmap::is_fk_violation` are proved total only. Their behaviour has no
`ensures` and is tested.

What it does **not** establish: the translation table (`translate`), the frame grammar of the
decoders, the exact DDL and evolve SQL texts, SCRAM against RFC 7677, and the SQLSTATE mapping
have no contract; they are tested (below). Getting the build to pass changed code in four
places where the verifier could not see a fact the code relied on; each is now stated as a
guard that cannot fire (read_cstr always moves forward; placeholder's range lies inside the
input; a SCRAM iteration count of at most 10 digits cannot overflow, now checked arithmetic;
`decode_data_row` re-checks the four bytes `read_u32` just read) and the self-check still
passes with them.

## Enforced by types (unproved build, `rattle build --unproved`)

| Guarantee | Where | Demo refused (`broken/`) |
|---|---|---|
| A SCRAM verifier only comes from `client_final`, which computes the server signature from the password | `ScramVerifier` private field | `forge_scram_verifier.rs` |
| One client nonce answers one challenge: `client_final` consumes the `ScramClient` | move semantics | `reuse_scram_nonce.rs` |
| No connection method accepts SQL text (only `Statement` values) | `PgConn` has only the `Connection` methods | `raw_sql.rs` |
| A `Password` cannot be formatted into a log line | no `Debug`/`Display` | `print_password.rs` |
| Plaintext to a remote host can only be switched on by `dangerously_plaintext()` | `PgConfig` private fields | `forge_config.rs` |
| A migration applies only a plan that `preview` computed (the SQL cannot be edited between) | `PgPlan` private fields | none (no demo yet) |
| TLS roots come only from PEM the caller gives; `cascabel_tls::connect` always verifies | `PgTlsRoots` private config; no verifier switch exists | none |
| A used session waits in `PgPool` for its next use only with the evidence of a confirmed reset (its limits: "Session reset between two uses") | `CleanSession` private fields; only `clean_session` makes one | `forge_clean_session.rs` |
| `PgTlsRoots` is the only TLS layer: an application cannot configure one that skips verification. The plain build has no TLS layer at all | `PgTls`/`PgStream` are `pub(crate)`; `with_tls` takes a `PgTlsRoots` and exists only in the TLS build (`lib_tls.rs`; `build-tls.sh` refuses module lists that differ from `lib.rs`) | `foreign_tls_layer.rs` |
| No code path in `db_postgres` runs a plan's probes or statements after a refused drift check or backup verification | `run_plan` needs a `BackupVerified`; only `verify_backup` (which consumes the `NoDrift` that only `drift_verdict` makes) creates one; private fields | `forge_backup_verified.rs` |

The last two rows constrain how code is put together, not what it does. Someone editing
`migration.rs` could still inline the loop outside `run_plan`. Types rule out calling the plan
step without the evidence, and ignoring a refusing verdict; they do not rule out deleting
that structure.

Run: `tools/agent/check db/postgres --fast` (step `broken`: 8 of 8 refused with the expected
error), also part of `db/postgres/check-with-rattle.sh`.

## Tested

`pg_check` (`tests/self_check.rs`), built by `scripts/build-unproved.sh`:

- **Offline, always (232 checks on 2026-12-19 including the readiness probe):** wire message bytes (startup, parse, bind,
  describe, execute, sync) and refusals (NUL in text); the splitter (`Need`, exact frame,
  `TooLarge` refused before reading the body, `Bad` length); every decoder on good and
  truncated or padded input; command-tag counts (overflow refused); error fields; value codecs
  (int8 extremes and two's complement, float8 incl. -0.0 and infinities, text, bytea, NULL,
  int4, an undecoded type refused); **the RFC 7677 SCRAM-SHA-256 test vector** (client-first,
  client-final, server signature) and its refusals (tampered or empty signature, `e=`, nonce
  not extending ours or adding nothing, 4095 iterations, too many iterations, bad or empty
  salt, mandatory extension, attribute order, leading zero); the SQL translation table on
  `db_query::render` output and 20 raw inputs (bare numbers, `;`, `$`, comments, backslash,
  control and non-ASCII bytes, unterminated quotes, bad placeholders, `LIMIT` without
  placeholder, quoted text copied verbatim); exact Postgres DDL for the example schema,
  forward/self foreign keys, AddColumn's named check, names over 63 bytes and `pg_*` refused;
  the SQLSTATE mapping; the configuration policy (non-loopback host refused without
  `dangerously_plaintext`, bad schema names, zero busy timeout, read timeout not above busy);
  the primary key named `_pk_<entity>` (entities `item` and `item_pkey` both render);
  the SSLRequest frames and answers, and that the plain build refuses a remote host even
  with a TLS server name (it has no TLS layer); the
  evolve executor's PostgreSQL texts (widen: foreign keys dropped first, rebuild, rename,
  the rebuild table's identity sequence set from the old table's sequence and the highest id,
  primary key and sequence renamed, unique, foreign keys re-added, in that order; rename entity
  reads `_seq_item` and names the sequence `_seq_thing`; no `_cascabel_seq` anywhere; the
  backup's table list (every table, then every identity sequence) and texts; the one-row count
  text (`backup_counts_text`: each table's count then its copy's, in order; none for no
  tables); typed probes; unique probe; create from nothing; drop entity); the evolve
  executor's pure verdicts, which `apply` reports through: `drift_verdict` (exact columns in
  any order with an identity count of 1 pass; a table without its identity sequence, an
  identity count of 2, an extra, missing or renamed column, and lists that do not cover every
  table are refused, by exact text where one is given); `verify_backup` (a faithful row passes;
  the copy's count is the second of each pair; the last pair is compared; an odd or short row
  is refused; the schema text is still compared); `backup_mismatch` (a faithful copy
  passes; a missing or extra row in any table, the first included, another or a missing
  schema text, and count lists that do not cover every table are refused) and
  `statement_failure` / `is_fk_violation` (23503 and 23001 are `Integrity`; 23505, 42P01 and
  an empty code are `Failed` at the statement's index).
- **TLS, with the real TLS stack (`pg_tls_check`, `tests/tls_check.rs`, against the TLS build
  `lib_tls.rs`, built by `scripts/build-tls.sh`; 18 offline checks on 2026-12-19 after the
  sealing follow-up, build machine and locally):** TLS negotiation runs only in this build, since
  the plain build has none. fake PostgreSQL
  servers that answer `S` and run a real `cascabel_tls` acceptor with the test PKI
  (`tls/scripts/make-certs.sh`): a verified connection is encrypted and reads a row; the name
  `localhost.test` in the certificate is accepted; `db.wrong.test` and a certificate for
  `other.example` are refused; an untrusted root is refused; `N` refused, `N` with
  `dangerously_plaintext()` connects unencrypted; an ErrorResponse refused; **`S` followed by
  injected plaintext is refused** (the byte after `S` reaches TLS, not the protocol); empty and
  malformed roots refused; remote host with TLS accepted; a server name with a space, an empty
  one or one with a control byte refused; a remote host without TLS refused. Result line:
  `db_postgres TLS check: 18 checks, 0 failed`. Not tested: the shell's refusal of a stream that
  does not report itself encrypted. `PgTlsRoots`, now the only layer, always reports encrypted
  after a completed handshake, so that refusal is defence in depth. The test `PgTls` that used
  to exercise it can no longer be written outside the crate.
- **TLS, live (PostgreSQL 16, docker, `ssl=on`, CA and server certificate from
  `tls/scripts/make-certs.sh` (openssl), scram-sha-256; 4 more checks, local):** SCRAM inside
  verified TLS, migrate, insert and count; wrong roots refused; a wrong server name refused.
  Result line: `db_postgres TLS check: 22 checks, 0 failed` (after the sealing follow-up; 20
  before, with 16 offline). Run on 2026-12-19 by the first implementation, after the review
  round, after merging main, and after the sealing follow-up. Each run used a fresh build, a
  fresh PKI and a fresh container (`cascabel-pg-tls-lane`,
  127.0.0.1:55433), which was then removed with its volume and the key files deleted.
- **Offline, against a fake server on 127.0.0.1:4850-4859 (no PostgreSQL):** the shell's
  start-up and protocol guards. With a password configured, `AuthenticationOk` without SCRAM
  (a `trust` answer) is refused, and so is `AuthenticationOk` after SCRAM started but before
  the server signature; `ReadyForQuery` before authentication is refused; a `client_encoding`
  other than `UTF8`, or none reported, is refused; a `DataRow` wider than its
  `RowDescription` is refused; a server trickling one byte every 300 ms is cut off by the
  2 s read timeout (the timeout bounds the whole reply, not each read); and, as harness
  sanity, `trust` without a password connects and reads the fake row.
- **Live, against PostgreSQL 16.16 (docker, 127.0.0.1, scram-sha-256), on 2026-12-19:** `db_sqlite::conformance::conformance_counted`, `differential` (MemBackend
  against PostgreSQL) and `stress` (4 writers × 100 transactions, 3 snapshot readers),
  unchanged, each in its own schema dropped afterwards; a wrong password is refused; a
  ReadOnly connection refuses DDL and reads `MetaGet` as zero rows on a fresh schema; entities
  `item` and `item_pkey` both create (this failed with 42P07 before the primary key was named).
  and the evolve executor (`tests/evolve_checks.rs`, a port of `db_sqlite`'s migration tests:
  seeded databases in their own schemas; safe steps; refusals on data (probes count the
  offending rows); unacknowledged destructive steps refused; acknowledged ones applied;
  rename field and entity, with cascades and the identity sequence position (the next id is
  41, not the deleted 39); two rebuilds in a row (the second passes the identity drift check;
  ids kept; next ids 41, 42); drop entity; type change;
  preview writes nothing; a stale plan refused by the stored-schema comparison; a failure at
  statement 2 rolls everything back; drift refused; the backup holds the old rows and schema;
  a backup schema that exists (refused by the pre-check, checked by its exact text), is the
  database schema, is empty or is not an identifier refused); **`apply`'s call site of
  `statement_failure`**: a new required Ref whose default names no owner breaks the re-added
  foreign key, which must be `Integrity` (SQLSTATE 23503, `fk_item_boss`), rolled back. Every
  successful apply also runs the one-row backup count query against real tables and sequences
  and passes `verify_backup`. Command: `db/postgres/scripts/run-live.sh` with the
  `CASCABEL_PG_*` variables. Result line: `db_postgres self-check: 7319 checks, 0 failed` (7087
  live), 2026-12-19 including the readiness probe.
- **Removed with the public fault hook:** the live backup-fault scenarios
  (`ApplyOptions::empty_backup_copy_of`, now gone) are no longer run. What they caught is now
  covered differently. Ignoring the verdict is ruled out by types (above). Reading the wrong
  counts is covered by the exact count text and the pair-order checks of `verify_backup`
  (offline). The shell's own parsing of the count row is not fault-tested.
- **Checked offline only:** the drift check's identity refusal is checked through the pure
  `drift_verdict`, by exact text. The `max(id) + 1` arm of the rebuild's next id is checked by
  the exact `setval` text, and the planted bug that removes it is refused by that text. No
  `Statement` can make a table without its sequence or a sequence behind its ids, so no live
  run takes the refusing side. (Tables made before main's identity ids, with `_cascabel_seq`,
  hit that refusal.)
- **The USAGE example** (`examples/minimal.rs`, through `db_runtime::Db`) ran against the same
  server twice (idempotent) and offline; `scripts/sync-usage.py` checks USAGE.md shows it
  verbatim.

### Planted bugs, refused by the self-check (not by a proof)

`planted-selfcheck.json`, run by `scripts/planted.sh`: each mutation is applied to a copy, the
copy is built, and `pg_check` (or, for `"binary": "pg_tls_check"`, the TLS check) must fail.
**A refusal counts only when the check caught the mutation**: the unmutated copy is first built
and checked the same way (exit 2, nothing counted, if it does not build or pass); a mutation
that does not build is invalid (exit 2), never a refusal; a refusal needs exit 1 and the `FAIL`
line that the mutation names in `refused_by`. Any other failure, such as a time limit on a busy
machine, is an error (exit 2). `OUT/planted-results.json` keeps every `FAIL` line of each mutation.
(Before the review round a build failure counted as "refused", so a missing Rust toolchain
made every real-handshake TLS mutation, the two named ones included, read as refused; the
published numbers then did come from real `FAIL` lines, but the harness could not tell.)
`scripts/planted-selftest.sh` checks those rules (part of `check-with-rattle.sh`): a real bug
is refused, a no-op mutation is ACCEPTED (exit 1), a mutation that does not compile is
INVALID (exit 2), and with no compiler, or no `rustc` for the TLS build, the baseline fails
(exit 2) with no REFUSED line. Result, in the same full run as below: `planted-selftest: 5 cases, 0 failed`.

On 2026-12-19, after the sealing follow-up (5 mutations removed and 5 added, see below), **all
48 refused, 0 accepted, 0 skipped**. Every refusal has its `FAIL` line. They ran in ONE run of
`check-with-rattle.sh` on this machine, with PostgreSQL 16 (plaintext), the `ssl=on`
container, `PG_TLS_BASE` and `PG_TLS_PKI`. Its result line is `planted: 48 refused, 0 accepted,
0 skipped`, and the same run wrote status.json (`scripts/write-status.py` now writes a `tested_run` line from that run only). Earlier rounds:
the mutation "a stale plan is applied" first survived (the drift check behind the
stored-schema comparison masked it; the check now requires the comparison's own refusal), and
the existing-backup pre-check first survived review (the check now requires its own text).

| Bug | Refused by |
|---|---|
| SCRAM accepts any server signature | RFC vector: tampered signature |
| SCRAM accepts a server nonce that does not extend ours | nonce probe |
| SCRAM accepts a single iteration | iteration probe |
| the splitter lets a message twice the bound through | split bound probe (added after this mutation first survived) |
| translate copies bare numeric literals | `WHERE 2` refused |
| translate drops `NULLS FIRST` | translation table |
| `pg_name_ok` lets 100-byte names through | over-long constraint name |
| text length checks count characters | exact DDL text |
| a check violation is reported on the statement's table | SQLSTATE 23514 without a table field (added after this mutation first survived) |
| int8 encodes negative numbers wrong | i64 round trip |
| a non-loopback host is accepted in plaintext | configuration policy |
| `begin(Write)` takes no write lock (live) | conformance: a second `begin(Write)` is Busy |
| a failed statement in a transaction is not undone to its savepoint (live) | conformance: commit |
| a failed undo clears the caller's transaction mark | undo: the later insert is stored alone |
| a write runs after the undo failed | undo: the later insert is stored alone |
| a query runs after the undo failed | undo: `Db::read` counts outside its snapshot |
| COMMIT is sent after the undo failed, to a session with no transaction | undo: `commit` is ok and no row is kept |
| the `commit` of a transaction lost by a failed undo marks its healthy session | undo: a later `rollback` is a false error |
| a session that refuses the undo and `ROLLBACK` stays open | undo: the later insert runs and is committed |
| the `commit` of a transaction lost by a failed undo closes its healthy session | undo: `Db` reports a lost session for a definite rollback |
| 40003 at `COMMIT` counts as not committed | COMMIT answered with 40003: `commit_with_evidence` says `NotCommitted` |
| `commit` leaves the session open after an error that leaves the outcome unknown | COMMIT answered with 40003: `Db` reports a definite rollback |
| `MetaGet` before `MetaInit` is an error (live) | conformance: MetaGet before MetaInit |
| `AuthenticationOk` without SCRAM accepted although a password is configured | fake server: trust with a password (found by review: it was accepted) |
| `AuthenticationOk` accepted before the SCRAM server signature | fake server: SCRAM then Ok |
| `ReadyForQuery` before authentication accepted | fake server: ready first |
| `client_encoding` other than UTF8 accepted | fake server: LATIN1 |
| `DataRow` width not checked against `RowDescription` | fake server: two cells for one column |
| read timeout per socket read, not per reply | fake server: trickling bytes (found by review: a 1.5 s timeout held 21 s) |
| primary key left unnamed (collides with an entity named `<table>_pkey`) | exact DDL text (found by review: 42P07 live) |
| TLS: any SSLRequest answer other than `S` counts as `N` | fake servers answering `E`, NUL, `s` |
| TLS (real handshake): `N` accepted in plaintext | `pg_tls_check`: fake server answering `N` |
| TLS (real handshake): the adapter verifies a fixed name | `pg_tls_check`: certificate for another name |
| TLS (real handshake): the host, not the configured server name, is verified | `pg_tls_check`: certificate for another name |
| evolve: a rebuild starts the identity sequence afresh | pg texts (widen), exact order; the live next-id checks also catch this class (review mutation M1: 7 live FAILs with the exact text bypassed) |
| evolve: the next id after a rebuild reuses the ids of deleted rows | pg texts (widen), exact `setval` text (same) |
| evolve: the rebuilt table's identity sequence keeps the temporary name | pg texts (widen), order |
| evolve: foreign keys are not re-added after a rebuild | pg texts (widen), order |
| evolve: foreign keys into a rebuilt table are not dropped first | pg texts (widen), order |
| evolve: a probe that finds offending rows is ignored (live) | migration: unique-dup refused with 38 offending rows |
| evolve: the backup omits the meta table (live) | migration: backup verification |
| evolve: a stale plan is applied (live) | migration: stale plan refused by the stored-schema comparison (first survived) |
| evolve: the backup verdict ignores a row-count difference | backup verdict: a missing row |
| evolve: the backup verdict ignores another schema text | backup verdict: another schema text |
| evolve: the backup verdict passes counts that do not cover every table | backup verdict: uneven counts |
| errmap: 23503 is not a foreign-key violation | SQLSTATE mapping; statement failure 23503 |
| evolve: a foreign-key failure while re-adding keys is reported as `Failed`, not `Integrity` | statement failure 23503 |
| evolve: an existing backup schema is not refused by the pre-check (live) | migration: backup-exists, exact text (found by review: it survived) |
| identity sequence left unnamed (collides with an entity named `<table>_id_seq`) | exact DDL text (from main) |
| evolve: the backup omits the identity sequences | backup tables |
| evolve: apply skips a failed statement (live) | migration: integrity |
| evolve: apply reports a failed statement without `statement_failure` (live) | migration: integrity (a key violation must be `Integrity`) |
| evolve: the drift verdict ignores the identity count | drift verdict: a table without its identity sequence |
| evolve: the drift verdict ignores extra columns | drift verdict: an extra column; live: drift (stray column) |
| evolve: the backup count query counts the table twice, not its copy | backup counts text, exact |
| evolve: the backup verification reads the count row as halves, not pairs | verify backup: the copy's count is the second of each pair |
| evolve: the next id after a rebuild ignores the highest copied id | pg texts (widen), exact `setval` text |

Removed from the list in the sealing follow-up, because they no longer compile, and a planted
bug must compile: "the drift check is skipped" and "apply ignores the backup verdict" (both
ruled out by types; demo `forge_backup_verified.rs`). Also removed, because no TLS layer can
be configured in `pg_check` any more: the three `pg_check` TLS mutations ("`N` accepted",
"the host handed to the layer", "an unencrypted stream accepted"). The first two have
real-handshake twins in `pg_tls_check`, which are kept. The third is the untested
defence-in-depth refusal above.

## Drafted (written, never checked)

- The prover's `planted.json` has 3 entries, all about the reset decision ("Session reset between
  two uses"); the planted bugs above are refused by the self-checks, not by the verified build.
- The Rust-dialect shell (`db_postgres`, both builds) has no verified build; its
  `#[total]` markers, where present, are unchecked.
- The TLS sealing rests on `lib_tls.rs` declaring the same modules as `lib.rs`. `build-tls.sh`
  compares their `mod`/`use` lines and refuses to build on a difference (checked by hand with
  a copy missing `mod conn;`: exit 2). The two builds still compile the module files
  separately.

## Trusted

- The Rattle compiler and prover (the verified build), the compiler in unproved mode (the
  shells), `std::net::TcpStream`, rustls and its webpki verifier behind `cascabel_tls` (TLS), the OS random source behind
  `cascabel_crypto::random::fill`, and `cascabel_crypto`'s SHA-256, HMAC, PBKDF2 and base64
  (proved in that crate; see `crypto/PROOF-STATUS.md`).
- The PostgreSQL server: its constraint enforcement, isolation, advisory locks and error
  fields. The live suites test this server version (16.16) only.

## Next steps toward a verdict

1. Contracts that state the translation table (`translate`) and the frame grammar
   (`split`/`decode_*`) against specs, then the planted bugs above as verified-build mutants
   (more entries in `planted.json`).
2. A peer-certificate accessor in `tls/ffi` and `tls/rust` (not this folder), then
   `SCRAM-SHA-256-PLUS` with `tls-server-end-point`.

## Readiness probe

The shell runs a fixed `SELECT 1` on a fresh read-only connection. A fake
peer returning seven after successful setup failed the probe as expected.
PostgreSQL 16 accepted it without creating the target schema. The plain
build exercises this method. The separate TLS suite checks the adapter
without calling the probe. The verified wire target excludes the shell.

## Existing relations and versioned writes

On 2026-12-19 the verified build of //db/postgres:db_postgres_wire
passed with the additional page module using Rattle 3237c149. An earlier
attempt failed on two overflow goals in project_sql. The update builder now
iterates over field indices starting at one, with the existing maximum of
32 fields checked locally. Placeholder indices are bounded by 32 and the
expected-version placeholder by 33. No contracts, assumptions, proofs,
baselines or exclusions changed. This establishes totality of the new
plain Rattle functions. It does not prove SQL semantics, PostgreSQL
behavior, transaction isolation or any code in shell/.

The full behavioral gate runs scripts/check-pages.sh in an isolated
PostgreSQL 16 container. The fixture checks UUID, JSONB, timestamps,
nullability and type drift, migration over existing rows, ordered paging,
native parameter binding, concurrent progress, equal-version conflicts,
projection rollback and consistent visibility. PostgreSQL validates JSONB.
The wire decoder checks its version byte and UTF-8 encoding. These tests
do not establish application correctness, throughput, fairness or hash
collision freedom. The TLS shell remains outside the verified wire target.
