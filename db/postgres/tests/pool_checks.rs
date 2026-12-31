//! Offline unit tests for `PgPool` (bounded lease pool, hard cap including in-flight opens,
//! waiter bounds, timeouts, shutdown, idle expiry, authority separation, and discard-on-dirty).
//!
//! Uses a local fake PostgreSQL v3 server on loopback ports 39275-39279 (or
//! `CASCABEL_PG_POOL_FAKE_PORTS=LO-HI`). Never touches 4701-4705 or any external database.

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use db_postgres::{
    AppendError, Column, CompanionAppend, DependentInsert, LookupKey, NativeValue, NewProjection,
    PageType, PgBackend, PgConfig, PgPool, PgPoolConfig, PgPoolMetrics, PgPoolRoleMetrics,
    PooledCommitOutcome, ProjectedCleanup, ProjectionFilter, VersionedRelation,
};
use db_postgres_wire::frame::{self, Auth, Split};
use db_postgres_wire::pool_policy::{
    acquire_disposition, apply_counter_step, commit_error_disposition, is_idle_clean,
    post_open_disposition, protocol_error_taints, reuse_disposition, clean_session, session_reset_disposition, waiter_enter, waiter_leave,
    AcquireAction, CounterStep, PoolCounters, PostOpenAction, ReuseAction, STATUS_IDLE,
};
use db_postgres_wire::scram::client_first;
use db_query::{Backend, Connection, DbError, OpenMode, Statement, TxMode};
use db_runtime::{default_config, Db, TxFailure};
use db_schema::example::TAG;
use db_schema::Value;
use db_sqlite::conformance::Checks;

use super::{finish, live_backend};

fn s(t: &str) -> String {
    t.to_string()
}

fn must<T>(r: Result<T, DbError>, what: &str) -> T {
    match r {
        Ok(v) => v,
        Err(e) => panic!("{}: {}", what, db_query::describe(&e)),
    }
}

fn be32(n: usize) -> [u8; 4] {
    [(n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, n as u8]
}

fn backend_msg(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&be32(body.len() + 4));
    out.extend_from_slice(body);
    out
}

fn read_n(stream: &mut TcpStream, n: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; n];
    let mut got = 0;
    while got < n {
        match stream.read(&mut out[got..]) {
            Ok(0) | Err(_) => return None,
            Ok(k) => got += k,
        }
    }
    Some(out)
}

fn len_of(b: &[u8]) -> usize {
    ((b[0] as usize) << 24) | ((b[1] as usize) << 16) | ((b[2] as usize) << 8) | (b[3] as usize)
}

fn read_frontend(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let head = read_n(stream, 5)?;
    let n = len_of(&head[1..5]);
    if n < 4 || n > 1 << 20 {
        return None;
    }
    let body = read_n(stream, n - 4)?;
    Some((head[0], body))
}

fn encoding_utf8() -> Vec<u8> {
    let mut body = b"client_encoding\0UTF8\0".to_vec();
    backend_msg(b'S', &mut body)
}

#[derive(Clone, Copy)]
enum CommitBehavior {
    Ok,
    /// Answers COMMIT with CommandComplete("ROLLBACK\0") + ReadyForQuery('I').
    WrongTag,
    /// Drops the TCP connection immediately on COMMIT without committing (legacy test).
    DropConn,
    /// Server ACTUALLY commits all staged writes, THEN drops the TCP socket before replying
    /// (deterministic unknown commit outcome).
    CommitThenDrop,
    /// Answers COMMIT with a malformed ErrorResponse (no SQLSTATE / no final NUL) + ReadyForQuery('I').
    MalformedError,
    /// Answers COMMIT with a malformed CommandComplete (trailing bytes after NUL) + ReadyForQuery('I').
    MalformedTag,
    /// Answers COMMIT with an ErrorResponse of this SQLSTATE + ReadyForQuery of this status.
    Error(&'static str, u8),
}

#[derive(Clone, Copy, Debug)]
enum RollbackBehavior {
    Ok,
    /// Answers ROLLBACK with ReadyForQuery('T') (still in transaction!).
    StayInTx,
    /// Answers ROLLBACK with CommandComplete("COMMIT\0") + ReadyForQuery('I').
    WrongTag,
    /// Answers ROLLBACK with ErrorResponse + ReadyForQuery('I'); the session is idle afterwards.
    Refused,
    /// Answers ROLLBACK with its tag + ReadyForQuery('T'), and is idle for the next command.
    LateIdle,
    /// Drops the TCP connection immediately on ROLLBACK.
    DropConn,
}

/// How the server answers the reset between two uses: `DISCARD ALL`, then the settings again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ResetBehavior {
    Ok,
    /// CommandComplete("DISCARD\0") + ReadyForQuery('I').
    WrongTag,
    /// The right tag twice + ReadyForQuery('I').
    TagTwice,
    /// The right tag + ReadyForQuery('T').
    NotIdle,
    /// ErrorResponse + ReadyForQuery('I').
    Refused,
    /// `DISCARD ALL` is confirmed; the server then reports another `lock_timeout` than at the start.
    OtherSetting,
    /// The same with `default_transaction_read_only`.
    OtherReadOnly,
    /// `DISCARD ALL` and the settings are confirmed; the current user is another than at the start.
    OtherUser,
    /// `DISCARD ALL` is confirmed; the settings are answered without their values.
    NoSetting,
    /// No answer, and the connection stays open.
    Silent,
    DropConn,
}

struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn new(initially_open: bool) -> Arc<Gate> {
        Arc::new(Gate { open: Mutex::new(initially_open), cv: Condvar::new() })
    }
    fn wait(&self) {
        let mut g = self.open.lock().unwrap();
        while !*g {
            g = self.cv.wait(g).unwrap();
        }
    }
    fn release(&self) {
        let mut g = self.open.lock().unwrap();
        *g = true;
        self.cv.notify_all();
    }
}

/// Waits until `done`, without a sleep. The deadline only ends a check that fails anyway.
fn until(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() >= end {
            return false;
        }
        thread::yield_now();
    }
    true
}

struct FakeStats {
    opens: AtomicUsize,
    terminates: AtomicUsize,
    rollbacks: AtomicUsize,
    commits: AtomicUsize,
    live: AtomicUsize,
    max_live: AtomicUsize,
    ro_setups: AtomicUsize,
    rw_setups: AtomicUsize,
    fail_next_startup: AtomicBool,
    begin_returns_idle: AtomicBool,
    lookup_text_format: AtomicBool,
    native_shape_enabled: AtomicBool,
    native_insert_conflict_23505: AtomicBool,
    append_returns_zero: AtomicBool,
    project_returns_zero: AtomicBool,
    fail_next_query_eof: AtomicBool,
    lock_lookup_busy_55p03: AtomicBool,
    lock_lookup_two_rows: AtomicBool,
    schema_lock_count: AtomicUsize,
    for_update_count: AtomicUsize,
    restart_epoch: AtomicUsize,
    /// A session that a restart has ended waits for this before it closes.
    restart_gate: Mutex<Option<Arc<Gate>>>,
    native_append_count: AtomicUsize,
    committed: Mutex<Vec<([u8; 16], i32)>>,
    commit_behavior: Mutex<CommitBehavior>,
    rollback_behavior: Mutex<RollbackBehavior>,
    resets: AtomicUsize,
    reset_behavior: Mutex<ResetBehavior>,
    /// The answer to `DISCARD ALL` waits for this.
    reset_gate: Mutex<Option<Arc<Gate>>>,
    startup_gate: Option<Arc<Gate>>,
    setup_gate: Mutex<Option<Arc<Gate>>>,
    query_delay_ms: AtomicUsize,
}

impl FakeStats {
    fn new(startup_gate: Option<Arc<Gate>>) -> Arc<FakeStats> {
        Arc::new(FakeStats {
            opens: AtomicUsize::new(0),
            terminates: AtomicUsize::new(0),
            rollbacks: AtomicUsize::new(0),
            commits: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            max_live: AtomicUsize::new(0),
            ro_setups: AtomicUsize::new(0),
            rw_setups: AtomicUsize::new(0),
            fail_next_startup: AtomicBool::new(false),
            begin_returns_idle: AtomicBool::new(false),
            lookup_text_format: AtomicBool::new(false),
            native_shape_enabled: AtomicBool::new(false),
            native_insert_conflict_23505: AtomicBool::new(false),
            append_returns_zero: AtomicBool::new(false),
            project_returns_zero: AtomicBool::new(false),
            fail_next_query_eof: AtomicBool::new(false),
            lock_lookup_busy_55p03: AtomicBool::new(false),
            lock_lookup_two_rows: AtomicBool::new(false),
            schema_lock_count: AtomicUsize::new(0),
            for_update_count: AtomicUsize::new(0),
            restart_epoch: AtomicUsize::new(0),
            restart_gate: Mutex::new(None),
            native_append_count: AtomicUsize::new(0),
            committed: Mutex::new(Vec::new()),
            commit_behavior: Mutex::new(CommitBehavior::Ok),
            rollback_behavior: Mutex::new(RollbackBehavior::Ok),
            resets: AtomicUsize::new(0),
            reset_behavior: Mutex::new(ResetBehavior::Ok),
            reset_gate: Mutex::new(None),
            startup_gate,
            setup_gate: Mutex::new(None),
            query_delay_ms: AtomicUsize::new(0),
        })
    }

    fn set_setup_gate(&self, gate: Option<Arc<Gate>>) {
        *self.setup_gate.lock().unwrap() = gate;
    }

    fn commit_staged(&self, staged: &mut Vec<([u8; 16], i32)>) {
        let mut guard = self.committed.lock().unwrap();
        for item in staged.drain(..) {
            guard.push(item);
        }
    }

    fn committed_count(&self) -> usize {
        self.committed.lock().unwrap().len()
    }

    fn record_open(&self) {
        self.opens.fetch_add(1, Ordering::SeqCst);
        let cur = self.live.fetch_add(1, Ordering::SeqCst) + 1;
        let mut prev = self.max_live.load(Ordering::SeqCst);
        while cur > prev {
            match self.max_live.compare_exchange_weak(prev, cur, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break,
                Err(p) => prev = p,
            }
        }
    }

    fn set_commit(&self, b: CommitBehavior) {
        *self.commit_behavior.lock().unwrap() = b;
    }

    fn set_rollback(&self, b: RollbackBehavior) {
        *self.rollback_behavior.lock().unwrap() = b;
    }

    fn set_reset(&self, b: ResetBehavior) {
        *self.reset_behavior.lock().unwrap() = b;
    }

    fn set_reset_gate(&self, gate: Option<Arc<Gate>>) {
        *self.reset_gate.lock().unwrap() = gate;
    }
}

struct FakeServer {
    port: u16,
    stop: Arc<AtomicBool>,
    stats: Arc<FakeStats>,
    accept_thread: Option<JoinHandle<()>>,
}

impl FakeServer {
    fn start(startup_gate: Option<Arc<Gate>>) -> Option<FakeServer> {
        let range = std::env::var("CASCABEL_PG_POOL_FAKE_PORTS").unwrap_or_else(|_| s("39275-39279"));
        let mut parts = range.split('-');
        let lo = parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(39275);
        let hi = parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(39279);
        let mut port = lo;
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
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let stats = FakeStats::new(startup_gate);
        let stats_t = stats.clone();
        let handle = thread::spawn(move || {
            let mut workers: Vec<JoinHandle<()>> = Vec::new();
            for incoming in listener.incoming() {
                if stop_t.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(mut stream) = incoming {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                    // As PostgreSQL does: a reset is answered in several writes.
                    let _ = stream.set_nodelay(true);
                    let st = stats_t.clone();
                    let stop_c = stop_t.clone();
                    workers.push(thread::spawn(move || {
                        serve_conn(&mut stream, &st, &stop_c);
                    }));
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });
        Some(FakeServer { port, stop, stats, accept_thread: Some(handle) })
    }

    fn backend(&self) -> PgBackend {
        let cfg = PgConfig::new("127.0.0.1", self.port, "u", "d", "app")
            .with_busy_timeout_ms(100)
            .with_read_timeout_ms(2000);
        must(PgBackend::new(cfg), "valid loopback fake config")
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(ref gate) = self.stats.startup_gate {
            gate.release();
        }
        // Wake the blocking accept() call.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.accept_thread.take() {
            let _ = h.join();
        }
    }
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).to_string()
}

fn parse_first_two_params(body: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    // Bind: portal\0 stmt\0 num_fmt(u16) fmt_codes num_params(u16) [len(i32) bytes]...
    let Some(p1) = body.iter().position(|b| *b == 0) else { return (None, None); };
    let rest = &body[p1 + 1..];
    let Some(p2) = rest.iter().position(|b| *b == 0) else { return (None, None); };
    let mut off = p1 + 1 + p2 + 1;
    if off + 2 > body.len() { return (None, None); }
    let nfmt = ((body[off] as usize) << 8) | (body[off + 1] as usize);
    off += 2 + nfmt * 2;
    if off + 2 > body.len() { return (None, None); }
    let nparams = ((body[off] as usize) << 8) | (body[off + 1] as usize);
    off += 2;
    let mut first = None;
    let mut second = None;
    for i in 0..nparams {
        if off + 4 > body.len() { break; }
        let lraw = ((body[off] as u32) << 24)
            | ((body[off + 1] as u32) << 16)
            | ((body[off + 2] as u32) << 8)
            | (body[off + 3] as u32);
        off += 4;
        if lraw == 0xffff_ffff {
            continue;
        }
        let len = lraw as usize;
        if off + len > body.len() { break; }
        let val = body[off..off + len].to_vec();
        off += len;
        if i == 0 { first = Some(val); }
        else if i == 1 { second = Some(val); }
    }
    (first, second)
}

fn push_col_desc(rd: &mut Vec<u8>, name: &str, oid: u32, typlen: i16) {
    rd.extend_from_slice(name.as_bytes());
    rd.push(0);
    rd.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    rd.extend_from_slice(&be32(oid as usize));
    rd.extend_from_slice(&[(typlen >> 8) as u8, typlen as u8]);
    rd.extend_from_slice(&[255, 255, 255, 255, 0, 1]);
}

fn push_cell(dr: &mut Vec<u8>, data: &[u8]) {
    dr.extend_from_slice(&be32(data.len()));
    dr.extend_from_slice(data);
}

