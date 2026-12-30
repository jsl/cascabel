//! Opt-in bounded lease pool for `PgBackend`'s native operations.
//!
//! `PgPool` owns a single validated `PgBackend` (one host, port, user, database, schema, and
//! TLS policy) and maintains two completely separate sub-pools: one for `OpenMode::ReadOnly`
//! sessions and one for `OpenMode::ReadWrite` sessions. Read-only and read-write authority
//! can never mix. There is no global mutable cache; dropping all `PgPool` clones (or calling
//! `PgPool::shutdown`) closes all idle sessions and prevents any outstanding lease from
//! returning to idle.
//!
//! Existing `PgBackend` one-shot methods are unchanged.
//!
//! Sessions are opened with `create = false`: the target schema must already exist, matching
//! `PgBackend`'s native operations (`insert_native`, `stage_versioned`, `snapshot`).

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use db_postgres_wire::pool_policy::{
    acquire_disposition, commit_error_disposition, commit_outcome_requires_reconciliation,
    commit_outcome_reuse, is_idle_clean, post_open_disposition, reuse_disposition, AcquireAction,
    CleanSession, CommitOutcome, PostOpenAction, ReuseAction,
};
use db_query::{Connection, DbError, OpenMode, TxMode};
use db_schema::Value;

use crate::conn::{
    exec_replay_on, prepare_replay, ReplayError, ReplayLimits, ReplayPage,
    exec_commit_three_on, exec_count_matching_on, exec_create_linked_on, exec_create_three_on,
    exec_delete_owned_in_tx_on, exec_insert_in_tx_on, exec_insert_native_on, exec_lookup_on,
    exec_page_on, exec_pair_on, exec_read_matching_on, exec_single_event_in_tx_on,
    exec_due_on, exec_rows_in_tx_on, exec_stage_after_on, exec_versioned_on,
    prepare_cleanup, prepare_due, prepare_rows, prepare_insert_native, prepare_lookup, prepare_page, prepare_pair,
    prepare_single_event, prepare_versioned,
    AppendError, Column, CompanionAppend, DependentInsert, DueKeys, LookupKey, NativeValue, NewProjection,
    PageType, PgBackend, PgConn, ProjectedCleanup, ProjectionFilter, RowChange, VersionedRelation,
};

const MAX_POOL_CONNS: usize = 128;
const MAX_POOL_WAITERS: usize = 1024;
const MAX_ACQUIRE_TIMEOUT_MS: u64 = 3_600_000;
const DEFAULT_MAX_CHECKOUT_PROBES: usize = 2;

/// Configuration for a bounded `PgPool`. Validated by `PgPool::new`.
#[derive(Clone, Copy)]
pub struct PgPoolConfig {
    /// Hard cap on `ReadOnly` sessions (`active + opening + idle <= max_read_conns`).
    pub max_read_conns: usize,
    /// Hard cap on `ReadWrite` sessions (`active + opening + idle <= max_write_conns`).
    pub max_write_conns: usize,
    /// Maximum number of threads waiting simultaneously in each sub-pool.
    pub max_waiters: usize,
    /// Maximum time a caller waits for checkout (queue wait plus opening and configuring a
    /// new session through lease handoff) before receiving `DbError::Timeout`.
    pub acquire_timeout_ms: u64,
    /// Maximum time a connection may remain idle before being discarded on checkout.
    /// `0` disables idle reuse (every lease is discarded on return).
    pub max_idle_ms: u64,
}

impl PgPoolConfig {
    /// Conservative defaults: 4 readers, 1 writer, 64 waiters per sub-pool,
    /// 5 s acquire timeout, 60 s idle expiry.
    pub fn default_config() -> PgPoolConfig {
        PgPoolConfig {
            max_read_conns: 4,
            max_write_conns: 1,
            max_waiters: 64,
            acquire_timeout_ms: 5000,
            max_idle_ms: 60000,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), DbError> {
        let misuse = |t: &str| Err(DbError::Misuse(t.to_string()));
        if self.max_read_conns > MAX_POOL_CONNS {
            return misuse("max_read_conns must be at most 128");
        }
        if self.max_write_conns > MAX_POOL_CONNS {
            return misuse("max_write_conns must be at most 128");
        }
        if self.max_read_conns.saturating_add(self.max_write_conns) == 0 {
            return misuse("pool must allow at least one read or write connection");
        }
        if self.max_waiters > MAX_POOL_WAITERS {
            return misuse("max_waiters must be at most 1024");
        }
        if self.acquire_timeout_ms == 0 || self.acquire_timeout_ms > MAX_ACQUIRE_TIMEOUT_MS {
            return misuse("acquire_timeout_ms must be between 1 and 3600000");
        }
        Ok(())
    }
}

/// Snapshot of pool counters and current occupancy.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PgPoolStats {
    pub opens: u64,
    pub reuses: u64,
    pub discards: u64,
    pub wait_timeouts: u64,
    pub waiter_rejects: u64,
    pub active_read: usize,
    pub active_write: usize,
    pub idle_read: usize,
    pub idle_write: usize,
    pub opening_read: usize,
    pub opening_write: usize,
}

/// Point-in-time contention and outcome telemetry for one sub-pool role (`ReadOnly` or
/// `ReadWrite`).
///
/// All duration counters are in **nanoseconds** (`u64`) and all cumulative counters use
/// saturating arithmetic (`saturating_add`). No per-user or per-tenant identifiers are recorded.
///
/// - **Once-per-acquisition wait counting:** `wait_count` increments at most once per
///   `acquire` call that enters the waiter queue, even across multiple spurious wakeups or
///   retries inside the acquire loop.
/// - **Separated durations:** `queue_wait_ns` measures only time spent waiting in the pool
///   queue; `open_ns` measures only TCP connect, TLS/SSLRequest, authentication, and initial
///   `set_config` session setup. Post-checkout SQL execution time is never included in either.
/// - **Outcome conservation:** for calls against an enabled sub-pool (`max_*_conns > 0`),
///   `wake_idle_hit + wake_opened + wake_timed_out + wake_closed + rejects_queue_full +
///   open_errors` equals the number of completed checkout attempts, and
///   `wake_timed_out == timeouts_queue + timeouts_open`.
/// - **Shutdown semantics:** acquisitions that observe a closed pool (immediately, while
///   queued, or when a concurrent open finishes after shutdown) increment `wake_closed` and
///   never `open_errors` or `wake_timed_out`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PgPoolRoleMetrics {
    /// Live gauge of callers currently waiting in this sub-pool's queue.
    pub current_waiters: usize,
    /// High-water mark of `current_waiters` observed over the pool's lifetime.
    pub peak_waiters: usize,
    /// Acquisitions that entered the waiter queue (counted at most once per acquisition).
    pub wait_count: u64,
    /// Cumulative nanoseconds spent waiting in the queue (excludes open and SQL time).
    pub queue_wait_ns: u64,
    /// Cumulative nanoseconds spent opening and configuring new sessions (excludes queue and SQL time).
    pub open_ns: u64,
    /// Acquisitions that timed out in the queue or before taking a late-returned slot.
    pub timeouts_queue: u64,
    /// Acquisitions that timed out during session open/setup or at the post-open deadline check.
    pub timeouts_open: u64,
    /// Acquisitions rejected immediately with `DbError::QueueFull`.
    pub rejects_queue_full: u64,
    /// Acquisitions satisfied by reusing an idle session.
    pub wake_idle_hit: u64,
    /// Acquisitions satisfied by opening a new session.
    pub wake_opened: u64,
    /// Acquisitions ending in `DbError::Timeout` (`timeouts_queue + timeouts_open`).
    pub wake_timed_out: u64,
    /// Acquisitions ending in `DbError::Closed` due to shutdown.
    pub wake_closed: u64,
    /// Non-timeout, non-closed errors during session open.
    pub open_errors: u64,
    /// Connections discarded on error, taint, unknown commit, expiry, or shutdown.
    pub discards: u64,
}

