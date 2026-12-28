//! The registry of handlers, one step of work, the scheduler, and the worker threads.

use crate::clock::Clock;
use crate::describe::{json_of, markdown_of};
use crate::log::{JobEvent, JobLog};
use crate::outbox::{Delivery, Key, OutboxDecl, Parcel, ParcelId};
use crate::store::{db_error, from_db, Jobs, KindInfo};
use cascabel_jobs::{after_failure, AfterFailure, Backoff, Claim, Cursor, Dispatch, FailReason, Failure, Job, JobDecl, JobError, Payload, ScheduleEntry, Settled};
use db_query::{Backend, Connection, DbError};
use db_runtime::{Db, DbReader, TxError, TxFailure, WriteTx};
use db_schema::Schema;
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The authority under which a write-capable job executes, distinguishing the three modes
/// from `cascabel_scoped_jobs`: committed notification, delegated user, and scheduled service.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobAuthority {
    /// Notification of an already-committed event: domain writes through `WriteJobCx` are refused.
    CommittedNotification,
    /// Delegated user action: handler must re-check current user membership/policy before writing.
    DelegatedUser { account: u64, principal: u64 },
    /// Scheduled/service action: runs under the account's configured service principal.
    ScheduledService { account: u64, service_principal: u64 },
}

/// Error returned by `WriteJobCx::transaction_with`.
pub enum WriteJobError<E> {
    Job(JobError),
    App(E),
}

enum TxWrapError<E> {
    Db(DbError),
    App(E),
}

impl<E> From<DbError> for TxWrapError<E> {
    fn from(e: DbError) -> TxWrapError<E> {
        TxWrapError::Db(e)
    }
}

impl<E: TxError> TxError for TxWrapError<E> {
    fn database(&self) -> Option<&DbError> {
        match self {
            TxWrapError::Db(e) => Some(e),
            TxWrapError::App(e) => e.database(),
        }
    }
}

/// Restricted write context handed ONLY to write-capable job handlers (`register_write` /
/// `register_tx` / `deliver_write`). Provides lease-verified write transactions and `JobAuthority`.
///
/// The worker makes one per job, on a handle split from its own (same pool, same writer), and
/// lends it as `&mut WriteJobCx<B>` for the call: the borrow cannot be kept in the app state or
/// moved to another thread (`jobs/broken/write_job_stashes_cx.rs`, `write_job_spawns_cx.rs`).
/// `complete_in` commits the job's writes, its completion and (for an outbox kind) the parcel's
/// `delivered` in one transaction.
pub struct WriteJobCx<B: Backend> {
    db: Db<B>,
    jobs: Jobs,
    job_id: i64,
    attempt: u32,
    authority: JobAuthority,
    kind: &'static str,
    // The job as claimed, and its kind's backoff: `complete_in` grants the twin claim from them.
    leased: Job,
    backoff: Backoff,
    // For an outbox kind (`deliver_write`), the parcel being delivered.
    parcel: Option<i64>,
    // What `complete_in` stored (the job's new state), so the worker does not settle again.
    settled: Option<u8>,
}

impl<B: Backend> WriteJobCx<B> {
    /// The authority declared for this job invocation.
    pub fn authority(&self) -> JobAuthority {
        self.authority
    }

    /// The claimed job's row id.
    pub fn job_id(&self) -> i64 {
        self.job_id
    }

    /// The current attempt (starting from 1).
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// A read-only handle on the database pool.
    pub fn reader(&self) -> DbReader<B> {
        self.db.reader()
    }

    /// Verifies inside an existing `WriteTx` that this job's lease is still held and unexpired.
    pub fn verify_lease<C: Connection>(&self, tx: &mut WriteTx<C>) -> Result<(), JobError> {
        if matches!(self.authority, JobAuthority::CommittedNotification) {
            return Err(JobError::StoreFailed);
        }
        self.jobs.ensure_lease(tx, self.job_id, self.attempt)
    }

    /// Exclusive write handle, refused for `CommittedNotification`.
    pub fn db_mut(&mut self) -> Result<&mut Db<B>, JobError> {
        if matches!(self.authority, JobAuthority::CommittedNotification) {
            return Err(JobError::StoreFailed);
        }
        Ok(&mut self.db)
    }