fn serve_conn(stream: &mut TcpStream, stats: &FakeStats, stop: &AtomicBool) {
    let head = match read_n(stream, 4) {
        Some(h) => h,
        None => return,
    };
    let n = len_of(&head);
    if n < 8 || read_n(stream, n - 4).is_none() {
        return;
    }
    let my_epoch = stats.restart_epoch.load(Ordering::SeqCst);
    stats.record_open();
    if let Some(ref gate) = stats.startup_gate {
        gate.wait();
    }
    if stats.fail_next_startup.swap(false, Ordering::SeqCst) {
        let mut err = Vec::new();
        err.extend_from_slice(b"SERROR\0C28P01\0Msimulated startup failure\0\0");
        let _ = stream.write_all(&backend_msg(b'E', &err));
        stats.live.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let mut start_reply = Vec::new();
    start_reply.extend_from_slice(&backend_msg(b'R', &[0, 0, 0, 0]));
    start_reply.extend_from_slice(&encoding_utf8());
    start_reply.extend_from_slice(&backend_msg(b'Z', b"I"));
    if stream.write_all(&start_reply).is_err() {
        stats.live.fetch_sub(1, Ordering::SeqCst);
        return;
    }

    let mut tx_status: u8 = b'I';
    let mut setup_done = false;
    let mut pending_sqls: Vec<String> = Vec::new();
    let mut pending_binds: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = Vec::new();
    let mut staged_rows: Vec<([u8; 16], i32)> = Vec::new();

    while !stop.load(Ordering::SeqCst) {
        match read_frontend(stream) {
            Some((b'X', _)) => {
                stats.terminates.fetch_add(1, Ordering::SeqCst);
                break;
            }
            Some((tag, body)) => {
                if stats.restart_epoch.load(Ordering::SeqCst) != my_epoch {
                    // Simulate server restart / pg_terminate_backend killing existing session.
                    let gate = stats.restart_gate.lock().unwrap().clone();
                    if let Some(gate) = gate {
                        gate.wait();
                    }
                    break;
                }
                match tag {
                    b'P' => {
                        if let Some(pos) = body.iter().position(|b| *b == 0) {
                            let sql = cstr(&body[pos + 1..]);
                            pending_sqls.push(sql);
                        } else {
                            pending_sqls.push(String::new());
                        }
                    }
                    b'B' => {
                        pending_binds.push(parse_first_two_params(&body));
                    }
                    b'S' => {
                        // The settings sent again by a reset are not a query of the pool's user.
                        let resetting = setup_done && pending_sqls.first().is_some_and(|q| q.contains("set_config"));
                        if setup_done && !resetting && stats.fail_next_query_eof.swap(false, Ordering::SeqCst) {
                            break;
                        }
                        let mut reply = Vec::new();
                        let mut saw_read_only_set = false;
                        let mut binds = pending_binds.drain(..);
                        let mut failed_pipeline = false;
                        for sql in pending_sqls.drain(..) {
                            let (p0, p1) = binds.next().unwrap_or((None, None));
                            if failed_pipeline {
                                continue;
                            }
                            reply.extend_from_slice(&backend_msg(b'1', b""));
                            reply.extend_from_slice(&backend_msg(b'2', b""));
                            if sql.contains("default_transaction_read_only") {
                                saw_read_only_set = true;
                            }
                            if sql.contains("pg_advisory_xact_lock($1)") {
                                stats.schema_lock_count.fetch_add(1, Ordering::SeqCst);
                            }
                            if sql.ends_with("FOR UPDATE") {
                                stats.for_update_count.fetch_add(1, Ordering::SeqCst);
                            }
                            if sql.starts_with("BEGIN") {
                                tx_status = if stats.begin_returns_idle.load(Ordering::SeqCst) {
                                    b'I'
                                } else {
                                    b'T'
                                };
                                reply.extend_from_slice(&backend_msg(b'n', b""));
                                reply.extend_from_slice(&backend_msg(b'C', b"BEGIN\0"));
                            } else if sql == "COMMIT" {
                                // The schema of a new writer is made in one pipeline, with its COMMIT.
                                tx_status = b'I';
                                reply.extend_from_slice(&backend_msg(b'n', b""));
                                reply.extend_from_slice(&backend_msg(b'C', b"COMMIT\0"));
                            } else if sql.contains("set_config") {
                                // The value as set, or 'on' for the setting without a parameter.
                                let behavior = *stats.reset_behavior.lock().unwrap();
                                let value = if resetting && behavior == ResetBehavior::OtherSetting && sql.contains("lock_timeout") {
                                    b"0".to_vec()
                                } else if resetting && behavior == ResetBehavior::OtherReadOnly && sql.contains("read_only") {
                                    b"off".to_vec()
                                } else {
                                    p0.unwrap_or_else(|| b"on".to_vec())
                                };
                                let mut rd = vec![0, 1];
                                push_col_desc(&mut rd, "set_config", 25, -1);
                                reply.extend_from_slice(&backend_msg(b'T', &rd));
                                if !(resetting && behavior == ResetBehavior::NoSetting) {
                                    let mut dr = vec![0, 1];
                                    push_cell(&mut dr, &value);
                                    reply.extend_from_slice(&backend_msg(b'D', &dr));
                                }
                                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 1\0"));
                            } else if sql.contains("current_user") {
                                let other = resetting && *stats.reset_behavior.lock().unwrap() == ResetBehavior::OtherUser;
                                let mut rd = vec![0, 1];
                                push_col_desc(&mut rd, "current_user", 25, -1);
                                reply.extend_from_slice(&backend_msg(b'T', &rd));
                                let mut dr = vec![0, 1];
                                push_cell(&mut dr, if other { b"login" } else { b"limited" });
                                reply.extend_from_slice(&backend_msg(b'D', &dr));
                                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 1\0"));
                            } else if sql.contains("oversized_reply") {
                                // A header alone declares 1 MiB, below max_message_bytes but
                                // above the entire replay budget. No body follows.
                                reply.extend_from_slice(&[b'D', 0, 16, 0, 4]);
                            } else if stats.lookup_text_format.load(Ordering::SeqCst) && sql.starts_with("SELECT ") && sql.contains("WHERE") {
                                // Emit a text-format (format code 0) UUID column (OID 2950 = 0x0B86) to trigger protocol decode error.
                                let mut rd = vec![0, 1];
                                rd.extend_from_slice(b"id\0");
                                rd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 11, 134, 0, 16, 255, 255, 255, 255, 0, 0]);
                                reply.extend_from_slice(&backend_msg(b'T', &rd));
                                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 0\0"));
                            } else if stats.native_shape_enabled.load(Ordering::SeqCst) && sql.contains("pg_catalog.pg_constraint") {
                                // PROJECTION_KEY query (checked BEFORE pg_attribute because its JOIN also mentions pg_attribute!).
                                let mut rd = vec![0, 1];
                                push_col_desc(&mut rd, "attname", 25, -1);
                                reply.extend_from_slice(&backend_msg(b'T', &rd));
                                let mut dr = vec![0, 1];
                                push_cell(&mut dr, b"id");
                                reply.extend_from_slice(&backend_msg(b'D', &dr));
                                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 1\0"));
                            } else if stats.native_shape_enabled.load(Ordering::SeqCst) && sql.contains("pg_catalog.pg_attribute") {
                                // SHAPE query: return 2 required columns: id (UUID=2950), ver (int4=23).
                                let mut rd = vec![0, 6];
                                push_col_desc(&mut rd, "attname", 25, -1);
                                push_col_desc(&mut rd, "atttypid", 20, 8);
                                push_col_desc(&mut rd, "attnotnull", 16, 1);
                                push_col_desc(&mut rd, "attidentity", 16, 1);
                                push_col_desc(&mut rd, "attgenerated", 16, 1);
                                push_col_desc(&mut rd, "atttypmod", 23, 4);
                                reply.extend_from_slice(&backend_msg(b'T', &rd));
                                for (cname, oid) in [("id", 2950i64), ("ver", 23i64)] {
                                    let mut dr = vec![0, 6];
                                    push_cell(&mut dr, cname.as_bytes());
                                    push_cell(&mut dr, &oid.to_be_bytes());
                                    push_cell(&mut dr, &[1]);
                                    push_cell(&mut dr, &[0]);
                                    push_cell(&mut dr, &[0]);
                                    push_cell(&mut dr, &(-1i32).to_be_bytes());
                                    reply.extend_from_slice(&backend_msg(b'D', &dr));
                                }
                                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 2\0"));
                            } else if stats.native_shape_enabled.load(Ordering::SeqCst) && sql.starts_with("INSERT INTO ") {
                                if stats.native_insert_conflict_23505.swap(false, Ordering::SeqCst) {
                                    let err = b"SERROR\0C23505\0Mduplicate key value\0nuq_test\0tlog_t\0\0";
                                    reply.extend_from_slice(&backend_msg(b'E', err));
                                    tx_status = b'E';
                                    failed_pipeline = true;
                                } else if sql.contains("ON CONFLICT (\"id\", \"ver\") DO NOTHING")
                                    && stats.append_returns_zero.swap(false, Ordering::SeqCst)
                                {
                                    reply.extend_from_slice(&backend_msg(b'n', b""));
                                    reply.extend_from_slice(&backend_msg(b'C', b"INSERT 0 0\0"));
                                } else {
                                    // Record staged row only for the primary insert/append (not the second projection create).
                                    if !sql.contains("\"view_t\"") {
                                        stats.native_append_count.fetch_add(1, Ordering::SeqCst);
                                        if let (Some(kb), Some(vb)) = (p0, p1) {
                                            if kb.len() == 16 && vb.len() == 4 {
                                                let mut k = [0u8; 16];
                                                k.copy_from_slice(&kb);
                                                let v = i32::from_be_bytes([vb[0], vb[1], vb[2], vb[3]]);
                                                staged_rows.push((k, v));
                                            }
                                        }
                                    }
                                    reply.extend_from_slice(&backend_msg(b'n', b""));
                                    reply.extend_from_slice(&backend_msg(b'C', b"INSERT 0 1\0"));
                                }
                            } else if stats.native_shape_enabled.load(Ordering::SeqCst) && sql.starts_with("UPDATE ONLY ") {
                                if stats.project_returns_zero.swap(false, Ordering::SeqCst) {
                                    reply.extend_from_slice(&backend_msg(b'n', b""));
                                    reply.extend_from_slice(&backend_msg(b'C', b"UPDATE 0\0"));
                                } else {
                                    reply.extend_from_slice(&backend_msg(b'n', b""));
                                    reply.extend_from_slice(&backend_msg(b'C', b"UPDATE 1\0"));
                                }
                            } else if stats.native_shape_enabled.load(Ordering::SeqCst) && sql.starts_with("SELECT ") && sql.contains(" LIMIT 2") {
                                if sql.ends_with("FOR UPDATE") && stats.lock_lookup_busy_55p03.swap(false, Ordering::SeqCst) {
                                    let err = b"SERROR\0C55P03\0Mcould not obtain lock\0\0";
                                    reply.extend_from_slice(&backend_msg(b'E', err));
                                    tx_status = b'E';
                                    failed_pipeline = true;
                                } else {
                                    let mut rd = vec![0, 2];
                                    push_col_desc(&mut rd, "id", 2950, 16);
                                    push_col_desc(&mut rd, "ver", 23, 4);
                                    reply.extend_from_slice(&backend_msg(b'T', &rd));
                                    if sql.ends_with("FOR UPDATE") && stats.lock_lookup_two_rows.swap(false, Ordering::SeqCst) {
                                        let fallback = [0u8; 16];
                                        let k: &[u8] = match p0.as_deref() {
                                            Some(bytes) if bytes.len() == 16 => bytes,
                                            _ => &fallback,
                                        };
                                        for v in [1i32, 2i32] {
                                            let mut dr = vec![0, 2];
                                            push_cell(&mut dr, k);
                                            push_cell(&mut dr, &v.to_be_bytes());
                                            reply.extend_from_slice(&backend_msg(b'D', &dr));
                                        }
                                        reply.extend_from_slice(&backend_msg(b'C', b"SELECT 2\0"));
                                    } else {
                                        let match_row = {
                                            let guard = stats.committed.lock().unwrap();
                                            if let Some(kb) = p0 {
                                                guard.iter().rev().find(|(k, _)| k.as_slice() == kb.as_slice()).copied()
                                            } else {
                                                None
                                            }
                                        };
                                        if let Some((k, v)) = match_row {
                                            let mut dr = vec![0, 2];
                                            push_cell(&mut dr, &k);
                                            push_cell(&mut dr, &v.to_be_bytes());
                                            reply.extend_from_slice(&backend_msg(b'D', &dr));
                                            reply.extend_from_slice(&backend_msg(b'C', b"SELECT 1\0"));
                                        } else {
                                            reply.extend_from_slice(&backend_msg(b'C', b"SELECT 0\0"));
                                        }
                                    }
                                }
                            } else if stats.native_shape_enabled.load(Ordering::SeqCst) && sql.starts_with("SELECT ") && sql.contains("ORDER BY") {
                                let mut rd = vec![0, 2];
                                push_col_desc(&mut rd, "id", 2950, 16);
                                push_col_desc(&mut rd, "ver", 23, 4);
                                reply.extend_from_slice(&backend_msg(b'T', &rd));
                                let mut rows: Vec<([u8; 16], i32)> = {
                                    let guard = stats.committed.lock().unwrap();
                                    if let Some(kb) = p0 {
                                        let after = p1
                                            .filter(|b| b.len() == 8)
                                            .map(|b| i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
                                            .unwrap_or(0);
                                        guard
                                            .iter()
                                            .filter(|(k, v)| k.as_slice() == kb.as_slice() && (*v as i64) > after)
                                            .copied()
                                            .collect()
                                    } else {
                                        Vec::new()
                                    }
                                };
                                rows.sort_by_key(|(_, v)| *v);
                                for (k, v) in &rows {
                                    let mut dr = vec![0, 2];
                                    push_cell(&mut dr, k);
                                    push_cell(&mut dr, &v.to_be_bytes());
                                    reply.extend_from_slice(&backend_msg(b'D', &dr));
                                }
                                let tag = format!("SELECT {}\0", rows.len());
                                reply.extend_from_slice(&backend_msg(b'C', tag.as_bytes()));
                            } else if sql.starts_with("SELECT 1") {
                                let mut rd = vec![0, 1];
                                rd.extend_from_slice(b"one\0");
                                rd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 8, 255, 255, 255, 255, 0, 1]);
                                reply.extend_from_slice(&backend_msg(b'T', &rd));
                                let dr = vec![0, 1, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 1];
                                reply.extend_from_slice(&backend_msg(b'D', &dr));
                                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 1\0"));
                            } else {
                                reply.extend_from_slice(&backend_msg(b'n', b""));
                                reply.extend_from_slice(&backend_msg(b'C', b"SET\0"));
                            }
                        }
                        if !setup_done {
                            let sg = stats.setup_gate.lock().unwrap().clone();
                            if let Some(ref gate) = sg {
                                gate.wait();
                            }
                            setup_done = true;
                            if saw_read_only_set {
                                stats.ro_setups.fetch_add(1, Ordering::SeqCst);
                            } else {
                                stats.rw_setups.fetch_add(1, Ordering::SeqCst);
                            }
                        } else if !resetting {
                            let delay_ms = stats.query_delay_ms.load(Ordering::SeqCst);
                            if delay_ms > 0 {
                                thread::sleep(Duration::from_millis(delay_ms as u64));
                            }
                        }
                        reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                        if stream.write_all(&reply).is_err() {
                            break;
                        }
                    }
                    b'Q' => {
                        let sql = cstr(&body);
                        if sql == "COMMIT" {
                            stats.commits.fetch_add(1, Ordering::SeqCst);
                            let behavior = *stats.commit_behavior.lock().unwrap();
                            match behavior {
                                CommitBehavior::Ok => {
                                    stats.commit_staged(&mut staged_rows);
                                    tx_status = b'I';
                                    let mut reply = backend_msg(b'C', b"COMMIT\0");
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                CommitBehavior::WrongTag => {
                                    staged_rows.clear();
                                    tx_status = b'I';
                                    let mut reply = backend_msg(b'C', b"ROLLBACK\0");
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                CommitBehavior::DropConn => {
                                    staged_rows.clear();
                                    break;
                                }
                                CommitBehavior::CommitThenDrop => {
                                    stats.commit_staged(&mut staged_rows);
                                    break;
                                }
                                CommitBehavior::MalformedError => {
                                    staged_rows.clear();
                                    tx_status = b'I';
                                    let mut reply = backend_msg(b'E', b"Mmissing sqlstate");
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                CommitBehavior::Error(code, status) => {
                                    staged_rows.clear();
                                    tx_status = status;
                                    let error = format!("SERROR\0C{}\0Mno commit\0\0", code);
                                    let mut reply = backend_msg(b'E', error.as_bytes());
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                CommitBehavior::MalformedTag => {
                                    staged_rows.clear();
                                    tx_status = b'I';
                                    let mut reply = backend_msg(b'C', b"COMMIT\0junk");
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                            }
                        } else if sql == "DISCARD ALL" {
                            let gate = stats.reset_gate.lock().unwrap().clone();
                            stats.resets.fetch_add(1, Ordering::SeqCst);
                            if let Some(gate) = gate {
                                gate.wait();
                            }
                            let (reply, status): (&[&[u8]], u8) = match *stats.reset_behavior.lock().unwrap() {
                                ResetBehavior::DropConn => break,
                                ResetBehavior::Silent => {
                                    // Reads on, so that it sees the pool close the connection.
                                    let _ = stream.set_read_timeout(None);
                                    while read_frontend(stream).is_some() {}
                                    break;
                                }
                                ResetBehavior::WrongTag => (&[b"DISCARD\0"], b'I'),
                                ResetBehavior::TagTwice => (&[b"DISCARD ALL\0", b"DISCARD ALL\0"], b'I'),
                                ResetBehavior::NotIdle => (&[b"DISCARD ALL\0"], b'T'),
                                ResetBehavior::Refused => (&[], b'I'),
                                _ => (&[b"DISCARD ALL\0"], tx_status),
                            };
                            let mut out = Vec::new();
                            for tag in reply {
                                out.extend_from_slice(&backend_msg(b'C', tag));
                            }
                            if reply.is_empty() {
                                out.extend_from_slice(&backend_msg(b'E', b"SERROR\0C57014\0Mno reset\0\0"));
                            }
                            out.extend_from_slice(&backend_msg(b'Z', &[status]));
                            if stream.write_all(&out).is_err() {
                                break;
                            }
                        } else if sql == "ROLLBACK" {
                            stats.rollbacks.fetch_add(1, Ordering::SeqCst);
                            staged_rows.clear();
                            let behavior = *stats.rollback_behavior.lock().unwrap();
                            match behavior {
                                RollbackBehavior::Ok => {
                                    tx_status = b'I';
                                    let mut reply = backend_msg(b'C', b"ROLLBACK\0");
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                RollbackBehavior::StayInTx => {
                                    tx_status = b'T';
                                    let mut reply = backend_msg(b'C', b"ROLLBACK\0");
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                RollbackBehavior::WrongTag => {
                                    tx_status = b'I';
                                    let mut reply = backend_msg(b'C', b"COMMIT\0");
                                    reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                RollbackBehavior::Refused | RollbackBehavior::LateIdle => {
                                    tx_status = b'I';
                                    let (mut reply, status) = match behavior {
                                        RollbackBehavior::Refused => (backend_msg(b'E', b"SERROR\0C57014\0Mno rollback\0\0"), b'I'),
                                        _ => (backend_msg(b'C', b"ROLLBACK\0"), b'T'),
                                    };
                                    reply.extend_from_slice(&backend_msg(b'Z', &[status]));
                                    if stream.write_all(&reply).is_err() {
                                        break;
                                    }
                                }
                                RollbackBehavior::DropConn => {
                                    break;
                                }
                            }
                        } else {
                            let mut reply = backend_msg(b'C', b"OK\0");
                            reply.extend_from_slice(&backend_msg(b'Z', &[tx_status]));
                            if stream.write_all(&reply).is_err() {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            None => break,
        }
    }
    stats.live.fetch_sub(1, Ordering::SeqCst);
}

fn config_checks(c: &mut Checks) {
    let mk = || must(PgBackend::new(PgConfig::new("127.0.0.1", 39279, "u", "d", "app")), "mk backend");
    let ok = PgPool::new(mk(), PgPoolConfig::default_config());
    c.ok(ok.is_ok(), "pool: default config accepted");

    let zero = PgPoolConfig {
        max_read_conns: 0,
        max_write_conns: 0,
        max_waiters: 1,
        acquire_timeout_ms: 100,
        max_idle_ms: 1000,
    };
    c.ok(matches!(PgPool::new(mk(), zero), Err(DbError::Misuse(_))), "pool: 0 read + 0 write refused");

    let too_many_r = PgPoolConfig { max_read_conns: 129, ..PgPoolConfig::default_config() };
    c.ok(matches!(PgPool::new(mk(), too_many_r), Err(DbError::Misuse(_))), "pool: max_read_conns > 128 refused");

    let too_many_w = PgPoolConfig { max_write_conns: 129, ..PgPoolConfig::default_config() };
    c.ok(matches!(PgPool::new(mk(), too_many_w), Err(DbError::Misuse(_))), "pool: max_write_conns > 128 refused");

    let too_many_wait = PgPoolConfig { max_waiters: 1025, ..PgPoolConfig::default_config() };
    c.ok(matches!(PgPool::new(mk(), too_many_wait), Err(DbError::Misuse(_))), "pool: max_waiters > 1024 refused");

    let zero_to = PgPoolConfig { acquire_timeout_ms: 0, ..PgPoolConfig::default_config() };
    c.ok(matches!(PgPool::new(mk(), zero_to), Err(DbError::Misuse(_))), "pool: acquire_timeout_ms == 0 refused");

    let huge_to = PgPoolConfig { acquire_timeout_ms: 3_600_001, ..PgPoolConfig::default_config() };
    c.ok(matches!(PgPool::new(mk(), huge_to), Err(DbError::Misuse(_))), "pool: acquire_timeout_ms > 3600000 refused");

    // Disabled sub-pools refuse calls without opening anything.
    let write_only = must(PgPool::new(mk(), PgPoolConfig { max_read_conns: 0, max_write_conns: 1, ..PgPoolConfig::default_config() }), "write_only");
    c.ok(matches!(write_only.snapshot(), Err(DbError::Misuse(_))) && write_only.stats().opens == 0, "pool: read disabled refuses snapshot without opening");

    let read_only = must(PgPool::new(mk(), PgPoolConfig { max_read_conns: 1, max_write_conns: 0, ..PgPoolConfig::default_config() }), "read_only");
    let cols = [("a", Column::Required(PageType::Int8))];
    let vals = [NativeValue::Int8(1)];
    c.ok(matches!(read_only.insert_native("tbl", &cols, &vals), Err(DbError::Misuse(_))) && read_only.stats().opens == 0, "pool: write disabled refuses insert_native without opening");

    // Validation happens before acquiring any connection.
    let key = [1u8; 16];
    let bad_fields: [(&str, PageType); 0] = [];
    c.ok(matches!(read_only.read_page("tbl", &bad_fields, &key, 0, 1), Err(DbError::Misuse(_))) && read_only.stats().opens == 0, "pool: invalid read_page fails before acquire");
    let fields = [("id", PageType::Uuid), ("ver", PageType::Int4)];
    for (rows, bytes) in [(0, 100), (1025, 100), (65, 0), (65, db_postgres::MAX_REPLAY_BYTES + 1)] {
        let invalid = db_postgres::ReplayLimits { rows, bytes };
        c.ok(matches!(read_only.read_replay("tbl", &fields, &key, 0, invalid),
            Err(db_postgres::ReplayError::Database(DbError::Misuse(_)))) && read_only.stats().opens == 0,
            "pool: invalid replay limits fail before acquire");
    }
    let too_many_cols: Vec<(&str, Column)> = (0..32).map(|_| ("a", Column::Required(PageType::Int8))).collect();
    c.ok(matches!(read_only.lookup("tbl", "id", LookupKey::Uuid(&key), &too_many_cols), Err(DbError::Misuse(_))) && read_only.stats().opens == 0, "pool: invalid lookup fails before acquire");
    let bad_rel1 = VersionedRelation { table: "t", fields: &[] };
    let bad_rel2 = VersionedRelation { table: "t2", fields: &[] };
    c.ok(read_only.stage_versioned("ns", &key, -1, bad_rel1, &[], bad_rel2, &[]).is_err() && read_only.stats().opens == 0, "pool: invalid stage_versioned fails before acquire");
}

fn reuse_and_discard_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port in 39275-39279"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 2, max_write_conns: 1, max_waiters: 4, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "reuse pool");

    // First snapshot opens, finish returns clean conn to idle.
    let snap = pool.snapshot();
    c.ok(snap.is_ok(), "pool: first snapshot opens");
    if let Ok(sn) = snap {
        c.ok(sn.finish().is_ok(), "pool: first snapshot finish commits");
    }
    let st = pool.stats();
    c.ok(st.opens == 1 && st.reuses == 0 && st.idle_read == 1 && st.active_read == 0, "pool: stats after first finish");

    // Second snapshot reuses.
    if let Ok(sn) = pool.snapshot() {
        c.ok(sn.finish().is_ok(), "pool: second snapshot finish commits");
    }
    let st = pool.stats();
    c.ok(st.opens == 1 && st.reuses == 1 && st.idle_read == 1 && srv.stats.opens.load(Ordering::SeqCst) == 1, "pool: second snapshot reused single session");

    // Dropping without finish() sends ROLLBACK and reuses if idle clean.
    let rb_before = srv.stats.rollbacks.load(Ordering::SeqCst);
    {
        let _sn = must(pool.snapshot(), "drop-without-finish snapshot");
    }
    let rb_after = srv.stats.rollbacks.load(Ordering::SeqCst);
    let st = pool.stats();
    c.ok(rb_after == rb_before + 1 && st.opens == 1 && st.reuses == 2 && st.discards == 0 && st.idle_read == 1, "pool: drop without finish rolls back and reuses clean session");

    // Wrong COMMIT tag -> Err + discard (never reused).
    srv.stats.set_commit(CommitBehavior::WrongTag);
    let r = must(pool.snapshot(), "wrong-tag snapshot").finish();
    let st = pool.stats();
    c.ok(matches!(r, Err(DbError::Io(_))) && st.discards == 1 && st.idle_read == 0 && st.active_read == 0, "pool: wrong COMMIT tag errors and discards connection");

    // Dropped TCP on COMMIT (unknown commit outcome!) -> Err + discard.
    srv.stats.set_commit(CommitBehavior::DropConn);
    let r = must(pool.snapshot(), "drop-commit snapshot").finish();
    let st = pool.stats();
    c.ok(matches!(r, Err(DbError::Io(_))) && st.opens == 2 && st.discards == 2 && st.idle_read == 0 && st.active_read == 0, "pool: dropped conn on COMMIT errors and discards (no reuse)");

    // Reset COMMIT to Ok, break ROLLBACK to stay in tx -> drop discards instead of reusing.
    srv.stats.set_commit(CommitBehavior::Ok);
    srv.stats.set_rollback(RollbackBehavior::StayInTx);
    {
        let _sn = must(pool.snapshot(), "stay-in-tx snapshot");
    }
    let st = pool.stats();
    c.ok(st.opens == 3 && st.discards == 3 && st.idle_read == 0 && st.active_read == 0, "pool: failed ROLLBACK (still in tx) discards connection");

    // Reset ROLLBACK to Ok, verify next snapshot opens fresh and is clean.
    srv.stats.set_rollback(RollbackBehavior::Ok);
    c.ok(must(pool.snapshot(), "fresh snapshot").finish().is_ok(), "pool: fresh session after discards succeeds");
    c.ok(pool.stats().opens == 4 && pool.stats().idle_read == 1, "pool: fresh session opened cleanly");

    let fields = [("id", PageType::Uuid), ("ver", PageType::Int4)];
    let limits = db_postgres::ReplayLimits { rows: 1024, bytes: 64 };
    let r = pool.read_replay("oversized_reply", &fields, &[1; 16], 0, limits);
    c.ok(matches!(r, Err(db_postgres::ReplayError::Database(DbError::Io(msg))) if msg.contains("reply budget"))
        && pool.stats().idle_read == 0 && pool.stats().discards == 4,
        "pool: declared replay overflow refused before reading body, session discarded");

    // Authority separation: ReadOnly setup flag was sent on every RO session, 0 RW sessions.
    c.ok(srv.stats.ro_setups.load(Ordering::SeqCst) == 4 && srv.stats.rw_setups.load(Ordering::SeqCst) == 0, "pool: RO sub-pool always sets default_transaction_read_only");
}

/// The reset between two uses: sent once for each return, confirmed or the connection is discarded, bounded
/// in time, and the pool keeps to its limit whatever the server answers.
fn session_reset_checks(c: &mut Checks) {
    // The decision, over all its inputs.
    for bits in 0..8u8 {
        let (commands, settings, broken) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        for status in 0..=255u8 {
            let want = if commands && settings && !broken && status == b'I' { ReuseAction::Reuse } else { ReuseAction::Discard };
            if session_reset_disposition(commands, settings, status, broken) != want {
                c.fail(format!("session_reset_disposition({}, {}, {}, {})", commands, settings, status, broken));
            }
            if clean_session(commands, settings, status, broken).is_some() != (want == ReuseAction::Reuse) {
                c.fail(format!("clean_session({}, {}, {}, {})", commands, settings, status, broken));
            }
        }
    }
    c.ok(session_reset_disposition(true, true, b'I', false) == ReuseAction::Reuse, "session_reset_disposition: a confirmed reset is reused");

    let Some(srv) = FakeServer::start(None) else {
        c.fail(s("pool: no free fake port for the reset test"));
        return;
    };
    // A long read timeout, so that only the reset's own limit can end the wait for a silent server.
    let backend = must(PgBackend::new(PgConfig::new("127.0.0.1", srv.port, "u", "d", "app").with_read_timeout_ms(20_000)), "reset backend");
    let pool = must(PgPool::new(
        backend,
        PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 1, acquire_timeout_ms: 15_000, max_idle_ms: 60000 },
    ), "reset pool");
    let resets = || srv.stats.resets.load(Ordering::SeqCst);
    for n in 0..3 {
        must(must(pool.snapshot(), "reset snapshot").finish(), "reset finish");
        c.ok(resets() == n + 1 && pool.stats().idle_read == 1, &format!("pool: one reset for each return ({} after {})", resets(), n + 1));
    }
    c.ok(pool.stats().opens == 1 && pool.stats().reuses == 2, "pool: a session that was reset is used again");
    use ResetBehavior as R;
    for (n, how) in [R::WrongTag, R::TagTwice, R::NotIdle, R::Refused, R::OtherSetting, R::NoSetting, R::DropConn, R::Silent, R::OtherReadOnly, R::OtherUser].into_iter().enumerate() {
        let before = pool.stats();
        let held = must(pool.snapshot(), "reset lease");
        srv.stats.set_reset(how);
        // Somebody waits for the only slot while the lease is given back.
        let p = pool.clone();
        let waiter = thread::spawn(move || p.snapshot());
        let queued = until(|| pool.metrics().read.current_waiters == 1);
        // Odd ones inside their transaction, so that a ROLLBACK goes first.
        let start = Instant::now();
        if n % 2 == 0 { must(held.finish(), "commit before a failed reset"); } else { drop(held); }
        let took = start.elapsed();
        let next = waiter.join().unwrap();
        let st = pool.stats();
        c.ok(queued && next.is_ok() && st.discards == before.discards + 1 && st.opens == before.opens + 1 && st.reuses == before.reuses + 1,
            &format!("pool: reset {:?}: discarded, never used again: {} opens, {} reuses, {} discards more", how, st.opens - before.opens, st.reuses - before.reuses, st.discards - before.discards));
        c.ok(st.active_read + st.opening_read + st.idle_read == 1, &format!("pool: reset {:?}: the pool keeps to its limit", how));
        c.ok(took < Duration::from_secs(4), &format!("pool: reset {:?}: giving the lease back ends in time ({} ms)", how, took.as_millis()));
        srv.stats.set_reset(R::Ok);
        drop(next);
        c.ok(pool.stats().idle_read == 1, &format!("pool: reset {:?}: the new session is kept", how));
    }

    // The ROLLBACK that goes first must be confirmed as well. Here only its answer is wrong: DISCARD ALL and
    // the settings after it are answered as they should be, and leave the session idle.
    for how in [RollbackBehavior::WrongTag, RollbackBehavior::Refused, RollbackBehavior::LateIdle] {
        let held = must(pool.snapshot(), "rollback lease");
        let before = pool.stats();
        let rollbacks = srv.stats.rollbacks.load(Ordering::SeqCst);
        srv.stats.set_rollback(how);
        drop(held);
        let sent = srv.stats.rollbacks.load(Ordering::SeqCst) - rollbacks;
        srv.stats.set_rollback(RollbackBehavior::Ok);
        must(must(pool.snapshot(), "after a failed rollback").finish(), "finish after a failed rollback");
        let st = pool.stats();
        c.ok(sent == 1 && st.discards == before.discards + 1 && st.opens == before.opens + 1 && st.reuses == before.reuses,
            &format!("pool: reset with ROLLBACK {:?}: discarded, never used again: {} opens, {} reuses, {} discards more", how, st.opens - before.opens, st.reuses - before.reuses, st.discards - before.discards));
    }

    // A readiness probe gives its lease back before it returns: its one deadline covers the reset too.
    let backend = must(PgBackend::new(PgConfig::new("127.0.0.1", srv.port, "u", "d", "app").with_read_timeout_ms(20_000)), "probe backend");
    let quick = must(PgPool::new(
        backend,
        PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 1, acquire_timeout_ms: 300, max_idle_ms: 60000 },
    ), "probe pool");
    for (name, pool, validate) in [("probe_with_timeout", &pool, false), ("probe", &quick, false), ("validated probe", &quick, true)] {
        let pool = pool.clone().with_validate_on_checkout(validate);
        srv.stats.set_reset(R::Ok);
        c.ok(pool.probe().is_ok() && pool.stats().idle_read == 1, &format!("pool: {}: a session to test", name));
        let before = pool.stats();
        srv.stats.set_reset(R::Silent);
        let start = Instant::now();
        let ready = if name == "probe_with_timeout" { pool.probe_with_timeout(300) } else { pool.probe() };
        let took = start.elapsed();
        let st = pool.stats();
        c.ok(ready.is_ok() && st.reuses == before.reuses + 1 && st.discards == before.discards + 1 && st.active_read + st.idle_read == 0,
            &format!("pool: {}: SELECT 1 was answered, the reset was not: ready, and the session is gone", name));
        c.ok(took < Duration::from_millis(1500), &format!("pool: {}: a silent reset ends with the deadline of 300 ms ({} ms)", name, took.as_millis()));
    }

    // A deadline later than the limit of the reset does not extend it.
    srv.stats.set_reset(R::Ok);
    c.ok(pool.probe().is_ok() && pool.stats().idle_read == 1, "pool: a long probe: a session to test");
    let before = pool.stats();
    srv.stats.set_reset(R::Silent);
    let start = Instant::now();
    let ready = pool.probe_with_timeout(15_000);
    let took = start.elapsed();
    let st = pool.stats();
    c.ok(ready.is_ok() && st.reuses == before.reuses + 1 && st.discards == before.discards + 1 && st.active_read + st.idle_read == 0,
        "pool: a long probe: SELECT 1 was answered, the reset was not: ready, and the session is gone");
    c.ok(took < Duration::from_secs(4), &format!("pool: a long probe: a silent reset ends at its own limit, not at the deadline of 15000 ms ({} ms)", took.as_millis()));

    // The limit of a reset ends with the reset: it is not left on a session that then sits idle for longer.
    srv.stats.set_reset(R::Ok);
    must(must(pool.snapshot(), "before a long idle time").finish(), "finish before a long idle time");
    let before = pool.stats();
    thread::sleep(Duration::from_millis(2200));
    let late = pool.snapshot().and_then(|x| x.finish());
    let st = pool.stats();
    c.ok(late.is_ok() && st.opens == before.opens && st.reuses == before.reuses + 1 && st.discards == before.discards && st.idle_read == 1,
        &format!("pool: a session idle for longer than the limit of a reset is used again: {}, {} opens, {} reuses, {} discards more",
            late.as_ref().map_or_else(db_query::describe, |_| s("ok")), st.opens - before.opens, st.reuses - before.reuses, st.discards - before.discards));

    // The reset runs outside the pool's lock. The server answers it only after `stats()`, which takes that lock,
    // has returned. Under the lock `stats()` could return only after the reset gave up, and so with the session
    // discarded, in every try. Outside it, only a machine that stalls for the 2 s of a reset looks the same: hence
    // up to three tries.
    let mut outside = false;
    let mut tries = 0;
    while !outside && tries < 3 {
        tries += 1;
        let held = must(pool.snapshot(), "lease for a slow reset");
        let (before, sent) = (pool.stats(), resets());
        let gate = Gate::new(false);
        srv.stats.set_reset_gate(Some(gate.clone()));
        let giver = thread::spawn(move || drop(held));
        let asked = until(|| resets() == sent + 1);
        let during = pool.stats();
        gate.release();
        giver.join().unwrap();
        srv.stats.set_reset_gate(None);
        let after = pool.stats();
        outside = asked && during.active_read == 1 && during.idle_read == 0
            && after.discards == before.discards && after.active_read == 0 && after.idle_read == 1;
    }
    c.ok(outside, &format!("pool: the pool answers while a reset waits for the server, and counts the session as in use: {} after {} tries", outside, tries));
}

fn cap_waiter_timeout_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for cap test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 250, max_idle_ms: 60000 },
    ), "cap pool");

    let held = must(pool.snapshot(), "cap held");

    // Thread 1 occupies the single waiter slot and times out.
    let p1 = pool.clone();
    let t1_entered = Arc::new(AtomicBool::new(false));
    let t1_entered_c = t1_entered.clone();
    let t1 = thread::spawn(move || {
        t1_entered_c.store(true, Ordering::SeqCst);
        p1.snapshot().map(|_| ())
    });
    let start = Instant::now();
    while !t1_entered.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(1) {
        thread::yield_now();
    }
    thread::sleep(Duration::from_millis(40));

    // Thread 2 sees full waiter queue and is rejected immediately with QueueFull.
    let rejected = pool.snapshot().map(|_| ());
    c.ok(matches!(rejected, Err(DbError::QueueFull)), "pool: waiter beyond max_waiters rejected with QueueFull");

    let t1_res = t1.join().unwrap();
    c.ok(matches!(t1_res, Err(DbError::Timeout)), "pool: waiter times out with Timeout");

    let st = pool.stats();
    c.ok(st.waiter_rejects == 1 && st.wait_timeouts == 1 && st.opens == 1, "pool: reject and timeout counters accurate");
    c.ok(srv.stats.max_live.load(Ordering::SeqCst) == 1, "pool: hard cap never exceeded on server");

    // Wakeup path: waiter acquires the released session without opening a second one.
    let p3 = pool.clone();
    let t3_entered = Arc::new(AtomicBool::new(false));
    let t3_entered_c = t3_entered.clone();
    let t3 = thread::spawn(move || {
        t3_entered_c.store(true, Ordering::SeqCst);
        p3.snapshot().and_then(|sn| sn.finish())
    });
    let start = Instant::now();
    while !t3_entered.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(1) {
        thread::yield_now();
    }
    thread::sleep(Duration::from_millis(30));
    drop(held);
    let t3_res = t3.join().unwrap();
    c.ok(t3_res.is_ok(), "pool: waiter wakes and completes after lease drop");
    c.ok(pool.stats().opens == 1 && pool.stats().reuses == 1 && srv.stats.max_live.load(Ordering::SeqCst) == 1, "pool: waiter reused single connection under cap");
}

fn inflight_open_cap_check(c: &mut Checks) {
    let gate = Gate::new(false);
    let srv = match FakeServer::start(Some(gate.clone())) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for inflight cap test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 0, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "inflight pool");

    let p1 = pool.clone();
    let t1 = thread::spawn(move || p1.snapshot().and_then(|sn| sn.finish()));

    // Wait until the server has accepted the first TCP open (opening_read == 1).
    let start = Instant::now();
    while srv.stats.opens.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(5));
    }
    c.ok(srv.stats.opens.load(Ordering::SeqCst) == 1 && pool.stats().opening_read == 1, "pool: first open is in flight");

    // With max_read_conns=1 and max_waiters=0, a second acquire MUST fail immediately!
    let r2 = pool.snapshot().map(|_| ());
    c.ok(matches!(r2, Err(DbError::QueueFull)) && pool.stats().waiter_rejects == 1, "pool: in-flight open counts against hard cap");

    gate.release();
    c.ok(t1.join().unwrap().is_ok(), "pool: in-flight open completes once gate opens");
    c.ok(srv.stats.opens.load(Ordering::SeqCst) == 1 && pool.stats().opening_read == 0, "pool: opening counter returned to 0");
}

/// A caller whose probes are used up opens a new session without looking at the idle ones, which count
/// against the cap too. For that it has to lose its slot after its last probe, to a waiter that then gives a
/// clean session back. Which of the two gets the slot is a race, so this goes on until the caller has lost it
/// three times; the cap holds in each case.
fn cap_after_failed_probe_check(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for the failed probe test"));
            return;
        }
    };
    let (mut most, mut lost, mut failed) = (0, 0, 0);
    // Who goes first is up to the scheduler; on one core it can take thousands of rounds.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(120) {
        if lost == 3 || failed > 0 || most > 1 {
            break;
        }
        let pool = must(PgPool::new(
            srv.backend(),
            PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 2, acquire_timeout_ms: 5000, max_idle_ms: 60000 },
        ), "failed probe pool").with_validate_on_checkout(true).with_max_checkout_probes(1);
        must(must(pool.snapshot(), "failed probe idle").finish(), "failed probe finish");
        let gate = Gate::new(false);
        *srv.stats.restart_gate.lock().unwrap() = Some(gate.clone());
        srv.stats.restart_epoch.fetch_add(1, Ordering::SeqCst);

        let first = Arc::new(AtomicUsize::new(0));   // 1: the prober has a session, 2: the waiter
        let start = |who: usize| {
            let (p, first) = (pool.clone(), first.clone());
            thread::spawn(move || {
                let sn = p.snapshot();
                let _ = first.compare_exchange(0, who, Ordering::SeqCst, Ordering::SeqCst);
                sn
            })
        };
        let prober = start(1);
        let mut ok = until(|| pool.stats().active_read == 1);
        let waiter = start(2);
        ok &= until(|| pool.metrics().read.current_waiters == 1);
        gate.release();
        ok &= until(|| first.load(Ordering::SeqCst) != 0);
        let (one, other) = if first.load(Ordering::SeqCst) == 1 { (prober, waiter) } else { lost += 1; (waiter, prober) };
        // The other one gets its session only after the first has given its own back.
        ok &= one.join().unwrap().and_then(|sn| sn.finish()).is_ok();
        let held = other.join().unwrap();
        let st = pool.stats();
        most = most.max(st.active_read + st.opening_read + st.idle_read);
        failed += (!ok || held.is_err()) as usize;
        *srv.stats.restart_gate.lock().unwrap() = None;
    }
    c.ok(lost > 0 || most > 1, "pool: in the failed probe test, the prober lost its slot at least once in two minutes");
    c.ok(failed == 0, &format!("pool: both callers get a session after a failed probe ({} did not)", failed));
    c.ok(most == 1, &format!("pool: a caller out of probes keeps to the cap ({} sessions for 1; it lost its slot {} times)", most, lost));
}

