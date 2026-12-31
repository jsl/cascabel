# SQLite: what is verified, and what is trusted

The original review on 2026-12-19 used Rattle `3237c1496`.
The [reproduction steps](#reproducing) use Rattle Foundation `v0.1.0-preview.4`.

A program that uses Cascabel's SQLite backend (`db/sqlite`, crate `db_sqlite`) can get a
**conditional verdict**: its MIR keeps `main`'s contract *if* each of 26 foreign contracts holds.
This page lists those 26 axioms, says why we believe each one, says what none of them can express,
and names the rest of the trusted computing base. The
[saved report](../db/sqlite/VERDICT.txt) records the compiler pin, build,
checks and [assumptions](../db/sqlite/verdict/sqlite_verdict.verdict.axioms).
At `3237c1496` both programs produced the same headerless file. That report
and its check counts apply to the old pin. The Foundation build requires a
separate inventory for each executable and a fresh review.

## What is proved, and how to check it

| Target | What a passing build means |
|---|---|
| `bazel build //db/sqlite:db_sqlite` | The crate's theorem: every function of `db_sqlite` is memory safe (Rust-dialect proof: it may still panic or loop), and every call of a foreign function meets that function's `requires`. No axiom, no `unproved` module, no `proved = False`, no hole in `proofs/`. |
| `bazel build //db/query:db_query` | The same for `db_query`, now including `backend`, `store` and `selfcheck` (the `unproved` exclusion is gone; see `db/query/PROOF-STATUS.md`). |
| `bazel build //db/sqlite/verdict:sqlite_verdict` | A conditional verdict for the minimal application in `db/sqlite/verdict/src/main.rs` (open, migrate, insert, read back), on exactly the 26 axioms below. |
| `bazel build //db/sqlite/check:check` | A conditional verdict on the same 26 axioms for the existing behavioural suite (conformance on both backends, the differential cases, the stress test, the migration and recovery checks, the lost-transaction checks). Run it with `bazel run //db/sqlite/check:check`. The saved report records `self-check: all passed (7540 checks)`. |

The targets need the SQLite amalgamation in `db/sqlite/vendor/`: run
`db/sqlite/scripts/fetch-sqlite.sh` (3.55.0, checked against the SHA3-256 that sqlite.org
publishes). Go by Bazel's exit status: an old executable stays in `bazel-bin` after a failed build.

The axiom list is `SQLITE_AXIOMS` in [`db/sqlite/axioms.bzl`](../db/sqlite/axioms.bzl): one path per
import, never `db_sqlite::ffi::*`, so a new import that a program reaches fails that program's
verdict ("no `--axiom` allows that") until someone adds it there and reviews it here. No entry has
a `.`, so none is a logical axiom, and no crate has an `axioms` attribute: the proofs use no axiom.

## How the foreign interface is shaped

All 26 imports are in [`db/sqlite/src/ffi.rt`](../db/sqlite/src/ffi.rt). It is a `.rt` file because
a `.rs` file cannot hold a contract. Rattle reads each contract as follows
(`rattle/compiler/backend/abi/ffi/README.md`, "Writing an axiom" and "What is proved";
`rattle/logic/foreign/README.md`; `rattle/docs/THREAT_MODEL_DETAILS.md`, "With foreign code"):

- An `unsafe` import can be called from proved code only if it has a `requires`, and each call
  then has a goal that the caller proves. A `safe` import with no `requires` is assumed safe at any
  arguments.
- **An axiom has to hold of every call that its `requires` allows**: at every argument value, in
  every run, on any threads at once, and also while libc's exit handlers run. Nothing restricts the
  arguments to the ones the program happens to pass.
- An import that takes a raw pointer and has no starred clause is assumed to **touch nothing
  there**. And a handle to a foreign value "owns nothing" in the model, so an axiom that takes a C
  pointer speaks of *any* address; only `extern "Rust"` types are protected.

The last two rules together mean that SQLite's own API cannot be declared truthfully: a
`sqlite3*` or `sqlite3_stmt*` is valid only while it is open, and only on one thread at a time,
and no clause can say so. (An earlier version of this branch declared the SQLite functions
directly with `requires { 0 < handle.address }`, and leaned on an informal "Assumption H" that
the handles were live and single-threaded. Review rejected that: those axioms were false as
printed, and the gap could be closed within this lane. It is closed now, as follows.)

1. **No SQLite pointer crosses into Rattle.** A connection or a statement is a **handle id**, a
   plain `u64`, issued by [`db/sqlite/c/cascabel_sqlite.c`](../db/sqlite/c/cascabel_sqlite.c). 0
   means none.
2. **The C side validates every id.** Each of its 25 functions looks the id up in a registry of
   live handles and, when it names no live handle of the right kind (never issued, already closed
   or finalized, a connection id given for a statement or the reverse, 0, or any other number),
   only returns an error (`SQLITE_MISUSE`, or 0 / `SQLITE_NULL` / 0.0 for the readers). Ids carry a
   per-slot generation, so a stale id stays refused after its slot is reused. (Until one slot has been
   freed 2^32 times: after that a stale id could name a newer handle in the same slot. That is still
   a live handle of the right kind, used under its own lock, so memory safety holds; it would only
   be the wrong statement.)
3. **The C side serializes.** Every call on a connection or on any statement prepared on it holds
   that connection's own mutex for the whole call, so SQLite's multi-thread rule (a connection and
   its statements on one thread at a time, `SQLITE_THREADSAFE=2` with `SQLITE_OPEN_NOMUTEX`) holds
   whatever Rattle code does. Open refuses a SQLite built with `SQLITE_THREADSAFE=0`.
4. **The C side checks column reads.** A column is read only when the statement's last step
   returned `SQLITE_ROW` (nothing reset it since) and `0 ≤ column < sqlite3_column_count`; SQLite
   calls anything else undefined.
5. **Lifetimes are reference counted.** A connection is closed (`sqlite3_close_v2`) only when its id
   is retired, every statement prepared on it is finalized, and no call is using it. So closing a
   connection with statements still live is safe (the close is deferred), and no call can find a
   handle freed under it.
6. **No import writes or reads Rattle memory through a raw pointer.** Out-parameters (a new id) are
   `&mut u64`. Bytes that SQLite reads are slices (`&[u8]` crosses as its address and length).
   Text and blobs that SQLite hands back are copied, at most `out.len()` bytes, into a `&mut [u8]`
   that Rattle owns; Rattle never follows a pointer that SQLite returns. `sqlite3_libversion` (a C
   string) is replaced by `sqlite3_libversion_number` (an `int`).
7. **The C side checks statement state where SQLite does not.** `sqlite3_clear_bindings` frees
   the bound values without checking whether the statement is running, while `OP_Variable` leaves
   the current row's registers pointing into them (`MEM_Static`), so on a running statement a
   later column read or step would read freed memory. `cascabel_sqlite_clear_bindings` therefore
   returns `SQLITE_MISUSE`, touching nothing, while the statement is on a row or
   `sqlite3_stmt_busy` (stepped, neither reset nor finished). The `sqlite3_bind_*` calls need no
   such check: SQLite's `vdbeUnbind` refuses them with `SQLITE_MISUSE` unless the statement is
   ready. A sweep of the other shim functions found no other SQLite call that changes a
   statement's state without checking it (`reset` clears the on-row flag first; `finalize`
   retires the id). This hole was found in review (round 2) with an AddressSanitizer
   proof of concept that used only valid ids and met every `requires`; `shim_test.c` now covers it.