    /// Runs `work` in a write transaction after verifying inside that same transaction that this
    /// job's claim is still active and its lease has not expired (`LeaseLost` rolls back).
    /// Refused for `CommittedNotification`.
    pub fn transaction<R, F>(&mut self, work: F) -> Result<R, JobError>
    where
        R: Send + 'static,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        if matches!(self.authority, JobAuthority::CommittedNotification) {
            return Err(JobError::StoreFailed);
        }
        let jobs = self.jobs.clone();
        let id = self.job_id;
        let attempt = self.attempt;
        self.db
            .transaction(move |tx| {
                jobs.ensure_lease(tx, id, attempt).map_err(db_error)?;
                work(tx)
            })
            .map_err(from_db)
    }

    /// For an outbox kind (`deliver_write`), the parcel being delivered.
    pub fn parcel(&self) -> Option<i64> {
        self.parcel
    }

    /// Runs `work` and completes the job in **one** write transaction, after verifying inside
    /// it that this job's lease is still held and unexpired: the job's rows, the job row's
    /// `done` state (and, for an outbox kind, the parcel's `delivered`) commit together or not
    /// at all. `Ok((settled, r))`: committed; the handler returns `settled`. `Err((claim, e))`:
    /// nothing was written (the work failed, the transaction could not commit, or the lease
    /// was lost: `JobError::LeaseLost`), and the handler gets its claim back unused and decides
    /// (`retry`, `fail`, ..). Two exceptions: if the database session is lost during the
    /// commit (`StoreFailed`), or the pool closes before it answers (`Closed`), the commit may have
    /// taken effect; the job is then done and the handler's decision is refused. "Nothing was written" needs
    /// store rules that leave `begin`, `commit` and `rollback` to the pool.
    /// It also depends on what a failed commit means in the backend, on `Busy` only when
    /// nothing was committed, and on `Connection::is_broken`, without which a session lost during the
    /// commit goes unnoticed (`TxFailure` in `db/runtime`). Refused, with the claim handed back and nothing run, for a claim
    /// that is not this job's, for a second call after a completion, and for
    /// `CommittedNotification` (all `StoreFailed`).
    ///
    /// `work` may run more than once (on `Busy`), so it must be re-runnable.
    pub fn complete_in<R, F>(&mut self, claim: Claim, work: F) -> Result<(Settled, R), (Claim, JobError)>
    where
        R: Send + 'static,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        match self.complete_in_with(claim, work) {
            Ok(done) => Ok(done),
            Err((claim, WriteJobError::Job(e))) => Err((claim, e)),
            Err((claim, WriteJobError::App(e))) => Err((claim, from_db(e))),
        }
    }

    /// `complete_in` for work that fails with the app's own error `E` (a `TxError`).
    pub fn complete_in_with<R, E, F>(&mut self, claim: Claim, work: F) -> Result<(Settled, R), (Claim, WriteJobError<E>)>
    where
        R: Send + 'static,
        E: TxError,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, E> + Send + 'static,
    {
        self.complete_reported(claim, work).map_err(|(claim, why)| {
            (claim, match why {
                NotCompleted::Refused(e) => WriteJobError::Job(e),
                NotCompleted::Tx(f) => match f.error {
                    TxWrapError::Db(e) => WriteJobError::Job(from_db(e)),
                    TxWrapError::App(e) => WriteJobError::App(e),
                },
            })
        })
    }

    /// `complete_in_with`, with the transaction's failure in full.
    fn complete_reported<R, E, F>(&mut self, claim: Claim, work: F) -> Result<(Settled, R), (Claim, NotCompleted<E>)>
    where
        R: Send + 'static,
        E: TxError,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, E> + Send + 'static,
    {
        if matches!(self.authority, JobAuthority::CommittedNotification) {
            return Err((claim, NotCompleted::Refused(JobError::StoreFailed)));
        }
        if claim.id() != self.job_id || claim.attempt() != self.attempt || self.settled.is_some() {
            return Err((claim, NotCompleted::Refused(JobError::StoreFailed)));
        }
        let now = match self.jobs.now() {
            Ok(n) => n,
            Err(e) => return Err((claim, NotCompleted::Refused(e))),
        };
        // The decision to store: a twin of the handler's claim, granted under the same token,
        // completed. The handler's own claim is completed only after the commit, so on
        // failure it gets it back unused.
        let decision = match Claim::granted(self.job_id, &self.leased, self.backoff) {
            Some(twin) => twin.complete(),
            None => return Err((claim, NotCompleted::Refused(JobError::LeaseLost))),
        };
        let jobs = self.jobs.clone();
        let (id, attempt, parcel) = (self.job_id, self.attempt, self.parcel);
        let res: Result<(R, u8), TxFailure<TxWrapError<E>>> = self.db.transaction_reported(move |tx| {
            jobs.ensure_lease(tx, id, attempt).map_err(db_error)?;
            let r = work(tx).map_err(TxWrapError::App)?;
            match jobs.settle_in(tx, &decision, parcel, now)? {
                Some(state) => Ok((r, state)),
                None => Err(TxWrapError::Db(db_error(JobError::LeaseLost))),
            }
        });
        match res {
            Ok((r, state)) => {
                let settled = claim.complete();
                let _ = self.jobs.settled(self.kind, &settled, Some(state));
                self.settled = Some(state);
                Ok((settled, r))
            }
            Err(failure) => Err((claim, NotCompleted::Tx(failure))),
        }
    }

    /// As `transaction`, supporting the caller's own `TxError`.
    pub fn transaction_with<R, E, F>(&mut self, work: F) -> Result<R, WriteJobError<E>>
    where
        R: Send + 'static,
        E: TxError,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, E> + Send + 'static,
    {
        if matches!(self.authority, JobAuthority::CommittedNotification) {
            return Err(WriteJobError::Job(JobError::StoreFailed));
        }
        let jobs = self.jobs.clone();
        let id = self.job_id;
        let attempt = self.attempt;
        let res: Result<R, TxWrapError<E>> = self.db.transaction_with(move |tx| {
            jobs.ensure_lease(tx, id, attempt).map_err(db_error)?;
            work(tx).map_err(TxWrapError::App)
        });
        match res {
            Ok(v) => Ok(v),
            Err(TxWrapError::Db(e)) => Err(WriteJobError::Job(from_db(e))),
            Err(TxWrapError::App(e)) => Err(WriteJobError::App(e)),
        }
    }
}

