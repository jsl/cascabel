# db_postgres: PostgreSQL for cascabel-db (for agents)

Crates: `db_postgres` (the backend; Rust dialect; import from here) on top of
`db_postgres_wire` (the pure codec, SCRAM, SQL translation, DDL and the evolve executor's SQL;
plain Rattle). Native PostgreSQL v3 wire protocol over TCP: no libpq, no C, no foreign code, so
the ordinary `rattle build --unproved` links it (the SQLite backend needs `build-ffi.sh`; this
does not). That plain build (`shell/src/lib.rs`) has no TLS. TLS is the TLS build of the same
crate (§2a; root `shell/src/lib_tls.rs`): it adds `PgTlsRoots` and links rustls through
`cascabel_tls`, so a binary that uses it is built the way `scripts/build-tls.sh` builds one.

`PgBackend` is a `db_query::Backend` like `SqliteBackend`: everything above the backend
(`db_runtime::Db`, `db_query::store`, migrations, `Changeset`, `TenantTable`) is unchanged.
An app changes one value: the backend it opens.

## 1. The whole thing, compiled

The code below is `examples/minimal.rs`, built and run by `db/postgres/check-with-rattle.sh`
(it checks that this block and the file are identical).

<!-- usage: example -->
```rust
// cascabel-db on PostgreSQL: the worked schema through the db_runtime pool, exactly as with
// SqliteBackend; only the backend value differs. Built as `pg_example` by
// db/postgres/scripts/build-unproved.sh; USAGE.md shows this file verbatim.
//
// With CASCABEL_PG_HOST/PORT/USER/DATABASE (and PASSWORD) set it migrates, inserts a tag once
// (looked up by its unique first) and counts; without them it only validates a configuration.
use db_postgres::{PgBackend, PgConfig, PgConn};
use db_query::{describe, DbError, Filter, MigratePolicy, StoreRule};
use db_runtime::{default_config, Db};
use db_schema::example::{self, TAG, TAG_NAME};
use db_schema::{Changeset, Value};

fn run(config: PgConfig) -> Result<u64, DbError> {
    // Validated once, before any connection: schema name, loopback-or-explicit host, timeouts.
    let backend = PgBackend::new(config)?;
    let rules: Vec<StoreRule<PgConn>> = Vec::new();
    let mut db = Db::open(backend, example::schema(), rules, default_config())?;
    db.migrate(MigratePolicy::Safe)?; // creates the tables in the configured schema
    db.transaction(|tx| {
        let name = Value::Text("hello".to_string());
        if tx.get_by(TAG, 0, &[name.clone()])?.is_none() {
            let def = tx.schema().entity(TAG).ok_or_else(|| DbError::Misuse("no tag".to_string()))?.clone();
            let mut cs = Changeset::for_insert(&def);
            cs.put(TAG_NAME, name);
            let row = cs.validate().map_err(DbError::Invalid)?;
            tx.insert(&row)?;
        }
        Ok(())
    })?;
    db.read(|tx| tx.count(TAG, Filter::All))
}

fn main() {
    let schema = std::env::var("CASCABEL_PG_SCHEMA").unwrap_or_else(|_| "cascabel_example".to_string());
    let config = match PgConfig::from_env(&schema) {
        Some(c) => c,
        None => {
            // No server configured: the configuration policy still runs.
            let local = PgBackend::new(PgConfig::new("127.0.0.1", 5432, "app", "app", &schema)).is_ok();
            let remote = PgBackend::new(PgConfig::new("192.0.2.1", 5432, "app", "app", &schema)).is_err();
            if local && remote {
                println!("example: ok (no server configured; loopback accepted, plaintext remote refused)");
                return;
            }
            println!("example: FAILED configuration policy");
            std::process::exit(1);
        }
    };
    match run(config) {
        Ok(n) => println!("example: ok ({} tag rows in schema {})", n, schema),
        Err(e) => {
            println!("example: FAILED {}", describe(&e));
            std::process::exit(1);
        }
    }
    // For test runs only: remove the schema again (destroys its data).
    if std::env::args().any(|a| a == "--drop-schema-after") {
        if let Some(c) = PgConfig::from_env(&schema) {
            if let Ok(b) = PgBackend::new(c) {
                if let Err(e) = b.drop_schema_dangerously() {
                    println!("example: drop schema failed: {}", describe(&e));
                    std::process::exit(1);
                }
            }
        }
    }
}
```

### Roll back a multi-step seed

Use `Db::transaction_with` when a later step can reject the batch with an
application error. The [runnable seed example](tests/rollback.rs) implements
`From<DbError>` and `db_runtime::TxError` for `SeedError`. Its `database()`
returns the wrapped error for database failures and `None` for a missing
second tag. Keep the closure safe to rerun because the runtime retries `Busy`.

```rust
fn seed<B: Backend>(db: &mut Db<B>, second: Option<String>) -> Result<(), SeedError> {
    db.transaction_with(move |tx| {
        tx.insert(&tag(tx.schema(), "red")?)?;
        let name = second.as_deref().ok_or(SeedError::MissingSecond)?;
        tx.insert(&tag(tx.schema(), name)?)?;
        Ok(())
    })
}
```

Propagate the second insert's error with `?`. PostgreSQL rolls back the
failed statement to a savepoint. Returning `Ok` after catching that error
can still commit the first insert. If the server could not go back to the
savepoint, the commit fails and nothing is stored (§3). Returning `Err` asks
the runtime to roll back the whole transaction. Identity sequences can still
advance.

On a fresh schema the example checks that a missing second tag and a
duplicate `red` (reported as `DbError::Invalid` with `IssueCode::NotUnique`)
each leave zero rows visible to a reader. It then uses the same `Db` writer
to commit `red` and `blue` and reads both back. This exercises ordinary
rollback and reuse. It gives no guarantee after a lost connection or a
failed rollback. The [wire proofs](PROOF-STATUS.md) do not cover this flow.

Run `pg_check --offline` for the in-memory case. With a disposable test
server configured as in §2, run `db/postgres/scripts/run-live.sh` from the
repository root and check for `live suites: ran`. The live suite creates
and drops a separate schema for this example.

## 2. Configuration

