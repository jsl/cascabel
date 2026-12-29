//! The SQLite backend (DESIGN.md 6.2): one connection is one SQLite connection, used by one
//! thread at a time, with an LRU cache of prepared statements. Connections and statements are
//! handle ids (`u64`) that c/cascabel_sqlite.c issues and checks; 0 means none.
//!
//! Every statement goes through `db_query::render`, so the only SQL text this module ever
//! prepares is rendered from a `Statement` or is one of the fixed, parameterless texts below
//! (pragmas and transaction control). Values only ever reach SQLite as bound parameters.

use std::ffi::c_int;

use db_query::{
    is_query, render, statement_check, Backend, ConstraintKind, Connection, DbError, OpenMode,
    Outcome, Statement, TxMode,
};
use db_schema::{entity_check_name, field_check_name, field_index, unique_index_name, EntityDef, Schema, Value};

use crate::ffi::*;

/// How to open an SQLite database file.
#[derive(Clone)]
pub struct SqliteConfig {
    pub path: String,
    pub busy_timeout_ms: u32,
    pub statement_cache: usize,
}

/// A database file. Each `connect` opens a new, independent handle.
pub struct SqliteBackend {
    config: SqliteConfig,
}

struct Cached {
    sql: String,
    stmt: u64,
    used: u64,
}

/// A small LRU cache of prepared statements, keyed by SQL text.
struct StatementCache {
    entries: Vec<Cached>,
    capacity: usize,
    clock: u64,
}

/// One open connection. `Drop` finalizes every statement and closes the handle.
pub struct SqliteConn {
    db: u64,
    mode: OpenMode,
    /// The caller's transaction: set until the caller ends it, also when it is `lost`.
    tx: Option<TxMode>,
    /// The caller's transaction is open on this side only (`give_up`).
    pub(crate) lost: bool,
    /// The last ROLLBACK failed, so SQLite may still be in a transaction that this side has ended,
    /// and hold its lock. It is sent again when the caller ends a `lost` transaction, and before
    /// anything else runs.
    pub(crate) unfinished: bool,
    /// SQLite's extended result code for the last `run`; SQLITE_OK if it did not fail, or if this side
    /// found the error.
    code: c_int,
    cache: StatementCache,
}

impl SqliteBackend {
    pub fn file(path: &str) -> SqliteBackend {
        SqliteBackend::with_config(SqliteConfig { path: path.to_string(), busy_timeout_ms: 5000, statement_cache: 64 })
    }
    pub fn with_config(config: SqliteConfig) -> SqliteBackend {
        SqliteBackend { config }
    }
}

impl Backend for SqliteBackend {
    type Conn = SqliteConn;
    fn connect(&self, mode: OpenMode) -> Result<SqliteConn, DbError> {
        SqliteConn::open(&self.config, mode)
    }
}

/// The version of the linked SQLite library, such as "3.45.1": `SQLITE_VERSION_NUMBER` is
/// major * 1000000 + minor * 1000 + patch, and `SQLITE_VERSION` is "major.minor.patch".
pub fn sqlite_version() -> String {
    let n = sqlite3_libversion_number();
    format!("{}.{}.{}", n / 1000000, n / 1000 % 1000, n % 1000)
}

/// At most this many bytes of an error message are kept (as the old C-string copy did).
const MESSAGE_LIMIT: usize = 65536;

/// A message SQLite gave, as text.
fn message_text(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => "(message is not UTF-8)".to_string(),
    }
}

/// The current error message of the connection `db` (non-zero), at most MESSAGE_LIMIT bytes.
fn error_message(db: u64) -> String {
    if db == 0 {
        return "connection is closed".to_string();
    }
    let mut buffer = vec![0u8; MESSAGE_LIMIT];
    let written = unsafe { cascabel_sqlite_errmsg(db, &mut buffer) };
    buffer.truncate(written);
    message_text(buffer)
}

fn misuse(text: &str) -> DbError {
    DbError::Misuse(text.to_string())
}

fn rolled_back() -> DbError {
    DbError::Io("the transaction had failed and was rolled back".to_string())
}

/// More primary result codes (sqlite3.h). They are only compared with, so no declaration needs them.
const SQLITE_NOMEM: c_int = 7;
const SQLITE_INTERRUPT: c_int = 9;
const SQLITE_IOERR: c_int = 10;
const SQLITE_FULL: c_int = 13;