/// Why `complete_reported` did not complete the job.
enum NotCompleted<E> {
    /// Before any transaction.
    Refused(JobError),
    Tx(TxFailure<TxWrapError<E>>),
}

/// What a failed `register_tx` transaction means for its job (`cascabel_jobs::after_failure`).
fn judge(why: &NotCompleted<DbError>) -> AfterFailure {
    let (error, commit_tried, session_lost) = match why {
        NotCompleted::Refused(JobError::StoreBusy) | NotCompleted::Refused(JobError::LeaseLost) => return AfterFailure::Retry,
        NotCompleted::Refused(_) => return AfterFailure::Fail,
        NotCompleted::Tx(f) => match &f.error {
            TxWrapError::Db(e) | TxWrapError::App(e) => (e, f.commit_tried, f.session_lost),
        },
    };
    // The jobs API's own errors come through a transaction as their codes (`db_error`).
    let is = |e: JobError| matches!(error, DbError::Rule(code) if code.as_str() == e.code());
    after_failure(&Failure {
        contended: matches!(error, DbError::Busy) || is(JobError::StoreBusy) || is(JobError::LeaseLost),
        store_error: matches!(error, DbError::Io(_) | DbError::Timeout) || is(JobError::StoreFailed),
        commit_tried,
        session_lost,
    })
}

/// What a writing handler's run already did about its job.
#[derive(Clone, Copy)]
enum Done {
    /// Nothing: the worker stores the decision.
    Nothing,
    /// `complete_in` stored the completion: the job's new state.
    Stored(u8),
    /// Unknown: the session was lost during the commit. The worker stores nothing.
    Unknown,
}

impl Done {
    fn of(settled: Option<u8>) -> Done {
        match settled {
            Some(state) => Done::Stored(state),
            None => Done::Nothing,
        }
    }
}

/// How a read-only kind's handler is run: on the job's payload, or (an outbox kind) on its parcel's
/// id, key and stored body.
enum Run<S> {
    Payload(Arc<dyn Fn(&S, &[u8], Claim) -> Settled + Send + Sync>),
    Parcel(Arc<dyn Fn(&S, i64, Key, &[u8], Claim) -> Settled + Send + Sync>),
}

/// How a handler in `WriteRegistry` is run: read-only (`&S` only) or write-capable (`&mut WriteJobCx<B>`).
enum WriteRun<S, B: Backend> {
    ReadOnly(Run<S>),
    // A write-capable handler's runner makes the job's `WriteJobCx` itself (on a handle split
    // from the worker's), so the verified build sees the context's type made at `B`; it returns
    // the decision and what became of the job in `complete_in`, if anything.
    WritePayload(Arc<dyn Fn(&S, &[u8], &mut Db<B>, &Jobs, Lease, Claim) -> (Settled, Done) + Send + Sync>),
    WriteParcel(Arc<dyn Fn(&S, Key, &[u8], &mut Db<B>, &Jobs, Lease, Claim) -> (Settled, Done) + Send + Sync>),
}

struct Handler<S> {
    info: KindInfo,
    run: Run<S>,
}

struct WriteHandler<S, B: Backend> {
    info: KindInfo,
    run: WriteRun<S, B>,
}

/// The app's read-only job declaration: one handler per job kind, and the schedule. A handler
/// gets the app's state (`&S` only, so it cannot write to a `Db`), the decoded payload and the
/// linear `Claim`, and must return `Settled`.
pub struct Registry<S> {
    handlers: Vec<Handler<S>>,
    schedules: Vec<ScheduleEntry>,
    problems: Vec<JobError>,
}

fn check_open(
    problems: &[JobError],
    kinds: &[KindInfo],
    schedules: &[ScheduleEntry],
    schema: &Schema,
    clock: Arc<dyn Clock>,
    log: Arc<dyn JobLog>,
) -> Result<Jobs, Vec<JobError>> {
    let mut probs = problems.to_vec();
    for e in schedules.iter() {
        if !kinds.iter().any(|h| h.name == e.kind()) {
            probs.push(JobError::UnknownKind);
        }
    }
    match Jobs::new(schema, kinds.to_vec(), clock, log) {
        Ok(jobs) if probs.is_empty() => Ok(jobs),
        Ok(_) => Err(probs),
        Err(e) => {
            probs.push(e);
            Err(probs)
        }
    }
}