/// Point-in-time contention and outcome telemetry split by sub-pool role.
///
/// Separate from `PgPoolStats` so existing stats consumers remain unchanged.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PgPoolMetrics {
    /// Telemetry for the `OpenMode::ReadOnly` sub-pool.
    pub read: PgPoolRoleMetrics,
    /// Telemetry for the `OpenMode::ReadWrite` sub-pool.
    pub write: PgPoolRoleMetrics,
}

impl PgPoolMetrics {
    /// Combines reader and writer telemetry using saturating addition.
    ///
    /// Note: `peak_waiters` is the sum of the two independent per-role peaks (an upper bound
    /// on combined simultaneous waiters), not an atomic cross-role peak.
    pub fn total(&self) -> PgPoolRoleMetrics {
        let r = &self.read;
        let w = &self.write;
        PgPoolRoleMetrics {
            current_waiters: r.current_waiters.saturating_add(w.current_waiters),
            peak_waiters: r.peak_waiters.saturating_add(w.peak_waiters),
            wait_count: r.wait_count.saturating_add(w.wait_count),
            queue_wait_ns: r.queue_wait_ns.saturating_add(w.queue_wait_ns),
            open_ns: r.open_ns.saturating_add(w.open_ns),
            timeouts_queue: r.timeouts_queue.saturating_add(w.timeouts_queue),
            timeouts_open: r.timeouts_open.saturating_add(w.timeouts_open),
            rejects_queue_full: r.rejects_queue_full.saturating_add(w.rejects_queue_full),
            wake_idle_hit: r.wake_idle_hit.saturating_add(w.wake_idle_hit),
            wake_opened: r.wake_opened.saturating_add(w.wake_opened),
            wake_timed_out: r.wake_timed_out.saturating_add(w.wake_timed_out),
            wake_closed: r.wake_closed.saturating_add(w.wake_closed),
            open_errors: r.open_errors.saturating_add(w.open_errors),
            discards: r.discards.saturating_add(w.discards),
        }
    }
}

/// Why a session may wait for its next use. A lease does not keep it, so a session that was handed out
/// needs a new reset to come back.
enum Ready {
    /// Opened too late for the caller that asked for it: no lease has had it, so there is nothing to reset.
    NeverLeased,
    /// Its last use was followed by a reset that the server confirmed.
    Reset(CleanSession),
}

struct IdleConn {
    conn: PgConn,
    idle_since: Instant,
    ready: Ready,
}

struct SubPoolState {
    idle: Vec<IdleConn>,
    active: usize,
    opening: usize,
    waiters: usize,
    peak_waiters: usize,
    closed: bool,
    opens: u64,
    reuses: u64,
    discards: u64,
    wait_timeouts: u64,
    waiter_rejects: u64,
    wait_count: u64,
    queue_wait_ns: u64,
    open_ns: u64,
    timeouts_queue: u64,
    timeouts_open: u64,
    rejects_queue_full: u64,
    wake_idle_hit: u64,
    wake_opened: u64,
    wake_timed_out: u64,
    wake_closed: u64,
    open_errors: u64,
}

struct SubPool {
    mode: OpenMode,
    max_conns: usize,
    max_waiters: usize,
    acquire_timeout: Duration,
    max_idle: Duration,
    state: Mutex<SubPoolState>,
    cv: Condvar,
}

impl SubPool {
    fn new(mode: OpenMode, max_conns: usize, config: &PgPoolConfig) -> SubPool {
        SubPool {
            mode,
            max_conns,
            max_waiters: config.max_waiters,
            acquire_timeout: Duration::from_millis(config.acquire_timeout_ms),
            max_idle: Duration::from_millis(config.max_idle_ms),
            state: Mutex::new(SubPoolState {
                idle: Vec::new(),
                active: 0,
                opening: 0,
                waiters: 0,
                peak_waiters: 0,
                closed: false,
                opens: 0,
                reuses: 0,
                discards: 0,
                wait_timeouts: 0,
                waiter_rejects: 0,
                wait_count: 0,
                queue_wait_ns: 0,
                open_ns: 0,
                timeouts_queue: 0,
                timeouts_open: 0,
                rejects_queue_full: 0,
                wake_idle_hit: 0,
                wake_opened: 0,
                wake_timed_out: 0,
                wake_closed: 0,
                open_errors: 0,
            }),
            cv: Condvar::new(),
        }
    }

    fn role_metrics(&self) -> PgPoolRoleMetrics {
        let s = lock_unpoisoned(&self.state);
        PgPoolRoleMetrics {
            current_waiters: s.waiters,
            peak_waiters: s.peak_waiters,
            wait_count: s.wait_count,
            queue_wait_ns: s.queue_wait_ns,
            open_ns: s.open_ns,
            timeouts_queue: s.timeouts_queue,
            timeouts_open: s.timeouts_open,
            rejects_queue_full: s.rejects_queue_full,
            wake_idle_hit: s.wake_idle_hit,
            wake_opened: s.wake_opened,
            wake_timed_out: s.wake_timed_out,
            wake_closed: s.wake_closed,
            open_errors: s.open_errors,
            discards: s.discards,
        }
    }

    fn is_closed(&self) -> bool {
        lock_unpoisoned(&self.state).closed
    }

    fn shutdown(&self) {
        let drained: Vec<PgConn> = {
            let mut state = lock_unpoisoned(&self.state);
            state.closed = true;
            let n = state.idle.len() as u64;
            state.discards = state.discards.saturating_add(n);
            let conns = state.idle.drain(..).map(|e| e.conn).collect();
            self.cv.notify_all();
            conns
        };
        // Close idle sessions (sends Terminate) outside the mutex.
        drop(drained);
    }
}

struct PoolInner {
    backend: PgBackend,
    read: SubPool,
    write: SubPool,
}

impl PoolInner {
    fn sub(&self, mode: OpenMode) -> &SubPool {
        match mode {
            OpenMode::ReadOnly => &self.read,
            OpenMode::ReadWrite => &self.write,
        }
    }

    fn shutdown(&self) {
        self.read.shutdown();
        self.write.shutdown();
    }

