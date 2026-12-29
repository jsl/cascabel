//! Self-check for db_runtime: queue and ticket behaviour under threads, backoff values, and
//! the pool against a scripted fake backend (Busy counts at begin/commit, an in-memory table
//! with WAL-like snapshots): retry, rollback on error and on rule failure, back-pressure,
//! shutdown, and a mixed read/write stress run with a final count check.
//!
//! `self_check()` returns one line per FAILED check; empty means all passed.

use crate::{backoff_ms, ticket, BoundedQueue, Db, PoolConfig, RetryPolicy, Ticket, TxError, TxFailure};
use db_query::{
    describe, Backend, Col, Connection, DbError, Filter, MigratePolicy, OpenMode, Outcome, Statement, StoreRule,
    TxMode,
};
use db_schema::{CmpOp, Changeset, EntityDef, FieldDef, FieldType, Schema, ValidRow, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------
// Bookkeeping

struct Checks {
    total: usize,
    failures: Vec<String>,
}

impl Checks {
    fn check(&mut self, name: &str, ok: bool) {
        self.total += 1;
        if !ok {
            self.failures.push(String::from(name));
        }
    }
    fn check_detail(&mut self, name: &str, ok: bool, detail: String) {
        self.total += 1;
        if !ok {
            let mut line = String::from(name);
            line.push_str(": ");
            line.push_str(&detail);
            self.failures.push(line);
        }
    }
}

fn is_closed<R>(result: &Result<R, DbError>) -> bool {
    matches!(result, Err(DbError::Closed))
}

fn err_text<R>(result: &Result<R, DbError>) -> String {
    match result {
        Ok(_) => String::from("Ok"),
        Err(error) => describe(error),
    }
}

// ---------------------------------------------------------------------------------------
// The test schema: one entity `item` with a text field `name` (generic, not the example).

const ITEM: usize = 0;
const ITEM_NAME: usize = 0;

fn test_schema() -> Schema {
    let item = EntityDef {
        name: String::from("item"),
        fields: vec![FieldDef {
            name: String::from("name"),
            ty: FieldType::Text { min_len: 1, max_len: 40 },
            nullable: false,
            default: None,
        }],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    match Schema::new(vec![item]) {
        Ok(schema) => schema,
        Err(_) => Schema::empty(),
    }
}

fn item_row(schema: &Schema, name: &str) -> Option<ValidRow> {
    let def = schema.entity(ITEM)?;
    let mut changes = Changeset::for_insert(def);
    changes.put(ITEM_NAME, Value::Text(String::from(name)));
    changes.validate().ok()
}

// ---------------------------------------------------------------------------------------
// A scripted fake backend. One committed table set; a Write transaction works on a private
// copy published at commit; a Read transaction pins the committed state at begin. At most
// one Write transaction exists; a second begin(Write) is Busy (WAL's single writer).

#[derive(Clone)]
struct Tables {
    rows: BTreeMap<usize, BTreeMap<i64, Vec<Value>>>,
    next_id: BTreeMap<usize, i64>,
    meta: Option<String>,
}

impl Tables {
    fn new() -> Tables {
        Tables { rows: BTreeMap::new(), next_id: BTreeMap::new(), meta: None }
    }
}

struct FakeDb {
    committed: Tables,
    writer_active: bool,
    busy_write_begins: u32,
    busy_read_begins: u32,
    busy_commits: u32,
    busy_every_write: u64,
    write_begins: u64,
    read_begins: u64,
    commits: u64,
    rollbacks: u64,
    conns_dropped: u64,
    // Lost sessions: a connection opened in an earlier epoch is dead for good.
    epoch: u64,
    down: bool,              // connect is refused
    lose_commit_reply: bool, // the next write commit is applied, then every session is lost
    refuse_commit: bool,     // the next write commit is refused and rolled back; the session stays
    lose_at_begin: bool,     // every begin loses its session: connects succeed, no work does
    refuse_reset: bool,      // reset_session fails; the session would still work
    resets: Vec<bool>,       // for each reset, whether the connection was in a transaction
    connects: u64,
    refused: u64,
    most_open: u64,
}

impl FakeDb {
    /// The server ends every session; an open write transaction is rolled back there.
    fn lose_sessions(&mut self) {
        self.epoch += 1;
        self.writer_active = false;
    }
}

#[derive(Clone)]
struct FakeBackend {
    db: Arc<Mutex<FakeDb>>,
}

impl FakeBackend {
    fn new() -> FakeBackend {
        FakeBackend {
            db: Arc::new(Mutex::new(FakeDb {
                committed: Tables::new(),
                writer_active: false,
                busy_write_begins: 0,
                busy_read_begins: 0,
                busy_commits: 0,
                busy_every_write: 0,
                write_begins: 0,
                read_begins: 0,
                commits: 0,
                rollbacks: 0,
                conns_dropped: 0,
                epoch: 0,
                down: false,
                lose_commit_reply: false,
                refuse_commit: false,
                lose_at_begin: false,
                refuse_reset: false,
                resets: Vec::new(),
                connects: 0,
                refused: 0,
                most_open: 0,
            })),
        }
    }
    fn with<T>(&self, f: impl FnOnce(&mut FakeDb) -> T) -> T {
        let mut db = self.db.lock().unwrap();
        f(&mut db)
    }
}

struct FakeConn {
    db: Arc<Mutex<FakeDb>>,
    mode: OpenMode,
    tx: Option<(TxMode, Tables)>,
    epoch: u64,
}

impl FakeConn {
    fn lost(&self) -> bool {
        self.db.lock().unwrap().epoch != self.epoch
    }
    fn alive(&self) -> Result<(), DbError> {
        if self.lost() { Err(session_lost()) } else { Ok(()) }
    }
}

fn session_lost() -> DbError {
    DbError::Io(String::from("the database connection is broken"))
}

impl Drop for FakeConn {
    fn drop(&mut self) {
        let mut db = self.db.lock().unwrap();
        if let Some((TxMode::Write, _)) = self.tx {
            if db.epoch == self.epoch {
                db.writer_active = false;
            }
        }
        db.conns_dropped += 1;
    }
}

impl Backend for FakeBackend {
    type Conn = FakeConn;
    fn connect(&self, mode: OpenMode) -> Result<FakeConn, DbError> {
        let mut db = self.db.lock().unwrap();
        if db.down {
            db.refused += 1;
            return Err(DbError::Io(String::from("cannot connect to the database server")));
        }
        db.connects += 1;
        let open = db.connects - db.conns_dropped;
        if open > db.most_open {
            db.most_open = open;
        }
        Ok(FakeConn { db: self.db.clone(), mode, tx: None, epoch: db.epoch })
    }
}

fn cmp_values(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Some(x.cmp(y)),
        (Value::Text(x), Value::Text(y)) => Some(x.as_bytes().cmp(y.as_bytes())),
        _ => None,
    }
}

fn op_holds(op: CmpOp, ordering: std::cmp::Ordering) -> bool {
    use std::cmp::Ordering::{Equal, Greater, Less};
    match op {
        CmpOp::Eq => ordering == Equal,
        CmpOp::Ne => ordering != Equal,
        CmpOp::Lt => ordering == Less,
        CmpOp::Le => ordering != Greater,
        CmpOp::Gt => ordering == Greater,
        CmpOp::Ge => ordering != Less,
    }
}

fn column(col: &Col, id: i64, values: &[Value]) -> Value {
    match col {
        Col::Id => Value::Int(id),
        Col::Field(i) => values.get(*i).cloned().unwrap_or(Value::Null),
    }
}

/// Two-valued approximation of the filter rules; enough for the fake.
fn filter_matches(filter: &Filter, id: i64, values: &[Value]) -> bool {
    match filter {
        Filter::All => true,
        Filter::Cmp { col, op, value } => match cmp_values(&column(col, id, values), value) {
            Some(ordering) => op_holds(*op, ordering),
            None => false,
        },
        Filter::In { col, values: options } => {
            let v = column(col, id, values);
            options.iter().any(|o| cmp_values(&v, o) == Some(std::cmp::Ordering::Equal))
        }
        Filter::IsNull(col) => matches!(column(col, id, values), Value::Null),
        Filter::NotNull(col) => !matches!(column(col, id, values), Value::Null),
        Filter::And(parts) => parts.iter().all(|p| filter_matches(p, id, values)),
        Filter::Or(parts) => parts.iter().any(|p| filter_matches(p, id, values)),
        Filter::Not(inner) => !filter_matches(inner, id, values),
    }
}

fn is_write(statement: &Statement) -> bool {
    !matches!(statement, Statement::MetaGet | Statement::Select(_) | Statement::Count { .. })
}

fn apply_write(tables: &mut Tables, statement: &Statement) -> Result<Outcome, DbError> {
    match statement {
        Statement::Insert { entity, values } => {
            let next = tables.next_id.entry(*entity).or_insert(1);
            let id = *next;
            *next += 1;
            tables.rows.entry(*entity).or_default().insert(id, values.clone());
            Ok(Outcome { changed: 1, last_id: id })
        }
        Statement::Update { entity, id, values } => {
            let table = tables.rows.entry(*entity).or_default();
            match table.get_mut(id) {
                Some(row) => {
                    *row = values.clone();
                    Ok(Outcome { changed: 1, last_id: 0 })
                }
                None => Ok(Outcome { changed: 0, last_id: 0 }),
            }
        }
        Statement::Delete { entity, filter } => {
            let table = tables.rows.entry(*entity).or_default();
            let doomed: Vec<i64> = table.iter().filter(|(id, v)| filter_matches(filter, **id, v)).map(|(id, _)| *id).collect();
            for id in &doomed {
                table.remove(id);
            }
            Ok(Outcome { changed: doomed.len() as u64, last_id: 0 })
        }
        Statement::MetaPut { body } => {
            tables.meta = Some(body.clone());
            Ok(Outcome { changed: 1, last_id: 0 })
        }
        // DDL and MetaInit: tables are created lazily, so these are no-ops here.
        _ => Ok(Outcome { changed: 0, last_id: 0 }),
    }
}

fn run_query(tables: &Tables, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
    match statement {
        Statement::MetaGet => Ok(match &tables.meta {
            Some(body) => vec![vec![Value::Text(body.clone())]],
            None => Vec::new(),
        }),
        Statement::Count { entity, filter } => {
            let n = match tables.rows.get(entity) {
                Some(table) => table.iter().filter(|(id, v)| filter_matches(filter, **id, v)).count(),
                None => 0,
            };
            Ok(vec![vec![Value::Int(n as i64)]])
        }
        Statement::Select(select) => {
            let mut out = Vec::new();
            if let Some(table) = tables.rows.get(&select.entity) {
                for (id, values) in table.iter() {
                    if filter_matches(&select.filter, *id, values) {
                        let mut row = vec![Value::Int(*id)];
                        row.extend(values.iter().cloned());
                        out.push(row);
                    }
                }
            }
            let skip = select.offset as usize;
            let out: Vec<Vec<Value>> = out.into_iter().skip(skip).collect();
            Ok(match select.limit {
                Some(limit) => out.into_iter().take(limit as usize).collect(),
                None => out,
            })
        }
        _ => Err(DbError::Misuse(String::from("not a query"))),
    }
}

impl Connection for FakeConn {
    fn execute(&mut self, _schema: &Schema, statement: &Statement) -> Result<Outcome, DbError> {
        self.alive()?;
        if !is_write(statement) {
            return Err(DbError::Misuse(String::from("execute with a query")));
        }
        if matches!(self.mode, OpenMode::ReadOnly) {
            return Err(DbError::Misuse(String::from("write on a read-only connection")));
        }
        match &mut self.tx {
            Some((TxMode::Read, _)) => Err(DbError::Misuse(String::from("write in a read transaction"))),
            Some((TxMode::Write, tables)) => apply_write(tables, statement),
            None => {
                let mut db = self.db.lock().unwrap();
                if db.writer_active {
                    return Err(DbError::Busy);
                }
                apply_write(&mut db.committed, statement)
            }
        }
    }

    fn query(&mut self, _schema: &Schema, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
        self.alive()?;
        if is_write(statement) {
            return Err(DbError::Misuse(String::from("query with a write")));
        }
        match &self.tx {
            Some((_, tables)) => run_query(tables, statement),
            None => {
                let db = self.db.lock().unwrap();
                run_query(&db.committed, statement)
            }
        }
    }

    fn begin(&mut self, mode: TxMode) -> Result<(), DbError> {
        if self.tx.is_some() {
            return Err(DbError::Misuse(String::from("begin inside a transaction")));
        }
        self.alive()?;
        let mut db = self.db.lock().unwrap();
        if db.lose_at_begin {
            db.lose_sessions();
            return Err(session_lost());
        }
        match mode {
            TxMode::Read => {
                db.read_begins += 1;
                if db.busy_read_begins > 0 {
                    db.busy_read_begins -= 1;
                    return Err(DbError::Busy);
                }
            }
            TxMode::Write => {
                if matches!(self.mode, OpenMode::ReadOnly) {
                    return Err(DbError::Misuse(String::from("write transaction on a read-only connection")));
                }
                db.write_begins += 1;
                if db.busy_write_begins > 0 {
                    db.busy_write_begins -= 1;
                    return Err(DbError::Busy);
                }
                if db.busy_every_write > 0 && db.write_begins % db.busy_every_write == 0 {
                    return Err(DbError::Busy);
                }
                if db.writer_active {
                    return Err(DbError::Busy);
                }
                db.writer_active = true;
            }
        }
        let snapshot = db.committed.clone();
        self.tx = Some((mode, snapshot));
        Ok(())
    }

    fn commit(&mut self) -> Result<(), DbError> {
        if self.lost() {
            self.tx = None;
            return Err(session_lost());
        }
        let mut db = self.db.lock().unwrap();
        match self.tx.take() {
            None => Err(DbError::Misuse(String::from("commit outside a transaction"))),
            Some((TxMode::Read, _)) => {
                db.commits += 1;
                Ok(())
            }
            Some((TxMode::Write, tables)) => {
                if db.refuse_commit {
                    db.refuse_commit = false;
                    db.writer_active = false;
                    return Err(DbError::Io(String::from("disk full")));
                }
                if db.busy_commits > 0 {
                    db.busy_commits -= 1;
                    // As SQLite: a Busy commit leaves the transaction open.
                    self.tx = Some((TxMode::Write, tables));
                    return Err(DbError::Busy);
                }
                db.committed = tables;
                db.writer_active = false;
                db.commits += 1;
                if db.lose_commit_reply {
                    db.lose_commit_reply = false;
                    db.lose_sessions();
                    return Err(session_lost());
                }
                Ok(())
            }
        }
    }

    fn rollback(&mut self) -> Result<(), DbError> {
        if self.lost() {
            self.tx = None;
            return Err(session_lost());
        }
        let mut db = self.db.lock().unwrap();
        match self.tx.take() {
            None => Err(DbError::Misuse(String::from("rollback outside a transaction"))),
            Some((mode, _)) => {
                if matches!(mode, TxMode::Write) {
                    db.writer_active = false;
                }
                db.rollbacks += 1;
                Ok(())
            }
        }
    }

    fn in_transaction(&self) -> bool {
        self.tx.is_some()
    }

    fn is_broken(&self) -> bool {
        self.lost()
    }

    fn reset_session(&mut self) -> Result<(), DbError> {
        let inside = self.tx.is_some();
        let mut db = self.db.lock().unwrap();
        db.resets.push(inside);
        if db.refuse_reset { Err(DbError::Io(String::from("no reset"))) } else { Ok(()) }
    }
}

fn config(readers: usize, queue_bound: usize, max_attempts: u32) -> PoolConfig {
    PoolConfig {
        readers,
        queue_bound,
        stack_bytes: 512 * 1024,
        retry: RetryPolicy { max_attempts, base_delay_ms: 1, max_delay_ms: 2 },
    }
}

fn open(backend: &FakeBackend, rules: Vec<StoreRule<FakeConn>>, config: PoolConfig) -> Option<Db<FakeBackend>> {
    Db::open(backend.clone(), test_schema(), rules, config).ok()
}

fn count_items(db: &Db<FakeBackend>) -> Result<u64, DbError> {
    db.read(|tx| tx.count(ITEM, Filter::All))
}

fn insert_named(db: &mut Db<FakeBackend>, name: &str) -> Result<i64, DbError> {
    match item_row(db.schema(), name) {
        Some(row) => db.transaction(move |tx| tx.insert(&row)),
        None => Err(DbError::Misuse(String::from("test row did not validate"))),
    }
}

fn at_most_two(conn: &mut FakeConn, schema: &Schema) -> Result<bool, DbError> {
    Ok(db_query::store::count(conn, schema, ITEM, Filter::All)? <= 2)
}

/// A gate that a job can block on, and a flag the job raises when it is running.
struct Gate {
    state: Mutex<(bool, bool)>, // (open, started)
    changed: Condvar,
}

impl Gate {
    fn new() -> Arc<Gate> {
        Arc::new(Gate { state: Mutex::new((false, false)), changed: Condvar::new() })
    }
    fn enter_and_wait(&self) {
        let mut state = self.state.lock().unwrap();
        state.1 = true;
        self.changed.notify_all();
        while !state.0 {
            state = self.changed.wait(state).unwrap();
        }
    }
    fn wait_started(&self) {
        let mut state = self.state.lock().unwrap();
        while !state.1 {
            state = self.changed.wait(state).unwrap();
        }
    }
    fn open(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
    }
}

// ---------------------------------------------------------------------------------------
// Checks

fn check_queue(c: &mut Checks) {
    let q: BoundedQueue<u32> = BoundedQueue::new(2);
    c.check("queue: push 1", q.push(1).is_ok());
    c.check("queue: try_push 2", q.try_push(2).is_ok());
    c.check("queue: try_push when full is Err", q.try_push(3) == Err(3));
    c.check("queue: len 2", q.len() == 2);
    c.check("queue: FIFO pop 1", q.pop() == Some(1));
    q.close();
    c.check("queue: closed", q.is_closed());
    c.check("queue: push after close is Err", q.push(4) == Err(4));
    c.check("queue: try_push after close is Err", q.try_push(5) == Err(5));
    c.check("queue: drains after close", q.pop() == Some(2));
    c.check("queue: None once closed and drained", q.pop().is_none());
    let zero: BoundedQueue<u8> = BoundedQueue::new(0);
    c.check("queue: bound 0 holds one item", zero.try_push(1).is_ok() && zero.try_push(2).is_err());

    // Producers and consumers under threads: every item arrives exactly once.
    let q: Arc<BoundedQueue<u64>> = Arc::new(BoundedQueue::new(4));
    let producers: Vec<_> = (0..4u64)
        .map(|p| {
            let q = q.clone();
            thread::spawn(move || {
                for i in 0..500u64 {
                    if q.push(p * 1000 + i).is_err() {
                        return false;
                    }
                }
                true
            })
        })
        .collect();
    let consumers: Vec<_> = (0..3)
        .map(|_| {
            let q = q.clone();
            thread::spawn(move || {
                let (mut sum, mut n) = (0u64, 0u64);
                while let Some(v) = q.pop() {
                    sum += v;
                    n += 1;
                }
                (sum, n)
            })
        })
        .collect();
    let mut pushed_all = true;
    for p in producers {
        pushed_all &= p.join().unwrap_or(false);
    }
    q.close();
    let (mut sum, mut n) = (0u64, 0u64);
    for consumer in consumers {
        let (s, k) = consumer.join().unwrap_or((0, 0));
        sum += s;
        n += k;
    }
    // sum over p of (500 * 1000 p + 0..499) = 1000*500*(0+1+2+3) + 4 * 124750
    let expected: u64 = 1000 * 500 * 6 + 4 * 124_750;
    c.check("queue: threaded producers all pushed", pushed_all);
    c.check_detail("queue: threaded count", n == 2000, n.to_string());
    c.check_detail("queue: threaded sum", sum == expected, sum.to_string());

    // A push blocked on a full queue is released by close with Err.
    let q: Arc<BoundedQueue<u8>> = Arc::new(BoundedQueue::new(1));
    let _ = q.push(1);
    let blocked = {
        let q = q.clone();
        thread::spawn(move || q.push(2).is_err())
    };
    thread::sleep(Duration::from_millis(20));
    q.close();
    c.check("queue: blocked push released by close", blocked.join().unwrap_or(false));

    // A pop blocked on an empty queue is released by close with None.
    let q: Arc<BoundedQueue<u8>> = Arc::new(BoundedQueue::new(1));
    let blocked = {
        let q = q.clone();
        thread::spawn(move || q.pop().is_none())
    };
    thread::sleep(Duration::from_millis(20));
    q.close();
    c.check("queue: blocked pop released by close", blocked.join().unwrap_or(false));
}

fn check_ticket(c: &mut Checks) {
    let (t, r) = ticket::<u32>();
    r.send(Ok(7));
    c.check("ticket: send then wait", matches!(t.wait(), Ok(7)));

    let (t, r) = ticket::<u32>();
    drop(r);
    c.check("ticket: dropped reply resolves Closed", is_closed(&t.wait()));

    let (t, r) = ticket::<u32>();
    let sender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(10));
        r.send(Ok(9));
    });
    c.check("ticket: wait across threads", matches!(t.wait(), Ok(9)));
    let _ = sender.join();

    let (t, r) = ticket::<u32>();
    c.check("ticket: wait_timeout gives Timeout", matches!(t.wait_timeout(10), Err(DbError::Timeout)));
    r.send(Ok(1)); // the late result is discarded, nothing hangs or panics

    let (mut t, r) = ticket::<u32>();
    c.check("ticket: try_take before send is None", t.try_take().is_none());
    c.check("ticket: not ready before send", !t.is_ready());
    r.send(Err(DbError::NotFound));
    c.check("ticket: try_take after send", matches!(t.try_take(), Some(Err(DbError::NotFound))));
    c.check("ticket: spent ticket is Misuse", matches!(t.wait(), Err(DbError::Misuse(_))));

    let (t, r) = ticket::<u32>();
    r.send(Ok(3));
    c.check("ticket: wait_timeout with result ready", matches!(t.wait_timeout(0), Ok(3)));
    c.check("ticket: ready()", matches!(Ticket::ready(Ok::<u8, DbError>(5)).wait(), Ok(5)));
}

