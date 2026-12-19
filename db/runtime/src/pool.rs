//! The pool: one writer connection and N read-only connections, each owned by its own
//! thread for its whole life (the sqlx-sqlite worker shape). A bounded FIFO queue feeds the
//! writer; one shared injector queue feeds all readers. Callers get a `Ticket` per job.

use crate::queue::BoundedQueue;
use crate::retry::{default_retry, RetryPolicy};
use crate::ticket::{ticket, Reply, Ticket};
use crate::tx::{run_read, run_write, ReadTx, WriteTx};
use db_query::{Backend, Connection, DbError, MigratePolicy, OpenMode, Step, StoreRule};
use db_schema::Schema;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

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

/// A unit of work for a worker thread. It also fills its ticket.
type Job<C> = Box<dyn FnOnce(&mut C, &Schema, &[StoreRule<C>]) + Send>;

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

fn worker_loop<C: Connection>(mut conn: C, inner: Arc<Inner<C>>, writer: bool) {
    let exit = WorkerExit { inner: inner.clone(), writer };
    loop {
        let next = if writer { inner.write_queue.pop() } else { inner.read_queue.pop() };
        let job = match next {
            Some(job) => job,
            None => break,
        };
        job(&mut conn, &inner.schema, &inner.rules);
        if conn.in_transaction() {
            let _ = conn.rollback();
        }
    }
    drop(exit);
    drop(conn);
}

fn spawn_worker<C: Connection>(
    name: String,
    stack_bytes: usize,
    conn: C,
    inner: Arc<Inner<C>>,
    writer: bool,
) -> Result<JoinHandle<()>, DbError> {
    let spawned = thread::Builder::new()
        .name(name)
        .stack_size(stack_bytes)
        .spawn(move || worker_loop(conn, inner, writer));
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
    let job: Job<C> = Box::new(move |conn: &mut C, schema: &Schema, _rules: &[StoreRule<C>]| {
        let result = run_read(conn, schema, &retry, &counters.retries, move |c: &mut C, s: &Schema| {
            let mut tx = ReadTx::new(c, s);
            work(&mut tx)
        });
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
    /// one thread per connection. Does not migrate. The returned `Db` is the pool's first write
    /// handle; start-up code keeps it (in the app state, for write handlers) and hands `split`
    /// copies to background workers and `reader` copies to code that only reads.
    pub fn open(backend: B, schema: Schema, rules: Vec<StoreRule<B::Conn>>, config: PoolConfig) -> Result<Db<B>, DbError> {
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
        let writer_thread = spawn_worker(String::from("cascabel-db-writer"), config.stack_bytes, writer, inner.clone(), true);
        db.adopt(writer_thread)?;
        let mut index: usize = 0;
        for reader in readers {
            let mut name = String::from("cascabel-db-reader-");
            name.push_str(&index.to_string());
            index += 1;
            let reader_thread = spawn_worker(name, config.stack_bytes, reader, inner.clone(), false);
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
        let job: Job<B::Conn> = Box::new(move |conn: &mut B::Conn, schema: &Schema, rules: &[StoreRule<B::Conn>]| {
            let work = |c: &mut B::Conn, s: &Schema| db_query::store::migrate(c, s, policy);
            let result = run_write(conn, schema, rules, &retry, &counters.retries, &work);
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
        let job: Job<B::Conn> = Box::new(move |conn: &mut B::Conn, schema: &Schema, rules: &[StoreRule<B::Conn>]| {
            let attempt = |c: &mut B::Conn, s: &Schema| {
                let mut tx = WriteTx::new(c, s);
                work(&mut tx)
            };
            let result = run_write(conn, schema, rules, &retry, &counters.retries, &attempt);
            counters.transactions.fetch_add(1, Ordering::Relaxed);
            reply.send(result);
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

    /// `transaction` for work that aborts with the app's own error `E`: any `Err` rolls the
    /// transaction back and comes out unchanged; an `E` that is a database `Busy`
    /// (`TxError::database`) is retried like `transaction` retries it. Needs `&mut self`.
    pub fn transaction_with<R, E, F>(&mut self, work: F) -> Result<R, E>
    where
        R: Send + 'static,
        E: TxError,
        F: Fn(&mut WriteTx<B::Conn>) -> Result<R, E> + Send + 'static,
    {
        let held: Arc<Mutex<Option<E>>> = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&held);
        let result = self.transaction(move |tx| {
            match work(tx) {
                Ok(r) => {
                    put(&slot, None);
                    Ok(r)
                }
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
        match result {
            Ok(r) => Ok(r),
            Err(db) => match take(&held) {
                Some(e) => Err(e),
                None => Err(E::from(db)),
            },
        }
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