    fn release(&self, mode: OpenMode, mut conn: PgConn, reset_by: Option<Instant>) {
        let sub = self.sub(mode);
        // A session that the proved reuse policy would keep, now or after a rollback, is cleared first,
        // outside the lock, of what this lease left in it and `DISCARD ALL` ends. It still counts as
        // active meanwhile. If the server does not confirm the reset, the connection comes back closed
        // and the policy discards it below.
        let pre = reuse_disposition(
            conn.wire_status(),
            conn.in_transaction(),
            conn.is_tainted(),
            conn.is_wire_broken(),
            sub.is_closed(),
            conn.mode() == sub.mode,
            sub.max_idle > Duration::ZERO,
        );
        let ready = if pre != ReuseAction::Discard {
            conn.clear_session(reset_by).ok().map(Ready::Reset)
        } else {
            None
        };
        let discard = {
            let mut state = lock_unpoisoned(&sub.state);
            state.active -= 1;
            let action = reuse_disposition(
                conn.wire_status(),
                conn.in_transaction(),
                conn.is_tainted(),
                conn.is_wire_broken(),
                state.closed,
                conn.mode() == sub.mode,
                sub.max_idle > Duration::ZERO,
            );
            match ready {
                Some(ready) if action == ReuseAction::Reuse => {
                    state.idle.push(IdleConn { conn, idle_since: Instant::now(), ready });
                    sub.cv.notify_one();
                    None
                }
                _ => {
                    state.discards = state.discards.saturating_add(1);
                    sub.cv.notify_one();
                    Some(conn)
                }
            }
        };
        // Send Terminate outside the mutex.
        drop(discard);
    }
}

/// Ensures an in-flight `opening` reservation is always released, even on panic unwind.
struct OpeningGuard<'a> {
    sub: &'a SubPool,
    armed: bool,
}

impl Drop for OpeningGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = lock_unpoisoned(&self.sub.state);
            state.opening -= 1;
            self.sub.cv.notify_one();
        }
    }
}

/// Ensures an `active` slot held during idle checkout validation is released on panic unwind.
struct ActiveGuard<'a> {
    sub: &'a SubPool,
    armed: bool,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = lock_unpoisoned(&self.sub.state);
            state.active -= 1;
            self.sub.cv.notify_one();
        }
    }
}

/// Owned exclusively by `PgPool` clones. When the last `PgPool` clone drops, the pool shuts
/// down immediately even if outstanding leases are still alive.
struct PoolHandle {
    inner: Arc<PoolInner>,
}

impl Drop for PoolHandle {
    fn drop(&mut self) {
        self.inner.shutdown();
    }
}

/// Opt-in, bounded connection lease pool scoped to one `PgBackend`.
///
/// Opens sessions with `create = false`: the target schema must already exist, matching
/// `PgBackend`'s native operations.
pub struct PgPool {
    handle: Arc<PoolHandle>,
    validate_on_checkout: bool,
    max_checkout_probes: usize,
}

impl Clone for PgPool {
    fn clone(&self) -> PgPool {
        PgPool {
            handle: self.handle.clone(),
            validate_on_checkout: self.validate_on_checkout,
            max_checkout_probes: self.max_checkout_probes,
        }
    }
}

/// RAII lease for one `PgConn`. `Drop` returns a provably clean idle connection to its
/// sub-pool, or discards and closes it otherwise.
pub(crate) struct PgLease {
    inner: Arc<PoolInner>,
    mode: OpenMode,
    conn: Option<PgConn>,
    /// When the reset on return must have ended, if the call that holds the lease has a deadline.
    reset_by: Option<Instant>,
}

impl PgLease {
    fn conn(&mut self) -> &mut PgConn {
        self.conn.as_mut().expect("lease holds connection until drop")
    }

    fn discard(&mut self) {
        if let Some(conn) = self.conn.as_mut() {
            conn.taint();
        }
    }

    fn apply_commit_result(&mut self, res: &Result<(), DbError>) {
        let action = commit_error_disposition(
            res.is_err(),
            res.is_ok(),
            self.conn().wire_status(),
            self.conn().is_wire_broken(),
        );
        if action != ReuseAction::Reuse {
            self.discard();
        }
    }

    fn apply_commit_reuse(&mut self, reuse: ReuseAction) {
        if reuse != ReuseAction::Reuse {
            self.discard();
        }
    }
}

impl Drop for PgLease {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.inner.release(self.mode, conn, self.reset_by);
        }
    }
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn wait_timeout_unpoisoned<'a, T>(
    cv: &Condvar,
    guard: MutexGuard<'a, T>,
    dur: Duration,
) -> (MutexGuard<'a, T>, bool) {
    match cv.wait_timeout(guard, dur) {
        Ok((g, res)) => (g, res.timed_out()),
        Err(p) => {
            let (g, res) = p.into_inner();
            (g, res.timed_out())
        }
    }
}

fn dur_ns(d: Duration) -> u64 {
    let n = d.as_nanos();
    if n > u64::MAX as u128 { u64::MAX } else { n as u64 }
}

fn finish_wait(state: &mut SubPoolState, wait_started: &mut Option<Instant>, now: Instant) {
    if let Some(ws) = wait_started.take() {
        let waited = now.saturating_duration_since(ws);
        state.queue_wait_ns = state.queue_wait_ns.saturating_add(dur_ns(waited));
        state.waiters -= 1;
    }
}

fn wait_unpoisoned<'a, T>(cv: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    match cv.wait(guard) {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

enum Slot {
    Reused(PgConn),
    ValidateIdle(PgConn, Ready),
    NeedOpen,
}

impl PgPool {
    /// Creates a bounded lease pool for `backend`. No network connection is opened yet.
    pub fn new(backend: PgBackend, config: PgPoolConfig) -> Result<PgPool, DbError> {
        config.validate()?;
        let read = SubPool::new(OpenMode::ReadOnly, config.max_read_conns, &config);
        let write = SubPool::new(OpenMode::ReadWrite, config.max_write_conns, &config);
        let inner = Arc::new(PoolInner { backend, read, write });
        Ok(PgPool {
            handle: Arc::new(PoolHandle { inner }),
            validate_on_checkout: false,
            max_checkout_probes: DEFAULT_MAX_CHECKOUT_PROBES,
        })
    }

    /// Opt-in idle checkout validation (`SELECT 1` under the caller's single acquire deadline).
    /// Defaults to `false` (unchanged legacy behavior). Never replays logical writes.
    pub fn with_validate_on_checkout(mut self, enabled: bool) -> Self {
        self.validate_on_checkout = enabled;
        self
    }

    /// Bounds the number of idle connections probed per checkout when `validate_on_checkout`
    /// is enabled (default: `2`, clamped to `>= 1`). Prevents unbounded probe storms.
    pub fn with_max_checkout_probes(mut self, max_probes: usize) -> Self {
        self.max_checkout_probes = max_probes.max(1);
        self
    }

    /// Bounded read-only readiness probe (`SELECT 1`) on the `ReadOnly` sub-pool under one
    /// deadline (`acquire_timeout_ms`). Never sends or replays logical writes. Discards the
    /// session on failure; returns a clean idle session to the pool on success. The deadline covers
    /// the reset of the session too: if only that is late, the probe succeeds and the session is closed.
    pub fn probe(&self) -> Result<(), DbError> {
        self.probe_with_timeout_opt(None)
    }

    /// Bounded read-only readiness probe (`SELECT 1`) on the `ReadOnly` sub-pool under one
    /// explicit deadline (`timeout_ms`, in `1..=3600000`), as `probe`.
    pub fn probe_with_timeout(&self, timeout_ms: u64) -> Result<(), DbError> {
        if timeout_ms == 0 || timeout_ms > MAX_ACQUIRE_TIMEOUT_MS {
            return Err(DbError::Misuse("probe timeout_ms must be between 1 and 3600000".to_string()));
        }
        self.probe_with_timeout_opt(Some(Duration::from_millis(timeout_ms)))
    }