fn check_backoff(c: &mut Checks) {
    let p = RetryPolicy { max_attempts: 8, base_delay_ms: 2, max_delay_ms: 200 };
    let got: Vec<u64> = [0u32, 1, 2, 6, 7, 8, 63, 64, 1000].iter().map(|a| backoff_ms(&p, *a)).collect();
    c.check_detail(
        "backoff: 2 ms base, 200 ms cap",
        got == vec![2, 4, 8, 128, 200, 200, 200, 200, 200],
        format!("{got:?}"),
    );
    let zero = RetryPolicy { max_attempts: 1, base_delay_ms: 0, max_delay_ms: 50 };
    c.check("backoff: base 0 is 0", backoff_ms(&zero, 70) == 0);
    let huge = RetryPolicy { max_attempts: 1, base_delay_ms: u64::MAX / 2, max_delay_ms: u64::MAX };
    c.check("backoff: saturates", backoff_ms(&huge, 2) == u64::MAX && backoff_ms(&huge, 0) == u64::MAX / 2);
}

fn check_basic_pool(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(2, 8, 4)) {
        Some(db) => db,
        None => {
            c.check("pool: open", false);
            return;
        }
    };
    let id = insert_named(&mut db, "first");
    c.check_detail("pool: insert returns id 1", matches!(id, Ok(1)), err_text(&id));
    let n = count_items(&db);
    c.check_detail("pool: count after insert", matches!(n, Ok(1)), err_text(&n));
    let got = db.read(|tx| tx.get(ITEM, 1));
    let name_ok = match &got {
        Ok(Some(row)) => row.id() == 1 && matches!(row.values().first(), Some(Value::Text(s)) if s == "first"),
        _ => false,
    };
    c.check("pool: get reads the committed row", name_ok);
    let missing = db.read(|tx| tx.get(ITEM, 99));
    c.check("pool: get of a missing id is None", matches!(missing, Ok(None)));
    let stats = db.stats();
    c.check("pool: stats count reads and transactions", stats.transactions == 1 && stats.reads == 3);
    c.check("pool: schema() is the opened schema", db.schema().find("item") == Some(ITEM));

    // Migration through the writer: first run applies steps, second is a no-op.
    let first = db.migrate(MigratePolicy::Safe);
    c.check_detail("pool: migrate applies steps", matches!(&first, Ok(steps) if !steps.is_empty()), err_text(&first));
    let second = db.migrate(MigratePolicy::Safe);
    c.check_detail("pool: second migrate is empty", matches!(&second, Ok(steps) if steps.is_empty()), err_text(&second));

    // A read transaction cannot write: the reader connection is read-only (and ReadTx has no
    // write methods at all; this checks the fake's own enforcement is reachable).
    let (begins_before, rollbacks_before) = backend.with(|d| (d.read_begins, d.rollbacks));
    let _ = count_items(&db);
    let (begins_after, rollbacks_after) = backend.with(|d| (d.read_begins, d.rollbacks));
    c.check("pool: a read begins once and is rolled back", begins_after == begins_before + 1 && rollbacks_after == rollbacks_before + 1);
    db.shutdown();
}