/// Does SQLite document that it may roll the whole transaction back when a statement fails with
/// this code? These five, with their extended codes, are the ones that the comment on
/// `sqlite3_get_autocommit` in sqlite3.h names. lang_transaction.html lists four of them, not
/// SQLITE_BUSY, and says that an application might want to answer them with an explicit ROLLBACK.
/// After every other code `SqliteConn` asks SQLite (`still_open`).
pub(crate) fn may_end_transaction(code: c_int) -> bool {
    matches!(code & 0xff, SQLITE_FULL | SQLITE_IOERR | SQLITE_NOMEM | SQLITE_BUSY | SQLITE_INTERRUPT)
}

/// Does this answer to BEGIN say that SQLite is in a transaction already?
pub(crate) fn says_open(answer: &Result<(), DbError>) -> bool {
    matches!(answer, Err(DbError::Io(message)) if message.contains("within a transaction"))
}

fn to_c_int(n: usize) -> Result<c_int, DbError> {
    match c_int::try_from(n) {
        Ok(v) => Ok(v),
        Err(_) => Err(misuse("value or statement too large for SQLite")),
    }
}

impl StatementCache {
    fn get(&mut self, sql: &str) -> Option<u64> {
        self.clock += 1;
        for entry in self.entries.iter_mut() {
            if entry.sql == sql {
                entry.used = self.clock;
                return Some(entry.stmt);
            }
        }
        None
    }

    /// Adds a statement. Returns false (and keeps nothing) when the capacity is 0.
    fn put(&mut self, sql: &str, stmt: u64) -> bool {
        if self.capacity == 0 {
            return false;
        }
        if self.entries.len() >= self.capacity {
            let mut oldest = 0;
            for (i, entry) in self.entries.iter().enumerate() {
                if entry.used < self.entries[oldest].used {
                    oldest = i;
                }
            }
            let gone = self.entries.swap_remove(oldest);
            finalize(gone.stmt);
        }
        self.clock += 1;
        self.entries.push(Cached { sql: sql.to_string(), stmt, used: self.clock });
        true
    }

    fn clear(&mut self) {
        for entry in self.entries.drain(..) {
            finalize(entry.stmt);
        }
    }
}

/// Frees a statement that its owner holds no other copy of. 0 (never stored) is skipped.
fn finalize(stmt: u64) {
    if stmt != 0 {
        unsafe { cascabel_sqlite_finalize(stmt) };
    }
}

fn is_ddl(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::CreateTable { .. }
            | Statement::CreateUnique { .. }
            | Statement::CreateRefIndex { .. }
            | Statement::AddColumn { .. }
            | Statement::DropTable { .. }
            | Statement::DropIndex { .. }
            | Statement::MetaInit
    )
}

/// The entity a statement writes or reads, for error reports.
fn statement_entity(schema: &Schema, statement: &Statement) -> String {
    let index = match statement {
        Statement::CreateTable { entity }
        | Statement::CreateUnique { entity, .. }
        | Statement::CreateRefIndex { entity, .. }
        | Statement::AddColumn { entity, .. }
        | Statement::Insert { entity, .. }
        | Statement::Update { entity, .. }
        | Statement::Delete { entity, .. }
        | Statement::Count { entity, .. } => *entity,
        Statement::Select(select) => select.entity,
        Statement::DropTable { name } => return name.clone(),
        Statement::DropIndex { .. } => return String::new(),
        Statement::MetaInit | Statement::MetaGet | Statement::MetaPut { .. } => return "_cascabel_meta".to_string(),
    };
    match schema.entity(index) {
        Some(def) => def.name.clone(),
        None => String::new(),
    }
}

/// "e.f1, e.f2" -> (e, [f1, f2])
fn parse_columns(list: &str) -> (String, Vec<String>) {
    let mut entity = String::new();
    let mut fields = Vec::new();
    for part in list.split(", ") {
        match part.split_once('.') {
            Some((e, f)) => {
                if entity.is_empty() {
                    entity = e.to_string();
                }
                fields.push(f.to_string());
            }
            None => fields.push(part.to_string()),
        }
    }
    (entity, fields)
}

