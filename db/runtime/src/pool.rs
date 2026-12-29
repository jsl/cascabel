//! The pool: one writer connection and N read-only connections, each owned by its own
//! thread (the sqlx-sqlite worker shape). A bounded FIFO queue feeds the writer; one shared
//! injector queue feeds all readers. Callers get a `Ticket` per job. A worker whose connection
//! breaks opens a new one between jobs (`Session`); it never reruns a job because of that.

use crate::queue::BoundedQueue;
use crate::retry::{backoff_ms, default_retry, RetryPolicy};
use crate::ticket::{ticket, Reply, Ticket};
use crate::tx::{run_read, run_write, ReadTx, WriteTx};
use db_query::{Backend, Connection, DbError, MigratePolicy, OpenMode, Step, StoreRule};
use db_schema::Schema;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// An error a transaction can abort with (`Db::transaction_with`): it can be made from a
/// `DbError`, and says which `DbError` it is, if it is one, so `Busy` is still retried.
pub trait TxError: From<DbError> + Send + 'static {
    fn database(&self) -> Option<&DbError>;
}

impl TxError for DbError {
    fn database(&self) -> Option<&DbError> {
        Some(self)
    }
}

/// How a write transaction failed (`Db::transaction_reported`): its error, and what is known
/// about whether it committed.
///
/// | `commit_tried` | `session_lost` | |
/// |---|---|---|
/// | false | false | Rolled back, on a session that still works. |
/// | false | true | Never committed: the session was lost, or could not be opened, before COMMIT. |
/// | true | true | **Unknown**: the session was lost during COMMIT, which may have taken effect. |
/// | true | false | COMMIT failed on a session that still works. What that means is the backend's to say: SQLite and PostgreSQL rolled back. |
///
/// Every row but the third needs store rules that leave `begin`, `commit` and `rollback` to the
/// pool. If a rule does not, this table says nothing about what was written: a rule that commits and
/// then fails, for example, leaves its rows although `commit_tried` is false.
/// `commit_tried` is true once the pool has called `commit`, except for `Busy` (below). That is also so when the backend sends no
/// COMMIT, because a failed statement had lost the transaction and `work` went on after it
/// (db/query/src/backend.rs): nothing was committed then, also if PostgreSQL's driver had to close
/// the session and the third row says unknown.
/// On PostgreSQL `session_lost` is also true when the server answered COMMIT with an error that leaves
/// the outcome open (such as SQLSTATE 40003): the driver then closes the session.
/// `session_lost` is `Connection::is_broken`, so for a backend that does not implement it it is
/// false even after a loss, and a failed COMMIT then says nothing about whether it applied.
/// `Busy` is always reported with `commit_tried` false, also when COMMIT itself returned it: a
/// backend must return it only when the transaction did not commit, as `transaction` has always
/// relied on to rerun it. If the pool closes before it answers, both are true, also for work that
/// never started. So read them as what can be excluded, not as a record of what happened.
pub struct TxFailure<E> {
    pub error: E,
    pub commit_tried: bool,
    pub session_lost: bool,
}

fn put<E>(slot: &Mutex<Option<E>>, value: Option<E>) {
    match slot.lock() {
        Ok(mut guard) => *guard = value,
        Err(poisoned) => *poisoned.into_inner() = value,
    }
}

fn take<E>(slot: &Mutex<Option<E>>) -> Option<E> {
    match slot.lock() {
        Ok(mut guard) => guard.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    }
}

/// Pool settings.
#[derive(Clone)]
pub struct PoolConfig {
    pub readers: usize,     // default: available_parallelism, at least 1
    pub queue_bound: usize, // per queue; default 256
    pub stack_bytes: usize, // worker stack; default 2 MiB (SQLite runs on it)
    pub retry: RetryPolicy, // default 8 attempts, 2 ms base, 200 ms cap
}

pub fn default_config() -> PoolConfig {
    let readers = match thread::available_parallelism() {
        Ok(n) => n.get(),
        Err(_) => 1,
    };
    PoolConfig {
        readers: if readers == 0 { 1 } else { readers },
        queue_bound: 256,
        stack_bytes: 2 * 1024 * 1024,
        retry: default_retry(),
    }
}