fn idle_expiry_and_zero_idle_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for idle expiry test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 40 },
    ), "idle expiry pool");

    must(must(pool.snapshot(), "expiry snap1").finish(), "expiry finish1");
    c.ok(pool.stats().idle_read == 1 && pool.stats().opens == 1, "pool: idle holds 1 before expiry");
    thread::sleep(Duration::from_millis(75));
    must(must(pool.snapshot(), "expiry snap2").finish(), "expiry finish2");
    let st = pool.stats();
    c.ok(st.opens == 2 && st.discards == 1 && st.reuses == 0, "pool: expired idle session discarded and replaced");

    // max_idle_ms == 0 disables reuse entirely and skips ROLLBACK round-trip on drop.
    let rb_before = srv.stats.rollbacks.load(Ordering::SeqCst);
    let pool0 = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 0 },
    ), "zero idle pool");
    {
        let _sn = must(pool0.snapshot(), "zero idle snap");
    }
    let st0 = pool0.stats();
    let rb_after = srv.stats.rollbacks.load(Ordering::SeqCst);
    c.ok(st0.opens == 1 && st0.idle_read == 0 && st0.discards == 1, "pool: max_idle_ms=0 discards on return immediately");
    c.ok(rb_after == rb_before, "pool: max_idle_ms=0 skips ROLLBACK round-trip on drop");
}

fn shutdown_and_drop_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for shutdown test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 2, max_write_conns: 1, max_waiters: 2, acquire_timeout_ms: 5000, max_idle_ms: 60000 },
    ), "shutdown pool");

    // Put 1 idle session in pool, hold 1 active session.
    must(must(pool.snapshot(), "sd snap0").finish(), "sd finish0");
    let held = must(pool.snapshot(), "sd held1");
    let held2 = must(pool.snapshot(), "sd held2");
    c.ok(pool.stats().active_read == 2 && pool.stats().idle_read == 0, "pool: 2 active read leases");
    drop(held2);
    c.ok(pool.stats().active_read == 1 && pool.stats().idle_read == 1, "pool: 1 active + 1 idle read lease");

    // Spawn a waiter (with 5 s timeout), then shutdown -> wakes immediately with Closed.
    // Occupy the second slot briefly so waiter actually waits.
    let held3 = must(pool.snapshot(), "sd held3");
    let pw = pool.clone();
    let t_wait = thread::spawn(move || pw.snapshot().map(|_| ()));
    thread::sleep(Duration::from_millis(30));

    // Return held3 to idle? No, shutdown while active=2, then waiter gets Closed immediately.
    let start = Instant::now();
    pool.shutdown();
    let wait_res = t_wait.join().unwrap();
    let elapsed_ms = start.elapsed().as_millis();
    c.ok(matches!(wait_res, Err(DbError::Closed)) && elapsed_ms < 1000, &format!("pool: shutdown wakes waiter with Closed ({} ms)", elapsed_ms));
    c.ok(pool.is_closed() && pool.stats().idle_read == 0, "pool: shutdown marks closed and clears idle");
    c.ok(matches!(pool.snapshot().map(|_| ()), Err(DbError::Closed)), "pool: acquire after shutdown returns Closed");

    // Outstanding leases discard on drop after shutdown.
    let discards_before = pool.stats().discards;
    drop(held);
    drop(held3);
    c.ok(pool.stats().active_read == 0 && pool.stats().idle_read == 0 && pool.stats().discards == discards_before + 2, "pool: outstanding leases discard after shutdown");

    // Dropping the last PgPool clone closes idle immediately and prevents outstanding lease reuse.
    let terms_before = srv.stats.terminates.load(Ordering::SeqCst);
    let pool2 = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 2, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "pool2");
    must(must(pool2.snapshot(), "pool2 snap1").finish(), "pool2 finish1");
    let out = must(pool2.snapshot(), "pool2 out");
    drop(pool2); // last clone dropped while `out` is still alive
    let finish_res = out.finish();
    c.ok(finish_res.is_ok(), "pool: outstanding snapshot still finishes after last PgPool clone dropped");
    // Give fake server thread a brief moment to read Terminate frame.
    let start = Instant::now();
    while srv.stats.terminates.load(Ordering::SeqCst) < terms_before + 1 && start.elapsed() < Duration::from_secs(1) {
        thread::sleep(Duration::from_millis(5));
    }
    c.ok(srv.stats.terminates.load(Ordering::SeqCst) >= terms_before + 1, "pool: session terminated after last PgPool clone dropped");
}

fn authority_isolation_check(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for authority isolation test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 0, acquire_timeout_ms: 200, max_idle_ms: 60000 },
    ), "auth pool");

    // Saturate the ReadOnly sub-pool.
    let _ro_held = must(pool.snapshot(), "ro_held");
    c.ok(pool.stats().active_read == 1 && srv.stats.ro_setups.load(Ordering::SeqCst) == 1, "pool: RO sub-pool saturated with RO session");

    // A ReadWrite operation must NOT be blocked by the saturated RO sub-pool and must open a
    // distinct RW session without `default_transaction_read_only`. (The fake server answers
    // catalog SHAPE with no rows, so insert_native returns Corrupt after opening the RW session
    // and rolling back cleanly.)
    let cols = [("a", Column::Required(PageType::Int8))];
    let vals = [NativeValue::Int8(42)];
    let rw_res = pool.insert_native("items", &cols, &vals);
    c.ok(matches!(rw_res, Err(DbError::Corrupt(_))), "pool: RW insert ran on its own sub-pool while RO was saturated");
    c.ok(
        srv.stats.ro_setups.load(Ordering::SeqCst) == 1 && srv.stats.rw_setups.load(Ordering::SeqCst) == 1,
        "pool: RO session set default_transaction_read_only; RW session did not",
    );
    let st = pool.stats();
    c.ok(st.opens == 2 && st.active_read == 1 && st.active_write == 0 && st.idle_write == 1, "pool: RW lease rolled back cleanly to write idle pool");
}

fn shutdown_closes_idle_check(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for shutdown idle check"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 2, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "sd idle pool");
    must(must(pool.snapshot(), "sd idle snap").finish(), "sd idle finish");
    let terms_before = srv.stats.terminates.load(Ordering::SeqCst);
    pool.shutdown();
    let start = Instant::now();
    while srv.stats.terminates.load(Ordering::SeqCst) < terms_before + 1 && start.elapsed() < Duration::from_secs(1) {
        thread::sleep(Duration::from_millis(5));
    }
    c.ok(srv.stats.terminates.load(Ordering::SeqCst) == terms_before + 1, "pool: shutdown immediately sends Terminate to idle session");
}

fn open_failure_and_inflight_shutdown_checks(c: &mut Checks) {
    // OpeningGuard releases opening slot on open_session failure.
    let srv_fail = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for open failure test"));
            return;
        }
    };
    srv_fail.stats.fail_next_startup.store(true, Ordering::SeqCst);
    let pool_f = must(PgPool::new(
        srv_fail.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "open fail pool");
    let r_fail = pool_f.snapshot().map(|_| ());
    let st_f = pool_f.stats();
    c.ok(matches!(r_fail, Err(DbError::Io(_))) && st_f.opening_read == 0 && st_f.active_read == 0 && st_f.opens == 0, "pool: open failure releases opening slot cleanly");
    c.ok(must(pool_f.snapshot(), "retry after open failure").finish().is_ok(), "pool: next acquire succeeds after open failure");
    drop(pool_f);
    drop(srv_fail);

    // shutdown() while open_session is in flight: returns Closed, discards, terminates, never enters idle.
    let gate = Gate::new(false);
    let srv = match FakeServer::start(Some(gate.clone())) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for inflight shutdown test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "inflight shutdown pool");
    let p1 = pool.clone();
    let t1 = thread::spawn(move || p1.snapshot().map(|_| ()));
    let start = Instant::now();
    while srv.stats.opens.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(5));
    }
    c.ok(pool.stats().opening_read == 1, "pool: open is in flight before shutdown");
    pool.shutdown();
    gate.release();
    let r1 = t1.join().unwrap();
    let st = pool.stats();
    c.ok(matches!(r1, Err(DbError::Closed)), "pool: in-flight open during shutdown returns Closed");
    c.ok(st.opening_read == 0 && st.active_read == 0 && st.idle_read == 0 && st.discards == 1, "pool: in-flight open during shutdown discarded, never idle");
    let start = Instant::now();
    while srv.stats.terminates.load(Ordering::SeqCst) < 1 && start.elapsed() < Duration::from_secs(1) {
        thread::sleep(Duration::from_millis(5));
    }
    c.ok(srv.stats.terminates.load(Ordering::SeqCst) == 1, "pool: in-flight open during shutdown sends Terminate");
}

fn non_last_clone_drop_and_stress_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for clone/stress test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 2, max_write_conns: 1, max_waiters: 16, acquire_timeout_ms: 2000, max_idle_ms: 60000 },
    ), "clone/stress pool");

    // Dropping a non-last PgPool clone leaves the pool open and reusing.
    let clone = pool.clone();
    must(must(clone.snapshot(), "clone snap").finish(), "clone finish");
    drop(clone);
    c.ok(!pool.is_closed() && pool.stats().idle_read == 1, "pool: dropping non-last clone keeps pool open and idle");
    must(must(pool.snapshot(), "after clone drop").finish(), "after clone drop finish");
    c.ok(pool.stats().opens == 1 && pool.stats().reuses == 1, "pool: session reused after non-last clone drop");

    // 8-thread concurrent hard-cap stress test with max_read_conns = 2.
    let cap_violated = Arc::new(AtomicBool::new(false));
    let mut handles: Vec<JoinHandle<usize>> = Vec::new();
    for _ in 0..8 {
        let p = pool.clone();
        let bad = cap_violated.clone();
        handles.push(thread::spawn(move || {
            let mut ok = 0;
            for _ in 0..10 {
                let st = p.stats();
                if st.active_read + st.opening_read + st.idle_read > 2 {
                    bad.store(true, Ordering::SeqCst);
                }
                if let Ok(sn) = p.snapshot() {
                    thread::sleep(Duration::from_millis(2));
                    let st2 = p.stats();
                    if st2.active_read + st2.opening_read + st2.idle_read > 2 {
                        bad.store(true, Ordering::SeqCst);
                    }
                    if sn.finish().is_ok() {
                        ok += 1;
                    }
                }
            }
            ok
        }));
    }
    let mut total_ok = 0;
    for h in handles {
        total_ok += h.join().unwrap();
    }
    let st = pool.stats();
    c.ok(total_ok == 80, &format!("pool: 8-thread stress completed {}/80 snapshots", total_ok));
    c.ok(!cap_violated.load(Ordering::SeqCst), "pool: active + opening + idle never exceeded 2");
    c.ok(srv.stats.max_live.load(Ordering::SeqCst) <= 2 && st.opens <= 2, "pool: server saw at most 2 sessions under 8-thread stress");
}

fn protocol_taint_regressions(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for taint regressions"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "taint pool");

    // Medium #1: stage_versioned where BEGIN replies with ReadyForQuery('I') instead of 'T'.
    srv.stats.begin_returns_idle.store(true, Ordering::SeqCst);
    let key = [7u8; 16];
    let log_fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let view_fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let row = [NativeValue::Uuid(&key), NativeValue::Int4(1)];
    let rows: [&[NativeValue]; 1] = [&row];
    let v_res = pool.stage_versioned(
        "ns",
        &key,
        0,
        VersionedRelation { table: "log_t", fields: &log_fields },
        &rows,
        VersionedRelation { table: "view_t", fields: &view_fields },
        &row,
    );
    srv.stats.begin_returns_idle.store(false, Ordering::SeqCst);
    let st = pool.stats();
    c.ok(
        matches!(v_res, Err(AppendError::Database(DbError::Io(_)))) && st.discards == 1 && st.idle_write == 0 && st.active_write == 0,
        "pool: unexpected 'I' status in stage_versioned taints and discards write session",
    );

    // Medium #2: lookup where server returns a text-format column -> Io error, tainted & discarded.
    srv.stats.lookup_text_format.store(true, Ordering::SeqCst);
    let l_res = pool.lookup("items", "id", LookupKey::Uuid(&key), &[]);
    srv.stats.lookup_text_format.store(false, Ordering::SeqCst);
    let st = pool.stats();
    c.ok(
        matches!(l_res, Err(DbError::Io(_))) && st.discards == 2 && st.idle_read == 0 && st.active_read == 0,
        "pool: text-format decode error in lookup taints and discards read session",
    );

    // A3 regression: malformed ErrorResponse on COMMIT fails closed (never treated as Ok) and discards.
    srv.stats.set_commit(CommitBehavior::MalformedError);
    let m_res = must(pool.snapshot(), "malformed-err snapshot").finish();
    srv.stats.set_commit(CommitBehavior::Ok);
    let st = pool.stats();
    c.ok(
        matches!(m_res, Err(DbError::Io(_))) && st.discards == 3 && st.idle_read == 0 && st.active_read == 0,
        "pool: malformed ErrorResponse on COMMIT errors and discards session",
    );

    // A3 regression: BEGIN returning ReadyForQuery('I') on snapshot() fails closed and discards.
    srv.stats.begin_returns_idle.store(true, Ordering::SeqCst);
    let b_res = pool.snapshot().map(|_| ());
    srv.stats.begin_returns_idle.store(false, Ordering::SeqCst);
    let st = pool.stats();
    c.ok(
        matches!(b_res, Err(DbError::Io(_))) && st.discards == 4 && st.idle_read == 0 && st.active_read == 0,
        "pool: unexpected 'I' status in snapshot() begin taints and discards read session",
    );

    // A3 Medium #4 regression: malformed CommandComplete (trailing bytes after NUL) fails closed and discards.
    srv.stats.set_commit(CommitBehavior::MalformedTag);
    let mt_res = must(pool.snapshot(), "malformed-tag snapshot").finish();
    srv.stats.set_commit(CommitBehavior::Ok);
    let st = pool.stats();
    c.ok(
        matches!(mt_res, Err(DbError::Io(_))) && st.discards == 5 && st.idle_read == 0 && st.active_read == 0,
        "pool: malformed CommandComplete on COMMIT errors and discards session",
    );

    // A3 Medium #4 regression: ROLLBACK returning wrong CommandComplete tag ("COMMIT") taints and discards.
    srv.stats.set_rollback(RollbackBehavior::WrongTag);
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let rb_fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let rb_row = [NativeValue::Uuid(&key), NativeValue::Int4(1)];
    let rb_rows: [&[NativeValue]; 1] = [&rb_row];
    let rb_res = pool.stage_versioned(
        "ns", &key, 0,
        VersionedRelation { table: "log_t", fields: &rb_fields }, &rb_rows,
        VersionedRelation { table: "view_t", fields: &rb_fields }, &rb_row,
    ).and_then(|p| p.rollback().map_err(AppendError::from));
    srv.stats.set_rollback(RollbackBehavior::Ok);
    let st = pool.stats();
    c.ok(
        matches!(rb_res, Err(AppendError::Database(DbError::Io(_)))) && st.discards == 6 && st.idle_write == 0 && st.active_write == 0,
        "pool: ROLLBACK returning wrong tag errors and discards write session",
    );
}

fn stale_idle_and_server_restart_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for stale/restart test"));
            return;
        }
    };
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 2, max_write_conns: 1, max_waiters: 4, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "stale/restart pool");
    let key = [11u8; 16];
    let fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let page_fields = [("id", PageType::Uuid), ("ver", PageType::Int4)];
    let row = [NativeValue::Uuid(&key), NativeValue::Int4(1)];

    // Warm 1 idle read and 1 idle write connection.
    c.ok(matches!(pool.lookup("notes", "id", LookupKey::Uuid(&key), &fields[1..]), Ok(None)), "pool: warm read lookup");
    c.ok(pool.insert_native("notes", &fields, &row).is_ok(), "pool: warm write insert");
    c.ok(pool.stats().idle_read == 1 && pool.stats().idle_write == 1, "pool: warmed 1 idle read + 1 idle write");

    // Kill the idle read connection on next query (simulates stale idle EOF).
    let opens_before = pool.stats().opens;
    let discards_before = pool.stats().discards;
    srv.stats.fail_next_query_eof.store(true, Ordering::SeqCst);
    let dead_read = pool.lookup("notes", "id", LookupKey::Uuid(&key), &fields[1..]);
    let st = pool.stats();
    c.ok(
        matches!(dead_read, Err(DbError::Io(_)))
            && st.opens == opens_before
            && st.discards == discards_before + 1
            && st.idle_read == 0
            && st.active_read == 0,
        "pool: stale idle read EOF errors without silent retry and discards",
    );
    // Next call reconnects automatically on a fresh session.
    let reconnected_read = pool.read_page("log_t", &page_fields, &key, 0, 10);
    c.ok(reconnected_read.is_ok() && pool.stats().opens == opens_before + 1 && pool.stats().idle_read == 1, "pool: read sub-pool reconnects after stale idle EOF");

    // Kill the idle write connection on next BEGIN (before any write SQL executes).
    let opens_before = pool.stats().opens;
    let discards_before = pool.stats().discards;
    let appends_before = srv.stats.native_append_count.load(Ordering::SeqCst);
    srv.stats.fail_next_query_eof.store(true, Ordering::SeqCst);
    let dead_write = pool.insert_native("notes", &fields, &row);
    let st = pool.stats();
    c.ok(
        matches!(dead_write, Err(DbError::Io(_)))
            && st.opens == opens_before
            && st.discards == discards_before + 1
            && st.idle_write == 0
            && st.active_write == 0
            && srv.stats.native_append_count.load(Ordering::SeqCst) == appends_before,
        "pool: stale idle write EOF fails cleanly with zero write SQL and zero retry",
    );
    // Next write call reconnects automatically.
    c.ok(pool.insert_native("notes", &fields, &row).is_ok() && pool.stats().opens == opens_before + 1, "pool: write sub-pool reconnects after stale idle EOF");

    // Simulate full server restart: bump epoch so ALL existing pooled connections die immediately.
    let opens_before = pool.stats().opens;
    let discards_before = pool.stats().discards;
    srv.stats.restart_epoch.fetch_add(1, Ordering::SeqCst);
    c.ok(matches!(pool.snapshot().map(|_| ()), Err(DbError::Io(_))), "pool: server restart kills idle read session");
    c.ok(matches!(pool.insert_native("notes", &fields, &row), Err(DbError::Io(_))), "pool: server restart kills idle write session");
    c.ok(pool.stats().discards == discards_before + 2 && pool.stats().idle_read == 0 && pool.stats().idle_write == 0, "pool: server restart discards both dead idle sessions");
    // Pool recovers automatically without recreating PgPool.
    c.ok(must(pool.snapshot(), "post-restart snap").finish().is_ok(), "pool: read recovers after server restart");
    c.ok(pool.insert_native("notes", &fields, &row).is_ok(), "pool: write recovers after server restart");
    c.ok(pool.stats().opens == opens_before + 2 && pool.stats().idle_read == 1 && pool.stats().idle_write == 1, "pool: recovered pool holds fresh healthy sessions");
}

fn mixed_idle_stack_check(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for mixed idle stack test"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 2, max_write_conns: 0, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 300 },
    ), "mixed idle pool");

    // Open two connections concurrently, return s1 first (older), wait 160 ms, return s2 (fresh).
    let s1 = must(pool.snapshot(), "mixed s1");
    let s2 = must(pool.snapshot(), "mixed s2");
    drop(s1);
    thread::sleep(Duration::from_millis(160));
    drop(s2);
    c.ok(pool.stats().idle_read == 2 && pool.stats().opens == 2, "pool: mixed stack seeded with 2 idle conns");

    // First acquire pops the fresh top entry (s2) and reuses it.
    let a = must(pool.snapshot(), "mixed a");
    c.ok(pool.stats().reuses == 1 && pool.stats().discards == 0, "pool: LIFO acquire reused fresh idle entry");

    // Wait so s1 (still on bottom of stack) crosses max_idle_ms (300 ms).
    thread::sleep(Duration::from_millis(170));
    let b = must(pool.snapshot(), "mixed b");
    let st = pool.stats();
    c.ok(st.discards == 1 && st.opens == 3 && st.reuses == 1 && st.active_read == 2, "pool: expired idle entry discarded while fresh entry remained active");
    drop(a);
    drop(b);
}