fn find_entity<'a>(schema: &'a Schema, name: &str) -> Option<&'a EntityDef> {
    match schema.find(name) {
        Some(i) => schema.entity(i).map(|d| &**d),
        None => None,
    }
}

/// The `uq_..` name of the unique whose field list is exactly `fields`, if any.
fn unique_name(def: &EntityDef, fields: &[String]) -> String {
    for (u, unique) in def.uniques.iter().enumerate() {
        if unique.fields.len() != fields.len() {
            continue;
        }
        let mut all = true;
        for (k, f) in unique.fields.iter().enumerate() {
            let name = match def.fields.get(*f) {
                Some(fd) => &fd.name,
                None => {
                    all = false;
                    break;
                }
            };
            if *name != fields[k] {
                all = false;
                break;
            }
        }
        if all {
            return unique_index_name(def, u);
        }
    }
    String::new()
}

/// The entity that declares the `cf_..` or `ck_..` constraint `name`.
fn check_owner(schema: &Schema, name: &str) -> Option<String> {
    for e in 0..schema.len() {
        let def = match schema.entity(e) {
            Some(d) => d,
            None => continue,
        };
        for f in 0..def.fields.len() {
            if field_check_name(def, f) == name {
                return Some(def.name.clone());
            }
        }
        for k in 0..def.checks.len() {
            if entity_check_name(def, k) == name {
                return Some(def.name.clone());
            }
        }
    }
    None
}

/// Maps an SQLite error (extended code and message) to `DbError` (DESIGN 5.1, 6.2).
fn map_error(code: c_int, message: String, schema: &Schema, statement: Option<&Statement>) -> DbError {
    let primary = code & 0xff;
    if primary == SQLITE_BUSY || primary == SQLITE_LOCKED {
        return DbError::Busy;
    }
    if primary != SQLITE_CONSTRAINT {
        return DbError::Io(message);
    }
    let entity = match statement {
        Some(s) => statement_entity(schema, s),
        None => String::new(),
    };
    let after = |prefix: &str| -> Option<String> {
        message.find(prefix).map(|at| message[at + prefix.len()..].to_string())
    };
    if code == SQLITE_CONSTRAINT_UNIQUE || code == SQLITE_CONSTRAINT_PRIMARYKEY {
        let (table, fields) = match after("constraint failed: ") {
            Some(list) => parse_columns(&list),
            None => (entity.clone(), Vec::new()),
        };
        let name = match find_entity(schema, &table) {
            Some(def) => unique_name(def, &fields),
            None => String::new(),
        };
        return DbError::Constraint { kind: ConstraintKind::Unique, entity: table, name };
    }
    if code == SQLITE_CONSTRAINT_CHECK {
        let name = after("CHECK constraint failed: ").unwrap_or_default();
        // A check can fail in another table than the statement's (a SET NULL action), so
        // find the entity that owns the constraint name.
        let owner = check_owner(schema, &name).unwrap_or(entity);
        return DbError::Constraint { kind: ConstraintKind::Check, entity: owner, name };
    }
    if code == SQLITE_CONSTRAINT_NOTNULL {
        let (table, fields) = match after("NOT NULL constraint failed: ") {
            Some(list) => parse_columns(&list),
            None => (entity.clone(), Vec::new()),
        };
        let name = fields.into_iter().next().unwrap_or_default();
        return DbError::Constraint { kind: ConstraintKind::NotNull, entity: table, name };
    }
    if code == SQLITE_CONSTRAINT_FOREIGNKEY || code == SQLITE_CONSTRAINT_TRIGGER {
        return DbError::Constraint { kind: ConstraintKind::ForeignKey, entity, name: String::new() };
    }
    if code == SQLITE_CONSTRAINT_DATATYPE {
        // Reported as the field's CHECK, as the in-memory backend does (README, deviations).
        let (table, fields) = match after(" column ") {
            Some(list) => parse_columns(&list),
            None => (entity.clone(), Vec::new()),
        };
        let name = match (find_entity(schema, &table), fields.first()) {
            (Some(def), Some(f)) => match field_index(def, f) {
                Some(i) => field_check_name(def, i),
                None => String::new(),
            },
            _ => String::new(),
        };
        return DbError::Constraint { kind: ConstraintKind::Check, entity: table, name };
    }
    DbError::Io(message)
}

