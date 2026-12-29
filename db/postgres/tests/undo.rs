//! A failed statement whose undo also fails: the caller's transaction is lost, and what the caller
//! does next must not run alone.
//!
//! Inside a transaction `PgConn` runs each statement between SAVEPOINT and RELEASE, and undoes a
//! failed one with ROLLBACK TO SAVEPOINT. The Backend contract (db_query backend.rs) lets a caller
//! go on after a failed statement, so these checks do: the first row is stored, a statement fails,
//! its undo fails, the caller writes another row and ends its transaction. No statement may run outside
//! the caller's BEGIN, the transaction stays open for the caller until it ends it, a commit is an
//! error, and no row is kept.
//!
//! The fake server keeps PostgreSQL's rules for BEGIN, SAVEPOINT, the failed state (25P02), and the
//! implicit transaction of a pipeline outside BEGIN, which commits at Sync. A failing check prints
//! every message it read (`C:`) and every statement it ran, with the state before and after (`S:`).

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use db_postgres::{PgBackend, PgConfig, PgConn};
use db_query::{describe, Backend, Connection, DbError, Filter, MigratePolicy, OpenMode, Select, Statement, TxMode};
use db_runtime::{default_config, Db, TxFailure};
use db_schema::example::{self, TAG, TAG_NAME};
use db_schema::{Changeset, EntityDef, FieldType, Schema, ValidRow, Value};
use db_sqlite::conformance::Checks;

use crate::pool_checks::AdminClient;

use super::{backend_msg, encoding, fake_config, field, len_of, port_range, read_frontend, read_n, s};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The undo works: the harness itself.
    None,
    /// ROLLBACK TO SAVEPOINT is refused, and the server then reports this status: `E` as PostgreSQL
    /// does, or `T` or `I`. ROLLBACK is accepted.
    UndoRefused(u8),
    /// As `UndoRefused`, and ROLLBACK is refused too, with the same status after it.
    NoWayBack(u8),
    /// ROLLBACK TO SAVEPOINT is accepted, but the server then reports that no transaction is open.
    UndoEnds,
    /// The second SAVEPOINT is cancelled, so there is nothing to roll back to (3B001).
    SavepointCancelled,
    /// The server itself is healthy, but `tag.name` is a uuid, which the client does not decode. By
    /// then RELEASE has run, so there is nothing to roll back to (3B001).
    ForeignColumn,
    /// As SavepointCancelled; `red` itself is acceptable, and the second statement outside BEGIN
    /// waits too long for the write lock (55P03), as when another process holds it.
    CancelledThenBusy,
}

struct Seen {
    /// Messages read and statements run, in order.
    trace: Vec<String>,
    /// Statements on the table `tag` that ran outside BEGIN.
    outside: Vec<String>,
    /// The names of the committed rows.
    durable: Vec<String>,
    savepoints: usize,
    /// Lock requests outside BEGIN.
    lone_locks: usize,
    /// COMMITs that reached the server.
    commits: usize,
    /// The SQLSTATE that answers a COMMIT; with 40003 the rows are stored all the same.
    commit_error: Option<&'static str>,
}

struct Server {
    port: u16,
    seen: Arc<Mutex<Seen>>,
    stop: Arc<AtomicBool>,
}

/// One session's transaction state.
struct Session {
    id: usize,
    fault: Fault,
    block: bool,
    failed: bool,
    /// The number of staged rows at SAVEPOINT.
    savepoint: Option<usize>,
    staged: Vec<String>,
}

type Refusal = (&'static str, &'static str);

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|x| *x == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).to_string()
}

/// The SQL text of a Parse body (after the statement name).
fn parse_text(body: &[u8]) -> String {
    let start = body.iter().position(|x| *x == 0).map(|i| i + 1).unwrap_or(body.len());
    cstr(&body[start..])
}

/// The first parameter of a Bind with all-binary parameters: after two empty names, one format
/// code and the parameter count.
fn first_param(body: &[u8]) -> String {
    if body.len() < 12 || body[3] != 1 {
        return String::new();
    }
    let n = len_of(&body[8..12]);
    if n > body.len() - 12 {
        return String::new();
    }
    String::from_utf8_lossy(&body[12..12 + n]).to_string()
}

fn done(tag: &str) -> Vec<u8> {
    let mut body = tag.as_bytes().to_vec();
    body.push(0);
    backend_msg(b'C', &body)
}

/// RowDescription of columns with these type OIDs, one DataRow, CommandComplete.
fn one_row(columns: &[(u32, Vec<u8>)], tag: &str) -> Vec<u8> {
    let mut head = vec![0, columns.len() as u8];
    let mut row = vec![0, columns.len() as u8];
    for (oid, cell) in columns.iter() {
        head.extend_from_slice(b"c\0");
        head.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        head.extend_from_slice(&super::be32(*oid as usize));
        head.extend_from_slice(&[255, 255, 255, 255, 255, 255, 0, 1]);
        row.extend_from_slice(&super::be32(cell.len()));
        row.extend_from_slice(cell);
    }
    let mut out = backend_msg(b'T', &head);
    out.extend_from_slice(&backend_msg(b'D', &row));
    out.extend_from_slice(&done(tag));
    out
}