| Setting | How | Default |
|---|---|---|
| host, port, user, database | `PgConfig::new(host, port, user, database, schema)` or `PgConfig::from_env(schema)` (`CASCABEL_PG_HOST`, `_PORT`, `_USER`, `_DATABASE`, `_PASSWORD`) | none |
| password | `.with_password(Password::new(..))`; `Password` has no `Debug`/`Display` | none (trust) |
| schema | the PostgreSQL schema holding the app's tables; created by the first ReadWrite connection and selected with `search_path`. An identifier `[a-z][a-z0-9_]*`, at most 48 bytes, not `pg_*` | required |
| busy timeout | `.with_busy_timeout_ms(n)`: how long a writer waits for the write lock before `Busy` | 5000 ms |
| read / connect timeout | `.with_read_timeout_ms(n)`: the most one call (start-up, or one round trip of a statement or transaction command) waits for its WHOLE reply, however the server paces it; must exceed the busy timeout by 1 s. `.with_connect_timeout_ms(n)`: the TCP connect | 30 s / 5 s |
| message bound | `.with_max_message_bytes(n)`: a larger server message is refused before it is read | 64 MiB |
| cleartext password | `.allow_cleartext_password()`: answer a server that asks for the password in clear | refused |
| TLS | `.with_tls(PgTlsRoots::from_roots_file(pem)?)` (TLS build only, §2a): SSLRequest, then a verified TLS handshake | off (the plain build has no TLS) |
| TLS server name | `.with_tls_server_name(name)`: the name the server's certificate must carry (DNS name or IP literal) | the host |
| non-loopback host | allowed with TLS; without it only with `.dangerously_plaintext()`, which sends everything in clear | refused |
| plaintext fallback | `.dangerously_plaintext()` together with `.with_tls(..)`: a server that answers `N` to SSLRequest is then used in clear | refused (`N` is an error) |

`PgBackend::new(config)` checks all of it before any connection; a bad schema name, a zero
busy timeout, an empty or non-printable TLS server name, or a remote host with neither TLS
nor `dangerously_plaintext()` is `DbError::Misuse`.
Authentication:

- **With a password configured, the server must prove it knows the password.** Only
  SCRAM-SHA-256 is accepted, and `AuthenticationOk` only after the server's SCRAM signature
  verifies. A server that answers `AuthenticationOk` without SCRAM (one set to `trust`, or
  any process listening on the port) is refused: without TLS that signature is the only
  evidence the client has that it reached the real server. If your server really uses
  `trust`, configure no password.
- **Without a password**, a `trust` server is accepted: nothing authenticates the server then.
- **Cleartext** is answered only with `.allow_cleartext_password()`, and then the server
  proves nothing (the password crosses the connection as is).
- MD5, Kerberos/GSS/SSPI and SCRAM channel binding (`-PLUS`) are refused.

Start-up also requires the server to report `client_encoding` `UTF8`.

### 2a. TLS

```rust
use db_postgres::PgTlsRoots;           // TLS build of db_postgres only (scripts/build-tls.sh)
let roots = PgTlsRoots::from_roots_file("/etc/app/pg-ca.pem").map_err(|e| e.to_string())?;
let config = PgConfig::new("db.internal", 5432, "app", "app", "app")
    .with_password(Password::new(secret))
    .with_tls(roots);                    // and .with_tls_server_name(..) if the cert names another host
```

- **Verification is always on.** The roots are the PEM certificates you give (no system store,
  no "accept any certificate" switch); the server's chain must lead to one of them and its
  certificate must name the server name (the host unless `with_tls_server_name`). Empty or
  malformed roots are refused when `PgTlsRoots` is built.
- **No silent downgrade.** The client sends SSLRequest and reads exactly one byte. `S` starts
  the handshake on the same socket; anything the server (or someone in between) sent after
  that byte goes into the TLS layer and fails the handshake, so no plaintext is ever read as
  a reply. `N` is an error unless `dangerously_plaintext()` is also set; an `E` (an
  ErrorResponse) or any other byte is an error. A stream that does not report itself
  encrypted after the handshake is refused. `PgConn::is_encrypted()` says what you got.
- **SCRAM still runs inside TLS**: the server proves it knows the password as before.
- **Channel binding (`SCRAM-SHA-256-PLUS`, `tls-server-end-point`) is not offered.** It needs
  a hash of the server's certificate, and `cascabel_tls` (its FFI layer `tls/ffi` and the Rust
  shim `tls/rust`) exposes no peer-certificate accessor. Until one exists, TLS verification
  (roots + name) is what binds the SCRAM exchange to the right server.
- **`PgTlsRoots` is the only TLS layer** (enforced by types). The seam inside the crate (the
  traits `PgTls` and `PgStream`) is crate-private, so an application cannot plug in a layer
  that skips verification: `broken/foreign_tls_layer.rs` must not compile. The plain build
  (`lib.rs`) has no TLS layer and no `with_tls`; the TLS build (`lib_tls.rs`) declares the same
  modules plus `tls`, and `scripts/build-tls.sh` refuses to build when the two module lists
  drift apart. The shell still refuses a stream that does not report itself encrypted; with
  `PgTlsRoots` that cannot happen after a completed handshake, so that refusal is untested
  defence in depth.

### 2b. Migrations beyond the additive path (`db_postgres::migration`)

`db_query::evolve` plans rebuilds, renames, narrowing and drops; `db_postgres::migration`
executes such a plan on PostgreSQL with the same refusals as `db_sqlite::migration`:

```rust
use db_postgres::migration::{apply, preview, ApplyOptions};
let plan = preview(&backend, &declared, &evolution).map_err(|e| e.text())?;   // writes nothing
println!("{}", plan.table());                     // steps, classes, probes and the Postgres SQL
apply(&backend, &plan, &ApplyOptions::backup_to_schema("app_backup_20261219")).map_err(|e| e.text())?;
```

`apply`, in ONE transaction holding the write lock: the stored schema must still be the
plan's (else `Changed`); every stored table must have the columns the stored schema says, and
an `"id"` that is the identity column with sequence `_seq_<entity>` (else `Changed`: drift; a
table this backend did not create, including one made before identity ids, is refused here);
the backup schema is created (`Backup` if it exists, is empty, is not an identifier or is the
database schema) and every table, every identity sequence (its position: one row) and the
meta table are copied and their row counts and schema text verified; every probe must find 0 rows (else `Refused` with the
count); then the statements; a foreign key that the data breaks is `Integrity`; any other
failure of a statement of the plan is `Failed { index, sql, .. }`, and everything (backup included) rolls back.
An error from the final `COMMIT` is `Db`, as other database errors are, and can leave the outcome unknown: the
migration and its backup may be there. After a `Db` error call `preview` again before a second `apply`; an empty
plan says that the database has the declared schema. Postgres
specifics: a rebuild creates `_cascabel_rebuild` with an identity `"id"` (sequence
`_seq__cascabel_rebuild`, primary key `_pk__cascabel_rebuild`), copies every row with its id,
sets the sequence to the later of the old table's next id and the highest copied id + 1, drops
the old table (its sequence goes with it) and gives table, primary key and sequence the
entity's names. So ids keep their values, ids of deleted rows are not handed out again, and a
renamed entity keeps its id sequence position. Foreign keys touching rebuilt or dropped tables
are dropped first and re-added last (adding one validates every row, as SQLite's
`foreign_key_check`). Difference from SQLite: the backup is a
schema in the same database, committed with the migration (SQLite writes a separate file
first).