/// Copies a TEXT (`text`) or BLOB column of the current row out of SQLite. The length comes
/// first (`sqlite3_column_bytes`, through cascabel_sqlite_column_bytes, gives a TEXT column's UTF-8 length without converting it, as
/// the database encoding is UTF-8); the C copy then writes at most that many bytes.
fn column_copy(stmt: u64, column: c_int, text: bool) -> Result<Vec<u8>, DbError> {
    if stmt == 0 || column < 0 {
        return Err(misuse("no prepared statement"));
    }
    let bytes = unsafe { cascabel_sqlite_column_bytes(stmt, column) };
    let len = usize::try_from(bytes).unwrap_or(0);
    let mut buffer = vec![0u8; len];
    let written = if text {
        unsafe { cascabel_sqlite_column_text(stmt, column, &mut buffer) }
    } else {
        unsafe { cascabel_sqlite_column_blob(stmt, column, &mut buffer) }
    };
    if written != len {
        // SQLite gave no bytes (out of memory) or fewer than it said: an error, never padding.
        return Err(DbError::Io("a column's value could not be read".to_string()));
    }
    Ok(buffer)
}

/// What a step loop should collect.
enum Collect {
    Nothing,
    Rows,
}

impl SqliteConn {
    fn open(config: &SqliteConfig, mode: OpenMode) -> Result<SqliteConn, DbError> {
        let mut path: Vec<u8> = config.path.as_bytes().to_vec();
        if path.contains(&0) {
            return Err(DbError::Io("database path contains a NUL byte".to_string()));
        }
        path.push(0);
        let mut db: u64 = 0;
        let rc = match mode {
            OpenMode::ReadWrite => unsafe { cascabel_sqlite_open(&path, &mut db, OPEN_READ_WRITE) },
            OpenMode::ReadOnly => unsafe { cascabel_sqlite_open(&path, &mut db, OPEN_READ_ONLY) },
        };
        if rc != SQLITE_OK {
            let message = if db == 0 { format!("cannot open {} (code {})", config.path, rc) } else { error_message(db) };
            if db != 0 {
                unsafe { cascabel_sqlite_close(db) };
            }
            return Err(DbError::Io(message));
        }
        if db == 0 {
            // The C side writes an id whenever it returns SQLITE_OK; checked, not assumed.
            return Err(DbError::Io(format!("cannot open {} (no handle)", config.path)));
        }
        let millis = c_int::try_from(config.busy_timeout_ms).unwrap_or(c_int::MAX);
        unsafe {
            cascabel_sqlite_extended_result_codes(db, 1);
            cascabel_sqlite_busy_timeout(db, millis);
        }
        let mut conn = SqliteConn {
            db,
            mode,
            tx: None,
            lost: false,
            unfinished: false,
            code: SQLITE_OK,
            cache: StatementCache { entries: Vec::new(), capacity: config.statement_cache, clock: 0 },
        };
        // `conn` closes the handle on drop if a pragma fails.
        let empty = Schema::empty();
        if mode == OpenMode::ReadWrite {
            conn.fixed(&empty, "PRAGMA journal_mode=WAL")?;
        }
        conn.fixed(&empty, "PRAGMA synchronous=NORMAL")?;
        conn.fixed(&empty, "PRAGMA foreign_keys=ON")?;
        if mode == OpenMode::ReadOnly {
            conn.fixed(&empty, "PRAGMA query_only=ON")?;
        }
        Ok(conn)
    }

    fn last_error(&self) -> (c_int, String) {
        let db = self.db;
        if db == 0 {
            return (SQLITE_MISUSE, "connection is closed".to_string());
        }
        let code = unsafe { cascabel_sqlite_extended_errcode(db) };
        (code, error_message(db))
    }

    /// Runs one fixed, parameterless text (a pragma or transaction control) to completion.
    fn fixed(&mut self, schema: &Schema, sql: &str) -> Result<(), DbError> {
        self.run(schema, None, sql, &[], false, Collect::Nothing).map(|_| ())
    }