/// The write capability (`Db`, not `Clone`, writes on `&mut`) and the read-only `DbReader`:
/// what the types refuse is in `broken/`; this checks what they allow behaves.
fn check_capability(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(2, 8, 4)) {
        Some(db) => db,
        None => {
            c.check("capability: open", false);
            return;
        }
    };
    let reader = db.reader();
    let copy = reader.clone();
    c.check("capability: a reader sees no rows yet", matches!(reader.read(|tx| tx.count(ITEM, Filter::All)), Ok(0)));
    let id = insert_named(&mut db, "through the first handle");
    c.check_detail("capability: the first handle writes", matches!(id, Ok(1)), err_text(&id));
    c.check("capability: a reader sees the committed write", matches!(copy.read(|tx| tx.count(ITEM, Filter::All)), Ok(1)));
    let mut second = db.split();
    let id2 = insert_named(&mut second, "through a split handle");
    c.check_detail("capability: a split handle writes to the same pool", matches!(id2, Ok(2)), err_text(&id2));
    c.check("capability: both handles share one writer queue", db.stats().transactions == 2 && second.stats().transactions == 2);
    c.check("capability: submit_read on a reader", matches!(reader.submit_read(|tx| tx.count(ITEM, Filter::All)).wait(), Ok(2)));
    c.check("capability: try_submit_read on a reader", matches!(reader.try_submit_read(|tx| tx.count(ITEM, Filter::All)).map(|t| t.wait()), Ok(Ok(2))));
    c.check("capability: a reader's schema is the pool's", reader.schema().find("item") == Some(ITEM));
    // Dropping every write handle keeps the pool open while a reader is alive; the last
    // handle of either kind shuts it down.
    drop(second);
    drop(db);
    c.check("capability: a reader keeps the pool alive", matches!(reader.read(|tx| tx.count(ITEM, Filter::All)), Ok(2)));
    drop(reader);
    c.check("capability: a clone keeps it alive too", matches!(copy.read(|tx| tx.count(ITEM, Filter::All)), Ok(2)));
    drop(copy);
    c.check("capability: the last handle closes every connection", backend.with(|d| d.conns_dropped) == 3);
}

