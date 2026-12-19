//! Job rows in the app's database. Every operation is one transaction, and every change to a
//! job's state is computed by `cascabel_jobs::Job` (`claim`, `reap`, `settle`); this file
//! only reads a row into a `Job`, writes a `Job` back into the same row, and never deletes a
//! job row.

use crate::clock::Clock;
use crate::log::{JobEvent, JobLog};
use crate::tables::{
    Tables, ATTEMPTS, ENQUEUED_AT, KIND, LAST_CODE, LEASE_UNTIL, MAX, PAYLOAD, RUN_AT, STATE, STATE_NAMES, T_ENTRY, T_JOB,
    T_TICK, U_JOB, U_KEY, U_KIND,
};
use cascabel_jobs::{later, Backoff, Job, JobDecl, JobError, Payload, ScheduleEntry, Settled, State, MAX_PAYLOAD_BYTES, MAX_TIME_MS};
use db_query::{Backend, Col, Connection, DbError, Dir, Filter, Select};
use db_runtime::{Db, WriteTx};
use db_schema::{hex_text, Changeset, CmpOp, Row, Schema, Value};
use std::any::{Any, TypeId};
use std::sync::Arc;

/// What the registry knows about a kind, copied from its `JobDecl`.
#[derive(Clone, Copy)]
pub(crate) struct KindInfo {
    pub name: &'static str,
    pub payload: TypeId,
    pub payload_name: &'static str,
    pub max_attempts: u32,
    pub timeout: u64,
    pub backoff: Backoff,
    pub unique: bool,
    /// An outbox kind (`OutboxDecl`): its payload is a parcel id; `payload` names the parcel type.
    pub outbox: bool,
    /// Whether this kind's handler is registered with write capability (`WriteJobCx` / `WriteTx`).
    pub writes: bool,
}

impl KindInfo {
    pub fn of<P: Payload + Any>(decl: &JobDecl<P>) -> KindInfo {
        KindInfo {
            name: decl.name(),
            payload: TypeId::of::<P>(),
            payload_name: std::any::type_name::<P>(),
            max_attempts: decl.max_attempts(),
            timeout: decl.timeout(),
            backoff: decl.backoff(),
            unique: matches!(decl.unique(), cascabel_jobs::Unique::ByPayload),
            outbox: false,
            writes: false,
        }
    }

    pub(crate) fn same(&self, other: &KindInfo) -> bool {
        self.name == other.name && self.payload == other.payload && self.max_attempts == other.max_attempts
            && self.timeout == other.timeout && self.unique == other.unique && self.outbox == other.outbox && self.backoff.kind() == other.backoff.kind()
            && self.backoff.base() == other.backoff.base() && self.backoff.cap() == other.backoff.cap()
    }
}

/// Proof that a job was written in the caller's transaction: only `Jobs::enqueue` and
/// `Jobs::enqueue_in` make one, and both take the `WriteTx` of that transaction. If the
/// transaction rolls back, so does the job; if it commits, the job is committed with it.
pub struct Enqueued {
    id: i64,
    deduped: bool,
}

impl Enqueued {
    /// The job's row id (for a deduplicated enqueue, the pending job's).
    pub fn id(&self) -> i64 {
        self.id
    }

    /// Whether an equal pending job of a `Unique::ByPayload` kind was found instead.
    pub fn deduped(&self) -> bool {
        self.deduped
    }
}

/// A job row as read back, for inspection and tests.
#[derive(Clone)]
pub struct StoredJob {
    pub id: i64,
    pub kind: String,
    pub state: u8,
    pub attempts: u32,
    pub max_attempts: u32,
    pub run_at: u64,
    pub lease_until: u64,
    pub last_code: String,
}

/// A claimed job, before its `Claim` is made (it is made after the claim commits).
pub(crate) struct Leased {
    pub id: i64,
    pub kind: KindInfo,
    pub payload: Vec<u8>,
    pub job: Job,
}