The drift check and the backup verification are pure verdicts
(`db_postgres_wire::pgevolve::drift_verdict`, `verify_backup`) that return evidence values
with private fields (`NoDrift`, `BackupVerified`). The backup needs the first, and the plan's
probes and statements run only through a function that needs the second, so no code path in
`db_postgres` runs a plan's statements after a refused verdict (enforced by types;
`broken/forge_backup_verified.rs`). The backup's row counts come from one query
(`backup_counts_text`: each table's count, then its copy's), which `verify_backup` reads in
that order. `ApplyOptions` has two fields, the backup schema and the `after_statement`
failure-test hook. There is no hook to damage a backup.

How well each refusal is checked (PROOF-STATUS.md):
- Exercised live: a stale plan, drift (a stray column), the backup-schema name rules (an
  existing one is refused with the pre-check's own text), probes, a failed statement's
  rollback, and a broken foreign key. The broken key comes from a new required Ref whose
  default names no row, and it must be reported as `Integrity`.
- Tested offline: the verdicts (`drift_verdict`, `verify_backup`, `backup_mismatch`,
  `migration::statement_failure`) and the exact count text.
- Checked offline only, because no `Statement` can produce the state: a table without its
  identity sequence is refused by the pure drift verdict, and the `max(id)` arm of the next id
  is checked by its exact text. A live check cannot reach either state, since nothing can make
  a table without its sequence or a sequence behind its ids.

## 3. What behaves as SQLite (the shared suites check it), and what does not

`pg_check` runs `db_sqlite::conformance::{conformance_counted, differential, stress}`
unchanged against PostgreSQL 16: the same checks the SQLite backend passes.

- **One writer at a time, snapshot readers.** A write transaction (and an autocommit write)
  takes `pg_advisory_xact_lock` on a key derived from the schema name, so contention shows as
  `Busy` at `begin`. `begin(Read)` is `REPEATABLE READ READ ONLY`, pinned at `begin`.
- **A failed statement leaves the transaction open without its effects** (each statement in a
  transaction runs inside a savepoint). If the server cannot go back to the savepoint, the statement
  returns the error of that step and the driver rolls the whole transaction back. (A query whose
  result the driver cannot decode ends this way too: its savepoint is already released.) Every later
  `execute`, `query` and `commit` in that transaction then returns `Io`, and nothing is sent, until the
  caller ends the transaction with `commit` or `rollback`; an idle session can then be used again. The
  text is "the transaction had failed and was rolled back". If the server does not accept the `ROLLBACK`
  either, the driver closes the connection. On a closed or lost connection the text is "the database
  connection is broken" if the server's last report was an open transaction, and `rollback` is an error.
- **Ids** use PostgreSQL's standard `BIGINT GENERATED BY DEFAULT AS IDENTITY` with a named
  sequence (`_seq_<entity>`): strictly monotonic, unique, and never reused after a delete.
  Unlike SQLite's transactional `AUTOINCREMENT`, a rolled-back or failed insert advances the
  sequence (standard PostgreSQL behaviour, compatible with `pg_dump`/`COPY`/`psql` and
  future concurrent writers without a single-row counter lock).
- **Constraint errors** carry the same kind, entity and name (`uq_..`, `cf_..`, `ck_..`, the
  column for NOT NULL, an empty name for foreign keys), so `store`'s mapping to field issues
  (`NotUnique`, `MissingRef`, `StillReferenced`) applies unchanged (the suites check the
  names; the mapping itself is not re-tested here).
- **Text sorts and compares bytewise** (`COLLATE "C"`), lengths are bytes (`octet_length`),
  NULL sorts lowest (`NULLS FIRST`/`NULLS LAST` are added), `MetaGet` before `MetaInit` is zero
  rows.
- **Foreign keys** are named `fk_<entity>_<field>` and added when their target table exists,
  so schemas with forward and self references create in schema order.

Differences you can see:

- **Open readers block schema changes.** A `Read` transaction that has touched a table holds a
  PostgreSQL lock on it until it ends; `DropTable`, `AddColumn` (and so a migration) on
  another connection waits up to the busy timeout and then returns `Busy`, and new readers
  queue behind that waiting change. SQLite in WAL mode lets the change through. Run
  migrations when no long read transaction is open, and retry on `Busy`.
- The primary key is the constraint `_pk_<entity>` (not PostgreSQL's default `<entity>_pkey`,
  which an entity of that name would collide with).

Also: a name (table, index, constraint) longer than 63 bytes is refused as
`Misuse` (PostgreSQL would truncate it); a table name starting with `pg_` is refused; `DROP
TABLE` of a table that another table's foreign key names fails (`Io`: PostgreSQL wants
`CASCADE`, which this backend never sends). Text containing U+0000 is refused by PostgreSQL
(`Io`, SQLSTATE 22021), where SQLite stores it; validate such input before it reaches the
store.

## 4. Not in scope yet

- **SCRAM channel binding** (`-PLUS`): needs a peer-certificate accessor in `cascabel_tls`
  (§2a).