/// An app's own error for `transaction_with`.
enum AppError {
    Db(DbError),
    Locked,
}

impl From<DbError> for AppError {
    fn from(e: DbError) -> AppError {
        AppError::Db(e)
    }
}

impl TxError for AppError {
    fn database(&self) -> Option<&DbError> {
        match self {
            AppError::Db(e) => Some(e),
            AppError::Locked => None,
        }
    }
}

fn check_transaction_with(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(1, 8, 4)) {
        Some(db) => db,
        None => {
            c.check("transaction_with: open", false);
            return;
        }
    };
    let row = item_row(db.schema(), "kept");
    let ok: Result<i64, AppError> = db.transaction_with(move |tx| match &row {
        Some(row) => Ok(tx.insert(row)?),
        None => Err(AppError::Locked),
    });
    c.check("transaction_with: Ok commits", matches!(ok, Ok(1)) && matches!(db.read(|tx| tx.count(ITEM, Filter::All)), Ok(1)));
    let rollbacks = backend.with(|d| d.rollbacks);
    let row = item_row(db.schema(), "refused");
    let refused: Result<i64, AppError> = db.transaction_with(move |tx| {
        if let Some(row) = &row {
            tx.insert(row)?;
        }
        Err(AppError::Locked)
    });
    c.check("transaction_with: the app's error comes out unchanged", matches!(refused, Err(AppError::Locked)));
    let after = db.read(|tx| tx.count(ITEM, Filter::All));
    c.check_detail("transaction_with: the app's error rolls back the write made before it", matches!(after, Ok(1)), format!("{:?} rows", after.as_ref().ok()));
    let now = backend.with(|d| d.rollbacks);
    c.check_detail("transaction_with: one rollback", now >= rollbacks + 1, format!("{} -> {}", rollbacks, now));
    let missing: Result<bool, AppError> = db.transaction_with(|tx| Ok(tx.delete(ITEM, 99)?));
    c.check("transaction_with: a database answer passes through", matches!(missing, Ok(false)));
    // Busy at begin: retried as in `transaction`.
    backend.with(|d| d.busy_write_begins = 1);
    let runs = Arc::new(AtomicUsize::new(0));
    let counter = runs.clone();
    let busy: Result<u64, AppError> = db.transaction_with(move |tx| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(tx.count(ITEM, Filter::All)?)
    });
    c.check("transaction_with: Busy is retried", matches!(busy, Ok(1)) && runs.load(Ordering::SeqCst) == 1);
    // A Busy that the work itself returns (as the app's error) is retried too.
    let tries = Arc::new(AtomicUsize::new(0));
    let t = tries.clone();
    let again: Result<u8, AppError> = db.transaction_with(move |_tx| {
        if t.fetch_add(1, Ordering::SeqCst) == 0 { Err(AppError::Db(DbError::Busy)) } else { Ok(7) }
    });
    c.check("transaction_with: a Busy the work returns is retried", matches!(again, Ok(7)) && tries.load(Ordering::SeqCst) == 2);
    db.shutdown();
}