fn unknown_commit_outcome_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for unknown commit outcome test"));
            return;
        }
    };
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "unknown commit pool");
    let fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];

    // Case A: PooledPendingAppend::commit() — server commits row THEN drops socket before CommandComplete!
    let k1 = [21u8; 16];
    let r1 = [NativeValue::Uuid(&k1), NativeValue::Int4(1)];
    let rows1: [&[NativeValue]; 1] = [&r1];
    let appends_before = srv.stats.native_append_count.load(Ordering::SeqCst);
    let pending = match pool.stage_versioned(
        "ns", &k1, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows1,
        VersionedRelation { table: "view_t", fields: &fields }, &r1,
    ) {
        Ok(p) => p,
        Err(_) => {
            c.fail(s("pool: stage_versioned for unknown commit outcome failed"));
            return;
        }
    };
    // Uncommitted row is not visible yet.
    c.ok(matches!(pool.lookup("log_t", "id", LookupKey::Uuid(&k1), &fields[1..]), Ok(None)), "pool: uncommitted staged row invisible before commit");

    srv.stats.set_commit(CommitBehavior::CommitThenDrop);
    let commits_before = srv.stats.commits.load(Ordering::SeqCst);
    let discards_before = pool.stats().discards;
    let commit_res = pending.commit();
    srv.stats.set_commit(CommitBehavior::Ok);

    let st = pool.stats();
    c.ok(matches!(commit_res, Err(DbError::Io(_))), "pool: unknown commit outcome (append) returns Err(Io), never Ok");
    c.ok(srv.stats.commits.load(Ordering::SeqCst) == commits_before + 1, "pool: unknown commit outcome (append) sent exactly 1 COMMIT (no retry)");
    c.ok(srv.stats.native_append_count.load(Ordering::SeqCst) == appends_before + 1, "pool: unknown commit outcome (append) sent exactly 1 append (no duplicate)");
    c.ok(st.discards == discards_before + 1 && st.idle_write == 0 && st.active_write == 0, "pool: unknown commit outcome (append) discards tainted write connection");
    // Reconciling via a fresh read confirms the server DID commit the row!
    let check1 = pool.lookup("log_t", "id", LookupKey::Uuid(&k1), &fields[1..]);
    c.ok(
        matches!(check1, Ok(Some(ref r)) if matches!(r.as_slice(), [Value::Blob(k), Value::Int(1)] if k.as_slice() == k1)),
        "pool: reconciliation read sees committed state after unknown commit outcome (append)",
    );
    c.ok(srv.stats.committed_count() == 1, "pool: exactly 1 committed row after unknown commit outcome (append)");

    // Case B: PgPool::insert_native() — server commits row THEN drops socket before CommandComplete!
    let k2 = [22u8; 16];
    let r2 = [NativeValue::Uuid(&k2), NativeValue::Int4(7)];
    srv.stats.set_commit(CommitBehavior::CommitThenDrop);
    let commits_before = srv.stats.commits.load(Ordering::SeqCst);
    let appends_before = srv.stats.native_append_count.load(Ordering::SeqCst);
    let discards_before = pool.stats().discards;
    let ins_res = pool.insert_native("notes", &fields, &r2);
    srv.stats.set_commit(CommitBehavior::Ok);

    let st = pool.stats();
    c.ok(matches!(ins_res, Err(DbError::Io(_))), "pool: unknown commit outcome (insert_native) returns Err(Io), never Ok");
    c.ok(srv.stats.commits.load(Ordering::SeqCst) == commits_before + 1, "pool: unknown commit outcome (insert_native) sent exactly 1 COMMIT (no retry)");
    c.ok(srv.stats.native_append_count.load(Ordering::SeqCst) == appends_before + 1, "pool: unknown commit outcome (insert_native) sent exactly 1 INSERT (no duplicate)");
    c.ok(st.discards == discards_before + 1 && st.idle_write == 0 && st.active_write == 0, "pool: unknown commit outcome (insert_native) discards tainted write connection");
    let check2 = pool.lookup("notes", "id", LookupKey::Uuid(&k2), &fields[1..]);
    c.ok(
        matches!(check2, Ok(Some(ref r)) if matches!(r.as_slice(), [Value::Blob(k), Value::Int(7)] if k.as_slice() == k2)),
        "pool: reconciliation read sees committed state after unknown commit outcome (insert_native)",
    );
    c.ok(srv.stats.committed_count() == 2, "pool: exactly 2 committed rows after both unknown commit tests");
}

/// The server answers COMMIT with an ErrorResponse. For some SQLSTATEs that does not say that nothing was
/// committed: 40003 is "statement completion unknown". No path may then report a definite rollback.
fn commit_error_outcome_checks(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for the COMMIT error test"));
            return;
        }
    };
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "COMMIT error pool");
    let mut db = must(Db::open(srv.backend(), db_schema::example::schema(), Vec::new(), default_config()), "COMMIT error Db");
    let fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let k = [23u8; 16];
    let row = [NativeValue::Uuid(&k), NativeValue::Int4(1)];
    let commits = || srv.stats.commits.load(Ordering::SeqCst);
    let names = |e: &DbError, code: &str| matches!(e, DbError::Io(m) if m.contains(code));

    for (code, status) in [("40003", b'I'), ("40003", b'T'), ("40003", b'E'), ("08007", b'I'), ("57P01", b'I'), ("XX000", b'I'), ("53100", b'I')] {
        let unknown = code != "53100";
        let what = format!("COMMIT answered with {} and status {}", code, status as char);
        let answer = |b: CommitBehavior| srv.stats.set_commit(b);

        // commit_with_evidence.
        let rows: [&[NativeValue]; 1] = [&row];
        let staged = pool.stage_versioned(
            "ns", &k, 0,
            VersionedRelation { table: "log_t", fields: &fields }, &rows,
            VersionedRelation { table: "view_t", fields: &fields }, &row,
        );
        let (sent, gone) = (commits(), pool.stats().discards);
        answer(CommitBehavior::Error(code, status));
        let said = match staged.map(|p| p.commit_with_evidence()) {
            Ok(PooledCommitOutcome::Committed) => "Committed",
            Ok(PooledCommitOutcome::NotCommitted(e)) if names(&e, code) => "NotCommitted",
            Ok(PooledCommitOutcome::Unknown { error, requires_reconciliation: true }) if names(&error, code) => "Unknown",
            Ok(_) => "another error",
            Err(_) => "not staged",
        };
        answer(CommitBehavior::Ok);
        c.ok(said == if unknown { "Unknown" } else { "NotCommitted" }, &format!("{}: commit_with_evidence says {}", what, said));
        c.ok(commits() == sent + 1 && pool.stats().discards == gone + 1 && pool.stats().idle_write == 0,
            &format!("{}: commit_with_evidence sends one COMMIT and discards the session", what));

        // The paths without evidence have only the error: it names the SQLSTATE and is never `Busy`.
        let (sent, gone) = (commits(), pool.stats().discards);
        answer(CommitBehavior::Error(code, status));
        let r = pool.insert_native("notes", &fields, &row);
        answer(CommitBehavior::Ok);
        c.ok(matches!(&r, Err(e) if names(e, code)) && commits() == sent + 1 && pool.stats().discards == gone + 1,
            &format!("{}: insert_native gives the server's error once and discards the session", what));
        c.ok(pool.insert_native("notes", &fields, &row).is_ok(), &format!("{}: the pool goes on with a new session", what));

        // One connection: `is_broken` is how its owner learns that the outcome is unknown.
        let mut conn = must(srv.backend().connect(OpenMode::ReadWrite), "COMMIT error connection");
        must(conn.begin(TxMode::Write), "COMMIT error begin");
        answer(CommitBehavior::Error(code, status));
        let r = conn.commit();
        answer(CommitBehavior::Ok);
        c.ok(matches!(&r, Err(e) if names(e, code)) && !conn.in_transaction() && conn.is_broken() == unknown,
            &format!("{}: after commit the connection says broken: {}", what, conn.is_broken()));

        // `Db`, and the jobs worker, which decides by these two facts whether a job may have been done.
        let runs = Arc::new(AtomicUsize::new(0));
        let seen = runs.clone();
        let sent = commits();
        answer(CommitBehavior::Error(code, status));
        let r: Result<(), TxFailure<DbError>> = db.transaction_reported(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        answer(CommitBehavior::Ok);
        let facts = r.as_ref().err().filter(|f| names(&f.error, code)).map(|f| (f.commit_tried, f.session_lost));
        c.ok(facts == Some((true, unknown)), &format!("{}: Db reports (commit_tried, session_lost) = {:?}", what, facts));
        c.ok(runs.load(Ordering::SeqCst) == 1 && commits() == sent + 1, &format!("{}: Db does not run the work again", what));
        c.ok(db.transaction(|_| Ok(())).is_ok(), &format!("{}: the next transaction of Db commits", what));
    }

    // The same answer to every COMMIT: `Db` spaces its new connections, and a job that comes too early is not run.
    let runs = Arc::new(AtomicUsize::new(0));
    let sent = commits();
    srv.stats.set_commit(CommitBehavior::Error("XX000", b'I'));
    let end = Instant::now() + Duration::from_secs(10);
    let (mut tried, mut refused) = (0, None);
    while refused.is_none() && Instant::now() < end {
        let seen = runs.clone();
        let r: Result<(), TxFailure<DbError>> = db.transaction_reported(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        match r {
            Err(f) if f.commit_tried && f.session_lost => tried += 1,
            Err(f) => refused = Some((f.commit_tried, f.session_lost)),
            Ok(()) => break,
        }
    }
    srv.stats.set_commit(CommitBehavior::Ok);
    c.ok(tried >= 2 && refused == Some((false, true)) && runs.load(Ordering::SeqCst) == tried && commits() == sent + tried,
        &format!("COMMIT answered with XX000 each time: after {} jobs Db refuses one without running it: {:?}", tried, refused));
    let end = Instant::now() + Duration::from_secs(10);
    let mut healthy = false;
    while !healthy && Instant::now() < end {
        healthy = db.transaction(|_| Ok(())).is_ok();
        thread::sleep(Duration::from_millis(5));
    }
    c.ok(healthy, "COMMIT answered with XX000 each time, then well: Db commits again after the wait");
}

fn pooled_native_lifecycle_and_errors_offline(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for native lifecycle test"));
            return;
        }
    };
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 2, acquire_timeout_ms: 500, max_idle_ms: 60000 },
    ), "lifecycle pool");
    let fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let page_fields = [("id", PageType::Uuid), ("ver", PageType::Int4)];
    let k = [31u8; 16];
    let r1 = [NativeValue::Uuid(&k), NativeValue::Int4(1)];
    let rows1: [&[NativeValue]; 1] = [&r1];
    let stage = |expected: i32, row: &[NativeValue], rows: &[&[NativeValue]]| {
        pool.stage_versioned(
            "ns", &k, expected,
            VersionedRelation { table: "log_t", fields: &fields }, rows,
            VersionedRelation { table: "view_t", fields: &fields }, row,
        )
    };

    // 1. commit happy path
    c.ok(stage(0, &r1, &rows1).is_ok_and(|p| p.commit().is_ok()), "pool: offline stage_versioned commit");
    c.ok(pool.stats().opens == 1 && pool.stats().idle_write == 1 && srv.stats.committed_count() == 1, "pool: offline commit left 1 idle write conn");

    // 2. read_page & lookup reuse single RO session
    c.ok(matches!(pool.lookup("log_t", "id", LookupKey::Uuid(&k), &fields[1..]), Ok(Some(_))), "pool: offline lookup sees committed row");
    c.ok(matches!(pool.read_page("log_t", &page_fields, &k, 0, 10), Ok(rows) if rows.len() == 1), "pool: offline read_page sees committed row");
    c.ok(pool.stats().opens == 2 && pool.stats().reuses == 1 && pool.stats().idle_read == 1, "pool: lookup and read_page reused 1 RO session");

    // 3. explicit rollback reuses write session and persists nothing
    let rb_before = srv.stats.rollbacks.load(Ordering::SeqCst);
    let r2 = [NativeValue::Uuid(&k), NativeValue::Int4(2)];
    let rows2: [&[NativeValue]; 1] = [&r2];
    c.ok(stage(1, &r2, &rows2).is_ok_and(|p| p.rollback().is_ok()), "pool: offline stage_versioned rollback");
    c.ok(srv.stats.rollbacks.load(Ordering::SeqCst) == rb_before + 1 && srv.stats.committed_count() == 1 && pool.stats().reuses == 2, "pool: offline rollback persisted nothing and reused write session");

    // 4. drop without commit/rollback rolls back and reuses write session
    let rb_before = srv.stats.rollbacks.load(Ordering::SeqCst);
    {
        let _p = match stage(1, &r2, &rows2) {
            Ok(p) => p,
            Err(_) => { c.fail(s("pool: offline stage for drop failed")); return; }
        };
    }
    c.ok(srv.stats.rollbacks.load(Ordering::SeqCst) == rb_before + 1 && srv.stats.committed_count() == 1 && pool.stats().reuses == 3 && pool.stats().idle_write == 1, "pool: drop-without-commit rolled back and reused write session");

    // 5. AppendError::Conflict rolls back and reuses write session
    srv.stats.append_returns_zero.store(true, Ordering::SeqCst);
    let conf_res = stage(1, &r2, &rows2);
    c.ok(matches!(conf_res, Err(AppendError::Conflict)) && pool.stats().reuses == 4 && pool.stats().discards == 0, "pool: AppendError::Conflict rolled back and reused write session");

    // 6. AppendError::ProjectionMismatch rolls back and reuses write session
    srv.stats.project_returns_zero.store(true, Ordering::SeqCst);
    let pm_res = stage(1, &r2, &rows2);
    c.ok(matches!(pm_res, Err(AppendError::ProjectionMismatch)) && pool.stats().reuses == 5 && pool.stats().discards == 0, "pool: AppendError::ProjectionMismatch rolled back and reused write session");

    // 7. SQLSTATE 23505 constraint error rolls back cleanly via clear_session and reuses write session
    srv.stats.native_insert_conflict_23505.store(true, Ordering::SeqCst);
    let dup_res = stage(1, &r2, &rows2);
    c.ok(
        matches!(dup_res, Err(AppendError::Database(DbError::Constraint { .. })))
            && pool.stats().reuses == 6
            && pool.stats().discards == 0
            && pool.stats().idle_write == 1,
        "pool: 23505 constraint error rolled back via clear_session and reused write session",
    );
    // Subsequent valid commit still works on the exact same write session!
    c.ok(stage(1, &r2, &rows2).is_ok_and(|p| p.commit().is_ok()) && pool.stats().reuses == 7 && pool.stats().opens == 2, "pool: write session clean after 23505 rollback");
}

fn shutdown_with_mixed_outstanding_leases_check(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool: no free fake port for mixed shutdown test"));
            return;
        }
    };
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 2, acquire_timeout_ms: 5000, max_idle_ms: 60000 },
    ), "mixed shutdown pool");
    let k = [41u8; 16];
    let fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let r1 = [NativeValue::Uuid(&k), NativeValue::Int4(1)];
    let rows1: [&[NativeValue]; 1] = [&r1];

    // Hold BOTH an active PooledSnapshot and an active PooledPendingAppend.
    let ro_held = must(pool.snapshot(), "mixed sd ro");
    let rw_held = match pool.stage_versioned(
        "ns", &k, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows1,
        VersionedRelation { table: "view_t", fields: &fields }, &r1,
    ) {
        Ok(p) => p,
        Err(_) => { c.fail(s("pool: mixed sd stage failed")); return; }
    };

    // Spawn 1 blocked reader waiter and 1 blocked writer waiter.
    let pr = pool.clone();
    let t_r = thread::spawn(move || pr.snapshot().map(|_| ()));
    let pw = pool.clone();
    let t_w = thread::spawn(move || {
        let k2 = [42u8; 16];
        let r2 = [NativeValue::Uuid(&k2), NativeValue::Int4(1)];
        let rows2: [&[NativeValue]; 1] = [&r2];
        pw.stage_versioned(
            "ns", &k2, 0,
            VersionedRelation { table: "log_t", fields: &fields }, &rows2,
            VersionedRelation { table: "view_t", fields: &fields }, &r2,
        ).map(|_| ())
    });
    thread::sleep(Duration::from_millis(40));

    let start = Instant::now();
    pool.shutdown();
    let rr = t_r.join().unwrap();
    let rw = t_w.join().unwrap();
    let elapsed_ms = start.elapsed().as_millis();
    c.ok(
        matches!(rr, Err(DbError::Closed))
            && matches!(rw, Err(AppendError::Database(DbError::Closed)))
            && elapsed_ms < 1000,
        &format!("pool: shutdown wakes both RO and RW waiters with Closed ({} ms)", elapsed_ms),
    );

    // Drop outstanding leases without committing; both discard with Terminate and leave zero rows.
    let terms_before = srv.stats.terminates.load(Ordering::SeqCst);
    drop(ro_held);
    drop(rw_held);
    let st = pool.stats();
    c.ok(
        st.active_read == 0 && st.active_write == 0 && st.idle_read == 0 && st.idle_write == 0 && st.discards == 2,
        "pool: outstanding RO and RW leases discard cleanly after shutdown",
    );
    c.ok(srv.stats.committed_count() == 0, "pool: dropped PooledPendingAppend left zero committed rows");
    let start = Instant::now();
    while srv.stats.terminates.load(Ordering::SeqCst) < terms_before + 2 && start.elapsed() < Duration::from_secs(1) {
        thread::sleep(Duration::from_millis(5));
    }
    c.ok(srv.stats.terminates.load(Ordering::SeqCst) == terms_before + 2, "pool: both discarded leases sent Terminate");
}

// ---- Live PostgreSQL 16 checks -------------------------------------------------------------------

/// Minimal test-only PG v3 client for DDL setup, backend termination, and schema alteration in
/// `pool_checks::live_checks` (and, through `OldSqlClient`, for `select_order.rs`).
pub(crate) struct AdminClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

/// The database of every live run. A connection names its database when it opens, so each one, also those
/// that the library opens itself, is refused by a server that has no such database. Never create it on a
/// server that anything else uses.
pub(crate) const DATABASE: &str = "cascabel_disposable";
/// The `cluster_name` of a server on which sessions may be ended and settings changed. It can only be
/// set when a server starts, so one that others use does not have it by accident.
const DISPOSABLE: &str = "cascabel-disposable";

/// Where the live runs may connect: a loopback address, not a name that could mean several servers, and
/// only the database made for them.
pub(crate) fn endpoint(host: &str, database: &str) -> Result<IpAddr, String> {
    let ip = host.parse::<IpAddr>().ok().filter(|ip| ip.is_loopback())
        .ok_or_else(|| s("the host must be a loopback address such as 127.0.0.1"))?;
    if database != DATABASE {
        return Err(format!("the database must be {}", DATABASE));
    }
    Ok(ip)
}

impl AdminClient {
    /// A session on a server that is marked as disposable. The mark is read in this very session.
    pub(crate) fn connect() -> Result<AdminClient, String> {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let host = get("CASCABEL_PG_HOST").ok_or_else(|| s("missing CASCABEL_PG_HOST"))?;
        let port: u16 = get("CASCABEL_PG_PORT")
            .ok_or_else(|| s("missing CASCABEL_PG_PORT"))?
            .parse()
            .map_err(|_| s("invalid CASCABEL_PG_PORT"))?;
        let user = get("CASCABEL_PG_USER").ok_or_else(|| s("missing CASCABEL_PG_USER"))?;
        let database = get("CASCABEL_PG_DATABASE").ok_or_else(|| s("missing CASCABEL_PG_DATABASE"))?;
        AdminClient::open(&host, port, user, database, get("CASCABEL_PG_PASSWORD"))
    }

    fn open(host: &str, port: u16, user: String, database: String, password: Option<String>) -> Result<AdminClient, String> {
        let ip = endpoint(host, &database)?;
        let stream = TcpStream::connect((ip, port))
            .map_err(|e| format!("connect {}:{}: {}", ip, port, e))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut client = AdminClient { stream, buf: Vec::new() };

        let startup = frame::startup(&[
            (s("user"), user),
            (s("database"), database),
            (s("client_encoding"), s("UTF8")),
            (s("application_name"), s("cascabel-pool-test-admin")),
        ])
        .map_err(|e| format!("startup frame: {}", e.code()))?;
        client.send(&startup)?;

        let mut scram_client = None;
        let mut scram_verifier = None;
        let mut verified = false;
        let mut authed = false;
        loop {
            let (tag, body) = client.recv()?;
            match tag {
                b'R' => match frame::decode_auth(&body).ok_or_else(|| s("bad auth frame"))? {
                    Auth::Ok => {
                        if password.is_some() && !verified {
                            return Err(s("server accepted without verifying password"));
                        }
                        authed = true;
                    }
                    // The password never goes to a server that has not proved that it knows it.
                    Auth::Cleartext => return Err(s("the server asks for the password in clear text")),
                    Auth::Sasl(mechs) => {
                        if !mechs.iter().any(|m| m.as_slice() == b"SCRAM-SHA-256") {
                            return Err(s("server did not offer SCRAM-SHA-256"));
                        }
                        if password.is_none() {
                            return Err(s("SASL requested without password"));
                        }
                        let mut raw = [0u8; 18];
                        cascabel_crypto::random::fill(&mut raw).map_err(|_| s("no OS randomness"))?;
                        let nonce = cascabel_crypto::base64_encode(&raw);
                        let (sc, first) = client_first(b"", &nonce).map_err(|e| format!("scram first: {}", e.code()))?;
                        scram_client = Some(sc);
                        let msg = frame::sasl_initial(b"SCRAM-SHA-256", &first)
                            .map_err(|e| format!("sasl_initial: {}", e.code()))?;
                        client.send(&msg)?;
                    }
                    Auth::SaslContinue(data) => {
                        let sc = scram_client.take().ok_or_else(|| s("unexpected SASL continue"))?;
                        let pw = password.as_deref().ok_or_else(|| s("missing password"))?;
                        let (ver, fin) = sc.client_final(&data, pw.as_bytes())
                            .map_err(|e| format!("scram final: {}", e.code()))?;
                        scram_verifier = Some(ver);
                        let msg = frame::sasl_response(&fin).map_err(|e| format!("sasl_response: {}", e.code()))?;
                        client.send(&msg)?;
                    }
                    Auth::SaslFinal(data) => {
                        let ver = scram_verifier.take().ok_or_else(|| s("unexpected SASL final"))?;
                        ver.verify(&data).map_err(|e| format!("scram verify: {}", e.code()))?;
                        verified = true;
                    }
                    Auth::Md5 => return Err(s("unsupported MD5 auth")),
                    Auth::Other(code) => return Err(format!("unsupported auth {}", code)),
                },
                b'E' => {
                    let msg = frame::decode_error(&body)
                        .map(|f| format!("{}: {}", f.code, f.message))
                        .unwrap_or_else(|| s("malformed error"));
                    return Err(format!("startup error: {}", msg));
                }
                b'Z' => {
                    if !authed {
                        return Err(s("ready before auth ok"));
                    }
                    break;
                }
                _ => {}
            }
        }
        match client.query_text_rows("SELECT current_setting('cluster_name')") {
            Ok(rows) if rows.len() == 1 && rows[0] == DISPOSABLE => Ok(client),
            Ok(rows) => Err(format!("it is not marked as disposable (start it with cluster_name={}) ({:?})", DISPOSABLE, rows)),
            Err(e) => Err(format!("it does not say whether it is disposable: {}", e)),
        }
    }