So **each axiom holds at every argument value and on any threads at once**, given that
`cascabel_sqlite.c` and SQLite do what their code says. No assumption about how `db_sqlite` uses
its handles is needed, and none is made.

The `requires` clauses stay: each import that takes an id asks for a non-zero id (and a
non-negative column, and one of the two open-flag values), and `conn.rs` proves those goals at
every call by the checks it makes. They record `db_sqlite`'s own discipline. The C side checks
every one of them again, so each axiom would be true even without its `requires`; a `requires` only
narrows the calls an axiom speaks of, so keeping them cannot make one false.

The locking protocol, in the order the C code takes the locks (connection lock, then registry
lock, never the reverse; never two connection locks at once):

- *pin*: under the registry lock, look the id up and count a reference on its connection record, so
  that the record stays allocated while the call waits;
- take the connection's mutex;
- *recheck*: under the registry lock, look the id up again. Closing and finalizing happen only
  under the connection's mutex, so after this second look the handle stays live until the call ends;
- call SQLite; release the connection's mutex; *unpin*, which closes the connection if that was the
  last reference.

[`db/sqlite/scripts/shim-test.sh`](../db/sqlite/scripts/shim-test.sh) tests this adversarially,
against the vendored amalgamation built with the same defines as Bazel: forged ids (0, 1,
`u64::MAX`, random), stale and wrong-kind ids for every function, double finalize and double close,
column reads off a row and out of range (−7, 5, 10^6), bad open arguments, `clear_bindings` on a
running statement followed by column reads and steps (with a 5000-byte value, past lookaside), a close with live
statements, and eight threads hammering one connection's statements while they race to finalize
them and close it. It runs under AddressSanitizer + UndefinedBehaviorSanitizer with leak checking,
and again under ThreadSanitizer: 2004 checks pass in both, with no report. (Mutation check: with
the generation comparison removed from the registry lookup, the stale-id checks fail.) That is
testing, not proof: `cascabel_sqlite.c` is trusted code.

## The axioms

Every row's clause is copied from the verdict's printout. "SQLite" names the call the C function
makes, as documented in SQLite's C API (sqlite.org/c3ref, the comments in `sqlite3.h` 3.55.0). Every
`cascabel_sqlite_*` function that takes an id first does the lookup, locking and recheck above, and
returns the "not live" value in the last column when the id is not live.