    fn probe_with_timeout_opt(&self, timeout_override: Option<Duration>) -> Result<(), DbError> {
        let timeout = match timeout_override {
            Some(d) => d,
            None => self.handle.inner.sub(OpenMode::ReadOnly).acquire_timeout,
        };
        let deadline = Instant::now().checked_add(timeout);
        let (mut lease, already_probed) = self.acquire_inner(OpenMode::ReadOnly, Some(deadline))?;
        lease.reset_by = deadline;
        if !already_probed {
            lease.conn().probe_idle(deadline)?;
        }
        Ok(())
    }

    pub fn schema(&self) -> &str {
        self.handle.inner.backend.schema()
    }

    pub fn is_closed(&self) -> bool {
        self.handle.inner.read.is_closed() && self.handle.inner.write.is_closed()
    }

    /// Marks the pool closed, wakes all waiters with `DbError::Closed`, and closes all idle
    /// connections. Outstanding leases are discarded when dropped.
    pub fn shutdown(&self) {
        self.handle.inner.shutdown();
    }

    /// Returns a point-in-time snapshot of pool counters and occupancy.
    pub fn stats(&self) -> PgPoolStats {
        let (r_opens, r_reuses, r_discards, r_timeouts, r_rejects, active_read, idle_read, opening_read) = {
            let s = lock_unpoisoned(&self.handle.inner.read.state);
            (s.opens, s.reuses, s.discards, s.wait_timeouts, s.waiter_rejects, s.active, s.idle.len(), s.opening)
        };
        let (w_opens, w_reuses, w_discards, w_timeouts, w_rejects, active_write, idle_write, opening_write) = {
            let s = lock_unpoisoned(&self.handle.inner.write.state);
            (s.opens, s.reuses, s.discards, s.wait_timeouts, s.waiter_rejects, s.active, s.idle.len(), s.opening)
        };
        PgPoolStats {
            opens: r_opens.saturating_add(w_opens),
            reuses: r_reuses.saturating_add(w_reuses),
            discards: r_discards.saturating_add(w_discards),
            wait_timeouts: r_timeouts.saturating_add(w_timeouts),
            waiter_rejects: r_rejects.saturating_add(w_rejects),
            active_read,
            active_write,
            idle_read,
            idle_write,
            opening_read,
            opening_write,
        }
    }

    /// Returns a point-in-time snapshot of per-role contention and outcome telemetry.
    ///
    /// Separate from `stats()` so existing `PgPoolStats` consumers remain unchanged.
    /// Each sub-pool snapshot is taken under its own lock; counters remain consistent with
    /// `stats()` when observed at quiescence.
    pub fn metrics(&self) -> PgPoolMetrics {
        PgPoolMetrics {
            read: self.handle.inner.read.role_metrics(),
            write: self.handle.inner.write.role_metrics(),
        }
    }

    fn acquire(&self, mode: OpenMode) -> Result<PgLease, DbError> {
        self.acquire_inner(mode, None).map(|(lease, _)| lease)
    }