fn payload_runner<S: Send + Sync + 'static, P: Payload + Any>(
    handler: fn(&S, P, Claim) -> Settled,
) -> Run<S> {
    Run::Payload(Arc::new(move |state: &S, bytes: &[u8], claim: Claim| -> Settled {
        match P::decode(bytes) {
            Some(payload) => handler(state, payload, claim),
            None => claim.fail(FailReason::BadPayload),
        }
    }))
}

fn parcel_runner<S: Send + Sync + 'static, T: Parcel + Any>(
    sender: fn(&S, Delivery<T>, Claim) -> Settled,
) -> Run<S> {
    Run::Parcel(Arc::new(move |state: &S, parcel: i64, key: Key, bytes: &[u8], claim: Claim| -> Settled {
        match T::decode(bytes) {
            Some(item) => {
                let attempt = claim.attempt();
                sender(state, Delivery::new(parcel, key, item, attempt), claim)
            }
            None => claim.fail(FailReason::BadPayload),
        }
    }))
}

impl<S: Send + Sync + 'static> Registry<S> {
    pub fn new() -> Registry<S> {
        Registry { handlers: Vec::new(), schedules: Vec::new(), problems: Vec::new() }
    }

    /// Registers a read-only `handler` for `decl` (`&S` only; cannot write).
    pub fn handle<P: Payload + Any>(mut self, decl: &JobDecl<P>, handler: fn(&S, P, Claim) -> Settled) -> Registry<S> {
        if self.handlers.iter().any(|h| h.info.name == decl.name()) {
            self.problems.push(JobError::DuplicateName);
        }
        self.handlers.push(Handler { info: KindInfo::of(decl), run: payload_runner(handler) });
        self
    }

    /// Alias for `handle`: registers a read-only `handler` for `decl` (`&S` only; cannot write).
    pub fn register<P: Payload + Any>(self, decl: &JobDecl<P>, handler: fn(&S, P, Claim) -> Settled) -> Registry<S> {
        self.handle(decl, handler)
    }

    /// Registers a read-only `sender` for the outbox kind `decl`.
    pub fn deliver<T: Parcel + Any>(mut self, decl: &OutboxDecl<T>, sender: fn(&S, Delivery<T>, Claim) -> Settled) -> Registry<S> {
        if self.handlers.iter().any(|h| h.info.name == decl.name()) {
            self.problems.push(JobError::DuplicateName);
        }
        self.handlers.push(Handler { info: decl.info(), run: parcel_runner(sender) });
        self
    }

    /// Adds a schedule entry. Its kind must have a handler (checked by `open`).
    pub fn schedule(mut self, entry: ScheduleEntry) -> Registry<S> {
        if self.schedules.iter().any(|e| e.name() == entry.name()) {
            self.problems.push(JobError::DuplicateName);
        }
        self.schedules.push(entry);
        self
    }

    /// Promotes this registry to a `WriteRegistry<S, B>` that can register write-capable jobs
    /// alongside all existing read-only handlers and schedules.
    pub fn with_writes<B: Backend>(self) -> WriteRegistry<S, B> {
        let handlers = self
            .handlers
            .into_iter()
            .map(|h| WriteHandler { info: h.info, run: WriteRun::ReadOnly(h.run) })
            .collect();
        WriteRegistry { handlers, schedules: self.schedules, problems: self.problems }
    }

    pub(crate) fn kinds(&self) -> Vec<KindInfo> {
        self.handlers.iter().map(|h| h.info).collect()
    }

    pub(crate) fn schedules(&self) -> &[ScheduleEntry] {
        &self.schedules
    }

    /// The queue for this registry in a database with `schema`.
    pub fn open(&self, schema: &Schema, clock: Arc<dyn Clock>, log: Arc<dyn JobLog>) -> Result<Jobs, Vec<JobError>> {
        check_open(&self.problems, &self.kinds(), &self.schedules, schema, clock, log)
    }

    /// Claims one due job, runs its handler, and stores the decision. `Ok(None)` when no job
    /// is due.
    pub fn work_one<B: Backend>(&self, db: &mut Db<B>, jobs: &Jobs, state: &S) -> Result<Option<Ran>, JobError> {
        let leased = match jobs.claim_next(db)? {
            Some(l) => l,
            None => return Ok(None),
        };
        let claim = match Claim::granted(leased.id, &leased.job, leased.kind.backoff) {
            Some(c) => c,
            None => return Ok(None),
        };
        let attempt = claim.attempt();
        let mut parcel: Option<i64> = None;
        let decision = match self.handlers.iter().find(|h| h.info.name == leased.kind.name) {
            Some(h) => run_readonly(&h.run, db, jobs, state, leased.kind.name, leased.id, &leased.payload, &mut parcel, claim),
            None => claim.retry(),
        };
        let stored = jobs.settle(db, leased.kind.name, decision, parcel);
        Ok(Some(Ran { id: leased.id, kind: leased.kind.name, attempt, stored }))
    }
}