    pub(crate) fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stream.write_all(bytes).map_err(|e| format!("write: {}", e))
    }

    pub(crate) fn recv(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            match frame::split(&self.buf, 16 * 1024 * 1024) {
                Split::Frame { tag, start, end } => {
                    let body = self.buf[start..end].to_vec();
                    self.buf.drain(..end);
                    return Ok((tag, body));
                }
                Split::TooLarge => return Err(s("message too large")),
                Split::Bad => return Err(s("bad message length")),
                Split::Need => {}
            }
            let mut chunk = [0u8; 16384];
            let n = self.stream.read(&mut chunk).map_err(|e| format!("read: {}", e))?;
            if n == 0 {
                return Err(s("unexpected EOF"));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    pub(crate) fn exec_sql(&mut self, sql: &str) -> Result<(), String> {
        let msg = frame::query(sql).map_err(|e| format!("query frame: {}", e.code()))?;
        self.send(&msg)?;
        let mut err: Option<String> = None;
        loop {
            let (tag, body) = self.recv()?;
            match tag {
                b'E' => {
                    err = Some(
                        frame::decode_error(&body)
                            .map(|f| format!("{}: {}", f.code, f.message))
                            .unwrap_or_else(|| s("malformed error")),
                    );
                }
                b'Z' => break,
                _ => {}
            }
        }
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn create_native_tables(&mut self, schema: &str) -> Result<(), String> {
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"notes\" (\"note_id\" uuid PRIMARY KEY, \"label\" text NOT NULL)",
            schema
        ))?;
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"journal\" (\"sequence\" bigint GENERATED ALWAYS AS IDENTITY, \"owner_id\" uuid NOT NULL, \"revision\" integer NOT NULL, \"data\" jsonb NOT NULL, UNIQUE (\"owner_id\", \"revision\"))",
            schema
        ))?;
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"summary\" (\"owner_id\" uuid PRIMARY KEY, \"revision\" integer NOT NULL, \"data\" jsonb NOT NULL)",
            schema
        ))?;
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"directory\" (\"entry_id\" uuid PRIMARY KEY, \"nickname\" text NOT NULL)",
            schema
        ))?;
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"claims\" (\"subject\" uuid PRIMARY KEY, \"stream_id\" uuid NOT NULL)",
            schema
        ))?;
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"leases\" (\"subject\" uuid PRIMARY KEY, \"stream_id\" uuid NOT NULL)",
            schema
        ))?;
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"other_summary\" (\"owner_id\" uuid PRIMARY KEY, \"revision\" integer NOT NULL, \"data\" jsonb NOT NULL)",
            schema
        ))?;
        self.exec_sql(&format!(
            "CREATE TABLE \"{0}\".\"listings\" (\"seq\" bigint PRIMARY KEY, \"item\" uuid UNIQUE NOT NULL, \"closed\" boolean NOT NULL, \"tags\" jsonb, \"refs\" jsonb)",
            schema
        ))
    }

    pub(crate) fn query_text_rows(&mut self, sql: &str) -> Result<Vec<String>, String> {
        let msg = frame::query(sql).map_err(|e| format!("query frame: {}", e.code()))?;
        self.send(&msg)?;
        let mut vals: Vec<String> = Vec::new();
        let mut err: Option<String> = None;
        loop {
            let (tag, body) = self.recv()?;
            match tag {
                b'D' => {
                    if let Some(cells) = frame::decode_data_row(&body) {
                        if let Some(Some(b)) = cells.first() {
                            vals.push(String::from_utf8_lossy(b).to_string());
                        }
                    }
                }
                b'E' => {
                    err = Some(
                        frame::decode_error(&body)
                            .map(|f| format!("{}: {}", f.code, f.message))
                            .unwrap_or_else(|| s("malformed error")),
                    );
                }
                b'Z' => break,
                _ => {}
            }
        }
        match err {
            Some(e) => Err(e),
            None => Ok(vals),
        }
    }

    /// The library's sessions that hold a lock on a table of `schema`. A schema of this run is used by
    /// nobody else, so these are sessions of this run, whatever else is connected to the server.
    fn pids_using(&mut self, schema: &str) -> Result<Vec<i64>, String> {
        let rows = self.query_text_rows(&format!(
            "SELECT DISTINCT a.pid::bigint FROM pg_catalog.pg_stat_activity a JOIN pg_catalog.pg_locks l ON l.pid = a.pid JOIN pg_catalog.pg_class r ON r.oid = l.relation WHERE a.datname = pg_catalog.current_database() AND a.application_name = 'cascabel-db' AND r.relnamespace = '\"{}\"'::regnamespace ORDER BY 1",
            schema
        ))?;
        let mut pids = Vec::with_capacity(rows.len());
        for r in rows {
            let pid = r.parse::<i64>().map_err(|_| format!("invalid backend pid: {}", r))?;
            pids.push(pid);
        }
        Ok(pids)
    }

    fn terminate_pids_and_wait(&mut self, pids: &[i64]) -> Result<(), String> {
        for &pid in pids {
            let res = self.query_text_rows(&format!("SELECT pg_catalog.pg_terminate_backend({})", pid))?;
            if res.as_slice() != ["t"] {
                return Err(format!("pg_terminate_backend({}) returned {:?}", pid, res));
            }
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            let mut still_alive = false;
            for &pid in pids {
                let rows = self.query_text_rows(&format!(
                    "SELECT 1 FROM pg_catalog.pg_stat_activity WHERE pid = {}",
                    pid
                ))?;
                if !rows.is_empty() {
                    still_alive = true;
                    break;
                }
            }
            if !still_alive {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(format!("terminated PIDs {:?} still present in pg_stat_activity after 2s", pids))
    }
}

impl Drop for AdminClient {
    fn drop(&mut self) {
        let _ = self.stream.write_all(&frame::terminate());
    }
}

pub fn live_checks(c: &mut Checks) {
    let pg_a = match live_backend("pool_a", 500) {
        Some(p) => p,
        None => {
            c.fail(s("live pool: backend pool_a"));
            return;
        }
    };
    let pg_b = match live_backend("pool_b", 500) {
        Some(p) => p,
        None => {
            finish(c, &pg_a, "pool_a");
            c.fail(s("live pool: backend pool_b"));
            return;
        }
    };
    let mut admin = match AdminClient::connect() {
        Ok(a) => a,
        Err(e) => {
            finish(c, &pg_a, "pool_a");
            finish(c, &pg_b, "pool_b");
            c.fail(format!("live pool: admin connect: {}", e));
            return;
        }
    };

    // Ensure both schemas exist via normal PgBackend ReadWrite connect, then create native tables.
    {
        let w_a = pg_a.connect(OpenMode::ReadWrite);
        let w_b = pg_b.connect(OpenMode::ReadWrite);
        if w_a.is_err() || w_b.is_err() {
            c.fail(s("live pool: schema creation failed"));
            finish(c, &pg_a, "pool_a");
            finish(c, &pg_b, "pool_b");
            return;
        }
        // Check ReadOnly backend refuses DDL/writes directly.
        if let Ok(mut ro) = pg_a.connect(OpenMode::ReadOnly) {
            let schema = db_schema::example::schema();
            c.ok(matches!(ro.execute(&schema, &Statement::CreateTable { entity: TAG }), Err(DbError::Misuse(_))), "live pool: ReadOnly conn refuses DDL");
            c.ok(matches!(ro.execute(&schema, &Statement::MetaInit), Err(DbError::Misuse(_))), "live pool: ReadOnly conn refuses MetaInit");
        } else {
            c.fail(s("live pool: ReadOnly connect failed"));
        }
    }
    if let Err(e) = admin.create_native_tables(pg_a.schema()) {
        c.fail(format!("live pool: create tables A: {}", e));
        finish(c, &pg_a, "pool_a");
        finish(c, &pg_b, "pool_b");
        return;
    }
    if let Err(e) = admin.create_native_tables(pg_b.schema()) {
        c.fail(format!("live pool: create tables B: {}", e));
        finish(c, &pg_a, "pool_a");
        finish(c, &pg_b, "pool_b");
        return;
    }

    let cfg = PgPoolConfig { max_read_conns: 2, max_write_conns: 1, max_waiters: 4, acquire_timeout_ms: 2000, max_idle_ms: 60000 };
    let pool_a = match (PgConfig::from_env(pg_a.schema()).and_then(|c| PgBackend::new(c.with_busy_timeout_ms(500)).ok()))
        .and_then(|b| PgPool::new(b, cfg).ok())
    {
        Some(p) => p,
        None => {
            c.fail(s("live pool: build pool_a"));
            finish(c, &pg_a, "pool_a");
            finish(c, &pg_b, "pool_b");
            return;
        }
    };
    let pool_b = match (PgConfig::from_env(pg_b.schema()).and_then(|c| PgBackend::new(c.with_busy_timeout_ms(500)).ok()))
        .and_then(|b| PgPool::new(b, cfg).ok())
    {
        Some(p) => p,
        None => {
            c.fail(s("live pool: build pool_b"));
            finish(c, &pg_a, "pool_a");
            finish(c, &pg_b, "pool_b");
            return;
        }
    };

    let note_fields = [("note_id", Column::Required(PageType::Uuid)), ("label", Column::Required(PageType::Text))];
    let ver_fields = [
        ("owner_id", Column::Required(PageType::Uuid)),
        ("revision", Column::Required(PageType::Int4)),
        ("data", Column::Required(PageType::Jsonb)),
    ];
    let page_fields = [("owner_id", PageType::Uuid), ("revision", PageType::Int4), ("data", PageType::Jsonb)];

    // 1. Native insert + duplicate constraint violation (23505) rollback & reuse.
    let k_note = [1u8; 16];
    c.ok(pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&k_note), NativeValue::Text("first")]).is_ok(), "live pool: insert_native succeeds");
    let opens_after_first = pool_a.stats().opens;
    let reuses_before_dup = pool_a.stats().reuses;
    let dup = pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&k_note), NativeValue::Text("dup")]);
    c.ok(matches!(dup, Err(DbError::Constraint { .. })), "live pool: duplicate insert_native maps to Constraint");
    c.ok(
        pool_a.stats().opens == opens_after_first
            && pool_a.stats().reuses == reuses_before_dup + 1
            && pool_a.stats().discards == 0
            && pool_a.stats().idle_write == 1,
        "live pool: 23505 constraint rollback reused single write session cleanly",
    );
    let k_note2 = [2u8; 16];
    c.ok(pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&k_note2), NativeValue::Text("second")]).is_ok(), "live pool: subsequent insert_native succeeds on reused session");
    c.ok(pool_a.stats().opens == opens_after_first && pool_a.stats().reuses == reuses_before_dup + 2, "live pool: write session reused with zero leaked tx state");

    // 2. Cross-schema isolation (pool_a vs pool_b).
    c.ok(
        matches!(pool_a.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]), Ok(Some(_))),
        "live pool: pool_a sees its own row",
    );
    c.ok(
        matches!(pool_b.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]), Ok(None)),
        "live pool: pool_b does NOT see pool_a's row (schema isolation)",
    );
    c.ok(
        pool_b.insert_native("notes", &note_fields, &[NativeValue::Uuid(&k_note), NativeValue::Text("in_b")]).is_ok(),
        "live pool: pool_b inserts same UUID independently",
    );
    c.ok(
        matches!(pool_a.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]), Ok(Some(r)) if matches!(r.as_slice(), [_, Value::Text(t)] if t == "first")),
        "live pool: pool_a row untouched by pool_b write",
    );
    c.ok(
        matches!(pool_b.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]), Ok(Some(r)) if matches!(r.as_slice(), [_, Value::Text(t)] if t == "in_b")),
        "live pool: pool_b row isolated from pool_a",
    );

    // 3. stage_versioned lifecycle (commit, rollback, drop-without-commit, Conflict) + reuse.
    let k_s = [10u8; 16];
    let stage_a = |expected: i32, body: &str| {
        let row = [NativeValue::Uuid(&k_s), NativeValue::Int4(expected + 1), NativeValue::Jsonb(body)];
        let rows: [&[NativeValue]; 1] = [&row];
        pool_a.stage_versioned(
            "pool_a:", &k_s, expected,
            VersionedRelation { table: "journal", fields: &ver_fields }, &rows,
            VersionedRelation { table: "summary", fields: &ver_fields }, &row,
        )
    };
    let opens_w = pool_a.stats().opens;
    c.ok(stage_a(0, "1").is_ok_and(|p| p.rollback().is_ok()), "live pool: stage_versioned explicit rollback");
    c.ok(matches!(pool_a.read_page("journal", &page_fields, &k_s, 0, 10), Ok(r) if r.is_empty()), "live pool: rolled-back append invisible");
    {
        let staged = stage_a(0, "1");
        c.ok(staged.is_ok(), "live pool: stage_versioned before drop");
    }
    c.ok(matches!(pool_a.read_page("journal", &page_fields, &k_s, 0, 10), Ok(r) if r.is_empty()), "live pool: dropped append invisible");
    c.ok(stage_a(0, "1").is_ok_and(|p| p.commit().is_ok()), "live pool: stage_versioned commit");
    c.ok(matches!(stage_a(0, "2"), Err(AppendError::Conflict)), "live pool: stale version Conflict");
    c.ok(
        matches!(pool_a.read_page("journal", &page_fields, &k_s, 0, 10), Ok(r) if r.len() == 1)
            && matches!(pool_a.lookup("summary", "owner_id", LookupKey::Uuid(&k_s), &ver_fields[1..]), Ok(Some(_))),
        "live pool: committed versioned append and projection visible",
    );
    c.ok(pool_a.stats().opens == opens_w && pool_a.stats().discards == 0, "live pool: full versioned lifecycle reused connections with 0 discards");

    // The largest text that one call may send is stored; a longer one is refused by a message that names the limit.
    let most = "x".repeat(1048576);
    c.ok(pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&[21u8; 16]), NativeValue::Text(&most)]).is_ok(), "live pool: 1 MiB of text is stored");
    let over = pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&[22u8; 16]), NativeValue::Text(&format!("{}x", most))]);
    c.ok(matches!(&over, Err(DbError::Misuse(m)) if m.contains("at most 1 MiB")), &format!("live pool: text over 1 MiB is refused by name: {:?}", over.err().map(|e| db_query::describe(&e))));
    c.ok(matches!(pool_a.lookup("notes", "note_id", LookupKey::Uuid(&[22u8; 16]), &note_fields[1..]), Ok(None)), "live pool: refused text is not stored");
    let list = format!("[\"{}\"]", most);
    let over = pool_a.insert_native("journal", &ver_fields, &[NativeValue::Uuid(&[23u8; 16]), NativeValue::Int4(1), NativeValue::Jsonb(&list)]);
    c.ok(matches!(&over, Err(DbError::Misuse(m)) if m.contains("1 byte to 1 MiB")), &format!("live pool: JSONB over 1 MiB is refused by name: {:?}", over.err().map(|e| db_query::describe(&e))));

    // 4. PooledSnapshot REPEATABLE READ isolation against concurrent RW commit.
    let k_iso = [20u8; 16];
    match pool_a.snapshot() {
        Ok(mut snap) => {
            c.ok(pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&k_iso), NativeValue::Text("later")]).is_ok(), "live pool: RW commit during active snapshot");
            c.ok(matches!(snap.lookup("notes", "note_id", LookupKey::Uuid(&k_iso), &note_fields[1..]), Ok(None)), "live pool: snapshot does NOT see concurrent RW commit");
            c.ok(matches!(pool_a.lookup("notes", "note_id", LookupKey::Uuid(&k_iso), &note_fields[1..]), Ok(Some(_))), "live pool: fresh read DOES see committed row");
            c.ok(matches!(snap.lookup("notes", "note_id", LookupKey::Uuid(&k_iso), &note_fields[1..]), Ok(None)), "live pool: snapshot stays stable across reads");
            c.ok(snap.finish().is_ok(), "live pool: snapshot finish succeeds");
        }
        Err(e) => c.fail(format!("live pool: snapshot failed: {}", db_query::describe(&e))),
    }
    match pool_a.snapshot() {
        Ok(mut snap2) => {
            c.ok(matches!(snap2.lookup("notes", "note_id", LookupKey::Uuid(&k_iso), &note_fields[1..]), Ok(Some(_))), "live pool: new snapshot sees previously committed row");
            c.ok(snap2.finish().is_ok(), "live pool: second snapshot finish succeeds");
        }
        Err(e) => c.fail(format!("live pool: second snapshot failed: {}", db_query::describe(&e))),
    }

    // 5. Aborted snapshot (missing table 42P01) fails closed and discards session.
    let discards_before = pool_a.stats().discards;
    match pool_a.snapshot() {
        Ok(mut bad_snap) => {
            c.ok(matches!(bad_snap.lookup("nonexistent_tbl", "note_id", LookupKey::Uuid(&k_iso), &[]), Err(DbError::Io(_))), "live pool: missing table errors with Io inside snapshot");
            c.ok(matches!(bad_snap.finish(), Err(DbError::Io(_))), "live pool: aborted snapshot finish returns Err(Io)");
            c.ok(pool_a.stats().discards >= discards_before + 1, "live pool: aborted snapshot discarded cleanly");
        }
        Err(e) => c.fail(format!("live pool: aborted snapshot open failed: {}", db_query::describe(&e))),
    }

    // 6. ReadOnly enforcement: pool cap, actual OpenMode::ReadOnly GUC, and PG SQLSTATE 25006.
    let b_ro_res = PgConfig::from_env(pg_a.schema())
        .ok_or_else(|| DbError::Misuse(s("missing env for b_ro")))
        .and_then(|c| PgBackend::new(c.with_busy_timeout_ms(500)))
        .and_then(|b| PgPool::new(b, PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 1, acquire_timeout_ms: 500, max_idle_ms: 60000 }));
    match b_ro_res {
        Ok(b_ro) => {
            c.ok(
                matches!(b_ro.insert_native("notes", &note_fields, &[NativeValue::Uuid(&k_iso), NativeValue::Text("no")]), Err(DbError::Misuse(_)))
                    && b_ro.stats().opens == 0,
                "live pool: ReadOnly pool refuses insert_native without opening",
            );
        }
        Err(e) => c.fail(format!("live pool: build b_ro failed: {}", db_query::describe(&e))),
    }
    match pg_a.connect(OpenMode::ReadOnly) {
        Ok(mut ro_conn) => {
            match ro_conn.server_read_only() {
                Ok(on) => c.ok(on, "live pool: OpenMode::ReadOnly session has default_transaction_read_only = on"),
                Err(e) => c.fail(format!("live pool: ReadOnly server_read_only failed: {}", db_query::describe(&e))),
            }
        }
        Err(e) => c.fail(format!("live pool: ReadOnly connect for GUC check failed: {}", db_query::describe(&e))),
    }
    match pg_a.connect(OpenMode::ReadWrite) {
        Ok(mut rw_conn) => {
            match rw_conn.server_read_only() {
                Ok(on) => c.ok(!on, "live pool: OpenMode::ReadWrite session has default_transaction_read_only = off"),
                Err(e) => c.fail(format!("live pool: ReadWrite server_read_only failed: {}", db_query::describe(&e))),
            }
        }
        Err(e) => c.fail(format!("live pool: ReadWrite connect for GUC check failed: {}", db_query::describe(&e))),
    }
    // Verify PostgreSQL itself rejects writes with 25006 when default_transaction_read_only = on.
    match admin.exec_sql("SELECT pg_catalog.set_config('default_transaction_read_only', 'on', false)") {
        Ok(()) => {
            let ro_write = admin.exec_sql(&format!(
                "INSERT INTO \"{}\".\"notes\" (\"note_id\", \"label\") VALUES ('00000000-0000-0000-0000-0000000000fe', 'ro_blocked')",
                pg_a.schema()
            ));
            c.ok(
                matches!(&ro_write, Err(msg) if msg.starts_with("25006:")),
                &format!("live pool: PostgreSQL rejects write under default_transaction_read_only=on with 25006 (got {:?})", ro_write),
            );
            if let Err(e) = admin.exec_sql("SELECT pg_catalog.set_config('default_transaction_read_only', 'off', false)") {
                c.fail(format!("live pool: reset default_transaction_read_only failed: {}", e));
            }
        }
        Err(e) => c.fail(format!("live pool: set default_transaction_read_only=on failed: {}", e)),
    }

    // 7. Stale idle session terminated via pg_terminate_backend + automatic reconnect.
    pool_b.shutdown();
    c.ok(
        matches!(pool_a.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]), Ok(Some(_))),
        "live pool: warmup read lookup succeeded before termination",
    );
    c.ok(
        pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&[3u8; 16]), NativeValue::Text("warm")]).is_ok(),
        "live pool: warmup write insert succeeded before termination",
    );
    let st_warm = pool_a.stats();
    c.ok(
        st_warm.idle_read == 1 && st_warm.idle_write == 1 && st_warm.active_read == 0 && st_warm.active_write == 0,
        &format!("live pool: expected exactly 1 idle read + 1 idle write before termination (got r={} w={} ar={} aw={})", st_warm.idle_read, st_warm.idle_write, st_warm.active_read, st_warm.active_write),
    );
    // Name pool_a's two sessions while both hold a table of its schema, then give them back.
    let mut target_pids: Vec<i64> = Vec::new();
    match (pool_a.snapshot(), stage_a(1, "2")) {
        (Ok(mut snap), Ok(staged)) => {
            let read = snap.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]).is_ok();
            let found = admin.pids_using(pg_a.schema());
            let back = snap.finish().is_ok() && staged.rollback().is_ok();
            let st = pool_a.stats();
            match found {
                Ok(pids) if read && back && st.idle_read == 1 && st.idle_write == 1 && st.opens == st_warm.opens => target_pids = pids,
                other => c.fail(format!("live pool: pool_a's sessions not named: {:?}", other)),
            }
        }
        _ => c.fail(s("live pool: pool_a's sessions not leased")),
    }
    c.ok(
        target_pids.len() == 2,
        &format!("live pool: found exactly pool_a's 2 backend PIDs to terminate (got {:?})", target_pids),
    );
    if target_pids.len() == 2 {
        match admin.terminate_pids_and_wait(&target_pids) {
            Ok(()) => c.ok(true, &format!("live pool: terminated PIDs {:?} and confirmed exit", target_pids)),
            Err(e) => c.fail(format!("live pool: terminate_pids_and_wait failed: {}", e)),
        }
    }
    let d_before = pool_a.stats().discards;
    let r_dead = pool_a.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]);
    c.ok(matches!(r_dead, Err(DbError::Io(_))), "live pool: terminated idle read session returns Io");
    let w_dead = pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&[4u8; 16]), NativeValue::Text("after_kill")]);
    c.ok(matches!(w_dead, Err(DbError::Io(_))), "live pool: terminated idle write session returns Io");
    c.ok(pool_a.stats().discards >= d_before + 2, "live pool: both terminated sessions discarded");
    // Automatic reconnect on subsequent calls without recreating PgPool.
    c.ok(matches!(pool_a.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]), Ok(Some(_))), "live pool: read sub-pool reconnects after pg_terminate_backend");
    c.ok(pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&[5u8; 16]), NativeValue::Text("recovered")]).is_ok(), "live pool: write sub-pool reconnects after pg_terminate_backend");

    // 8. Live schema change while connections are pooled (ALTER TABLE DROP COLUMN).
    let alter = admin.exec_sql(&format!("ALTER TABLE \"{}\".\"notes\" DROP COLUMN \"label\"", pg_a.schema()));
    c.ok(alter.is_ok(), "live pool: ALTER TABLE DROP COLUMN succeeded");
    let k_after_ddl = [6u8; 16];
    let bad_ins = pool_a.insert_native("notes", &note_fields, &[NativeValue::Uuid(&k_after_ddl), NativeValue::Text("mismatch")]);
    c.ok(matches!(bad_ins, Err(DbError::Corrupt(_))), "live pool: schema change causes insert_native to fail closed with Corrupt");
    let bad_sel = pool_a.lookup("notes", "note_id", LookupKey::Uuid(&k_note), &note_fields[1..]);
    c.ok(matches!(bad_sel, Err(DbError::Io(_))), "live pool: schema change causes lookup to fail closed with Io");
    // Unchanged table (journal/summary) continues working cleanly for both reads and writes on the same pool!
    c.ok(matches!(pool_a.read_page("journal", &page_fields, &k_s, 0, 10), Ok(r) if r.len() == 1), "live pool: unrelated table read unaffected after schema change");
    c.ok(stage_a(1, "2").is_ok_and(|p| p.commit().is_ok()), "live pool: unrelated table write succeeds after schema change");
    c.ok(matches!(pool_a.read_page("journal", &page_fields, &k_s, 0, 10), Ok(r) if r.len() == 2), "live pool: unrelated table shows 2 rows after post-DDL write");

    // 9. Shutdown with outstanding PooledSnapshot + PooledPendingAppend + blocked waiters.
    let sd_pool = match (PgConfig::from_env(pg_a.schema()).and_then(|c| PgBackend::new(c.with_busy_timeout_ms(500)).ok()))
        .and_then(|b| PgPool::new(b, PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 2, acquire_timeout_ms: 5000, max_idle_ms: 60000 }).ok())
    {
        Some(p) => p,
        None => {
            c.fail(s("live pool: build sd_pool"));
            finish(c, &pg_a, "pool_a");
            finish(c, &pg_b, "pool_b");
            return;
        }
    };
    let k_sd = [99u8; 16];
    let r_sd = [NativeValue::Uuid(&k_sd), NativeValue::Int4(1), NativeValue::Jsonb("99")];
    let rows_sd: [&[NativeValue]; 1] = [&r_sd];
    let held_ro = sd_pool.snapshot();
    let held_rw = sd_pool.stage_versioned(
        "pool_a:", &k_sd, 0,
        VersionedRelation { table: "journal", fields: &ver_fields }, &rows_sd,
        VersionedRelation { table: "summary", fields: &ver_fields }, &r_sd,
    );
    if let (Ok(ro), Ok(rw)) = (held_ro, held_rw) {
        let pr = sd_pool.clone();
        let t_r = thread::spawn(move || pr.snapshot().map(|_| ()));
        let pw = sd_pool.clone();
        let t_w = thread::spawn(move || {
            let k2 = [100u8; 16];
            let r2 = [NativeValue::Uuid(&k2), NativeValue::Int4(1), NativeValue::Jsonb("100")];
            let rows2: [&[NativeValue]; 1] = [&r2];
            pw.stage_versioned(
                "pool_a:", &k2, 0,
                VersionedRelation { table: "journal", fields: &ver_fields }, &rows2,
                VersionedRelation { table: "summary", fields: &ver_fields }, &r2,
            ).map(|_| ())
        });
        thread::sleep(Duration::from_millis(40));
        let start = Instant::now();
        sd_pool.shutdown();
        let rr = t_r.join().unwrap();
        let rw_w = t_w.join().unwrap();
        c.ok(
            matches!(rr, Err(DbError::Closed))
                && matches!(rw_w, Err(AppendError::Database(DbError::Closed)))
                && start.elapsed() < Duration::from_secs(2),
            "live pool: shutdown wakes blocked RO and RW waiters with Closed",
        );
        drop(ro);
        drop(rw);
        let st = sd_pool.stats();
        c.ok(st.active_read == 0 && st.active_write == 0 && st.idle_read == 0 && st.idle_write == 0 && st.discards == 2, "live pool: outstanding leases discard cleanly after shutdown");
        c.ok(matches!(pool_a.read_page("journal", &page_fields, &k_sd, 0, 10), Ok(r) if r.is_empty()), "live pool: uncommitted lease left zero persisted rows after shutdown");
    } else {
        c.fail(s("live pool: failed to acquire outstanding leases for shutdown test"));
    }

    pool_a.shutdown();
    drop(admin);

    live_guard_append_checks(c, &pg_a, &pg_b);
    live_metrics_checks(c, &pg_a);

    finish(c, &pg_a, "pool_a");
    finish(c, &pg_b, "pool_b");
}