    fn acquire_inner(
        &self,
        mode: OpenMode,
        deadline_override: Option<Option<Instant>>,
    ) -> Result<(PgLease, bool), DbError> {
        let inner = self.handle.inner.clone();
        let validate = self.validate_on_checkout;
        let max_probes = self.max_checkout_probes.max(1);
        let deadline = {
            let sub = inner.sub(mode);
            if sub.max_conns == 0 {
                return Err(DbError::Misuse(match mode {
                    OpenMode::ReadOnly => "read pool is disabled (max_read_conns == 0)".to_string(),
                    OpenMode::ReadWrite => "write pool is disabled (max_write_conns == 0)".to_string(),
                }));
            }
            match deadline_override {
                Some(dl) => dl,
                None => Instant::now().checked_add(sub.acquire_timeout),
            }
        };

        let mut probes_done: usize = 0;
        loop {
            let slot = {
                let sub = inner.sub(mode);
                let mut wait_started: Option<Instant> = None;
                let mut timed_out = false;
                let mut to_drop: Vec<PgConn> = Vec::new();
                let mut state = lock_unpoisoned(&sub.state);
                let decision = loop {
                    // Observe monotonic time inside the mutex on every iteration (including iteration 1)
                    // so `deadline_expired` reflects the state actually seen under the lock.
                    let now = Instant::now();
                    let deadline_expired = timed_out || deadline.is_some_and(|dl| now >= dl);

                    // Check shutdown and deadline precedence via the proved acquisition policy before
                    // inspecting or mutating `state.idle`.
                    match acquire_disposition(
                        state.closed,
                        deadline_expired,
                        false,
                        (state.active + state.opening) as u64,
                        sub.max_conns as u64,
                        wait_started.is_some(),
                        state.waiters as u64,
                        sub.max_waiters as u64,
                    ) {
                        AcquireAction::ReturnClosed => {
                            finish_wait(&mut state, &mut wait_started, now);
                            state.wake_closed = state.wake_closed.saturating_add(1);
                            break Err(DbError::Closed);
                        }
                        AcquireAction::ReturnTimeout => {
                            finish_wait(&mut state, &mut wait_started, now);
                            state.timeouts_queue = state.timeouts_queue.saturating_add(1);
                            state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                            state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                            sub.cv.notify_one();
                            break Err(DbError::Timeout);
                        }
                        _ => {}
                    }

                    // Prefer the most recently used clean, non-expired idle session.
                    // When opt-in checkout validation has hit its probe cap, stop inspecting
                    // idle sessions to prevent unbounded probe storms and fall through to OpenNew.
                    let mut found: Option<(PgConn, Ready)> = None;
                    if !(validate && probes_done >= max_probes) {
                        while let Some(entry) = state.idle.pop() {
                            let fresh = sub.max_idle > Duration::ZERO
                                && now.saturating_duration_since(entry.idle_since) < sub.max_idle;
                            if reuse_disposition(
                                entry.conn.wire_status(),
                                entry.conn.in_transaction(),
                                entry.conn.is_tainted(),
                                entry.conn.is_wire_broken(),
                                state.closed,
                                entry.conn.mode() == mode,
                                fresh,
                            ) == ReuseAction::Reuse
                            {
                                found = Some((entry.conn, entry.ready));
                                break;
                            }
                            state.discards = state.discards.saturating_add(1);
                            to_drop.push(entry.conn);
                        }
                    }

                    // Execute the proved acquisition disposition strictly without duplicating guards.
                    match acquire_disposition(
                        state.closed,
                        deadline_expired,
                        found.is_some(),
                        (state.active + state.opening) as u64,
                        sub.max_conns as u64,
                        wait_started.is_some(),
                        state.waiters as u64,
                        sub.max_waiters as u64,
                    ) {
                        AcquireAction::ReturnClosed => {
                            if let Some((conn, _)) = found {
                                to_drop.push(conn);
                            }
                            finish_wait(&mut state, &mut wait_started, now);
                            state.wake_closed = state.wake_closed.saturating_add(1);
                            break Err(DbError::Closed);
                        }
                        AcquireAction::ReturnTimeout => {
                            if let Some((conn, ready)) = found {
                                state.idle.push(IdleConn { conn, idle_since: now, ready });
                            }
                            finish_wait(&mut state, &mut wait_started, now);
                            state.timeouts_queue = state.timeouts_queue.saturating_add(1);
                            state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                            state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                            sub.cv.notify_one();
                            break Err(DbError::Timeout);
                        }
                        AcquireAction::TakeIdle => {
                            let (conn, ready) = found.expect("TakeIdle requires a clean idle connection");
                            finish_wait(&mut state, &mut wait_started, now);
                            state.active += 1;
                            if validate {
                                break Ok(Slot::ValidateIdle(conn, ready));
                            } else {
                                state.reuses = state.reuses.saturating_add(1);
                                state.wake_idle_hit = state.wake_idle_hit.saturating_add(1);
                                break Ok(Slot::Reused(conn));
                            }
                        }
                        AcquireAction::OpenNew => {
                            finish_wait(&mut state, &mut wait_started, now);
                            // An idle session that a caller out of probes did not look at holds a slot too.
                            if state.active + state.opening + state.idle.len() >= sub.max_conns {
                                if let Some(entry) = state.idle.pop() {
                                    state.discards = state.discards.saturating_add(1);
                                    to_drop.push(entry.conn);
                                }
                            }
                            state.opening += 1;
                            break Ok(Slot::NeedOpen);
                        }
                        AcquireAction::RejectQueueFull => {
                            state.waiter_rejects = state.waiter_rejects.saturating_add(1);
                            state.rejects_queue_full = state.rejects_queue_full.saturating_add(1);
                            break Err(DbError::QueueFull);
                        }
                        AcquireAction::Wait => {
                            // At hard cap: join bounded waiters queue (counting each waiting
                            // acquisition at most once across spurious wakeups or retries).
                            if wait_started.is_none() {
                                state.waiters += 1;
                                if state.waiters > state.peak_waiters {
                                    state.peak_waiters = state.waiters;
                                }
                                state.wait_count = state.wait_count.saturating_add(1);
                                wait_started = Some(now);
                            }

                            if let Some(dl) = deadline {
                                let cur = Instant::now();
                                if cur >= dl {
                                    finish_wait(&mut state, &mut wait_started, cur);
                                    state.timeouts_queue = state.timeouts_queue.saturating_add(1);
                                    state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                                    state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                                    sub.cv.notify_one();
                                    break Err(DbError::Timeout);
                                }
                                let (g, exp) = wait_timeout_unpoisoned(&sub.cv, state, dl - cur);
                                state = g;
                                timed_out = exp;
                            } else {
                                state = wait_unpoisoned(&sub.cv, state);
                            }
                        }
                    }
                };
                drop(state);
                // Close any expired/dirty idle connections outside the mutex.
                drop(to_drop);
                decision?
            };

            match slot {
                Slot::Reused(conn) => {
                    return Ok((PgLease { inner, mode, conn: Some(conn), reset_by: None }, false));
                }
                Slot::ValidateIdle(mut conn, ready) => {
                    let mut retry = false;
                    let outcome: Result<Option<PgConn>, DbError> = {
                        let sub = inner.sub(mode);
                        let mut guard = ActiveGuard { sub, armed: true };
                        let probe_res = if sub.is_closed() {
                            Err(DbError::Closed)
                        } else if deadline.is_some_and(|dl| Instant::now() >= dl) {
                            Err(DbError::Timeout)
                        } else {
                            conn.probe_idle(deadline)
                        };
                        let mut to_drop: Option<PgConn> = None;
                        let r: Result<Option<PgConn>, DbError> = {
                            let mut state = lock_unpoisoned(&sub.state);
                            guard.armed = false;
                            let now = Instant::now();
                            let expired = deadline.is_some_and(|dl| now >= dl);
                            match probe_res {
                                Ok(()) => {
                                    if state.closed {
                                        state.active -= 1;
                                        state.discards = state.discards.saturating_add(1);
                                        state.wake_closed = state.wake_closed.saturating_add(1);
                                        sub.cv.notify_all();
                                        to_drop = Some(conn);
                                        Err(DbError::Closed)
                                    } else if expired {
                                        state.active -= 1;
                                        state.timeouts_queue = state.timeouts_queue.saturating_add(1);
                                        state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                                        state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                                        if sub.max_idle > Duration::ZERO && conn.is_idle_clean() {
                                            state.idle.push(IdleConn { conn, idle_since: now, ready });
                                        } else {
                                            state.discards = state.discards.saturating_add(1);
                                            to_drop = Some(conn);
                                        }
                                        sub.cv.notify_one();
                                        Err(DbError::Timeout)
                                    } else if conn.is_idle_clean() && conn.mode() == mode {
                                        state.reuses = state.reuses.saturating_add(1);
                                        state.wake_idle_hit = state.wake_idle_hit.saturating_add(1);
                                        Ok(Some(conn))
                                    } else {
                                        state.active -= 1;
                                        state.discards = state.discards.saturating_add(1);
                                        sub.cv.notify_one();
                                        to_drop = Some(conn);
                                        retry = true;
                                        Ok(None)
                                    }
                                }
                                Err(DbError::Closed) => {
                                    state.active -= 1;
                                    state.discards = state.discards.saturating_add(1);
                                    state.wake_closed = state.wake_closed.saturating_add(1);
                                    sub.cv.notify_all();
                                    to_drop = Some(conn);
                                    Err(DbError::Closed)
                                }
                                Err(DbError::Timeout) => {
                                    state.active -= 1;
                                    if state.closed {
                                        state.discards = state.discards.saturating_add(1);
                                        state.wake_closed = state.wake_closed.saturating_add(1);
                                        sub.cv.notify_all();
                                        to_drop = Some(conn);
                                        Err(DbError::Closed)
                                    } else {
                                        state.timeouts_queue = state.timeouts_queue.saturating_add(1);
                                        state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                                        state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                                        if !conn.is_tainted()
                                            && sub.max_idle > Duration::ZERO
                                            && conn.is_idle_clean()
                                        {
                                            state.idle.push(IdleConn { conn, idle_since: now, ready });
                                        } else {
                                            state.discards = state.discards.saturating_add(1);
                                            to_drop = Some(conn);
                                        }
                                        sub.cv.notify_one();
                                        Err(DbError::Timeout)
                                    }
                                }
                                Err(_) => {
                                    state.active -= 1;
                                    state.discards = state.discards.saturating_add(1);
                                    to_drop = Some(conn);
                                    if state.closed {
                                        state.wake_closed = state.wake_closed.saturating_add(1);
                                        sub.cv.notify_all();
                                        Err(DbError::Closed)
                                    } else if expired {
                                        state.timeouts_queue = state.timeouts_queue.saturating_add(1);
                                        state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                                        state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                                        sub.cv.notify_one();
                                        Err(DbError::Timeout)
                                    } else {
                                        sub.cv.notify_one();
                                        retry = true;
                                        Ok(None)
                                    }
                                }
                            }
                        };
                        drop(to_drop);
                        r
                    };
                    if retry {
                        probes_done = probes_done.saturating_add(1);
                        continue;
                    }
                    let conn = outcome?.expect("non-retry Ok returns validated connection");
                    return Ok((PgLease { inner, mode, conn: Some(conn), reset_by: None }, true));
                }
                Slot::NeedOpen => {
                    let res: Result<PgConn, DbError> = {
                        let sub = inner.sub(mode);
                        let mut guard = OpeningGuard { sub, armed: true };
                        let open_start = Instant::now();
                        let opened = PgConn::open_session_with_deadline(
                            inner.backend.config(),
                            inner.backend.addrs(),
                            mode,
                            false,
                            deadline,
                        );
                        let open_elapsed_ns = dur_ns(Instant::now().saturating_duration_since(open_start));
                        let mut to_drop: Option<PgConn> = None;
                        let r = {
                            let mut state = lock_unpoisoned(&sub.state);
                            guard.armed = false;
                            state.opening -= 1;
                            state.open_ns = state.open_ns.saturating_add(open_elapsed_ns);
                            match opened {
                                Ok(conn) => {
                                    state.opens = state.opens.saturating_add(1);
                                    let conn_idle_clean = is_idle_clean(
                                        conn.wire_status(),
                                        conn.in_transaction(),
                                        conn.is_tainted(),
                                        conn.is_wire_broken(),
                                    ) && conn.mode() == mode;
                                    let deadline_expired = deadline.is_some_and(|dl| Instant::now() >= dl);
                                    match post_open_disposition(
                                        state.closed,
                                        deadline_expired,
                                        conn_idle_clean,
                                    ) {
                                        PostOpenAction::ReturnClosedDiscard => {
                                            state.discards = state.discards.saturating_add(1);
                                            state.wake_closed = state.wake_closed.saturating_add(1);
                                            sub.cv.notify_all();
                                            to_drop = Some(conn);
                                            Err(DbError::Closed)
                                        }
                                        PostOpenAction::ReturnTimeoutDiscard => {
                                            state.timeouts_open = state.timeouts_open.saturating_add(1);
                                            state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                                            state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                                            if conn_idle_clean && sub.max_idle > Duration::ZERO {
                                                state.idle.push(IdleConn { conn, idle_since: Instant::now(), ready: Ready::NeverLeased });
                                            } else {
                                                state.discards = state.discards.saturating_add(1);
                                                to_drop = Some(conn);
                                            }
                                            sub.cv.notify_one();
                                            Err(DbError::Timeout)
                                        }
                                        PostOpenAction::ReturnCorruptDiscard => {
                                            state.discards = state.discards.saturating_add(1);
                                            state.open_errors = state.open_errors.saturating_add(1);
                                            sub.cv.notify_one();
                                            to_drop = Some(conn);
                                            Err(DbError::Io("newly opened session is not idle clean".to_string()))
                                        }
                                        PostOpenAction::HandOff => {
                                            state.active += 1;
                                            state.wake_opened = state.wake_opened.saturating_add(1);
                                            Ok(conn)
                                        }
                                    }
                                }
                                Err(e) => {
                                    if state.closed {
                                        state.wake_closed = state.wake_closed.saturating_add(1);
                                        sub.cv.notify_all();
                                        Err(DbError::Closed)
                                    } else if matches!(e, DbError::Timeout) {
                                        state.timeouts_open = state.timeouts_open.saturating_add(1);
                                        state.wait_timeouts = state.wait_timeouts.saturating_add(1);
                                        state.wake_timed_out = state.wake_timed_out.saturating_add(1);
                                        sub.cv.notify_one();
                                        Err(e)
                                    } else {
                                        state.open_errors = state.open_errors.saturating_add(1);
                                        sub.cv.notify_one();
                                        Err(e)
                                    }
                                }
                            }
                        };
                        drop(to_drop);
                        r
                    };
                    return Ok((PgLease { inner, mode, conn: Some(res?), reset_by: None }, false));
                }
            }
        }
    }