const INT8: u32 = 20;
const TEXT: u32 = 25;
const UUID: u32 = 2950;

fn int8(n: u8) -> (u32, Vec<u8>) {
    (INT8, vec![0, 0, 0, 0, 0, 0, 0, n])
}

fn no_rows(tag: &str) -> Vec<u8> {
    let mut out = backend_msg(b'n', b"");
    out.extend_from_slice(&done(tag));
    out
}

impl Session {
    fn status(&self) -> &'static str {
        match (self.block, self.failed) {
            (false, _) => "I",
            (true, false) => "T",
            (true, true) => "E",
        }
    }

    fn end(&mut self) {
        self.block = false;
        self.failed = false;
        self.savepoint = None;
        self.staged.clear();
    }

    /// What PostgreSQL does with `sql`: the reply, or the refusal.
    fn apply(&mut self, sql: &str, param: &str, seen: &mut Seen) -> Result<Vec<u8>, Refusal> {
        if sql.starts_with("ROLLBACK TO SAVEPOINT") {
            if self.fault == Fault::UndoEnds {
                self.end();
                return Ok(no_rows("ROLLBACK"));
            }
            if let Fault::UndoRefused(_) | Fault::NoWayBack(_) = self.fault {
                return Err(("53200", "out of memory"));
            }
            return match self.savepoint {
                Some(kept) if self.block => {
                    self.staged.truncate(kept);
                    self.failed = false;
                    Ok(no_rows("ROLLBACK"))
                }
                _ => Err(("3B001", "savepoint \"cascabel_statement\" does not exist")),
            };
        }
        if sql == "ROLLBACK" {
            if let Fault::NoWayBack(_) = self.fault {
                return Err(("53200", "out of memory"));
            }
            self.end();
            return Ok(no_rows("ROLLBACK"));
        }
        if self.failed {
            return Err(("25P02", "current transaction is aborted"));
        }
        if sql.starts_with("BEGIN") {
            self.block = true;
            return Ok(no_rows("BEGIN"));
        }
        if sql == "COMMIT" {
            seen.commits += 1;
            if let Some(code) = seen.commit_error {
                if code == "40003" {
                    seen.durable.extend(self.staged.iter().cloned());
                }
                return Err((code, "no commit"));
            }
            seen.durable.extend(self.staged.iter().cloned());
            self.end();
            return Ok(no_rows("COMMIT"));
        }
        if sql.starts_with("SAVEPOINT") {
            seen.savepoints += 1;
            if matches!(self.fault, Fault::SavepointCancelled | Fault::CancelledThenBusy) && seen.savepoints == 2 {
                return Err(("57014", "canceling statement due to user request"));
            }
            self.savepoint = Some(self.staged.len());
            return Ok(no_rows("SAVEPOINT"));
        }
        if sql.starts_with("RELEASE") {
            return match self.savepoint.take() {
                None if self.fault == Fault::UndoEnds && !self.block => Ok(no_rows("RELEASE")),
                Some(_) => Ok(no_rows("RELEASE")),
                None => Err(("3B001", "savepoint \"cascabel_statement\" does not exist")),
            };
        }
        if self.fault == Fault::CancelledThenBusy && !self.block && sql.contains("pg_advisory_xact_lock") {
            seen.lone_locks += 1;
            if seen.lone_locks == 2 {
                return Err(("55P03", "canceling statement due to lock timeout"));
            }
        }
        if sql == "DISCARD ALL" {
            return Ok(no_rows("DISCARD ALL"));
        }
        if sql.contains("set_config(") || sql.contains("current_user") {
            return Ok(one_row(&[(TEXT, b"same".to_vec())], "SELECT 1"));
        }
        if sql.starts_with("CREATE TABLE") {
            return Err(("42501", "permission denied for schema app"));
        }
        if sql.contains("\"tag\"") && !self.block {
            seen.outside.push(format!("{} [{}]", sql, param));
        }
        if sql.starts_with("INSERT INTO \"tag\"") {
            if param == "red" && self.fault != Fault::CancelledThenBusy {
                return Err(("23505", "duplicate key value violates unique constraint"));
            }
            self.staged.push(param.to_string());
            return Ok(one_row(&[int8(1)], "INSERT 0 1"));
        }
        if sql.starts_with("SELECT \"id\", \"name\" FROM \"tag\"") {
            return Ok(one_row(&[int8(1), (UUID, vec![7; 16])], "SELECT 1"));
        }
        if sql.contains("\"tag\"") || sql.contains("pg_namespace WHERE nspname") {
            return Ok(one_row(&[int8(1)], "SELECT 1"));
        }
        Ok(no_rows("SELECT 0"))
    }

    /// Runs one statement and records it; true if it was accepted.
    fn run(&mut self, sql: &str, param: &str, extended: bool, seen: &mut Seen, reply: &mut Vec<u8>) -> bool {
        let before = self.status();
        let result = self.apply(sql, param, seen);
        let accepted = result.is_ok();
        let answer = match result {
            Ok(bytes) => {
                if extended {
                    reply.extend_from_slice(&backend_msg(b'1', b""));
                    reply.extend_from_slice(&backend_msg(b'2', b""));
                    reply.extend_from_slice(&bytes);
                } else {
                    // A simple Query has no NoData; only transaction control comes this way.
                    let nodata = backend_msg(b'n', b"");
                    reply.extend_from_slice(&bytes[nodata.len()..]);
                }
                s("ok")
            }
            Err((code, message)) => {
                self.failed = true;
                if sql == "COMMIT" {
                    self.end(); // the transaction is over, whatever became of it
                }
                if let Fault::UndoRefused(status) | Fault::NoWayBack(status) = self.fault {
                    if sql.starts_with("ROLLBACK") {
                        match status {
                            b'T' => self.failed = false,
                            b'I' => self.end(),
                            _ => {}
                        }
                    }
                }
                let body = format!("SERROR\0VERROR\0C{}\0M{}\0\0", code, message);
                reply.extend_from_slice(&backend_msg(b'E', body.as_bytes()));
                format!("ERROR {} {}", code, message)
            }
        };
        seen.trace.push(format!("S{}: {}->{} {}: {}", self.id, before, self.status(), sql, answer));
        accepted
    }

    fn serve(&mut self, stream: &mut TcpStream, shared: &Mutex<Seen>) {
        let n = match read_n(stream, 4) {
            Some(h) => len_of(&h),
            None => return,
        };
        if n < 8 || read_n(stream, n - 4).is_none() {
            return;
        }
        let mut out = backend_msg(b'R', &[0, 0, 0, 0]);
        out.extend_from_slice(&encoding("UTF8"));
        out.extend_from_slice(&backend_msg(b'Z', b"I"));
        if stream.write_all(&out).is_err() {
            return;
        }
        let mut sqls: Vec<String> = Vec::new();
        let mut params: Vec<String> = Vec::new();
        while let Some((tag, body)) = read_frontend(stream) {
            let mut seen = shared.lock().unwrap();
            let mut reply: Vec<u8> = Vec::new();
            let text = match tag {
                b'P' => {
                    let sql = parse_text(&body);
                    sqls.push(sql.clone());
                    format!("Parse {}", sql)
                }
                b'B' => {
                    // Only an INSERT has a text parameter, the name; the others are integers.
                    let named = sqls.last().is_some_and(|q| q.starts_with("INSERT "));
                    let param = if named { first_param(&body) } else { String::new() };
                    params.push(param.clone());
                    if named { format!("Bind [{}]", param) } else { s("Bind") }
                }
                b'D' => s("Describe"),
                b'E' => s("Execute"),
                b'S' => s("Sync"),
                b'Q' => format!("Query {}", cstr(&body)),
                b'X' => s("Terminate"),
                _ => s("another message"),
            };
            seen.trace.push(format!("C{}: {}", self.id, text));
            match tag {
                b'S' => {
                    for (i, sql) in sqls.iter().enumerate() {
                        let param = params.get(i).cloned().unwrap_or_default();
                        if !self.run(sql, &param, true, &mut seen, &mut reply) {
                            break; // the rest of the pipeline is skipped up to Sync
                        }
                    }
                    sqls.clear();
                    params.clear();
                    if !self.block {
                        // The implicit transaction ends here.
                        if !self.failed && !self.staged.is_empty() {
                            seen.trace.push(format!("S{}: the implicit transaction COMMITS {:?}", self.id, self.staged));
                            seen.durable.extend(self.staged.iter().cloned());
                        }
                        self.end();
                    }
                }
                b'Q' => {
                    for sql in cstr(&body).split("; ") {
                        if !self.run(sql, "", false, &mut seen, &mut reply) {
                            break;
                        }
                    }
                }
                b'X' => return,
                _ => continue,
            }
            drop(seen);
            reply.extend_from_slice(&backend_msg(b'Z', self.status().as_bytes()));
            if stream.write_all(&reply).is_err() {
                return;
            }
        }
    }
}