fn check_retry(c: &mut Checks) {
    // Busy at begin twice: retried, work runs once, two retries counted.
    let backend = FakeBackend::new();
    if let Some(mut db) = open(&backend, Vec::new(), config(1, 8, 4)) {
        backend.with(|d| d.busy_write_begins = 2);
        let runs = Arc::new(AtomicUsize::new(0));
        let row = item_row(db.schema(), "a");
        let r = {
            let runs = runs.clone();
            db.transaction(move |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                match &row {
                    Some(row) => tx.insert(row),
                    None => Err(DbError::Misuse(String::from("row"))),
                }
            })
        };
        c.check_detail("retry: busy begin x2 then Ok", matches!(r, Ok(1)), err_text(&r));
        c.check("retry: work ran once", runs.load(Ordering::SeqCst) == 1);
        c.check("retry: three write begins", backend.with(|d| d.write_begins) == 3);
        c.check("retry: two retries counted", db.stats().retries == 2);
        db.shutdown();
    } else {
        c.check("retry: open", false);
    }

    // Busy at commit once: rolled back and rerun; exactly one row committed.
    let backend = FakeBackend::new();
    if let Some(mut db) = open(&backend, Vec::new(), config(1, 8, 4)) {
        backend.with(|d| d.busy_commits = 1);
        let runs = Arc::new(AtomicUsize::new(0));
        let row = item_row(db.schema(), "b");
        let r = {
            let runs = runs.clone();
            db.transaction(move |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                match &row {
                    Some(row) => tx.insert(row),
                    None => Err(DbError::Misuse(String::from("row"))),
                }
            })
        };
        c.check_detail("retry: busy commit then Ok", r.is_ok(), err_text(&r));
        c.check("retry: work reran after busy commit", runs.load(Ordering::SeqCst) == 2);
        c.check("retry: busy commit rolled back", backend.with(|d| d.rollbacks) == 1);
        c.check("retry: one row after busy commit", matches!(count_items(&db), Ok(1)));
        db.shutdown();
    } else {
        c.check("retry: open 2", false);
    }

    // Busy forever: gives up after max_attempts with Busy.
    let backend = FakeBackend::new();
    if let Some(mut db) = open(&backend, Vec::new(), config(1, 8, 3)) {
        backend.with(|d| d.busy_write_begins = 1000);
        let r = insert_named(&mut db, "c");
        c.check_detail("retry: exhausted is Busy", matches!(r, Err(DbError::Busy)), err_text(&r));
        c.check("retry: exactly max_attempts begins", backend.with(|d| d.write_begins) == 3);
        backend.with(|d| d.busy_write_begins = 0);
        c.check("retry: nothing written", matches!(count_items(&db), Ok(0)));
        db.shutdown();
    } else {
        c.check("retry: open 3", false);
    }

    // Read: Busy at begin is retried, work runs once.
    let backend = FakeBackend::new();
    if let Some(mut db) = open(&backend, Vec::new(), config(1, 8, 4)) {
        backend.with(|d| d.busy_read_begins = 2);
        let runs = Arc::new(AtomicUsize::new(0));
        let r = {
            let runs = runs.clone();
            db.read(move |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                tx.count(ITEM, Filter::All)
            })
        };
        c.check_detail("retry: read busy begin then Ok", matches!(r, Ok(0)), err_text(&r));
        c.check("retry: read work ran once", runs.load(Ordering::SeqCst) == 1);
        backend.with(|d| d.busy_read_begins = 100);
        let r = count_items(&db);
        c.check("retry: read exhausted is Busy", matches!(r, Err(DbError::Busy)));
        db.shutdown();
    } else {
        c.check("retry: open 4", false);
    }
}

fn check_rollback_and_rules(c: &mut Checks) {
    let backend = FakeBackend::new();
    let rules = vec![StoreRule { name: String::from("at_most_two"), holds: at_most_two }];
    let mut db = match open(&backend, rules, config(1, 8, 4)) {
        Some(db) => db,
        None => {
            c.check("rules: open", false);
            return;
        }
    };
    // An error after a write rolls the write back and is returned as is.
    let row = item_row(db.schema(), "x");
    let runs = Arc::new(AtomicUsize::new(0));
    let r: Result<i64, DbError> = {
        let runs = runs.clone();
        db.transaction(move |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            if let Some(row) = &row {
                tx.insert(row)?;
            }
            Err(DbError::NotFound)
        })
    };
    c.check_detail("rollback: error returned", matches!(r, Err(DbError::NotFound)), err_text(&r));
    c.check("rollback: work not rerun on a non-Busy error", runs.load(Ordering::SeqCst) == 1);
    c.check("rollback: write discarded", matches!(count_items(&db), Ok(0)));
    c.check("rollback: writer released", !backend.with(|d| d.writer_active));

    // Store rule: the third item breaks at_most_two and is rolled back.
    let a = insert_named(&mut db, "one");
    let b = insert_named(&mut db, "two");
    c.check("rules: two inserts pass", a.is_ok() && b.is_ok());
    let third = insert_named(&mut db, "three");
    c.check_detail(
        "rules: third insert fails the rule",
        matches!(&third, Err(DbError::Rule(name)) if name == "at_most_two"),
        err_text(&third),
    );
    c.check("rules: count stays 2", matches!(count_items(&db), Ok(2)));
    // A transaction that deletes one and inserts one keeps the rule and commits.
    let row = item_row(db.schema(), "swap");
    let swap = db.transaction(move |tx| {
        tx.delete(ITEM, 1)?;
        match &row {
            Some(row) => tx.insert(row),
            None => Err(DbError::Misuse(String::from("row"))),
        }
    });
    c.check_detail("rules: delete+insert in one tx passes", swap.is_ok(), err_text(&swap));
    let ids = db.read(|tx| {
        let rows = tx.select(&db_query::Select {
            entity: ITEM,
            filter: Filter::All,
            order: Vec::new(),
            limit: None,
            offset: 0,
        })?;
        Ok(rows.iter().map(|r| r.id()).collect::<Vec<i64>>())
    });
    c.check_detail("rules: ids after swap are 2, 3", matches!(&ids, Ok(v) if *v == vec![2, 3]), err_text(&ids));
    db.shutdown();
}

fn check_back_pressure(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(1, 1, 4)) {
        Some(db) => db,
        None => {
            c.check("pressure: open", false);
            return;
        }
    };
    let gate = Gate::new();
    let first = {
        let gate = gate.clone();
        db.submit_transaction(move |_tx| {
            gate.enter_and_wait();
            Ok(1u32)
        })
    };
    gate.wait_started();
    // The writer is busy; one more job fills the bound-1 queue.
    let second = db.submit_transaction(|_tx| Ok(2u32));
    c.check("pressure: queue holds one", db.stats().write_queue == 1);
    let refused = db.try_submit_transaction(|_tx| Ok(3u32));
    c.check("pressure: try_submit is QueueFull", matches!(refused, Err(DbError::QueueFull)));
    // A blocking submit waits for capacity.
    let returned = Arc::new(AtomicBool::new(false));
    let blocked = {
        let mut db = db.split();
        let returned = returned.clone();
        thread::spawn(move || {
            let t = db.submit_transaction(|_tx| Ok(4u32));
            returned.store(true, Ordering::SeqCst);
            t.wait()
        })
    };
    thread::sleep(Duration::from_millis(40));
    c.check("pressure: submit blocks while full", !returned.load(Ordering::SeqCst));
    // wait_timeout on a job stuck behind the gate times out; the job still runs later.
    let late = db.try_submit_read(|tx| tx.count(ITEM, Filter::All));
    c.check("pressure: reads are not blocked by the writer", matches!(late.map(|t| t.wait()), Ok(Ok(0))));
    gate.open();
    c.check("pressure: first completes", matches!(first.wait(), Ok(1)));
    c.check("pressure: second completes", matches!(second.wait(), Ok(2)));
    let fourth = blocked.join().map(|r| matches!(r, Ok(4))).unwrap_or(false);
    c.check("pressure: blocked submit completes", fourth);

    let gate = Gate::new();
    let stuck = {
        let gate = gate.clone();
        db.submit_transaction(move |_tx| {
            gate.enter_and_wait();
            Ok(())
        })
    };
    gate.wait_started();
    let behind = db.submit_transaction(|_tx| Ok(5u32));
    c.check("pressure: wait_timeout gives Timeout", matches!(behind.wait_timeout(20), Err(DbError::Timeout)));
    gate.open();
    c.check("pressure: gated job completes", stuck.wait().is_ok());
    db.shutdown();
}