- **Client certificates** (TLS client authentication) and the system root store.
- `LISTEN/NOTIFY`, `COPY`, and cancellation of a running statement.
- Pooling for generic `db_runtime` `Backend`/`Connection` operations remains one connection per
  thread, replaced between jobs when it breaks (`db/runtime/README.md`, "Lost connections"); for
  native operations (`snapshot`, `read_page`, `read_replay`, `lookup`, `insert_native`,
  `guard_append`, `stage_versioned`), use the opt-in bounded `PgPool` (§"Bounded lease pooling
  (`PgPool`)").
- A general bound on a whole result. Use `Select.limit` to limit query rows.
  For UUID-keyed streams, `read_replay` bounds both rows and bytes.

## 5. Checking it

```sh
db/postgres/check-with-rattle.sh                 # build, self-check, example, demos, planted harness self-test, planted bugs, status.json counts
FAST=1 db/postgres/check-with-rattle.sh          # build, self-check, example, demos only
CASCABEL_PG_HOST=127.0.0.1 CASCABEL_PG_PORT=5432 CASCABEL_PG_USER=app \
CASCABEL_PG_DATABASE=cascabel_disposable CASCABEL_PG_PASSWORD=... db/postgres/check-with-rattle.sh   # + the live suites
OUT=... db/postgres/scripts/build-tls.sh && $OUT/pg_tls_check PKI_DIR   # TLS against fake servers (PKI: tls/scripts/make-certs.sh)
db/postgres/scripts/check-tls-outcomes.sh $OUT/pg_tls_check PKI_DIR   # lost COMMITs and pool reuse over TLS, with a disposable PostgreSQL (needs docker)
RUSTC=... CARGO=... PG_TLS_BASE=... PG_TLS_PKI=... db/postgres/check-with-rattle.sh   # + pg_tls_check (the TLS build, lib_tls.rs) and the TLS planted bugs
bazel build //db/postgres:db_postgres_wire       # the verified build of the plain-Rattle crate
```

The TLS build links its image with `rustc`: when none is on `PATH` (or next to `cargo`), set
`RUSTC` and `CARGO` to the toolchain that built the TLS base (`PG_TLS_BASE`, an output of
`tls/scripts/build.sh` or `scripts/build-tls.sh`), and `CARGO_HOME` if its crates are vendored.
Without a `rustc`, `build-tls.sh` says so and exits 3, and `check-with-rattle.sh` fails (it
does not skip: `PG_TLS_BASE` asked for the TLS check). If only one of `PG_TLS_BASE` and
`PG_TLS_PKI` is set, or a live setting (`CASCABEL_PG_TLS_HOST`, `_PORT`, `_USER`, `_DATABASE`, `_ROOTS` or
`_PASSWORD`) is set without both, it stops with exit 2; an empty value counts as not set. `scripts/planted.sh` counts a planted
bug as refused only when the unmutated copy builds and passes first and the mutated check
prints a `FAIL` line; a broken toolchain is an error (exit 2), never a refusal.

`CASCABEL_PG_FAKE_PORTS=LO-HI` picks the local ports the fake servers use (default 4850-4859).
`pg_tls_check` also runs live with `CASCABEL_PG_TLS_HOST`, `_PORT`, `_USER`, `_DATABASE`,
`_ROOTS` (a PEM file) and `_PASSWORD`.

What is proved, tested and drafted: [PROOF-STATUS.md](PROOF-STATUS.md).

## Database readiness

Call `backend.probe()` to test a fresh read-only session and a fixed
`SELECT 1`. Success requires exactly one result, one row and the integer
one as its sole column. The check neither creates a schema nor proves
write permissions. It uses the backend's configured addresses and timeout
settings. Keep liveness independent and return generic failure details to
the caller. Limit probe frequency because each call opens a new connection.

## Reading an existing UUID-keyed document stream

Use `PgBackend::read_page` with a trusted table name and ordered list of
(name, PageType) pairs. The relation must have a unique index on the first
two fields, a UUID and an increasing Int4 or Int8. The first key is bound
as 16 bytes. Only rows matching that UUID and strictly above the second key
are returned, ordered by the second key. Supply a limit of 1 through 64.
Each call opens a fresh read-only session. Stop at a known high-water mark
for a bounded replay of an append-only stream. Separate calls do not share
a transaction snapshot. This API confers no authorization.

All fields are required. Result types are checked even for an empty page.
UUID becomes a 16-byte Blob. Jsonb becomes Text after version and UTF-8
checks. Decode the document and check its schema in the application. JSON
null is text and SQL NULL is an error. TimestampTz becomes signed microseconds
since 2000-01-01 UTC. Infinite timestamps are refused. Integer and text
columns use their existing decoders. See tests/page.rs for a complete example.

The full check-with-rattle.sh gate requires Docker and runs
scripts/check-pages.sh against a pinned PostgreSQL 16 image in a fresh
container without external networking. No existing database is used for
that fixture. The fast gate includes the offline page cases. To rerun the
live fixture directly, pass the path of pg_check to scripts/check-pages.sh.
Do not run pg_check --page-fixture by hand. It changes settings of the whole
server, so it needs a superuser and a server of its own, on 127.0.0.1, and refuses
one that has other databases, sessions or settings of its own.

Every live run of pg_check ends sessions of the library, so it only uses a server made
for it:

- The host is a loopback address (`127.0.0.1` or `::1`), not a name.
- The database is `cascabel_disposable`. A connection names its database when it opens, so
  a server without that database lets none of them in, also if the address leads to another
  server later.
- The server was started with `-c cluster_name=cascabel-disposable`. Each session that ends
  other sessions or changes settings reads this itself, before it does anything else.

For example `docker run ... -e POSTGRES_DB=cascabel_disposable postgres:16 -c cluster_name=cascabel-disposable`.
Never use these two names on a server that anything else uses. scripts/check-pages.sh
tests the refusals, also while another session is open and when the address changes to
another server during the run. pg_tls_check needs the same database name.

### Replaying a bounded prefix

For longer streams, `read_replay` accepts the same table, fields, UUID and
exclusive cursor as `read_page`. It is available on `PgBackend`, `PgPool`,
`PgSnapshot` and `PooledSnapshot`. Use one snapshot throughout a replay so
concurrent commits cannot change the remaining rows. One-shot calls each
see a separate snapshot. The unique key and required fields above still apply.

```rust
use db_postgres::{PageType, PgBackend, ReplayError, ReplayLimits, ReplayNext};

fn replay(pg: &PgBackend, owner: &[u8; 16]) -> Result<usize, ReplayError> {
    let fields = [("owner_id", PageType::Uuid), ("revision", PageType::Int8),
                  ("payload", PageType::Text)];
    let limits = ReplayLimits { rows: 1024, bytes: 1024 * 1024 };
    let mut snapshot = pg.snapshot()?;
    let mut after = 0; // This stream starts at a positive revision.
    let mut count = 0;
    loop {
        let page = snapshot.read_replay("replay_events", &fields, owner, after, limits)?;
        count += page.rows.len();
        match page.next {
            ReplayNext::More(cursor) => after = cursor,
            ReplayNext::End => break,
        }
    }
    snapshot.finish()?;
    Ok(count)
}
```

- Request 1 through `MAX_REPLAY_ROWS` (1,024) rows and 1 through
  `MAX_REPLAY_BYTES` (8 MiB) bytes. Invalid limits return
  `ReplayError::Database(DbError::Misuse(_))` before checkout. The effective
  page budget is also capped at `max_message_bytes - 12`.
- `ReplayPage.bytes` counts the requested binary DataRow bodies, including
  two bytes per row, four per field, and all field bytes (including the JSONB
  version byte). Use a UTF-8 database. PostgreSQL measures up to one row past
  the count limit and sends only the fitting prefix plus at most one extra
  key with NULL payload fields. The client checks declared lengths before
  decoding. The wire allowance includes 12 bytes of size metadata per row
  and the extra key row. Protocol framing, other messages, decoded object
  overhead, temporary copies and server work are outside the page budget.
- A required SQL NULL stops replay before that row. If a valid prefix fits,
  the page returns it with `More` at its last revision. When the invalid row
  is first pending, even a one-byte budget returns
  `ReplayError::Database(DbError::Corrupt(_))`. The pool discards that
  connection on release. JSON literal `null` remains valid text.
- `More(cursor)` means another row exists. The cursor is the last delivered
  revision. Pass it back unchanged, even for a short page. `End` includes both
  empty and exactly full final pages. If the first pending row cannot fit,
  `ReplayError::RowTooLarge { required_bytes }` leaves the cursor unchanged.
  Retry on the same snapshot with enough space if the caps allow it, or
  stop and handle the oversized row. Other failures use `ReplayError::Database`.

### Bounded lease pooling (`PgPool`)

Use `PgPool::new(backend, PgPoolConfig { .. })` to bound and reuse PostgreSQL sessions for
native operations (`snapshot`, `read_page`, `read_replay`, `lookup`, `insert_native`, `guard_append`, and
`stage_versioned`). Sessions are opened with `create = false`, so the schema must already exist.
See [`examples/pool.rs`](examples/pool.rs) (built as `pg_pool_example` by
`db/postgres/scripts/build-unproved.sh`).

- **Separate read and write caps.** `max_read_conns` caps `ReadOnly` sessions and
  `max_write_conns` caps `ReadWrite` sessions (`active + opening + idle <= cap` in each
  sub-pool; max 128 per sub-pool, and at least one of the two must be non-zero). Setting either
  cap to `0` refuses operations of that mode with `Misuse` without opening a connection. Read-only
  and read-write authority never mix. `max_waiters` (up to 1024) bounds concurrent waiters per
  sub-pool; callers beyond `max_waiters` receive `DbError::QueueFull` immediately.
- **Monotonic checkout deadline (`acquire_timeout_ms`).** Each checkout sets one monotonic
  `Instant` deadline spanning queue wait, TCP connect, SSLRequest/TLS handshake, startup/SCRAM
  authentication, and session `set_config` setup through clean lease handoff. Socket read, write,
  and handshake timeouts during open are clamped to the remaining time (no detached opener
  threads). An expired waiter returns `DbError::Timeout` without taking a late-returned idle
  slot or starting a new open (and notifies another waiter). Once startup and `set_config`
  succeed, ordinary post-checkout read/write timeouts (`PgConfig::read_timeout_ms`) are restored
  before the lease is returned. If a clean session finishes opening right at or after expiry,
  the caller still receives `DbError::Timeout` (the clean session is kept idle when
  `max_idle_ms > 0`, or discarded otherwise).
- **Discard rules (`pool_policy.rt`).** A lease is returned to idle only when it is not broken,
  not tainted, matches the sub-pool's mode, the pool is not closed (`shutdown()` or last `PgPool`
  clone dropped), idle reuse is enabled (`max_idle_ms > 0`), and `ReadyForQuery` is `'I'` outside
  any transaction, and the reset below was confirmed. Idle entries older than
  `max_idle_ms` are discarded on checkout; `max_idle_ms == 0` discards every lease immediately
  without sending `ROLLBACK` or a reset. Protocol or decode errors (`Io`, `Corrupt`) taint and discard the
  session.