struct Shared {
    tables: Tables,
    kinds: Vec<KindInfo>,
    clock: Arc<dyn Clock>,
    log: Arc<dyn JobLog>,
    /// The outbox entity, found when some registered kind is an outbox kind.
    outbox: Option<usize>,
}

/// The app's job queue: where the tables are, the registered kinds, the clock and the log.
/// Cheap to clone.
#[derive(Clone)]
pub struct Jobs {
    shared: Arc<Shared>,
}

/// A `JobError` as a `DbError`, for `?` inside `Db::transaction`: it rolls the transaction
/// back and carries the stable code (`DbError::Rule("jobs.unknown_kind")`).
pub fn db_error(error: JobError) -> DbError {
    DbError::Rule(String::from(error.code()))
}

const ALL_ERRORS: [JobError; 17] = [
    JobError::BadName, JobError::BadAttempts, JobError::BadBackoff, JobError::BadTimeout, JobError::BadInterval,
    JobError::BadCron, JobError::DuplicateName, JobError::UnknownKind, JobError::KindMismatch, JobError::PayloadTooLarge,
    JobError::TablesMissing, JobError::BadRow, JobError::LeaseLost, JobError::StoreBusy, JobError::StoreFailed,
    JobError::Closed, JobError::ClockOutOfRange,
];

/// The `JobError` a store failure stands for.
pub(crate) fn from_db(error: DbError) -> JobError {
    match error {
        DbError::Busy => JobError::StoreBusy,
        DbError::Closed => JobError::Closed,
        DbError::Rule(code) => {
            for e in ALL_ERRORS.iter() {
                if e.code() == code.as_str() {
                    return *e;
                }
            }
            JobError::StoreFailed
        }
        _ => JobError::StoreFailed,
    }
}

// Typed reads of the job tables' own fields. db_schema's `Row::int`, `text` and `blob`
// `require` (a contract) that the field has that type; this Rust-dialect crate cannot prove
// that a row came from the jobs entities, so the verified build left those goals open. These
// read through `Row::get` and fall back exactly as those accessors do (0, "", empty), and
// every value read is then checked by `Job::restore`'s invariant or `Jobs::kind`.
pub(crate) fn int_at(row: &Row, field: usize) -> i64 {
    match row.get(field) {
        Some(Value::Int(v)) => *v,
        _ => 0,
    }
}

pub(crate) fn text_at(row: &Row, field: usize) -> &str {
    match row.get(field) {
        Some(Value::Text(s)) => s.as_str(),
        _ => "",
    }
}

pub(crate) fn blob_at(row: &Row, field: usize) -> &[u8] {
    match row.get(field) {
        Some(Value::Blob(b)) => b.as_slice(),
        _ => &[],
    }
}