| # | Import | Contract | What it does, and why the contract holds | Not live |
|---|---|---|---|---|
| 1 | `sqlite3_libversion_number` | `safe`, no clause | SQLite's own function: takes nothing, returns the constant `SQLITE_VERSION_NUMBER`. The only `safe` import, and it takes no pointer. | — |
| 2 | `cascabel_sqlite_open(path: &[u8], db: &mut u64, flags)` | `requires { (flags ≡ pos 32774) ⊎ (flags ≡ pos 32769) }` | Writes `*db = 0`; returns `SQLITE_MISUSE` unless `flags` is READWRITE\|CREATE\|NOMUTEX or READONLY\|NOMUTEX (checked in C too), `path` is non-empty, ends in NUL and has no other NUL, and SQLite has mutexes. Then `sqlite3_open_v2(path, &h, flags, NULL)`, which only reads a valid C string inside the slice. A non-null handle is registered (even on error, so its message can be read) and its id written to `*db`; out of memory gives `SQLITE_NOMEM` and closes it. Writes only `*db`. | — |
| 3 | `cascabel_sqlite_close(db: u64)` | `requires { 0 < db }` | Retires the id; `sqlite3_close_v2` runs when the last statement is finalized and no call is in progress (at once, in `db_sqlite`, which finalizes them all first). | `SQLITE_MISUSE` |
| 4 | `cascabel_sqlite_busy_timeout(db, millis)` | `requires { 0 < db }` | `sqlite3_busy_timeout`: any `int` (≤ 0 turns the handler off). | `SQLITE_MISUSE` |
| 5 | `cascabel_sqlite_extended_result_codes(db, on)` | `requires { 0 < db }` | `sqlite3_extended_result_codes`: any `int` flag. | `SQLITE_MISUSE` |
| 6 | `cascabel_sqlite_extended_errcode(db)` | `requires { 0 < db }` | `sqlite3_extended_errcode`. No `ensures`: the value is unspecified after a success. | `SQLITE_MISUSE` |
| 7 | `cascabel_sqlite_changes(db) -> i64` | `requires { 0 < db }` | `sqlite3_changes64`. No `ensures` (the caller maps a negative value to 0). | 0 |
| 8 | `cascabel_sqlite_last_insert_rowid(db) -> i64` | `requires { 0 < db }` | `sqlite3_last_insert_rowid`; any `i64`. | 0 |
| 9 | `cascabel_sqlite_errmsg(db, out: &mut [u8]) -> usize` | `requires { 0 < db }`, `ensures { result ≤ length out.old }` | Copies `sqlite3_errmsg(db)` up to its NUL or `out`'s length; returns the count, at most that length by the loop condition. SQLite's string is used only inside the call, under the lock. | 0 |
| 10 | `cascabel_sqlite_prepare(db, sql: &[u8], stmt: &mut u64)` | `requires { 0 < db }` | Writes `*stmt = 0`; `SQLITE_TOOBIG` above `INT_MAX` bytes; else `sqlite3_prepare_v2(h, sql, (int)len, &s, NULL)`, which reads at most `len` bytes and keeps its own copy; `pzTail` is NULL. A non-null statement is registered and its id written to `*stmt` (out of memory: finalized, `SQLITE_NOMEM`). | `SQLITE_MISUSE` |
| 11 | `cascabel_sqlite_finalize(stmt)` | `requires { 0 < stmt }` | Retires the id and calls `sqlite3_finalize`. A second finalize of the same id is refused. | `SQLITE_MISUSE` |
| 12 | `cascabel_sqlite_step(stmt)` | `requires { 0 < stmt }` | `sqlite3_step`; records whether the statement is now on a row. | `SQLITE_MISUSE` |
| 13 | `cascabel_sqlite_reset(stmt)` | `requires { 0 < stmt }` | `sqlite3_reset`; the statement is no longer on a row. Resetting twice is allowed. | `SQLITE_MISUSE` |
| 14 | `cascabel_sqlite_clear_bindings(stmt)` | `requires { 0 < stmt }` | `sqlite3_clear_bindings`, but only when the statement is stopped: on a row or `sqlite3_stmt_busy` it returns `SQLITE_MISUSE` and touches nothing (see point 7 above; `conn.rs` always resets first). | `SQLITE_MISUSE` |
| 15 | `cascabel_sqlite_bind_null(stmt, index)` | `requires { 0 < stmt }` | `sqlite3_bind_null`; an index out of range returns `SQLITE_RANGE` (documented), so no clause on `index`. | `SQLITE_MISUSE` |
| 16 | `cascabel_sqlite_bind_int64(stmt, index, value)` | `requires { 0 < stmt }` | `sqlite3_bind_int64`, as #15. | `SQLITE_MISUSE` |
| 17 | `cascabel_sqlite_bind_double(stmt, index, value)` | `requires { 0 < stmt }` | `sqlite3_bind_double`, as #15. | `SQLITE_MISUSE` |
| 18 | `cascabel_sqlite_bind_text(stmt, index, text: &[u8])` | `requires { 0 < stmt }` | `sqlite3_bind_text64(s, index, text, len, SQLITE_TRANSIENT, SQLITE_UTF8)`: SQLite copies the bytes before returning and calls no destructor. A NULL address (C may get one for an empty slice) binds empty text, never NULL. Only reads `text`. Over `SQLITE_LIMIT_LENGTH`: `SQLITE_TOOBIG`; `conn.rs` also refuses lengths over 2^31 − 1, as before. | `SQLITE_MISUSE` |
| 19 | `cascabel_sqlite_bind_blob(stmt, index, data: &[u8])` | `requires { 0 < stmt }` | `sqlite3_bind_blob64(…, SQLITE_TRANSIENT)`, as #18. | `SQLITE_MISUSE` |
| 20 | `cascabel_sqlite_column_count(stmt)` | `requires { 0 < stmt }`, `ensures { pos 0 ≤ℤ result }` | `sqlite3_column_count`, clamped at 0 in C (it is a `u16` field in the source anyway). | 0 |
| 21 | `cascabel_sqlite_column_type(stmt, column)` | `requires { (0 < stmt) × (pos 0 ≤ℤ column) }` | `sqlite3_column_type`, only when the column is readable (rule 4); else `SQLITE_NULL`. | `SQLITE_NULL` |
| 22 | `cascabel_sqlite_column_int64(stmt, column) -> i64` | same | `sqlite3_column_int64` when readable, else 0. | 0 |
| 23 | `cascabel_sqlite_column_double(stmt, column) -> f64` | same | `sqlite3_column_double` when readable, else 0.0. | 0.0 |
| 24 | `cascabel_sqlite_column_bytes(stmt, column)` | same, and `ensures { pos 0 ≤ℤ result }` | `sqlite3_column_bytes` when readable, clamped at 0 in C, else 0. `conn.rs` calls it only for TEXT or BLOB, so for TEXT it converts nothing (the database encoding is UTF-8). | 0 |
| 25 | `cascabel_sqlite_column_text(stmt, column, out: &mut [u8]) -> usize` | same, and `ensures { result ≤ length out.old }` | When readable: `sqlite3_column_text`, then `sqlite3_column_bytes` (the documented order), then copies `min(bytes, out.len())`, all under the lock; returns that count. | 0 |
| 26 | `cascabel_sqlite_column_blob(stmt, column, out: &mut [u8]) -> usize` | same | As #25, with `sqlite3_column_blob`. | 0 |