/// Counters and queue depths at one moment.
#[derive(Clone, Copy)]
pub struct PoolStats {
    pub reads: u64,
    pub transactions: u64,
    pub retries: u64,
    pub read_queue: usize,
    pub write_queue: usize,
}

/// A unit of work for a worker thread. It also fills its ticket. Given an error instead of a
/// connection, it answers with that error and its work never starts.
type Job<C> = Box<dyn FnOnce(Result<&mut C, DbError>, &Schema, &[StoreRule<C>]) + Send>;

struct Counters {
    reads: AtomicU64,
    transactions: AtomicU64,
    retries: AtomicU64,
}

/// What the worker threads share. It holds no JoinHandles and no Db, so workers never keep
/// the pool's handle alive.
struct Inner<C: Connection> {
    schema: Schema,
    rules: Vec<StoreRule<C>>,
    retry: RetryPolicy,
    write_queue: BoundedQueue<Job<C>>,
    read_queue: BoundedQueue<Job<C>>,
    counters: Arc<Counters>,
    live_readers: AtomicUsize,
}

/// Owned by the `Db` clones only. Dropping the last one shuts the pool down.
struct Handle<C: Connection> {
    inner: Arc<Inner<C>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl<C: Connection> Handle<C> {
    fn shutdown(&self) {
        self.inner.write_queue.close();
        self.inner.read_queue.close();
        let taken: Vec<JoinHandle<()>> = {
            let mut workers = self.workers.lock().unwrap();
            std::mem::take(&mut *workers)
        };
        let me = thread::current().id();
        for worker in taken {
            // Never join from a worker thread (the last Db can be dropped inside a job):
            // that thread is detached instead and exits after its current job.
            if worker.thread().id() == me {
                continue;
            }
            let _ = worker.join();
        }
    }
}

impl<C: Connection> Drop for Handle<C> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// A pooled database with the write capability.
///
/// `Db` is deliberately **not** `Clone`, and every method that can change a row (`transaction`,
/// `submit_transaction`, `try_submit_transaction`, `migrate`) and the one that makes another
/// write handle (`split`) take `&mut self`. A read handler gets `&S`, so the `Db` inside its
/// state is reachable only as `&Db`: it can read (`read`, `submit_read`), take a read-only
/// `DbReader` (`reader`), but neither write nor obtain an owned `Db` to write through. The only
/// constructor is `Db::open` (start-up code). See db/README.md, "The write capability".
pub struct Db<B: Backend> {
    handle: Arc<Handle<B::Conn>>,
    backend: PhantomData<fn() -> B>,
}

/// A read-only handle on a pool: `read`, `submit_read`, `try_submit_read`, `schema` and
/// `stats`. Cheap to clone (one `Arc`). It has no write method and no way back to a `Db`, so
/// it can be handed to anything that only reads (read handlers, reports, the router's object
/// guards). Made only by `Db::reader`.
pub struct DbReader<B: Backend> {
    handle: Arc<Handle<B::Conn>>,
    backend: PhantomData<fn() -> B>,
}

impl<B: Backend> Clone for DbReader<B> {
    fn clone(&self) -> DbReader<B> {
        DbReader { handle: self.handle.clone(), backend: PhantomData }
    }
}

/// Runs when a worker thread ends, normally or by unwinding. When the last consumer of a
/// queue is gone, the queue is closed and drained so the dropped jobs resolve their tickets
/// to `Closed` instead of waiting forever.
struct WorkerExit<C: Connection> {
    inner: Arc<Inner<C>>,
    writer: bool,
}

impl<C: Connection> Drop for WorkerExit<C> {
    fn drop(&mut self) {
        let queue = if self.writer {
            &self.inner.write_queue
        } else {
            if self.inner.live_readers.fetch_sub(1, Ordering::AcqRel) != 1 {
                return;
            }
            &self.inner.read_queue
        };
        queue.close();
        let orphans = queue.drain();
        drop(orphans);
    }
}

/// The wait after a failed reconnection: 10 ms, doubling to 1 s. `max_attempts` is unused: a
/// worker keeps trying for as long as jobs arrive.
const RECONNECT: RetryPolicy = RetryPolicy { max_attempts: 0, base_delay_ms: 10, max_delay_ms: 1000 };

/// A worker's connection, and what it needs to replace it. Nothing here sleeps: a worker whose
/// next attempt is not due yet answers its jobs with the last error and goes back to the queue,
/// so a lost server neither fills the queues nor holds up `shutdown` by
/// reconnecting. The reset after a job, the last one too, can add its bounded time (PostgreSQL: at most 2 s).
struct Session<B: Backend> {
    backend: Arc<B>,
    mode: OpenMode,
    /// None after a loss. The broken connection is dropped before the next one is opened, so a
    /// worker never holds two.
    conn: Option<B::Conn>,
    /// A job has left the current connection working. A loss then starts the backoff afresh.
    proven: bool,
    /// Reconnections in a row that failed, or whose connection broke in its first job.
    failures: u32,
    retry_at: Option<Instant>,
    error: DbError,
}

impl<B: Backend> Session<B> {
    fn new(backend: Arc<B>, mode: OpenMode, conn: B::Conn) -> Session<B> {
        Session { backend, mode, conn: Some(conn), proven: true, failures: 0, retry_at: None, error: DbError::Closed }
    }