fn state_code(row: &Row) -> Option<u8> {
    let name = text_at(row, STATE);
    let mut i: u8 = 0;
    for s in STATE_NAMES.iter() {
        if *s == name {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The row as the state machine's `Job`; `None` if it breaks the invariant.
fn restore(row: &Row) -> Option<Job> {
    let state = state_code(row)?;
    Job::restore(state, int_at(row, ATTEMPTS) as u32, int_at(row, MAX) as u32, int_at(row, RUN_AT) as u64, int_at(row, LEASE_UNTIL) as u64)
}

/// Writes `job` into its own row, with the code of what happened.
fn write<C: Connection>(tx: &mut WriteTx<C>, row: &Row, job: &Job, code: &str) -> Result<(), DbError> {
    let mut cs = Changeset::for_update(row);
    cs.put(STATE, Value::Text(String::from(STATE_NAMES[job.state_code() as usize])));
    cs.put(ATTEMPTS, Value::Int(job.attempts() as i64));
    cs.put(RUN_AT, Value::Int(job.run_at() as i64));
    cs.put(LEASE_UNTIL, Value::Int(job.lease_until() as i64));
    cs.put(LAST_CODE, Value::Text(String::from(code)));
    let valid = cs.validate().map_err(DbError::Invalid)?;
    tx.update(&valid)
}

/// A row the state machine cannot read is quarantined: written dead, never run.
fn quarantine<C: Connection>(tx: &mut WriteTx<C>, row: &Row) -> Result<(), DbError> {
    let mut cs = Changeset::for_update(row);
    cs.put(STATE, Value::Text(String::from("dead")));
    cs.put(LEASE_UNTIL, Value::Int(0));
    cs.put(LAST_CODE, Value::Text(String::from("bad_row")));
    let valid = cs.validate().map_err(DbError::Invalid)?;
    tx.update(&valid)
}

fn eq(field: usize, value: Value) -> Filter {
    Filter::Cmp { col: Col::Field(field), op: CmpOp::Eq, value }
}

fn le(field: usize, value: i64) -> Filter {
    Filter::Cmp { col: Col::Field(field), op: CmpOp::Le, value: Value::Int(value) }
}

impl Jobs {
    pub(crate) fn new(schema: &Schema, kinds: Vec<KindInfo>, clock: Arc<dyn Clock>, log: Arc<dyn JobLog>) -> Result<Jobs, JobError> {
        let tables = Tables::locate(schema)?;
        let outbox = if kinds.iter().any(|k| k.outbox) { Some(crate::outbox::locate(schema)?) } else { None };
        Ok(Jobs { shared: Arc::new(Shared { tables, kinds, clock, log, outbox }) })
    }

    pub(crate) fn kinds(&self) -> &[KindInfo] {
        &self.shared.kinds
    }

    pub(crate) fn log(&self, event: JobEvent) {
        self.shared.log.record(event);
    }

    /// The clock's time; `ClockOutOfRange` past `MAX_TIME_MS`.
    pub fn now(&self) -> Result<u64, JobError> {
        let now = self.shared.clock.now_ms();
        if now >= MAX_TIME_MS {
            return Err(JobError::ClockOutOfRange);
        }
        Ok(now)
    }

    /// The outbox entity; `TablesMissing` when no outbox kind is registered.
    pub(crate) fn outbox_table(&self) -> Result<usize, JobError> {
        match self.shared.outbox {
            Some(t) => Ok(t),
            None => Err(JobError::TablesMissing),
        }
    }

    pub(crate) fn kind(&self, name: &str) -> Result<KindInfo, JobError> {
        for k in self.shared.kinds.iter() {
            if k.name == name {
                return Ok(*k);
            }
        }
        Err(JobError::UnknownKind)
    }

    /// Enqueues a job of kind `decl` with `payload`, ready now, in the caller's transaction.
    pub fn enqueue<C: Connection, P: Payload + Any>(&self, tx: &mut WriteTx<C>, decl: &JobDecl<P>, payload: &P) -> Result<Enqueued, JobError> {
        self.enqueue_in(tx, decl, payload, 0)
    }

    /// As `enqueue`, ready `delay_ms` from now (at most `MAX_TIME_MS`).
    pub fn enqueue_in<C: Connection, P: Payload + Any>(
        &self,
        tx: &mut WriteTx<C>,
        decl: &JobDecl<P>,
        payload: &P,
        delay_ms: u64,
    ) -> Result<Enqueued, JobError> {
        let info = self.kind(decl.name())?;
        if !info.same(&KindInfo::of(decl)) {
            return Err(JobError::KindMismatch);
        }
        let mut bytes: Vec<u8> = Vec::new();
        payload.encode(&mut bytes);
        self.enqueue_bytes(tx, &info, &bytes, delay_ms)
    }

    pub(crate) fn enqueue_bytes<C: Connection>(&self, tx: &mut WriteTx<C>, info: &KindInfo, bytes: &[u8], delay_ms: u64) -> Result<Enqueued, JobError> {
        if bytes.len() > MAX_PAYLOAD_BYTES {
            return Err(JobError::PayloadTooLarge);
        }
        let now = self.now()?;
        let t = self.shared.tables;
        if info.unique {
            let key = [Value::Text(String::from(info.name)), Value::Text(hex_text(bytes))];
            if let Some(row) = tx.get_by(t.unique, 0, &key).map_err(from_db)? {
                let id = int_at(&row, U_JOB);
                self.log(JobEvent::Enqueued { kind: info.name, id, deduped: true });
                return Ok(Enqueued { id, deduped: true });
            }
        }
        let job = match Job::new(info.max_attempts, later(now, delay_ms)) {
            Some(j) => j,
            None => return Err(JobError::BadAttempts),
        };
        let def = match tx.schema().entity(t.job) {
            Some(d) => d.clone(),
            None => return Err(JobError::TablesMissing),
        };
        let mut cs = Changeset::for_insert(&def);
        cs.put(KIND, Value::Text(String::from(info.name)));
        cs.put(PAYLOAD, Value::Blob(bytes.to_vec()));
        cs.put(STATE, Value::Text(String::from(STATE_NAMES[job.state_code() as usize])));
        cs.put(ATTEMPTS, Value::Int(0));
        cs.put(MAX, Value::Int(job.max_attempts() as i64));
        cs.put(RUN_AT, Value::Int(job.run_at() as i64));
        cs.put(LEASE_UNTIL, Value::Int(0));
        cs.put(ENQUEUED_AT, Value::Int(now as i64));
        let valid = cs.validate().map_err(|_| JobError::BadRow)?;
        let id = tx.insert(&valid).map_err(from_db)?;
        if info.unique {
            let udef = match tx.schema().entity(t.unique) {
                Some(d) => d.clone(),
                None => return Err(JobError::TablesMissing),
            };
            let mut us = Changeset::for_insert(&udef);
            us.put(U_KIND, Value::Text(String::from(info.name)));
            us.put(U_KEY, Value::Text(hex_text(bytes)));
            us.put(U_JOB, Value::Int(id));
            let valid = us.validate().map_err(|_| JobError::BadRow)?;
            tx.insert(&valid).map_err(from_db)?;
        }
        self.log(JobEvent::Enqueued { kind: info.name, id, deduped: false });
        Ok(Enqueued { id, deduped: false })
    }

    /// One claim transaction: reaps up to 16 expired leases, then claims the ready job of a
    /// registered kind with the earliest `run_at` (then the lowest id).
    pub(crate) fn claim_next<B: Backend>(&self, db: &mut Db<B>) -> Result<Option<Leased>, JobError> {
        if self.shared.kinds.is_empty() {
            return Ok(None);
        }
        let now = self.now()?;
        let me = self.clone();
        let result = db.transaction(move |tx| {
            let t = me.shared.tables;
            let mut events: Vec<JobEvent> = Vec::new();
            let expired = tx.select(&Select {
                entity: t.job,
                filter: Filter::And(vec![eq(STATE, Value::Text(String::from("claimed"))), le(LEASE_UNTIL, now as i64)]),
                order: vec![(Col::Field(LEASE_UNTIL), Dir::Asc), (Col::Id, Dir::Asc)],
                limit: Some(16),
                offset: 0,
            })?;
            for row in expired.iter() {
                match restore(row) {
                    Some(job) => {
                        let reaped = job.reap(now);
                        write(tx, row, &reaped, "lease_expired")?;
                        let dead = reaped.state_code() == 3;
                        if dead {
                            tx.delete_where(t.unique, eq(U_JOB, Value::Int(row.id())))?;
                        }
                        events.push(JobEvent::Reaped { id: row.id(), attempt: job.attempts(), dead });
                    }
                    None => quarantine(tx, row)?,
                }
            }
            let names: Vec<Value> = me.shared.kinds.iter().map(|k| Value::Text(String::from(k.name))).collect();
            let ready = tx.select(&Select {
                entity: t.job,
                filter: Filter::And(vec![
                    eq(STATE, Value::Text(String::from("ready"))),
                    le(RUN_AT, now as i64),
                    Filter::In { col: Col::Field(KIND), values: names },
                ]),
                order: vec![(Col::Field(RUN_AT), Dir::Asc), (Col::Id, Dir::Asc)],
                limit: Some(1),
                offset: 0,
            })?;
            let row = match ready.into_iter().next() {
                Some(row) => row,
                None => return Ok((events, None)),
            };
            let info = match me.kind(text_at(&row, KIND)) {
                Ok(k) => k,
                Err(_) => return Ok((events, None)),
            };
            let job = match restore(&row) {
                Some(j) => j,
                None => {
                    quarantine(tx, &row)?;
                    return Ok((events, None));
                }
            };
            match job.claim(now, info.timeout) {
                Some(claimed) => {
                    write(tx, &row, &claimed, "claimed")?;
                    let payload = blob_at(&row, PAYLOAD).to_vec();
                    Ok((events, Some(Leased { id: row.id(), kind: info, payload, job: claimed })))
                }
                None => Ok((events, None)),
            }
        });
        let (events, leased) = result.map_err(from_db)?;
        for e in events {
            self.log(e);
        }
        if let Some(l) = &leased {
            self.log(JobEvent::Claimed { kind: l.kind.name, id: l.id, attempt: l.job.attempts() });
        }
        Ok(leased)
    }

    /// Verifies inside an active `WriteTx` that job `id` is still claimed under `attempt`
    /// and its lease has not expired at `now`. Returns `Err(JobError::LeaseLost)` otherwise.
    pub(crate) fn ensure_lease<C: Connection>(&self, tx: &mut WriteTx<C>, id: i64, attempt: u32) -> Result<(), JobError> {
        let now = self.now()?;
        let t = self.shared.tables;
        let row = match tx.get(t.job, id).map_err(from_db)? {
            Some(r) => r,
            None => return Err(JobError::LeaseLost),
        };
        let job = match restore(&row) {
            Some(j) => j,
            None => return Err(JobError::LeaseLost),
        };
        if job.state_code() != 1 || job.attempts() != attempt || now >= job.lease_until() {
            return Err(JobError::LeaseLost);
        }
        Ok(())
    }

    /// Stores a handler's decision. `Err(LeaseLost)` if the job is no longer held under the
    /// decision's attempt; the decision is then dropped and nothing changes. For an outbox
    /// kind, `parcel` is the job's parcel: its state is settled in the same transaction
    /// (`cascabel_jobs::Parcel::settle`), so a parcel is delivered exactly when its job's
    /// complete decision is stored.
    pub(crate) fn settle<B: Backend>(&self, db: &mut Db<B>, kind: &'static str, decision: Settled, parcel: Option<i64>) -> Result<u8, JobError> {
        let now = self.now()?;
        let me = self.clone();
        let result = db.transaction(move |tx| me.settle_in(tx, &decision, parcel, now));
        self.settled(kind, &decision, result.map_err(from_db)?)
    }

    /// The decision's effect inside `tx` (the worker's own transaction, or a writing job's
    /// `WriteJobCx::complete_in`): the job row through `Job::settle`, the parcel through
    /// `settle_parcel`, the unique row dropped once the job is done or dead. `Ok(None)` when
    /// the job is not held under the decision's attempt: nothing was written.
    pub(crate) fn settle_in<C: Connection>(&self, tx: &mut WriteTx<C>, decision: &Settled, parcel: Option<i64>, now: u64) -> Result<Option<u8>, DbError> {
        let t = self.shared.tables;
        let row = match tx.get(t.job, decision.id())? {
            Some(r) => r,
            None => return Ok(None),
        };
        let job = match restore(&row) {
            Some(j) => j,
            None => return Ok(None),
        };
        match job.settle(decision, now) {
            Some(next) => {
                write(tx, &row, &next, decision.code())?;
                if let (Some(p), Some(table)) = (parcel, self.shared.outbox) {
                    crate::outbox::settle_parcel(tx, table, p, decision, now)?;
                }
                if next.state_code() >= 2 {
                    tx.delete_where(t.unique, eq(U_JOB, Value::Int(row.id())))?;
                }
                Ok(Some(next.state_code()))
            }
            None => Ok(None),
        }
    }

    /// Logs what `settle_in` stored: `Ok(state)`, or `Err(LeaseLost)` for `None`.
    pub(crate) fn settled(&self, kind: &'static str, decision: &Settled, stored: Option<u8>) -> Result<u8, JobError> {
        match stored {
            Some(state) => {
                self.log(JobEvent::Settled { kind, id: decision.id(), attempt: decision.attempt(), code: decision.code(), state });
                Ok(state)
            }
            None => {
                self.log(JobEvent::LeaseLost { kind, id: decision.id(), attempt: decision.attempt() });
                Err(JobError::LeaseLost)
            }
        }
    }

    /// Fires `entry`'s `tick`: in one transaction, records (entry, tick) and enqueues the job.
    /// If the tick row exists (another scheduler fired it), nothing is enqueued.
    pub(crate) fn fire<B: Backend>(&self, db: &mut Db<B>, entry: &ScheduleEntry, tick: u64) -> Result<JobEvent, JobError> {
        let info = self.kind(entry.kind())?;
        let me = self.clone();
        let name = entry.name();
        let payload = entry.payload().to_vec();
        let result = db.transaction(move |tx| {
            let t = me.shared.tables;
            let key = [Value::Text(String::from(name)), Value::Int(tick as i64)];
            if let Some(row) = tx.get_by(t.tick, 0, &key)? {
                return Ok(JobEvent::Fired { entry: name, tick, id: int_at(&row, T_JOB), duplicate: true });
            }
            let enq = me.enqueue_bytes(tx, &info, &payload, 0).map_err(db_error)?;
            let def = match tx.schema().entity(t.tick) {
                Some(d) => d.clone(),
                None => return Err(db_error(JobError::TablesMissing)),
            };
            let mut cs = Changeset::for_insert(&def);
            cs.put(T_ENTRY, Value::Text(String::from(name)));
            cs.put(T_TICK, Value::Int(tick as i64));
            cs.put(T_JOB, Value::Int(enq.id));
            let valid = cs.validate().map_err(DbError::Invalid)?;
            tx.insert(&valid)?;
            Ok(JobEvent::Fired { entry: name, tick, id: enq.id, duplicate: false })
        });
        let event = result.map_err(from_db)?;
        self.log(event);
        Ok(event)
    }

    /// Every job row, in id order.
    pub fn all<B: Backend>(&self, db: &Db<B>) -> Result<Vec<StoredJob>, JobError> {
        let entity = self.shared.tables.job;
        let rows = db
            .read(move |tx| {
                tx.select(&Select { entity, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 })
            })
            .map_err(from_db)?;
        let mut out = Vec::new();
        for row in rows.iter() {
            out.push(StoredJob {
                id: row.id(),
                kind: String::from(text_at(row, KIND)),
                state: state_code(row).unwrap_or(255),
                attempts: int_at(row, ATTEMPTS) as u32,
                max_attempts: int_at(row, MAX) as u32,
                run_at: int_at(row, RUN_AT) as u64,
                lease_until: int_at(row, LEASE_UNTIL) as u64,
                last_code: String::from(text_at(row, LAST_CODE)),
            });
        }
        Ok(out)
    }

    /// How many rows the unique and tick tables hold.
    pub fn bookkeeping<B: Backend>(&self, db: &Db<B>) -> Result<(u64, u64), JobError> {
        let t = self.shared.tables;
        db.read(move |tx| Ok((tx.count(t.unique, Filter::All)?, tx.count(t.tick, Filter::All)?))).map_err(from_db)
    }
}

/// The state of a stored job by code.
pub fn state_of(code: u8) -> State {
    match code {
        0 => State::Ready,
        1 => State::Claimed,
        2 => State::Done,
        _ => State::Dead,
    }
}
