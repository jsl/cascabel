//! What a statement error does to the caller's transaction, on real SQLite files.
//!
//! After some errors SQLite may have rolled the whole transaction back by itself and be in autocommit
//! mode. Then no later statement of that work may be stored, and commit must be an error. After
//! every other error the transaction goes on, without the effects of the statement that failed. The
//! error of a file that cannot grow is made by a process limit in jobs/worker/tests/full_disk.rs,
//! through the pool; here it is SQLite's own limit, `PRAGMA max_page_count`.

use db_query::{describe, ConstraintKind, Connection, DbError, Filter, OpenMode, Statement, TxMode};
use db_schema::example::{self, TAG};
use db_schema::{Schema, Value};

use crate::conformance::{create_all, Checks};
use crate::conn::{may_end_transaction, says_open, SqliteConn};
use crate::selfcheck::ScratchFile;

fn tag(name: &str) -> Statement {
    Statement::Insert { entity: TAG, values: vec![Value::Text(name.to_string())] }
}

fn tags(conn: &mut SqliteConn, s: &Schema) -> Result<i64, DbError> {
    let rows = conn.query(s, &Statement::Count { entity: TAG, filter: Filter::All })?;
    match rows.first().and_then(|r| r.first()) {
        Some(Value::Int(n)) => Ok(*n),
        _ => Err(DbError::Corrupt("count is not one integer".to_string())),
    }
}

fn show<T>(r: &Result<T, DbError>) -> String {
    match r {
        Ok(_) => "ok".to_string(),
        Err(e) => describe(e),
    }
}

/// The answer to everything that comes after the transaction was lost.
fn refused<T>(r: &Result<T, DbError>) -> bool {
    matches!(r, Err(DbError::Io(m)) if m == "the transaction had failed and was rolled back")
}

/// The ways a statement ends the transaction here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// SQLITE_FULL: SQLite documents that it may roll back.
    Full,
    /// A trigger of another program says ROLLBACK, and the error looks like a constraint.
    Trigger,
    /// The same from a statement, under a code that is `Io` here (SQLITE_CONSTRAINT_ROWID).
    OrRollback,
}

fn fail(conn: &mut SqliteConn, s: &Schema, cause: Cause) -> Result<(), DbError> {
    match cause {
        Cause::Full => conn.execute(s, &Statement::MetaPut { body: "x".repeat(400_000) }).map(|_| ()),
        Cause::Trigger => conn.execute(s, &tag("stop")).map(|_| ()),
        Cause::OrRollback => conn.raw_execute("INSERT OR ROLLBACK INTO \"pair\" (rowid, \"x\") VALUES (7, x'01'), (7, x'02')", &[]),
    }
}

fn as_expected(r: &Result<(), DbError>, cause: Cause) -> bool {
    match (r, cause) {
        (Err(DbError::Io(m)), Cause::Full) => m.contains("full"),
        (Err(DbError::Constraint { kind, .. }), Cause::Trigger) => *kind == ConstraintKind::ForeignKey,
        (Err(DbError::Io(m)), Cause::OrRollback) => m.contains("rowid"),
        _ => false,
    }
}

/// Statements that fail and end only themselves: name, SQL, and a part of the error's text. Those
/// that write do so for a good row first, and fail at the second. SQLite undoes the first with its
/// statement journal, which it keeps here because of a function call or a constraint (README).
const ONLY_ITSELF: [(&str, &str, &str); 7] = [
    ("no table", "SELECT * FROM \"missing\"", "no such table"),
    // SQLITE_LOCKED, which is `Busy` here as SQLITE_BUSY is.
    ("locked", "PRAGMA wal_checkpoint", "busy"),
    // SQLITE_TOOBIG for one value, and for a row whose values are each short enough.
    ("big value", "INSERT INTO \"pair\" VALUES (x'01', x'01'), (zeroblob(1000000001), x'02'), (x'03', x'03')", "too big"),
    ("big row", "INSERT INTO \"pair\" VALUES (x'01', x'01'), (zeroblob(600000000), zeroblob(600000000)), (x'03', x'03')", "too big"),
    ("overflow", "INSERT INTO \"pair\" SELECT CAST(abs(\"n\") AS BLOB), NULL FROM (SELECT 1 AS \"n\" UNION ALL SELECT -9223372036854775807 - 1)", "integer overflow"),
    // SQLITE_CONSTRAINT_ROWID, which has no `Constraint{..}`.
    ("rowid", "INSERT INTO \"pair\" (rowid, \"x\") VALUES (7, x'01'), (7, x'02')", "rowid"),
    ("big row in an update", "UPDATE \"pair\" SET \"x\" = zeroblob(600000000 * (rowid - 1)), \"y\" = zeroblob(600000000 * (rowid - 1))", "too big"),
];