fn pooled_guard_append_offline(c: &mut Checks) {
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool guard: no free fake port"));
            return;
        }
    };
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 120, max_idle_ms: 60000 },
    ), "guard pool");
    let fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let k1 = [41u8; 16];
    let k2 = [42u8; 16];
    let r1 = [NativeValue::Uuid(&k1), NativeValue::Int4(1)];
    let r2 = [NativeValue::Uuid(&k2), NativeValue::Int4(1)];
    let rows1: [&[NativeValue]; 1] = [&r1];
    let rows2: [&[NativeValue]; 1] = [&r2];

    // 1. Happy path: guard_append -> lock_row -> stage_versioned -> commit_with_insert.
    let g = must(pool.guard_append(), "guard_append");
    c.ok(srv.stats.schema_lock_count.load(Ordering::SeqCst) == 0, "pool guard: no schema-wide advisory lock taken");
    let (g, miss) = must(g.lock_row("dir_t", "id", LookupKey::Uuid(&k1), &fields[1..]), "guard lock_row miss");
    c.ok(miss.is_none() && srv.stats.for_update_count.load(Ordering::SeqCst) == 1, "pool guard: lock_row sends FOR UPDATE");
    let p = match g.stage_versioned(
        "ns", &k1, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows1,
        VersionedRelation { table: "view_t", fields: &fields }, &r1,
    ) {
        Ok(p) => p,
        Err(_) => { c.fail(s("pool guard: stage_versioned failed")); return; }
    };
    c.ok(p.commit_with_insert("dep_t", &fields, &r1).is_ok(), "pool guard: commit_with_insert succeeded");
    c.ok(srv.stats.schema_lock_count.load(Ordering::SeqCst) == 0, "pool guard: still zero schema locks after commit_with_insert");
    let st = pool.stats();
    c.ok(st.opens == 1 && st.reuses == 0 && st.idle_write == 1 && st.active_write == 0, "pool guard: healthy write conn returned after commit_with_insert");

    // 2. Lease reuse: commit_pair reuses the exact same write connection.
    let g2 = must(pool.guard_append(), "guard_append reuse for pair");
    let pair_res = g2.commit_pair(
        "ns", &k2, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows2,
        VersionedRelation { table: "view_t", fields: &fields }, &r2,
        DependentInsert { table: "dep_t", fields: &fields, row: &r2 },
        CompanionAppend { key: &k1, expected: 0, row: &r1 },
    );
    c.ok(pair_res.is_ok(), "pool guard: commit_pair succeeded on reused lease");
    let st = pool.stats();
    c.ok(st.opens == 1 && st.reuses == 1 && st.idle_write == 1 && st.active_write == 0, "pool guard: commit_pair reused connection with zero extra opens");

    // 3. Cancellation / drop mid-tx on PooledAppendGuard and PooledPendingAppend rolls back and reuses.
    let rb_before = srv.stats.rollbacks.load(Ordering::SeqCst);
    {
        let g = must(pool.guard_append(), "guard drop");
        let _ = must(g.lock_row("dir_t", "id", LookupKey::Uuid(&k1), &fields[1..]), "guard lock before drop");
    }
    c.ok(srv.stats.rollbacks.load(Ordering::SeqCst) == rb_before + 1, "pool guard: drop mid-tx rolls back");
    let rb_before = srv.stats.rollbacks.load(Ordering::SeqCst);
    {
        let g = must(pool.guard_append(), "guard drop pending");
        let p = g.stage_versioned(
            "ns", &k1, 0,
            VersionedRelation { table: "log_t", fields: &fields }, &rows1,
            VersionedRelation { table: "view_t", fields: &fields }, &r1,
        );
        c.ok(p.is_ok(), "pool guard: staged before drop");
    }
    c.ok(srv.stats.rollbacks.load(Ordering::SeqCst) == rb_before + 1, "pool guard: pending drop rolls back");
    let st = pool.stats();
    c.ok(st.opens == 1 && st.reuses == 3 && st.idle_write == 1 && st.discards == 0, "pool guard: drops return clean connection to pool");

    // 4. Domain rollbacks & local validation errors return healthy conn to pool.
    let g = must(pool.guard_append(), "guard local misuse");
    let p = g.stage_versioned(
        "ns", &k1, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows1,
        VersionedRelation { table: "view_t", fields: &fields }, &r1,
    );
    c.ok(matches!(p.map(|x| x.commit_with_insert("log_t", &fields, &r1)), Ok(Err(DbError::Misuse(_)))), "pool guard: commit_with_insert refuses primary table");
    let g = must(pool.guard_append(), "guard constraint");
    srv.stats.native_insert_conflict_23505.store(true, Ordering::SeqCst);
    let p = g.stage_versioned(
        "ns", &k1, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows1,
        VersionedRelation { table: "view_t", fields: &fields }, &r1,
    );
    c.ok(matches!(p, Err(AppendError::Database(DbError::Constraint { .. }))), "pool guard: 23505 classified as Constraint");
    srv.stats.append_returns_zero.store(true, Ordering::SeqCst);
    let g = must(pool.guard_append(), "guard conflict");
    let p = g.stage_versioned(
        "ns", &k1, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows1,
        VersionedRelation { table: "view_t", fields: &fields }, &r1,
    );
    c.ok(matches!(p, Err(AppendError::Conflict)), "pool guard: stale append returns Conflict");
    srv.stats.lock_lookup_busy_55p03.store(true, Ordering::SeqCst);
    let g = must(pool.guard_append(), "guard busy");
    c.ok(matches!(g.lock_row("dir_t", "id", LookupKey::Uuid(&k1), &fields[1..]), Err(DbError::Busy)), "pool guard: lock contention returns Busy");
    let g = must(pool.guard_append(), "guard invalid pair");
    let bad_pair = g.commit_pair(
        "ns", &k1, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows1,
        VersionedRelation { table: "view_t", fields: &fields }, &r1,
        DependentInsert { table: "log_t", fields: &fields, row: &r1 },
        CompanionAppend { key: &k2, expected: 0, row: &r2 },
    );
    c.ok(matches!(bad_pair, Err(AppendError::Database(DbError::Misuse(_)))), "pool guard: invalid pair returns Misuse");
    let st = pool.stats();
    c.ok(st.opens == 1 && st.discards == 0 && st.idle_write == 1 && st.active_write == 0, "pool guard: domain rollbacks reuse single clean connection");

    // 5. Pool exhaustion: max_write_conns == 1, max_waiters == 1, acquire_timeout_ms == 120.
    let held = must(pool.guard_append(), "guard held for exhaustion");
    let p_wait = pool.clone();
    let p_full = pool.clone();
    let t_wait = thread::spawn(move || p_wait.guard_append().map(|_| ()));
    thread::sleep(Duration::from_millis(25));
    let full_res = p_full.guard_append().map(|_| ());
    let wait_res = t_wait.join().unwrap();
    c.ok(matches!(full_res, Err(DbError::QueueFull)), "pool guard: waiter cap rejects with QueueFull");
    c.ok(matches!(wait_res, Err(DbError::Timeout)), "pool guard: blocked waiter times out with Timeout");
    c.ok(held.rollback().is_ok(), "pool guard: active lease unaffected by waiter exhaustion");

    // 6. Ambiguous lock_row (2 rows) returns Corrupt and discards lease.
    let discards_before = pool.stats().discards;
    srv.stats.lock_lookup_two_rows.store(true, Ordering::SeqCst);
    let g = must(pool.guard_append(), "guard ambiguous lock");
    c.ok(matches!(g.lock_row("dir_t", "id", LookupKey::Uuid(&k1), &fields[1..]), Err(DbError::Corrupt(_))), "pool guard: ambiguous lock_row returns Corrupt");
    let st = pool.stats();
    c.ok(st.discards == discards_before + 1 && st.idle_write == 0 && st.active_write == 0, "pool guard: ambiguous lock_row discards connection");

    // 7. Begin returning idle status ('I') instead of 'T' returns Io and discards lease.
    let discards_before = pool.stats().discards;
    srv.stats.begin_returns_idle.store(true, Ordering::SeqCst);
    let bad_begin = pool.guard_append();
    srv.stats.begin_returns_idle.store(false, Ordering::SeqCst);
    c.ok(matches!(bad_begin, Err(DbError::Io(_))), "pool guard: BEGIN returning idle returns Io");
    let st = pool.stats();
    c.ok(st.discards == discards_before + 1 && st.idle_write == 0 && st.active_write == 0, "pool guard: bad BEGIN discards connection");

    // 8. Ambiguous commit (CommitThenDrop) on commit_with_insert and commit_pair — zero auto-retry, discarded, reconciled!
    let k3 = [43u8; 16];
    let r3 = [NativeValue::Uuid(&k3), NativeValue::Int4(1)];
    let rows3: [&[NativeValue]; 1] = [&r3];
    let g = must(pool.guard_append(), "guard ambiguous commit_with_insert");
    let p = match g.stage_versioned(
        "ns", &k3, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows3,
        VersionedRelation { table: "view_t", fields: &fields }, &r3,
    ) {
        Ok(p) => p,
        Err(_) => { c.fail(s("pool guard: stage for ambiguous commit failed")); return; }
    };
    let commits_before = srv.stats.commits.load(Ordering::SeqCst);
    let discards_before = pool.stats().discards;
    srv.stats.set_commit(CommitBehavior::CommitThenDrop);
    let cwi = p.commit_with_insert("dep_t", &fields, &r3);
    srv.stats.set_commit(CommitBehavior::Ok);
    c.ok(matches!(cwi, Err(DbError::Io(_))), "pool guard: CommitThenDrop on commit_with_insert returns Io");
    c.ok(srv.stats.commits.load(Ordering::SeqCst) == commits_before + 1, "pool guard: commit_with_insert sent exactly 1 COMMIT (no retry)");
    c.ok(pool.stats().discards == discards_before + 1 && pool.stats().idle_write == 0, "pool guard: commit_with_insert discarded connection");
    c.ok(matches!(pool.lookup("log_t", "id", LookupKey::Uuid(&k3), &fields[1..]), Ok(Some(_))), "pool guard: reconciliation sees committed row after commit_with_insert drop");

    let k4 = [44u8; 16];
    let r4 = [NativeValue::Uuid(&k4), NativeValue::Int4(1)];
    let rows4: [&[NativeValue]; 1] = [&r4];
    let g = must(pool.guard_append(), "guard ambiguous commit_pair");
    let commits_before = srv.stats.commits.load(Ordering::SeqCst);
    let discards_before = pool.stats().discards;
    srv.stats.set_commit(CommitBehavior::CommitThenDrop);
    let cp = g.commit_pair(
        "ns", &k4, 0,
        VersionedRelation { table: "log_t", fields: &fields }, &rows4,
        VersionedRelation { table: "view_t", fields: &fields }, &r4,
        DependentInsert { table: "dep_t", fields: &fields, row: &r4 },
        CompanionAppend { key: &k3, expected: 0, row: &r3 },
    );
    srv.stats.set_commit(CommitBehavior::Ok);
    c.ok(matches!(cp, Err(AppendError::Database(DbError::Io(_)))), "pool guard: CommitThenDrop on commit_pair returns Io");
    c.ok(srv.stats.commits.load(Ordering::SeqCst) == commits_before + 1, "pool guard: commit_pair sent exactly 1 COMMIT (no retry)");
    c.ok(pool.stats().discards == discards_before + 1 && pool.stats().idle_write == 0, "pool guard: commit_pair discarded connection");
    c.ok(matches!(pool.lookup("log_t", "id", LookupKey::Uuid(&k4), &fields[1..]), Ok(Some(_))), "pool guard: reconciliation sees committed row after commit_pair drop");

    // 9. Authority isolation: read-only pool rejects guard_append with Misuse.
    let ro_only = must(PgPool::new(
        srv.backend(),
        PgPoolConfig { max_read_conns: 1, max_write_conns: 0, max_waiters: 1, acquire_timeout_ms: 100, max_idle_ms: 60000 },
    ), "ro-only guard pool");
    c.ok(matches!(ro_only.guard_append(), Err(DbError::Misuse(_))), "pool guard: read-only pool rejects guard_append");

    // 10. Shutdown while guard is active discards lease cleanly and wakes waiters with Closed.
    let held_sd = must(pool.guard_append(), "guard held for shutdown");
    let pw = pool.clone();
    let tw = thread::spawn(move || pw.guard_append().map(|_| ()));
    thread::sleep(Duration::from_millis(25));
    pool.shutdown();
    c.ok(matches!(tw.join().unwrap(), Err(DbError::Closed)), "pool guard: shutdown wakes waiter with Closed");
    c.ok(matches!(pool.guard_append(), Err(DbError::Closed)), "pool guard: new guard_append after shutdown returns Closed");
    let discards_before_drop = pool.stats().discards;
    drop(held_sd);
    let st = pool.stats();
    c.ok(st.discards == discards_before_drop + 1 && st.idle_write == 0 && st.active_write == 0, "pool guard: active guard discarded cleanly after shutdown");
}

fn live_guard_append_checks(c: &mut Checks, pg_a: &PgBackend, pg_b: &PgBackend) {
    let mut admin = match AdminClient::connect() {
        Ok(a) => a,
        Err(e) => { c.fail(format!("live pool guard: admin connect: {}", e)); return; }
    };
    let subject = [51u8; 16];
    let subject_hex = "33333333-3333-3333-3333-333333333333";
    let dup_hex = "44444444-4444-4444-4444-444444444444";
    for schema in [pg_a.schema(), pg_b.schema()] {
        let _ = admin.exec_sql(&format!(
            "INSERT INTO \"{0}\".\"directory\" (\"entry_id\", \"nickname\") VALUES ('{1}', 'alias'), ('{2}', 'alias')",
            schema, subject_hex, dup_hex
        ));
    }
    let make_backend = |schema: &str, busy_ms: u32| {
        PgConfig::from_env(schema).and_then(|cfg| PgBackend::new(cfg.with_busy_timeout_ms(busy_ms)).ok())
    };
    let (Some(ba), Some(bb), Some(bprobe), Some(bex)) = (
        make_backend(pg_a.schema(), 2000),
        make_backend(pg_b.schema(), 2000),
        make_backend(pg_a.schema(), 60),
        make_backend(pg_a.schema(), 2000),
    ) else {
        c.fail(s("live pool guard: failed to build backends"));
        return;
    };
    let cfg = PgPoolConfig { max_read_conns: 2, max_write_conns: 2, max_waiters: 2, acquire_timeout_ms: 2000, max_idle_ms: 60000 };
    let pool_a = must(PgPool::new(ba, cfg), "live guard pool_a");
    let pool_b = must(PgPool::new(bb, cfg), "live guard pool_b");
    let probe_pool = must(PgPool::new(bprobe, cfg), "live guard probe_pool");
    let ver_fields = [
        ("owner_id", Column::Required(PageType::Uuid)),
        ("revision", Column::Required(PageType::Int4)),
        ("data", Column::Required(PageType::Jsonb)),
    ];
    let claim_fields = [
        ("subject", Column::Required(PageType::Uuid)),
        ("stream_id", Column::Required(PageType::Uuid)),
    ];

    // 1. Happy path + lock contention + commit_with_insert + tenant/schema isolation.
    let k1 = [61u8; 16];
    let r1 = [NativeValue::Uuid(&k1), NativeValue::Int4(1), NativeValue::Jsonb("1")];
    let rows1: [&[NativeValue]; 1] = [&r1];
    let g = must(pool_a.guard_append(), "live guard_append");
    let (g, locked) = must(g.lock_row("directory", "entry_id", LookupKey::Uuid(&subject), &[]), "live lock_row");
    c.ok(locked.is_some(), "live pool guard: lock_row found row");
    let busy_res = probe_pool.guard_append().and_then(|pg| {
        pg.lock_row("directory", "entry_id", LookupKey::Uuid(&subject), &[]).map(|_| ())
    });
    c.ok(matches!(busy_res, Err(DbError::Busy)), "live pool guard: row lock held until commit");
    let p = match g.stage_versioned(
        "ga:", &k1, 0,
        VersionedRelation { table: "journal", fields: &ver_fields }, &rows1,
        VersionedRelation { table: "summary", fields: &ver_fields }, &r1,
    ) {
        Ok(p) => p,
        Err(_) => { c.fail(s("live pool guard: stage_versioned failed")); return; }
    };
    c.ok(p.commit_with_insert("claims", &claim_fields, &[NativeValue::Uuid(&subject), NativeValue::Uuid(&k1)]).is_ok(), "live pool guard: commit_with_insert ok");
    c.ok(probe_pool.guard_append().and_then(|pg| pg.lock_row("directory", "entry_id", LookupKey::Uuid(&subject), &[]).map(|_| ())).is_ok(), "live pool guard: lock released after commit");
    // Tenant/schema isolation: pool_b must NOT see pool_a's claim or stream!
    c.ok(matches!(pool_b.lookup("claims", "subject", LookupKey::Uuid(&subject), &claim_fields[1..]), Ok(None)), "live pool guard: claim isolated across schemas");
    c.ok(matches!(pool_a.lookup("claims", "subject", LookupKey::Uuid(&subject), &claim_fields[1..]), Ok(Some(_))), "live pool guard: claim visible in owner schema");

    // 2. Concurrent competing claims across two writers.
    let race_subject = [52u8; 16];
    let gate = Arc::new(Barrier::new(2));
    let race = |pool: PgPool, b: u8, barrier: Arc<Barrier>| {
        thread::spawn(move || {
            let id = [b; 16];
            let r = [NativeValue::Uuid(&id), NativeValue::Int4(1), NativeValue::Jsonb("7")];
            let rows: [&[NativeValue]; 1] = [&r];
            let vf = [
                ("owner_id", Column::Required(PageType::Uuid)),
                ("revision", Column::Required(PageType::Int4)),
                ("data", Column::Required(PageType::Jsonb)),
            ];
            let cf = [
                ("subject", Column::Required(PageType::Uuid)),
                ("stream_id", Column::Required(PageType::Uuid)),
            ];
            let pending = pool.guard_append().ok()?.stage_versioned(
                "ga:", &id, 0,
                VersionedRelation { table: "journal", fields: &vf }, &rows,
                VersionedRelation { table: "summary", fields: &vf }, &r,
            ).ok()?;
            barrier.wait();
            match pending.commit_with_insert("claims", &cf, &[NativeValue::Uuid(&race_subject), NativeValue::Uuid(&id)]) {
                Ok(()) => Some(true),
                Err(DbError::Constraint { kind: db_query::ConstraintKind::Unique, .. }) => Some(false),
                _ => None,
            }
        })
    };
    let h1 = race(pool_a.clone(), 62, gate.clone());
    let h2 = race(pool_a.clone(), 63, gate);
    let (winner, loser) = match (h1.join().unwrap(), h2.join().unwrap()) {
        (Some(true), Some(false)) => (62u8, 63u8),
        (Some(false), Some(true)) => (63u8, 62u8),
        _ => { c.fail(s("live pool guard: competing claims did not yield 1 win + 1 Unique")); return; }
    };
    c.ok(
        matches!(pool_a.lookup("summary", "owner_id", LookupKey::Uuid(&[winner; 16]), &[]), Ok(Some(_)))
            && matches!(pool_a.lookup("summary", "owner_id", LookupKey::Uuid(&[loser; 16]), &[]), Ok(None)),
        "live pool guard: concurrent claim keeps only winner",
    );

    // 3. Opposing commit_pair UUID order serializes cleanly.
    let pair_gate = Arc::new(Barrier::new(2));
    let pair_race = |pool: PgPool, a: u8, b: u8, barrier: Arc<Barrier>| {
        thread::spawn(move || {
            let ka = [a; 16];
            let kb = [b; 16];
            let ra = [NativeValue::Uuid(&ka), NativeValue::Int4(1), NativeValue::Jsonb("1")];
            let rb = [NativeValue::Uuid(&kb), NativeValue::Int4(1), NativeValue::Jsonb("9")];
            let rows_a: [&[NativeValue]; 1] = [&ra];
            let vf = [
                ("owner_id", Column::Required(PageType::Uuid)),
                ("revision", Column::Required(PageType::Int4)),
                ("data", Column::Required(PageType::Jsonb)),
            ];
            let cf = [
                ("subject", Column::Required(PageType::Uuid)),
                ("stream_id", Column::Required(PageType::Uuid)),
            ];
            let guard = pool.guard_append().ok()?;
            barrier.wait();
            match guard.commit_pair(
                "ga:", &ka, 0,
                VersionedRelation { table: "journal", fields: &vf }, &rows_a,
                VersionedRelation { table: "summary", fields: &vf }, &ra,
                DependentInsert { table: "claims", fields: &cf, row: &[NativeValue::Uuid(&ka), NativeValue::Uuid(&ka)] },
                CompanionAppend { key: &kb, expected: 0, row: &rb },
            ) {
                Ok(()) => Some(true),
                Err(AppendError::Conflict) => Some(false),
                _ => None,
            }
        })
    };
    let p1 = pair_race(pool_a.clone(), 64, 65, pair_gate.clone());
    let p2 = pair_race(pool_a.clone(), 65, 64, pair_gate);
    c.ok(
        matches!((p1.join().unwrap(), p2.join().unwrap()), (Some(true), Some(false)) | (Some(false), Some(true))),
        "live pool guard: opposing commit_pair writers serialize to 1 win + 1 Conflict",
    );

    // 4. Stale head rollback, cancellation drop, and lease reuse stay bounded.
    let st_before = pool_a.stats();
    let stale_res = pool_a.guard_append().and_then(|g| {
        let (g, _) = g.lock_row("directory", "entry_id", LookupKey::Uuid(&subject), &[])?;
        match g.stage_versioned(
            "ga:", &k1, 0,
            VersionedRelation { table: "journal", fields: &ver_fields }, &rows1,
            VersionedRelation { table: "summary", fields: &ver_fields }, &r1,
        ) {
            Err(AppendError::Conflict) => Ok(()),
            _ => Err(DbError::Io("expected conflict".to_string())),
        }
    });
    c.ok(stale_res.is_ok(), "live pool guard: stale head rolls back cleanly");
    {
        let k_drop = [66u8; 16];
        let r_drop = [NativeValue::Uuid(&k_drop), NativeValue::Int4(1), NativeValue::Jsonb("1")];
        let rows_d: [&[NativeValue]; 1] = [&r_drop];
        if let Ok(g) = pool_a.guard_append() {
            let _ = g.stage_versioned(
                "ga:", &k_drop, 0,
                VersionedRelation { table: "journal", fields: &ver_fields }, &rows_d,
                VersionedRelation { table: "summary", fields: &ver_fields }, &r_drop,
            );
        }
    }
    c.ok(matches!(pool_a.lookup("summary", "owner_id", LookupKey::Uuid(&[66u8; 16]), &[]), Ok(None)), "live pool guard: dropped pending append invisible");
    c.ok(pool_a.stats().opens == st_before.opens, "live pool guard: stale rollback and drop reused existing connections");

    // 5. Ambiguous lock_row returns Corrupt, discards connection, and releases lock.
    let d_before = pool_a.stats().discards;
    let ambig = pool_a.guard_append().and_then(|g| g.lock_row("directory", "nickname", LookupKey::Text("alias"), &[]));
    c.ok(matches!(ambig, Err(DbError::Corrupt(_))) && pool_a.stats().discards == d_before + 1, "live pool guard: ambiguous lock_row discards connection");

    // 6. Pooled 03-07 reuse: commit_event, commit_pair_two, stage_after + cleanup,
    // commit_three, create_three, create_linked all share the same pooled RW sessions.
    let st_ops = pool_a.stats();
    {
        let log = VersionedRelation { table: "journal", fields: &ver_fields };
        let sum = VersionedRelation { table: "summary", fields: &ver_fields };
        let osum = VersionedRelation { table: "other_summary", fields: &ver_fields };

        // 03: commit_event + commit_pair_two
        let ke = [71u8; 16];
        let re = [NativeValue::Uuid(&ke), NativeValue::Int4(1), NativeValue::Jsonb("9")];
        c.ok(pool_a.guard_append().and_then(|g| match g.commit_event(
            "ga:", log, CompanionAppend { key: &ke, expected: 0, row: &re },
        ) {
            Ok(()) => Ok(()),
            Err(_) => Err(DbError::Io("commit_event failed".to_string())),
        }).is_ok(), "live pool guard: commit_event ok");
        let kp = [72u8; 16];
        let rp = [NativeValue::Uuid(&kp), NativeValue::Int4(1), NativeValue::Jsonb("1")];
        let rp_rows: [&[NativeValue]; 1] = [&rp];
        let re2 = [NativeValue::Uuid(&ke), NativeValue::Int4(2), NativeValue::Jsonb("9")];
        let re3 = [NativeValue::Uuid(&ke), NativeValue::Int4(3), NativeValue::Jsonb("9")];
        c.ok(pool_a.guard_append().and_then(|g| match g.commit_pair_two(
            "ga:", &kp, 0,
            VersionedRelation { table: "journal", fields: &ver_fields }, &rp_rows,
            VersionedRelation { table: "summary", fields: &ver_fields }, &rp,
            DependentInsert { table: "claims", fields: &claim_fields, row: &[NativeValue::Uuid(&kp), NativeValue::Uuid(&kp)] },
            CompanionAppend { key: &ke, expected: 1, row: &re2 },
            &re3,
        ) {
            Ok(()) => Ok(()),
            Err(_) => Err(DbError::Io("commit_pair_two failed".to_string())),
        }).is_ok(), "live pool guard: commit_pair_two ok");

        // 04: stage_after + commit_with_cleanup (and wrong count rollback)
        let ks = [73u8; 16];
        let kpre = [74u8; 16];
        let rs = [NativeValue::Uuid(&ks), NativeValue::Int4(1), NativeValue::Jsonb("2")];
        let rs_rows: [&[NativeValue]; 1] = [&rs];
        let rpre = [NativeValue::Uuid(&kpre), NativeValue::Int4(1), NativeValue::Jsonb("9")];
        c.ok(pool_a.insert_native("claims", &claim_fields, &[NativeValue::Uuid(&ks), NativeValue::Uuid(&ks)]).is_ok(), "live pool guard: cleanup fixture");
        let bad_clean = pool_a.guard_append().ok().and_then(|g| g.stage_after(
            "ga:", &ks, 0,
            VersionedRelation { table: "journal", fields: &ver_fields }, &rs_rows,
            VersionedRelation { table: "summary", fields: &ver_fields }, &rs,
            CompanionAppend { key: &kpre, expected: 0, row: &rpre },
        ).ok()).map(|p| p.commit_with_cleanup("claims", "stream_id", ("subject", Column::Required(PageType::Uuid)), 2));
        c.ok(matches!(bad_clean, Some(Err(DbError::Corrupt(_)))), "live pool guard: mismatched cleanup rolls back");
        c.ok(matches!(pool_a.lookup("summary", "owner_id", LookupKey::Uuid(&ks), &[]), Ok(None)), "live pool guard: mismatched cleanup leaves no state");
        let good_clean = pool_a.guard_append().ok().and_then(|g| g.stage_after(
            "ga:", &ks, 0,
            VersionedRelation { table: "journal", fields: &ver_fields }, &rs_rows,
            VersionedRelation { table: "summary", fields: &ver_fields }, &rs,
            CompanionAppend { key: &kpre, expected: 0, row: &rpre },
        ).ok()).map(|p| p.commit_with_cleanup("claims", "stream_id", ("subject", Column::Required(PageType::Uuid)), 1));
        c.ok(matches!(good_clean, Some(Ok(()))), "live pool guard: stage_after + commit_with_cleanup ok");
        c.ok(matches!(pool_a.lookup("claims", "subject", LookupKey::Uuid(&ks), &[]), Ok(None)), "live pool guard: cleanup deleted owned claim");

        // 05: commit_three
        let (t1, t2, t3) = ([75u8; 16], [76u8; 16], [77u8; 16]);
        let rt1 = [NativeValue::Uuid(&t1), NativeValue::Int4(1), NativeValue::Jsonb("1")];
        let rt2 = [NativeValue::Uuid(&t2), NativeValue::Int4(1), NativeValue::Jsonb("9")];
        let rt3 = [NativeValue::Uuid(&t3), NativeValue::Int4(1), NativeValue::Jsonb("2")];
        c.ok(pool_a.insert_native("leases", &claim_fields, &[NativeValue::Uuid(&t1), NativeValue::Uuid(&t1)]).is_ok()
            && pool_a.insert_native("claims", &claim_fields, &[NativeValue::Uuid(&t3), NativeValue::Uuid(&t3)]).is_ok(),
            "live pool guard: commit_three fixtures");
        let res3 = pool_a.guard_append().and_then(|g| match g.commit_three(
            "ga:", VersionedRelation { table: "journal", fields: &ver_fields },
            ProjectedCleanup {
                event: CompanionAppend { key: &t1, expected: 0, row: &rt1 },
                projection: VersionedRelation { table: "summary", fields: &ver_fields },
                state: &rt1, table: "leases", owner: "stream_id",
                other: ("subject", Column::Required(PageType::Uuid)), expected_rows: 1,
            },
            CompanionAppend { key: &t2, expected: 0, row: &rt2 },
            ProjectedCleanup {
                event: CompanionAppend { key: &t3, expected: 0, row: &rt3 },
                projection: osum,
                state: &rt3, table: "claims", owner: "stream_id",
                other: ("subject", Column::Required(PageType::Uuid)), expected_rows: 1,
            },
        ) {
            Ok(()) => Ok(()),
            Err(_) => Err(DbError::Io("commit_three failed".to_string())),
        });
        c.ok(res3.is_ok(), "live pool guard: commit_three ok");
        c.ok(matches!(pool_a.lookup("leases", "subject", LookupKey::Uuid(&t1), &[]), Ok(None))
            && matches!(pool_a.lookup("claims", "subject", LookupKey::Uuid(&t3), &[]), Ok(None)),
            "live pool guard: commit_three released both cleanups");

        // 06: create_three
        let (c1, c2, c3) = ([78u8; 16], [79u8; 16], [80u8; 16]);
        let rc1 = [NativeValue::Uuid(&c1), NativeValue::Int4(1), NativeValue::Jsonb("1")];
        let rc2 = [NativeValue::Uuid(&c2), NativeValue::Int4(1), NativeValue::Jsonb("2")];
        let rc3 = [NativeValue::Uuid(&c3), NativeValue::Int4(1), NativeValue::Jsonb("3")];
        let rc1_rows: [&[NativeValue]; 1] = [&rc1];
        let rc2_rows: [&[NativeValue]; 1] = [&rc2];
        let resc = pool_a.guard_append().and_then(|g| match g.create_three(
            "ga:", VersionedRelation { table: "journal", fields: &ver_fields },
            NewProjection { key: &c1, rows: &rc1_rows, projection: VersionedRelation { table: "summary", fields: &ver_fields }, state: &rc1 },
            NewProjection { key: &c2, rows: &rc2_rows, projection: VersionedRelation { table: "other_summary", fields: &ver_fields }, state: &rc2 },
            DependentInsert { table: "leases", fields: &claim_fields, row: &[NativeValue::Uuid(&c2), NativeValue::Uuid(&c1)] },
            CompanionAppend { key: &c3, expected: 0, row: &rc3 },
        ) {
            Ok(()) => Ok(()),
            Err(_) => Err(DbError::Io("create_three failed".to_string())),
        });
        c.ok(resc.is_ok(), "live pool guard: create_three ok");
        c.ok(matches!(pool_a.lookup("leases", "subject", LookupKey::Uuid(&c2), &[]), Ok(Some(_))),
            "live pool guard: create_three inserted dependent");

        // 07: create_linked (linking from c1 created above)
        let (l1, l2) = ([81u8; 16], [82u8; 16]);
        let rl1 = [NativeValue::Uuid(&l1), NativeValue::Int4(1), NativeValue::Jsonb("4")];
        let rl2 = [NativeValue::Uuid(&l2), NativeValue::Int4(1), NativeValue::Jsonb("5")];
        let rl_src = [NativeValue::Uuid(&c1), NativeValue::Int4(2), NativeValue::Jsonb("6")];
        let rl1_rows: [&[NativeValue]; 1] = [&rl1];
        let resl = pool_a.guard_append().and_then(|g| {
            let (g, _) = g.lock_row("summary", "owner_id", LookupKey::Uuid(&c1), &[])?;
            match g.create_linked(
                "ga:", VersionedRelation { table: "journal", fields: &ver_fields },
                NewProjection { key: &l1, rows: &rl1_rows, projection: sum, state: &rl1 },
                Some(DependentInsert { table: "claims", fields: &claim_fields, row: &[NativeValue::Uuid(&l1), NativeValue::Uuid(&l1)] }),
                None,
                CompanionAppend { key: &l2, expected: 0, row: &rl2 },
                CompanionAppend { key: &c1, expected: 1, row: &rl_src },
                &rl_src,
            ) {
                Ok(()) => Ok(()),
                Err(_) => Err(DbError::Io("create_linked failed".to_string())),
            }
        });
        c.ok(resl.is_ok(), "live pool guard: create_linked ok");
        c.ok(matches!(pool_a.lookup("claims", "subject", LookupKey::Uuid(&l1), &[]), Ok(Some(_))),
            "live pool guard: create_linked inserted dependent");
        // Verify tenant isolation for pooled 03-07 writes.
        c.ok(matches!(pool_b.lookup("summary", "owner_id", LookupKey::Uuid(&c1), &[]), Ok(None)),
            "live pool guard: 03-07 writes isolated across schemas");

        // A4: pooled snapshot count_matching / read_matching consistency under concurrent insert.
        let list_cols = [
            ("seq", Column::Required(PageType::Int8)),
            ("item", Column::Required(PageType::Uuid)),
            ("closed", Column::Required(PageType::Bool)),
            ("tags", Column::Nullable(PageType::Jsonb)),
            ("refs", Column::Nullable(PageType::Jsonb)),
        ];
        let li1 = [91u8; 16];
        let li2 = [92u8; 16];
        c.ok(pool_a.insert_native("listings", &list_cols, &[
            NativeValue::Int8(5), NativeValue::Uuid(&li1), NativeValue::Bool(false),
            NativeValue::Jsonb("[1]"), NativeValue::Null,
        ]).is_ok(), "live pool filter: seed row 1");
        let eq = [("closed", PageType::Bool, NativeValue::Bool(false))];
        let pf = ProjectionFilter { equals: &eq, contains_any: &[("tags", "[1]"), ("refs", "[2]")] };
        let key_col = [("seq", Column::Required(PageType::Int8))];
        let mut snap = must(pool_a.snapshot(), "live pool filter: snap");
        c.ok(matches!(snap.count_matching("listings", &pf), Ok(1)), "live pool filter: initial count");
        c.ok(matches!(snap.read_matching("listings", &key_col, &pf, 0, 10), Ok(ref rows) if rows.len() == 1), "live pool filter: initial page");
        // Concurrent insert into same schema must not appear in frozen snapshot.
        c.ok(pool_a.insert_native("listings", &list_cols, &[
            NativeValue::Int8(2), NativeValue::Uuid(&li2), NativeValue::Bool(false),
            NativeValue::Null, NativeValue::Jsonb("[2]"),
        ]).is_ok(), "live pool filter: concurrent insert");
        c.ok(matches!(snap.count_matching("listings", &pf), Ok(1)), "live pool filter: frozen count");
        c.ok(matches!(snap.read_matching("listings", &key_col, &pf, 0, 10), Ok(ref rows) if rows.len() == 1), "live pool filter: frozen page");
        // Negative validation error leaves pooled snapshot usable and clean.
        c.ok(matches!(snap.count_matching("listings", &ProjectionFilter { equals: &[], contains_any: &[] }), Err(DbError::Misuse(_))),
            "live pool filter: empty filter rejected");
        c.ok(snap.finish().is_ok(), "live pool filter: snapshot finished cleanly");
        // Fresh snapshot sees both rows in strict ascending order; pool_b sees 0 rows.
        let mut snap_after = must(pool_a.snapshot(), "live pool filter: snap_after");
        c.ok(matches!(snap_after.count_matching("listings", &pf), Ok(2)), "live pool filter: fresh count sees concurrent insert");
        c.ok(matches!(snap_after.read_matching("listings", &key_col, &pf, 0, 10),
            Ok(ref rows) if rows.len() == 2
                && matches!(rows[0].as_slice(), [Value::Int(2)])
                && matches!(rows[1].as_slice(), [Value::Int(5)])),
            "live pool filter: fresh page ordered ascending");
        c.ok(snap_after.finish().is_ok(), "live pool filter: snap_after finished");
        let mut snap_b = must(pool_b.snapshot(), "live pool filter: snap_b");
        c.ok(matches!(snap_b.count_matching("listings", &pf), Ok(0)), "live pool filter: isolated across schemas");
        c.ok(snap_b.finish().is_ok(), "live pool filter: snap_b finished");
    }
    c.ok(pool_a.stats().opens == st_ops.opens, "live pool guard: 03-07 and filter operations reused existing pooled sessions");

    // 7. Pool exhaustion + shutdown with active guard.
    let ex_pool = must(PgPool::new(
        bex,
        PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 1, acquire_timeout_ms: 120, max_idle_ms: 60000 },
    ), "live guard ex_pool");
    let held = must(ex_pool.guard_append(), "live guard held");
    let p_w = ex_pool.clone();
    let t_w = thread::spawn(move || p_w.guard_append().map(|_| ()));
    thread::sleep(Duration::from_millis(25));
    c.ok(matches!(ex_pool.guard_append(), Err(DbError::QueueFull)), "live pool guard: waiter cap returns QueueFull");
    c.ok(matches!(t_w.join().unwrap(), Err(DbError::Timeout)), "live pool guard: acquire timeout returns Timeout");
    ex_pool.shutdown();
    c.ok(matches!(ex_pool.guard_append(), Err(DbError::Closed)), "live pool guard: shutdown rejects new guard_append");
    drop(held);
    c.ok(ex_pool.stats().discards == 1 && ex_pool.stats().active_write == 0 && ex_pool.stats().idle_write == 0, "live pool guard: shutdown discards active lease");

    pool_a.shutdown();
    pool_b.shutdown();
    probe_pool.shutdown();
    drop(admin);
}