    /// Acquires a `ReadOnly` lease and starts a pinned `REPEATABLE READ READ ONLY` snapshot.
    pub fn snapshot(&self) -> Result<PooledSnapshot, DbError> {
        let mut lease = self.acquire(OpenMode::ReadOnly)?;
        if let Err(e) = lease.conn().begin(TxMode::Read) {
            return Err(e);
        }
        Ok(PooledSnapshot { lease })
    }

    /// Reads one keyset page on a pooled `ReadOnly` session.
    pub fn read_page(
        &self, table: &str, fields: &[(&str, PageType)], key: &[u8; 16], after: i64, limit: u16,
    ) -> Result<Vec<Vec<Value>>, DbError> {
        let prepared = prepare_page(self.schema(), table, fields, key, after, limit)?;
        let mut lease = self.acquire(OpenMode::ReadOnly)?;
        exec_page_on(lease.conn(), prepared)
    }

    /// Read a bounded keyset prefix with the same projection and unique key as `read_page`.
    /// Resume at `ReplayNext::More(after)` on the same snapshot for a consistent replay.
    pub fn read_replay(
        &self, table: &str, fields: &[(&str, PageType)], key: &[u8; 16], after: i64, limits: ReplayLimits,
    ) -> Result<ReplayPage, ReplayError> {
        let replay = prepare_replay(self.handle.inner.backend.config(), table, fields, key, after, limits)?;
        let mut lease = self.acquire(OpenMode::ReadOnly)?;
        exec_replay_on(lease.conn(), replay)
    }

    /// Looks up one row on a pooled `ReadOnly` session.
    pub fn lookup(
        &self, table: &str, key_name: &str, key: LookupKey, fields: &[(&str, Column)],
    ) -> Result<Option<Vec<Value>>, DbError> {
        let prepared = prepare_lookup(self.schema(), table, key_name, key, fields, false)?;
        let mut lease = self.acquire(OpenMode::ReadOnly)?;
        exec_lookup_on(lease.conn(), prepared)
    }

    /// One page of keys of rows that have come due, in key order, on a pooled `ReadOnly` session.
    pub fn due_keys(&self, table: &str, due: &DueKeys) -> Result<Vec<[u8; 16]>, DbError> {
        let prepared = prepare_due(self.schema(), table, due)?;
        let mut lease = self.acquire(OpenMode::ReadOnly)?;
        exec_due_on(lease.conn(), prepared)
    }

    /// Inserts one native row on a pooled `ReadWrite` session.
    pub fn insert_native(
        &self, table: &str, fields: &[(&str, Column)], row: &[NativeValue],
    ) -> Result<(), DbError> {
        let prepared = prepare_insert_native(self.schema(), table, fields, row)?;
        let mut lease = self.acquire(OpenMode::ReadWrite)?;
        exec_insert_native_on(lease.conn(), prepared)
    }

    /// Acquires an exclusive `ReadWrite` lease and begins a `READ COMMITTED READ WRITE`
    /// transaction without taking the schema-wide advisory lock.
    ///
    /// Callers may lock typed rows via `lock_row`, stage a versioned append via
    /// `stage_versioned`, or execute a paired append via `commit_pair`. Every method consumes
    /// `self` so a failed step cannot leave a committable handle.
    pub fn guard_append(&self) -> Result<PooledAppendGuard, DbError> {
        let mut lease = self.acquire(OpenMode::ReadWrite)?;
        if let Err(e) = lease.conn().begin_write_unlocked() {
            return Err(e);
        }
        Ok(PooledAppendGuard { lease })
    }

    /// Stages a stream-scoped versioned append + projection on a pooled `ReadWrite` session.
    pub fn stage_versioned(
        &self, namespace: &str, key: &[u8; 16], expected: i32,
        stream: VersionedRelation, rows: &[&[NativeValue]],
        projection: VersionedRelation, state: &[NativeValue],
    ) -> Result<PooledPendingAppend, AppendError> {
        let stream_name = stream.table.to_string();
        let projection_name = projection.table.to_string();
        let prepared = prepare_versioned(
            self.schema(), namespace, key, expected, stream, rows, projection, state,
        )?;
        let mut lease = self.acquire(OpenMode::ReadWrite)?;
        exec_versioned_on(lease.conn(), prepared, false, None)?;
        Ok(PooledPendingAppend {
            lease,
            key: *key,
            stream: stream_name,
            projection: projection_name,
        })
    }
}