`conn.rs` sizes `out` from `cascabel_sqlite_column_bytes` and turns a short copy into an error, so a
value is never silently truncated or padded. Error messages are kept up to 64 KiB, as the old
C-string copy did.

### Who relies on each axiom, and how its `requires` is discharged

Every call is in `db/sqlite/src/conn.rs`; no other file calls an import (`mod ffi` is private to
`db_sqlite`). Each goal is proved by the default tactic from a check that `conn.rs` makes just before
the call (a function boundary in a `.rs` file carries no fact): `db == 0` or `stmt == 0` returns
`Misuse`, and `column < 0` returns `Misuse`. Those checks never fire. The open flags are the
constants `OPEN_READ_WRITE` / `OPEN_READ_ONLY`. `read_row`'s `0 ≤ i` is the loop invariant in
`db/sqlite/proofs/Invariants.antt`.

| Import | Called from (`conn.rs`) |
|---|---|
| `sqlite3_libversion_number` | `sqlite_version` |
| `cascabel_sqlite_open` | `SqliteConn::open` |
| `cascabel_sqlite_close` | `SqliteConn::open` (failed open with an id); `Drop for SqliteConn` (after `cache.clear()`) |
| `cascabel_sqlite_busy_timeout`, `_extended_result_codes` | `SqliteConn::open` |
| `cascabel_sqlite_extended_errcode` | `last_error` |
| `cascabel_sqlite_changes`, `_last_insert_rowid` | `Connection::execute` |
| `cascabel_sqlite_errmsg` | `error_message` (used by `open` and `last_error`) |
| `cascabel_sqlite_prepare` | `SqliteConn::prepare` |
| `cascabel_sqlite_finalize` | `finalize` (cache eviction, `cache.clear`, `run`, the prepare error path) |
| `cascabel_sqlite_step` | `step_all` |
| `cascabel_sqlite_reset` | `run`, `step_all` (error path) |
| `cascabel_sqlite_clear_bindings` | `run` |
| `cascabel_sqlite_bind_*` | `bind` |
| `cascabel_sqlite_column_count`, `_type`, `_int64`, `_double` | `read_row` |
| `cascabel_sqlite_column_bytes`, `_text`, `_blob` | `column_copy` |

Removing a check makes `bazel build //db/sqlite:db_sqlite` fail on the matching goal. Checked
again after the change to handle ids: without the zero check in `last_error`, the build fails with
`conn-impl-SqliteConn-last_error has goals that its tactic doesn't prove`, goal
`cascabel_sqlite_extended_errcode-code-requires : ⟦0 < db⟧`.

`conn.rs` still uses its handles correctly (each statement finalized exactly once, the connection
closed once after its statements, columns read only after `SQLITE_ROW`, `Connection` methods on
`&mut self`), and the behavioural suite exercises all of it. But no axiom depends on that any more:
a bug there would give a wrong result or an error, not a false axiom. `SqliteConn` is now `Send` and
`Sync` by its fields (one connection id, a cache of statement ids, and plain data); the old `unsafe impl Send` is gone.

### What every import assumes by being declared

Rattle adds these to every axiom; the verdict's footer says "Each also says that what it gives is
valid at its type, and that it doesn't exit unless it is unconfined", and these programs are
unconfined:

- **What it gives is valid at its type.** Every result is an integer, a float or a `usize`, and the
  out-parameters are `u64` written through a `&mut`; every bit pattern is valid for all of them.
- **It doesn't exit unless it is unconfined.** The programs are unconfined, so this promises
  nothing more; we believe it anyway: SQLite calls no `exit`, and its `abort` calls are only behind
  `SQLITE_THREAD_MISUSE_ABORT` or debug-only code, neither of which these builds set. An allocation
  failure returns `SQLITE_NOMEM`, in SQLite and in `cascabel_sqlite.c`.
- **It does not unwind, change the float mode, or use more stack than `foreign_stack`.** SQLite and
  the shim are C. Both verdict targets set `foreign_stack = 1048576` (1 MiB), as the unproved
  scripts do; Rattle's default of 100 KiB is not enough room to be confident for SQLite's parser.