fn pool_policy_checks(c: &mut Checks) {
    c.ok(STATUS_IDLE == b'I', "pool_policy: STATUS_IDLE is b'I' (73)");
    let statuses = [b'I', b'T', b'E', 0u8, b'i', b'X'];
    let bools = [false, true];
    let mut reuse_exact_ok = true;
    let mut ineligible_discard_ok = true;
    let mut non_idle_rollback_ok = true;
    let mut idle_clean_ok = true;

    for &st in &statuses {
        for &in_tx in &bools {
            for &tainted in &bools {
                for &broken in &bools {
                    let expected_clean = !broken && !tainted && !in_tx && st == b'I';
                    if is_idle_clean(st, in_tx, tainted, broken) != expected_clean {
                        idle_clean_ok = false;
                    }
                    for &closed in &bools {
                        for &mode_ok in &bools {
                            for &ttl_ok in &bools {
                                let act = reuse_disposition(
                                    st, in_tx, tainted, broken, closed, mode_ok, ttl_ok,
                                );
                                let eligible = !broken && !tainted && !closed && mode_ok && ttl_ok;
                                if !eligible {
                                    if act != ReuseAction::Discard {
                                        ineligible_discard_ok = false;
                                    }
                                } else if in_tx || st != b'I' {
                                    if act != ReuseAction::RollbackThenRecheck {
                                        non_idle_rollback_ok = false;
                                    }
                                } else if act != ReuseAction::Reuse {
                                    reuse_exact_ok = false;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    c.ok(idle_clean_ok, "pool_policy: is_idle_clean exact over all status/flag combinations");
    c.ok(ineligible_discard_ok, "pool_policy: ineligible session always Discard");
    c.ok(non_idle_rollback_ok, "pool_policy: eligible non-idle/in-tx always RollbackThenRecheck");
    c.ok(reuse_exact_ok, "pool_policy: Reuse iff all 7 guards hold");

    let mut commit_ok = true;
    for &err_present in &bools {
        for &tag_ok in &bools {
            for &st in &statuses {
                for &broken in &bools {
                    let act = commit_error_disposition(err_present, tag_ok, st, broken);
                    let want = if !err_present && tag_ok && !broken && st == b'I' {
                        ReuseAction::Reuse
                    } else {
                        ReuseAction::Discard
                    };
                    if act != want {
                        commit_ok = false;
                    }
                }
            }
        }
    }
    c.ok(commit_ok, "pool_policy: commit_error_disposition discards on any error, bad tag, broken, or non-idle");

    c.ok(protocol_error_taints(&DbError::Io(s("eof"))), "pool_policy: Io taints");
    c.ok(protocol_error_taints(&DbError::Corrupt(s("bad"))), "pool_policy: Corrupt taints");
    c.ok(!protocol_error_taints(&DbError::Busy), "pool_policy: Busy does not taint");
    c.ok(!protocol_error_taints(&DbError::NotFound), "pool_policy: NotFound does not taint");
    c.ok(!protocol_error_taints(&DbError::Misuse(s("bad"))), "pool_policy: Misuse does not taint");
    c.ok(!protocol_error_taints(&DbError::Timeout), "pool_policy: Timeout does not taint");
    c.ok(!protocol_error_taints(&DbError::QueueFull), "pool_policy: QueueFull does not taint");
    c.ok(!protocol_error_taints(&DbError::Closed), "pool_policy: Closed does not taint");

    // Exhaustive checks for acquire_disposition across all flag/boundary combinations.
    let mut acq_ok = true;
    let mut acq_cases = 0usize;
    for &closed in &bools {
        for &expired in &bools {
            for &has_idle in &bools {
                for &max_c in &[0u64, 1, 2, 4] {
                    for &act_open in &[0u64, 1, 2, 3, 4, 5] {
                        for &already_waiting in &bools {
                            for &max_w in &[0u64, 1, 2] {
                                for &waiters in &[0u64, 1, 2, 3] {
                                    let got = acquire_disposition(
                                        closed,
                                        expired,
                                        has_idle,
                                        act_open,
                                        max_c,
                                        already_waiting,
                                        waiters,
                                        max_w,
                                    );
                                    let want = if closed {
                                        AcquireAction::ReturnClosed
                                    } else if expired {
                                        AcquireAction::ReturnTimeout
                                    } else if has_idle {
                                        AcquireAction::TakeIdle
                                    } else if act_open < max_c {
                                        AcquireAction::OpenNew
                                    } else if !already_waiting && waiters >= max_w {
                                        AcquireAction::RejectQueueFull
                                    } else {
                                        AcquireAction::Wait
                                    };
                                    if got != want {
                                        acq_ok = false;
                                    }
                                    acq_cases += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    c.ok(acq_ok && acq_cases == 4608, &format!("pool_policy: acquire_disposition exact over {} boundary states", acq_cases));

    // Exhaustive checks for post_open_disposition.
    let mut post_ok = true;
    for &closed in &bools {
        for &expired in &bools {
            for &clean in &bools {
                let got = post_open_disposition(closed, expired, clean);
                let want = if closed {
                    PostOpenAction::ReturnClosedDiscard
                } else if expired {
                    PostOpenAction::ReturnTimeoutDiscard
                } else if !clean {
                    PostOpenAction::ReturnCorruptDiscard
                } else {
                    PostOpenAction::HandOff
                };
                if got != want {
                    post_ok = false;
                }
            }
        }
    }
    c.ok(post_ok, "pool_policy: post_open_disposition exact over all 8 flag combinations");

    // Exhaustive checks for bounded counter conservation & overflow rejection.
    let mut cnt_ok = true;
    let steps = [
        CounterStep::TakeIdle,
        CounterStep::ReserveOpen,
        CounterStep::OpenToInUse,
        CounterStep::OpenToIdle,
        CounterStep::OpenDiscard,
        CounterStep::ReleaseToIdle,
        CounterStep::ReleaseDiscard,
        CounterStep::EvictIdle,
    ];
    for &max_c in &[0u64, 1, 2, 3] {
        for in_use in 0..=4u64 {
            for opening in 0..=4u64 {
                for idle in 0..=4u64 {
                    let cur = PoolCounters { in_use, opening, idle };
                    let valid_in = in_use + opening + idle <= max_c;
                    for &step in &steps {
                        let got = apply_counter_step(cur, max_c, step);
                        if !valid_in {
                            if got.is_some() {
                                cnt_ok = false;
                            }
                            continue;
                        }
                        match (step, got) {
                            (CounterStep::TakeIdle, Some(n)) => {
                                if idle == 0 || n.in_use != in_use + 1 || n.opening != opening || n.idle != idle - 1
                                    || n.in_use + n.opening + n.idle != in_use + opening + idle
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::TakeIdle, None) => {
                                if idle != 0 { cnt_ok = false; }
                            }
                            (CounterStep::ReserveOpen, Some(n)) => {
                                if in_use + opening + idle >= max_c || n.in_use != in_use || n.opening != opening + 1
                                    || n.idle != idle || n.in_use + n.opening > max_c
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::ReserveOpen, None) => {
                                if in_use + opening + idle < max_c { cnt_ok = false; }
                            }
                            (CounterStep::OpenToInUse, Some(n)) => {
                                if opening == 0 || n.in_use != in_use + 1 || n.opening != opening - 1
                                    || n.idle != idle || n.in_use + n.opening != in_use + opening
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::OpenToInUse, None) => {
                                if opening != 0 { cnt_ok = false; }
                            }
                            (CounterStep::OpenToIdle, Some(n)) => {
                                if opening == 0 || n.in_use != in_use || n.opening != opening - 1
                                    || n.idle != idle + 1 || n.in_use + n.opening + n.idle != in_use + opening + idle
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::OpenToIdle, None) => {
                                if opening != 0 { cnt_ok = false; }
                            }
                            (CounterStep::OpenDiscard, Some(n)) => {
                                if opening == 0 || n.in_use != in_use || n.opening != opening - 1
                                    || n.idle != idle || n.in_use + n.opening + 1 != in_use + opening
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::OpenDiscard, None) => {
                                if opening != 0 { cnt_ok = false; }
                            }
                            (CounterStep::ReleaseToIdle, Some(n)) => {
                                if in_use == 0 || n.in_use != in_use - 1 || n.opening != opening
                                    || n.idle != idle + 1 || n.in_use + n.opening + n.idle != in_use + opening + idle
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::ReleaseToIdle, None) => {
                                if in_use != 0 { cnt_ok = false; }
                            }
                            (CounterStep::ReleaseDiscard, Some(n)) => {
                                if in_use == 0 || n.in_use != in_use - 1 || n.opening != opening
                                    || n.idle != idle || n.in_use + n.opening + n.idle + 1 != in_use + opening + idle
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::ReleaseDiscard, None) => {
                                if in_use != 0 { cnt_ok = false; }
                            }
                            (CounterStep::EvictIdle, Some(n)) => {
                                if idle == 0 || n.in_use != in_use || n.opening != opening
                                    || n.idle != idle - 1 || n.in_use + n.opening + n.idle + 1 != in_use + opening + idle
                                {
                                    cnt_ok = false;
                                }
                            }
                            (CounterStep::EvictIdle, None) => {
                                if idle != 0 { cnt_ok = false; }
                            }
                        }
                    }
                }
            }
        }
    }
    // u64::MAX boundary checks (no overflow).
    let max_cur = PoolCounters { in_use: u64::MAX, opening: 0, idle: 0 };
    if apply_counter_step(max_cur, u64::MAX, CounterStep::ReserveOpen).is_some() {
        cnt_ok = false;
    }
    if apply_counter_step(PoolCounters { in_use: u64::MAX, opening: 1, idle: 0 }, u64::MAX, CounterStep::OpenDiscard).is_some() {
        cnt_ok = false;
    }
    if apply_counter_step(max_cur, u64::MAX, CounterStep::ReleaseToIdle)
        != Some(PoolCounters { in_use: u64::MAX - 1, opening: 0, idle: 1 })
    {
        cnt_ok = false;
    }
    c.ok(cnt_ok, "pool_policy: apply_counter_step conserves bounds across exhaustive and u64::MAX cases");

    // Exhaustive waiter admission / departure checks.
    let mut w_ok = true;
    for &already in &bools {
        for &max_w in &[0u64, 1, 2, 4] {
            for &w in &[0u64, 1, 2, 3, 4, 5] {
                let got = waiter_enter(already, w, max_w);
                let want = if already || w >= max_w { None } else { Some(w + 1) };
                if got != want {
                    w_ok = false;
                }
            }
        }
    }
    if waiter_enter(false, u64::MAX, u64::MAX).is_some() {
        w_ok = false;
    }
    if waiter_leave(0).is_some() || waiter_leave(1) != Some(0) || waiter_leave(u64::MAX) != Some(u64::MAX - 1) {
        w_ok = false;
    }
    c.ok(w_ok, "pool_policy: waiter_enter and waiter_leave enforce bounds and prevent underflow/overflow");
}

fn assert_role_invariants(c: &mut Checks, m: &PgPoolRoleMetrics, expected_attempts: u64, label: &str) {
    let sum = m.wake_idle_hit
        .saturating_add(m.wake_opened)
        .saturating_add(m.wake_timed_out)
        .saturating_add(m.wake_closed)
        .saturating_add(m.rejects_queue_full)
        .saturating_add(m.open_errors);
    c.ok(
        sum == expected_attempts,
        &format!("{}: outcome conservation {} == {}", label, sum, expected_attempts),
    );
    c.ok(
        m.wake_timed_out == m.timeouts_queue.saturating_add(m.timeouts_open),
        &format!("{}: wake_timed_out ({}) == timeouts_queue ({}) + timeouts_open ({})", label, m.wake_timed_out, m.timeouts_queue, m.timeouts_open),
    );
    c.ok(
        m.wait_count <= expected_attempts,
        &format!("{}: wait_count ({}) <= attempts ({})", label, m.wait_count, expected_attempts),
    );
    c.ok(
        m.peak_waiters >= m.current_waiters,
        &format!("{}: peak_waiters ({}) >= current_waiters ({})", label, m.peak_waiters, m.current_waiters),
    );
}

fn assert_stats_metrics_parity(c: &mut Checks, pool: &PgPool, label: &str) {
    let st = pool.stats();
    let m: PgPoolMetrics = pool.metrics();
    let tot = m.total();
    c.ok(
        st.wait_timeouts == tot.wake_timed_out
            && st.waiter_rejects == tot.rejects_queue_full
            && st.reuses == tot.wake_idle_hit
            && st.discards == tot.discards,
        &format!("{}: stats/metrics parity at quiescence", label),
    );
}

fn pool_metrics_offline_checks(c: &mut Checks) {
    // 1. Concurrent success (reader + writer split, independent caps, conservation, stats parity).
    let srv = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool metrics: no free fake port"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 1,
            max_waiters: 8,
            acquire_timeout_ms: 1000,
            max_idle_ms: 60000,
        },
    ), "metrics pool");

    // Verify independent caps: holding the sole read slot does not block a write checkout.
    let held_ro = must(pool.snapshot(), "metrics held ro");
    let held_rw = must(pool.guard_append(), "metrics held rw");
    let m_indep = pool.metrics();
    c.ok(
        m_indep.read.wake_opened == 1 && m_indep.write.wake_opened == 1
            && m_indep.read.wait_count == 0 && m_indep.write.wait_count == 0,
        "pool metrics: independent read/write caps open without waiting",
    );

    // Spawn 2 read waiters and 2 write waiters while both slots are held.
    let pr1 = pool.clone();
    let pr2 = pool.clone();
    let pw1 = pool.clone();
    let pw2 = pool.clone();
    let tr1 = thread::spawn(move || must(pr1.snapshot(), "ro w1").finish());
    let tr2 = thread::spawn(move || must(pr2.snapshot(), "ro w2").finish());
    let tw1 = thread::spawn(move || must(pw1.guard_append(), "rw w1").rollback());
    let tw2 = thread::spawn(move || must(pw2.guard_append(), "rw w2").rollback());
    thread::sleep(Duration::from_millis(30));
    let m_live = pool.metrics();
    c.ok(m_live.read.current_waiters == 2 && m_live.write.current_waiters == 2, "pool metrics: live current_waiters gauges reflect 2 RO + 2 RW waiters");
    must(held_ro.finish(), "metrics finish ro");
    must(held_rw.rollback(), "metrics rollback rw");
    c.ok(tr1.join().unwrap().is_ok() && tr2.join().unwrap().is_ok(), "pool metrics: queued RO waiters succeed");
    c.ok(tw1.join().unwrap().is_ok() && tw2.join().unwrap().is_ok(), "pool metrics: queued RW waiters succeed");
    let m1 = pool.metrics();
    assert_role_invariants(c, &m1.read, 3, "pool metrics concurrent RO");
    assert_role_invariants(c, &m1.write, 3, "pool metrics concurrent RW");
    assert_stats_metrics_parity(c, &pool, "pool metrics concurrent");
    c.ok(
        m1.read.current_waiters == 0 && m1.read.peak_waiters == 2 && m1.read.wait_count == 2
            && m1.read.queue_wait_ns > 0 && m1.read.open_ns > 0
            && m1.read.wake_opened == 1 && m1.read.wake_idle_hit == 2,
        "pool metrics: RO wait_count/peak/durations/outcomes exact",
    );
    c.ok(
        m1.write.current_waiters == 0 && m1.write.peak_waiters == 2 && m1.write.wait_count == 2
            && m1.write.queue_wait_ns > 0 && m1.write.open_ns > 0
            && m1.write.wake_opened == 1 && m1.write.wake_idle_hit == 2,
        "pool metrics: RW wait_count/peak/durations/outcomes exact",
    );

    // 2. Spurious wakeups: short waiter timing out calls notify_one(), waking later waiter while
    //    slot is still held. wait_count MUST still increment only ONCE per waiting acquisition.
    drop(pool);
    let pool_sp = must(PgPool::new(
        srv.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 0,
            max_waiters: 4,
            acquire_timeout_ms: 80,
            max_idle_ms: 60000,
        },
    ), "spurious pool");
    let held_sp = must(pool_sp.snapshot(), "spurious held");
    let ps1 = pool_sp.clone();
    let ts1 = thread::spawn(move || ps1.snapshot().map(|_| ()));
    thread::sleep(Duration::from_millis(25));
    let ps2 = pool_sp.clone();
    let ts2 = thread::spawn(move || ps2.snapshot().and_then(|sn| sn.finish()));
    // Wait until ts1 times out (~80ms) and notifies ts2 while slot is still held.
    let r_ts1 = ts1.join().unwrap();
    c.ok(matches!(r_ts1, Err(DbError::Timeout)), "pool metrics: spurious helper waiter timed out");
    thread::sleep(Duration::from_millis(5));
    must(held_sp.finish(), "spurious release");
    c.ok(ts2.join().unwrap().is_ok(), "pool metrics: spurious waiter w2 succeeds after slot release");
    let m_sp = pool_sp.metrics();
    assert_role_invariants(c, &m_sp.read, 3, "pool metrics spurious");
    assert_stats_metrics_parity(c, &pool_sp, "pool metrics spurious");
    c.ok(
        m_sp.read.wait_count == 2 && m_sp.read.timeouts_queue == 1 && m_sp.read.timeouts_open == 0
            && m_sp.read.wake_idle_hit == 1 && m_sp.read.wake_opened == 1 && m_sp.read.current_waiters == 0,
        "pool metrics: spurious wake does not double-count wait_count",
    );
    drop(pool_sp);

    // 3. Invalid configuration (max_*_conns == 0) -> Misuse with zero corrupted metrics.
    let p_ro_only = must(PgPool::new(
        srv.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 0,
            max_waiters: 1,
            acquire_timeout_ms: 50,
            max_idle_ms: 60000,
        },
    ), "ro only pool");
    c.ok(matches!(p_ro_only.guard_append(), Err(DbError::Misuse(_))), "pool metrics: disabled write pool returns Misuse");
    let m_dis_w = p_ro_only.metrics().write;
    assert_role_invariants(c, &m_dis_w, 0, "pool metrics disabled write");
    c.ok(m_dis_w.wait_count == 0 && m_dis_w.open_errors == 0 && m_dis_w.rejects_queue_full == 0, "pool metrics: disabled write leaves zero counters");
    drop(p_ro_only);

    let p_rw_only = must(PgPool::new(
        srv.backend(),
        PgPoolConfig {
            max_read_conns: 0,
            max_write_conns: 1,
            max_waiters: 1,
            acquire_timeout_ms: 50,
            max_idle_ms: 60000,
        },
    ), "rw only pool");
    c.ok(matches!(p_rw_only.snapshot(), Err(DbError::Misuse(_))), "pool metrics: disabled read pool returns Misuse");
    let m_dis_r = p_rw_only.metrics().read;
    assert_role_invariants(c, &m_dis_r, 0, "pool metrics disabled read");
    drop(p_rw_only);

    c.ok(
        matches!(PgPool::new(srv.backend(), PgPoolConfig {
            max_read_conns: 0,
            max_write_conns: 0,
            max_waiters: 1,
            acquire_timeout_ms: 50,
            max_idle_ms: 60000,
        }), Err(DbError::Misuse(_))),
        "pool metrics: both caps 0 rejected with Misuse",
    );

    // 4. Open error (non-timeout, non-closed) increments open_errors, then recovers cleanly.
    let p_err = must(PgPool::new(
        srv.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 1,
            max_waiters: 1,
            acquire_timeout_ms: 500,
            max_idle_ms: 60000,
        },
    ), "open error pool");
    srv.stats.fail_next_startup.store(true, Ordering::SeqCst);
    let r_err = p_err.snapshot().map(|_| ());
    c.ok(r_err.is_err() && !matches!(r_err, Err(DbError::Timeout | DbError::Closed)), "pool metrics: startup error returns non-timeout error");
    c.ok(must(p_err.snapshot(), "post-open-error acquire").finish().is_ok(), "pool metrics: recovers after startup error");
    let m_err = p_err.metrics();
    assert_role_invariants(c, &m_err.read, 2, "pool metrics open error");
    assert_stats_metrics_parity(c, &p_err, "pool metrics open error");
    c.ok(m_err.read.open_errors == 1 && m_err.read.wake_opened == 1 && m_err.read.wake_timed_out == 0 && m_err.read.open_ns > 0, "pool metrics: open_errors counted separately from timeouts");

    // 5. Unknown commit outcome (CommitThenDrop) increments discards with zero auto-retry.
    srv.stats.native_shape_enabled.store(true, Ordering::SeqCst);
    let k_unk = [88u8; 16];
    let ver_fields = [("id", Column::Required(PageType::Uuid)), ("ver", Column::Required(PageType::Int4))];
    let row_unk = [NativeValue::Uuid(&k_unk), NativeValue::Int4(1)];
    let rows_unk: [&[NativeValue]; 1] = [&row_unk];
    let staged_unk = p_err.stage_versioned(
        "ns", &k_unk, 0,
        VersionedRelation { table: "log_t", fields: &ver_fields }, &rows_unk,
        VersionedRelation { table: "view_t", fields: &ver_fields }, &row_unk,
    );
    if let Ok(pending) = staged_unk {
        let commits_before = srv.stats.commits.load(Ordering::SeqCst);
        let discards_before = p_err.metrics().write.discards;
        srv.stats.set_commit(CommitBehavior::CommitThenDrop);
        let c_res = pending.commit();
        srv.stats.set_commit(CommitBehavior::Ok);
        c.ok(c_res.is_err(), "pool metrics: CommitThenDrop returns error");
        let commits_after = srv.stats.commits.load(Ordering::SeqCst);
        c.ok(commits_after == commits_before + 1, "pool metrics: unknown commit NEVER auto-retries");
        let m_unk = p_err.metrics();
        c.ok(m_unk.write.discards == discards_before + 1, "pool metrics: CommitThenDrop increments write discards by 1");
        assert_role_invariants(c, &m_unk.write, 1, "pool metrics unknown commit");
        assert_stats_metrics_parity(c, &p_err, "pool metrics unknown commit");
    } else {
        c.fail(s("pool metrics: stage_versioned failed before CommitThenDrop test"));
    }
    srv.stats.native_shape_enabled.store(false, Ordering::SeqCst);

    // 6. Queue shutdown wakes queued waiter with wake_closed (not timeout or open_errors).
    let held_qsd = must(p_err.snapshot(), "queue shutdown held");
    let pq = p_err.clone();
    let tq = thread::spawn(move || pq.snapshot().map(|_| ()));
    thread::sleep(Duration::from_millis(20));
    p_err.shutdown();
    let rq = tq.join().unwrap();
    drop(held_qsd);
    c.ok(matches!(rq, Err(DbError::Closed)), "pool metrics: queued waiter returns Closed on shutdown");
    let m_qsd = p_err.metrics();
    c.ok(m_qsd.read.wake_closed == 1 && m_qsd.read.current_waiters == 0 && m_qsd.read.wake_timed_out == 0, "pool metrics: queued shutdown increments wake_closed only");
    assert_stats_metrics_parity(c, &p_err, "pool metrics queued shutdown");
    drop(p_err);
    drop(srv);
}

fn live_metrics_checks(c: &mut Checks, pg_a: &PgBackend) {
    let backend = match PgConfig::from_env(pg_a.schema())
        .and_then(|cfg| PgBackend::new(cfg.with_busy_timeout_ms(500)).ok())
    {
        Some(b) => b,
        None => {
            c.fail(s("live pool metrics: build backend"));
            return;
        }
    };
    let pool = must(PgPool::new(
        backend,
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 1,
            max_waiters: 4,
            acquire_timeout_ms: 2000,
            max_idle_ms: 60000,
        },
    ), "live metrics pool");
    let held_ro = must(pool.snapshot(), "live metrics held ro");
    let pr = pool.clone();
    let tr = thread::spawn(move || must(pr.snapshot(), "live metrics queued ro").finish());
    thread::sleep(Duration::from_millis(25));
    let held_rw = must(pool.guard_append(), "live metrics held rw");
    let m_live = pool.metrics();
    c.ok(m_live.read.current_waiters == 1 && m_live.write.wake_opened == 1, "live pool metrics: queued RO waiter while RW opens independently");
    must(held_ro.finish(), "live metrics finish ro");
    must(held_rw.rollback(), "live metrics rollback rw");
    c.ok(tr.join().unwrap().is_ok(), "live pool metrics: queued RO finishes cleanly");
    let m = pool.metrics();
    assert_role_invariants(c, &m.read, 2, "live pool metrics RO");
    assert_role_invariants(c, &m.write, 1, "live pool metrics RW");
    assert_stats_metrics_parity(c, &pool, "live pool metrics");
    c.ok(
        m.read.wait_count == 1 && m.read.peak_waiters == 1 && m.read.current_waiters == 0
            && m.read.queue_wait_ns > 0 && m.read.open_ns > 0
            && m.read.wake_opened == 1 && m.read.wake_idle_hit == 1 && m.read.discards == 0
            && m.write.wake_opened == 1 && m.write.open_ns > 0 && m.write.discards == 0,
        "live pool metrics: exact PG16 reader/writer telemetry and 0 discards",
    );
    pool.shutdown();
}

fn acquire_deadline_checks(c: &mut Checks) {
    // 1. Slow startup exceeding acquire_timeout_ms: must return Timeout promptly BEFORE
    //    startup_gate is released, without waiting for the server or succeeding late.
    let gate = Gate::new(false);
    let srv = match FakeServer::start(Some(gate.clone())) {
        Some(s) => s,
        None => {
            c.fail(s("pool deadline: no free fake port"));
            return;
        }
    };
    let pool = must(PgPool::new(
        srv.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 1,
            max_waiters: 2,
            acquire_timeout_ms: 20,
            max_idle_ms: 60000,
        },
    ), "deadline pool");

    let t0 = Instant::now();
    let r = pool.snapshot().map(|_| ());
    let elapsed = t0.elapsed();
    let st = pool.stats();
    let mt = pool.metrics();
    c.ok(matches!(r, Err(DbError::Timeout)), &format!("pool deadline: slow startup returns Timeout (got {:?})", r.err().map(|e| db_query::describe(&e))));
    c.ok(elapsed < Duration::from_millis(120), &format!("pool deadline: slow startup aborted promptly ({:?}, limit=20ms)", elapsed));
    c.ok(st.opening_read == 0 && st.active_read == 0 && st.idle_read == 0 && st.wait_timeouts == 1, "pool deadline: opening/active/idle balanced after startup timeout");
    c.ok(mt.read.timeouts_open == 1 && mt.read.timeouts_queue == 0 && mt.read.wake_timed_out == 1 && mt.read.open_ns > 0 && mt.read.queue_wait_ns == 0, "pool deadline: 20ms startup timeout attributed strictly to timeouts_open");

    // 7. Recovery after startup timeout: release startup_gate -> next acquire succeeds & reuses.
    gate.release();
    let rec = pool.snapshot();
    c.ok(rec.is_ok(), "pool deadline: acquire recovers cleanly after startup timeout");
    if let Ok(sn) = rec {
        c.ok(sn.finish().is_ok(), "pool deadline: recovery snapshot finishes cleanly");
    }
    let st_rec = pool.stats();
    c.ok(st_rec.opens == 1 && st_rec.idle_read == 1 && st_rec.opening_read == 0, "pool deadline: recovery opened 1 clean idle session");

    // 4. Idle reuse within deadline.
    let reused = pool.snapshot();
    c.ok(reused.is_ok(), "pool deadline: idle reuse succeeds within deadline");
    if let Ok(sn) = reused {
        c.ok(sn.finish().is_ok(), "pool deadline: reused snapshot finishes");
    }
    let st_reuse = pool.stats();
    c.ok(st_reuse.opens == 1 && st_reuse.reuses == 1 && st_reuse.wait_timeouts == 1, "pool deadline: idle reuse did not reopen or increment timeouts");

    // 8. Post-checkout ordinary statement timeout preserved (fast checkout with 20ms acquire limit,
    //    followed by a 60ms post-checkout query < ordinary read_timeout_ms).
    let q_backend = must(PgBackend::new(
        PgConfig::new("127.0.0.1", srv.port, "u", "d", "app")
            .with_busy_timeout_ms(500)
            .with_read_timeout_ms(2000),
    ), "post-checkout backend");
    let q_pool = must(PgPool::new(
        q_backend,
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 0,
            max_waiters: 0,
            acquire_timeout_ms: 20,
            max_idle_ms: 60000,
        },
    ), "post-checkout pool");
    srv.stats.query_delay_ms.store(60, Ordering::SeqCst);
    let q_open_before = q_pool.metrics().read.open_ns;
    let q_wait_before = q_pool.metrics().read.queue_wait_ns;
    let qt0 = Instant::now();
    let q_snap = q_pool.snapshot();
    let q_elapsed = qt0.elapsed();
    let q_m = q_pool.metrics().read;
    srv.stats.query_delay_ms.store(0, Ordering::SeqCst);
    c.ok(q_snap.is_ok(), "pool deadline: 60ms post-checkout query succeeds with 20ms acquire_timeout_ms");
    c.ok(q_elapsed >= Duration::from_millis(50), &format!("pool deadline: post-checkout query actually waited ({:?})", q_elapsed));
    c.ok(
        q_m.open_ns.saturating_sub(q_open_before) < 20_000_000 && q_m.queue_wait_ns == q_wait_before,
        "pool deadline: 60ms post-checkout SQL time excluded from open_ns and queue_wait_ns",
    );
    if let Ok(sn) = q_snap {
        c.ok(sn.finish().is_ok(), "pool deadline: post-checkout snapshot finishes cleanly");
    }
    drop(q_pool);
    drop(pool);
    drop(srv);

    // 2. Delayed read stall during set_config (after startup/auth succeeded) bounded by remaining time.
    let setup_gate = Gate::new(false);
    let srv2 = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool deadline: no free fake port for setup stall"));
            return;
        }
    };
    srv2.stats.set_setup_gate(Some(setup_gate.clone()));
    let pool2 = must(PgPool::new(
        srv2.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 0,
            max_waiters: 1,
            acquire_timeout_ms: 20,
            max_idle_ms: 60000,
        },
    ), "setup stall pool");
    let t2 = Instant::now();
    let r2 = pool2.snapshot().map(|_| ());
    let e2 = t2.elapsed();
    let st2 = pool2.stats();
    let mt2 = pool2.metrics();
    c.ok(matches!(r2, Err(DbError::Timeout)), "pool deadline: set_config stall returns Timeout");
    c.ok(e2 < Duration::from_millis(120), &format!("pool deadline: set_config stall aborted promptly ({:?}, limit=20ms)", e2));
    c.ok(st2.opening_read == 0 && st2.active_read == 0 && st2.idle_read == 0 && st2.wait_timeouts == 1, "pool deadline: counters balanced after set_config stall");
    c.ok(mt2.read.timeouts_open == 1 && mt2.read.timeouts_queue == 0 && mt2.read.wake_timed_out == 1 && mt2.read.open_ns > 0 && mt2.read.queue_wait_ns == 0, "pool deadline: 20ms set_config stall attributed strictly to timeouts_open");
    setup_gate.release();
    srv2.stats.set_setup_gate(None);
    c.ok(pool2.snapshot().and_then(|sn| sn.finish()).is_ok(), "pool deadline: recovers after set_config stall");
    drop(pool2);
    drop(srv2);

    // 3. Late slot returned after waiter deadline expired: waiter gets Timeout and does NOT
    //    steal the slot; subsequent caller reuses that clean idle slot with opens unchanged.
    let srv3 = match FakeServer::start(None) {
        Some(s) => s,
        None => {
            c.fail(s("pool deadline: no free fake port for late slot test"));
            return;
        }
    };
    let pool3 = must(PgPool::new(
        srv3.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 0,
            max_waiters: 1,
            acquire_timeout_ms: 40,
            max_idle_ms: 60000,
        },
    ), "late slot pool");
    let held3 = must(pool3.snapshot(), "late slot held");
    let pw3 = pool3.clone();
    let w3 = thread::spawn(move || pw3.snapshot().map(|_| ()));
    thread::sleep(Duration::from_millis(85));
    drop(held3);
    let w3_res = w3.join().unwrap();
    c.ok(matches!(w3_res, Err(DbError::Timeout)), "pool deadline: expired waiter returns Timeout instead of taking late slot");
    let st3 = pool3.stats();
    let mt3 = pool3.metrics();
    c.ok(st3.opens == 1 && st3.active_read == 0 && st3.idle_read == 1 && st3.wait_timeouts == 1, "pool deadline: late-returned slot stayed idle cleanly");
    c.ok(mt3.read.timeouts_queue == 1 && mt3.read.timeouts_open == 0 && mt3.read.wait_count == 1 && mt3.read.queue_wait_ns > 0, "pool deadline: late slot expiry attributed strictly to timeouts_queue");
    c.ok(must(pool3.snapshot(), "reuse late slot").finish().is_ok(), "pool deadline: subsequent caller reuses clean late-returned slot");
    c.ok(pool3.stats().opens == 1 && pool3.stats().reuses == 1 && pool3.metrics().read.wake_idle_hit == 1, "pool deadline: late slot reused without extra open");

    // 5. Exhausted pool: QueueFull at max_waiters, Timeout at acquire_timeout_ms, recovery after release.
    let held5 = must(pool3.snapshot(), "exhausted held");
    let pw5 = pool3.clone();
    let w5 = thread::spawn(move || pw5.snapshot().map(|_| ()));
    thread::sleep(Duration::from_millis(10));
    let qfull = pool3.snapshot().map(|_| ());
    c.ok(matches!(qfull, Err(DbError::QueueFull)), "pool deadline: exhausted pool rejects beyond max_waiters with QueueFull");
    let w5_res = w5.join().unwrap();
    c.ok(matches!(w5_res, Err(DbError::Timeout)), "pool deadline: exhausted pool waiter times out with Timeout");
    drop(held5);
    c.ok(must(pool3.snapshot(), "exhausted recovery").finish().is_ok(), "pool deadline: exhausted pool recovers after release");
    c.ok(pool3.metrics().read.rejects_queue_full == 1, "pool deadline: exhausted pool recorded rejects_queue_full == 1");
    assert_stats_metrics_parity(c, &pool3, "pool deadline exhausted");
    drop(pool3);
    drop(srv3);

    // 6. Shutdown race during open under short deadline: balanced counters, returns Closed.
    let sd_gate = Gate::new(false);
    let srv6 = match FakeServer::start(Some(sd_gate.clone())) {
        Some(s) => s,
        None => {
            c.fail(s("pool deadline: no free fake port for shutdown race test"));
            return;
        }
    };
    let pool6 = must(PgPool::new(
        srv6.backend(),
        PgPoolConfig {
            max_read_conns: 1,
            max_write_conns: 0,
            max_waiters: 1,
            acquire_timeout_ms: 40,
            max_idle_ms: 60000,
        },
    ), "shutdown race pool");
    let p6 = pool6.clone();
    let t6 = thread::spawn(move || p6.snapshot().map(|_| ()));
    let wait_start = Instant::now();
    while srv6.stats.opens.load(Ordering::SeqCst) == 0 && wait_start.elapsed() < Duration::from_secs(1) {
        thread::sleep(Duration::from_millis(2));
    }
    pool6.shutdown();
    let r6 = t6.join().unwrap();
    sd_gate.release();
    let st6 = pool6.stats();
    let mt6 = pool6.metrics();
    c.ok(matches!(r6, Err(DbError::Closed)), "pool deadline: shutdown during stalled open returns Closed");
    c.ok(st6.opening_read == 0 && st6.active_read == 0 && st6.idle_read == 0, "pool deadline: shutdown race leaves zero leaked counters");
    c.ok(mt6.read.wake_closed == 1 && mt6.read.wake_timed_out == 0 && mt6.read.open_errors == 0 && mt6.read.current_waiters == 0, "pool deadline: shutdown during open increments wake_closed only");
    assert_role_invariants(c, &mt6.read, 1, "pool deadline shutdown open");
    assert_stats_metrics_parity(c, &pool6, "pool deadline shutdown open");
}

/// A server that sends `replies` one by one, each after a message of the client, and then only reads.
/// Returns what `AdminClient::open` said and everything that the client sent.
fn admission(password: Option<&str>, replies: Vec<Vec<u8>>) -> (Result<(), String>, Vec<u8>) {
    let bound = TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr().map(|a| (l, a.port())));
    let (listener, port) = match bound {
        Ok(b) => b,
        Err(e) => return (Err(format!("no listener: {}", e)), Vec::new()),
    };
    let server = thread::spawn(move || {
        let (mut stream, mut seen) = match listener.accept() { Ok((st, _)) => (st, Vec::new()), Err(_) => return Vec::new() };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 4096];
        for reply in replies {
            match stream.read(&mut buf) { Ok(n) if n > 0 => seen.extend_from_slice(&buf[..n]), _ => return seen }
            if stream.write_all(&reply).is_err() { return seen; }
        }
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 { break; }
            seen.extend_from_slice(&buf[..n]);
        }
        seen
    });
    let r = AdminClient::open("127.0.0.1", port, s("probe"), s(DATABASE), password.map(s)).map(|_| ());
    (r, server.join().unwrap_or_default())
}