- **Reset between two uses.** When a lease is given back, before the session is idle, the pool sends
  `ROLLBACK` (only if a transaction is open), `DISCARD ALL`, and the session's own settings again
  (`search_path`, `lock_timeout`, and `default_transaction_read_only` for readers). So a setting, role,
  temporary table, `LISTEN`, session-level advisory lock or prepared statement that a trigger or function
  left in the session does not reach its next user. The server must confirm each command with its exact tag
  and an idle status, and report the same settings and the same current user as when the session was opened;
  otherwise the session is closed. The workers of `db_runtime`'s `Db` do the same after each job
  (`Connection::reset_session`), after the caller has its answer.
- **A login with a default role needs PostgreSQL 16.6 or later in version 16, 17.2 or later in version 17.**
  With `ALTER ROLE app SET role = ..` (or the same with `ALTER DATABASE`) a new session runs as that role. In
  PostgreSQL 16 before 16.5, and in 17.0, `DISCARD ALL` makes the login itself the current user instead (read in the
  source of 16.4 and 17.0, not tested on them). The reset sees that the user differs and closes the session, so no use
  runs in the wrong role, but each use then opens a connection. PostgreSQL 16.5 and 17.1 do not apply such a default at
  all, by the release notes of 16.6 and 17.2, which repaired it: there every session runs as the login, new or reset.
- **What the reset costs.** It cannot be turned off.
  - One more round trip for each pooled use, in the call that gives the lease back (`commit*` included). A
    lease given back inside a transaction already paid one for its `ROLLBACK` and pays no second one. When the
    server does not answer, at most 2 s (or the read timeout, if shorter); in `PgPool::probe` and
    `probe_with_timeout` never past their deadline either.
  - `DISCARD ALL` drops the session's cached query plans, so statements inside PL/pgSQL functions and
    triggers are planned again in each use. How much that costs was not measured.
  - It drops prepared statements, temporary tables, session-level advisory locks, `LISTEN` registrations and
    cursors. An application that kept one of them from one use to the next loses it.
  - It drops the sequence caches: with `CREATE SEQUENCE ... CACHE n`, `n` above 1, the values that the session
    had preallocated and not yet returned are skipped, and `currval()` and `lastval()` are not defined until
    the next `nextval()`.