- **It holds on any threads at once.** No contract mentions state that SQLite keeps (no `ensures` on
  an error code or message), and every piece of shared state in the shim (the registry, the
  reference counts, each connection) is guarded by a mutex.

The verdict marks most contracts with "A clause can assume more than it reads". Here the only
clauses are comparisons of scalar arguments and `result ≤ length out.old`, which reads nothing
behind a pointer.

## The trusted computing boundary

Five things are kept apart throughout, here and in the production evidence
(`tools/evidence/production.py`, [production-evidence.md](production-evidence.md)):

| What | Status |
|---|---|
| Rattle code: `db_query`, `db_sqlite`, the verdict programs | Proved (in Rust-dialect files: memory safety and the foreign `requires`, not behaviour) |
| The 26 foreign assumptions (`ffi.rt`, `axioms.bzl`) | Assumed; the verdicts are conditional on them |
| The C shim `c/cascabel_sqlite.c` | Trusted and tested, not proved; 25 assumptions are about it |
| SQLite, pinned amalgamation 3.55.0 in `vendor/` | Trusted; the only SQLite a verdict links |
| SQLite, system shared library | Trusted, and a different library; linked only by `--unproved` scripts, the rustc proxy and the production fixture, none of which has a verdict |

A verdict belongs to one executable. It does not carry over to another program that links the
same crate, nor to the same sources linked with the system library.

Nothing in the list below is covered by any proof.

1. **The 26 contracts above.**
2. **SQLite itself**: the amalgamation 3.55.0 (Bazel; compiled into the image, which is a
   dynamically linked PIE against libc) built with
   `SQLITE_THREADSAFE=2 SQLITE_DQS=0 SQLITE_OMIT_SHARED_CACHE SQLITE_OMIT_LOAD_EXTENSION
   SQLITE_DEFAULT_FOREIGN_KEYS=1`. That includes its memory safety on every database file it
   opens (a corrupt or hostile file must give an error, not memory corruption) **and on every
   SQL text it is given**: the `prepare` and `step` assumptions hold for any byte string, not
   only the SQL that `db_query` renders, so they also cover `ATTACH`, `VACUUM INTO`, `PRAGMA
   writable_schema` and the like. `db_query` passes caller data only as bound parameters, but
   that is a property of the proved caller, not something the assumption may rely on. No SQLite
   hardening option (`SQLITE_DBCONFIG_DEFENSIVE`, `trusted_schema=OFF`, limits) is applied. Also
   trusted: its WAL,
   crash-recovery and locking behaviour, and its own file system calls, which are not in Rattle's
   trace. SQLite allocates with libc's `malloc`; Rattle's allocator is its own (`library/heap`), so we
   assume the two never hand out the same memory and SQLite's writes to its own memory are
   outside Rattle's model.
   The vendored `sqlite3.c` and `sqlite3.h` are git-ignored and trusted *as fetched*:
   `fetch-sqlite.sh` checks the release's published SHA3-256 when it downloads, and nothing
   re-checks them at build time. `VERDICT.txt` records the SHA3-256 of both files, so
   `verdict-report.sh --check` fails if either was edited after the report was written.
3. **`db/sqlite/c/cascabel_sqlite.c`** (about 430 lines of code, about 390 in the Bazel build, which compiles out the fallback prototypes), on which 25 of the 26 axioms rest:
   its registry, its locking protocol, its reference counts, its checks of open arguments, of
   column reads and of the statement state for `clear_bindings`, and its copies. Tested adversarially by `scripts/shim-test.sh` under ASan, UBSan
   and TSan (see above), not proved. `VERDICT.txt` records its SHA3-256, so
   `verdict-report.sh --check` fails if it changes after the report was written. Compiled against the amalgamation's `sqlite3.h` in Bazel and
   the amalgamation build, so the C compiler checks its calls into SQLite. The system-library builds
   (unproved scripts and the rustc proxy) use the prototypes declared in the file, copied from
   `sqlite3.h` 3.55.0. It uses POSIX threads (`pthread_mutex_*`) from libc.
4. **The C compiler and the linkers.** Bazel's auto-configured host C toolchain compiles
   `sqlite3.c` and `cascabel_sqlite.c` (`rules_cc`, no hermetic toolchain is registered; on this
   host GCC 13.3.0 and GNU ld 2.42, Ubuntu 24.04). `//db/sqlite:sqlite3_c` passes only `-D` and `-I`
   copts, so the Bazel C objects are built with `rules_cc`'s default compilation-mode flags; the
   unproved scripts use `-O2`, so the C code they test is compiled differently from the verified one. The verified executables are dynamically linked
   x86-64 PIEs that load `libc.so.6`, `libgcc_s.so.1` and `ld-linux-x86-64.so.2` (from `ldd`), so
   the system loader and those shared objects are trusted too. SQLite itself is linked in
   statically from the amalgamation; no `libsqlite3.so` is loaded.