    /// Runs one statement of the caller. Refused in a `lost` transaction. If it fails inside a
    /// transaction, the transaction is lost when SQLite documents that it may have ended it, and
    /// otherwise when SQLite does not say that it is still open. If it is, it goes on. SQLite has
    /// undone what the statement did, with a limit for SQL that writes several rows (README, "Errors
    /// inside a transaction").
    fn statement(&mut self, schema: &Schema, statement: Option<&Statement>, sql: &str, params: &[Value], cache: bool, collect: Collect) -> Result<Vec<Vec<Value>>, DbError> {
        if self.lost {
            return Err(rolled_back());
        }
        self.finish()?;
        let result = self.run(schema, statement, sql, params, cache, collect);
        if result.is_err() && self.tx.is_some() && (may_end_transaction(self.code) || !self.still_open()) {
            self.give_up();
        }
        result
    }

    /// Is SQLite in a transaction? BEGIN inside one is an error that changes nothing. If it succeeds,
    /// the transaction was gone (a table or a trigger that another program made can say ROLLBACK, and
    /// SQLite 3.55.0 rolls back when a statement writes one row that is too big in all and keeps no
    /// statement journal), and the caller ends the new one with `give_up`. Any other answer counts as no.
    fn still_open(&mut self) -> bool {
        says_open(&self.fixed(&Schema::empty(), "BEGIN"))
    }

    /// The caller's transaction cannot go on: ends it in SQLite, if SQLite has not. `tx` stays set
    /// until the caller ends the transaction too: without it, the caller's next statement would
    /// run, and commit, on its own.
    fn give_up(&mut self) {
        self.lost = true;
        let _ = self.end();
    }

    /// Sends ROLLBACK. That there is no transaction is no error: SQLite may have rolled back on its own.
    fn end(&mut self) -> Result<(), DbError> {
        let result = match self.fixed(&Schema::empty(), "ROLLBACK") {
            Err(DbError::Io(message)) if message.contains("no transaction is active") => Ok(()),
            other => other,
        };
        self.unfinished = result.is_err();
        result
    }

    /// Sends a ROLLBACK that failed again, so that nothing joins the transaction it should have ended.
    fn finish(&mut self) -> Result<(), DbError> {
        if self.unfinished { self.end() } else { Ok(()) }
    }

    fn prepare(&mut self, schema: &Schema, statement: Option<&Statement>, sql: &str) -> Result<u64, DbError> {
        to_c_int(sql.len())?;
        let db = self.db;
        if db == 0 {
            return Err(misuse("connection is closed"));
        }
        let mut stmt: u64 = 0;
        let rc = unsafe { cascabel_sqlite_prepare(db, sql.as_bytes(), &mut stmt) };
        if rc != SQLITE_OK {
            let (code, message) = self.last_error();
            self.code = code;
            finalize(stmt);
            return Err(map_error(code, message, schema, statement));
        }
        if stmt == 0 {
            return Err(misuse("empty SQL text"));
        }
        Ok(stmt)
    }

    fn bind(&mut self, stmt: u64, params: &[Value]) -> Result<(), DbError> {
        if stmt == 0 {
            return Err(misuse("no prepared statement"));
        }
        for (i, value) in params.iter().enumerate() {
            let index = to_c_int(i + 1)?;
            let rc = unsafe {
                match value {
                    Value::Null => cascabel_sqlite_bind_null(stmt, index),
                    Value::Int(v) => cascabel_sqlite_bind_int64(stmt, index, *v),
                    Value::Real(x) => cascabel_sqlite_bind_double(stmt, index, *x),
                    // A slice's address is never null, even when empty, so an empty text or
                    // blob binds as empty and not as NULL. Lengths past 2^31 - 1 are refused
                    // here, as they were when the length crossed as a C int.
                    Value::Text(s) => {
                        to_c_int(s.len())?;
                        cascabel_sqlite_bind_text(stmt, index, s.as_bytes())
                    }
                    Value::Blob(b) => {
                        to_c_int(b.len())?;
                        cascabel_sqlite_bind_blob(stmt, index, b.as_slice())
                    }
                }
            };
            if rc != SQLITE_OK {
                let (code, message) = self.last_error();
                self.code = code;
                return Err(DbError::Io(message));
            }
        }
        Ok(())
    }

