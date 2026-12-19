//! The worker's test suite, generic over the backend: run on `MemBackend` by `self_check.rs`
//! (`jobs_worker_check`) and on real SQLite by `sqlite.rs` (`jobs_sqlite`).
//!
//! Each case opens a fresh database through `fresh(case)`. A "crash" is the state a worker
//! leaves when its process dies holding a claim: the row is claimed under a lease nobody will
//! settle. `sqlite.rs` also kills a real process holding a claim and restarts it.

use cascabel_jobs::{census, Job};
use cascabel_jobs_worker::*;
use cascabel_json::decode;
use db_query::{Backend, Col, DbError, Filter, MigratePolicy, Select};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, CmpOp, EntityDef, FieldDef, FieldType, Schema, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub struct Checks {
    pub passed: u64,
    pub failed: u64,
}

impl Checks {
    pub fn new() -> Checks {
        Checks { passed: 0, failed: 0 }
    }
    pub fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

// ---- the app: invoices, and the jobs tables appended to its entities

pub const INVOICE: usize = 0;

pub fn app_schema() -> Schema {
    let mut entities = vec![EntityDef {
        name: String::from("invoice"),
        fields: vec![FieldDef { name: String::from("number"), ty: FieldType::Int { min: 0, max: 1000000 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    }];
    entities.extend(entities_of_jobs());
    match Schema::new(entities) {
        Ok(s) => s,
        Err(_) => Schema::empty(),
    }
}

fn entities_of_jobs() -> Vec<EntityDef> {
    cascabel_jobs_worker::entities()
}

pub fn open<B: Backend>(backend: B) -> Db<B> {
    let mut db = match Db::open(backend, app_schema(), Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("open"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    db
}

/// What handlers see: counters and a script per test.
pub struct App {
    pub runs: AtomicU64,
    pub mode: AtomicU64, // 0 complete, 1 retry, 2 fail, 3 retry_after 10 min
    pub holders: Mutex<BTreeMap<u64, Vec<(u32, u64)>>>, // payload -> live (attempt, lease end)
    pub overlap_bad: AtomicU64,
    pub overlap_ok: AtomicU64,
    pub sleep_ms: AtomicU64,
    pub gate: AtomicBool,
    pub clock: ManualClock,
    pub timeout: u64,
}

impl App {
    pub fn new(clock: ManualClock) -> App {
        App {
            runs: AtomicU64::new(0),
            mode: AtomicU64::new(0),
            holders: Mutex::new(BTreeMap::new()),
            overlap_bad: AtomicU64::new(0),
            overlap_ok: AtomicU64::new(0),
            sleep_ms: AtomicU64::new(0),
            gate: AtomicBool::new(true),
            clock,
            timeout: 30000,
        }
    }
}

fn send_invoice(app: &App, invoice: u64, claim: Claim) -> Settled {
    app.runs.fetch_add(1, Ordering::SeqCst);
    match app.mode.load(Ordering::SeqCst) {
        0 => claim.complete(),
        1 => claim.retry(),
        2 => claim.fail(FailReason::Permanent),
        _ => {
            let _ = invoice;
            claim.retry_after(600000)
        }
    }
}

/// Records who holds which job while the handler runs; an overlap with a holder whose lease
/// is still valid is a violation.
fn tracked(app: &App, key: u64, claim: Claim) -> Settled {
    let now = app.clock.now_ms();
    let mine = (claim.attempt(), claim.lease_until());
    {
        let mut h = app.holders.lock().unwrap();
        let live = h.entry(key).or_insert_with(Vec::new);
        for (_, until) in live.iter() {
            if *until > now {
                app.overlap_bad.fetch_add(1, Ordering::SeqCst);
            } else {
                app.overlap_ok.fetch_add(1, Ordering::SeqCst);
            }
        }
        live.push(mine);
    }
    let ms = app.sleep_ms.load(Ordering::SeqCst);
    if ms > 0 {
        thread::sleep(Duration::from_millis(ms));
    }
    while !app.gate.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(1));
    }
    {
        let mut h = app.holders.lock().unwrap();
        if let Some(live) = h.get_mut(&key) {
            live.retain(|x| *x != mine);
        }
    }
    app.runs.fetch_add(1, Ordering::SeqCst);
    claim.complete()
}

fn pair_job(_app: &App, _p: (u64, u64), claim: Claim) -> Settled {
    claim.complete()
}

pub fn send_decl() -> JobDecl<u64> {
    let backoff = Backoff::exponential(1000, 60000).ok().unwrap();
    JobDecl::new("send_invoice", 3, backoff, 30000, Unique::No).ok().unwrap()
}

pub fn tracked_decl() -> JobDecl<u64> {
    JobDecl::new("tracked", 5, Backoff::fixed(10).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

pub fn unique_decl() -> JobDecl<u64> {
    JobDecl::new("reindex", 2, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::ByPayload).ok().unwrap()
}

pub fn pair_decl() -> JobDecl<(u64, u64)> {
    JobDecl::new("pair", 2, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

pub fn registry() -> Registry<App> {
    Registry::new()
        .handle(&send_decl(), send_invoice)
        .handle(&tracked_decl(), tracked)
        .handle(&unique_decl(), send_invoice)
        .handle(&pair_decl(), pair_job)
}

pub fn jobs_of<B: Backend>(db: &Db<B>, reg: &Registry<App>, clock: &ManualClock, log: Arc<MemoryLog>) -> Jobs {
    match reg.open(db.schema(), Arc::new(clock.clone()), log) {
        Ok(j) => j,
        Err(_) => panic!("open jobs"),
    }
}

fn invoices<B: Backend>(db: &Db<B>) -> u64 {
    db.read(|tx| tx.count(INVOICE, Filter::All)).unwrap_or(9999)
}

/// Writes an invoice and enqueues its job in one transaction; `fail_after` makes the
/// transaction fail after both writes.
pub fn create_invoice<B: Backend>(db: &mut Db<B>, jobs: &Jobs, number: u64, fail_after: bool) -> Result<i64, DbError> {
    let jobs = jobs.clone();
    db.transaction(move |tx| {
        let def = tx.schema().entity(INVOICE).unwrap().clone();
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Int(number as i64));
        let row = cs.validate().map_err(DbError::Invalid)?;
        tx.insert(&row)?;
        let enq = jobs.enqueue(tx, &send_decl(), &number).map_err(db_error)?;
        if fail_after {
            return Err(DbError::Rule(String::from("app.refused")));
        }
        Ok(enq.id())
    })
}

/// Every row is in exactly one of the four states, and the pure census agrees.
fn census_ok<B: Backend>(jobs: &Jobs, db: &Db<B>, expect: usize) -> bool {
    let all = match jobs.all(db) {
        Ok(a) => a,
        Err(_) => return false,
    };
    let mut pure: Vec<Job> = Vec::new();
    for j in all.iter() {
        match Job::restore(j.state, j.attempts, j.max_attempts, j.run_at, j.lease_until) {
            Some(job) => pure.push(job),
            None => return false,
        }
    }
    let c = census(&pure);
    all.len() == expect && (c.ready + c.claimed + c.done + c.dead) as usize == expect
}

/// Leaves job `id` as a worker that died holding it would: claimed under attempt
/// `attempts + 1` with a lease until `now + timeout`, with no `Claim` alive anywhere.
pub fn crash_holding<B: Backend>(db: &mut Db<B>, id: i64, now: u64, timeout: u64) {
    let job_entity = db.schema().find(JOB).unwrap();
    let r = db.transaction(move |tx| {
        let row = tx.get(job_entity, id)?.unwrap();
        let mut cs = Changeset::for_update(&row);
        let attempts = row.int(3);
        cs.put(2, Value::Text(String::from("claimed")));
        cs.put(3, Value::Int(attempts + 1));
        cs.put(6, Value::Int((now + timeout) as i64));
        let v = cs.validate().map_err(DbError::Invalid)?;
        tx.update(&v)
    });
    if r.is_err() {
        panic!("crash_holding");
    }
}

fn state(jobs: &Jobs, db: &Db<impl Backend>, id: i64) -> (u8, u32, u64, String) {
    for j in jobs.all(db).unwrap_or_default() {
        if j.id == id {
            return (j.state, j.attempts, j.run_at, j.last_code);
        }
    }
    (255, 0, 0, String::new())
}

pub fn run_all<B: Backend>(c: &mut Checks, fresh: &dyn Fn(&str) -> B, threads_scale: usize) {
    let t0: u64 = 1_700_000_000_000;

    // ---- opening: what the registry refuses
    {
        let mut db = open(fresh("open"));
        let clock = ManualClock::at(t0);
        let dup = Registry::<App>::new().handle(&send_decl(), send_invoice).handle(&send_decl(), send_invoice);
        let r = dup.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog));
        c.check(matches!(r.as_ref().err().map(|v| v[0].code()), Some("jobs.duplicate_name")), "duplicate kind refused");
        let every = Schedule::every(60000).ok().unwrap();
        let orphan = Registry::<App>::new().schedule(ScheduleEntry::new("tick", &send_decl(), &1u64, every).ok().unwrap());
        let r = orphan.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog));
        c.check(matches!(r.as_ref().err().map(|v| v[0].code()), Some("jobs.unknown_kind")), "schedule of an unregistered kind refused");
        let r = registry().open(&Schema::empty(), Arc::new(clock.clone()), Arc::new(NoLog));
        c.check(matches!(r.as_ref().err().map(|v| v[0].code()), Some("jobs.tables_missing")), "missing tables refused");
        c.check(matches!(ScheduleEntry::new("Bad", &send_decl(), &1u64, every), Err(JobError::BadName)), "bad entry name");
        c.check(WorkerConfig::new(0, 10).is_err() && WorkerConfig::new(65, 10).is_err() && WorkerConfig::new(4, 0).is_err(), "worker config refused");
        db.shutdown();
    }

    // ---- enqueue rides the business transaction
    {
        let mut db = open(fresh("enqueue"));
        let clock = ManualClock::at(t0);
        let log = Arc::new(MemoryLog::new());
        let reg = registry();
        let jobs = jobs_of(&db, &reg, &clock, log.clone());
        let id = create_invoice(&mut db, &jobs, 7, false);
        c.check(id.is_ok() && invoices(&db) == 1 && census_ok(&jobs, &db, 1), "commit: the invoice and its job");
        let r = create_invoice(&mut db, &jobs, 8, true);
        c.check(r.is_err() && invoices(&db) == 1 && census_ok(&jobs, &db, 1), "rollback: neither the invoice nor its job");
        // An unregistered kind fails the whole transaction.
        let stranger: JobDecl<u64> = JobDecl::new("stranger", 1, Backoff::fixed(5).ok().unwrap(), 10, Unique::No).ok().unwrap();
        let j2 = jobs.clone();
        let r = db.transaction(move |tx| {
            let def = tx.schema().entity(INVOICE).unwrap().clone();
            let mut cs = Changeset::for_insert(&def);
            cs.put(0, Value::Int(9));
            tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
            j2.enqueue(tx, &stranger, &9u64).map_err(db_error).map(|e| e.id())
        });
        c.check(matches!(&r, Err(DbError::Rule(code)) if code == "jobs.unknown_kind") && invoices(&db) == 1, "unknown kind rolls back the write");
        let other: JobDecl<u64> = JobDecl::new("send_invoice", 9, Backoff::fixed(5).ok().unwrap(), 10, Unique::No).ok().unwrap();
        let j3 = jobs.clone();
        let r = db.transaction(move |tx| j3.enqueue(tx, &other, &1u64).map_err(db_error).map(|e| e.id()));
        c.check(matches!(&r, Err(DbError::Rule(code)) if code == "jobs.kind_mismatch"), "a different declaration of a name refused");
        // The job runs.
        let app = App::new(clock.clone());
        let ran = reg.work_one(&mut db, &jobs, &app);
        let ok = match &ran {
            Ok(Some(r)) => r.attempt == 1 && matches!(r.stored, Ok(2)) && r.kind == "send_invoice",
            _ => false,
        };
        c.check(ok, "work_one completes the job");
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)), "nothing left to do");
        let ev = log.events();
        c.check(ev.iter().any(|e| matches!(e, JobEvent::Enqueued { kind: "send_invoice", deduped: false, .. }))
            && ev.iter().any(|e| matches!(e, JobEvent::Claimed { attempt: 1, .. }))
            && ev.iter().any(|e| matches!(e, JobEvent::Settled { code: "ok", state: 2, .. })), "log events");
        c.check(state(&jobs, &db, id.unwrap_or(0)).0 == 2 && census_ok(&jobs, &db, 1), "stored done");
        // Delayed: not before its time.
        let j4 = jobs.clone();
        let late = db.transaction(move |tx| j4.enqueue_in(tx, &send_decl(), &5u64, 5000).map_err(db_error).map(|e| e.id())).unwrap_or(0);
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)), "a delayed job waits");
        clock.advance(5000);
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(Some(_))) && state(&jobs, &db, late).0 == 2, "and then runs");
        db.shutdown();
    }

    // ---- retries follow the backoff, never exceed max attempts, then the dead set
    {
        let mut db = open(fresh("retry"));
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        let app = App::new(clock.clone());
        app.mode.store(1, Ordering::SeqCst);
        let id = create_invoice(&mut db, &jobs, 1, false).unwrap_or(0);
        let backoff = send_decl().backoff();
        let mut ok = true;
        for attempt in 1..=3u32 {
            let now = clock.now_ms();
            match reg.work_one(&mut db, &jobs, &app) {
                Ok(Some(r)) if r.attempt == attempt => {}
                _ => ok = false,
            }
            let (st, at, run_at, code) = state(&jobs, &db, id);
            if attempt < 3 {
                ok = ok && st == 0 && at == attempt && run_at == now + backoff.delay(attempt) && code == "retry";
                // not due one ms early
                clock.set(run_at - 1);
                ok = ok && matches!(reg.work_one(&mut db, &jobs, &app), Ok(None));
                clock.set(run_at);
            } else {
                ok = ok && st == 3 && at == 3;
            }
        }
        c.check(ok, "retries wait the declared backoff, then dead after 3 attempts");
        clock.advance(10_000_000);
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)) && app.runs.load(Ordering::SeqCst) == 3, "a dead job never runs again");
        // retry_after is never sooner than the backoff; fail goes straight to dead
        app.mode.store(3, Ordering::SeqCst);
        let id2 = create_invoice(&mut db, &jobs, 2, false).unwrap_or(0);
        let now = clock.now_ms();
        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(state(&jobs, &db, id2).2 == now + 600000, "retry_after 10 min");
        app.mode.store(2, Ordering::SeqCst);
        let id3 = create_invoice(&mut db, &jobs, 3, false).unwrap_or(0);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let (st, at, _, code) = state(&jobs, &db, id3);
        c.check(st == 3 && at == 1 && code == "failed", "fail: dead after one attempt");
        c.check(census_ok(&jobs, &db, 3), "census after retries");
        db.shutdown();
    }

    // ---- a payload that does not decode is failed before any handler runs
    {
        let mut db = open(fresh("payload"));
        let clock = ManualClock::at(t0);
        let pairs = Registry::<App>::new().handle(&pair_decl(), pair_job);
        let pjobs = jobs_of(&db, &pairs, &clock, Arc::new(MemoryLog::new()));
        let j = pjobs.clone();
        let id = db.transaction(move |tx| j.enqueue(tx, &pair_decl(), &(1u64, 2u64)).map_err(db_error).map(|e| e.id())).unwrap_or(0);
        // A later version of the app declares `pair` with a u64 payload.
        let renamed: JobDecl<u64> = JobDecl::new("pair", 2, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap();
        let v2 = Registry::<App>::new().handle(&renamed, send_invoice);
        let jobs = jobs_of(&db, &v2, &clock, Arc::new(MemoryLog::new()));
        let app = App::new(clock.clone());
        let _ = v2.work_one(&mut db, &jobs, &app);
        let (st, _, _, code) = state(&jobs, &db, id);
        c.check(st == 3 && code == "bad_payload" && app.runs.load(Ordering::SeqCst) == 0, "bad payload: dead, handler not run");
        db.shutdown();
    }

    // ---- uniqueness while pending
    {
        let mut db = open(fresh("unique"));
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        let enq = |db: &mut Db<B>, n: u64| {
            let j = jobs.clone();
            db.transaction(move |tx| j.enqueue(tx, &unique_decl(), &n).map_err(db_error).map(|e| (e.id(), e.deduped())))
        };
        let a = enq(&mut db, 1);
        let b = enq(&mut db, 1);
        let d = enq(&mut db, 2);
        c.check(matches!((&a, &b), (Ok((x, false)), Ok((y, true))) if x == y) && matches!(d, Ok((_, false))), "a pending duplicate is deduplicated");
        let app = App::new(clock.clone());
        let _ = reg.work_one(&mut db, &jobs, &app);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let e = enq(&mut db, 1);
        c.check(matches!((&a, &e), (Ok((x, _)), Ok((y, false))) if x != y), "after it is done, a new job");
        c.check(matches!(jobs.bookkeeping(&db), Ok((1, 0))), "unique rows are kept only for pending jobs");
        db.shutdown();
    }

    // ---- crash and restart: a lease nobody will settle
    {
        let backend = fresh("crash");
        let mut db = open(backend);
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        let id = create_invoice(&mut db, &jobs, 1, false).unwrap_or(0);
        crash_holding(&mut db, id, t0, 30000);
        let app = App::new(clock.clone());
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)), "a valid lease is not taken");
        clock.set(t0 + 29999);
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)), "not one ms early");
        clock.set(t0 + 30000);
        let r = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&r, Ok(Some(x)) if x.attempt == 2 && matches!(x.stored, Ok(2))), "after expiry: reaped, run again as attempt 2");
        // On the last attempt a crash sends the job to the dead set.
        let last: JobDecl<u64> = send_decl();
        let _ = last;
        let id2 = create_invoice(&mut db, &jobs, 2, false).unwrap_or(0);
        crash_holding(&mut db, id2, clock.now_ms(), 30000);
        clock.advance(30000);
        crash_holding_again(&mut db, id2, clock.now_ms());
        clock.advance(30000);
        crash_holding_again(&mut db, id2, clock.now_ms());
        clock.advance(30000);
        let _ = reg.work_one(&mut db, &jobs, &app);
        let (st, at, _, code) = state(&jobs, &db, id2);
        c.check(st == 3 && at == 3 && code == "lease_expired", "three crashes: dead, never a fourth attempt");
        c.check(census_ok(&jobs, &db, 2), "census after crashes");
        db.shutdown();
    }

    // ---- a stalled holder loses its lease; its late decision is refused
    {
        let mut db = open(fresh("stall"));
        let clock = ManualClock::at(t0);
        let reg = Arc::new(registry());
        let log = Arc::new(MemoryLog::new());
        let jobs = jobs_of(&db, &reg, &clock, log.clone());
        let app = Arc::new(App::new(clock.clone()));
        app.gate.store(false, Ordering::SeqCst);
        let j = jobs.clone();
        let id = db.transaction(move |tx| j.enqueue(tx, &tracked_decl(), &77u64).map_err(db_error).map(|e| e.id())).unwrap_or(0);
        let (mut db2, jobs2, reg2, app2) = (db.split(), jobs.clone(), reg.clone(), app.clone());
        let stalled = thread::spawn(move || {
            let r = reg2.work_one(&mut db2, &jobs2, &app2);
            matches!(r, Ok(Some(x)) if matches!(x.stored, Err(JobError::LeaseLost)))
        });
        while app.holders.lock().unwrap().get(&77).map_or(0, |v| v.len()) == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        clock.advance(30000);
        let app3 = Arc::new(App::new(clock.clone()));
        let second = reg.work_one(&mut db, &jobs, &app3);
        app.gate.store(true, Ordering::SeqCst);
        let lost = stalled.join().unwrap_or(false);
        c.check(matches!(&second, Ok(Some(x)) if x.attempt == 2 && matches!(x.stored, Ok(2))), "the job is taken over after expiry");
        c.check(lost && state(&jobs, &db, id).0 == 2, "the stalled holder's decision is refused (LeaseLost)");
        c.check(log.events().iter().any(|e| matches!(e, JobEvent::LeaseLost { attempt: 1, .. })), "LeaseLost logged");
        db.shutdown();
    }

    // ---- N workers: no job run twice under valid leases, every job done exactly once
    {
        let mut db = open(fresh("workers"));
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        let n = 120 * threads_scale as u64;
        for i in 0..n {
            let j = jobs.clone();
            let _ = db.transaction(move |tx| j.enqueue(tx, &tracked_decl(), &i).map_err(db_error).map(|e| e.id()));
        }
        let app = Arc::new(App::new(clock.clone()));
        app.sleep_ms.store(1, Ordering::SeqCst);
        let workers = Workers::start(db.split(), jobs.clone(), reg, app.clone(), WorkerConfig::new(8, 2).ok().unwrap());
        let mut waited = 0;
        while workers.ran() < n && waited < 60000 {
            thread::sleep(Duration::from_millis(5));
            waited += 5;
        }
        let ran = workers.shutdown();
        let all = jobs.all(&db).unwrap_or_default();
        c.check(ran == n && all.iter().all(|j| j.state == 2 && j.attempts == 1), "8 workers: every job done once, attempt 1");
        c.check(app.overlap_bad.load(Ordering::SeqCst) == 0 && app.overlap_ok.load(Ordering::SeqCst) == 0, "8 workers: no job held twice");
        db.shutdown();
    }

    // ---- N workers while leases expire under them: overlaps only after expiry
    {
        let mut db = open(fresh("expiry"));
        let clock = ManualClock::at(t0);
        let reg = registry();
        let log = Arc::new(MemoryLog::new());
        let jobs = jobs_of(&db, &reg, &clock, log.clone());
        let n = 4u64; // fewer jobs than workers: idle workers reap while holders still run
        for i in 0..n {
            let j = jobs.clone();
            let _ = db.transaction(move |tx| j.enqueue(tx, &tracked_decl(), &i).map_err(db_error).map(|e| e.id()));
        }
        let app = Arc::new(App::new(clock.clone()));
        app.sleep_ms.store(40, Ordering::SeqCst);
        let workers = Workers::start(db.split(), jobs.clone(), reg, app.clone(), WorkerConfig::new(8, 1).ok().unwrap());
        let mut waited = 0;
        loop {
            clock.advance(10000);
            thread::sleep(Duration::from_millis(2));
            waited += 2;
            let finished = match jobs.all(&db) {
                Ok(all) => all.len() as u64 == n && all.iter().all(|j| j.state >= 2),
                Err(_) => false,
            };
            if finished || waited > 60000 {
                break;
            }
        }
        let _ = workers.shutdown();
        let all = jobs.all(&db).unwrap_or_default();
        let lost = log.events().iter().filter(|e| matches!(e, JobEvent::LeaseLost { .. })).count();
        c.check(all.len() as u64 == n && all.iter().all(|j| j.state >= 2 && j.attempts <= 5), "expiry: every job ends done or dead, within 5 attempts");
        c.check(app.overlap_bad.load(Ordering::SeqCst) == 0, "expiry: never two holders of a valid lease");
        c.check(app.overlap_ok.load(Ordering::SeqCst) > 0 && lost > 0, "expiry: takeovers after expiry did happen, and late decisions were refused");
        println!("  lease expiry run: {} takeovers after expiry, {} late decisions refused", app.overlap_ok.load(Ordering::SeqCst), lost);
        db.shutdown();
    }

    // ---- graceful shutdown: running handlers finish and are stored
    {
        let mut db = open(fresh("shutdown"));
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        for i in 0..40u64 {
            let j = jobs.clone();
            let _ = db.transaction(move |tx| j.enqueue(tx, &tracked_decl(), &i).map_err(db_error).map(|e| e.id()));
        }
        let app = Arc::new(App::new(clock.clone()));
        app.sleep_ms.store(20, Ordering::SeqCst);
        let workers = Workers::start(db.split(), jobs.clone(), reg, app.clone(), WorkerConfig::new(4, 1).ok().unwrap());
        while workers.ran() < 4 {
            thread::sleep(Duration::from_millis(2));
        }
        let ran = workers.shutdown();
        let all = jobs.all(&db).unwrap_or_default();
        let done = all.iter().filter(|j| j.state == 2).count() as u64;
        let claimed = all.iter().filter(|j| j.state == 1).count();
        c.check(claimed == 0 && done == ran && ran < 40 && census_ok(&jobs, &db, 40), "shutdown: no claim left behind");
        db.shutdown();
    }

    // ---- the schedule: each tick once, across two schedulers
    {
        let mut db = open(fresh("schedule"));
        let clock = ManualClock::at(t0);
        let every = Schedule::every(60000).ok().unwrap();
        let nightly = Schedule::cron(Cron::new(Field::at(0), Field::at(2), Field::any(), Field::any(), Field::any()).ok().unwrap());
        let reg = registry()
            .schedule(ScheduleEntry::new("minutely", &send_decl(), &1u64, every).ok().unwrap())
            .schedule(ScheduleEntry::new("nightly", &send_decl(), &2u64, nightly).ok().unwrap());
        let jobs = jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        let mut a = Scheduler::new(&reg, t0);
        let mut b = Scheduler::new(&reg, t0);
        let mut fired = 0u64;
        let mut dup = 0u64;
        let mut last_tick = 0u64;
        let mut monotone = true;
        for step in 0..600u64 {
            let now = t0 + step * 20000;
            for r in a.poll(&mut db, &jobs, now).into_iter().chain(b.poll(&mut db, &jobs, now).into_iter()) {
                match r {
                    Ok(JobEvent::Fired { entry: "minutely", tick, duplicate, .. }) => {
                        if duplicate {
                            dup += 1;
                        } else {
                            fired += 1;
                            monotone = monotone && tick > last_tick;
                            last_tick = tick;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => monotone = false,
                }
            }
        }
        let minutes = (t0 + 599 * 20000) / 60000 - t0 / 60000;
        c.check(fired == minutes && dup == minutes && monotone, "every minute: each tick fired once by two schedulers");
        let all = jobs.all(&db).unwrap_or_default();
        let nightly_jobs = minutes_jobs(&all, &jobs, &db);
        c.check(nightly_jobs.0 == minutes as usize && nightly_jobs.1 <= 1, "jobs enqueued per tick");
        c.check(matches!(jobs.bookkeeping(&db), Ok((0, t)) if t as usize == all.len()), "one tick row per fired job");
        // Restart: a new scheduler started a minute back does not fire a tick again.
        let mut again = Scheduler::new(&reg, t0 + 599 * 20000 - 60000);
        let rs = again.poll(&mut db, &jobs, t0 + 599 * 20000);
        c.check(rs.iter().all(|r| matches!(r, Ok(JobEvent::Fired { duplicate: true, .. }))), "restart: no second firing");
        db.shutdown();
    }

    // ---- describe: the declaration as tables and JSON
    {
        let every = Schedule::every(60000).ok().unwrap();
        let reg = registry().schedule(ScheduleEntry::new("minutely", &send_decl(), &1u64, every).ok().unwrap());
        let md = describe_markdown(&reg);
        c.check(md.contains("| `send_invoice` | `u64` | 3 | exponential 1 s to 1 min | 30 s | no |"), "describe: job row");
        c.check(md.contains("| `reindex` | `u64` | 2 | fixed 1 s | 30 s | by payload |"), "describe: unique row");
        c.check(md.contains("| `minutely` | `send_invoice` | every 1 min |"), "describe: schedule row");
        let json = describe_json(&reg);
        c.check(decode(&json).is_ok(), "describe: JSON decodes");
        let text = String::from_utf8(json).unwrap_or_default();
        c.check(text.contains("\"kind\":\"send_invoice\"") && text.contains("\"every_ms\":60000") && text.contains("\"delivery\":\"at_least_once\""), "describe: JSON fields");
    }

    // ---- GAP-29: write-capable jobs (Cases 1-5)
    run_write_jobs(c, fresh, t0);
}

fn write_decl() -> JobDecl<u64> {
    JobDecl::new("write_invoice", 3, Backoff::fixed(10).ok().unwrap(), 30000, Unique::ByPayload).ok().unwrap()
}

fn tx_decl() -> JobDecl<u64> {
    JobDecl::new("tx_invoice", 3, Backoff::fixed(10).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

fn notify_decl() -> JobDecl<u64> {
    JobDecl::new("notify_only", 2, Backoff::fixed(10).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

fn auth_delegated(p: &u64) -> JobAuthority {
    JobAuthority::DelegatedUser { account: 1, principal: *p }
}

fn auth_service(_p: &u64) -> JobAuthority {
    JobAuthority::ScheduledService { account: 1, service_principal: 9 }
}

fn auth_notify(_p: &u64) -> JobAuthority {
    JobAuthority::CommittedNotification
}

fn write_invoice_handler<B: Backend>(app: &App, num: u64, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    let ms = app.sleep_ms.load(Ordering::SeqCst);
    if ms > 0 {
        thread::sleep(Duration::from_millis(ms));
    }
    if num == 77 {
        app.holders.lock().unwrap().entry(77).or_insert_with(Vec::new).push((claim.attempt(), claim.lease_until()));
        while !app.gate.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
    }
    let fail_tx = app.mode.load(Ordering::SeqCst) == 9;
    let res = cx.transaction(move |tx| {
        let def = tx.schema().entity(INVOICE).unwrap().clone();
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Int(num as i64));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
        if fail_tx {
            return Err(DbError::Rule(String::from("app.abort")));
        }
        Ok(())
    });
    app.runs.fetch_add(1, Ordering::SeqCst);
    match res {
        Ok(()) => claim.complete(),
        Err(JobError::LeaseLost) => {
            app.overlap_bad.fetch_add(1, Ordering::SeqCst);
            claim.retry()
        }
        Err(_) => claim.retry(),
    }
}

fn tx_invoice_handler<C: db_query::Connection>(num: u64, tx: &mut db_runtime::WriteTx<C>) -> Result<(), DbError> {
    let def = tx.schema().entity(INVOICE).unwrap().clone();
    let mut cs = Changeset::for_insert(&def);
    cs.put(0, Value::Int((num + 1000) as i64));
    tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
    Ok(())
}

fn notify_write_refused<B: Backend>(_app: &App, num: u64, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    let r = cx.transaction(move |tx| {
        let def = tx.schema().entity(INVOICE).unwrap().clone();
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Int(num as i64));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
        Ok(())
    });
    if r.is_err() {
        claim.complete()
    } else {
        claim.fail(FailReason::Permanent)
    }
}

fn run_write_jobs<B: Backend>(c: &mut Checks, fresh: &dyn Fn(&str) -> B, t0: u64) {
    // Case 1 & 2: atomic rollback, deduplication, register_tx, and CommittedNotification write refusal.
    {
        let mut db = open(fresh("write_basic"));
        let clock = ManualClock::at(t0);
        let reg = WriteRegistry::<App, B>::new()
            .register(&send_decl(), send_invoice)
            .register_write(&write_decl(), auth_delegated, write_invoice_handler::<B>)
            .register_tx(&tx_decl(), auth_service, tx_invoice_handler::<B::Conn>)
            .register_write(&notify_decl(), auth_notify, notify_write_refused::<B>);
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = App::new(clock.clone());

        // Atomic rollback inside write job transaction
        app.mode.store(9, Ordering::SeqCst);
        let j1 = jobs.clone();
        let e1 = db.transaction(move |tx| j1.enqueue(tx, &write_decl(), &50u64).map_err(db_error).map(|e| e.id())).ok().unwrap();
        let j2 = jobs.clone();
        let e2 = db.transaction(move |tx| j2.enqueue(tx, &write_decl(), &50u64).map_err(db_error).map(|e| (e.id(), e.deduped()))).ok().unwrap();
        c.check(e1 == e2.0 && e2.1, "write job: duplicate payload deduplicated while pending");

        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(invoices(&db) == 0, "write job: rolled back transaction leaves zero domain rows");

        // Retry succeeds on attempt 2
        app.mode.store(0, Ordering::SeqCst);
        clock.advance(20);
        let ran = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran, Ok(Some(r)) if r.attempt == 2 && matches!(r.stored, Ok(2))) && invoices(&db) == 1, "write job: retry writes domain row once");

        // register_tx writes atomically
        let j3 = jobs.clone();
        let _ = db.transaction(move |tx| j3.enqueue(tx, &tx_decl(), &5u64).map_err(db_error).map(|e| e.id())).ok().unwrap();
        let ran_tx = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran_tx, Ok(Some(r)) if matches!(r.stored, Ok(2))) && invoices(&db) == 2, "register_tx writes domain row");

        // CommittedNotification cannot write via WriteJobCx::transaction
        let j4 = jobs.clone();
        let _ = db.transaction(move |tx| j4.enqueue(tx, &notify_decl(), &99u64).map_err(db_error).map(|e| e.id())).ok().unwrap();
        let ran_n = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran_n, Ok(Some(r)) if matches!(r.stored, Ok(2))) && invoices(&db) == 2, "CommittedNotification cannot write domain rows");
        db.shutdown();
    }

    // Case 3: Expired claim interacting with late completion — stale claim cannot overwrite/double-commit!
    {
        let mut db = open(fresh("write_stale"));
        let clock = ManualClock::at(t0);
        let reg = Arc::new(
            WriteRegistry::<App, B>::new()
                .register_write(&write_decl(), auth_delegated, write_invoice_handler::<B>),
        );
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(MemoryLog::new())).ok().unwrap();
        let app = Arc::new(App::new(clock.clone()));
        app.gate.store(false, Ordering::SeqCst);
        let j = jobs.clone();
        let _id = db.transaction(move |tx| j.enqueue(tx, &write_decl(), &77u64).map_err(db_error).map(|e| e.id())).ok().unwrap();

        let (mut db2, jobs2, reg2, app2) = (db.split(), jobs.clone(), reg.clone(), app.clone());
        let stalled = thread::spawn(move || reg2.work_one(&mut db2, &jobs2, &app2));
        while app.holders.lock().unwrap().get(&77).map_or(0, |v| v.len()) == 0 {
            thread::sleep(Duration::from_millis(1));
        }

        // Lease expires; worker 2 reaps, runs, and writes the single domain row.
        clock.advance(30000);
        let app_takeover = Arc::new(App::new(clock.clone()));
        let second = reg.work_one(&mut db, &jobs, &app_takeover);
        app.gate.store(true, Ordering::SeqCst);
        let first = stalled.join().unwrap();
        c.check(matches!(&second, Ok(Some(r)) if r.attempt == 2 && matches!(r.stored, Ok(2))), "stale write: takeover completes");
        c.check(matches!(&first, Ok(Some(r)) if matches!(r.stored, Err(JobError::LeaseLost))), "stale write: late settle refused with LeaseLost");
        c.check(app.overlap_bad.load(Ordering::SeqCst) == 1 && invoices(&db) == 1, "stale write: stale claim refused in cx.transaction, zero double-commit");
        db.shutdown();
    }

    // Case 5: Worker shutdown while write jobs are claimed, then restart recovers remaining jobs without loss.
    {
        let mut db = open(fresh("write_shutdown"));
        let clock = ManualClock::at(t0);
        let reg1 = WriteRegistry::<App, B>::new()
            .register_write(&tx_decl(), auth_delegated, write_invoice_handler::<B>);
        let jobs = reg1.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let n = 20u64;
        for i in 1..=n {
            let j = jobs.clone();
            let _ = db.transaction(move |tx| j.enqueue(tx, &tx_decl(), &i).map_err(db_error).map(|e| e.id())).ok().unwrap();
        }
        let app1 = Arc::new(App::new(clock.clone()));
        app1.sleep_ms.store(15, Ordering::SeqCst);
        let workers1 = reg1.start_workers(db.split(), jobs.clone(), app1.clone(), WorkerConfig::new(4, 1).ok().unwrap());
        while workers1.ran() < 2 {
            thread::sleep(Duration::from_millis(2));
        }
        let ran1 = workers1.shutdown();
        let mid = jobs.all(&db).unwrap_or_default();
        let mid_claimed = mid.iter().filter(|j| j.state == 1).count();
        c.check(mid_claimed == 0 && ran1 < n && invoices(&db) == ran1, "write shutdown: running claims finish cleanly, none left dangling");

        // Restart new worker pool on remaining ready jobs
        let reg2 = WriteRegistry::<App, B>::new()
            .register_write(&tx_decl(), auth_delegated, write_invoice_handler::<B>);
        let app2 = Arc::new(App::new(clock.clone()));
        let workers2 = reg2.start_workers(db.split(), jobs.clone(), app2, WorkerConfig::new(4, 1).ok().unwrap());
        let mut waited = 0;
        while jobs.all(&db).unwrap_or_default().iter().filter(|j| j.state == 2).count() < n as usize && waited < 30000 {
            thread::sleep(Duration::from_millis(5));
            waited += 5;
        }
        let ran2 = workers2.shutdown();
        c.check(ran1 + ran2 == n && invoices(&db) == n && census_ok(&jobs, &db, n as usize), "write restart: all durable write jobs completed, zero lost");
        db.shutdown();
    }
}