fn check_shutdown(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(2, 16, 4)) {
        Some(db) => db,
        None => {
            c.check("shutdown: open", false);
            return;
        }
    };
    // Queue jobs behind a gate, then shut down from another thread: queued jobs still run.
    let gate = Gate::new();
    let gated = {
        let gate = gate.clone();
        db.submit_transaction(move |_tx| {
            gate.enter_and_wait();
            Ok(0u32)
        })
    };
    gate.wait_started();
    let mut queued = Vec::new();
    for i in 0..5 {
        let row = item_row(db.schema(), &format!("q{i}"));
        queued.push(db.submit_transaction(move |tx| match &row {
            Some(row) => tx.insert(row),
            None => Err(DbError::Misuse(String::from("row"))),
        }));
    }
    let stopper = {
        let mut db = db.split();
        thread::spawn(move || db.shutdown())
    };
    thread::sleep(Duration::from_millis(20));
    gate.open();
    let _ = stopper.join();
    c.check("shutdown: gated job finished", gated.wait().is_ok());
    let all_ok = queued.into_iter().all(|t| t.wait().is_ok());
    c.check("shutdown: queued jobs finish", all_ok);
    c.check("shutdown: their writes committed", backend.with(|d| d.committed.rows.get(&ITEM).map(|t| t.len()).unwrap_or(0)) == 5);
    c.check("shutdown: connections closed", backend.with(|d| d.conns_dropped) == 3);

    // After shutdown every submit resolves to Closed, none hangs.
    c.check("shutdown: transaction is Closed", is_closed(&insert_named(&mut db, "late")));
    c.check("shutdown: read is Closed", is_closed(&count_items(&db)));
    c.check("shutdown: submit_read is Closed", is_closed(&db.submit_read(|tx| tx.count(ITEM, Filter::All)).wait()));
    c.check("shutdown: try_submit_read is Closed", matches!(db.try_submit_read(|_tx| Ok(())), Err(DbError::Closed)));
    c.check(
        "shutdown: try_submit_transaction is Closed",
        matches!(db.try_submit_transaction(|_tx| Ok(())), Err(DbError::Closed)),
    );
    c.check("shutdown: migrate is Closed", is_closed(&db.migrate(MigratePolicy::Safe)));
    db.shutdown(); // idempotent
    c.check("shutdown: second shutdown is harmless", backend.with(|d| d.conns_dropped) == 3);

    // Dropping the last Db handle shuts the pool down and closes the connections.
    let backend = FakeBackend::new();
    if let Some(mut db) = open(&backend, Vec::new(), config(3, 4, 4)) {
        let mut other = db.split();
        let _ = insert_named(&mut other, "z");
        drop(other);
        c.check("shutdown: a clone's drop keeps the pool", matches!(count_items(&db), Ok(1)));
        drop(db);
        c.check("shutdown: last drop closes all connections", backend.with(|d| d.conns_dropped) == 4);
    } else {
        c.check("shutdown: open 2", false);
    }

    // Shutdown called from inside a job (on the writer thread) neither deadlocks nor panics.
    let backend = FakeBackend::new();
    if let Some(mut db) = open(&backend, Vec::new(), config(1, 4, 4)) {
        let mut inner_db = db.split();
        let t = db.submit_read(move |_tx| {
            inner_db.shutdown();
            Ok(7u32)
        });
        c.check("shutdown: from inside a job", matches!(t.wait(), Ok(7)));
        c.check("shutdown: closed afterwards", is_closed(&count_items(&db)));
    } else {
        c.check("shutdown: open 3", false);
    }
}

fn item_names(db: &Db<FakeBackend>) -> Result<Vec<String>, DbError> {
    db.read(|tx| {
        let rows = tx.select(&db_query::Select { entity: ITEM, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 })?;
        Ok(rows.iter().map(|r| match r.values().first() {
            Some(Value::Text(s)) => s.clone(),
            _ => String::new(),
        }).collect())
    })
}

/// Repeats `attempt` for up to 5 s, which leaves room for a bounded backoff. Each repeat is a
/// new job from the caller; the pool itself must never rerun one.
fn within_5s<R>(mut attempt: impl FnMut() -> Result<R, DbError>) -> Result<R, DbError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = attempt();
        if result.is_ok() || Instant::now() >= deadline {
            return result;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Lost sessions: the pool must open new ones between jobs, without rerunning any job.
fn check_reconnect(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(1, 64, 4)) {
        Some(db) => db,
        None => {
            c.check("reconnect: open", false);
            return;
        }
    };
    c.check("reconnect: write and read before the loss", insert_named(&mut db, "a").is_ok() && matches!(count_items(&db), Ok(1)));

    // Ordinary errors, even an Io the work makes up, leave the session alone.
    let _ = db.transaction(|_tx| Err::<(), DbError>(DbError::Io(String::from("the work's own"))));
    let _ = db.read(|_tx| Err::<(), DbError>(DbError::Timeout));
    c.check("reconnect: ordinary errors keep both sessions", count_items(&db).is_ok() && backend.with(|d| d.connects == 2 && d.conns_dropped == 0));

    // COMMIT is applied, its reply is lost with every session: unknown to the caller, one run.
    backend.with(|d| d.lose_commit_reply = true);
    let runs = Arc::new(AtomicUsize::new(0));
    let row = item_row(db.schema(), "b");
    let seen = runs.clone();
    let lost = db.transaction(move |tx| {
        seen.fetch_add(1, Ordering::SeqCst);
        match &row {
            Some(row) => tx.insert(row),
            None => Err(DbError::Misuse(String::from("row"))),
        }
    });
    c.check_detail("reconnect: a lost commit reply is the session's error", matches!(&lost, Err(DbError::Io(m)) if m == "the database connection is broken"), err_text(&lost));

    // The reader's idle session died too. The read that finds out fails, and does not run.
    let read_runs = Arc::new(AtomicUsize::new(0));
    let seen = read_runs.clone();
    let first = db.read(move |tx| {
        seen.fetch_add(1, Ordering::SeqCst);
        tx.count(ITEM, Filter::All)
    });
    c.check("reconnect: the read that finds the loss fails unrun", first.is_err() && read_runs.load(Ordering::SeqCst) == 0);

    // Control: the server is fine, so a new pool on the same backend works.
    if let Some(fresh) = open(&backend, Vec::new(), config(1, 4, 4)) {
        c.check("reconnect: control, a new pool reads", matches!(count_items(&fresh), Ok(2)));
    } else {
        c.check("reconnect: control, a new pool opens", false);
    }

    // The control pool is closed. From here only this pool's two workers hold sessions.
    backend.with(|d| d.most_open = 0);
    let n = within_5s(|| count_items(&db));
    c.check_detail("reconnect: the same pool reads again", matches!(n, Ok(2)), err_text(&n));
    let w = within_5s(|| insert_named(&mut db, "c"));
    c.check_detail("reconnect: the same pool writes again", w.is_ok(), err_text(&w));
    c.check("reconnect: the lost commit's work ran once", runs.load(Ordering::SeqCst) == 1);
    let names = item_names(&db);
    c.check_detail("reconnect: every row is there once", matches!(&names, Ok(v) if *v == vec!["a", "b", "c"]), err_text(&names));

    // A session lost in the middle of the work: rolled back by the server, not rerun.
    let runs = Arc::new(AtomicUsize::new(0));
    let seen = runs.clone();
    let row = item_row(db.schema(), "never");
    let kill = backend.clone();
    let cut = db.transaction(move |tx| {
        seen.fetch_add(1, Ordering::SeqCst);
        if let Some(row) = &row {
            tx.insert(row)?;
        }
        kill.with(|d| d.lose_sessions());
        tx.count(ITEM, Filter::All)
    });
    c.check("reconnect: a session lost mid-work fails, work ran once", cut.is_err() && runs.load(Ordering::SeqCst) == 1);
    let n = within_5s(|| count_items(&db));
    c.check_detail("reconnect: its insert is gone", matches!(n, Ok(3)), err_text(&n));

    // The server is unreachable: jobs fail promptly and unrun, attempts are spaced out.
    backend.with(|d| {
        d.down = true;
        d.lose_sessions();
    });
    let runs = Arc::new(AtomicUsize::new(0));
    let started = Instant::now();
    let mut failed = 0;
    for _ in 0..300 {
        let seen = runs.clone();
        let r = db.read(move |tx| {
            seen.fetch_add(1, Ordering::SeqCst);
            tx.count(ITEM, Filter::All)
        });
        if r.is_err() {
            failed += 1;
        }
    }
    c.check("reconnect: every read fails while the server is down, none runs", failed == 300 && runs.load(Ordering::SeqCst) == 0);
    c.check("reconnect: failing is prompt", started.elapsed() < Duration::from_secs(2));
    let refused = backend.with(|d| d.refused);
    c.check_detail("reconnect: attempts are spaced out", refused < 30, refused.to_string());
    // All 300 reads can end within the first wait of 10 ms, so go on until an attempt is due.
    let due = Instant::now();
    while backend.with(|d| d.refused) == 0 && due.elapsed() < Duration::from_secs(5) {
        let _ = count_items(&db);
        std::thread::sleep(Duration::from_millis(1));
    }
    c.check("reconnect: an attempt is made while the server is down", backend.with(|d| d.refused) >= 1);
    let w = insert_named(&mut db, "unsent");
    c.check("reconnect: a write fails while the server is down", w.is_err());
    backend.with(|d| d.down = false);
    let w = within_5s(|| insert_named(&mut db, "d"));
    let n = within_5s(|| count_items(&db));
    c.check_detail("reconnect: recovers once the server is back", w.is_ok() && matches!(n, Ok(4)), err_text(&n));
    let most = backend.with(|d| d.most_open);
    c.check_detail("reconnect: never more sessions than workers", most == 2, most.to_string());

    // Sessions that open but die at once must be spaced out too.
    let before = backend.with(|d| {
        d.lose_at_begin = true;
        d.connects
    });
    for _ in 0..300 {
        let _ = count_items(&db);
    }
    let opened = backend.with(|d| {
        d.lose_at_begin = false;
        d.connects - before
    });
    c.check_detail("reconnect: sessions that die at once are spaced out", opened >= 1 && opened < 30, opened.to_string());
    let n = within_5s(|| count_items(&db));
    c.check_detail("reconnect: and the pool recovers from them", matches!(n, Ok(4)), err_text(&n));
    db.shutdown();
    c.check("reconnect: shutdown closes every session", backend.with(|d| d.connects == d.conns_dropped));
}