    fn read_row(&self, stmt: u64) -> Result<Vec<Value>, DbError> {
        if stmt == 0 {
            return Err(misuse("no prepared statement"));
        }
        let n = unsafe { cascabel_sqlite_column_count(stmt) };
        let mut row = Vec::new();
        let mut i: c_int = 0;
        while i < n {
            let value = unsafe {
                match cascabel_sqlite_column_type(stmt, i) {
                    SQLITE_INTEGER => Value::Int(cascabel_sqlite_column_int64(stmt, i)),
                    SQLITE_FLOAT => Value::Real(cascabel_sqlite_column_double(stmt, i)),
                    SQLITE_TEXT => match String::from_utf8(column_copy(stmt, i, true)?) {
                        Ok(s) => Value::Text(s),
                        Err(_) => return Err(DbError::Corrupt("stored text is not UTF-8".to_string())),
                    },
                    SQLITE_BLOB => Value::Blob(column_copy(stmt, i, false)?),
                    _ => Value::Null,
                }
            };
            row.push(value);
            i += 1;
        }
        Ok(row)
    }

    /// Prepares (or reuses), binds, steps to completion, and always resets. The error code
    /// is taken after `reset`, which is where SQLite reports a failed step's real code.
    fn run(&mut self, schema: &Schema, statement: Option<&Statement>, sql: &str, params: &[Value], cache: bool, collect: Collect) -> Result<Vec<Vec<Value>>, DbError> {
        self.code = SQLITE_OK;
        let cached = if cache { self.cache.get(sql) } else { None };
        let (stmt, keep) = match cached {
            Some(s) => (s, true),
            None => {
                let s = self.prepare(schema, statement, sql)?;
                let keep = cache && self.cache.put(sql, s);
                (s, keep)
            }
        };
        if stmt == 0 {
            // Never: prepare returns only a non-zero statement, and only those are cached.
            return Err(misuse("no prepared statement"));
        }
        let result = self.step_all(schema, statement, stmt, params, collect);
        unsafe {
            cascabel_sqlite_reset(stmt);
            cascabel_sqlite_clear_bindings(stmt);
        }
        if !keep {
            finalize(stmt);
        }
        result
    }

    fn step_all(&mut self, schema: &Schema, statement: Option<&Statement>, stmt: u64, params: &[Value], collect: Collect) -> Result<Vec<Vec<Value>>, DbError> {
        if stmt == 0 {
            return Err(misuse("no prepared statement"));
        }
        self.bind(stmt, params)?;
        let mut rows = Vec::new();
        loop {
            let rc = unsafe { cascabel_sqlite_step(stmt) };
            if rc == SQLITE_ROW {
                if let Collect::Rows = collect {
                    match self.read_row(stmt) {
                        Ok(row) => rows.push(row),
                        Err(e) => {
                            if let DbError::Io(_) = e {
                                self.code = SQLITE_NOMEM; // too few bytes for a column (`column_copy`)
                            }
                            return Err(e);
                        }
                    }
                }
                continue;
            }
            if rc == SQLITE_DONE {
                return Ok(rows);
            }
            unsafe { cascabel_sqlite_reset(stmt) };
            let (code, message) = self.last_error();
            self.code = code;
            return Err(map_error(code, message, schema, statement));
        }
    }
}

/// Migration support (`migration.rs`): the SQL here comes only from a `db_query::evolve::Plan`
/// or from the fixed texts in `migration.rs`. Crate-private, so no public interface takes SQL.
impl SqliteConn {
    pub(crate) fn open_path(path: &str, mode: OpenMode) -> Result<SqliteConn, DbError> {
        SqliteConn::open(&SqliteConfig { path: path.to_string(), busy_timeout_ms: 5000, statement_cache: 16 }, mode)
    }

    /// Runs one statement to completion, uncached; clears the statement cache (it may be DDL).
    pub(crate) fn raw_execute(&mut self, sql: &str, params: &[Value]) -> Result<(), DbError> {
        let empty = Schema::empty();
        let result = self.statement(&empty, None, sql, params, false, Collect::Nothing);
        self.cache.clear();
        result.map(|_| ())
    }

