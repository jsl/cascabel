# cascabel-db

A schema-driven persistence library for [Rattle](https://github.com/rattle-foundation/rattle/tree/9e57822798fe1ee3dd8db771fc9cd88ac631c053), a modular
part of the [Cascabel](../README.md) repository but independent of the web framework
and of any application. The root README describes the design philosophy both share: contracts
are the reviewed product, implementations are regenerable, and features stay inside Rattle's own
semantics.

One entity definition, written as an **ordinary value**, drives everything: table DDL with
named `CHECK` constraints, parameterised queries, migrations, validation, form and JSON codecs,
and typed accessors. SQLite is the first backend, behind a statement-level backend interface;
PostgreSQL is the second ([postgres/USAGE.md](postgres/USAGE.md)); a pure in-memory backend is the
reference semantics. A thread-pool runtime makes it concurrent.

This is a **spike**. `db_schema`, `db_query`, `db_runtime` and `db_sqlite` have passing verified
builds; for the Rust-dialect code these prove memory safety only, and its behaviour is tested. The build of
`db_schema` leaves out one module, `selfcheck`, its test harness, which is not proved.
What is proved, and what is only tested, is in [schema/PROOF-STATUS.md](schema/PROOF-STATUS.md),
[query/PROOF-STATUS.md](query/PROOF-STATUS.md), [sqlite/PROOF-STATUS.md](sqlite/PROOF-STATUS.md)
and [docs/guarantees.md](../docs/guarantees.md). [Status](#status) and the last two columns of the
table under [Guarantees](#guarantees) are older: they record 2026-12-18 and 2026-12-19. See also
[RATTLE-FINDINGS.md](RATTLE-FINDINGS.md).

## Influences

| Project | What was taken |
|---|---|
| Haskell [`persistent`](https://hackage.haskell.org/package/persistent) | One entity definition drives table, queries and migrations. Rattle has no Template Haskell or type-level metaprogramming, so the definition is a runtime value interpreted by generic code, and the type-level guarantees move into AnTT contracts and ghost invariants. |
| ActiveRecord, Ecto changesets | Validation as a value (`Changeset`) that collects *every* issue before a write; database constraint errors mapped back to field issues (`NotUnique`, `MissingRef`, `StillReferenced`). |
| Ur/Web | Guarantees stated as API properties and, where possible, proved: SQL injection is unrepresentable; stored rows that reach the application conform to the schema. |
| tokio (blocking pool), sqlx-sqlite | Bounded queues for back-pressure, one shared injector queue, tickets as join handles, a dedicated thread per connection, clean shutdown. Not taken: work stealing, the LIFO slot, a reactor, timers. |

## Architecture

```
db_schema  (schema/, plain Rattle .rt + AnTT specs/proofs)
   Value, FieldType, EntityDef, Schema (ghost wf), Check (3-valued), Row (ghost "conforms"),
   Changeset -> ValidRow, form/JSON codecs, the worked example and its typed Note accessor
      ^
db_query   (query/, plain Rattle core + Rust-dialect store/backend)
   Statement/Filter/Select AST, render (SQL text + bound params, never spliced values),
   DDL, migration diff + Safe/AllowDestructive policy, Backend/Connection traits,
   store::{insert, update, delete, get, get_by, select, count, migrate, check_rules, ...}
      ^                                   ^
db_sqlite  (sqlite/, Rust dialect)        db_runtime  (runtime/, Rust dialect)
   MemBackend: reference interpreter        Db<B>: 1 writer thread + N reader threads,
     with WAL-like isolation                  bounded queues, tickets, Busy retry with
   SqliteBackend: FFI to libsqlite3,          backoff, store rules checked before commit,
     LRU statement cache, WAL                 ReadTx (no write methods) / WriteTx
   conformance + differential + stress

db_postgres_wire (postgres/src, plain Rattle)   wire codec, SCRAM-SHA-256, SQL translation, Postgres DDL
db_postgres      (postgres/shell, Rust dialect) PgBackend: native v3 protocol over TCP, no libpq, no C
```

`db_sqlite` and `db_runtime` do not depend on each other; an application joins them. The
PostgreSQL backend (decided 2026-12-19) depends only on `db_schema`, `db_query` and
`cascabel_crypto`, passes the same shared suites as SQLite (conformance, differential against
`MemBackend`, stress), and builds with plain `rattle build --unproved`. That plain build has no TLS, so a
non-loopback host needs `dangerously_plaintext()`; the TLS build of the same crate, which also
needs `cascabel_tls`, has it. See [postgres/USAGE.md](postgres/USAGE.md) and
[postgres/PROOF-STATUS.md](postgres/PROOF-STATUS.md).
Evolving a schema that already holds rows (rebuilds, renames, narrowing, drops, backups,
preview): [MIGRATIONS.md](MIGRATIONS.md), `db_query::evolve` and `db_sqlite::migration`.
No interface anywhere accepts SQL text. Full specification: [DESIGN.md](DESIGN.md).

## Usage

The worked schema (`db_schema::example`: `tag`, `note`, `note_tag`) through the pool, condensed
from [examples/notes/src/main.rs](examples/notes/src/main.rs):

```rust
use db_query::{Col, DbError, Filter, MigratePolicy, StoreRule};
use db_runtime::{default_config, Db};
use db_schema::example::{self, Note, NOTE, NOTE_TITLE, NOTE_CREATED_DAY, NOTE_PINNED};
use db_schema::{Changeset, CmpOp, Value};
use db_sqlite::SqliteBackend;

fn at_most_three_pinned<C: db_query::Connection>(c: &mut C, s: &db_schema::Schema) -> Result<bool, DbError> {
    let pinned = Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: Value::Int(1) };
    Ok(db_query::store::count(c, s, NOTE, pinned)? <= 3)
}

// A rule is trusted: it must leave begin, commit and rollback to the pool. This is not checked.
let rules = vec![StoreRule { name: "at_most_three_pinned".into(), holds: at_most_three_pinned }];
let mut db = Db::open(SqliteBackend::file("notes.db"), example::schema(), rules, default_config())?;
db.migrate(MigratePolicy::Safe)?;                       // destructive steps are refused

let id = db.transaction(|tx| {                          // Fn: rerun on Busy, rolled back on Err
    let mut cs = Changeset::for_insert(tx.schema().entity(NOTE).unwrap());
    cs.put(NOTE_TITLE, Value::Text("hello".into()));
    cs.put(NOTE_CREATED_DAY, Value::Int(100));
    let row = cs.validate().map_err(DbError::Invalid)?;  // every issue, or a ValidRow
    tx.insert(&row)                                     // NotUnique etc. come back as issues
})?;
let title = db.read(move |tx| Ok(tx.get(NOTE, id)?.and_then(Note::from_row).map(|n| n.title().to_string())))?;
let ticket = db.submit_read(|tx| tx.count(NOTE, Filter::All));   // non-blocking; ticket.wait()
let reports = db.reader();                              // read-only, Clone: for code that only reads
let worker_db = db.split();                             // a second write handle, e.g. for a jobs worker
// Abort with the app's own error: E: From<DbError> + TxError; any Err returned here rolls back, Busy retried.
let r: Result<i64, AppError> = db.transaction_with(|tx| { /* ..; */ Err(AppError::Locked) });
```

(This snippet, wrapped in a `fn run() -> Result<(), DbError>`, was compiled and run against
real SQLite through the rustc proxy on 2026-12-29; it is not part of the automated check. The
full example it is condensed from is built by Rattle with `./build.sh notes`.)

A store rule gets the write connection, so it could call `begin`, `commit` or `rollback`. It must not:
this is a condition on the application, and nothing checks it. If a rule breaks it, `commit_tried == false`
in the error of `transaction_reported` no longer means that nothing was written
([DESIGN.md](DESIGN.md#55-store-operations-storers-rust-dialect), 5.5).

## Guarantees

"API" means enforced by types and private constructors alone. "Rattle rejects a violation"
means a probe that breaks the guarantee was built with the real Rattle compiler (unproved) and
refused, with the error quoted in [RATTLE-FINDINGS.md](RATTLE-FINDINGS.md) finding 5. "Drafted"
means a Rattle contract or AnTT statement exists but no tool has checked it against the Rattle
code: an unproved build checks only the layout of contract text, not its meaning (finding 2).
"Checked" means `antt` admitted it. Every row is also exercised by the self-checks, which pass
both under the rustc proxy and as Rattle-built binaries.

| Guarantee | Enforced by API alone | Rattle (unproved) | Drafted contract | Proved and checked |
|---|---|---|---|---|
| SQL injection is unrepresentable: no interface takes SQL text; values are only bound parameters | yes | compiles; no probe (structural) | Q1, Q3 on `render`, unchecked | Q1, Q2 (non-interference), Q4 on the spec-level filter renderer (`query/proofs/SpecFacts.antt`), not on the Rattle code |
| No write bypasses validation (`ValidRow`, `Row` have private fields and checking constructors) | yes | rejects a violation: `` `ValidRow` has no visible field `def` `` | S1, S2, unchecked | no |
| What validation accepts, the table's CHECKs accept | no (shared semantics, tested differentially against real SQLite) | differential(Mem, SQLite) passes in the Rattle-built `check_sqlite` (7540 checks), on SQLite 3.55.0 and 3.53.4 ([sqlite/PROOF-STATUS.md](sqlite/PROOF-STATUS.md)) | S3, S4, unchecked | S3 body facts in `schema/proofs/SpecFacts.antt`; Q7 (SQLite's CHECK semantics) is an axiom, tested only |
| Rows reaching the application conform (`row_check` on every read; failure is `Corrupt`) | yes | ghost `conforms` is invisible to exec code; its text is unchecked | `Row` ghost `conforms` | no |
| Uniqueness and references are race-free (database constraints, mapped to issues) | yes | `notes` checks it under 8 writers on both backends: passes | no | no |
| Readers cannot write (`ReadTx` has no write methods; read-only connections) | yes | rejects a violation: `` `&mut ReadTx<MemConn>` has no method `insert` `` | no | no |
| Writing needs the write capability: `&mut Db` (`Db` is not `Clone`; `transaction`, `submit_transaction`, `try_submit_transaction`, `migrate`, `split`, `shutdown` take `&mut self`); `DbReader` has no write method. A GET handler (`&S`) cannot write | yes | rejects 5 violations (`runtime/broken/`, root `check-with-rattle.sh`): `this place can't be borrowed as mutable`, `` `Db<MemBackend>` has no method `clone` ``, `` `DbReader<MemBackend>` has no method `transaction` `` | no | no |
| Retried transactions are sound (closure is `Fn`, sees only the transaction) | yes | rejects a violation: `` this closure changes what it captures, so it isn't `Fn` `` | no | no |
| Destructive migrations are opt-in (`Safe` refuses before anything runs) | yes | self-checks pass | Q6 on `policy_check`, unchecked | no |
| Live-schema migrations keep the data (`db_sqlite::migration`, [MIGRATIONS.md](MIGRATIONS.md)): per-step acknowledgements, declared renames, preview = apply, verified backup, probes with counts, one transaction | `Plan` has private fields; apply refuses a plan made from another stored schema | 312 checks on real SQLite files with rows (`./build.sh sqlite --run`) | `evolve.rt` contracts | `plan`: no acknowledgement ⇒ no destructive step, no stored column or table dropped; every DDL op `ddl_ok` (db_query `bazel build`, 2026-12-19) |
| Generated identifiers cannot escape quoting | yes | self-checks pass | S9, unchecked | S9, Q4 (spec level) |

Across FFI nothing is provable: every `sqlite3_*` declaration is a foreign axiom. Not enforced by
an unproved Rattle build: `#[total]` (a `loop {}` compiles) and the "no `+`, `[i]`, `as` in `.rt`"
rule (plain-Rattle arithmetic is unchecked at run time there); both rest on review until proofs run.

## The write capability

A database write needs **`&mut Db`**. `Db<B>` is the pool's write handle: it is not `Clone`,
its only constructor is `Db::open`, and every method that changes a row or the pool
(`transaction`, `submit_transaction`, `try_submit_transaction`, `migrate`, `split`,
`shutdown`) takes `&mut self`. Reading (`read`, `submit_read`, `try_submit_read`, `schema`,
`stats`, and `reader()`) takes `&self`. `DbReader<B>` (from `Db::reader`) is a `Clone`,
read-only handle with no write method and no way back to a `Db`.

This is what makes the README's "a GET handler receives `&S` and cannot mutate" true for
the database. The router gives read handlers, pages, layouts, read procedures and channel
checks `&S`, so the `Db` in the app state is `&Db` there: it can read but not write, cannot
be cloned into an owned `Db`, and cannot `split` a new one. Write handlers and write
procedures get `&mut S`, so `&mut Db`. Libraries follow the same rule: `TenantTable`'s
`insert`/`edit`/`delete`, `Files::save`/`delete`, the back office's writes
(`HasAdmin::admin_mut`), `cascabel_accounts_shell`'s writing flows and the jobs worker's
`work_one`/`poll` all take `&mut`. A background worker gets its write handle explicitly at
construction (`Workers::start(db.split(), ..)`); start-up code (`open`, `migrate`) owns the
first one.

What prevents forging or stashing one, and what does not:

| Attempt from a read path | Prevented by | Evidence |
|---|---|---|
| call `transaction` / `migrate` through `&Db` | `&mut self` receivers; Rattle refuses `&mut` through `&` | `runtime/broken/get_handler_writes.rs` |
| clone the `Db` and write through the copy | `Db` has no `Clone` (nor `Copy`, `Default`, public fields or a conversion from `DbReader`) | `runtime/broken/read_path_clones_db.rs` |
| `split` a second write handle | `split(&mut self)` | `runtime/broken/read_path_splits_db.rs` |
| write through a `DbReader` | it has no write method | `runtime/broken/reader_writes.rs` |
| a write handler stashes a `split` handle in `S` for a later GET | the stash is a field of `S`, reachable from the GET only as `&Db` | `runtime/broken/stashed_writer_read.rs` |
| a guarded GET writes through `TenantTable` | `insert`/`edit`/`delete` take `&mut self` | `scope/broken/get_handler_deletes.rs` |
| the app wraps a `Db` in `Mutex`/`RwLock`/`RefCell` or a `static` | **not prevented**: interior mutability the app declares in `S` defeats `&S` for any state, the database included; it is visible in the state's type | review |
| a handler opens a second pool with `Db::open` on the same backend | **not prevented**: opening a database is start-up code, visible in review | review |

The reasoning (alternatives considered, the concurrency model, why reads are not serialised
further) is in [docs/concurrency.md §7](../docs/concurrency.md#7-the-database-write-capability).

**Tenant scoping across entities** is a layer above this crate:
`cascabel_scope::scoped_transaction(&mut db, &tenancy, &key, |tx| ..)` (scope/USAGE.md), which
takes the same capability and applies the proved rule `cascabel_scope_rule` (every statement on
an `owned_by` entity carries `account = ?`). It is built on `Db::transaction_with`.

**Open: jobs that write.** A `cascabel_jobs_worker` handler gets the app state as `&S`
(`fn(&S, P, Claim)`), so with this capability it cannot write to a `Db` kept in that state. No
existing handler wrote; a job that must (e.g. a scoped transaction for the tenant its payload
names) needs its own handle. Today: give the job workers a state of their own whose `Db` sits
behind a `Mutex` (acceptable there because no router handler sees that state; never in the
router's `S`). The proper fix is a `Registry::handle_writing(decl, fn(&S, &mut Db<B>, P, Claim))`
that passes the worker's own `split` handle; it needs `Registry` to know `B` (Rattle's `Any`
cannot downcast to `Db<B>` for a generic `B`), so it is left for the jobs owners.

## Concurrency model

- One **writer** thread owns the single read-write connection; writes are strictly FIFO through
  a bounded queue. `N` **reader** threads (default: available parallelism) own read-only
  connections and share one injector queue. Each connection lives on one thread for its life. If
  it breaks (a lost PostgreSQL session), that thread opens another between jobs and never reruns
  the job that failed: see [runtime/README.md](runtime/README.md).
- `transaction(f)`: `begin(Write)` (BEGIN IMMEDIATE, so contention shows at begin) → `f` →
  store rules → `commit`. On `Busy`: roll back, exponential backoff, rerun `f`. Any other error,
  including a failed store rule, rolls back and is returned; if a PostgreSQL session is lost during
  `commit`, the outcome is unknown. A failed statement can lose the transaction: if `f` goes
  on after it and returns `Ok`, the result is still an error and nothing is stored
  ([DESIGN.md](DESIGN.md) 5.4).
- `read(f)`: one snapshot (WAL), always rolled back; readers never wait for the writer.
- `submit_*` returns a `Ticket` (a one-shot join handle) and blocks while the queue is full;
  `try_submit_*` fails fast with `QueueFull`. `shutdown` drains queued jobs and joins the workers;
  later submits resolve to `Closed`.
- Several `Db` handles of one pool (from `split`) share its one writer thread and its FIFO
  queue: more handles never mean more writers. `DbReader` handles share its readers.
- Several pools (or processes) on one SQLite file coordinate through SQLite's lock and busy
  timeout. A job must not wait on another transaction of the same `Db` (it would deadlock the
  single writer); this is documented, not prevented.
- No async yet. `Ticket` is the seam for a future `impl Future` plus `block_on`; the worker
  threads would become the blocking pool under an executor (DESIGN.md 7.4).

## Commands

```bash
./check-with-rustc.sh [SCRATCH]   # whole workspace through the rustc proxy + antt; default
                                  # SCRATCH=$CASCABEL_SCRATCH/db/workspace
NO_ANTT=1 ./check-with-rustc.sh   # skip the antt spec checks
./build.sh [all|libs|sqlite|notes] [--run]
                                  # every crate, self-check, integration and the example with
                                  # real Rattle, unproved; RATTLE, RATTLE_LIBRARY, OUT, SQLITE,
                                  # SQLITE_AMALGAMATION, RATTLE_FLAGS env (see its header)
<crate>/scripts/rustc-check.sh    # one crate's self-check through the proxy
schema/scripts/check-specs.sh     # antt on schema specs/proofs (query/ likewise)
```

Requirements for the proxy check: `rustc` (edition 2024; 1.98.1 used), `python3`, the system
`libsqlite3.so.0` (override with `LIBSQLITE3=`), and optionally `antt`. For `./build.sh`: a Rattle
compiler (default `$RATTLE_CHECKOUT/build/rattle`, else `build/stage2/rattle`) and its
`library/`, a C compiler for the image, and either the SQLite amalgamation
(`sqlite/scripts/fetch-sqlite.sh DEST`, then `SQLITE_AMALGAMATION=DEST/sqlite3.c`) or the system
`libsqlite3.so.0`.

## Status

What was run on 2026-12-18, and with what:

- **Real Rattle, unproved: `./build.sh --run`, exit 0** (compiler
  `$RATTLE_CHECKOUT/build/rattle`; SQLite 3.55.0 amalgamation compiled into the image with
  `SQLITE_AMALGAMATION=…/sqlite3.c`; output in `$CASCABEL_SCRATCH/compile/final/out`). Abridged:

```
== rattle build --unproved check_schema
note: this build checks no proof, so no theorem covers it
self-check: all passed (261 checks)
== rattle build --unproved check_query
self-check: all passed (240 checks)
== rattle build --unproved check_runtime
self-check: all passed (92 checks)
== rattle build --unproved integration
integration: 43 Busy retries across the two pools (informational)
integration: all passed (13 checks)
== rattle build --unproved check_sqlite_mem
self-check: all passed (6811 checks)
== per-crate steps (--feature db_sqlite/sqlite) for 11 library crates
== per-crate steps + link --unproved --image: check_sqlite
self-check: all passed (6963 checks)
== per-crate steps + link --unproved --image: notes
example[mem]: 1134 write transactions, 22332 reads, 61 Busy retries, 22329 reader snapshots checked (informational)
example[mem]: all passed (22 checks)
example[sqlite]: SQLite 3.55.0 at $CASCABEL_SCRATCH/compile/final/out/run/notes-1803055.db
example[sqlite]: 1134 write transactions, 67943 reads, 0 Busy retries, 67940 reader snapshots checked (informational)
example[sqlite]: all passed (22 checks)
build.sh: all done (unproved: no theorem covers these binaries)
```

  19 s cold, 13 s of it compiling `sqlite3.c`; 6.5 s with it cached. The Rattle-built example
  (`$CASCABEL_SCRATCH/compile/final/notes`, 2.7 MB, needs only libc) passed 10 of 10 repeated
  runs on both backends (8 writers, 4 readers, 22 final checks each). `SQLITE=system` (3.45.1),
  `RATTLE_FLAGS=-O3`, and the stage2 compiler (byte-identical binaries, 1 min 53 s) also pass
  everything. No crate needed a language change; the one forced change is that db_sqlite's SQLite
  backend sits behind `feature = "sqlite"`, because `rattle build` cannot join foreign code and
  the SQLite binaries go through `interface`/`codegen-interface`/`bodies`/`object`, `imports`,
  `cc` and `link --unproved --image` instead. What Rattle accepted, rejected and did not check:
  [RATTLE-FINDINGS.md](RATTLE-FINDINGS.md).
- **rustc proxy (rustc 1.98.1), `./check-with-rustc.sh`: exit 0** (rerun after the Rattle changes).
  It builds the four crates once, runs each self-check, the runtime integration and the example,
  then antt:

```
== self-check db_schema
self-check: all passed (261 checks)
== self-check db_query
self-check: all passed (240 checks)
== self-check db_sqlite
self-check: all passed (6963 checks)
== self-check db_runtime
self-check: all passed (92 checks)
== integration: db_runtime over db_sqlite::MemBackend
integration: all passed (13 checks)
== example: examples/notes (in-memory backend and SQLite)
example[mem]: all passed (22 checks)
example[sqlite]: all passed (22 checks)
== antt: schema specs
… 75 declaration(s) admitted, 0 not
== antt: query specs
… 67 declaration(s) admitted, 0 not
check-with-rustc: all steps passed (rustc proxy; not a Rattle build)
```

  Two deliberate bugs in a scratch copy of the example (counter read and written in separate
  transactions; note and link in separate transactions) made it fail with lost updates and torn
  snapshots, so its checks are not vacuous. SQLite shows 0 `Busy` retries under both Rattle and
  the proxy because its 5 s busy timeout absorbs the contention between the two pools inside
  SQLite; the runtime's retry path is exercised by `MemBackend`.
- **antt** (`$RATTLE_CHECKOUT/build/cargo/release/antt`) admitted `specs/Lib.antt` and
  `proofs/SpecFacts.antt` of `schema` and `query`. These are spec-level models; no lemma yet
  connects them to the Rattle code.
- **Not run at all:** Rattle's `logic`/`contracts` steps (so no contract text is checked),
  `theorem`/`verdict` (no program has a verdict), Bazel (`MODULE.bazel`, every `BUILD.bazel`),
  `schema|query/specs/Bridge.antt`, `proofs/Lib.antt`, `proofs/Invariants.antt` (drafts with holes).

Former open problems, now settled by the real compiler: `dyn FnOnce + Send` job boxes need no
`+ Drop`; `macro_rules!` inside `impl` works; the FFI layer compiles unchanged; linking SQLite
needs the per-crate `imports`/`link --image` route (now in `./build.sh`), not `build --image`.
Still open: measures for `while` loops and the recursive `Check`/`Filter` drops (only proofs will
tell); `MemBackend` copies the whole state per write transaction (fine for a reference, not for
size). Each crate's README and `RATTLE-COMPILE.md` list its own status and deviations;
integration-level deviations are in DESIGN.md section 9a.

## Licence

MIT or Apache-2.0, at your option, as for the rest of the repository. See
[LICENSE-MIT](../LICENSE-MIT) and [LICENSE-APACHE](../LICENSE-APACHE).
