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
use db_query::{Backend, Col, DbError, Dir, Filter, MigratePolicy, Select};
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

/// `register_tx`: the body only; the registry completes in the same transaction. Payload 13
/// fails the body.
fn atomic_body<C: db_query::Connection>(p: u64, tx: &mut db_runtime::WriteTx<C>) -> Result<(), DbError> {
    insert_mark(tx, p, 0)?;
    if p == 13 {
        return Err(DbError::Rule(String::from("app.refused")));
    }
    Ok(())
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