impl Server {
    fn start(fault: Fault) -> Option<Server> {
        let (lo, hi) = port_range();
        let mut port: u16 = lo;
        let listener = loop {
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => break l,
                Err(_) => {
                    if port >= hi {
                        return None;
                    }
                    port += 1;
                }
            }
        };
        let seen = Arc::new(Mutex::new(Seen { trace: Vec::new(), outside: Vec::new(), durable: Vec::new(), savepoints: 0, lone_locks: 0, commits: 0, commit_error: None }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopping) = (seen.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut id = 0;
            for incoming in listener.incoming() {
                if stopping.load(Ordering::SeqCst) {
                    return;
                }
                if let Ok(mut stream) = incoming {
                    id += 1;
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                    let shared = shared.clone();
                    let mut session = Session { id, fault, block: false, failed: false, savepoint: None, staged: Vec::new() };
                    std::thread::spawn(move || session.serve(&mut stream, &shared));
                }
            }
        });
        Some(Server { port, seen, stop })
    }

    fn backend(&self) -> Result<PgBackend, DbError> {
        PgBackend::new(fake_config(self.port, false))
    }

    /// Forgets what opening the connections sent.
    fn forget_opening(&self) {
        self.seen.lock().unwrap().trace.clear();
    }

    fn durable(&self) -> Vec<String> {
        self.seen.lock().unwrap().durable.clone()
    }

    fn commits(&self) -> usize {
        self.seen.lock().unwrap().commits
    }

    /// The answer to every COMMIT from now on.
    fn answer_commit(&self, code: Option<&'static str>) {
        self.seen.lock().unwrap().commit_error = code;
    }

    fn nothing_outside(&self, c: &mut Checks, what: &str) {
        let seen = self.seen.lock().unwrap();
        let mut text = format!("undo, {}: no statement runs outside the caller's transaction; ran outside: {:?}", what, seen.outside);
        for line in seen.trace.iter() {
            text.push_str("\n    ");
            text.push_str(line);
        }
        c.ok(seen.outside.is_empty(), &text);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port)); // wakes accept, so the port is free again
    }
}