/// Marks a crashed holder again (the next attempt was claimed and its worker died too).
fn crash_holding_again<B: Backend>(db: &mut Db<B>, id: i64, now: u64) {
    // A reap first (as the next claim transaction would), then the crash.
    let job_entity = db.schema().find(JOB).unwrap();
    let r = db.transaction(move |tx| {
        let row = tx.get(job_entity, id)?.unwrap();
        let mut cs = Changeset::for_update(&row);
        let attempts = row.int(3);
        cs.put(2, Value::Text(String::from("claimed")));
        cs.put(3, Value::Int(attempts + 1));
        cs.put(6, Value::Int((now + 30000) as i64));
        let v = cs.validate().map_err(DbError::Invalid)?;
        tx.update(&v)
    });
    if r.is_err() {
        panic!("crash_holding_again");
    }
}

/// (jobs of the minutely entry, jobs of the nightly entry), by payload.
fn minutes_jobs<B: Backend>(all: &[StoredJob], _jobs: &Jobs, db: &Db<B>) -> (usize, usize) {
    let job_entity = db.schema().find(JOB).unwrap();
    let rows = db
        .read(move |tx| {
            tx.select(&Select { entity: job_entity, filter: Filter::Cmp { col: Col::Field(1), op: CmpOp::Eq, value: Value::Blob(vec![0, 0, 0, 0, 0, 0, 0, 1]) }, order: Vec::new(), limit: None, offset: 0 })
        })
        .unwrap_or_default();
    (rows.len(), all.len() - rows.len())
}