/// Between two jobs the session is reset, and one that cannot be is replaced without a failed job.
fn check_session_reset(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(1, 64, 4)) {
        Some(db) => db,
        None => {
            c.check("session reset: open", false);
            return;
        }
    };
    let row = item_row(db.schema(), "gone");
    let _ = db.transaction(move |tx| match &row {
        Some(row) => tx.insert(row).and(Err::<(), DbError>(DbError::Timeout)),
        None => Ok(()),
    });
    let jobs = insert_named(&mut db, "a").is_ok() && count_items(&db).is_ok() && count_items(&db).is_ok();
    // A caller has its answer before the reset, so wait for the last ones.
    let done = |n: usize| within_5s(|| if backend.with(|d| d.resets.len()) >= n { Ok(()) } else { Err(DbError::Busy) }).is_ok();
    let reset = done(4) && backend.with(|d| d.resets == vec![false; 4] && d.connects == 2);
    c.check("session reset: once after each job, read or write, outside a transaction", jobs && reset);

    backend.with(|d| d.refuse_reset = true);
    let mut served = true;
    for n in 0..5 {
        served = served && insert_named(&mut db, "b").is_ok() && matches!(count_items(&db), Ok(k) if k == n + 2);
    }
    c.check("session reset: a refused reset fails no job", served && done(14));
    db.shutdown();
    // Each job after the first of each worker ran on a new session.
    let (connects, dropped, most) = backend.with(|d| (d.connects, d.conns_dropped, d.most_open));
    c.check_detail("session reset: a session that was not reset is never used again", connects == 10 && dropped == 10 && most == 2,
        format!("{} opened, {} dropped, at most {} at once", connects, dropped, most));
}

/// Captured by a job so that dropping the job, run or refused, takes 1 ms.
struct SlowDrop;

impl Drop for SlowDrop {
    fn drop(&mut self) {
        thread::sleep(Duration::from_millis(1));
    }
}

fn no_items(conn: &mut FakeConn, schema: &Schema) -> Result<bool, DbError> {
    Ok(db_query::store::count(conn, schema, ITEM, Filter::All)? == 0)
}

/// `transaction_reported`: (commit_tried, session_lost) for each way to fail.
fn check_reported(c: &mut Checks) {
    let backend = FakeBackend::new();
    let rules = vec![StoreRule { name: String::from("no_items"), holds: no_items }];
    let mut db = match open(&backend, rules, config(1, 64, 2)) {
        Some(db) => db,
        None => {
            c.check("reported: open", false);
            return;
        }
    };
    type Seen = Result<(), (bool, bool)>;
    fn seen(r: Result<(), TxFailure<DbError>>) -> Seen {
        r.map_err(|f| (f.commit_tried, f.session_lost))
    }
    let ok = seen(db.transaction_reported(|_tx| Ok::<(), DbError>(())));
    c.check("reported: success", ok == Ok(()));
    let own = seen(db.transaction_reported(|_tx| Err::<(), DbError>(DbError::Io(String::from("the work's own")))));
    c.check("reported: the work's own Io is a rollback on a working session", own == Err((false, false)));
    let row = item_row(db.schema(), "x");
    let rule = seen(db.transaction_reported(move |tx| match &row {
        Some(row) => tx.insert(row).map(|_| ()),
        None => Err(DbError::Misuse(String::from("row"))),
    }));
    c.check("reported: a broken store rule is a rollback before COMMIT", rule == Err((false, false)));
    backend.with(|d| d.busy_commits = 2);
    let busy = db.transaction_reported(|_tx| Ok::<(), DbError>(()));
    c.check("reported: Busy at COMMIT did not commit", matches!(&busy, Err(f) if matches!(f.error, DbError::Busy)) && seen(busy) == Err((false, false)));
    backend.with(|d| d.refuse_commit = true);
    let refused = seen(db.transaction_reported(|_tx| Ok::<(), DbError>(())));
    c.check("reported: a COMMIT refused on a working session", refused == Err((true, false)));
    let kill = backend.clone();
    let body = seen(db.transaction_reported(move |tx| {
        kill.with(|d| d.lose_sessions());
        tx.count(ITEM, Filter::All).map(|_| ())
    }));
    c.check("reported: a session lost in the work never committed", body == Err((false, true)));
    let _ = within_5s(|| db.transaction(|_tx| Ok(())));
    backend.with(|d| d.lose_sessions());
    let begin = seen(db.transaction_reported(|_tx| Ok::<(), DbError>(())));
    c.check("reported: a session lost before BEGIN never committed", begin == Err((false, true)));
    let _ = within_5s(|| db.transaction(|_tx| Ok(())));
    // The first attempt's own error is `Busy`; the second fails at BEGIN, without running the work.
    let kill = backend.clone();
    let runs = Arc::new(AtomicUsize::new(0));
    let ran = runs.clone();
    let later = db.transaction_reported(move |_tx| {
        ran.fetch_add(1, Ordering::SeqCst);
        kill.with(|d| d.lose_sessions());
        Err::<(), DbError>(DbError::Busy)
    });
    c.check("reported: the error is the last attempt's, not one kept from before",
        matches!(&later, Err(f) if matches!(f.error, DbError::Io(_)) && !f.commit_tried && f.session_lost) && runs.load(Ordering::SeqCst) == 1);
    let _ = within_5s(|| db.transaction(|_tx| Ok(())));
    let own = db.transaction_reported(|_tx| Err::<(), DbError>(DbError::Busy));
    c.check("reported: the work's own Busy in the last attempt", matches!(&own, Err(f) if matches!(f.error, DbError::Busy) && !f.commit_tried && !f.session_lost));
    // The same when the second attempt fails in a store rule or at COMMIT, after the work succeeded.
    for (rule, want) in [(true, (false, false)), (false, (true, false))] {
        backend.with(|d| d.refuse_commit = !rule);
        let row = item_row(db.schema(), "x");
        let runs = Arc::new(AtomicUsize::new(0));
        let ran = runs.clone();
        let later = db.transaction_reported(move |tx| {
            if ran.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(DbError::Busy);
            }
            match &row {
                Some(row) if rule => tx.insert(row).map(|_| ()),
                _ => Ok(()),
            }
        });
        c.check("reported: after a Busy attempt, the rule's or the commit's own error",
            matches!(&later, Err(f) if !matches!(f.error, DbError::Busy)) && seen(later) == Err(want) && runs.load(Ordering::SeqCst) == 2);
    }
    backend.with(|d| d.lose_commit_reply = true);
    let reply = seen(db.transaction_reported(|_tx| Ok::<(), DbError>(())));
    c.check("reported: a session lost at COMMIT is unknown", reply == Err((true, true)));
    backend.with(|d| d.down = true);
    let down = seen(db.transaction_reported(|_tx| Ok::<(), DbError>(())));
    c.check("reported: without a connection nothing committed", down == Err((false, true)));
    db.shutdown();
    let closed = seen(db.transaction_reported(|_tx| Ok::<(), DbError>(())));
    c.check("reported: a closed pool claims nothing", closed == Err((true, true)));
}