fn show<T>(r: &Result<T, DbError>) -> String {
    match r {
        Ok(_) => s("ok"),
        Err(e) => describe(e),
    }
}

fn insert(conn: &mut PgConn, name: &str) -> Result<(), DbError> {
    conn.execute(&example::schema(), &Statement::Insert { entity: TAG, values: vec![Value::Text(s(name))] }).map(|_| ())
}

fn all_tags() -> Select {
    Select { entity: TAG, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 }
}

// The statement that fails, one per way into the undo.

fn duplicate(conn: &mut PgConn) -> Result<(), DbError> {
    insert(conn, "red")
}

fn undecodable(conn: &mut PgConn) -> Result<(), DbError> {
    conn.query(&example::schema(), &Statement::Select(all_tags())).map(|_| ())
}

fn refused_table(conn: &mut PgConn) -> Result<(), DbError> {
    conn.execute(&example::schema(), &Statement::CreateTable { entity: TAG }).map(|_| ())
}

/// The texts of this table are refused by the client, after the catalog is read: a constraint name
/// would be longer than 63 bytes.
fn unnameable_table(conn: &mut PgConn) -> Result<(), DbError> {
    let long = EntityDef {
        name: "e".repeat(40),
        fields: vec![field(&"f".repeat(30), FieldType::Int { min: 0, max: 1 }, false, None)],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    match Schema::new(vec![long]) {
        Ok(schema) => conn.execute(&schema, &Statement::CreateTable { entity: 0 }).map(|_| ()),
        Err(_) => Ok(()), // reported by the caller: the statement was to fail
    }
}

/// A caller of `Connection` that goes on after a failed statement.
fn connection_check(c: &mut Checks, what: &str, fault: Fault, failing: fn(&mut PgConn) -> Result<(), DbError>) {
    ending_check(c, what, fault, failing, true);
    ending_check(c, &format!("{}, then rollback", what), fault, failing, false);
}

/// The caller ends its transaction with `commit`, or else with `rollback`.
fn ending_check(c: &mut Checks, what: &str, fault: Fault, failing: fn(&mut PgConn) -> Result<(), DbError>, commit: bool) {
    let server = match Server::start(fault) {
        Some(server) => server,
        None => return c.fail(format!("undo, {}: no free port (CASCABEL_PG_FAKE_PORTS)", what)),
    };
    let mut conn = match server.backend().and_then(|pg| pg.connect(OpenMode::ReadWrite)) {
        Ok(conn) => conn,
        Err(e) => return c.fail(format!("undo, {}: connect: {}", what, describe(&e))),
    };
    server.forget_opening();
    let opened = conn.begin(TxMode::Write).and_then(|_| insert(&mut conn, "blue"));
    let failed = failing(&mut conn);
    c.ok(opened.is_ok() && failed.is_err(), &format!("undo, {}: begin and a row, then a failure: {}, {}", what, show(&opened), show(&failed)));
    let later = insert(&mut conn, "green");
    let open = conn.in_transaction();
    let ended = if commit { conn.commit() } else { conn.rollback() };
    server.nothing_outside(c, what);
    let kept = server.durable();
    let answers = format!("failed statement: {}; later insert: {}; in_transaction: {}; {}: {}; rows kept: {:?}",
        show(&failed), show(&later), open, if commit { "commit" } else { "rollback" }, show(&ended), kept);
    // Until the caller ends its transaction it is open for the caller, and ending it is no misuse.
    let own = open && !matches!(ended, Err(DbError::Misuse(_)));
    // A rollback has nothing left to do, so it is ok, unless the server's own answers do not fit together.
    let own = own && (commit || ended.is_ok() || matches!(fault, Fault::NoWayBack(_)));
    let promised = if fault == Fault::None && commit {
        later.is_ok() && ended.is_ok() && kept == vec![s("blue"), s("green")]
    } else {
        (ended.is_err() || !commit) && kept.is_empty()
    };
    c.ok(own && promised, &format!("undo, {}: the rows kept are those the answers promise: {}", what, answers));
    // The next user of the connection is not harmed.
    let next = conn.begin(TxMode::Write).and_then(|_| insert(&mut conn, "next")).and_then(|_| conn.commit());
    c.ok(conn.is_broken() || (next.is_ok() && server.durable().last() == Some(&s("next"))), &format!("undo, {}: the next transaction works, or the connection says it is broken: {}", what, show(&next)));
    // A server that refuses every ROLLBACK makes the next one an error too, and rightly.
    if !conn.is_broken() && !matches!(fault, Fault::NoWayBack(_)) {
        next_transactions(c, what, &mut conn, &mut || Ok(server.durable()));
    }
}

/// The connection goes on as if nothing had happened: the next transaction can be rolled back, and the
/// one after it committed, also after a reset. `kept` says which rows are stored.
fn next_transactions(c: &mut Checks, what: &str, conn: &mut PgConn, kept: &mut dyn FnMut() -> Result<Vec<String>, String>) {
    for (when, reset) in [("next", false), ("after a reset", true)] {
        let cleared = if reset { conn.reset_session() } else { Ok(()) };
        let before = kept();
        let undone = [conn.begin(TxMode::Write), insert(conn, "undone"), conn.rollback()];
        let between = kept();
        let stored = [conn.begin(TxMode::Write), insert(conn, when), conn.commit()];
        let after = kept();
        let mut wanted = before.clone();
        if let Ok(rows) = wanted.as_mut() {
            rows.push(s(when));
        }
        let ok = cleared.is_ok() && undone.iter().chain(stored.iter()).all(|r| r.is_ok());
        c.ok(ok && before.is_ok() && between == before && after == wanted,
            &format!("undo, {}: {}: a transaction is rolled back and another is committed: reset {}; begin, insert, rollback: {}; begin, insert, commit: {}; rows {:?}, {:?}, {:?}",
                what, when, show(&cleared), undone.iter().map(show).collect::<Vec<_>>().join(", "), stored.iter().map(show).collect::<Vec<_>>().join(", "), before, between, after));
    }
}

fn tag(schema: &Schema, name: &str) -> Result<ValidRow, DbError> {
    let def = schema.entity(TAG).ok_or_else(|| DbError::Misuse(s("missing tag")))?;
    let mut row = Changeset::for_insert(def);
    row.put(TAG_NAME, Value::Text(s(name)));
    row.validate().map_err(DbError::Invalid)
}

fn open(server: &Server) -> Result<Db<PgBackend>, DbError> {
    let mut config = default_config();
    config.readers = 1;
    Db::open(server.backend()?, example::schema(), Vec::new(), config)
}

/// Work that takes another name when the first is refused, through the runtime.
fn runtime_write_check(c: &mut Checks, what: &str, fault: Fault) {
    let server = match Server::start(fault) {
        Some(server) => server,
        None => return c.fail(format!("undo, {}: no free port (CASCABEL_PG_FAKE_PORTS)", what)),
    };
    let mut db = match open(&server) {
        Ok(db) => db,
        Err(e) => return c.fail(format!("undo, {}: open: {}", what, describe(&e))),
    };
    server.forget_opening();
    let result: Result<(), TxFailure<DbError>> = db.transaction_reported(|tx| {
        let (blue, red, green) = (tag(tx.schema(), "blue")?, tag(tx.schema(), "red")?, tag(tx.schema(), "green")?);
        tx.insert(&blue)?;
        if tx.insert(&red).is_err() {
            tx.insert(&green)?;
        }
        Ok(())
    });
    server.nothing_outside(c, what);
    let kept = server.durable();
    let answer = match &result {
        Ok(()) => s("ok"),
        Err(f) => format!("{} (commit_tried {}, session_lost {})", describe(&f.error), f.commit_tried, f.session_lost),
    };
    let both = result.is_ok() && kept == vec![s("blue"), s("green")];
    let none = result.is_err() && kept.is_empty();
    c.ok(if fault == Fault::None { both } else { none }, &format!("undo, {}: both rows if the undo works, else none: {}; rows kept: {:?}", what, answer, kept));
}

/// Work that goes on after a failure and then gives up: `commit_tried` false promises that nothing
/// was written.
fn runtime_abort_check(c: &mut Checks) {
    let what = "Db::transaction_reported, work goes on and then returns Err";
    let server = match Server::start(Fault::SavepointCancelled) {
        Some(server) => server,
        None => return c.fail(format!("undo, {}: no free port", what)),
    };
    let mut db = match open(&server) {
        Ok(db) => db,
        Err(e) => return c.fail(format!("undo, {}: open: {}", what, describe(&e))),
    };
    server.forget_opening();
    let result: Result<(), TxFailure<DbError>> = db.transaction_reported(|tx| {
        let (blue, red, green) = (tag(tx.schema(), "blue")?, tag(tx.schema(), "red")?, tag(tx.schema(), "green")?);
        tx.insert(&blue)?;
        if tx.insert(&red).is_err() {
            tx.insert(&green)?;
        }
        Err(DbError::Rule(s("the work gives up")))
    });
    server.nothing_outside(c, what);
    let kept = server.durable();
    let answer = match &result {
        Ok(()) => s("ok"),
        Err(f) => format!("{} (commit_tried {}, session_lost {})", describe(&f.error), f.commit_tried, f.session_lost),
    };
    c.ok(result.is_err() && kept.is_empty(), &format!("undo, {}: nothing kept: {}; rows kept: {:?}", what, answer, kept));
}

/// The rerun after `Busy` must not add to rows that the attempt before left behind.
fn runtime_rerun_check(c: &mut Checks) {
    let what = "Db::transaction, Busy after the lost transaction";
    let server = match Server::start(Fault::CancelledThenBusy) {
        Some(server) => server,
        None => return c.fail(format!("undo, {}: no free port", what)),
    };
    let mut db = match open(&server) {
        Ok(db) => db,
        Err(e) => return c.fail(format!("undo, {}: open: {}", what, describe(&e))),
    };
    server.forget_opening();
    let result = db.transaction(|tx| {
        let schema = tx.schema();
        let (blue, red) = (tag(schema, "blue")?, tag(schema, "red")?);
        let (green, amber) = (tag(schema, "green")?, tag(schema, "amber")?);
        tx.insert(&blue)?;
        if tx.insert(&red).is_err() {
            tx.insert(&green)?;
            tx.insert(&amber)?;
        }
        Ok(())
    });
    server.nothing_outside(c, what);
    let kept = server.durable();
    let one = result.is_ok() && kept == vec![s("blue"), s("red")];
    let none = result.is_err() && kept.is_empty();
    c.ok(one || none, &format!("undo, {}: the rows of one run, or none: {}; rows kept: {:?}", what, show(&result), kept));
}

/// A read that goes on after a failed query must stay in its snapshot.
fn runtime_read_check(c: &mut Checks) {
    let what = "Db::read, a column of another type";
    let server = match Server::start(Fault::ForeignColumn) {
        Some(server) => server,
        None => return c.fail(format!("undo, {}: no free port (CASCABEL_PG_FAKE_PORTS)", what)),
    };
    let db = match open(&server) {
        Ok(db) => db,
        Err(e) => return c.fail(format!("undo, {}: open: {}", what, describe(&e))),
    };
    server.forget_opening();
    let result = db.read(|tx| {
        let first = tx.select(&all_tags());
        let count = tx.count(TAG, Filter::All)?;
        Ok((first.is_err(), count))
    });
    let answer = match &result {
        Ok((failed, n)) => format!("Ok(select failed: {}, count {})", failed, n),
        Err(e) => describe(e),
    };
    server.nothing_outside(c, &format!("{}: {}", what, answer));
    c.ok(result.is_err(), &format!("undo, {}: the read is an error: {}", what, answer));
}

/// A failed statement, and a server that answers COMMIT with an error. 40003 says that the outcome is unknown,
/// and here the rows are stored; 53100 says that nothing was committed.
fn commit_error_check(c: &mut Checks, code: &'static str) {
    let unknown = code == "40003";
    let names = |r: &Result<(), DbError>| matches!(r, Err(DbError::Io(m)) if m.contains(code));

    // The undo works, so COMMIT is sent, and its answer counts.
    let what = format!("the undo works, COMMIT answered with {}", code);
    if let Some((server, mut conn)) = connected(c, &what, Fault::None) {
        let opened = conn.begin(TxMode::Write).and_then(|_| insert(&mut conn, "blue"));
        let failed = duplicate(&mut conn);
        let later = insert(&mut conn, "green");
        server.answer_commit(Some(code));
        let ended = conn.commit();
        server.answer_commit(None);
        c.ok(opened.is_ok() && failed.is_err() && later.is_ok() && names(&ended) && server.commits() == 1
            && !conn.in_transaction() && conn.is_broken() == unknown,
            &format!("undo, {}: commit: {}; COMMITs sent: {}; the connection says broken: {}", what, show(&ended), server.commits(), conn.is_broken()));
    }

    // The undo fails, so no COMMIT is sent: the error means that nothing was committed, and the session goes on. The next
    // transaction on it is an ordinary one.
    let what = format!("undo refused, the server would answer COMMIT with {}", code);
    if let Some((server, mut conn)) = connected(c, &what, Fault::UndoRefused(b'E')) {
        server.answer_commit(Some(code));
        let opened = conn.begin(TxMode::Write).and_then(|_| insert(&mut conn, "blue"));
        let failed = duplicate(&mut conn);
        let ended = conn.commit();
        c.ok(opened.is_ok() && failed.is_err() && matches!(&ended, Err(DbError::Io(m)) if m.contains("was rolled back"))
            && server.commits() == 0 && server.durable().is_empty() && !conn.in_transaction() && !conn.is_broken(),
            &format!("undo, {}: commit: {}; COMMITs sent: {}; the connection says broken: {}", what, show(&ended), server.commits(), conn.is_broken()));
        let opened = conn.begin(TxMode::Write).and_then(|_| insert(&mut conn, "next"));
        let ended = conn.commit();
        c.ok(opened.is_ok() && names(&ended) && server.commits() == 1 && conn.is_broken() == unknown,
            &format!("undo, {}: the next transaction: {}; commit: {}; COMMITs sent: {}; the connection says broken: {}", what, show(&opened), show(&ended), server.commits(), conn.is_broken()));
        server.answer_commit(None);
        let after = conn.begin(TxMode::Write).and_then(|_| insert(&mut conn, "after")).and_then(|_| conn.commit());
        c.ok(after.is_ok() != unknown, &format!("undo, {}: the connection after that answer: {}", what, show(&after)));
    }

    // The same through `Db`: (commit_tried, session_lost) = (true, false) means "rolled back". `commit` was called in
    // each case, but sent only if the undo worked.
    for (name, fault, sent, lost) in [
        ("the undo works", Fault::None, 1, unknown),
        ("undo refused", Fault::UndoRefused(b'E'), 0, false),
        ("undo and ROLLBACK refused", Fault::NoWayBack(b'E'), 0, true),
    ] {
        let what = format!("Db::transaction_reported, {}, COMMIT answered with {}", name, code);
        let server = match Server::start(fault) {
            Some(server) => server,
            None => {
                c.fail(format!("undo, {}: no free port (CASCABEL_PG_FAKE_PORTS)", what));
                continue;
            }
        };
        let mut db = match open(&server) {
            Ok(db) => db,
            Err(e) => {
                c.fail(format!("undo, {}: open: {}", what, describe(&e)));
                continue;
            }
        };
        let before = server.commits();
        server.answer_commit(Some(code));
        let runs = Arc::new(AtomicUsize::new(0));
        let seen = runs.clone();
        let result: Result<(), TxFailure<DbError>> = db.transaction_reported(move |tx| {
            seen.fetch_add(1, Ordering::SeqCst);
            let (blue, red) = (tag(tx.schema(), "blue")?, tag(tx.schema(), "red")?);
            tx.insert(&blue)?;
            let _ = tx.insert(&red); // the caller goes on
            Ok(())
        });
        server.answer_commit(None);
        let facts = result.as_ref().err().map(|f| (f.commit_tried, f.session_lost));
        let kept = server.durable();
        let stored = sent == 1 && unknown;
        c.ok(facts == Some((true, lost)) && server.commits() == before + sent && runs.load(Ordering::SeqCst) == 1
            && kept == if stored { vec![s("blue")] } else { Vec::new() },
            &format!("undo, {}: (commit_tried, session_lost) = {:?}; COMMITs sent: {}; runs: {}; rows kept: {:?}",
                what, facts, server.commits() - before, runs.load(Ordering::SeqCst), kept));
        let next = db.transaction(|_| Ok(()));
        c.ok(next.is_ok(), &format!("undo, {}: the next transaction of Db: {}", what, show(&next)));
    }
}

fn connected(c: &mut Checks, what: &str, fault: Fault) -> Option<(Server, PgConn)> {
    let server = match Server::start(fault) {
        Some(server) => server,
        None => {
            c.fail(format!("undo, {}: no free port (CASCABEL_PG_FAKE_PORTS)", what));
            return None;
        }
    };
    match server.backend().and_then(|pg| pg.connect(OpenMode::ReadWrite)) {
        Ok(conn) => Some((server, conn)),
        Err(e) => {
            c.fail(format!("undo, {}: connect: {}", what, describe(&e)));
            None
        }
    }
}

/// PostgreSQL itself refuses the undo: `tag.name` is a `character(20)`, which the client does not
/// decode. By then the server has run RELEASE, so there is no savepoint to go back to (3B001).
pub fn live_checks(c: &mut Checks, pg: &PgBackend) {
    if let Err(e) = live_run(c, pg) {
        c.fail(format!("undo, live: {}", e));
    }
}

fn live_db(pg: &PgBackend) -> Result<Db<PgBackend>, String> {
    let config = PgConfig::from_env(pg.schema()).ok_or_else(|| s("no server"))?;
    let backend = PgBackend::new(config.with_busy_timeout_ms(1500)).map_err(|e| describe(&e))?;
    Db::open(backend, example::schema(), Vec::new(), default_config()).map_err(|e| describe(&e))
}

fn live_run(c: &mut Checks, pg: &PgBackend) -> Result<(), String> {
    let mut db = live_db(pg)?;
    db.migrate(MigratePolicy::Safe).map_err(|e| describe(&e))?;
    let mut admin = AdminClient::connect()?;
    admin.exec_sql(&format!("ALTER TABLE {}.tag ALTER COLUMN name TYPE character(20)", pg.schema()))?;
    let names = format!("SELECT rtrim(name) FROM {}.tag ORDER BY id", pg.schema());
    let mut conn = pg.connect(OpenMode::ReadWrite).map_err(|e| describe(&e))?;
    for commit in [true, false] {
        admin.exec_sql(&format!("DELETE FROM {}.tag", pg.schema()))?;
        insert(&mut conn, "seed").map_err(|e| describe(&e))?;
        // What another session sees.
        let mut kept = || admin.query_text_rows(&names);
        let what = if commit { "live, then commit" } else { "live, then rollback" };
        let before = kept()?;
        let opened = conn.begin(TxMode::Write).and_then(|_| insert(&mut conn, "blue"));
        let failed = undecodable(&mut conn);
        let later = insert(&mut conn, "green");
        let open = conn.in_transaction();
        let ended = if commit { conn.commit() } else { conn.rollback() };
        let after = kept()?;
        let refused = matches!(&failed, Err(DbError::Io(t)) if t.contains("3B001"));
        let answers = matches!(later, Err(DbError::Io(_))) && open && if commit { matches!(ended, Err(DbError::Io(_))) } else { ended.is_ok() };
        c.ok(opened.is_ok() && refused && answers && after == before,
            &format!("undo, {}: PostgreSQL refuses the undo, the caller is told and nothing is stored: begin and a row: {}; failed query: {}; later insert: {}; in_transaction: {}; end: {}; rows before {:?}, after {:?}",
                what, show(&opened), show(&failed), show(&later), open, show(&ended), before, after));
        next_transactions(c, what, &mut conn, &mut kept);
    }
    // The names must be free, or a later insert would fail for another reason.
    admin.exec_sql(&format!("DELETE FROM {}.tag", pg.schema()))?;
    insert(&mut conn, "seed").map_err(|e| describe(&e))?;
    let before = admin.query_text_rows(&names)?;
    let result: Result<(), TxFailure<DbError>> = db.transaction_reported(|tx| {
        let (blue, green) = (tag(tx.schema(), "blue")?, tag(tx.schema(), "green")?);
        tx.insert(&blue)?;
        if tx.select(&all_tags()).is_err() {
            tx.insert(&green)?;
        }
        Ok(())
    });
    let after = admin.query_text_rows(&names)?;
    let answer = match &result {
        Ok(()) => s("ok"),
        Err(f) => format!("{} (commit_tried {})", describe(&f.error), f.commit_tried),
    };
    c.ok(matches!(&result, Err(f) if !f.commit_tried) && after == before,
        &format!("undo, live, Db::transaction_reported: an error and nothing stored: {}; rows before {:?}, after {:?}", answer, before, after));
    Ok(())
}

pub fn offline_checks(c: &mut Checks) {
    connection_check(c, "harness: the undo works", Fault::None, duplicate);
    for (name, status) in [("E", b'E'), ("T", b'T'), ("I", b'I')] {
        connection_check(c, &format!("execute, undo refused, status {}", name), Fault::UndoRefused(status), duplicate);
        connection_check(c, &format!("execute, undo and ROLLBACK refused, status {}", name), Fault::NoWayBack(status), duplicate);
    }
    connection_check(c, "execute, undo accepted, status I", Fault::UndoEnds, duplicate);
    connection_check(c, "execute, savepoint cancelled", Fault::SavepointCancelled, duplicate);
    connection_check(c, "query, a column of another type", Fault::ForeignColumn, undecodable);
    connection_check(c, "create table refused, undo refused", Fault::UndoRefused(b'E'), refused_table);
    connection_check(c, "create table not nameable, undo refused", Fault::UndoRefused(b'E'), unnameable_table);
    runtime_write_check(c, "harness: Db::transaction, the undo works", Fault::None);
    runtime_write_check(c, "Db::transaction, undo refused", Fault::UndoRefused(b'E'));
    runtime_write_check(c, "Db::transaction, savepoint cancelled", Fault::SavepointCancelled);
    runtime_read_check(c);
    runtime_abort_check(c);
    runtime_rerun_check(c);
    commit_error_check(c, "40003");
    commit_error_check(c, "53100");
}