    fn postpone(&mut self, error: DbError) {
        let wait = Duration::from_millis(backoff_ms(&RECONNECT, self.failures));
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Instant::now().checked_add(wait);
        self.error = error;
    }

    /// The connection for the next job, opened now if the last one broke and an attempt is due.
    /// Once the queue is closed, a failed attempt is the last: the rest of the queue drains.
    fn ready(&mut self, closing: bool) -> Result<&mut B::Conn, DbError> {
        if self.conn.is_none() {
            let early = match self.retry_at {
                Some(at) => closing || Instant::now() < at,
                None => false,
            };
            if early {
                return Err(self.error.clone());
            }
            match self.backend.connect(self.mode) {
                Ok(conn) => {
                    self.conn = Some(conn);
                    self.proven = false;
                }
                Err(error) => self.postpone(error),
            }
        }
        match &mut self.conn {
            Some(conn) => Ok(conn),
            None => Err(self.error.clone()),
        }
    }

    /// After a job: ends a transaction it left open, and drops a connection that broke. One that works is
    /// reset for the next job, which may be another user's, or dropped too if it cannot be.
    fn settle(&mut self) {
        let broken = match &mut self.conn {
            Some(conn) => {
                if conn.in_transaction() {
                    let _ = conn.rollback();
                }
                conn.is_broken()
            }
            None => return,
        };
        if broken {
            self.conn = None;
            if self.proven {
                self.failures = 0;
                self.retry_at = None;
            } else {
                self.postpone(DbError::Io(String::from("the database connection was lost; not reconnected yet")));
            }
        } else {
            self.proven = true;
            let reset = match &mut self.conn {
                Some(conn) => conn.reset_session().is_ok(),
                None => false,
            };
            if !reset {
                // The job itself went well, so the next one opens a connection at once.
                self.conn = None;
                self.failures = 0;
                self.retry_at = None;
            }
        }
    }
}

fn worker_loop<B: Backend>(mut session: Session<B>, inner: Arc<Inner<B::Conn>>, writer: bool) {
    let exit = WorkerExit { inner: inner.clone(), writer };
    loop {
        let queue = if writer { &inner.write_queue } else { &inner.read_queue };
        let job = match queue.pop() {
            Some(job) => job,
            None => break,
        };
        let closing = session.conn.is_none() && queue.is_closed();
        job(session.ready(closing), &inner.schema, &inner.rules);
        session.settle();
    }
    drop(exit);
    drop(session);
}

fn spawn_worker<B: Backend>(
    name: String,
    stack_bytes: usize,
    session: Session<B>,
    inner: Arc<Inner<B::Conn>>,
    writer: bool,
) -> Result<JoinHandle<()>, DbError> {
    let spawned = thread::Builder::new()
        .name(name)
        .stack_size(stack_bytes)
        .spawn(move || worker_loop(session, inner, writer));
    match spawned {
        Ok(handle) => Ok(handle),
        Err(error) => Err(DbError::Io(error.to_string())),
    }
}

/// A read on any reader thread: one snapshot, `work` runs at most once.
fn read_job<C, R, F>(inner: &Inner<C>, work: F) -> (Ticket<R>, Job<C>)
where
    C: Connection,
    R: Send + 'static,
    F: FnOnce(&mut ReadTx<C>) -> Result<R, DbError> + Send + 'static,
{
    let (ticket, reply): (Ticket<R>, Reply<R>) = ticket();
    let retry = inner.retry;
    let counters = inner.counters.clone();
    let job: Job<C> = Box::new(move |conn: Result<&mut C, DbError>, schema: &Schema, _rules: &[StoreRule<C>]| {
        let result = match conn {
            Ok(conn) => run_read(conn, schema, &retry, &counters.retries, move |c: &mut C, s: &Schema| {
                let mut tx = ReadTx::new(c, s);
                work(&mut tx)
            }),
            Err(error) => Err(error),
        };
        counters.reads.fetch_add(1, Ordering::Relaxed);
        reply.send(result);
    });
    (ticket, job)
}

fn submit_read_on<C, R, F>(inner: &Inner<C>, work: F) -> Ticket<R>
where
    C: Connection,
    R: Send + 'static,
    F: FnOnce(&mut ReadTx<C>) -> Result<R, DbError> + Send + 'static,
{
    let (ticket, job) = read_job(inner, work);
    // A refused job is dropped here; its reply resolves the ticket to Closed.
    if let Err(job) = inner.read_queue.push(job) {
        drop(job);
    }
    ticket
}

fn try_submit_read_on<C, R, F>(inner: &Inner<C>, work: F) -> Result<Ticket<R>, DbError>
where
    C: Connection,
    R: Send + 'static,
    F: FnOnce(&mut ReadTx<C>) -> Result<R, DbError> + Send + 'static,
{
    let (ticket, job) = read_job(inner, work);
    let queue = &inner.read_queue;
    match queue.try_push(job) {
        Ok(()) => Ok(ticket),
        Err(job) => {
            drop(job);
            Err(if queue.is_closed() { DbError::Closed } else { DbError::QueueFull })
        }
    }
}

fn stats_of<C: Connection>(inner: &Inner<C>) -> PoolStats {
    PoolStats {
        reads: inner.counters.reads.load(Ordering::Relaxed),
        transactions: inner.counters.transactions.load(Ordering::Relaxed),
        retries: inner.counters.retries.load(Ordering::Relaxed),
        read_queue: inner.read_queue.len(),
        write_queue: inner.write_queue.len(),
    }
}

impl<B: Backend> Db<B> {
    /// Opens the writer connection first (it creates the database), then the readers, and starts
    /// one thread per connection. The pool keeps `backend` until its workers end, to replace a
    /// connection that breaks (`Connection::is_broken`). Does not migrate. The returned `Db` is the pool's first write
    /// handle; start-up code keeps it (in the app state, for write handlers) and hands `split`
    /// copies to background workers and `reader` copies to code that only reads.
    pub fn open(backend: B, schema: Schema, rules: Vec<StoreRule<B::Conn>>, config: PoolConfig) -> Result<Db<B>, DbError> {
        let backend = Arc::new(backend);
        let reader_count = if config.readers == 0 { 1 } else { config.readers };
        let writer = backend.connect(OpenMode::ReadWrite)?;
        let mut readers = Vec::new();
        for _ in 0..reader_count {
            readers.push(backend.connect(OpenMode::ReadOnly)?);
        }
        let inner = Arc::new(Inner {
            schema,
            rules,
            retry: config.retry,
            write_queue: BoundedQueue::new(config.queue_bound),
            read_queue: BoundedQueue::new(config.queue_bound),
            counters: Arc::new(Counters {
                reads: AtomicU64::new(0),
                transactions: AtomicU64::new(0),
                retries: AtomicU64::new(0),
            }),
            live_readers: AtomicUsize::new(reader_count),
        });
        let db = Db {
            handle: Arc::new(Handle { inner: inner.clone(), workers: Mutex::new(Vec::new()) }),
            backend: PhantomData,
        };
        let writer_thread = spawn_worker(String::from("cascabel-db-writer"), config.stack_bytes, Session::new(backend.clone(), OpenMode::ReadWrite, writer), inner.clone(), true);
        db.adopt(writer_thread)?;
        let mut index: usize = 0;
        for reader in readers {
            let mut name = String::from("cascabel-db-reader-");
            name.push_str(&index.to_string());
            index += 1;
            let reader_thread = spawn_worker(name, config.stack_bytes, Session::new(backend.clone(), OpenMode::ReadOnly, reader), inner.clone(), false);
            db.adopt(reader_thread)?;
        }
        Ok(db)
    }