/// Shutdown with queued jobs while the server is unreachable: prompt, and no ticket hangs.
fn check_reconnect_shutdown(c: &mut Checks) {
    let backend = FakeBackend::new();
    let mut db = match open(&backend, Vec::new(), config(1, 64, 4)) {
        Some(db) => db,
        None => {
            c.check("reconnect shutdown: open", false);
            return;
        }
    };
    let gate = Gate::new();
    let held = gate.clone();
    let first = db.submit_transaction(move |tx| {
        held.enter_and_wait();
        tx.count(ITEM, Filter::All)
    });
    gate.wait_started();
    let runs = Arc::new(AtomicUsize::new(0));
    let mut queued = Vec::new();
    // Draining these takes longer than the first waits (10, 20 ms), so a pool that went on
    // reconnecting while it shuts down would make several attempts.
    for _ in 0..60 {
        let seen = runs.clone();
        let slow = SlowDrop;
        queued.push(db.submit_transaction(move |_tx| {
            let _held = &slow;
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }));
    }
    backend.with(|d| {
        d.down = true;
        d.lose_sessions();
    });
    let started = Instant::now();
    gate.open();
    db.shutdown();
    c.check("reconnect shutdown: prompt while the server is down", started.elapsed() < Duration::from_secs(2));
    let mut resolved = first.is_ready();
    let mut errors = first.wait().is_err();
    for t in queued {
        resolved &= t.is_ready();
        errors &= t.wait().is_err();
    }
    c.check("reconnect shutdown: every ticket resolved to an error", resolved && errors);
    c.check("reconnect shutdown: no queued work ran", runs.load(Ordering::SeqCst) == 0);
    let refused = backend.with(|d| d.refused);
    c.check_detail("reconnect shutdown: exactly one more attempt", refused == 1, refused.to_string());
}

fn check_stress(c: &mut Checks) {
    const THREADS: usize = 8;
    const OPS: usize = 60;
    let backend = FakeBackend::new();
    // Every 7th write begin is Busy, so retries are exercised deterministically.
    backend.with(|d| d.busy_every_write = 7);
    let mut db = match open(&backend, Vec::new(), config(4, 8, 6)) {
        Some(db) => db,
        None => {
            c.check("stress: open", false);
            return;
        }
    };
    let failures = Arc::new(AtomicU64::new(0));
    let workers: Vec<_> = (0..THREADS)
        .map(|t| {
            let mut db = db.split();
            let failures = failures.clone();
            thread::spawn(move || {
                let mut own_writes: u64 = 0;
                let mut tickets = Vec::new();
                for i in 0..OPS {
                    if i % 3 == 2 {
                        // A reader must see at least this thread's own committed writes.
                        match count_items(&db) {
                            Ok(n) if n >= own_writes => {}
                            _ => {
                                failures.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                    } else if i % 5 == 4 {
                        // Fire-and-forget through a ticket; collected at the end.
                        let row = item_row(db.schema(), &format!("t{t}_{i}"));
                        tickets.push(db.submit_transaction(move |tx| match &row {
                            Some(row) => tx.insert(row),
                            None => Err(DbError::Misuse(String::from("row"))),
                        }));
                    } else {
                        match insert_named(&mut db, &format!("t{t}_{i}")) {
                            Ok(_) => own_writes += 1,
                            Err(_) => {
                                failures.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                    }
                }
                for ticket in tickets {
                    if ticket.wait().is_err() {
                        failures.fetch_add(1, Ordering::SeqCst);
                    }
                }
            })
        })
        .collect();
    for w in workers {
        if w.join().is_err() {
            failures.fetch_add(1, Ordering::SeqCst);
        }
    }
    let writes_per_thread = (0..OPS).filter(|i| i % 3 != 2).count() as u64;
    let expected = writes_per_thread * THREADS as u64;
    let n = count_items(&db);
    c.check_detail("stress: no failed operation", failures.load(Ordering::SeqCst) == 0, failures.load(Ordering::SeqCst).to_string());
    c.check_detail("stress: final count", matches!(n, Ok(k) if k == expected), format!("{} expected {expected}", err_text(&n)));
    let distinct = db.read(|tx| {
        let rows = tx.select(&db_query::Select { entity: ITEM, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 })?;
        let mut names: Vec<String> = rows.iter().map(|r| match r.values().first() {
            Some(Value::Text(s)) => s.clone(),
            _ => String::new(),
        }).collect();
        names.sort();
        names.dedup();
        Ok(names.len() as u64)
    });
    c.check("stress: every write landed exactly once", matches!(distinct, Ok(k) if k == expected));
    let stats = db.stats();
    c.check_detail("stress: transactions counted", stats.transactions == expected, stats.transactions.to_string());
    c.check("stress: retries happened", stats.retries > 0);
    c.check("stress: queues empty", stats.read_queue == 0 && stats.write_queue == 0);
    c.check("stress: no writer left active", !backend.with(|d| d.writer_active));
    db.shutdown();
}

/// Runs every check; returns one line per FAILED check.
pub fn self_check() -> Vec<String> {
    run().failures
}

/// The number of checks and the failures, for the `check` binary.
pub fn self_check_counted() -> (usize, Vec<String>) {
    let checks = run();
    (checks.total, checks.failures)
}

fn run() -> Checks {
    let mut c = Checks { total: 0, failures: Vec::new() };
    check_queue(&mut c);
    check_ticket(&mut c);
    check_backoff(&mut c);
    check_basic_pool(&mut c);
    check_capability(&mut c);
    check_transaction_with(&mut c);
    check_retry(&mut c);
    check_rollback_and_rules(&mut c);
    check_back_pressure(&mut c);
    check_shutdown(&mut c);
    check_reconnect(&mut c);
    check_reconnect_shutdown(&mut c);
    check_session_reset(&mut c);
    check_reported(&mut c);
    check_stress(&mut c);
    c
}