fn run_readonly<B: Backend, S>(
    run: &Run<S>,
    db: &Db<B>,
    jobs: &Jobs,
    state: &S,
    kind: &'static str,
    job_id: i64,
    payload: &[u8],
    parcel: &mut Option<i64>,
    claim: Claim,
) -> Settled {
    match run {
        Run::Payload(f) => f(state, payload, claim),
        Run::Parcel(f) => match <ParcelId as Payload>::decode(payload) {
            None => claim.fail(FailReason::BadPayload),
            Some(ParcelId(id)) => {
                *parcel = Some(id);
                match jobs.load_parcel(db, id) {
                    Err(_) => claim.retry(),
                    Ok(None) => claim.fail(FailReason::BadPayload),
                    Ok(Some(loaded)) => match loaded.state.dispatch() {
                        Dispatch::Skip => {
                            jobs.log(JobEvent::AlreadyDelivered { kind, parcel: id, job: job_id });
                            claim.complete()
                        }
                        Dispatch::Send => f(state, id, loaded.key, &loaded.body, claim),
                    },
                }
            }
        },
    }
}

/// Job registry bound to a database backend `B`, supporting both read-only handlers (`&S` only)
/// and typed write-capable handlers (`&mut WriteJobCx<B>` / `&mut WriteTx<B::Conn>`).
pub struct WriteRegistry<S, B: Backend> {
    handlers: Vec<WriteHandler<S, B>>,
    schedules: Vec<ScheduleEntry>,
    problems: Vec<JobError>,
}