    /// Records a started worker, or shuts the partial pool down on a spawn failure.
    fn adopt(&self, spawned: Result<JoinHandle<()>, DbError>) -> Result<(), DbError> {
        match spawned {
            Ok(handle) => {
                self.handle.workers.lock().unwrap().push(handle);
                Ok(())
            }
            Err(error) => {
                self.handle.shutdown();
                Err(error)
            }
        }
    }

    fn inner(&self) -> &Inner<B::Conn> {
        &self.handle.inner
    }

    pub fn schema(&self) -> &Schema {
        &self.handle.inner.schema
    }

    /// A read-only handle on this pool, for code that only reads. Needs only `&self`: reading
    /// is what a read handler may do.
    pub fn reader(&self) -> DbReader<B> {
        DbReader { handle: self.handle.clone(), backend: PhantomData }
    }

    /// Another write handle on the same pool (same writer thread, same queue), for a
    /// background worker or a second table. It needs `&mut self`, so only a path that can
    /// already write (start-up code, a write handler, a worker that owns a `Db`) can make one.
    pub fn split(&mut self) -> Db<B> {
        Db { handle: self.handle.clone(), backend: PhantomData }
    }

    /// `db_query::store::migrate` to this Db's schema, inside one write transaction.
    pub fn migrate(&mut self, policy: MigratePolicy) -> Result<Vec<Step>, DbError> {
        let (ticket, reply) = ticket();
        let retry = self.inner().retry;
        let counters = self.inner().counters.clone();
        let job: Job<B::Conn> = Box::new(move |conn: Result<&mut B::Conn, DbError>, schema: &Schema, rules: &[StoreRule<B::Conn>]| {
            let work = |c: &mut B::Conn, s: &Schema| db_query::store::migrate(c, s, policy);
            let result = match conn {
                Ok(conn) => run_write(conn, schema, rules, &retry, &counters.retries, &|| (), &work).map_err(|(error, _)| error),
                Err(error) => Err(error),
            };
            counters.transactions.fetch_add(1, Ordering::Relaxed);
            reply.send(result);
        });
        if let Err(job) = self.inner().write_queue.push(job) {
            drop(job);
        }
        ticket.wait()
    }