/// The live checks end sessions. What they may connect to is decided before a connection is opened and,
/// for the mark of the server, in the very session that is then used.
fn admission_checks(c: &mut Checks) {
    for (host, database, fit) in [("127.0.0.1", DATABASE, true), ("::1", DATABASE, true), ("localhost", DATABASE, false), ("192.0.2.10", DATABASE, false),
        ("0.0.0.0", DATABASE, false), ("", DATABASE, false), ("127.0.0.1", "postgres", false), ("127.0.0.1", "", false)] {
        c.ok(endpoint(host, database).is_ok() == fit, &format!("live runs: host {:?} and database {:?} are {}", host, database, if fit { "accepted" } else { "refused" }));
    }
    let auth = |kind: u8| backend_msg(b'R', &[0, 0, 0, kind]);
    let ready = backend_msg(b'Z', b"I");
    let let_in = [auth(0), ready.clone()].concat();
    let named = |name: &str| {
        let row = [&[0u8, 1][..], &be32(name.len()), name.as_bytes()].concat();
        [backend_msg(b'D', &row), backend_msg(b'C', b"SELECT 1\0"), ready.clone()].concat()
    };
    let has = |seen: &[u8], text: &str| seen.windows(text.len()).any(|w| w == text.as_bytes());
    let says = |r: &Result<(), String>, why: &str| matches!(r, Err(e) if e.contains(why));

    let (r, seen) = admission(Some("secret-word"), vec![auth(3)]);
    c.ok(says(&r, "clear text") && has(&seen, DATABASE) && !has(&seen, "secret-word"), &format!("live runs: no password in clear text: {:?}", r));
    let (r, seen) = admission(Some("secret-word"), vec![let_in.clone()]);
    c.ok(says(&r, "without verifying") && !has(&seen, "cluster_name"), &format!("live runs: a server that ignores the password is refused: {:?}", r));
    for name in ["", "main", "cascabel-disposable-2"] {
        let (r, seen) = admission(None, vec![let_in.clone(), named(name)]);
        // The session asks for the mark and says goodbye, nothing else.
        c.ok(says(&r, "not marked as disposable") && seen.iter().filter(|b| **b == b'Q').count() == 1 && seen.ends_with(&frame::terminate()),
            &format!("live runs: cluster_name {:?} is refused: {:?}", name, r));
    }
    let (r, _) = admission(None, vec![let_in.clone(), backend_msg(b'E', b"SERROR\0C42501\0Mno\0\0").into_iter().chain(ready.clone()).collect()]);
    c.ok(says(&r, "does not say"), &format!("live runs: no answer about the mark is refused: {:?}", r));
    let (r, _) = admission(None, vec![let_in, named(DISPOSABLE)]);
    c.ok(r.is_ok(), &format!("live runs: the marked server is accepted: {:?}", r));
}

pub fn offline_checks(c: &mut Checks) {
    admission_checks(c);
    pool_policy_checks(c);
    config_checks(c);
    reuse_and_discard_checks(c);
    session_reset_checks(c);
    cap_waiter_timeout_checks(c);
    inflight_open_cap_check(c);
    cap_after_failed_probe_check(c);
    acquire_deadline_checks(c);
    pool_metrics_offline_checks(c);
    idle_expiry_and_zero_idle_checks(c);
    shutdown_and_drop_checks(c);
    shutdown_closes_idle_check(c);
    authority_isolation_check(c);
    open_failure_and_inflight_shutdown_checks(c);
    non_last_clone_drop_and_stress_checks(c);
    protocol_taint_regressions(c);
    stale_idle_and_server_restart_checks(c);
    mixed_idle_stack_check(c);
    unknown_commit_outcome_checks(c);
    commit_error_outcome_checks(c);
    pooled_native_lifecycle_and_errors_offline(c);
    shutdown_with_mixed_outstanding_leases_check(c);
    pooled_guard_append_offline(c);
}