5. **The ABI correspondence** between each declaration in `ffi.rt` and the C definition. Neither
   Rattle nor the linker checks it. `scripts/abi-check.sh` does, for the C types: it writes a C
   prototype for each of the 26 imports from the table below and compiles them with
   `cascabel_sqlite.c` and the vendored `sqlite3.h`, with and without `CASCABEL_SQLITE_HEADER`
   (so the SQLite prototypes copied into the file for system-library builds are checked against
   the header as well). What stays trusted is the table itself, that is, how Rattle passes each
   type: `&[u8]` and `&mut [u8]` as `(const uint8_t *, size_t)` / `(uint8_t *, size_t)`,
   `&mut u64` as `uint64_t *`, `u64` as `uint64_t`, `c_int` as `int`, `i64` as `int64_t`, `f64` as
   `double`, `usize` as `size_t` (the copies' results). x86-64 System V only. (The old `isize` −1
   standing in for the destructor pointer `SQLITE_TRANSIENT` is gone: the shim passes it.) The
   rustc proxy compiles the same `extern "C"` block with rustc, which warns that a slice is not
   FFI-safe (`improper_ctypes`); it relies on rustc lowering `&[u8]` to a (pointer, length) pair of
   scalars, as Rattle does. That affects only the unproved proxy cross-check.
   Two further conditions come from Rattle's threat model for foreign code
   (`rattle/docs/THREAT_MODEL_DETAILS.md`). Each assumption must hold on any threads at once and
   while libc's exit handlers run, which the shim's locking is there for. Each must also hold
   after proved code has closed a file descriptor that foreign code holds: SQLite keeps the
   database, WAL and journal descriptors open, so if one were closed and its number reused,
   SQLite would read or write another file. Memory safety then again rests on SQLite's handling
   of a foreign or corrupt file; the data in that file is not protected by anything here.
6. **Handle ids wrap.** An id is a slot and a 32-bit generation. A stale id stays refused until
   its slot has been freed 2^32 times; after that it can name a newer live handle of the same
   kind in that slot. That is still a live handle used under its own lock, so the assumptions
   hold, but it would be the wrong statement or connection.
7. **Rattle's own trusted base for a verdict with foreign code**: the backend beside real
   foreign code, the adapters and shims, the hosted runtime, the second link, the image table and
   join, the system linker, libc, Rust's std (the image is linked with Rust's toolchain), the loader
   and every shared object if the image is dynamic, and the logic's meaning of a contract.
   See `rattle/docs/THREAT_MODEL_DETAILS.md`, "With foreign code".
8. **What the verdict covers is the program's MIR.** `db_sqlite` is in Rattle's Rust dialect, so
   its proof is memory safety and the foreign `requires`; it does not prove that the backend is
   functionally correct, that it terminates, or that it never panics. Conformance, migration and
   recovery behaviour remain **tested**, by `//db/sqlite/check:check` (7540 checks, all passing,
   in the conditionally verified executable).

## What the conditional verdict claims, and what it does not

It claims, for `sqlite_verdict` and for `check`: **if** each of the 26 contracts printed in
`VERDICT.txt` holds at every call (which, by the design above, rests on `cascabel_sqlite.c` and
SQLite doing what their code says, and on nothing about how the program uses its handles), **then** the program's MIR keeps `main`'s contract, which for these unconfined programs is
memory safety of all Rattle code the program reaches: `db_sqlite`, `db_query`, `db_schema`, the
standard library and `main`. (`db/schema/BUILD.bazel` keeps its older `unproved = ["selfcheck"]`,
which predates this lane; a program that needed an unproved module would get no verdict, so neither
program reaches `db_schema::selfcheck`.) Every foreign call in that code meets its import's `requires`, and the program's proofs use
no logical axiom.

It does not claim:

- that SQLite, `cascabel_sqlite.c`, libc, the linker or anything else in the TCB list above is
  correct, or that the executable matches its MIR ("No theorem covers the executable");
- that any of the 26 contracts is true: each is an assumption, reviewed in this document, never
  checked by Rattle;
- that SQL results are correct, that the backend agrees with `MemBackend`, that migrations are
  safe or that recovery after a crash works. These are the behaviours the self-check **tests**
  (7540 checks), not proves;
- that the program never panics or always terminates (Rust-dialect proofs are memory safety only);
- anything about a program whose verdict lists other axioms, or `db_sqlite::ffi::*`, or that
  links SQLite some other way (the hand-written unproved scripts get no verdict at all).

## Reproducing