    fn write_job<R, F>(&self, work: F) -> (Ticket<R>, Job<B::Conn>)
    where
        R: Send + 'static,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        let (ticket, reply): (Ticket<R>, Reply<R>) = ticket();
        let retry = self.inner().retry;
        let counters = self.inner().counters.clone();
        let job: Job<B::Conn> = Box::new(move |conn: Result<&mut B::Conn, DbError>, schema: &Schema, rules: &[StoreRule<B::Conn>]| {
            let attempt = |c: &mut B::Conn, s: &Schema| {
                let mut tx = WriteTx::new(c, s);
                work(&mut tx)
            };
            let result = match conn {
                Ok(conn) => run_write(conn, schema, rules, &retry, &counters.retries, &|| (), &attempt).map_err(|(error, _)| error),
                Err(error) => Err(error),
            };
            counters.transactions.fetch_add(1, Ordering::Relaxed);
            reply.send(result);
        });
        (ticket, job)
    }

    /// As `write_job`, with the failure in full. `starting` runs before each attempt.
    fn reported_job<R, S, F>(&self, starting: S, work: F) -> (Ticket<Result<R, TxFailure<DbError>>>, Job<B::Conn>)
    where
        R: Send + 'static,
        S: Fn() + Send + 'static,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        let (ticket, reply): (Ticket<Result<R, TxFailure<DbError>>>, Reply<Result<R, TxFailure<DbError>>>) = ticket();
        let retry = self.inner().retry;
        let counters = self.inner().counters.clone();
        let job: Job<B::Conn> = Box::new(move |conn: Result<&mut B::Conn, DbError>, schema: &Schema, rules: &[StoreRule<B::Conn>]| {
            let attempt = |c: &mut B::Conn, s: &Schema| {
                let mut tx = WriteTx::new(c, s);
                work(&mut tx)
            };
            let result = match conn {
                Ok(conn) => match run_write(conn, schema, rules, &retry, &counters.retries, &starting, &attempt) {
                    Ok(result) => Ok(result),
                    Err((error, commit_tried)) => Err(TxFailure { error, commit_tried, session_lost: conn.is_broken() }),
                },
                Err(error) => Err(TxFailure { error, commit_tried: false, session_lost: true }),
            };
            counters.transactions.fetch_add(1, Ordering::Relaxed);
            reply.send(Ok(result));
        });
        (ticket, job)
    }

    /// Runs `work` on a reader inside one Read transaction (one snapshot). Blocks the caller.
    pub fn read<R, F>(&self, work: F) -> Result<R, DbError>
    where
        R: Send + 'static,
        F: FnOnce(&mut ReadTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        self.submit_read(work).wait()
    }

    /// Runs `work` on the writer inside one Write transaction; commits on Ok once the store
    /// rules pass, rolls back on Err. Reruns `work` on Busy, so it must be re-runnable.
    /// If `work` returns Ok although a failed statement had lost the transaction
    /// (db/query/src/backend.rs), the result is an error and nothing is stored.
    /// When the connection is lost during the commit, the error does not say whether the commit
    /// took effect. The pool reconnects for later jobs but never reruns this one. To try again,
    /// first check for the rows inside the new transaction (README, "Lost connections").
    /// Needs `&mut self`: the write capability (see the type's comment).
    ///
    /// Calling `transaction` (or `read` with a full reader pool) on the same `Db` from inside
    /// `work` and waiting for it deadlocks: the single writer is busy running `work`. This is
    /// documented, not detected.
    pub fn transaction<R, F>(&mut self, work: F) -> Result<R, DbError>
    where
        R: Send + 'static,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        self.submit_transaction(work).wait()
    }

    /// `transaction` for work that aborts with the app's own error `E`: any `Err` of `work`
    /// rolls the transaction back and comes out unchanged; an `E` that is a database `Busy`
    /// (`TxError::database`) is retried like `transaction` retries it. Needs `&mut self`.
    pub fn transaction_with<R, E, F>(&mut self, work: F) -> Result<R, E>
    where
        R: Send + 'static,
        E: TxError,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, E> + Send + 'static,
    {
        self.transaction_reported(work).map_err(|failure| failure.error)
    }

    /// `transaction_with`, whose error also says whether the transaction can have committed
    /// (`TxFailure`). For code that decides whether to run the work again: only a failure with
    /// `commit_tried` false is certain to have written nothing. This needs store rules that leave
    /// `begin`, `commit` and `rollback` to the pool. If the pool shuts down before
    /// it answers, the error is `Closed` and the outcome is reported as unknown.
    pub fn transaction_reported<R, E, F>(&mut self, work: F) -> Result<R, TxFailure<E>>
    where
        R: Send + 'static,
        E: TxError,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, E> + Send + 'static,
    {
        let held: Arc<Mutex<Option<E>>> = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&held);
        // An error kept from one attempt says nothing about the next, which can fail without
        // running `work`: at `begin`, in the store rules or at the commit.
        let stale = Arc::clone(&held);
        let (ticket, job) = self.reported_job(move || put(&stale, None), move |tx| {
            match work(tx) {
                Ok(r) => Ok(r),
                Err(e) => {
                    // The database error to roll back with: the error itself when it is one
                    // (so Busy is retried), else `Rule` with a fixed text; `e` is kept aside.
                    let db = match e.database() {
                        Some(d) => d.clone(),
                        None => DbError::Rule(String::from("aborted by the transaction's own error")),
                    };
                    put(&slot, Some(e));
                    Err(db)
                }
            }
        });
        if let Err(job) = self.inner().write_queue.push(job) {
            drop(job);
        }
        let failure = match ticket.wait() {
            Ok(Ok(r)) => return Ok(r),
            Ok(Err(failure)) => failure,
            Err(error) => TxFailure { error, commit_tried: true, session_lost: true },
        };
        let error = match take(&held) {
            Some(e) => e,
            None => E::from(failure.error),
        };
        Err(TxFailure { error, commit_tried: failure.commit_tried, session_lost: failure.session_lost })
    }

    /// Queues a read; blocks only while the read queue is full (back-pressure).
    pub fn submit_read<R, F>(&self, work: F) -> Ticket<R>
    where
        R: Send + 'static,
        F: FnOnce(&mut ReadTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        submit_read_on(self.inner(), work)
    }

    /// Queues a write transaction; blocks only while the write queue is full.
    pub fn submit_transaction<R, F>(&mut self, work: F) -> Ticket<R>
    where
        R: Send + 'static,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        let (ticket, job) = self.write_job(work);
        if let Err(job) = self.inner().write_queue.push(job) {
            drop(job);
        }
        ticket
    }

    /// `QueueFull` instead of blocking; `Closed` after shutdown.
    pub fn try_submit_read<R, F>(&self, work: F) -> Result<Ticket<R>, DbError>
    where
        R: Send + 'static,
        F: FnOnce(&mut ReadTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        try_submit_read_on(self.inner(), work)
    }

    /// `QueueFull` instead of blocking; `Closed` after shutdown.
    pub fn try_submit_transaction<R, F>(&mut self, work: F) -> Result<Ticket<R>, DbError>
    where
        R: Send + 'static,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        let (ticket, job) = self.write_job(work);
        let queue = &self.inner().write_queue;
        match queue.try_push(job) {
            Ok(()) => Ok(ticket),
            Err(job) => {
                drop(job);
                Err(if queue.is_closed() { DbError::Closed } else { DbError::QueueFull })
            }
        }
    }

    pub fn stats(&self) -> PoolStats {
        stats_of(self.inner())
    }

    /// Closes both queues, lets queued jobs finish, joins the workers. Idempotent. Called
    /// from a worker thread (inside a job), it closes the queues and joins every other worker,
    /// leaving the calling thread to exit after its job. It changes what every later request
    /// can do, so, like a write, it needs `&mut self` (and a `DbReader` has no `shutdown`).
    pub fn shutdown(&mut self) {
        self.handle.shutdown();
    }
}

impl<B: Backend> DbReader<B> {
    pub fn schema(&self) -> &Schema {
        &self.handle.inner.schema
    }

    /// As `Db::read`.
    pub fn read<R, F>(&self, work: F) -> Result<R, DbError>
    where
        R: Send + 'static,
        F: FnOnce(&mut ReadTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        submit_read_on(&self.handle.inner, work).wait()
    }

    /// As `Db::submit_read`.
    pub fn submit_read<R, F>(&self, work: F) -> Ticket<R>
    where
        R: Send + 'static,
        F: FnOnce(&mut ReadTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        submit_read_on(&self.handle.inner, work)
    }

    /// As `Db::try_submit_read`.
    pub fn try_submit_read<R, F>(&self, work: F) -> Result<Ticket<R>, DbError>
    where
        R: Send + 'static,
        F: FnOnce(&mut ReadTx<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        try_submit_read_on(&self.handle.inner, work)
    }

    pub fn stats(&self) -> PoolStats {
        stats_of(&self.handle.inner)
    }
}