impl<S: Send + Sync + 'static, B: Backend> WriteRegistry<S, B> {
    pub fn new() -> WriteRegistry<S, B> {
        WriteRegistry { handlers: Vec::new(), schedules: Vec::new(), problems: Vec::new() }
    }

    fn check_dup(&mut self, name: &'static str) {
        if self.handlers.iter().any(|h| h.info.name == name) {
            self.problems.push(JobError::DuplicateName);
        }
    }

    /// Registers a read-only `handler` for `decl` (`&S` only; cannot write).
    pub fn handle<P: Payload + Any>(mut self, decl: &JobDecl<P>, handler: fn(&S, P, Claim) -> Settled) -> WriteRegistry<S, B> {
        self.check_dup(decl.name());
        self.handlers.push(WriteHandler { info: KindInfo::of(decl), run: WriteRun::ReadOnly(payload_runner(handler)) });
        self
    }

    /// Alias for `handle`: registers a read-only `handler` for `decl` (`&S` only; cannot write).
    pub fn register<P: Payload + Any>(self, decl: &JobDecl<P>, handler: fn(&S, P, Claim) -> Settled) -> WriteRegistry<S, B> {
        self.handle(decl, handler)
    }

    /// Registers a read-only outbox `sender` (`&S` only).
    pub fn deliver<T: Parcel + Any>(mut self, decl: &OutboxDecl<T>, sender: fn(&S, Delivery<T>, Claim) -> Settled) -> WriteRegistry<S, B> {
        self.check_dup(decl.name());
        self.handlers.push(WriteHandler { info: decl.info(), run: WriteRun::ReadOnly(parcel_runner(sender)) });
        self
    }

    /// Registers a write-capable handler receiving `&mut WriteJobCx<B>` with explicit `JobAuthority`.
    pub fn register_write<P: Payload + Any>(
        mut self,
        decl: &JobDecl<P>,
        authority: fn(&P) -> JobAuthority,
        handler: fn(&S, P, &mut WriteJobCx<B>, Claim) -> Settled,
    ) -> WriteRegistry<S, B> {
        self.check_dup(decl.name());
        let mut info = KindInfo::of(decl);
        info.writes = true;
        let run = WriteRun::WritePayload(Arc::new(
            move |state: &S, bytes: &[u8], db: &mut Db<B>, jobs: &Jobs, lease: Lease, claim: Claim| -> (Settled, Done) {
                match P::decode(bytes) {
                    Some(payload) => {
                        let mut cx = WriteJobCx {
                            db: db.split(),
                            jobs: jobs.clone(),
                            job_id: lease.job_id,
                            attempt: lease.attempt,
                            authority: authority(&payload),
                            kind: lease.kind,
                            leased: lease.job,
                            backoff: lease.backoff,
                            parcel: lease.parcel,
                            settled: None,
                        };
                        let decision = handler(state, payload, &mut cx, claim);
                        (decision, Done::of(cx.settled))
                    }
                    None => (claim.fail(FailReason::BadPayload), Done::Nothing),
                }
            },
        ));
        self.handlers.push(WriteHandler { info, run });
        self
    }

    /// Registers a write-capable handler whose body runs inside one lease-verified `WriteTx`,
    /// the same transaction that completes the job (`WriteJobCx::complete_in`): `Ok(())`
    /// commits the rows and the job's `done` together. After a failure the first of these that
    /// fits decides (`cascabel_jobs::after_failure`):
    /// - The backend reports the session as lost during the commit, or the pool closed before it answered: whether
    ///   the commit took effect is unknown, so there is no decision. The job is done if it did.
    /// - The error is `DbError::Busy`, or the lease was lost: retry.
    /// - The session was lost before the commit, or none could be opened, and the error is
    ///   `DbError::Io`, `DbError::Timeout` or the jobs API's store failure: retry. The body's own
    ///   `Io` or `Timeout` cannot be told from that of the lost session.
    /// - Anything else, an `Io` on a session that still works included: dead.
    ///
    /// A second transaction stores the decision, only while the job is still claimed under this
    /// run's attempt: a stored retry is ready again after its backoff if an attempt is left, and
    /// dead if not. If none is stored (no decision, a failed second transaction, for example because the
    /// server is still down, or another worker has found the lease expired), the lease decides: `Job::reap` makes the job ready at once if an
    /// attempt is left, and dead if not.
    ///
    /// The codes of the jobs API count as its errors, also when the body returns them:
    /// `Rule("jobs.store_busy")` and `Rule("jobs.lease_lost")` in the second case,
    /// `Rule("jobs.store_failed")` in the third. `CommittedNotification` is refused.
    pub fn register_tx<P: Payload + Any + Clone + Send + Sync + 'static>(
        mut self,
        decl: &JobDecl<P>,
        authority: fn(&P) -> JobAuthority,
        handler: fn(P, &mut WriteTx<B::Conn>) -> Result<(), DbError>,
    ) -> WriteRegistry<S, B> {
        self.check_dup(decl.name());
        let mut info = KindInfo::of(decl);
        info.writes = true;
        let run = WriteRun::WritePayload(Arc::new(
            move |_state: &S, bytes: &[u8], db: &mut Db<B>, jobs: &Jobs, lease: Lease, claim: Claim| -> (Settled, Done) {
                match P::decode(bytes) {
                    Some(payload) => {
                        let mut cx = WriteJobCx {
                            db: db.split(),
                            jobs: jobs.clone(),
                            job_id: lease.job_id,
                            attempt: lease.attempt,
                            authority: authority(&payload),
                            kind: lease.kind,
                            leased: lease.job,
                            backoff: lease.backoff,
                            parcel: lease.parcel,
                            settled: None,
                        };
                        match cx.complete_reported(claim, move |tx| handler(payload.clone(), tx)) {
                            Ok((settled, ())) => (settled, Done::of(cx.settled)),
                            Err((claim, why)) => match judge(&why) {
                                AfterFailure::Retry => (claim.retry(), Done::Nothing),
                                AfterFailure::Fail => (claim.fail(FailReason::Permanent), Done::Nothing),
                                // The claim must end in a decision; `Unknown` keeps it from being stored.
                                AfterFailure::Leave => (claim.retry(), Done::Unknown),
                            },
                        }
                    }
                    None => (claim.fail(FailReason::BadPayload), Done::Nothing),
                }
            },
        ));
        self.handlers.push(WriteHandler { info, run });
        self
    }

    /// Registers a write-capable outbox sender receiving `&mut WriteJobCx<B>` and `JobAuthority`.
    pub fn deliver_write<T: Parcel + Any>(
        mut self,
        decl: &OutboxDecl<T>,
        authority: fn(&T) -> JobAuthority,
        sender: fn(&S, Delivery<T>, &mut WriteJobCx<B>, Claim) -> Settled,
    ) -> WriteRegistry<S, B> {
        self.check_dup(decl.name());
        let mut info = decl.info();
        info.writes = true;
        let run = WriteRun::WriteParcel(Arc::new(
            move |state: &S, key: Key, bytes: &[u8], db: &mut Db<B>, jobs: &Jobs, lease: Lease, claim: Claim| -> (Settled, Done) {
                match (T::decode(bytes), lease.parcel) {
                    (Some(item), Some(parcel)) => {
                        let mut cx = WriteJobCx {
                            db: db.split(),
                            jobs: jobs.clone(),
                            job_id: lease.job_id,
                            attempt: lease.attempt,
                            authority: authority(&item),
                            kind: lease.kind,
                            leased: lease.job,
                            backoff: lease.backoff,
                            parcel: lease.parcel,
                            settled: None,
                        };
                        let decision = sender(state, Delivery::new(parcel, key, item, lease.attempt), &mut cx, claim);
                        (decision, Done::of(cx.settled))
                    }
                    _ => (claim.fail(FailReason::BadPayload), Done::Nothing),
                }
            },
        ));
        self.handlers.push(WriteHandler { info, run });
        self
    }

    pub fn schedule(mut self, entry: ScheduleEntry) -> WriteRegistry<S, B> {
        if self.schedules.iter().any(|e| e.name() == entry.name()) {
            self.problems.push(JobError::DuplicateName);
        }
        self.schedules.push(entry);
        self
    }

    pub fn kinds(&self) -> Vec<KindInfo> {
        self.handlers.iter().map(|h| h.info).collect()
    }

    pub fn schedules(&self) -> &[ScheduleEntry] {
        &self.schedules
    }

    pub fn open(&self, schema: &Schema, clock: Arc<dyn Clock>, log: Arc<dyn JobLog>) -> Result<Jobs, Vec<JobError>> {
        check_open(&self.problems, &self.kinds(), &self.schedules, schema, clock, log)
    }

    pub fn describe_markdown(&self) -> String {
        markdown_of(&self.kinds(), &self.schedules)
    }

    pub fn describe_json(&self) -> Vec<u8> {
        json_of(&self.kinds(), &self.schedules)
    }

    /// Claims one due job, runs its handler (read-only or write-capable), and stores the decision.
    pub fn work_one(&self, db: &mut Db<B>, jobs: &Jobs, state: &S) -> Result<Option<Ran>, JobError> {
        let leased = match jobs.claim_next(db)? {
            Some(l) => l,
            None => return Ok(None),
        };
        let claim = match Claim::granted(leased.id, &leased.job, leased.kind.backoff) {
            Some(c) => c,
            None => return Ok(None),
        };
        let attempt = claim.attempt();
        let mut parcel: Option<i64> = None;
        // What a writing handler's `complete_in` already did.
        let mut done = Done::Nothing;
        let decision = match self.handlers.iter().find(|h| h.info.name == leased.kind.name) {
            Some(h) => match &h.run {
                WriteRun::ReadOnly(r) => run_readonly(r, db, jobs, state, leased.kind.name, leased.id, &leased.payload, &mut parcel, claim),
                WriteRun::WritePayload(f) => {
                    let (decision, stored) = f(state, &leased.payload, db, jobs, Lease::of(&leased, attempt, None), claim);
                    done = stored;
                    decision
                }
                WriteRun::WriteParcel(f) => match <ParcelId as Payload>::decode(&leased.payload) {
                    None => claim.fail(FailReason::BadPayload),
                    Some(ParcelId(id)) => {
                        parcel = Some(id);
                        match jobs.load_parcel(db, id) {
                            Err(_) => claim.retry(),
                            Ok(None) => claim.fail(FailReason::BadPayload),
                            Ok(Some(loaded)) => match loaded.state.dispatch() {
                                Dispatch::Skip => {
                                    jobs.log(JobEvent::AlreadyDelivered { kind: leased.kind.name, parcel: id, job: leased.id });
                                    claim.complete()
                                }
                                Dispatch::Send => {
                                    let (decision, stored) = f(state, loaded.key, &loaded.body, db, jobs, Lease::of(&leased, attempt, Some(id)), claim);
                                    done = stored;
                                    decision
                                }
                            },
                        }
                    }
                },
            },
            None => claim.retry(),
        };
        let stored = match done {
            // `complete_in` consumed the claim, so this decision is the completion it stored.
            Done::Stored(state) if decision.id() == leased.id && decision.attempt() == attempt && decision.outcome() == 0 => Ok(state),
            // Its lease decides: see `register_tx`.
            Done::Unknown => {
                jobs.log(JobEvent::StoreError { code: JobError::StoreFailed.code() });
                Err(JobError::StoreFailed)
            }
            _ => jobs.settle(db, leased.kind.name, decision, parcel),
        };
        Ok(Some(Ran { id: leased.id, kind: leased.kind.name, attempt, stored }))
    }

    /// Starts worker threads (and a scheduler thread if scheduled) for this write-capable registry.
    pub fn start_workers(self, db: Db<B>, jobs: Jobs, state: Arc<S>, config: WorkerConfig) -> Workers {
        let schedules = self.schedules.clone();
        let registry = Arc::new(self);
        Workers::spawn(db, jobs, state, config, schedules, move |db, jobs, state| {
            registry.work_one(db, jobs, state)
        })
    }
}