From the Cascabel root, set up the [build environment](building.md#environment).
Check that the Rattle override in `.bazelrc.user` uses the absolute path in
`$RATTLE_CHECKOUT`. Start with `--check` to leave the reviewed files untouched.

```sh
db/sqlite/scripts/fetch-sqlite.sh &&
  db/sqlite/scripts/verdict-report.sh --check &&
  db/sqlite/scripts/shim-test.sh &&                  # the C shim under ASan+UBSan and TSan
  db/sqlite/scripts/abi-check.sh                     # C types of the 26 declarations
```

`verdict-report.sh` builds the four targets above and stops if Bazel fails.
It follows `external/rattle+` under Bazel's output base and requires a clean
Rattle checkout at the `MODULE.bazel` pin with an executable `build/rattle`.
It does not check the compiler's hash.
Before running either program, it checks the first line of each generated
`.verdict.axioms` file against the corresponding executable. Rattle Foundation
writes `executable: N bytes, hash H`, where `N` is the executable's byte count.
`H` joins two 64-bit hashes, each written as 16 lowercase hexadecimal digits.
The first is FNV-1a. The second uses a different starting value and multiplier.
The [checker](../tools/evidence/verdict.py) recomputes both from the executable.
This non-cryptographic check can catch a file mix-up. It does not authenticate
either file.

The remaining bytes must match across the two files, including the conditional
heading, signatures, clauses and footer. Each path in `SQLITE_AXIOMS` must
appear exactly once. Wildcards and logical axioms are refused.

The script runs the minimal application twice on one fresh database and the
self-check on separate files. The report includes both inventories verbatim
along with the Rattle pin, SQLite version, compile
defines, commands and results. `--check` compares all three files byte for
byte against their copies under `db/sqlite/`.

| File | Contents |
|---|---|
| `verdict/sqlite_verdict.verdict.axioms` | Minimal application's header and assumptions |
| `check/check.verdict.axioms` | Self-check's header and assumptions |
| `VERDICT.txt` | Report for both programs |

A missing or stale file fails the check. This includes the transition from
the saved headerless inventory. Even with unchanged assumptions, a different
executable can change the header. **Running without `--check` writes all three
files.** To prepare a candidate safely, use a separate checkout. Review both
headers and both sets of clauses before adopting any change.

## How the production evidence uses this

`tools/evidence/production.py` requires the imports in `src/ffi.rt`, the reviewed
list in `axioms.bzl` and both verdicts to name the same 26 assumptions. It
compares the SHA-256 of **each complete generated file, including its header**,
with the SHA-256 of that program's reviewed copy. Only the comparison between
programs omits the headers. The [production inventory](production-evidence.md#assurance-boundary)
records these digests and those of `ffi.rt`, `axioms.bzl` and the C shim.
Even `--candidate` requires both reviewed files for Foundation.

The production fixture itself (`examples/production_evidence/sqlite.rs`, built by
`tools/evidence/build-sqlite-fixture.sh`) is still linked `--unproved` from the C shim and the
system SQLite library. It keeps the label "tested only, no binary verdict" and takes no verdict
from the two executables above. To give it one:

1. Make it a `rattle_binary` like `db/sqlite/verdict/BUILD.bazel`:
   `load("//db/sqlite:axioms.bzl", "SQLITE_AXIOMS")`, `axioms = SQLITE_AXIOMS` (plus a path for
   any other crate of its own that adds foreign code, reviewed the same way),
   `cc_deps = ["//db/sqlite:sqlite3_c"]`, `foreign_stack = 1048576`, and the default
   `proved = True`. Never `axioms = ["db_sqlite::ffi::*"]`: a pattern would let a future import in
   without review, and production.py refuses one.
2. Have the harness run that exact Bazel output, pinned by digest as the web
   binary is. Add the target to `VERDICTS` in production.py and check its
   complete inventory against its own reviewed file.

## What did not change

These notes describe the original SQLite work at Rattle `3237c1496`.
The Foundation pin changes the upstream standard library exclusions.

- No contract in `db_schema` or `db_query` was weakened, and `db/query/CONTRACTS.lock` changed only
  its trust line (the removed `unproved` modules). No proof exclusion was added anywhere.
- One error path is new, and deliberate: when SQLite cannot give a TEXT or BLOB column's bytes
  (out of memory) or gives fewer than `sqlite3_column_bytes` said, the read returns
  `DbError::Io("a column's value could not be read")`. Before, a NULL pointer from
  `sqlite3_column_text`/`_blob` silently read as empty text or an empty blob. A zero-length value
  is unaffected (0 bytes said, 0 copied).
- The behavioural suite runs unchanged and passes everywhere it ran: 7257 checks under the Bazel
  verdict, the Rattle unproved builds against the system library and the amalgamation, and the
  rustc proxy (the same count as before this change); 6811 with MemBackend only.

### Final run record (2026-12-19, this branch's tip, rebased on `origin/main` ef7cb39, after review round 2)

`R=$RATTLE_CHECKOUT/build/rattle`, `C=$RATTLE_CHECKOUT/..`; output under
`$CASCABEL_SCRATCH/sqlite-ffi/fix2`. Every command exited 0.
The WAL backup and restore regression came later and added 18 checks, and the lost-transaction
checks 265, so the same commands now report 7540 where this record says 7257.

| Suite | Command (from `db/sqlite`, `db/query` or `db`) | Result |
|---|---|---|
| Crate theorems and both verdicts | `bazel build //db/query:db_query //db/query:db_query.tests //db/query/check:check //db/sqlite:db_sqlite //db/sqlite:db_sqlite.tests //db/sqlite/verdict:sqlite_verdict //db/sqlite/check:check` | Build completed successfully |
| Verdict report | `db/sqlite/scripts/verdict-report.sh --check` | current; 26 foreign assumptions; `self-check: all passed (7257 checks)` in the verified executable |
| db_query self-check (proved) | `bazel run //db/query/check:check` | `self-check: all passed (240 checks)` |
| C side, adversarial | `scripts/shim-test.sh OUT` | `shim_test: all passed (2004 checks)` under ASan + UBSan and under TSan |
| Conformance, differential, stress, migration and recovery (Rattle, system SQLite 3.45.1) | `SQLITE=system scripts/build-ffi.sh $R $C OUT` | `self-check: all passed (7257 checks)` |
| Same, amalgamation 3.55.0 | `SQLITE_AMALGAMATION=vendor/sqlite3.c scripts/build-ffi.sh $R $C OUT` | 7257 passed |
| Same, `-O3` objects | `MODE=o3 SQLITE=system scripts/build-ffi.sh $R $C OUT` | 7257 passed |
| Same, rustc proxy | `scripts/rustc-check.sh OUT` | 7257 passed |
| MemBackend only | `scripts/build-unproved.sh $R $C OUT` | 6811 passed |
| db_query (Rattle, unproved) | `db/query/scripts/build-unproved.sh $R $C OUT` | 240 passed |
| db_query (rustc proxy) | `db/query/scripts/rustc-check.sh OUT` | 240 passed |
| Workspace rustc suite (outside this lane, unchanged) | `NO_ANTT=1 db/check-with-rustc.sh OUT` | all steps passed (db_schema 266, db_query 240, db_sqlite 7257, db_runtime 110, integration 13, notes mem 22 / sqlite 22) |
| Runtime integration (outside this lane, unchanged) | `db/runtime/scripts/integration-mem.sh OUT` | 13 passed |
| Contract lock | `python3 -B tools/contracts/lock.py db/query --check` | contracts unchanged (139 items) |
| No weakening | `tools/contracts/diff.py origin/main --worktree db/query db/schema db/sqlite --exit-code` | exit 0 |

### Historical SQLite integration checks (before the CSS and MFA packages)

See [project status](status.md) for the complete release count.

Run in this worktree with `TMPDIR=$CASCABEL_SCRATCH/sqlite-ffi/verify`, after the link
scripts, the production evidence and the candidate baselines were changed. Every command exited 0.

| Command | Result |
|---|---|
| `SCRATCH=$TMPDIR/verdict bash db/sqlite/scripts/verdict-report.sh --check` | current; 26 foreign assumptions |
| `bash db/sqlite/scripts/shim-test.sh "$TMPDIR/shim"` | 2004 checks under ASan + UBSan and under TSan |
| `bash db/sqlite/scripts/abi-check.sh "$TMPDIR/abi"` | 26 declarations compatible, header and fallback prototypes |
| `python3 -B tools/contracts/lock.py db/query --check` | contracts unchanged (139 items) |
| `bazel run //db/query/check:check` | 240 checks passed |
| `OUT=$TMPDIR/scope PLANTED=1 bash scope/check-with-rattle.sh` | 107 scoped and 20 conformance checks, 0 failed; 7 planted bugs refused |
| `python3 -B -m unittest discover -s tools/evidence` | 35 tests, OK |
| `bash tools/evidence/check-release.sh` | all five release roots and the application match |
| `python3 -B tools/evidence/production.py --port 39264` | passed, all ten checks |
| `OUT=$TMPDIR/root TLS_PORT=39271 ./check-with-rattle.sh` | `rattle check: all passed` |
| `./verify.sh` | 97 of 109 crates proved; `//db/query:db_query`, `//db/sqlite:db_sqlite`, `//db/sqlite/check:check` and `//db/sqlite/verdict:sqlite_verdict` proved, the last two on the 26 assumptions. This branch touches none of the 12 others (`client/js` and three blocked by it, `crypto/fernet`, `db/schema/check`, two contract-tool fixtures, four built unproved by default); they were not compared with a run on `origin/main`. |
| The other patched link scripts, each alone: `accounts`, `jobs`, `lists`, `link/commands`, `scope/command`, `examples/board/build-sqlite.sh`, `examples/todo/build-sqlite.sh`, `db/build.sh sqlite --run` (system and amalgamation) | all passed |

## Integration notes

- **Every Rattle-route image that links `db_sqlite` with the `sqlite` feature must contain
  `db/sqlite/c/cascabel_sqlite.c`.** Bazel targets get it through `//db/sqlite:sqlite3_c`, and the
  rustc proxy bundles it into `libdb_sqlite.rlib` (`scripts/proxy-build.sh`). The hand-written
  scripts name it on their `cc` line (it needs no header): 14 link commands in `db/build.sh`,
  `scope/check-with-rattle.sh` (four images, including `tenant_jobs` and the planted
  `scoped.image`), `scope/command/check-with-rattle.sh`, `accounts/check-with-rattle.sh`,
  `lists/check-with-rattle.sh`, `jobs/check-with-rattle.sh`, `link/commands/check-with-rattle.sh`,
  `examples/board/build-sqlite.sh`, `examples/todo/build-sqlite.sh` and
  `tools/evidence/build-sqlite-fixture.sh`. A new script that links `db_sqlite` needs the same.
- A verdict that links `db_sqlite` uses `SQLITE_AXIOMS` from `//db/sqlite:axioms.bzl`, never
  `db_sqlite::ffi::*`, so that a new import has to be reviewed before a verdict accepts it.
- `tools/contracts/diff.py` does not show extern-block clauses in `.rt` files.
  Review changes to those clauses in both [verdict inventories](#reproducing).

## Rattle notes

No upstream Rattle change is needed for this verdict.

- **Protected handles exist, but only for `extern "Rust"` types.** An earlier version of this page
  said a protected C handle needed a Rattle feature. That was wrong as a blocker: an opaque
  `extern "Rust"` type (as `tls/ffi` uses) is protected today, and validated ids (this design) need
  no protection at all. A protected C handle type would still be a convenience, since it would let
  the type system, rather than trusted C, keep handles live.
- **A foreign pointer cannot be followed without a proof by hand.** Reading SQLite's returned text
  in proved code needs `ensures*`/`requires*` and separation-logic proofs, which a `.rs` caller
  cannot hold, so the copy is done in trusted C.
- **A `.rs` file cannot hold a contract**, so the declarations are in a `.rt` file, and the rustc
  proxy warns that a slice in an `extern` block is not FFI-safe.