/// One pooled `REPEATABLE READ READ ONLY` snapshot.
///
/// Calling `finish()` commits the read-only transaction and returns the clean session to the
/// pool. Dropping without calling `finish()` attempts a `ROLLBACK`; the session is returned
/// only if rollback succeeds and leaves it idle (`'I'`), and is otherwise discarded.
pub struct PooledSnapshot {
    lease: PgLease,
}

impl PooledSnapshot {
    pub fn finish(mut self) -> Result<(), DbError> {
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r
    }

    pub fn read_page(
        &mut self, table: &str, fields: &[(&str, PageType)], key: &[u8; 16], after: i64, limit: u16,
    ) -> Result<Vec<Vec<Value>>, DbError> {
        let prepared = prepare_page(self.lease.conn().schema_name(), table, fields, key, after, limit)?;
        exec_page_on(self.lease.conn(), prepared)
    }

    /// Read a bounded keyset prefix with the same projection and unique key as `read_page`.
    /// Resume at `ReplayNext::More(after)` on the same snapshot for a consistent replay.
    pub fn read_replay(
        &mut self, table: &str, fields: &[(&str, PageType)], key: &[u8; 16], after: i64, limits: ReplayLimits,
    ) -> Result<ReplayPage, ReplayError> {
        let replay = prepare_replay(self.lease.inner.backend.config(), table, fields, key, after, limits)?;
        exec_replay_on(self.lease.conn(), replay)
    }

    pub fn lookup(
        &mut self, table: &str, key_name: &str, key: LookupKey, fields: &[(&str, Column)],
    ) -> Result<Option<Vec<Value>>, DbError> {
        let prepared = prepare_lookup(self.lease.conn().schema_name(), table, key_name, key, fields, false)?;
        exec_lookup_on(self.lease.conn(), prepared)
    }

    /// Count matching rows independently of page size inside this pinned snapshot.
    pub fn count_matching(&mut self, table: &str, filter: &ProjectionFilter) -> Result<i64, DbError> {
        exec_count_matching_on(self.lease.conn(), table, filter)
    }

    /// Read at most 64 matching rows ordered ascending by the first column inside this snapshot.
    pub fn read_matching(
        &mut self, table: &str, fields: &[(&str, Column)],
        filter: &ProjectionFilter, offset: i64, limit: u16,
    ) -> Result<Vec<Vec<Value>>, DbError> {
        exec_read_matching_on(self.lease.conn(), table, fields, filter, offset, limit)
    }
}

/// Holds typed row locks in an exclusive pooled `READ COMMITTED READ WRITE` transaction
/// before the stream-scoped advisory lock.
///
/// Every method consumes `self` so no failed step can leave a committable handle. Tenant/schema
/// scope always comes from the leased connection's validated schema, never from caller strings.
/// Dropping an uncommitted guard attempts a `ROLLBACK`; the session returns to the pool only if
/// it is provably clean and idle (`'I'`).
pub struct PooledAppendGuard {
    lease: PgLease,
}

impl PooledAppendGuard {
    /// Locks at most one row `FOR UPDATE` inside this transaction. A duplicate match returns
    /// `DbError::Corrupt` and discards the session.
    pub fn lock_row(
        mut self, table: &str, key_name: &str, key: LookupKey, fields: &[(&str, Column)],
    ) -> Result<(Self, Option<Vec<Value>>), DbError> {
        let prepared = prepare_lookup(
            self.lease.conn().schema_name(), table, key_name, key, fields, true,
        )?;
        let row = exec_lookup_on(self.lease.conn(), prepared)?;
        Ok((self, row))
    }

    /// Stages a stream-scoped versioned append + projection, transferring the lease to
    /// `PooledPendingAppend`.
    pub fn stage_versioned(
        mut self, namespace: &str, key: &[u8; 16], expected: i32,
        stream: VersionedRelation, rows: &[&[NativeValue]],
        projection: VersionedRelation, state: &[NativeValue],
    ) -> Result<PooledPendingAppend, AppendError> {
        let stream_name = stream.table.to_string();
        let projection_name = projection.table.to_string();
        let prepared = prepare_versioned(
            self.lease.conn().schema_name(), namespace, key, expected, stream, rows, projection, state,
        )?;
        exec_versioned_on(self.lease.conn(), prepared, true, None)?;
        Ok(PooledPendingAppend {
            lease: self.lease,
            key: *key,
            stream: stream_name,
            projection: projection_name,
        })
    }

    /// Stages one unprojected companion event BEFORE the primary batch, transferring the lease
    /// to `PooledPendingAppend`.
    pub fn stage_after(
        mut self, namespace: &str, key: &[u8; 16], expected: i32,
        stream: VersionedRelation, rows: &[&[NativeValue]],
        projection: VersionedRelation, state: &[NativeValue], first: CompanionAppend,
    ) -> Result<PooledPendingAppend, AppendError> {
        let (stream_name, projection_name) = exec_stage_after_on(
            self.lease.conn(), namespace, key, expected, stream, rows, projection, state, first,
        )?;
        Ok(PooledPendingAppend {
            lease: self.lease,
            key: *key,
            stream: stream_name,
            projection: projection_name,
        })
    }

    /// Appends exactly one event to an unprojected stream under the guard's row locks.
    pub fn commit_event(
        mut self, namespace: &str, stream: VersionedRelation, event: CompanionAppend,
    ) -> Result<(), AppendError> {
        let schema = self.lease.conn().schema_name().to_string();
        let prepared = prepare_single_event(&schema, namespace, stream, event)?;
        exec_single_event_in_tx_on(self.lease.conn(), prepared)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r?;
        Ok(())
    }

    /// Changes 1 to 64 rows of one ordinary table by their unique key, all or none. `Conflict` if a
    /// row is missing or is no longer as `only_if` and `at_most` say.
    ///
    /// On any commit error (including a lost/ambiguous reply), the lease is discarded and the
    /// commit is never auto-retried.
    pub fn commit_rows(mut self, table: &str, key: &str, changes: &[RowChange]) -> Result<(), AppendError> {
        let prepared = prepare_rows(self.lease.conn().schema_name(), table, key, changes)?;
        exec_rows_in_tx_on(self.lease.conn(), prepared)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r?;
        Ok(())
    }

    /// Atomically locks both stream names in ascending UUID order, stages the primary batch
    /// and projection, executes the dependent insert and companion event, and commits.
    ///
    /// On any commit error (including a lost/ambiguous reply), the lease is discarded and the
    /// commit is never auto-retried.
    pub fn commit_pair(
        mut self, namespace: &str, key: &[u8; 16], expected: i32,
        stream: VersionedRelation, rows: &[&[NativeValue]],
        projection: VersionedRelation, state: &[NativeValue],
        dependent: DependentInsert, second: CompanionAppend,
    ) -> Result<(), AppendError> {
        let schema = self.lease.conn().schema_name().to_string();
        let (versioned, insert, companion) = prepare_pair(
            &schema, namespace, key, expected, stream, rows, projection, state, dependent, second, None,
        )?;
        exec_pair_on(self.lease.conn(), versioned, insert, companion)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r?;
        Ok(())
    }