/// What a write-capable job's runner needs to make its `WriteJobCx`: the claimed job, its
/// kind, and (for an outbox kind) the parcel.
#[derive(Clone, Copy)]
struct Lease {
    job_id: i64,
    attempt: u32,
    kind: &'static str,
    job: Job,
    backoff: Backoff,
    parcel: Option<i64>,
}

impl Lease {
    fn of(leased: &crate::store::Leased, attempt: u32, parcel: Option<i64>) -> Lease {
        Lease { job_id: leased.id, attempt, kind: leased.kind.name, job: leased.job, backoff: leased.kind.backoff, parcel }
    }
}

/// What one step of work did: which job, under which attempt, and what was stored (the
/// resulting state code, or `LeaseLost` and other errors).
pub struct Ran {
    pub id: i64,
    pub kind: &'static str,
    pub attempt: u32,
    pub stored: Result<u8, JobError>,
}

/// One cursor per schedule entry; fires each due tick through the store.
pub struct Scheduler {
    entries: Vec<(ScheduleEntry, Cursor)>,
}

impl Scheduler {
    /// Cursors whose first tick is the first one after `after_ms`. Workers start them a
    /// minute back, so a tick missed during a restart fires once (the store's tick row stops
    /// a second firing).
    pub fn new<S: Send + Sync + 'static>(registry: &Registry<S>, after_ms: u64) -> Scheduler {
        Scheduler::from_entries(registry.schedules(), after_ms)
    }

    pub fn from_entries(schedules: &[ScheduleEntry], after_ms: u64) -> Scheduler {
        let entries = schedules.iter().map(|e| (e.clone(), Cursor::start(&e.schedule(), after_ms))).collect();
        Scheduler { entries }
    }

    /// Polls every entry at `now` and fires the due ticks.
    pub fn poll<B: Backend>(&mut self, db: &mut Db<B>, jobs: &Jobs, now: u64) -> Vec<Result<JobEvent, JobError>> {
        let mut out = Vec::new();
        for (entry, cursor) in self.entries.iter_mut() {
            if let Some(tick) = cursor.poll(&entry.schedule(), now) {
                out.push(jobs.fire(db, entry, tick));
            }
        }
        out
    }
}

