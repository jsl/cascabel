//! Atomic completion of write-capable jobs (`WriteJobCx::complete_in`), generic over the
//! backend: run on `MemBackend` by `self_check.rs` and on real SQLite by `sqlite.rs`.
//! (Ported from lane/writing-jobs onto `WriteRegistry` / `WriteJobCx`.)
//!
//! What is checked: `complete_in` commits the job's rows with its completion (and, for an
//! outbox kind, the parcel's `delivered`) or neither, and the worker does not settle again; a
//! failed `complete_in` hands the claim back unused with the app's error; a lost lease rolls
//! the job's rows back; a claim that is not the job's is refused unused; `complete_in` is
//! refused for `CommittedNotification`; `register_tx` completes in the same transaction as its
//! rows; the review table marks writing kinds; worker threads run writing jobs with no `Db`
//! and no mutex in the state.

use crate::outbox_suite::{notes, Note};
use crate::suite::Checks;
use cascabel_jobs::Job;
use cascabel_jobs_worker::*;
use db_query::{Backend, Col, Connection, DbError, Dir, Filter, MigratePolicy, OpenMode, Outcome, Select, Statement, StoreRule, TxMode};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The app's own entity that the writing jobs write: one row per (job payload, attempt).
pub const MARK: usize = 0;

fn schema() -> Schema {
    let mut all = vec![EntityDef {
        name: String::from("mark"),
        fields: vec![
            FieldDef { name: String::from("payload"), ty: FieldType::Int { min: 0, max: 1_000_000 }, nullable: false, default: None },
            FieldDef { name: String::from("attempt"), ty: FieldType::Int { min: 0, max: 1000 }, nullable: false, default: None },
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }];
    all.extend(entities());
    all.extend(outbox_entities());
    match Schema::new(all) {
        Ok(s) => s,
        Err(_) => Schema::empty(),
    }
}

pub fn open<B: Backend>(backend: B) -> Db<B> {
    let mut db = match Db::open(backend, schema(), Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("open"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    db
}

/// The state writing handlers see. It holds no database handle: the worker lends a
/// `WriteJobCx` per job.
pub struct Plain {
    /// 0 complete_in; 1 complete_in_with whose work fails (then retry); 2 `transaction` and
    /// then complete (two commits); 3 a foreign claim to complete_in (refused), then the real
    /// one; 4 lose the lease before complete_in (another worker takes the job meanwhile).
    pub mode: AtomicU64,
    pub refused: Mutex<Vec<String>>,
    /// For mode 4: the jobs handle, so another "worker" can take the job over.
    pub jobs: Mutex<Option<Jobs>>,
    pub clock: ManualClock,
    pub runs: AtomicU64,
}

impl Plain {
    pub fn new(clock: ManualClock) -> Plain {
        Plain { mode: AtomicU64::new(0), refused: Mutex::new(Vec::new()), jobs: Mutex::new(None), clock, runs: AtomicU64::new(0) }
    }
}

pub fn mark_decl() -> JobDecl<u64> {
    JobDecl::new("mark", 3, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

pub fn peek_decl() -> JobDecl<u64> {
    JobDecl::new("peek", 3, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

pub fn notice_decl() -> JobDecl<u64> {
    JobDecl::new("notice", 1, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

pub fn atomic_decl() -> JobDecl<u64> {
    JobDecl::new("atomic", 3, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

fn delegated(p: &u64) -> JobAuthority {
    JobAuthority::DelegatedUser { account: 1, principal: *p }
}

fn notification(_p: &u64) -> JobAuthority {
    JobAuthority::CommittedNotification
}

fn note_authority(_n: &Note) -> JobAuthority {
    JobAuthority::ScheduledService { account: 1, service_principal: 9 }
}

fn insert_mark<C: db_query::Connection>(tx: &mut db_runtime::WriteTx<C>, payload: u64, attempt: u32) -> Result<i64, DbError> {
    let def = match tx.schema().entity(MARK) {
        Some(d) => d.clone(),
        None => return Err(DbError::NotFound),
    };
    let mut cs = Changeset::for_insert(&def);
    cs.put(0, Value::Int(payload as i64));
    cs.put(1, Value::Int(attempt as i64));
    tx.insert(&cs.validate().map_err(DbError::Invalid)?)
}

/// The read-only handler for `peek`: it gets `&Plain` and a payload, nothing to write with.
fn peek(app: &Plain, _p: u64, claim: Claim) -> Settled {
    app.runs.fetch_add(1, Ordering::SeqCst);
    claim.complete()
}

/// A read-only completer of `mark`, used by another "worker" to take over a lost lease.
fn takeover(_app: &Plain, _p: u64, claim: Claim) -> Settled {
    claim.complete()
}

/// The writing handler for `mark`.
fn mark<B: Backend>(app: &Plain, p: u64, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    app.runs.fetch_add(1, Ordering::SeqCst);
    let attempt = claim.attempt();
    match app.mode.load(Ordering::SeqCst) {
        1 => match cx.complete_in_with(claim, move |_tx| -> Result<(), DbError> { Err(DbError::Rule(String::from("app.refused"))) }) {
            Ok((settled, ())) => settled,
            Err((claim, WriteJobError::App(e))) => {
                app.refused.lock().unwrap().push(db_query::describe(&e));
                claim.retry()
            }
            Err((claim, WriteJobError::Job(e))) => {
                app.refused.lock().unwrap().push(String::from(e.code()));
                claim.retry()
            }
        },
        2 => {
            let written = cx.transaction(move |tx| insert_mark(tx, p, attempt));
            if written.is_ok() { claim.complete() } else { claim.retry() }
        }
        3 => {
            let foreign = match Job::restore(1, 1, 3, 0, 99) {
                Some(j) => Claim::granted(cx.job_id() + 1000, &j, Backoff::fixed(10).ok().unwrap()),
                None => None,
            };
            if let Some(foreign) = foreign {
                match cx.complete_in(foreign, move |tx| insert_mark(tx, 999_999, 0)) {
                    Ok((s, _)) => {
                        app.refused.lock().unwrap().push(String::from("foreign claim accepted"));
                        let _ = s;
                    }
                    Err((foreign, e)) => {
                        app.refused.lock().unwrap().push(String::from(e.code()));
                        let _ = foreign.complete();
                    }
                }
            }
            match cx.complete_in(claim, move |tx| insert_mark(tx, p, attempt)) {
                Ok((settled, _)) => settled,
                Err((claim, _)) => claim.retry(),
            }
        }
        4 => {
            // Past the lease, another worker reaps the job and completes it as attempt 2.
            app.clock.advance(30001);
            let jobs = app.jobs.lock().unwrap().clone();
            if let (Some(jobs), Ok(db)) = (jobs, cx.db_mut()) {
                let other: Registry<Plain> = Registry::new().handle(&mark_decl(), takeover);
                let _ = other.work_one(db, &jobs, app);
            }
            match cx.complete_in(claim, move |tx| insert_mark(tx, p, attempt)) {
                Ok((settled, _)) => settled,
                Err((claim, e)) => {
                    app.refused.lock().unwrap().push(String::from(e.code()));
                    claim.retry()
                }
            }
        }
        _ => match cx.complete_in(claim, move |tx| insert_mark(tx, p, attempt)) {
            Ok((settled, _)) => settled,
            Err((claim, _)) => claim.retry(),
        },
    }
}

/// A `CommittedNotification` kind that tries `complete_in` anyway: it must be refused, with the
/// claim back and nothing written.
fn notice<B: Backend>(app: &Plain, p: u64, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    match cx.complete_in(claim, move |tx| insert_mark(tx, p, 0)) {
        Ok((settled, _)) => {
            app.refused.lock().unwrap().push(String::from("notification completed with writes"));
            settled
        }
        Err((claim, e)) => {
            app.refused.lock().unwrap().push(String::from(e.code()));
            claim.complete()
        }
    }
}

/// How often `atomic_body` was entered (the suite runs on one thread).
static BODY_RUNS: AtomicU64 = AtomicU64::new(0);

/// `register_tx`: the body only; the registry completes in the same transaction. Payload 13
/// fails the body, and so do 23 (its own `Io`) and 24 (after an insert that may lose the session).
/// 25 returns its own `Io` on the first run only; 26, 27 and 28 then return a `Rule` of their own
/// with a code of the jobs API.
fn atomic_body<C: db_query::Connection>(p: u64, tx: &mut db_runtime::WriteTx<C>) -> Result<(), DbError> {
    BODY_RUNS.fetch_add(1, Ordering::SeqCst);
    insert_mark(tx, p, 0)?;
    if p == 13 {
        return Err(DbError::Rule(String::from("app.refused")));
    }
    if p == 23 {
        return Err(DbError::Io(String::from("the body's own")));
    }
    if p == 25 && BODY_RUNS.load(Ordering::SeqCst) == 1 {
        return Err(DbError::Io(String::from("the body's own")));
    }
    let own_code = match p {
        26 => "jobs.store_failed",
        27 => "jobs.store_busy",
        28 => "jobs.lease_lost",
        _ => "",
    };
    if own_code != "" && BODY_RUNS.load(Ordering::SeqCst) == 1 {
        return Err(DbError::Rule(String::from(own_code)));
    }
    if p == 24 {
        return Err(DbError::Rule(String::from("app.refused")));
    }
    if p == 21 {
        tx.count(MARK, Filter::All)?;
    }
    if p == 22 {
        // What `jobs.enqueue(tx, ..).map_err(db_error)?` returns when the store fails.
        tx.count(MARK, Filter::All).map_err(|_| db_error(JobError::StoreFailed))?;
    }
    Ok(())
}

fn no_marks<C: Connection>(conn: &mut C, schema: &Schema) -> Result<bool, DbError> {
    Ok(db_query::store::count(conn, schema, MARK, Filter::All)? == 0)
}

/// The writing sender for `send_note`: records the note as a mark row in the same transaction
/// that completes the job and delivers the parcel.
fn note_writer<B: Backend>(app: &Plain, d: Delivery<Note>, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    app.runs.fetch_add(1, Ordering::SeqCst);
    let to = d.item().to;
    let attempt = claim.attempt();
    let fail = app.mode.load(Ordering::SeqCst) == 1;
    match cx.complete_in(claim, move |tx| {
        if fail {
            return Err(DbError::Rule(String::from("app.refused")));
        }
        insert_mark(tx, to, attempt)
    }) {
        Ok((settled, _)) => settled,
        Err((claim, _)) => claim.retry(),
    }
}

pub fn registry<B: Backend>() -> WriteRegistry<Plain, B> {
    WriteRegistry::new()
        .register_write(&mark_decl(), delegated, mark::<B>)
        .handle(&peek_decl(), peek)
        .deliver_write(&notes(), note_authority, note_writer::<B>)
        .register_write(&notice_decl(), notification, notice::<B>)
        .register_tx(&atomic_decl(), delegated, atomic_body::<B::Conn>)
}

/// A backend that can lose the session of a transaction that writes a mark row.
struct Flaky<B: Backend> {
    inner: B,
    /// 0: never; 1: lost before COMMIT is applied; 2: COMMIT applied, its reply lost;
    /// 3: lost right after the insert, in the middle of the body; 4: lost at the next BEGIN of a
    /// write; 5: at the one after it; 7: at the third. 11 and 13 are 1 and 3, every time.
    lose: Arc<AtomicU64>,
}

struct FlakyConn<C: Connection> {
    inner: C,
    lose: Arc<AtomicU64>,
    marked: bool,
    broken: bool,
}

impl<C: Connection> FlakyConn<C> {
    fn alive(&self) -> Result<(), DbError> {
        if self.broken { Err(DbError::Io(String::from("the session is lost"))) } else { Ok(()) }
    }
}

impl<B: Backend> Backend for Flaky<B> {
    type Conn = FlakyConn<B::Conn>;
    fn connect(&self, mode: OpenMode) -> Result<FlakyConn<B::Conn>, DbError> {
        Ok(FlakyConn { inner: self.inner.connect(mode)?, lose: self.lose.clone(), marked: false, broken: false })
    }
}

impl<C: Connection> Connection for FlakyConn<C> {
    fn reset_session(&mut self) -> Result<(), DbError> {
        self.alive()?;
        self.inner.reset_session()
    }
    fn execute(&mut self, schema: &Schema, statement: &Statement) -> Result<Outcome, DbError> {
        self.alive()?;
        if matches!(statement, Statement::Insert { entity: MARK, .. }) {
            self.marked = true;
            if self.lose.compare_exchange(3, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() || self.lose.load(Ordering::SeqCst) == 13 {
                let done = self.inner.execute(schema, statement);
                self.broken = true;
                return done;
            }
        }
        self.inner.execute(schema, statement)
    }
    fn query(&mut self, schema: &Schema, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
        self.alive()?;
        self.inner.query(schema, statement)
    }
    fn begin(&mut self, mode: TxMode) -> Result<(), DbError> {
        self.alive()?;
        self.marked = false;
        if mode == TxMode::Write {
            if self.lose.compare_exchange(7, 5, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                return self.inner.begin(mode);
            }
            let _ = self.lose.compare_exchange(5, 6, Ordering::SeqCst, Ordering::SeqCst);
            if self.lose.compare_exchange(4, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                self.broken = true;
                return self.alive();
            }
            let _ = self.lose.compare_exchange(6, 4, Ordering::SeqCst, Ordering::SeqCst);
        }
        self.inner.begin(mode)
    }
    fn commit(&mut self) -> Result<(), DbError> {
        self.alive()?;
        let armed = self.lose.load(Ordering::SeqCst);
        let lose = if self.marked && (armed == 1 || armed == 2 || armed == 11) { armed } else { 0 };
        if lose == 0 {
            return self.inner.commit();
        }
        if lose != 11 {
            self.lose.store(0, Ordering::SeqCst);
        }
        if lose != 2 { self.inner.rollback()? } else { self.inner.commit()? }
        self.broken = true;
        self.alive()
    }
    fn rollback(&mut self) -> Result<(), DbError> {
        self.inner.rollback()
    }
    fn in_transaction(&self) -> bool {
        self.inner.in_transaction()
    }
    fn is_broken(&self) -> bool {
        self.broken
    }
}

fn marks<B: Backend>(db: &Db<B>) -> Vec<(i64, i64)> {
    db.read(|tx| tx.select(&Select { entity: MARK, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 }))
        .unwrap_or_default()
        .iter()
        .map(|r| (match r.get(0) { Some(Value::Int(v)) => *v, _ => -1 }, match r.get(1) { Some(Value::Int(v)) => *v, _ => -1 }))
        .collect()
}

fn enqueue<B: Backend>(db: &mut Db<B>, jobs: &Jobs, decl: JobDecl<u64>, p: u64) -> i64 {
    let j = jobs.clone();
    db.transaction(move |tx| j.enqueue(tx, &decl, &p).map_err(db_error).map(|e| e.id())).unwrap_or(0)
}

fn job_state<B: Backend>(jobs: &Jobs, db: &Db<B>, id: i64) -> (u8, u32, String) {
    for j in jobs.all(db).unwrap_or_default() {
        if j.id == id {
            return (j.state, j.attempts, j.last_code);
        }
    }
    (255, 0, String::new())
}

pub fn run_all<B: Backend>(c: &mut Checks, fresh: &dyn Fn(&str) -> B) {
    let t0: u64 = 1_700_000_000_000;

    // ---- the review table says which kinds write
    {
        let reg = registry::<B>();
        let md = reg.describe_markdown();
        c.check(md.contains("| `mark` | `u64` | 3 | fixed 1 s | 30 s | no | yes |"), "describe: a writing kind is marked");
        c.check(md.contains("| `peek` | `u64` | 3 | fixed 1 s | 30 s | no | no |"), "describe: a read-only kind is not");
        c.check(md.contains("| outbox: by key | yes |"), "describe: a writing outbox kind is marked");
        let json = String::from_utf8(reg.describe_json()).unwrap_or_default();
        c.check(json.contains("\"kind\":\"mark\"") && json.contains("\"writes\":true") && json.contains("\"writes\":false"), "describe json: writes");
    }

    // ---- complete_in: the job's row and its completion commit together
    {
        let mut db = open(fresh("writing_commit"));
        let clock = ManualClock::at(t0);
        let log = Arc::new(MemoryLog::new());
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), log.clone()).ok().unwrap();
        let app = Plain::new(clock.clone());
        let id = enqueue(&mut db, &jobs, mark_decl(), 7);
        let ran = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran, Ok(Some(r)) if matches!(r.stored, Ok(2)) && r.attempt == 1), "complete_in: stored done");
        c.check(marks(&db) == vec![(7, 1)], "complete_in: the job's row is written once");
        c.check(job_state(&jobs, &db, id) == (2, 1, String::from("ok")), "complete_in: the job row is done (ok)");
        let ev = log.events();
        c.check(ev.iter().filter(|e| matches!(e, JobEvent::Settled { kind: "mark", .. })).count() == 1
            && !ev.iter().any(|e| matches!(e, JobEvent::LeaseLost { .. })), "complete_in: settled once, not settled again by the worker");
        // The read-only kind beside it.
        let pid = enqueue(&mut db, &jobs, peek_decl(), 1);
        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(job_state(&jobs, &db, pid).0 == 2 && marks(&db).len() == 1, "a read-only kind runs and writes nothing");
        db.shutdown();
    }

    // ---- complete_in whose work fails: nothing written, the claim comes back, retry
    {
        let mut db = open(fresh("writing_rollback"));
        let clock = ManualClock::at(t0);
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Plain::new(clock.clone());
        app.mode.store(1, Ordering::SeqCst);
        let id = enqueue(&mut db, &jobs, mark_decl(), 8);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let (state, attempts, code) = job_state(&jobs, &db, id);
        c.check(state == 0 && attempts == 1 && code == "retry", "complete_in failed: the job waits to retry");
        c.check(marks(&db).is_empty(), "complete_in failed: no row");
        c.check(app.refused.lock().unwrap().iter().any(|e| e.contains("app.refused")), "complete_in failed: the app's error comes back with the claim");
        // Next attempt succeeds and writes exactly once.
        app.mode.store(0, Ordering::SeqCst);
        clock.advance(1000);
        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(marks(&db) == vec![(8, 2)] && job_state(&jobs, &db, id).0 == 2, "complete_in retried: one row, from attempt 2");
        db.shutdown();
    }

    // ---- writing through `transaction` and then completing (two commits; at least once)
    {
        let mut db = open(fresh("writing_db"));
        let clock = ManualClock::at(t0);
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Plain::new(clock.clone());
        app.mode.store(2, Ordering::SeqCst);
        let id = enqueue(&mut db, &jobs, mark_decl(), 9);
        let ran = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran, Ok(Some(r)) if matches!(r.stored, Ok(2))) && marks(&db) == vec![(9, 1)] && job_state(&jobs, &db, id).0 == 2,
            "transaction then complete: the handler writes, then the worker settles");
        db.shutdown();
    }

    // ---- a claim that is not this job's is refused by complete_in
    {
        let mut db = open(fresh("writing_foreign"));
        let clock = ManualClock::at(t0);
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Plain::new(clock.clone());
        app.mode.store(3, Ordering::SeqCst);
        let id = enqueue(&mut db, &jobs, mark_decl(), 10);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let refused = app.refused.lock().unwrap().clone();
        c.check(refused.len() == 1 && refused[0] == "jobs.store_failed", "complete_in refuses a foreign claim, unused, writing nothing");
        c.check(marks(&db) == vec![(10, 1)] && job_state(&jobs, &db, id).0 == 2, "and the real claim still completes in one transaction");
        db.shutdown();
    }

    // ---- a lost lease rolls the job's rows back
    {
        let mut db = open(fresh("writing_lease"));
        let clock = ManualClock::at(t0);
        let log = Arc::new(MemoryLog::new());
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), log.clone()).ok().unwrap();
        let app = Plain::new(clock.clone());
        *app.jobs.lock().unwrap() = Some(jobs.clone());
        app.mode.store(4, Ordering::SeqCst);
        let id = enqueue(&mut db, &jobs, mark_decl(), 11);
        let ran = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran, Ok(Some(r)) if matches!(r.stored, Err(JobError::LeaseLost))), "lost lease: the late decision is refused");
        c.check(marks(&db).is_empty(), "lost lease: the late attempt's rows are rolled back");
        c.check(app.refused.lock().unwrap().iter().any(|e| e == "jobs.lease_lost"), "lost lease: complete_in says jobs.lease_lost");
        c.check(job_state(&jobs, &db, id) == (2, 2, String::from("ok")), "lost lease: the job is done by the attempt that held it");
        db.shutdown();
    }

    // ---- complete_in is refused for a CommittedNotification kind
    {
        let mut db = open(fresh("writing_notice"));
        let clock = ManualClock::at(t0);
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Plain::new(clock.clone());
        let id = enqueue(&mut db, &jobs, notice_decl(), 12);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let refused = app.refused.lock().unwrap().clone();
        c.check(refused == vec![String::from("jobs.store_failed")] && marks(&db).is_empty(), "CommittedNotification: complete_in refused, nothing written");
        c.check(job_state(&jobs, &db, id).0 == 2, "CommittedNotification: the handler still settles with its claim");
        db.shutdown();
    }

    // ---- register_tx: the body's rows and the job's completion in one transaction
    {
        let mut db = open(fresh("writing_register_tx"));
        let clock = ManualClock::at(t0);
        let log = Arc::new(MemoryLog::new());
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), log.clone()).ok().unwrap();
        let app = Plain::new(clock.clone());
        let id = enqueue(&mut db, &jobs, atomic_decl(), 5);
        let ran = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran, Ok(Some(r)) if matches!(r.stored, Ok(2))) && marks(&db) == vec![(5, 0)] && job_state(&jobs, &db, id).0 == 2,
            "register_tx: row and done committed");
        c.check(log.events().iter().filter(|e| matches!(e, JobEvent::Settled { kind: "atomic", .. })).count() == 1,
            "register_tx: settled once (inside the transaction), not again by the worker");
        let bad = enqueue(&mut db, &jobs, atomic_decl(), 13);
        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(marks(&db).len() == 1 && job_state(&jobs, &db, bad).0 == 3, "register_tx: a failing body rolls back its row and fails the job");
        db.shutdown();
    }

    // ---- register_tx: the job's session is lost. `after` is the job's state after that run
    // (0 ready, 1 still leased, 2 done, 3 dead), `runs` how often the body ran in all.
    for (lose, payload, after, runs, what) in [
        // COMMIT was not tried, so nothing was written: retried after the backoff.
        (5u64, 5u64, 0u8, 1u64, "lost before the body"),
        (3, 21, 0, 2, "lost in the body"),
        (3, 22, 0, 2, "lost in the body, seen by the jobs API"),
        // The outcome of COMMIT is unknown: no decision is stored, and the lease settles it.
        (1, 5, 1, 2, "lost at a COMMIT that did not apply"),
        (2, 5, 2, 1, "lost at a COMMIT that did apply"),
        // The body refused the job; that the session is lost too changes nothing.
        (3, 24, 3, 1, "refused by the body, session lost too"),
        // Its own `Io` looks like that of the lost session, so the job is retried.
        (3, 25, 0, 2, "the body's own Io, session lost too"),
        // The codes of the jobs API are reserved: a body that makes one itself is judged as if the API had.
        (3, 26, 0, 2, "the body's own jobs.store_failed, session lost too"),
        (0, 26, 3, 1, "the body's own jobs.store_failed on a working session"),
        (0, 27, 0, 2, "the body's own jobs.store_busy"),
        (0, 28, 0, 2, "the body's own jobs.lease_lost"),
        // The session is fine: an `Io` is the body's own, on any backend.
        (0, 23, 3, 1, "an Io on a working session"),
    ] {
        let arm = Arc::new(AtomicU64::new(0));
        let mut db = open(Flaky { inner: fresh(&format!("writing_lost_{lose}_{payload}")), lose: arm.clone() });
        let clock = ManualClock::at(t0);
        let reg = registry::<Flaky<B>>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(MemoryLog::new())).ok().unwrap();
        let app = Plain::new(clock.clone());
        let id = enqueue(&mut db, &jobs, atomic_decl(), payload);
        BODY_RUNS.store(0, Ordering::SeqCst);
        arm.store(lose, Ordering::SeqCst);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let state = job_state(&jobs, &db, id);
        c.check(arm.load(Ordering::SeqCst) == 0 && state.0 == after && state.1 == 1, &format!("register_tx, {what}: state {after} after attempt 1 (is {}, attempt {})", state.0, state.1));
        // Past the backoff (1 s) but inside the lease (30 s): only a ready job runs.
        clock.advance(5_000);
        let again = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&again, Ok(Some(_))) == (after == 0), &format!("register_tx, {what}: runs again within the lease only if it was made ready"));
        clock.advance(60_000);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let (rows, end) = if after == 3 { (vec![], 3) } else { (vec![(payload as i64, 0)], 2) };
        c.check(marks(&db) == rows && job_state(&jobs, &db, id).0 == end, &format!("register_tx, {what}: ends in state {end} with its row written {} time(s)", rows.len()));
        let ran = BODY_RUNS.load(Ordering::SeqCst);
        c.check(ran == runs, &format!("register_tx, {what}: the body ran {runs} time(s) (ran {ran})"));
        db.shutdown();
    }

    // ---- register_tx: a session lost on every attempt uses up the declared attempts (3) and no more
    for (lose, what) in [(13u64, "in the body"), (11, "at a COMMIT that did not apply")] {
        let arm = Arc::new(AtomicU64::new(0));
        let mut db = open(Flaky { inner: fresh(&format!("writing_limit_{lose}")), lose: arm.clone() });
        let clock = ManualClock::at(t0);
        let reg = registry::<Flaky<B>>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(MemoryLog::new())).ok().unwrap();
        let app = Plain::new(clock.clone());
        let id = enqueue(&mut db, &jobs, atomic_decl(), 21);
        BODY_RUNS.store(0, Ordering::SeqCst);
        arm.store(lose, Ordering::SeqCst);
        for _ in 0..8 {
            let _ = reg.work_one(&mut db, &jobs, &app);
            clock.advance(60_000);
        }
        let ran = BODY_RUNS.load(Ordering::SeqCst);
        let state = job_state(&jobs, &db, id);
        c.check(ran == 3 && state.0 == 3 && state.1 == 3 && marks(&db).is_empty(), &format!("register_tx, always lost {what}: dead after 3 attempts, nothing written (ran {ran}, state {}, attempts {})", state.0, state.1));
        db.shutdown();
    }

    // ---- register_tx: the body refuses, but the session that has to store "dead" is lost as well.
    // No decision is stored: the job stays leased, and runs again once its lease expires, at most 3 times.
    {
        let arm = Arc::new(AtomicU64::new(0));
        let mut db = open(Flaky { inner: fresh("writing_unstored"), lose: arm.clone() });
        let clock = ManualClock::at(t0);
        let reg = registry::<Flaky<B>>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(MemoryLog::new())).ok().unwrap();
        let app = Plain::new(clock.clone());
        let id = enqueue(&mut db, &jobs, atomic_decl(), 13);
        BODY_RUNS.store(0, Ordering::SeqCst);
        for attempt in 1..=3u64 {
            // Claiming is the first write, the body the second, storing the decision the third.
            arm.store(if attempt < 3 { 7 } else { 0 }, Ordering::SeqCst);
            let _ = reg.work_one(&mut db, &jobs, &app);
            let state = job_state(&jobs, &db, id);
            let want = if attempt < 3 { 1 } else { 3 };
            c.check(arm.load(Ordering::SeqCst) == 0 && state.0 == want && u64::from(state.1 as u32) == attempt && BODY_RUNS.load(Ordering::SeqCst) == attempt,
                &format!("register_tx, refusal not stored: state {want} after attempt {attempt} (is {}, attempt {})", state.0, state.1));
            clock.advance(5_000);
            let early = reg.work_one(&mut db, &jobs, &app);
            c.check(matches!(early, Ok(None)), &format!("register_tx, refusal not stored: nothing to run within the lease after attempt {attempt}"));
            clock.advance(60_000);
        }
        c.check(marks(&db).is_empty(), "register_tx, refusal not stored: nothing written");
        db.shutdown();
    }

    // ---- register_tx: a broken store rule is the job's own failure, not the store's
    {
        let rules = vec![StoreRule { name: String::from("no_marks"), holds: no_marks::<B::Conn> }];
        let mut db = Db::open(fresh("writing_rule"), schema(), rules, default_config()).ok().unwrap();
        let _ = db.migrate(MigratePolicy::Safe);
        let clock = ManualClock::at(t0);
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(MemoryLog::new())).ok().unwrap();
        let app = Plain::new(clock.clone());
        let id = enqueue(&mut db, &jobs, atomic_decl(), 5);
        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(marks(&db).is_empty() && job_state(&jobs, &db, id).0 == 3, "register_tx: a broken store rule fails the job at once");
        db.shutdown();
    }

    // ---- deliver_write: rows, completion and parcel delivery in one transaction
    {
        let mut db = open(fresh("writing_outbox"));
        let clock = ManualClock::at(t0);
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Plain::new(clock.clone());
        let j = jobs.clone();
        let posted = db.transaction(move |tx| {
            let key = Key::new(b"note-0001").ok_or(DbError::NotFound)?;
            j.post(tx, &notes(), &key, &Note { to: 42, text: b"hi".to_vec() }).map_err(db_error).map(|p| p.parcel())
        });
        let parcel = posted.unwrap_or(0);
        app.mode.store(1, Ordering::SeqCst);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let undelivered = jobs.parcels(&db).unwrap_or_default().iter().any(|p| p.id == parcel && !p.delivered);
        c.check(undelivered && marks(&db).is_empty(), "deliver_write failed: parcel not delivered, no row");
        app.mode.store(0, Ordering::SeqCst);
        clock.advance(2000);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let delivered = jobs.parcels(&db).unwrap_or_default().iter().any(|p| p.id == parcel && p.delivered);
        c.check(delivered && marks(&db) == vec![(42, 2)], "deliver_write: the row and the delivery commit together");
        db.shutdown();
    }

    // ---- worker threads run writing jobs; the state holds no database handle and no mutex
    {
        let mut db = open(fresh("writing_threads"));
        let clock = ManualClock::at(t0);
        let reg = registry::<B>();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        for p in 0..40u64 {
            let _ = enqueue(&mut db, &jobs, mark_decl(), 100 + p);
        }
        let app = Arc::new(Plain::new(clock.clone()));
        let workers = reg.start_workers(db.split(), jobs.clone(), app.clone(), WorkerConfig::new(4, 2).ok().unwrap());
        let mut waited = 0;
        while jobs.all(&db).unwrap_or_default().iter().any(|j| j.state != 2) && waited < 5000 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            waited += 5;
        }
        workers.shutdown();
        let mut got: Vec<i64> = marks(&db).iter().map(|m| m.0).collect();
        got.sort();
        let want: Vec<i64> = (0..40).map(|p| 100 + p).collect();
        c.check(got == want, "worker threads: each writing job wrote its row exactly once");
        c.check(jobs.all(&db).unwrap_or_default().iter().all(|j| j.state == 2 && j.attempts == 1), "worker threads: every job done on its first attempt");
        db.shutdown();
    }

    // ---- periodic work sharing Arc<Plain> + Db::split() via Scheduler / start_workers
    {
        let mut db = open(fresh("writing_periodic"));
        let clock = ManualClock::at(t0);
        let sweep_decl = JobDecl::<u64>::new("periodic_sweep", 3, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::ByPayload)
            .ok()
            .unwrap();
        let entry = cascabel_jobs::ScheduleEntry::new(
            "periodic_sweep_1s",
            &sweep_decl,
            &7u64,
            cascabel_jobs::Schedule::every(1000).ok().unwrap(),
        )
        .ok()
        .unwrap();
        let reg = WriteRegistry::<Plain, B>::new()
            .register_write(&sweep_decl, delegated, |app, payload, cx, claim| {
                app.runs.fetch_add(1, Ordering::SeqCst);
                let attempt = cx.attempt();
                match cx.complete_in(claim, move |tx| {
                    insert_mark(tx, payload, attempt)?;
                    Ok(())
                }) {
                    Ok((settled, ())) => settled,
                    Err((claim, _)) => claim.retry(),
                }
            })
            .schedule(entry);
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Arc::new(Plain::new(clock.clone()));
        // 1. Missed ticks: jumping 60 intervals fires exactly 1 tick and skips the rest.
        // Start at t0 - 60000 (matching Workers' restart lookback) so the scheduler thread
        // spawned by start_workers sees the same tick and is deduplicated by the tick table.
        let mut sched = Scheduler::from_entries(reg.schedules(), t0 - 60000);
        let first = sched.poll(&mut db, &jobs, t0);
        let second = sched.poll(&mut db, &jobs, t0);
        let dup_restart = Scheduler::from_entries(reg.schedules(), t0 - 60000).poll(&mut db, &jobs, t0);
        c.check(
            first.len() == 1
                && matches!(first[0], Ok(JobEvent::Fired { duplicate: false, .. }))
                && second.is_empty()
                && dup_restart.len() == 1
                && matches!(dup_restart[0], Ok(JobEvent::Fired { duplicate: true, .. })),
            "periodic: missed ticks skip without burst and restart deduplicates via tick table",
        );
        // 2. Duplicate enqueue collapses via Unique::ByPayload while scheduled job is queued.
        let dup_enq = enqueue(&mut db, &jobs, sweep_decl.clone(), 7);
        let first_id = jobs.all(&db).unwrap_or_default().first().map(|j| j.id).unwrap_or(-1);
        c.check(dup_enq == first_id, "periodic: Unique::ByPayload prevents duplicate overlapping enqueue");
        // 3. start_workers shares Arc<Plain> + Db::split() and shuts down cleanly after settling.
        let workers = reg.start_workers(db.split(), jobs.clone(), app.clone(), WorkerConfig::new(2, 2).ok().unwrap());
        let mut waited = 0;
        while app.runs.load(Ordering::SeqCst) < 1 && waited < 5000 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            waited += 5;
        }
        let ran = workers.shutdown();
        c.check(
            ran >= 1
                && app.runs.load(Ordering::SeqCst) == 1
                && marks(&db) == vec![(7, 1)]
                && jobs.all(&db).unwrap_or_default().iter().all(|j| j.state == 2),
            "periodic: shared Arc<S> + Db::split() runs once and shuts down cleanly",
        );
        db.shutdown();
    }
}