/// The rows of "pair", and how many still hold what `kept_checks` put there.
fn pairs(conn: &mut SqliteConn) -> String {
    match conn.raw_query("SELECT count(*), coalesce(sum(\"x\" = x'aa' AND \"y\" = x'bb'), 0) FROM \"pair\"", &[]) {
        Ok(rows) => match rows.first().map(|r| r.as_slice()) {
            Some([Value::Int(all), Value::Int(same)]) => format!("{} rows, {} unchanged", all, same),
            _ => "not two integers".to_string(),
        },
        Err(e) => describe(&e),
    }
}

/// A database with the example's tables, and a second connection to look at it.
fn fresh(c: &mut Checks, file: &ScratchFile, s: &Schema) -> Option<(SqliteConn, SqliteConn)> {
    let opened = SqliteConn::open_path(&file.path, OpenMode::ReadWrite)
        .and_then(|a| SqliteConn::open_path(&file.path, OpenMode::ReadWrite).map(|b| (a, b)));
    let (mut a, b) = match opened {
        Ok(pair) => pair,
        Err(e) => {
            c.fail(format!("lost: open: {}", describe(&e)));
            return None;
        }
    };
    let made = create_all(&mut a, s)
        .and_then(|_| {
            a.raw_execute(
                "CREATE TRIGGER \"foreign_rollback\" BEFORE INSERT ON \"tag\" WHEN NEW.\"name\" = 'stop' \
                 BEGIN SELECT RAISE(ROLLBACK, 'stopped by a trigger'); END",
                &[],
            )
        })
        .and_then(|_| a.raw_execute("CREATE TABLE \"pair\" (\"x\" BLOB, \"y\" BLOB) STRICT", &[]))
        // 400 kB do not fit in 60 pages, and the tables do.
        .and_then(|_| a.raw_execute("PRAGMA max_page_count=60", &[]));
    c.ok(made.is_ok(), &format!("lost: tables: {}", show(&made)));
    Some((a, b))
}

fn lost_checks(c: &mut Checks, cause: Cause, name: &str, commit: bool) {
    let s = example::schema();
    let file = match ScratchFile::new("lost") {
        Ok(f) => f,
        Err(e) => return c.fail(e),
    };
    let (mut a, mut b) = match fresh(c, &file, &s) {
        Some(pair) => pair,
        None => return,
    };
    let what = format!("lost[{}, {}]", name, if commit { "commit" } else { "rollback" });
    c.ok(a.begin(TxMode::Write).is_ok() && a.execute(&s, &tag("before")).is_ok(), &format!("{}: a row before the error", what));
    let r = fail(&mut a, &s, cause);
    c.ok(as_expected(&r, cause), &format!("{}: the statement fails with its own error: {}", what, show(&r)));
    c.ok(a.in_transaction(), &format!("{}: the caller's transaction stays open until the caller ends it", what));
    let r = a.execute(&s, &tag("after"));
    c.ok(refused(&r), &format!("{}: a later write is refused: {}", what, show(&r)));
    let r = tags(&mut a, &s);
    c.ok(refused(&r), &format!("{}: a later read is refused: {}", what, show(&r)));
    let r = a.begin(TxMode::Write);
    c.ok(matches!(r, Err(DbError::Misuse(_))), &format!("{}: begin is still Misuse: {}", what, show(&r)));
    if commit {
        let r = a.commit();
        c.ok(refused(&r), &format!("{}: commit is refused: {}", what, show(&r)));
    } else {
        let r = a.rollback();
        c.ok(r.is_ok(), &format!("{}: rollback: {}", what, show(&r)));
    }
    c.ok(!a.in_transaction(), &format!("{}: the caller's transaction is over", what));
    let r = tags(&mut b, &s);
    c.ok(matches!(r, Ok(0)), &format!("{}: nothing is stored: {}", what, match &r { Ok(n) => format!("{} rows", n), Err(e) => describe(e) }));
    // The connection holds no lock and works.
    let r = b.execute(&s, &tag("other"));
    c.ok(r.is_ok(), &format!("{}: another connection can write: {}", what, show(&r)));
    let r = a.begin(TxMode::Write).and_then(|_| a.execute(&s, &tag("next"))).and_then(|_| a.commit());
    c.ok(r.is_ok() && matches!(tags(&mut b, &s), Ok(2)), &format!("{}: the next transaction commits: {}", what, show(&r)));
}

