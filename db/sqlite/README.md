# db_sqlite

The backends of cascabel-db (DESIGN.md section 6), written in Rattle's Rust dialect (every file is
`.rs` except `src/ffi.rt`, the foreign functions with their contracts). Both take
`db_query::Statement` values; no interface in this crate accepts SQL text.

**Verification.** A successful `bazel build //db/sqlite:db_sqlite` proves memory safety of
the Rust-dialect code and every call-site `requires` of the SQLite imports, with no axiom
or proof exclusion in this crate. `//db/sqlite/verdict:sqlite_verdict` (a minimal application) and
`//db/sqlite/check:check` (the self-check below) each need their own **conditional** verdict.
Both depend on the 26 foreign contracts in `src/ffi.rt`. The axioms, what each assumes and
the rest of the trusted computing base are in
[docs/sqlite-verification.md](../../docs/sqlite-verification.md).

- `MemBackend` / `MemConn` (`src/mem.rs`): the in-memory reference backend. It interprets each
  `Statement` itself and never calls `render`, so it is an independent second implementation of
  the semantics that the SQL renderer encodes. Isolation models SQLite in WAL mode: a `Write`
  transaction works on a private copy of the committed state and publishes it at `commit`, a `Read`
  transaction pins the committed state at `begin`, and a second `begin(Write)`, or an autocommit
  write while another writer holds the lock, returns `Busy` at once. Every write is planned first
  and applied only when it cannot fail, so a failed statement has no effects.
- `SqliteBackend` / `SqliteConn` / `SqliteConfig` / `sqlite_version()` (`src/conn.rs`,
  `src/ffi.rt`, `c/cascabel_sqlite.c`): SQLite through `unsafe extern "C"` blocks:
  `sqlite3_libversion_number` and 25 C functions of ours that own every SQLite pointer. Rattle holds
  only `u64` handle ids, which the C side checks against a registry of live handles; it serializes
  each connection (and its statements) under its own mutex, checks column reads, and copies
  SQLite's text out (docs/sqlite-verification.md). One connection is one SQLite connection opened
  with `NOMUTEX`. On open it
  turns on extended result codes, sets the busy timeout, and runs `PRAGMA journal_mode=WAL`
  (ReadWrite only), `synchronous=NORMAL`, `foreign_keys=ON`, and `query_only=ON` (ReadOnly only).
  Statements are rendered by `db_query::render` and kept in a per-connection LRU cache of prepared
  statements. DDL is never cached, and the cache is cleared after any DDL. Every value is bound
  (text and blobs as slices; the C side binds them with `sqlite3_bind_text64`/`_blob64` and `SQLITE_TRANSIENT`). Every step is followed by `reset`
  and `clear_bindings`, and the real error code is read after `reset`. `Drop` finalizes the
  statements and closes the handle. Writes take the lock with `BEGIN IMMEDIATE`.
- `conformance(&backend) -> Vec<String>` (`src/conformance.rs`): the shared scenarios.
  `differential(&a, &b)` runs one statement sequence on two backends and compares them.
  `stress(&backend, writers, per_writer, readers)` is the concurrency test.
- `self_check() -> Vec<String>` (`src/selfcheck.rs`) runs all of the above.

Error mapping (`extended & 0xff`): 5 BUSY and 6 LOCKED map to `Busy`. 19 CONSTRAINT is mapped by
extended code:

- 2067 and 1555 map to `Unique`. The name is `uq_..`, found by matching the message's column list
  against the entity's uniques.
- 275 maps to `Check`. The name comes from the message, and the entity is whichever one declares
  that constraint name.
- 1299 maps to `NotNull`, named by the field.
- 787 and **1811** map to `ForeignKey`.
- 3091 (DATATYPE) maps to `Check`, named `cf_<entity>_<field>`.

Anything else becomes `Io(message)`.

### Errors inside a transaction

A failed statement leaves the transaction open and without that statement's effects, as the `Backend`
contract says, with these exceptions:

- **SQLite documents that it may have rolled the whole transaction back.** The comment on `sqlite3_get_autocommit`
  in `sqlite3.h` names `SQLITE_FULL`, `SQLITE_IOERR`, `SQLITE_NOMEM`, `SQLITE_BUSY` and `SQLITE_INTERRUPT`. SQLite's
  [page on transactions](https://www.sqlite.org/lang_transaction.html) lists four of them, not `SQLITE_BUSY`, and says
  that an application might want to answer them with an explicit `ROLLBACK`. After these codes
  and their extended codes the transaction is lost.
- **SQLite did roll it back.** The documentation says that later versions may add codes, and a trigger or a table that
  another program made can say `ROLLBACK`. SQLite 3.55.0 also does it for a statement that writes one row that is too big
  in all (`SQLITE_TOOBIG`), if it keeps no statement journal for it. So after every other error `SqliteConn` asks SQLite: it sends `BEGIN`,
  which must fail inside a transaction. If it does not fail with that answer, the transaction is lost.

When the transaction is lost, the statement returns its own error, and `SqliteConn` sends `ROLLBACK`. Every
later statement that reaches SQLite, and `commit`, returns `Io("the transaction had failed and was rolled back")` and stores
nothing. `in_transaction()` stays true until the caller ends the transaction with `commit` or `rollback`, and
`rollback` is `Ok`. Then the connection works for the next transaction. `Db::transaction_reported` reports
such a commit as on PostgreSQL: `commit_tried` true, `session_lost` false, nothing written. With store rules, the
first query of a rule is refused before that, and `commit_tried` is false; nothing is written either.

A `Busy` from `commit` itself still leaves the transaction open. `SQLITE_LOCKED` is `Busy` too, but is not one of the
five codes.

**Rows that the failed statement had already written.** SQLite undoes them with a statement journal. It keeps one
for a statement that writes several rows, if it expects that the statement can fail: because of a constraint on
what is written, or a function call. Without a journal, a row that is too big can leave the rows before it in the
open transaction: seen with SQLite 3.53.4 for `INSERT .. SELECT` into a table without constraints, also a `STRICT` one. 3.55.0
undoes them, or ends the whole transaction, which `SqliteConn` then notices. The statements of the public API do not
need the journal for this: an insert or an update writes one row, and a delete writes no value. The SQL of a migration
can write many rows, and a migration returns at the first error and rolls back.

**Changed behaviour.** Before, the connection did not notice SQLite's own rollback: each later write of
the same work was stored on its own. And after one of the five codes above the transaction now always ends, also where
SQLite had kept it (a `Busy` for a write in an old snapshot, for example). Work that returns the error, as `?` does,
is not affected.

## How to run the checks

Set up the [build environment](../../docs/building.md#environment) at the repository
root. Run these commands from `db/sqlite`. Start with `--check` to compare the
report and both inventories without changing them.

```sh
scripts/fetch-sqlite.sh &&                # hash-checked amalgamation in vendor/
  scripts/verdict-report.sh --check       # builds the crates and runs both verdict programs
```

Rattle Foundation writes an executable header in each `.verdict.axioms` file.
The script checks each header against its executable, then compares the remaining
bytes across the two programs. The production harness checks the SHA-256 of
each complete inventory, including its header. The [saved report](VERDICT.txt) at Rattle
`3237c1496` has one headerless inventory. `--check` fails against those older
records until the [three files](../../docs/sqlite-verification.md#reproducing)
have been regenerated and reviewed. **Omitting `--check` writes all three files.**

For individual builds or the unproved checks, use the commands below.

```sh
bazel build //db/sqlite:db_sqlite                # the crate's theorem
bazel run //db/sqlite/check:check                # the self-check
bazel build //db/sqlite/verdict:sqlite_verdict   # the minimal app's conditional verdict
scripts/build-unproved.sh                        # Rattle, MemBackend only (no C)
scripts/build-ffi.sh                             # Rattle + vendored SQLite
scripts/rustc-check.sh                           # rustc proxy + system SQLite
```

The Bazel targets need the amalgamation in `vendor/` (ignored by git).
For a separate copy, `scripts/fetch-sqlite.sh DEST` and
`SQLITE_AMALGAMATION=DEST/sqlite3.c scripts/build-ffi.sh` use a directory you
choose. Both `build-*.sh` scripts accept the compiler path, the parent of
`$RATTLE_CHECKOUT` and the output directory as optional arguments in that
order. `rustc-check.sh` accepts a scratch directory.
Every image that links db_sqlite must also contain `c/cascabel_sqlite.c`.
`//db/sqlite:sqlite3_c` has it, and the scripts here compile it.

The SQLite backend (`src/conn.rs`, `src/ffi.rt`) is compiled only with `feature = "sqlite"`
(Rattle: `--feature db_sqlite/sqlite`; the proxy always passes `--cfg 'feature="sqlite"'`).

`rustc-check.sh` is a **rustc proxy**, not a Rattle build. `scripts/proxy-build.sh OUT` first builds
`../query` (which builds `../schema`) with their own scripts. It then copies this crate's sources
through `proxy_strip.py`, which copies the `.rs` files unchanged and strips the clauses from
`src/ffi.rt`, and compiles `OUT/libdb_sqlite.rlib` (rustc warns that a slice in an `extern`
block is not FFI-safe; it passes it as Rattle does, address then length). `rustc-check.sh` then
compiles `c/cascabel_sqlite.c` and links it into `check/src/main.rs` with
`-C link-arg=/usr/lib/x86_64-linux-gnu/libsqlite3.so.0`, the system SQLite 3.45.1 (no headers
needed; override with `LIBSQLITE3=`), and runs it. Database files go to `$CASCABEL_DB_SCRATCH`
(default `SCRATCH/run`). Each database gets a fresh name and is removed with its `-wal` and
`-shm` files afterwards. Nothing is written under `/tmp`.

The self-check runs these, in order:

1. `conformance` against a fresh `MemBackend`.
2. `conformance` against a fresh `SqliteBackend` file with a 100 ms busy timeout.
3. `differential(MemBackend, SqliteBackend)`.
4. `stress` with 4 writers × 100 transactions and 3 snapshot readers, on each backend.
5. With SQLite: the migration and recovery checks, then `lost_tx_tests`: a full database
   (`PRAGMA max_page_count`), a trigger and a statement that say `ROLLBACK`, and `SQLITE_BUSY_SNAPSHOT` lose the
   transaction; a missing table, `SQLITE_LOCKED`, a value and a row that are too big, an integer overflow, a duplicate
   rowid and a constraint do not, and nothing of the failed statement stays.

A file that cannot grow (`SQLITE_IOERR`), through the pool and the jobs worker, is tested by
`jobs_sqlite full` in `../../jobs/check-with-rattle.sh`.

The conformance scenarios cover:

- `MetaGet` before `MetaInit` (zero rows), and `MetaPut` before it (`Io`).
- The migrate-style DDL of the example, a duplicate `CreateTable` (`Io`), and meta put/get.
- Insert and get, with each constraint kind named exactly: NOT NULL, every field CHECK at and
  beyond its bound (byte lengths with two-byte characters), the entity check, single and
  composite UNIQUE, FK on insert, RESTRICT, and CASCADE (`changed` counts only direct rows).
- Updates: a missing id gives `changed 0`; a failed update leaves the row alone.
- AUTOINCREMENT ids are not reused after a committed delete.
- Three-valued filters over NULLs (including under `NOT`, `NOT IN`, empty `And`/`Or`) and
  bytewise text, each checked with both `Select` and `Count`.
- `ORDER BY` with NULLs first ascending and last descending, plus limit and offset.
- Transactions: rollback; a statement that breaks a unique constraint leaves the transaction open
  and without its effects; a rolled-back id is handed out again.
- Locking and snapshots: `Busy` for a second writer and for an autocommit write while locked;
  readers do not see uncommitted writes; a `Read` snapshot is stable across another commit.
- Misuse: wrong-kind calls, nested `begin`, `commit`/`rollback` outside a transaction,
  out-of-range statements, and writes on a `ReadOnly` connection or in a `Read` transaction.
- A second schema with a CASCADE self-reference, a RESTRICT self-reference (a row that references
  only itself may be deleted), a row that references its own new id, SET NULL, and a SET NULL
  that breaks another entity's check (the whole delete fails).
- `AddColumn` with a default and with a nullable column, and the added column's CHECK.
- `DropTable` and `DropIndex`, including missing names (`Io`).

The differential cases cover three groups:

- **Q7, the CHECK axiom.** It is tested here and nowhere else. There are 12 entities, each with
  exactly one entity check, built from `Cmp`, `Len`, `IsNull`, `And`, `Or`, `Not`, and empty
  `And`/`Or`. Each gets 6×6×5×3 rows mixing NULLs and boundary values. SQLite's rendered CHECK
  must accept or reject exactly what `check_holds` does.
- **Filters and deletes.** 15 filters with NULLs, each with two orderings and a count, plus
  filtered deletes.
- **Example sequence.** A write sequence on the example schema in which every write violates at
  most one constraint, then transactions, then a comparison of the final state.

The stress test checks five things:

- every transaction lands;
- committed ids are dense (no gaps);
- no reader sees half a transaction (each transaction writes one tag and one note);
- no reader sees a count go down;
- readers ran at all.

Other scripts:

| Script | Status |
|---|---|
| `scripts/build-unproved.sh` | `rattle build --unproved` of the check binary with all crates from source, **without** `feature = "sqlite"`: MemBackend, conformance, differential(mem, mem) and stress. `self-check: all passed (6811 checks)` (last run 2026-12-19). |
| `scripts/build-ffi.sh` | The full Rattle route with `--feature db_sqlite/sqlite`: per-crate `interface`, `codegen-interface`, `bodies` and `object`, then `rattle imports`, `cc` of the image (`SQLITE=amalgamation`, the default, or `SQLITE=system`) together with `c/cascabel_sqlite.c`, then `rattle link --unproved --foreign-stack 1048576 --image image`. `MODE=dev` (default), `baseline` or `o3`. Unproved: no verdict. `self-check: all passed (7540 checks)` (last run 2026-12-29). |
| `scripts/fetch-sqlite.sh` | Fetches the amalgamation (default 3.55.0) and checks the size and SHA3-256 that sqlite.org publishes, into `vendor/` (git-ignored) or a given folder. The Bazel targets need it in `vendor/`. |
| `scripts/verdict-report.sh --check` | Builds `//db/sqlite:db_sqlite`, `//db/query:db_query`, `//db/sqlite/verdict:sqlite_verdict` and `//db/sqlite/check:check`, checks both inventories against `axioms.bzl` (26 per-function paths, no wildcard, no logical axiom) and runs both executables. Fails if `VERDICT.txt`, `verdict/sqlite_verdict.verdict.axioms` or `check/check.verdict.axioms` is missing or stale. |
| `BUILD.bazel` | `rattle_library` (proved, `const_eval = True`) with `crate_features = ["sqlite"]` and `cc_deps = [":sqlite3_c"]`; `:sqlite3_c` is the amalgamation plus `c/cascabel_sqlite.c`. `verdict/` and `check/` hold the two conditional-verdict binaries. |

See `PROOF-STATUS.md` for what is proved and `RATTLE-COMPILE.md` for the first unproved builds.

## Honest status

> **Superseded in part (2026-12-19).** The list below is the record of the first, unproved
> builds. The crate is now proved under Bazel, and two programs that link it get conditional
> verdicts: see `PROOF-STATUS.md`, `VERDICT.txt` and `../../docs/sqlite-verification.md`. The
> self-check count is now 7540 with SQLite (6963 then; 7275 before the lost-transaction
> checks), 6811 with MemBackend only.

What was run, and with what:

- **rustc 1.98.1 (proxy).** `scripts/rustc-check.sh` was run against the real sibling crates
  `../schema` and `../query`, as they stood on 2026-12-18 while their authors were still working
  on them. Result: `self-check: all passed (6963 checks)`, exit 0, about 4 s including the build.
  Earlier, while those crates did not build yet, it also passed against throwaway stubs (kept under
  `$CASCABEL_SCRATCH/db/db_sqlite/stub`, not committed).
- **Linked SQLite.** The SQLite backend was linked against the system
  `/usr/lib/x86_64-linux-gnu/libsqlite3.so.0` (3.45.1) and ran real SQLite.
- **The tests can fail.** I made deliberate mutations in a scratch copy: `NOT` over unknown
  treated as true in `MemBackend`, and code 1811 left unmapped. They produced 32 failing checks
  (conformance and differential), so the checks do detect these errors.
- **Integration with db_runtime.** `../runtime/scripts/integration-mem.sh`, `db_runtime` over
  this crate's `MemBackend` with the rustc proxy, printed `integration: all passed (13 checks)`.
  A scratch copy of the same program with `SqliteBackend` swapped in (not committed) also passed
  13 of 13.
- **SQLite behaviours checked with Python's `sqlite3` module** (same library version, 3.45.1):
  - `ON DELETE RESTRICT` reports extended code **1811** (`SQLITE_CONSTRAINT_TRIGGER`), not 787.
  - AUTOINCREMENT's `sqlite_sequence` is transactional: a rolled-back id is reused, and a failed
    insert does not consume one.
  - A row may reference its own new id on insert.
  - A self-referencing RESTRICT row may be deleted.
  - STRICT converts an integer into a TEXT column ('5') and an integral real into INTEGER, and
    rejects other mismatches with 3091.

What was not run:

- *(Superseded 2026-12-18: the crate now compiles and runs under real Rattle; see the script table above
  and RATTLE-COMPILE.md.)* When this list was written no Rattle compiler existed.
- I checked by name that the std APIs used exist in `rattle/library`: `Arc::make_mut`,
  `slice::from_raw_parts`, `split_once`, `process::id`, `env::var` and others. In the dialect,
  `lock()` returns a `Result`, as `lock().unwrap()` expects.
- *(Superseded 2026-12-19.)* This crate had no contracts and no specs then, so a program that
  linked it got no verdict. Every import in `src/ffi.rt` now has a contract, the theorem is checked
  under Bazel, and the verdict targets are conditional on those 26 contracts.
- *(Superseded.)* `build-unproved.sh`, `build-ffi.sh`, `fetch-sqlite.sh` and `BUILD.bazel` have all
  been run since; see the script table above.

## Deviations from DESIGN.md

1. **AUTOINCREMENT rollback.** DESIGN 6.1 says the in-memory id counter "never goes back". SQLite
   3.45.1 rolls the counter back with the transaction, so a rolled-back id is handed out again.
   `MemBackend` matches SQLite: the counter is part of the transactional state, and a committed id
   is still never reused after a delete. The conformance suite asserts this behaviour.
2. **Storage-class mismatch.** STRICT reports this as extended code 3091
   (`SQLITE_CONSTRAINT_DATATYPE`), which 6.2 does not list. Both backends report it as
   `Constraint{Check, entity, "cf_<entity>_<field>"}`. SQLite also *converts* some mismatches
   (an Int into a TEXT column, an integral Real into INTEGER) where `MemBackend` rejects them.
   Both backends do convert an Int into a REAL column. This divergence is kept out of the
   differential cases, and `store` only ever sends values that `ValidRow` checked.
3. **RESTRICT code.** 1811 is mapped to `ForeignKey`, alongside 787.
4. **Read snapshot.** `begin(Read)` on SQLite runs `BEGIN DEFERRED` and then a read of
   `sqlite_master` (fixed, parameterless text), so the snapshot is pinned at `begin`, as it is in
   `MemBackend`, and not at the first query.
5. **MetaGet before MetaInit.** On SQLite, `MetaGet` first checks `sqlite_master` (fixed text) for
   `_cascabel_meta`, so it returns zero rows instead of "no such table".
6. **Busy timeout.** It is set with `sqlite3_busy_timeout`, not with a pragma (the value is not
   fixed text).
7. **`Outcome` details** (not specified): `last_id` is the new id for `Insert` and 0 for every
   other statement in both backends. `changed` is 0 for DDL.
8. **CHECK entity.** A CHECK failure is attributed to the entity that declares the constraint, not
   to the statement's entity. This matters when a SET NULL action breaks another table's check.
   For an unnamed inline CHECK (`AddColumn`), SQLite reports the expression text as the name,
   where `MemBackend` reports `cf_..`. The test checks only the kind there.
9. **Rollback.** `rollback` ignores SQLite's "no transaction is active" (SQLite may already have
   rolled back), and always leaves the connection outside a transaction. If SQLite refuses a `ROLLBACK`, it
   is sent again when the caller ends a transaction that was lost, and before the next statement or `begin`. A non-Busy `commit` failure rolls back. A Busy `commit` leaves the transaction open.
10. **C strings.** Rattle code never reads a pointer that SQLite returns. The version is
    `sqlite3_libversion_number` (an `int`, formatted as `X.Y.Z`), and the text of `sqlite3_errmsg`,
    `sqlite3_column_text` and `sqlite3_column_blob` is copied into a Rattle-owned buffer by
    `c/cascabel_sqlite.c` (error messages kept up to 64 KiB).
11. **Additional public items** beyond 6.3, for the self-check and for integrators:
    - `conformance::{Checks, conformance_counted, differential, stress, create_all, show_value, show_rows}`;
    - `selfcheck::{self_check_counted, ScratchFile, test_backend}`.

    `differential` is generic over two backends and returns `Checks`.
12. **`SqliteBackend` is not `Clone`** (DESIGN does not ask for it). To share a file, make two
    backends on the same path.

## Known limits

- `MemBackend` copies the whole committed state at each `begin(Write)`, and at an autocommit
  write if a reader still pins the old state. That is O(database) per write transaction. It is
  fine for a reference backend and for tests, and not meant for large data.
- `MemBackend`'s RESTRICT rule refuses a delete if any row other than the deleted row itself
  references it, even one that the same statement deletes. SQLite works row by row, so a
  statement that deletes a parent together with its RESTRICT children may succeed or fail there
  depending on order. The differential cases avoid that situation.
- The LRU cache evicts by a linear scan. That is fine at the default size of 64.
- An in-memory SQLite path (`:memory:`) gives every connection its own database, so use a file.