- **What the reset leaves.** A reset session is not a new one. **This list is not complete:** `DISCARD ALL`
  ends what PostgreSQL documents for it, and a server process may keep more than that.
  - **A custom setting keeps its name.** Once `app.tenant` was set in a session, for the session or for one
    transaction, `current_setting('app.tenant', true)` gives an empty text there after the reset, where a
    new session gives NULL; `current_setting('app.tenant')` gives an empty text instead of an error. (Unless a
    default is configured for it, with `ALTER ROLE`, `ALTER DATABASE` or in the server's configuration: both
    sessions then give that default.) The value that was set is gone. So a row-level security policy must treat
    empty as not set, and must not rely on `IS NULL` or on the error: compare with `nullif(current_setting('app.tenant', true), '')`, which is NULL in
    both cases and matches no row.
  - A temporary replication slot stays with the session (making one needs the `REPLICATION` attribute or a
    superuser, which an application's role should not have).
  - A replication origin selected with `pg_replication_origin_session_setup` stays, and marks the next user's
    writes as replayed from it. A backup started with `pg_backup_start` stays in progress. By default only a superuser may
    call these two functions; do not grant them to an application's role.
  - What an extension or a loaded library keeps in the server process stays. For example, a connection opened
    with `dblink_connect` stays open until it is closed or the session ends, and the next user can send
    queries through it.
  - Global data of the procedural languages stays: `%_SHARED` in PL/Perl, `GD` and `SD` in PL/Python, global
    variables (`GD` too) in PL/Tcl. PostgreSQL documents them as kept between calls in one session, and
    `DISCARD ALL` does not name them (read in the documentation, not tested here). Do not keep one user's data
    there.
  - The seed of `random()` stays, also one set with `setseed()`.
- **Unknown commit outcomes.** Any `COMMIT` error, missing or unexpected `COMMIT` command tag,
  broken wire, or non-idle `ReadyForQuery` status discards the session immediately and **never
  auto-retries**. Reconcile the outcome via durable application identity before issuing another
  write. An error that the server sends for `COMMIT` with SQLSTATE 40003 (statement completion
  unknown), 08\*, 57P\* or XX\* does not say that nothing was committed: `commit_with_evidence` gives
  `Unknown`, and on a plain connection `commit` closes the session, so `is_broken()` is true and
  `Db::transaction_reported` reports `session_lost`. `Db` then opens a new connection for the next job. If a new
  connection ends in the same way before it has finished one good job, `Db` waits before it opens another (10 ms,
  doubling to 1 s). A job that reaches that worker during the wait, also another caller's, is not run: it fails with
  "the database connection was lost; not reconnected yet", and `commit_tried` is false. A server that works can cause
  this: a deferred trigger that raises one of these SQLSTATEs does so at each `COMMIT`.
  A `commit` after the driver could not undo a failed statement (§3) is another case: it sends no `COMMIT`, so nothing
  was committed, and an idle session stays open. If the driver had to close the session, `is_broken()` is true there too.
- **Additive contention telemetry (`PgPool::metrics()`).** Existing `PgPool::stats()` and
  `PgPoolStats` are unchanged. For per-role contention and outcome visibility, call
  `PgPool::metrics() -> PgPoolMetrics`, which returns `read` and `write` `PgPoolRoleMetrics`
  (plus `PgPoolMetrics::total()` for saturating sums; `total().peak_waiters` is the sum of the
  two independent role peaks, not a joint cross-role peak). No per-user or per-tenant data is
  recorded. All durations (`queue_wait_ns`, `open_ns`) are in **nanoseconds** (`u64`) and all
  cumulative counters use saturating arithmetic (`saturating_add`):
  - `current_waiters` / `peak_waiters`: live waiter gauge and high-water mark per role.
  - `wait_count`: acquisitions that entered the waiter queue, counted **at most once per
    acquisition** even across multiple spurious wakeups or retries inside the acquire loop.
  - `queue_wait_ns` vs `open_ns`: strictly separated. `queue_wait_ns` counts only queue wait
    time; `open_ns` counts only TCP connect, SSLRequest/TLS handshake, authentication, and
    initial `set_config` setup. Post-checkout SQL execution time is never included in either.
  - `timeouts_queue` vs `timeouts_open`: queue expiries (including refusing a late slot) are
    counted in `timeouts_queue`; expiries during session open/setup or at the post-open deadline
    check are counted in `timeouts_open`. `wake_timed_out == timeouts_queue + timeouts_open`.
  - Outcome conservation (for enabled roles with `max_*_conns > 0`):
    `wake_idle_hit + wake_opened + wake_timed_out + wake_closed + rejects_queue_full +
    open_errors` equals completed checkout attempts. At quiescence, `PgPool::stats()` matches:
    `stats.wait_timeouts == read.wake_timed_out + write.wake_timed_out`,
    `stats.waiter_rejects == read.rejects_queue_full + write.rejects_queue_full`,
    `stats.reuses == read.wake_idle_hit + write.wake_idle_hit`, and
    `stats.discards == read.discards + write.discards`.
  - Shutdown semantics: acquisitions that observe a closed pool (immediately, while queued, or
    when an in-flight open completes after shutdown) increment `wake_closed` and never
    `wake_timed_out` or `open_errors`.

### Existing PostgreSQL relations

`PgBackend::lookup` takes a typed key, requires at most one matching row
and distinguishes nullable columns from required ones. Use `snapshot()`
to share a pinned read-only transaction across lookups and pages. Call
`finish()` and check its result before using the combined result.

For a trusted writer, `insert_native(table, fields, row)` takes an ordered
list of (name, Column) declarations and the corresponding NativeValue list.
It inserts a single row in a fresh transaction, retaining the ordinary
schema-wide write lock. It never creates the schema. Use an application-owned
declaration and enforce authorization before calling the backend. Keep table
and column names outside client control. See tests/page.rs for examples.

The table must be ordinary, with 1–32 supplied columns and at most one
omitted identity. Supply every non-identity column, including nullable ones.
The adapter checks OIDs and nullability under a row-exclusive table lock.
Use PageType::Int2 with NativeValue::Int2(i16) for smallint columns.
The adapter rejects implicit narrowing from Int4.
UUIDs bind as 16 bytes. JSONB binds as version 1 followed by up to 1 MiB of
UTF-8, validated by PostgreSQL. NativeValue::Null is SQL NULL. A JSONB
document containing null remains JSON. TimestampTz takes finite PostgreSQL
microseconds and requires full precision. Text and varchar parameters each
allow up to 1 MiB. PostgreSQL enforces relation constraints.

This candidate does not infer business constraints, inspect trigger behavior,
create migrations or coordinate multiple writes. A lost commit response can
leave an unknown outcome. Reconcile before retrying. Keep the default backend
and cross-database schema model unchanged.

### Changing ordinary rows by key

For rows that belong to no stream and have no version, such as feedback whose
text is emptied after a time, a guard can change up to 64 rows of one table
in one transaction, all or none:

    let changes = [
        RowChange::Update {
            key: LookupKey::Uuid(&id),
            set: &[("body", Column::Required(PageType::Varchar), NativeValue::Varchar(""))],
            only_if: &[("score", Column::Nullable(PageType::Int4), NativeValue::Null)],
            at_most: Some(("day", Bound::Date(days_after_2000_01_01))),
        },
        RowChange::Delete { key: LookupKey::Uuid(&other), only_if: &[], at_most: None },
    ];
    pool.guard_append()?.commit_rows("feedback", "id", &changes)?;

Every change must match one row that still has the values of `only_if` (NULL
equals NULL) and whose `at_most` column is not above the bound. Otherwise the
call returns Conflict and changes nothing: it does not say whether the row is
missing or different. An update writes 1 to 31 named columns, never the key;
the others stay. Up to 8 columns are compared, as PostgreSQL's `=` compares
them: the JSON numbers 1 and 1.0 are equal. Two changes of one row are
Misuse. The driver also rejects a batch as soon as its bound values exceed
the 8 MiB parameter budget. Peak memory can be higher.

The table is locked and checked first, which needs a privilege on the table,
not only on its columns. A relation that is missing or cannot be locked is a
server error. Anything else than this is refused as an incompatible relation:

- an ordinary table: no view, no partitioned table, none that others inherit
  or that has rules;
- a non-generated UUID, varchar or text key that is NOT NULL and has its own unique index,
  which is neither partial, deferrable nor over several columns;
- named columns with exactly the declared type and nullability. Domains,
  enums, arrays and numeric are not supported. A value for varchar(n) has at
  most n characters, and a timestamptz has full precision, so nothing is cut
  or rounded;
- a key, compared columns and a bounded column whose collation tells different
  texts apart.

The rows are locked in key order, one round trip each, without the
schema-wide write lock. A wait past the busy timeout is Busy. Constraints,
triggers and references of the table apply, and a trigger can change what is
stored. The schema must be trusted. A deferred constraint can fail at COMMIT.
A lost COMMIT reply leaves the outcome unknown. Read the rows before deciding
whether to retry. The driver never retries the batch automatically.

Do not use it for the projection of a versioned stream: it takes no stream
lock and moves no version. It checks no permission and no tenant; that is the
caller's task, for each key.

`due_keys` finds such rows: one page of 1 to 64 UUID keys, in key order, of
rows whose date, timestamptz or bigint column is at most a bound (or a varchar
column that holds days such as 2026-12-23: Bound::IsoDay), optionally
without those where another column already has a given value. The same checks
of the table apply:

    let due = DueKeys {
        key: "id", column: "day", at_most: Bound::Date(days_after_2000_01_01),
        unless: Some(("body", Column::Required(PageType::Varchar), NativeValue::Varchar(""))),
        after: None, limit: 64,
    };
    let keys = pool.due_keys("feedback", &due)?;

Repeat until a page is empty: either change the rows so that `unless` leaves
them out, or pass the last key as `after`. Limit the number of pages: a trigger
that undoes the change would keep the row due. A row can change between the read
and the call: repeat the bound in `at_most`. A page may read the whole table,
also with an index on the date. It is meant for a daily task, not a request.
To count without writing, read the pages with `after` and add up the keys. The
number of rows a successful call changed is the number of its changes.

If one row of a page was changed so that it is no longer due, or removed, the
call returns Conflict and writes nothing: read the page again. If only the
`unless` column changed, the row is written once more with the same value.

IsoDay is compared as text by the server. A value in another form, such as an
empty string, 2026-1-5 or 12/23/2026, can be due whatever day it means.

### Opt-in versioned append with a projection

Use `PgBackend::stage_versioned` with a stable application namespace, a UUID,
a nonnegative expected version, two trusted `VersionedRelation` declarations,
one to 64 consecutive native rows and the complete new projection row.
For a new stream only (expected version zero), one required bigint projection
field may use NativeValue::FirstIdentity. The log must have a bigint identity
column. The first INSERT returns that identity directly to the transaction,
even when more events follow. Updates supply an explicit value. The marker
is rejected in ordinary inserts, log rows and updates. Rolled back attempts
can leave gaps in the PostgreSQL sequence.

Both declarations and row lists start with a required UUID and int4 version.
The stream needs an immediate unique pair on those fields. The projection
needs the UUID as its sole primary key. Supply only ordinary tables under
one schema, with no row-changing triggers, filtering policies, rewrite rules
or inheritance. Start with consistent positive versions and a matching
projection. The adapter does not audit historical continuity.

A fresh READ COMMITTED transaction takes a transaction-scoped advisory lock
on PostgreSQL's hashtextextended(namespace + lowercase hyphenated UUID, 0).
Callers writing the same stream must agree on the namespace. Use independent
namespaces for unrelated tables. Hash collisions can serialize unrelated
work. Standard backend writes retain their schema lock. Do not mix protocols
on the same relations. Both table locks are ROW EXCLUSIVE, permitting other
keys to progress. The first append checks the current version separately.
Later statements share bounded pipelines of up to 16 rows. SQL checks the
head for each row and ON CONFLICT requires a unique arbiter.

On success both operations are staged. Promptly consume the returned
`PendingAppend` with `commit()` or `rollback()`. Drop closes the connection.
Never hold the transaction open across unrelated work. A stale version or
a lost insert race produces `AppendError::Conflict`. A missing, stale or
already existing projection conflicting with the expected revision yields
`ProjectionMismatch`. Other database errors, including lock timeouts and
unrelated unique violations, remain database errors. Reconcile unknown
commit outcomes before retry. Domain validation, event generation and
projection computation belong to the application.

#### Growing a stored JSONB array

A row can keep a list that grows with every version, such as one entry per
move. Rewriting it sends the whole list each time and stops at 1 MiB. For
a JSONB field of an existing projection row, bind the new elements only:

    NativeValue::JsonbAppend(JsonbAppend {
        array: r#"[{"seat": 2}]"#,   // a JSON array with the new elements
        added: 1,                    // exactly how many it has
        before: 8500,                // how many the stored array has now
        max_items: 12_000,
        max_bytes: 4 * 1024 * 1024,  // for the text of the whole new array
    })

It works in stage_versioned and in the other guarded calls that update a
projection row, such as stage_after and commit_three. Ordinary inserts, log
rows and new rows refuse it.
Create the row, or reset the list, with a complete NativeValue::Jsonb.

Up to four fields of a row can grow in one call, each with its own counts and
limits, which for each row together may allow MAX_JSONB_ARRAY_BYTES. If one of them is
refused, nothing is written. To leave a list as it is while the row moves to
the next version, bind NativeValue::KeepJsonb. It works for any JSONB field
of an existing row, whatever is stored and however large, and the value is
not sent. PostgreSQL does not rewrite a large value that is kept.

The new elements are added in the same UPDATE that moves the row from the
expected version to the next one. The stored text is what a full rewrite
stores. Everything rolls back, and the row and the log stay as they were:

- ProjectionMismatch if the stored value is not an array of `before`
  elements (an object, a JSON null and SQL NULL included), if `array` is not
  an array of `added` elements, or if the row is at another version;
- DbError::Rule(JSONB_APPEND_LIMIT) if the new array would have more than
  `max_items` elements or its text more than `max_bytes` bytes of UTF-8.
  `before + added` over `max_items` is refused before any statement of the
  update, so a caller with old counts can get this instead of Conflict: read
  the row again before you treat a list as full. This check also comes before
  some checks of the other values, so it can hide a Misuse;
- a database error if `array` is not JSON;
- Misuse for `added: 0`, for a fifth append in the row, for an `array` over
  1 MiB, or for `max_bytes` over MAX_JSONB_ARRAY_BYTES (16 MiB) in all
  for one row.

Conflict, a refused COMMIT and an unknown outcome are as for any other
versioned update. After an unknown outcome the same call cannot add the
elements twice: the version has moved, and it returns Conflict.

`max_bytes` counts the text that PostgreSQL stores and returns, not yours. It
has a space after every comma and colon: [1,2] becomes [1, 2].

The size is known only after the server has built the new text, so the limit
protects what is stored, not the server from an input that expands (1e131000
has 131001 digits). Validate the elements first.

The server still rewrites the whole value for each append, so time, server
CPU and WAL grow with the list as they do for a full rewrite. What is saved
is the traffic and the memory and CPU of the application. Reading the value
returns all of it; its size counts against max_message_bytes (64 MiB).
The limits are for one call and say nothing about arrays that are kept: plan
the size of the whole row, or read its large columns in separate lookups.
A writer that ignores the stream lock and changes elements without changing
the version or the number of elements is not noticed: its change stays.

The disposable page fixture demonstrates two independent physical writers
with barriers, equal-version competition, rollback on projection errors and
a late failure in a multi-row pipeline. See tests/page.rs.

### Guarded append and dependent insert

Use guard_append() to open an optional READ COMMITTED transaction before
the stream lock. The consuming lock_row method takes the same declaration
as lookup and returns the guard plus the current typed row or a miss.
An existing row stays locked FOR UPDATE through stage_versioned and commit
or rollback. A miss reserves nothing. Use a database unique constraint to
arbitrate claims. Recheck application preconditions under the locks. Never
hold a guard while waiting on a user or remote service.

Use a consistent application order for keyed rows across writers, followed
by the stream, the primary projection and finally the dependent relation.
Call stage_versioned on the guard to transfer ownership of the transaction.
The ordinary stage_versioned entry point still needs no preliminary reads.
PendingAppend::commit_with_insert consumes the pending transaction and
commits exactly one additional typed row on a distinct relation. It uses
the same schema and 1–32 column limits as insert_native. The caller supplies
the row values. FirstIdentity remains limited to the primary projection.

A failed lookup, append or dependent insert consumes its handle. No partial
transaction can then be committed. Closing an uncommitted session discards
its writes. A lost commit response remains ambiguous. Reconcile against
durable state before deciding what to do next.

### Two streams in one transaction

Use AppendGuard::commit_pair when a primary append and its projection
must commit with one DependentInsert and one CompanionAppend. The companion
has a distinct UUID in the same log and namespace, an independent expected
revision, and exactly one row at that revision plus one. Both streams use
the primary VersionedRelation declaration. Only the primary projection
changes. A consumer that requires a second projection cannot use this API.

The guard acquires both advisory locks in ascending UUID byte order, then
checks the primary head and writes the primary batch and projection. It
inserts the dependent row before checking and appending the companion.
A conflict on either head returns AppendError::Conflict and discards all
writes. Database sequences can still advance. Keep application row locks
in consistent order across writers, including writers using other clients.
A successful return means COMMIT was acknowledged. The operation consumes
the guard on every path and never automatically retries a lost reply.

### Unprojected streams and two companion events

Use AppendGuard::commit_event for one event without a projection. It
consumes a CompanionAppend declaration, takes the stream advisory lock
after prior row locks, checks the relation and appends at expected + 1.
There is no generated identity result or dependent write.

Use AppendGuard::commit_pair_two when the companion transition needs
two events in the same transaction. Pass the same arguments as commit_pair
and one final row with the same companion UUID and revision expected + 2.
The first companion append must succeed before the second is sent. Either
failure aborts the primary batch, projection, dependent insert and both
companion events. Reconcile a lost commit response before further writes.

### Preceding event and dependent cleanup

AppendGuard::stage_after places a single companion event before the primary
batch. The two streams share a log and a namespace. Their UUID locks are
taken in key order. The companion has no projection. A stale or failed
primary write rolls the companion back. The returned PendingAppend owns
the transaction, just as for stage_versioned.

PendingAppend::commit_with_cleanup removes rows from a separate ordinary
two-column table. Declare a required UUID owner column and the other
column with its type. The owner value always comes from the primary
stream UUID. Pass the exact expected number of rows from zero through
64. Every row of the owner is matched, and a mismatched count aborts the
entire transaction. Nothing bounds the work before that: an owner with many
unexpected rows costs their deletion and its rollback. Use a dedicated
relation without triggers, cascading effects or row security. Serialize
ownership changes through the same guard and index the owner column. If a
writer outside the guard is updating, removing or moving a row, the cleanup
waits for it, at most for the busy timeout, and then counts what is left of
the rows it found when the deletion started. A row that such a writer
inserts, inserts again or moves in, and had not committed by then, is not
counted and stays, even if that writer commits first and also with a unique
key. An ambiguous commit
still requires reconciliation by the application.

### Three related events with two projections

Use AppendGuard::commit_three when one transition ends two projected
lifecycles and records a linking event in a third stream. Take the
application's ownership locks with lock_row first. Supply one namespace
and log, then a ProjectedCleanup, a CompanionAppend and a second
ProjectedCleanup. Each event supplies its own key, expected revision
and next row. All three keys must differ.

The guard takes the three stream locks in UUID order. It appends events
in argument order. Each outer event projects its state and removes an
exact number of dependent rows owned by that event's key. The middle
event has no projection. The five relations must be distinct. The
two-column restrictions and zero through 64 row limit above apply to
each cleanup independently. Use the same ownership and relation order
in competing writers.

A stale head, failed projection or incorrect cleanup count rolls back
the whole transition. A lost commit response requires reconciliation
of all three streams before another write. No automatic retry is made.

### Multi-stream creation and pooled guarded reuse

Use AppendGuard::create_three to create two projected streams, one
dependent row and one final unprojected stream (expected 0) in one
transaction. Use AppendGuard::create_linked to create one or two
projected batches (with optional dependent rows), one unprojected
companion stream (expected 0), and link them by appending to an existing
source stream (expected >= 1) in the first projection relation.

All guarded multi-stream methods are also exposed on PooledAppendGuard
and PooledPendingAppend from PgPool::guard_append(), delegating to the
same internal helpers and taking schema scope strictly from the leased
connection. Healthy rollbacks and conflicts return the idle session to
the pool; any commit error or protocol mismatch discards the lease and
never auto-retries.

Intentionally unsupported combinations fail closed with Misuse or
Corrupt before commit (leaving no partial writes): duplicate stream keys
within one call, duplicate table names across stream/projection/dependent
relations (except create_linked's source updating the first projection
relation), expected_rows > 64, mismatched cleanup row counts, and
unprojected creation (expected 0) passed as create_linked's source.

### Filtered projection snapshots

Use ProjectionFilter with count_matching and read_matching on PgSnapshot
or PooledSnapshot to query a trusted projection inside one pinned
REPEATABLE READ READ ONLY snapshot. Every equality must hold; when
contains_any is nonempty at least one JSONB containment (@>) test must
also hold. All values are bound as binary parameters and all identifiers
are validated as unqualified PostgreSQL names. Limits: 1..=8 equalities
or 1..=16 JSONB alternatives (at least one predicate required), JSONB
document length <= 4096 bytes, 0..=32 fields starting with a required
UUID or Int8 order key, offset >= 0, and limit in 1..=64.

The optional [rattle-bytes comparison](../../examples/upstream/README.md)
checks integer decoding and shows how to preserve cursor position on an incomplete field.