/// The error ends only its statement: the transaction goes on, and commit stores exactly the rest.
fn kept_checks(c: &mut Checks, name: &str, sql: &str, text: &str, commit: bool) {
    let s = example::schema();
    let file = match ScratchFile::new("kept") {
        Ok(f) => f,
        Err(e) => return c.fail(e),
    };
    let (mut a, mut b) = match fresh(c, &file, &s) {
        Some(pair) => pair,
        None => return,
    };
    let what = format!("kept[{}, {}]", name, if commit { "commit" } else { "rollback" });
    let r = a.begin(TxMode::Write).and_then(|_| a.execute(&s, &tag("before"))).and_then(|_| {
        a.raw_execute("INSERT INTO \"pair\" VALUES (x'aa', x'bb'), (x'aa', x'bb')", &[])
    });
    c.ok(r.is_ok(), &format!("{}: rows before the error: {}", what, show(&r)));
    let r = a.raw_query(sql, &[]);
    c.ok(matches!(&r, Err(e) if describe(e).contains(text)), &format!("{}: the statement fails with its own error: {}", what, show(&r)));
    let r = pairs(&mut a);
    c.ok(r == "2 rows, 2 unchanged", &format!("{}: nothing of the failed statement stays, and the earlier rows do: {}", what, r));
    c.ok(a.in_transaction() && matches!(tags(&mut b, &s), Ok(0)), &format!("{}: still open, and nothing is stored yet", what));
    let r = a.execute(&s, &tag("after"));
    c.ok(r.is_ok() && matches!(tags(&mut a, &s), Ok(2)), &format!("{}: the transaction goes on: {}", what, show(&r)));
    let r = if commit { a.commit() } else { a.rollback() };
    c.ok(r.is_ok() && !a.in_transaction(), &format!("{}: it ends: {}", what, show(&r)));
    let (rows, want) = if commit { (2, "2 rows, 2 unchanged") } else { (0, "0 rows, 0 unchanged") };
    let r = pairs(&mut b);
    c.ok(matches!(tags(&mut b, &s), Ok(n) if n == rows) && r == want, &format!("{}: exactly the good rows are stored: {}", what, r));
    // The question to SQLite left no transaction open: a row on its own is stored, and begin works.
    let r = a.execute(&s, &tag("alone"));
    c.ok(r.is_ok() && matches!(tags(&mut b, &s), Ok(n) if n == rows + 1), &format!("{}: a write on its own is stored: {}", what, show(&r)));
    let r = b.execute(&s, &tag("other")).and_then(|_| a.begin(TxMode::Write)).and_then(|_| a.commit());
    c.ok(r.is_ok(), &format!("{}: no lock and no transaction is left: {}", what, show(&r)));
}

/// A read transaction keeps its snapshot after an error that leaves it open. After one that may
/// have ended it, a later read would be outside the snapshot, and is refused.
fn read_checks(c: &mut Checks) {
    let s = example::schema();
    let file = match ScratchFile::new("lost-read") {
        Ok(f) => f,
        Err(e) => return c.fail(e),
    };
    if let Some((mut a, mut b)) = fresh(c, &file, &s) {
        let failed = a.begin(TxMode::Read).and_then(|_| a.raw_query("SELECT * FROM \"missing\"", &[]));
        c.ok(a.in_transaction() && failed.is_err(), "read: a read fails");
        c.ok(b.execute(&s, &tag("meanwhile")).is_ok(), "read: another connection writes");
        let r = tags(&mut a, &s);
        c.ok(matches!(r, Ok(0)), &format!("read: a later read is in the same snapshot: {}", show(&r)));
        // SQLITE_BUSY_SNAPSHOT: a write in a snapshot that is no longer the newest.
        let r = a.raw_execute("INSERT INTO \"tag\" (\"name\") VALUES ('late')", &[]);
        c.ok(matches!(r, Err(DbError::Busy)), &format!("read: Busy inside the transaction: {}", show(&r)));
        let r = tags(&mut a, &s);
        c.ok(refused(&r) && a.in_transaction(), &format!("read: after Busy a later read is refused: {}", show(&r)));
        c.ok(a.rollback().is_ok() && matches!(tags(&mut a, &s), Ok(1)), "read: a new read sees the row");
        // The code of the last error does not count again for an error that this side finds.
        let failed = a.begin(TxMode::Read).and_then(|_| a.raw_query("SELECT CAST(x'ff' AS TEXT)", &[]));
        let r = tags(&mut a, &s);
        c.ok(matches!(failed, Err(DbError::Corrupt(_))) && matches!(r, Ok(1)), &format!("read: a text that is not UTF-8 ends only its read: {}", show(&r)));
    }
}

/// The codes that SQLite documents, with extended codes, and others. And what counts as "still open".
fn code_checks(c: &mut Checks) {
    for code in [5, 7, 9, 10, 13, 5 | 2 << 8, 10 | 3 << 8, 10 | 12 << 8] {
        c.ok(may_end_transaction(code), &format!("code {} may end the transaction", code));
    }
    for code in [0, 1, 6, 6 | 1 << 8, 8, 11, 17, 18, 19, 19 | 10 << 8, 20, 21, 99] {
        c.ok(!may_end_transaction(code), &format!("after code {} SQLite is asked", code));
    }
    let io = |m: &str| Err(DbError::Io(m.to_string()));
    c.ok(says_open(&io("cannot start a transaction within a transaction")), "BEGIN refused: still open");
    for answer in [Ok(()), io("out of memory"), io("disk I/O error"), Err(DbError::Busy)] {
        c.ok(!says_open(&answer), &format!("BEGIN answered {}: not known to be open", show(&answer)));
    }
}