/// How many worker threads, and how often an idle worker or the scheduler looks again.
#[derive(Clone, Copy)]
pub struct WorkerConfig {
    pub threads: usize,
    pub poll_ms: u64,
}

impl WorkerConfig {
    /// 1 to 64 threads; a poll of 1 ms to one minute. Out-of-range values are refused, not
    /// clamped.
    pub fn new(threads: usize, poll_ms: u64) -> Result<WorkerConfig, JobError> {
        if threads == 0 || threads > 64 || poll_ms == 0 || poll_ms > 60000 {
            return Err(JobError::BadTimeout);
        }
        Ok(WorkerConfig { threads, poll_ms })
    }
}

/// Running worker threads (and a scheduler thread if the registry has a schedule).
/// `shutdown` stops claiming, lets every running handler finish and its decision be stored,
/// and joins the threads. Dropping `Workers` does the same.
pub struct Workers {
    stop: Arc<AtomicBool>,
    ran: Arc<AtomicU64>,
    threads: Vec<JoinHandle<()>>,
}

fn nap(stop: &AtomicBool, ms: u64) {
    let mut left = ms;
    while left > 0 && !stop.load(Ordering::SeqCst) {
        let step = if left > 5 { 5 } else { left };
        thread::sleep(Duration::from_millis(step));
        left -= step;
    }
}

impl Workers {
    pub fn start<B: Backend, S: Send + Sync + 'static>(
        db: Db<B>,
        jobs: Jobs,
        registry: Registry<S>,
        state: Arc<S>,
        config: WorkerConfig,
    ) -> Workers {
        let schedules = registry.schedules().to_vec();
        let registry = Arc::new(registry);
        Workers::spawn(db, jobs, state, config, schedules, move |db, jobs, state| {
            registry.work_one(db, jobs, state)
        })
    }

    fn spawn<B: Backend, S: Send + Sync + 'static, F>(
        mut db: Db<B>,
        jobs: Jobs,
        state: Arc<S>,
        config: WorkerConfig,
        schedules: Vec<ScheduleEntry>,
        step: F,
    ) -> Workers
    where
        F: Fn(&mut Db<B>, &Jobs, &S) -> Result<Option<Ran>, JobError> + Send + Sync + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let ran = Arc::new(AtomicU64::new(0));
        let has_schedule = !schedules.is_empty();
        let step = Arc::new(step);
        let mut threads = Vec::new();
        for _ in 0..config.threads {
            // Each thread owns a write handle on the app's pool (`split` needs `&mut`).
            let (mut db, jobs, step, state, stop, ran) =
                (db.split(), jobs.clone(), step.clone(), state.clone(), stop.clone(), ran.clone());
            threads.push(thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match step(&mut db, &jobs, &state) {
                        Ok(Some(_)) => {
                            ran.fetch_add(1, Ordering::SeqCst);
                        }
                        Ok(None) => nap(&stop, config.poll_ms),
                        Err(e) => {
                            jobs.log(JobEvent::StoreError { code: e.code() });
                            nap(&stop, config.poll_ms);
                        }
                    }
                }
            }));
        }
        if has_schedule {
            let (mut db, jobs, stop) = (db.split(), jobs.clone(), stop.clone());
            threads.push(thread::spawn(move || {
                let start = jobs.now().unwrap_or(0);
                let mut scheduler = Scheduler::from_entries(&schedules, start - if start > 60000 { 60000 } else { start });
                while !stop.load(Ordering::SeqCst) {
                    if let Ok(now) = jobs.now() {
                        for r in scheduler.poll(&mut db, &jobs, now) {
                            if let Err(e) = r {
                                jobs.log(JobEvent::StoreError { code: e.code() });
                            }
                        }
                    }
                    nap(&stop, config.poll_ms);
                }
            }));
        }
        Workers { stop, ran, threads }
    }

    /// How many jobs the workers have run so far.
    pub fn ran(&self) -> u64 {
        self.ran.load(Ordering::SeqCst)
    }

    /// Stops and joins every thread; a running handler finishes and its decision is stored.
    pub fn shutdown(mut self) -> u64 {
        self.stop_and_join();
        self.ran()
    }

    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for t in std::mem::take(&mut self.threads) {
            let _ = t.join();
        }
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}