    /// Runs one query, uncached, and returns its rows.
    pub(crate) fn raw_query(&mut self, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>, DbError> {
        let empty = Schema::empty();
        self.statement(&empty, None, sql, params, false, Collect::Rows)
    }
}

impl Drop for SqliteConn {
    fn drop(&mut self) {
        self.cache.clear();
        let db = self.db;
        if db != 0 {
            unsafe { cascabel_sqlite_close(db) };
            self.db = 0;
        }
    }
}

impl Connection for SqliteConn {
    fn execute(&mut self, schema: &Schema, statement: &Statement) -> Result<Outcome, DbError> {
        statement_check(schema, statement)?;
        if is_query(statement) {
            return Err(misuse("execute called with a query statement"));
        }
        if self.mode == OpenMode::ReadOnly {
            return Err(misuse("write statement on a read-only connection"));
        }
        if self.tx == Some(TxMode::Read) {
            return Err(misuse("write statement in a read transaction"));
        }
        let rendered = render(schema, statement)?;
        let ddl = is_ddl(statement);
        let result = self.statement(schema, Some(statement), &rendered.sql, &rendered.params, !ddl, Collect::Nothing);
        if ddl {
            // Cached statements would only be re-prepared by SQLite; drop them instead.
            self.cache.clear();
        }
        result?;
        if ddl {
            return Ok(Outcome { changed: 0, last_id: 0 });
        }
        let db = self.db;
        if db == 0 {
            return Err(misuse("connection is closed"));
        }
        let changed = unsafe { cascabel_sqlite_changes(db) };
        let last_id = if matches!(statement, Statement::Insert { .. }) { unsafe { cascabel_sqlite_last_insert_rowid(db) } } else { 0 };
        Ok(Outcome { changed: u64::try_from(changed).unwrap_or(0), last_id })
    }

    fn query(&mut self, schema: &Schema, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
        statement_check(schema, statement)?;
        if !is_query(statement) {
            return Err(misuse("query called with a statement that is not a query"));
        }
        if let Statement::MetaGet = statement {
            // Before MetaInit the table does not exist: zero rows, not an error.
            let probe = "SELECT count(*) FROM \"sqlite_master\" WHERE \"type\" = 'table' AND \"name\" = '_cascabel_meta'";
            let found = self.statement(schema, None, probe, &[], true, Collect::Rows)?;
            let exists = matches!(found.first().and_then(|r| r.first()), Some(Value::Int(n)) if *n > 0);
            if !exists {
                return Ok(Vec::new());
            }
        }
        let rendered = render(schema, statement)?;
        self.statement(schema, Some(statement), &rendered.sql, &rendered.params, true, Collect::Rows)
    }

    fn begin(&mut self, mode: TxMode) -> Result<(), DbError> {
        if self.tx.is_some() {
            return Err(misuse("begin inside a transaction"));
        }
        self.finish()?;
        let empty = Schema::empty();
        match mode {
            TxMode::Read => {
                self.fixed(&empty, "BEGIN DEFERRED")?;
                // Start the read now, so the snapshot is pinned at `begin` (as MemBackend's is).
                if let Err(e) = self.run(&empty, None, "SELECT count(*) FROM \"sqlite_master\"", &[], true, Collect::Rows) {
                    let _ = self.end();
                    return Err(e);
                }
            }
            TxMode::Write => {
                if self.mode == OpenMode::ReadOnly {
                    return Err(misuse("write transaction on a read-only connection"));
                }
                self.fixed(&empty, "BEGIN IMMEDIATE")?;
            }
        }
        self.tx = Some(mode);
        Ok(())
    }

    fn commit(&mut self) -> Result<(), DbError> {
        if self.tx.is_none() {
            return Err(misuse("commit outside a transaction"));
        }
        if self.lost {
            // Nothing is left to commit, and no COMMIT is sent.
            self.tx = None;
            self.lost = false;
            let _ = self.finish(); // the caller gets the same answer; a failure stays marked
            return Err(rolled_back());
        }
        let empty = Schema::empty();
        match self.fixed(&empty, "COMMIT") {
            Ok(()) => {
                self.tx = None;
                Ok(())
            }
            Err(DbError::Busy) => Err(DbError::Busy), // the transaction stays open
            Err(e) => {
                let _ = self.end();
                self.tx = None;
                Err(e)
            }
        }
    }

    fn rollback(&mut self) -> Result<(), DbError> {
        if self.tx.is_none() {
            return Err(misuse("rollback outside a transaction"));
        }
        self.tx = None;
        if self.lost {
            self.lost = false;
            return self.finish(); // `give_up` has sent ROLLBACK; again only if that failed
        }
        self.end()
    }

    fn in_transaction(&self) -> bool {
        self.tx.is_some()
    }
}