/// What leaves the transaction open: a constraint, and a stored value that this side cannot read.
fn open_checks(c: &mut Checks) {
    let s = example::schema();
    let file = match ScratchFile::new("lost-open") {
        Ok(f) => f,
        Err(e) => return c.fail(e),
    };
    if let Some((mut a, mut b)) = fresh(c, &file, &s) {
        c.ok(a.begin(TxMode::Write).is_ok() && a.execute(&s, &tag("before")).is_ok(), "open: a row before the error");
        let r = a.execute(&s, &tag("before"));
        c.ok(matches!(r, Err(DbError::Constraint { kind: ConstraintKind::Unique, .. })), &format!("open: a duplicate: {}", show(&r)));
        let r = a.raw_query("SELECT CAST(x'ff' AS TEXT)", &[]);
        c.ok(matches!(r, Err(DbError::Corrupt(_))), &format!("open: a text that is not UTF-8: {}", show(&r)));
        c.ok(a.in_transaction() && matches!(tags(&mut b, &s), Ok(0)), "open: still open, and nothing is stored yet");
        let r = a.execute(&s, &tag("after"));
        c.ok(r.is_ok() && matches!(tags(&mut a, &s), Ok(2)), &format!("open: the transaction goes on: {}", show(&r)));
        let r = a.commit();
        c.ok(r.is_ok() && matches!(tags(&mut b, &s), Ok(2)), &format!("open: commit stores both rows: {}", show(&r)));
    }
}

/// A ROLLBACK that failed leaves SQLite in a transaction that no one will commit. It is sent again
/// before the next statement, which otherwise would seem to be stored and is not.
fn unfinished_checks(c: &mut Checks) {
    let s = example::schema();
    let file = match ScratchFile::new("lost-unfinished") {
        Ok(f) => f,
        Err(e) => return c.fail(e),
    };
    if let Some((mut a, mut b)) = fresh(c, &file, &s) {
        for write in [true, false] {
            c.ok(a.raw_execute("BEGIN IMMEDIATE", &[]).is_ok() && a.execute(&s, &tag("undone")).is_ok(), "unfinished: a transaction is left open");
            a.unfinished = true;
            let r = if write { Ok(()) } else { a.begin(TxMode::Write) }
                .and_then(|_| a.execute(&s, &tag(if write { "alone" } else { "in a transaction" })))
                .and_then(|_| if write { Ok(()) } else { a.commit() });
            let want = if write { 1 } else { 2 };
            c.ok(r.is_ok() && matches!(tags(&mut b, &s), Ok(n) if n == want), &format!("unfinished: it is rolled back first, then the row is stored: {}", show(&r)));
        }
        // The same in a lost transaction: SQLite refused the ROLLBACK that followed the error. When the
        // caller ends the transaction, SQLite's must end too, or its write lock stays.
        for commit in [true, false] {
            let what = if commit { "commit" } else { "rollback" };
            c.ok(a.begin(TxMode::Write).is_ok() && a.execute(&s, &tag("undone")).is_ok(), "unfinished: a transaction to lose");
            a.lost = true;
            a.unfinished = true;
            let ended = if commit { refused(&a.commit()) } else { a.rollback().is_ok() };
            c.ok(ended && !a.in_transaction() && !a.unfinished, &format!("unfinished: {} of a lost transaction sends ROLLBACK again", what));
            let r = b.execute(&s, &tag(what));
            c.ok(r.is_ok(), &format!("unfinished: another connection can write after {}: {}", what, show(&r)));
        }
        let r = tags(&mut b, &s);
        c.ok(matches!(r, Ok(4)), &format!("unfinished: no row of the lost transactions is stored: {:?}", r.map_err(|e| describe(&e))));
    }
}

pub(crate) fn lost_tx_checks() -> Checks {
    let mut c = Checks::new("lost-tx");
    code_checks(&mut c);
    for (cause, name) in [(Cause::Full, "full"), (Cause::Trigger, "trigger"), (Cause::OrRollback, "or rollback")] {
        for commit in [true, false] {
            lost_checks(&mut c, cause, name, commit);
        }
    }
    for (name, sql, text) in ONLY_ITSELF {
        for commit in [true, false] {
            kept_checks(&mut c, name, sql, text, commit);
        }
    }
    read_checks(&mut c);
    open_checks(&mut c);
    unfinished_checks(&mut c);
    c
}