    /// As `commit_pair`, with exactly two sequential events in the companion stream.
    pub fn commit_pair_two(
        mut self, namespace: &str, key: &[u8; 16], expected: i32,
        stream: VersionedRelation, rows: &[&[NativeValue]],
        projection: VersionedRelation, state: &[NativeValue],
        dependent: DependentInsert, second: CompanionAppend, followup: &[NativeValue],
    ) -> Result<(), AppendError> {
        let schema = self.lease.conn().schema_name().to_string();
        let (versioned, insert, companion) = prepare_pair(
            &schema, namespace, key, expected, stream, rows, projection, state, dependent, second, Some(followup),
        )?;
        exec_pair_on(self.lease.conn(), versioned, insert, companion)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r?;
        Ok(())
    }

    /// Exactly three events in one log, in caller order. The two outer streams each update one
    /// projection and release their own dependents.
    pub fn commit_three(
        mut self, namespace: &str, stream: VersionedRelation, first: ProjectedCleanup,
        middle: CompanionAppend, last: ProjectedCleanup,
    ) -> Result<(), AppendError> {
        exec_commit_three_on(self.lease.conn(), namespace, stream, first, middle, last)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r?;
        Ok(())
    }

    /// Create two projected streams, one dependent row and a final unprojected stream in one
    /// transaction.
    pub fn create_three(
        mut self, namespace: &str, stream: VersionedRelation,
        first: NewProjection, second: NewProjection, dependent: DependentInsert,
        last: CompanionAppend,
    ) -> Result<(), AppendError> {
        exec_create_three_on(self.lease.conn(), namespace, stream, first, second, dependent, last)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r?;
        Ok(())
    }

    /// Create one or two projected batches, an unprojected stream, then link them from one
    /// existing stream in the first projection relation.
    pub fn create_linked(
        mut self, namespace: &str, stream: VersionedRelation, first: NewProjection,
        dependent: Option<DependentInsert>, second: Option<(NewProjection, DependentInsert)>,
        companion: CompanionAppend, source: CompanionAppend, updated: &[NativeValue],
    ) -> Result<(), AppendError> {
        exec_create_linked_on(
            self.lease.conn(), namespace, stream, first, dependent, second, companion, source, updated,
        )?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r?;
        Ok(())
    }

    /// Explicitly rolls back the guarded transaction. A healthy idle session returns to the
    /// pool; otherwise it is discarded.
    pub fn rollback(mut self) -> Result<(), DbError> {
        let r = self.lease.conn().rollback();
        if r.is_err() {
            self.lease.discard();
        }
        r
    }
}

/// Opt-in experimental commit outcome distinguishing acknowledged commit, definite non-commit,
/// and unknown post-send outcome requiring reconciliation.
///
/// Separate from `Result<(), DbError>` so all existing `PgPool` / `PooledPendingAppend` APIs
/// remain completely unchanged.
pub enum PooledCommitOutcome {
    /// Server acknowledged `COMMIT` with `CommandComplete("COMMIT")` and `ReadyForQuery('I')`
    /// over an unbroken wire.
    Committed,
    /// Definite non-commit: `COMMIT` was never sent (`PreCommit`), or the server explicitly
    /// answered `COMMIT` with `CommandComplete("ROLLBACK")` or `ErrorResponse` + `ReadyForQuery('I')`
    /// over an unbroken wire, with an SQLSTATE that does not leave the outcome open (see `Unknown`).
    NotCommitted(DbError),
    /// `COMMIT` send was attempted and the outcome could not be proved (lost reply, EOF, timeout,
    /// corrupt/unexpected tag, broken wire, non-idle `ReadyForQuery`, or an `ErrorResponse` with
    /// SQLSTATE 40003, 08*, 57P* or XX*). The pooled session is
    /// discarded, never auto-retried, and callers must reconcile by reading durable state back.
    Unknown {
        error: DbError,
        requires_reconciliation: bool,
    },
}

/// A staged versioned append holding a pooled `ReadWrite` lease.
///
/// Dropping without calling `commit()`, `commit_with_insert()`, `commit_with_cleanup()`, or
/// `rollback()` attempts a `ROLLBACK`; the session is returned only if rollback succeeds and
/// leaves it idle (`'I'`), and is otherwise discarded.
pub struct PooledPendingAppend {
    lease: PgLease,
    key: [u8; 16],
    stream: String,
    projection: String,
}

impl PooledPendingAppend {
    /// Executes exactly one dependent insert into a distinct relation and commits.
    ///
    /// Consumes `self` even on local validation failure. On any commit error (including a
    /// lost/ambiguous reply), the lease is discarded and never auto-retried.
    pub fn commit_with_insert(
        mut self, table: &str, fields: &[(&str, Column)], row: &[NativeValue],
    ) -> Result<(), DbError> {
        if table == self.stream || table == self.projection {
            return Err(DbError::Misuse("dependent insert requires a distinct relation".to_string()));
        }
        let prepared = prepare_insert_native(
            self.lease.conn().schema_name(), table, fields, row,
        )?;
        exec_insert_in_tx_on(self.lease.conn(), prepared)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r
    }

    /// Removes an exact number of dependent rows owned by the primary stream and commits.
    ///
    /// Consumes `self` even on local validation failure. On any commit error (including a
    /// lost/ambiguous reply), the lease is discarded and never auto-retried.
    pub fn commit_with_cleanup(
        mut self, table: &str, owner: &str, other: (&str, Column), expected: u8,
    ) -> Result<(), DbError> {
        let prepared = prepare_cleanup(
            self.lease.conn().schema_name(), &self.stream, &self.projection, &self.key,
            table, owner, other, expected,
        )?;
        exec_delete_owned_in_tx_on(self.lease.conn(), prepared)?;
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r
    }

    pub fn commit(mut self) -> Result<(), DbError> {
        let r = self.lease.conn().commit();
        self.lease.apply_commit_result(&r);
        r
    }

    /// Opt-in experimental commit returning explicit `PooledCommitOutcome` evidence classified
    /// by the proved `pool_policy::classify_commit_outcome` policy.
    ///
    /// Performs zero automatic retries and discards the session on both `NotCommitted` and
    /// `Unknown` (returning it to idle only when `commit_outcome_reuse` yields `Reuse`).
    pub fn commit_with_evidence(mut self) -> PooledCommitOutcome {
        let (outcome, error, reuse) = self.lease.conn().commit_with_evidence();
        let checked_reuse = commit_outcome_reuse(
            outcome,
            self.lease.conn().wire_status(),
            self.lease.conn().is_wire_broken(),
        );
        self.lease.apply_commit_reuse(if reuse == ReuseAction::Reuse && checked_reuse == ReuseAction::Reuse {
            ReuseAction::Reuse
        } else {
            ReuseAction::Discard
        });
        match outcome {
            CommitOutcome::Committed => PooledCommitOutcome::Committed,
            CommitOutcome::NotCommitted => PooledCommitOutcome::NotCommitted(
                error.unwrap_or_else(|| DbError::Io("COMMIT did not commit".to_string())),
            ),
            CommitOutcome::Unknown => PooledCommitOutcome::Unknown {
                error: error.unwrap_or_else(|| {
                    DbError::Io("COMMIT outcome is unknown; reconciliation required".to_string())
                }),
                requires_reconciliation: commit_outcome_requires_reconciliation(outcome),
            },
        }
    }

    pub fn rollback(mut self) -> Result<(), DbError> {
        let r = self.lease.conn().rollback();
        if r.is_err() {
            self.lease.discard();
        }
        r
    }
}
