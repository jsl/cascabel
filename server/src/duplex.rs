//! Opt-in JSON framing for a separately authorized WebSocket transport.
//! SecureBuilder::duplex opts a route into this protocol on the existing reactor.
use cascabel_json::{decode, Json};
use cascabel_ws::{
    close_payload, parse_close, parse_header, server_frame, unmask, Assembler, Close, Event,
    Parsed, CLOSE_NORMAL, CLOSE_POLICY, OP_CLOSE, OP_PING, OP_PONG, OP_TEXT,
};

/// One frame per call. Discard exactly the returned byte count. On NeedMore
/// retain the incomplete frame. On Close send the bytes once and stop reading.
pub enum Action {
    NeedMore,
    Continue,
    Message(Json),
    Pong(Vec<u8>),
    Close(u16, Vec<u8>),
    Ended,
}

/// A complete, bounded data message that cannot be decoded as JSON text.
/// Protocol violations and invalid UTF-8 always close at the framing layer.
pub enum RejectedMessage {
    InvalidJson,
    Binary,
}

pub struct JsonPeer {
    assembler: Assembler,
    ended: bool,
}

impl JsonPeer {
    pub fn new() -> Self {
        Self {
            assembler: Assembler::new(crate::ws::MAX_CLIENT_MESSAGE),
            ended: false,
        }
    }

    fn stop(&mut self, code: u16) -> Action {
        self.ended = true;
        Action::Close(code, server_frame(OP_CLOSE, &close_payload(code)))
    }

    /// The caller owns a bounded read buffer and enforces idle and write deadlines.
    /// A parsed JSON value is untrusted input, never admission evidence.
    pub fn receive(&mut self, bytes: &[u8]) -> (usize, Action) {
        let (used, result) = self.read_message(bytes);
        (used, result.unwrap_or_else(|_| self.stop(CLOSE_POLICY)))
    }

    fn read_message(&mut self, bytes: &[u8]) -> (usize, Result<Action, RejectedMessage>) {
        if self.ended {
            return (0, Ok(Action::Ended));
        }
        let header = match parse_header(bytes, crate::ws::MAX_CLIENT_MESSAGE as u64, true) {
            Parsed::Incomplete => return (0, Ok(Action::NeedMore)),
            Parsed::Refused(code) => return (0, Ok(self.stop(code))),
            Parsed::Frame(h) => h,
        };
        let end = header.size + header.len as usize;
        if end > bytes.len() {
            return (0, Ok(Action::NeedMore));
        }
        let data = unmask(&bytes[header.size..end], header.mask, 0);
        let action = match self.assembler.push(&header, data) {
            Event::Partial => Action::Continue,
            Event::Fail(code) => self.stop(code),
            Event::Control(OP_PING, payload) => Action::Pong(server_frame(OP_PONG, &payload)),
            Event::Control(OP_CLOSE, payload) => match parse_close(&payload) {
                Close::Bad(code) => self.stop(code),
                _ => self.stop(CLOSE_NORMAL),
            },
            Event::Control(_, _) => Action::Continue,
            Event::Message(OP_TEXT, payload) => match decode(&payload) {
                Ok(value) => Action::Message(value),
                Err(_) => return (end, Err(RejectedMessage::InvalidJson)),
            },
            Event::Message(_, _) => return (end, Err(RejectedMessage::Binary)),
        };
        (end, Ok(action))
    }

    /// Send one complete application JSON value without an SSE wrapper.
    pub fn reply(&self, json: &[u8]) -> Option<Vec<u8>> {
        if self.ended || decode(json).is_err() {
            return None;
        }
        Some(server_frame(OP_TEXT, json))
    }
}

/// A refusal terminates this peer. Public explanations must contain only public data.
pub enum Refusal {
    /// Close silently with an application code (4000 through 4999).
    Close(u16),
    Policy,
    Public {
        code: u16,
        json: Vec<u8>,
    },
}

pub enum Reply {
    Send(Vec<u8>),
    Finish(Vec<u8>),
}

type Step = Result<Reply, Refusal>;

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};

type Guard = Box<dyn FnOnce() -> Result<(), Refusal> + Send>;
type Outcome = Result<Option<Reply>, Refusal>;
enum Input {
    Before(Guard),
    Frame(Json),
    Rejected(RejectedMessage),
    Notice(Vec<u8>),
}
type Handler = Box<dyn FnMut(Input) -> Outcome + Send>;

/// Receivers must recheck access before turning a signal into a wire reply.
#[derive(Clone)]
pub struct Notify(Arc<Mutex<Mailbox>>);

#[derive(Debug, PartialEq, Eq)]
pub enum NotifyError {
    Closed,
    TooLarge,
    Full,
}

struct Mailbox {
    queue: std::collections::VecDeque<Vec<u8>>,
    wake: Option<Arc<OwnedFd>>,
    full: bool,
}

/// An endpoint belongs to exactly one peer. It never addresses a socket by fd.
impl Notify {
    pub fn send(&self, signal: &[u8]) -> Result<(), NotifyError> {
        if signal.len() > 4096 {
            return Err(NotifyError::TooLarge);
        }
        let mut inbox = self.0.lock().map_err(|_| NotifyError::Closed)?;
        let wake = inbox.wake.as_ref().ok_or(NotifyError::Closed)?.clone();
        if inbox.full {
            return Err(NotifyError::Full);
        }
        let empty = inbox.queue.is_empty();
        let result = if inbox.queue.len() >= 16 {
            inbox.full = true;
            Err(NotifyError::Full)
        } else {
            inbox.queue.push_back(signal.to_vec());
            Ok(())
        };
        drop(inbox);
        if empty || result.is_err() {
            let _ = std::os::linux::write(wake.as_raw_fd() as u32, &1u64.to_le_bytes());
        }
        result
    }
}

struct Inbox(Arc<Mutex<Mailbox>>);
impl Inbox {
    fn close(&self) {
        if let Ok(mut inbox) = self.0.lock() {
            inbox.wake = None;
            inbox.queue.clear();
        }
    }
}
impl Drop for Inbox {
    fn drop(&mut self) {
        self.close();
    }
}

/// Fixed number of microsecond latency histogram buckets.
pub const LATENCY_BUCKETS: usize = 10;

/// Upper bounds in microseconds for buckets 0..9; bucket 9 captures > 250_000 us.
const LATENCY_BOUNDS_US: [u64; LATENCY_BUCKETS - 1] = [
    100, 250, 500, 1_000, 2_500, 5_000, 15_000, 50_000, 250_000,
];

fn latency_bucket_index(us: u64) -> usize {
    let mut i = 0usize;
    while i < LATENCY_BOUNDS_US.len() {
        if us <= LATENCY_BOUNDS_US[i] {
            return i;
        }
        i += 1;
    }
    LATENCY_BUCKETS - 1
}

/// Snapshot of a fixed-bucket microsecond latency histogram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatencyHistogram {
    pub count: u64,
    pub total_us: u64,
    pub max_us: u64,
    pub buckets: [u64; LATENCY_BUCKETS],
}

struct LatencyTracker {
    count: AtomicU64,
    total_us: AtomicU64,
    max_us: AtomicU64,
    buckets: [AtomicU64; LATENCY_BUCKETS],
}

impl LatencyTracker {
    fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
            total_us: AtomicU64::new(0),
            max_us: AtomicU64::new(0),
            buckets: [
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
            ],
        }
    }

    fn record(&self, d: Duration) {
        let us = d.as_micros().min(u64::MAX as u128) as u64;
        self.count.fetch_add(1, Ordering::Relaxed);
        self.total_us.fetch_add(us, Ordering::Relaxed);
        self.buckets[latency_bucket_index(us)].fetch_add(1, Ordering::Relaxed);
        let mut cur = self.max_us.load(Ordering::Relaxed);
        while us > cur {
            match self
                .max_us
                .compare_exchange_weak(cur, us, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    fn snapshot(&self) -> LatencyHistogram {
        let mut buckets = [0u64; LATENCY_BUCKETS];
        let mut i = 0usize;
        while i < LATENCY_BUCKETS {
            buckets[i] = self.buckets[i].load(Ordering::Relaxed);
            i += 1;
        }
        LatencyHistogram {
            count: self.count.load(Ordering::Relaxed),
            total_us: self.total_us.load(Ordering::Relaxed),
            max_us: self.max_us.load(Ordering::Relaxed),
            buckets,
        }
    }
}

/// Point-in-time snapshot of `DuplexMetrics`. No per-user labels.
/// At quiescence: `attempted == admitted + refused`,
/// `admitted == completed + timed_out + cancelled + failed`,
/// and `active == 0 && queued == 0 && deferred == 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuplexSnapshot {
    pub attempted: u64,
    pub admitted: u64,
    pub active: u64,
    pub queued: u64,
    pub refused: u64,
    pub timed_out: u64,
    pub cancelled: u64,
    pub failed: u64,
    pub completed: u64,
    pub deferred: u64,
    pub deferred_total: u64,
    pub enqueue_to_start: LatencyHistogram,
    pub execution: LatencyHistogram,
    pub socket_delivery: LatencyHistogram,
}

impl DuplexSnapshot {
    /// Returns true iff exact conservation holds at quiescence.
    pub fn is_conserved(&self) -> bool {
        self.attempted == self.admitted + self.refused
            && self.admitted == self.completed + self.timed_out + self.cancelled + self.failed
            && self.active == 0
            && self.queued == 0
            && self.deferred == 0
    }
}

/// Fixed-size, lock-free bounded observability counters and latency histograms
/// for duplex worker pools and sessions. Opt-in; zero overhead when unattached.
pub struct DuplexMetrics {
    attempted: AtomicU64,
    admitted: AtomicU64,
    active: AtomicU64,
    queued: AtomicU64,
    refused: AtomicU64,
    timed_out: AtomicU64,
    cancelled: AtomicU64,
    failed: AtomicU64,
    completed: AtomicU64,
    deferred: AtomicU64,
    deferred_total: AtomicU64,
    enqueue_to_start: LatencyTracker,
    execution: LatencyTracker,
    socket_delivery: LatencyTracker,
}

impl DuplexMetrics {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            attempted: AtomicU64::new(0),
            admitted: AtomicU64::new(0),
            active: AtomicU64::new(0),
            queued: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            timed_out: AtomicU64::new(0),
            cancelled: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            completed: AtomicU64::new(0),
            deferred: AtomicU64::new(0),
            deferred_total: AtomicU64::new(0),
            enqueue_to_start: LatencyTracker::new(),
            execution: LatencyTracker::new(),
            socket_delivery: LatencyTracker::new(),
        })
    }

    pub fn snapshot(&self) -> DuplexSnapshot {
        DuplexSnapshot {
            attempted: self.attempted.load(Ordering::Relaxed),
            admitted: self.admitted.load(Ordering::Relaxed),
            active: self.active.load(Ordering::Relaxed),
            queued: self.queued.load(Ordering::Relaxed),
            refused: self.refused.load(Ordering::Relaxed),
            timed_out: self.timed_out.load(Ordering::Relaxed),
            cancelled: self.cancelled.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            completed: self.completed.load(Ordering::Relaxed),
            deferred: self.deferred.load(Ordering::Relaxed),
            deferred_total: self.deferred_total.load(Ordering::Relaxed),
            enqueue_to_start: self.enqueue_to_start.snapshot(),
            execution: self.execution.snapshot(),
            socket_delivery: self.socket_delivery.snapshot(),
        }
    }
}

const OUTCOME_OPEN: u8 = 0;
const OUTCOME_COMPLETED: u8 = 1;
const OUTCOME_TIMED_OUT: u8 = 2;
const OUTCOME_CANCELLED: u8 = 3;
const OUTCOME_FAILED: u8 = 4;

fn finish_outcome(metrics: &DuplexMetrics, outcome: &AtomicU8, state: u8) {
    if outcome
        .compare_exchange(OUTCOME_OPEN, state, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        match state {
            OUTCOME_COMPLETED => {
                metrics.completed.fetch_add(1, Ordering::Relaxed);
            }
            OUTCOME_TIMED_OUT => {
                metrics.timed_out.fetch_add(1, Ordering::Relaxed);
            }
            OUTCOME_CANCELLED => {
                metrics.cancelled.fetch_add(1, Ordering::Relaxed);
            }
            OUTCOME_FAILED => {
                metrics.failed.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

type Completion = (Handler, Outcome, Option<Instant>);

struct SlotGuard(Arc<AtomicUsize>);
impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

enum SubmitError {
    Full(Handler),
    Disconnected(Handler),
}

struct Job {
    step: Handler,
    value: Input,
    done: SyncSender<Completion>,
    cancelled: Arc<AtomicBool>,
    wake: Arc<OwnedFd>,
    expires: Instant,
    slot: SlotGuard,
    metrics: Option<Arc<DuplexMetrics>>,
    enqueued_at: Option<Instant>,
    outcome: Arc<AtomicU8>,
}

struct Pending {
    done: Receiver<Completion>,
    cancelled: Arc<AtomicBool>,
    expires: Instant,
    metrics: Option<Arc<DuplexMetrics>>,
    outcome: Arc<AtomicU8>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(m) = &self.metrics {
            finish_outcome(m, &self.outcome, OUTCOME_CANCELLED);
        }
    }
}

/// Shared, fixed-size worker pool. Capacity counts queued plus executing
/// callbacks. There is no wait for capacity and no inline fallback.
#[derive(Clone)]
pub struct Workers {
    queue: SyncSender<Job>,
    used: Arc<AtomicUsize>,
    capacity: usize,
    timeout: Duration,
    metrics: Option<Arc<DuplexMetrics>>,
}

impl Workers {
    pub fn new(threads: usize, capacity: usize, timeout: Duration) -> std::io::Result<Self> {
        if threads == 0
            || threads > 64
            || capacity < threads
            || capacity > 4096
            || timeout.is_zero()
            || timeout > Duration::from_secs(30)
        {
            return Err(std::io::Error::new(
                ErrorKind::InvalidInput,
                "invalid duplex worker limits",
            ));
        }
        let (queue, rx) = sync_channel::<Job>(capacity);
        let jobs = Arc::new(Mutex::new(rx));
        let used = Arc::new(AtomicUsize::new(0));
        for _ in 0..threads {
            let jobs = jobs.clone();
            std::thread::Builder::new().spawn(move || loop {
                let next = match jobs.lock() {
                    Ok(rx) => rx.recv(),
                    Err(_) => break,
                };
                let Ok(mut job) = next else {
                    break;
                };
                let slot = job.slot;
                let now = Instant::now();
                if let Some(m) = &job.metrics {
                    m.queued.fetch_sub(1, Ordering::Relaxed);
                }
                if job.cancelled.load(Ordering::Acquire) {
                    if let Some(m) = &job.metrics {
                        finish_outcome(m, &job.outcome, OUTCOME_CANCELLED);
                    }
                    drop(slot);
                    continue;
                }
                if now >= job.expires {
                    if let Some(m) = &job.metrics {
                        finish_outcome(m, &job.outcome, OUTCOME_TIMED_OUT);
                    }
                    drop(slot);
                    continue;
                }
                let start_at = if let Some(m) = &job.metrics {
                    if let Some(enq) = job.enqueued_at {
                        m.enqueue_to_start.record(now.saturating_duration_since(enq));
                    }
                    m.active.fetch_add(1, Ordering::Relaxed);
                    Some(now)
                } else {
                    None
                };
                let result = (job.step)(job.value);
                let completed_at = if let (Some(m), Some(started)) = (&job.metrics, start_at) {
                    let done_at = Instant::now();
                    m.execution.record(done_at.saturating_duration_since(started));
                    m.active.fetch_sub(1, Ordering::Relaxed);
                    let terminal = if done_at >= job.expires {
                        OUTCOME_TIMED_OUT
                    } else if job.cancelled.load(Ordering::Acquire) {
                        OUTCOME_CANCELLED
                    } else {
                        OUTCOME_COMPLETED
                    };
                    finish_outcome(m, &job.outcome, terminal);
                    Some(done_at)
                } else {
                    None
                };
                drop(slot);
                if job.done.try_send((job.step, result, completed_at)).is_ok() {
                    // Keep this specific reactor's descriptor alive through the write.
                    let _ = std::os::linux::write(job.wake.as_raw_fd() as u32, &1u64.to_le_bytes());
                }
            })?;
        }
        Ok(Self {
            queue,
            used,
            capacity,
            timeout,
            metrics: None,
        })
    }

    /// Attach opt-in bounded observability counters and latency histograms.
    pub fn with_metrics(mut self, metrics: &Arc<DuplexMetrics>) -> Self {
        self.metrics = Some(metrics.clone());
        self
    }

    /// Number of jobs reserved, queued or executing.
    pub fn in_flight(&self) -> usize {
        self.used.load(Ordering::Acquire).min(self.capacity)
    }

    fn has_capacity(&self) -> bool {
        self.used.load(Ordering::Acquire) < self.capacity
    }

    fn try_reserve(&self) -> Option<SlotGuard> {
        if self.used.fetch_add(1, Ordering::AcqRel) >= self.capacity {
            self.used.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(SlotGuard(self.used.clone()))
    }

    fn submit(
        &self,
        step: Handler,
        value: Input,
        wake: Arc<OwnedFd>,
        limit: Instant,
        metrics: Option<&Arc<DuplexMetrics>>,
    ) -> Result<Pending, SubmitError> {
        let Some(slot) = self.try_reserve() else {
            if let Some(m) = metrics {
                m.attempted.fetch_add(1, Ordering::Relaxed);
                m.refused.fetch_add(1, Ordering::Relaxed);
            }
            return Err(SubmitError::Full(step));
        };
        self.submit_reserved(slot, step, value, wake, limit, metrics)
    }

    fn submit_reserved(
        &self,
        slot: SlotGuard,
        step: Handler,
        value: Input,
        wake: Arc<OwnedFd>,
        limit: Instant,
        metrics: Option<&Arc<DuplexMetrics>>,
    ) -> Result<Pending, SubmitError> {
        let enqueued_at = metrics.map(|_| Instant::now());
        let now = enqueued_at.unwrap_or_else(Instant::now);
        let expires = limit.min(now + self.timeout);
        let (tx, done) = sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let outcome = Arc::new(AtomicU8::new(OUTCOME_OPEN));
        let job_metrics = metrics.cloned();
        if let Some(m) = &job_metrics {
            m.attempted.fetch_add(1, Ordering::Relaxed);
            // Increment queued before try_send so a fast worker cannot underflow it.
            m.queued.fetch_add(1, Ordering::Relaxed);
        }
        let job = Job {
            step,
            value,
            done: tx,
            wake,
            expires,
            cancelled: cancelled.clone(),
            slot,
            metrics: job_metrics.clone(),
            enqueued_at,
            outcome: outcome.clone(),
        };
        match self.queue.try_send(job) {
            Ok(()) => {
                if let Some(m) = &job_metrics {
                    m.admitted.fetch_add(1, Ordering::Relaxed);
                }
                Ok(Pending {
                    done,
                    cancelled,
                    expires,
                    metrics: job_metrics,
                    outcome,
                })
            }
            Err(TrySendError::Full(job)) => {
                if let Some(m) = &job.metrics {
                    m.queued.fetch_sub(1, Ordering::Relaxed);
                    m.refused.fetch_add(1, Ordering::Relaxed);
                }
                Err(SubmitError::Full(job.step))
            }
            Err(TrySendError::Disconnected(job)) => {
                if let Some(m) = &job.metrics {
                    m.queued.fetch_sub(1, Ordering::Relaxed);
                    m.refused.fetch_add(1, Ordering::Relaxed);
                }
                Err(SubmitError::Disconnected(job.step))
            }
        }
    }
}

/// Unless on_workers is selected, all callbacks run on the reactor thread and must be
/// bounded and nonblocking. Capture only owned, per-peer state. Each command
/// must check its current authorization in the application.
pub struct Session {
    inbox: Option<Inbox>,
    guards: std::collections::VecDeque<Guard>,
    recover: bool,
    defer_before_first: bool,
    step: Option<Handler>,
    workers: Option<Workers>,
    overload_reply: Option<Vec<u8>>,
    admission_overload_reply: Option<Vec<u8>>,
    reply_limit: Option<usize>,
    metrics: Option<Arc<DuplexMetrics>>,
    pub(crate) admitted: bool,
}

impl Session {
    pub fn new<First: 'static, Evidence: Send + 'static, Message: 'static>(
        first: fn(Json) -> Result<First, Refusal>,
        admit: impl FnOnce(First) -> Result<(Evidence, Vec<u8>), Refusal> + Send + 'static,
        message: fn(Json) -> Result<Message, Refusal>,
        dispatch: impl FnMut(&mut Evidence, Message) -> Step + Send + 'static,
    ) -> Self {
        Self::build(
            first,
            move |value, _| admit(value),
            message,
            dispatch,
            |_, _| Err(Refusal::Policy),
            None,
            None,
        )
    }

    /// Server-only signals share the same evidence and serial ordering as
    /// commands. The admission callback may register the per-peer handle.
    pub fn notified<First: 'static, Evidence: Send + 'static, Message: 'static>(
        first: fn(Json) -> Result<First, Refusal>,
        admit: impl FnOnce(First, Notify) -> Result<(Evidence, Vec<u8>), Refusal> + Send + 'static,
        message: fn(Json) -> Result<Message, Refusal>,
        dispatch: impl FnMut(&mut Evidence, Message) -> Step + Send + 'static,
        notify: impl FnMut(&mut Evidence, Vec<u8>) -> Step + Send + 'static,
    ) -> Self {
        Self::with_rejections(first, admit, message, dispatch, notify, None)
    }

    /// Opt in to per-peer handling of complete binary or malformed JSON
    /// messages after admission. Bound repeat errors in application state.
    pub fn with_rejections<First: 'static, Evidence: Send + 'static, Message: 'static>(
        first: fn(Json) -> Result<First, Refusal>,
        admit: impl FnOnce(First, Notify) -> Result<(Evidence, Vec<u8>), Refusal> + Send + 'static,
        message: fn(Json) -> Result<Message, Refusal>,
        dispatch: impl FnMut(&mut Evidence, Message) -> Step + Send + 'static,
        notify: impl FnMut(&mut Evidence, Vec<u8>) -> Step + Send + 'static,
        rejected: Option<fn(&mut Evidence, RejectedMessage) -> Step>,
    ) -> Self {
        let handle = Notify(Arc::new(Mutex::new(Mailbox {
            queue: std::collections::VecDeque::new(),
            wake: None,
            full: false,
        })));
        Self::build(
            first,
            move |value, handle| admit(value, handle.ok_or(Refusal::Policy)?),
            message,
            dispatch,
            notify,
            Some(handle),
            rejected,
        )
    }

    fn build<First: 'static, Evidence: Send + 'static, Message: 'static>(
        first: fn(Json) -> Result<First, Refusal>,
        admit: impl FnOnce(First, Option<Notify>) -> Result<(Evidence, Vec<u8>), Refusal>
            + Send
            + 'static,
        message: fn(Json) -> Result<Message, Refusal>,
        mut dispatch: impl FnMut(&mut Evidence, Message) -> Step + Send + 'static,
        mut notify: impl FnMut(&mut Evidence, Vec<u8>) -> Step + Send + 'static,
        handle: Option<Notify>,
        rejected: Option<fn(&mut Evidence, RejectedMessage) -> Step>,
    ) -> Self {
        let mut pending = Some((admit, handle.clone()));
        let mut evidence = None;
        let step = move |input| {
            if let Input::Before(check) = input {
                check()?;
                return Ok(None);
            }
            if let Some((authorize, target)) = pending.take() {
                let Input::Frame(value) = input else {
                    return Err(Refusal::Policy);
                };
                let (principal, ready) = authorize(first(value)?, target)?;
                evidence = Some(principal);
                Ok(Some(Reply::Send(ready)))
            } else {
                let principal = evidence.as_mut().ok_or(Refusal::Policy)?;
                match input {
                    Input::Before(_) => Err(Refusal::Policy),
                    Input::Frame(value) => dispatch(principal, message(value)?).map(Some),
                    Input::Rejected(reason) => {
                        rejected.ok_or(Refusal::Policy)?(principal, reason).map(Some)
                    }
                    Input::Notice(signal) => notify(principal, signal).map(Some),
                }
            }
        };
        Self {
            step: Some(Box::new(step)),
            workers: None,
            overload_reply: None,
            admission_overload_reply: None,
            reply_limit: None,
            metrics: None,
            admitted: false,
            recover: rejected.is_some(),
            defer_before_first: false,
            guards: std::collections::VecDeque::new(),
            inbox: handle.map(|h| Inbox(h.0)),
        }
    }

    /// Run once after the upgrade flushes, before reading any application
    /// frames. Checks run in registration order on the configured executor.
    /// Success grants no identity and emits no frame.
    pub fn before_first(
        mut self,
        check: impl FnOnce() -> Result<(), Refusal> + Send + 'static,
    ) -> Self {
        self.guards.push_back(Box::new(check));
        self
    }

    /// Run first-message admission and command dispatch off the reactor.
    /// Each connection retains exclusive ownership of its protocol state.
    pub fn on_workers(mut self, pool: &Workers) -> Self {
        self.workers = Some(pool.clone());
        self
    }

    /// Opt in to an explicit, bounded JSON overload reply when the worker pool
    /// is full after admission. The rejected frame is neither executed nor
    /// replayed and the connection stays open. Invalid or oversized JSON
    /// (> 4096 bytes or > max_event_bytes or > reply_limit) fails closed with code 1008.
    pub fn on_overload(mut self, json: Vec<u8>) -> Self {
        self.overload_reply = Some(json);
        self
    }

    /// Opt in to an explicit, bounded public JSON overload reply when the
    /// worker pool is full on a pre-admission client frame. The rejected frame
    /// is neither executed nor replayed, admission evidence is not granted,
    /// the immutable five-second admission deadline from connection open still
    /// applies, and the connection stays open so the client can back off and
    /// retry authentication. This does not cover `before_first` checks (which
    /// fail closed with code 1011 unless `defer_before_first_on_overload` is
    /// also enabled) and does not affect post-admission frames (use
    /// `on_overload` for those). Invalid or oversized JSON (> 4096 bytes or
    /// > max_event_bytes or > reply_limit) fails closed with code 1008.
    pub fn on_admission_overload(mut self, json: Vec<u8>) -> Self {
        self.admission_overload_reply = Some(json);
        self
    }

    /// Opt in to deferring `before_first` check dispatch when the worker pool
    /// is full instead of closing immediately with code 1011. While deferred,
    /// the guard remains queued, no client frames are read or decoded, and
    /// dispatch is retried when capacity frees (at most every 2 ms). The
    /// immutable five-second admission deadline from connection open still
    /// applies and closes with code 1008 if the pool remains saturated, without
    /// ever bypassing `before_first`. Defaults to false (existing behavior).
    pub fn defer_before_first_on_overload(mut self) -> Self {
        self.defer_before_first = true;
        self
    }

    /// Override the private JSON response limit for this session only.
    /// Accepts 1 through 262144 bytes and returns None outside that range.
    /// Incoming messages, public refusals, overload replies and shared events
    /// retain their limits (capped by max_event_bytes, 4096, and reply_limit).
    pub fn with_reply_limit(mut self, bytes: usize) -> Option<Self> {
        if bytes == 0 || bytes > 262144 {
            return None;
        }
        self.reply_limit = Some(bytes);
        Some(self)
    }

    /// Attach opt-in bounded observability counters and latency histograms to
    /// this session. Overrides any metrics attached to `Workers` when set.
    pub fn with_metrics(mut self, metrics: &Arc<DuplexMetrics>) -> Self {
        self.metrics = Some(metrics.clone());
        self
    }
}

pub(crate) struct Start {
    pub accept: Vec<u8>,
    pub session: Session,
    pub config: crate::PushConfig,
    pub permit: crate::Subscription,
}

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Exactly one bounded output batch in flight. An incomplete write cannot
/// defer its deadline. While blocked the reactor removes read interest.
pub(crate) struct Peer {
    _permit: crate::Subscription,
    session: Session,
    pending: Option<Pending>,
    prefer_frame: bool,
    notice_retry_at: Option<Instant>,
    guard_retry_at: Option<Instant>,
    codec: JsonPeer,
    input: Vec<u8>,
    output: Vec<u8>,
    pos: usize,
    closing: bool,
    idle: Duration,
    heartbeat: Duration,
    write: Duration,
    max_reply: usize,
    max_refusal: usize,
    opened: Instant,
    heard: Instant,
    sent: Instant,
    /// When the last ping was queued.
    asked: Instant,
    queued: Instant,
    metrics: Option<Arc<DuplexMetrics>>,
    delivery_since: Option<Instant>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        if self.notice_retry_at.take().is_some() {
            if let Some(m) = &self.metrics {
                m.deferred.fetch_sub(1, Ordering::Relaxed);
            }
        }
        if self.guard_retry_at.take().is_some() {
            if let Some(m) = &self.metrics {
                m.deferred.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
}

impl Peer {
    pub fn new(start: Start, input: Vec<u8>, now: Instant) -> Self {
        let cfg = start.config;
        let max_reply = start
            .session
            .reply_limit
            .unwrap_or(cfg.max_event_bytes.min(65536));
        let max_refusal = cfg.max_event_bytes.min(4096).min(max_reply);
        let metrics = start
            .session
            .metrics
            .clone()
            .or_else(|| start.session.workers.as_ref().and_then(|w| w.metrics.clone()));
        let duration =
            |millis, fallback| Duration::from_millis(if millis == 0 { fallback } else { millis });
        Self {
            _permit: start.permit,
            session: start.session,
            pending: None,
            prefer_frame: false,
            notice_retry_at: None,
            guard_retry_at: None,
            codec: JsonPeer::new(),
            input,
            output: crate::ws::switching_head(&start.accept),
            pos: 0,
            closing: false,
            idle: duration(cfg.ws_idle_ms, 45000),
            heartbeat: duration(cfg.heartbeat_ms, 15000),
            write: duration(cfg.write_timeout_ms, 5000),
            max_reply,
            max_refusal,
            opened: now,
            heard: now,
            sent: now,
            asked: now,
            queued: now,
            metrics,
            delivery_since: None,
        }
    }

    fn set_notice_retry(&mut self, at: Option<Instant>) {
        let was = self.notice_retry_at.is_some();
        self.notice_retry_at = at;
        let now_set = at.is_some();
        if let Some(m) = &self.metrics {
            if !was && now_set {
                m.deferred.fetch_add(1, Ordering::Relaxed);
                m.deferred_total.fetch_add(1, Ordering::Relaxed);
            } else if was && !now_set {
                m.deferred.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    fn set_guard_retry(&mut self, at: Option<Instant>) {
        let was = self.guard_retry_at.is_some();
        self.guard_retry_at = at;
        let now_set = at.is_some();
        if let Some(m) = &self.metrics {
            if !was && now_set {
                m.deferred.fetch_add(1, Ordering::Relaxed);
                m.deferred_total.fetch_add(1, Ordering::Relaxed);
            } else if was && !now_set {
                m.deferred.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    pub fn writing(&self) -> bool {
        self.pos < self.output.len()
    }

    pub fn close_sent(&self) -> bool {
        self.closing && !self.writing()
    }

    fn close(&mut self, code: u16) {
        self.output
            .extend_from_slice(&server_frame(OP_CLOSE, &close_payload(code)));
        self.pending = None;
        self.session.inbox = None;
        self.set_notice_retry(None);
        self.set_guard_retry(None);
        self.closing = true;
    }

    pub(crate) fn deferring_guard(&self) -> bool {
        self.guard_retry_at.is_some()
    }

    #[allow(dead_code)]
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        if self.writing() || self.pending.is_some() {
            return None;
        }
        match (self.notice_retry_at, self.guard_retry_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn notified(&self) -> bool {
        self.session.inbox.as_ref().is_some_and(|box_| {
            box_.0
                .lock()
                .map(|q| q.full || !q.queue.is_empty())
                .unwrap_or(true)
        })
    }

    fn notice(&mut self, wake: &Arc<OwnedFd>, now: Instant, notice_deferred: &mut bool) -> bool {
        if !self.session.admitted || *notice_deferred {
            return false;
        }
        let Some(inbox) = &self.session.inbox else {
            return false;
        };
        if let Some(pool) = &self.session.workers {
            // Check mailbox state without popping first so a full worker pool
            // never races with Notify::send against the bounded 16-item cap.
            let state = inbox.0.lock().ok().map(|q| (q.full, q.queue.is_empty()));
            match state {
                None | Some((true, _)) => {
                    self.set_notice_retry(None);
                    self.queued = now;
                    self.close(1011);
                    return true;
                }
                Some((false, true)) => {
                    self.set_notice_retry(None);
                    return false;
                }
                Some((false, false)) => {}
            }
            if let Some(retry_at) = self.notice_retry_at {
                if !pool.has_capacity() && now < retry_at {
                    *notice_deferred = true;
                    return false;
                }
            }
            let Some(slot) = pool.try_reserve() else {
                self.set_notice_retry(Some(now + Duration::from_millis(2)));
                *notice_deferred = true;
                return false;
            };
            let result = inbox.0.lock().ok().and_then(|mut q| {
                if q.full {
                    None
                } else {
                    Some(q.queue.pop_front())
                }
            });
            self.queued = now;
            match result {
                None => {
                    drop(slot);
                    self.set_notice_retry(None);
                    self.close(1011);
                }
                Some(None) => {
                    drop(slot);
                    self.set_notice_retry(None);
                    return false;
                }
                Some(Some(signal)) => {
                    self.set_notice_retry(None);
                    self.dispatch_with_slot(Input::Notice(signal), wake, Some(slot));
                }
            }
            return true;
        }
        let result = inbox.0.lock().ok().and_then(|mut q| {
            if q.full {
                None
            } else {
                Some(q.queue.pop_front())
            }
        });
        self.queued = now;
        match result {
            None => self.close(1011),
            Some(None) => return false,
            Some(Some(signal)) => {
                self.set_notice_retry(None);
                self.dispatch_with_slot(Input::Notice(signal), wake, None);
            }
        }
        true
    }

    fn bounded_overload_frame(&self, json: &[u8]) -> Option<Vec<u8>> {
        if json.len() > self.max_refusal {
            return None;
        }
        self.codec.reply(json)
    }

    fn overload_frame(&self) -> Option<Vec<u8>> {
        let json = self.session.overload_reply.as_deref()?;
        self.bounded_overload_frame(json)
    }

    fn dispatch(&mut self, value: Input, wake: &Arc<OwnedFd>) {
        self.dispatch_with_slot(value, wake, None);
    }

    fn dispatch_with_slot(
        &mut self,
        value: Input,
        wake: &Arc<OwnedFd>,
        slot: Option<SlotGuard>,
    ) {
        if !self.session.admitted {
            if let Some(inbox) = &self.session.inbox {
                if let Ok(mut state) = inbox.0.lock() {
                    state.wake = Some(wake.clone());
                }
            }
        }
        self.prefer_frame = matches!(&value, Input::Notice(_));
        let Some(mut step) = self.session.step.take() else {
            self.close(CLOSE_POLICY);
            return;
        };
        if let Some(pool) = &self.session.workers {
            let mut limit = self.heard + self.idle;
            if !self.session.admitted {
                limit = limit.min(self.opened + Duration::from_secs(5));
            }
            let is_client_msg = matches!(&value, Input::Frame(_) | Input::Rejected(_));
            let is_frame = matches!(&value, Input::Frame(_));
            let mref = self.metrics.as_ref();
            let submitted = match slot {
                Some(reserved) => {
                    pool.submit_reserved(reserved, step, value, wake.clone(), limit, mref)
                }
                None => pool.submit(step, value, wake.clone(), limit, mref),
            };
            match submitted {
                Ok(pending) => {
                    self.pending = Some(pending);
                }
                Err(SubmitError::Full(step)) => {
                    self.session.step = Some(step);
                    let configured_overload = if self.session.admitted && is_client_msg {
                        self.session.overload_reply.as_deref()
                    } else if !self.session.admitted && is_frame {
                        self.session.admission_overload_reply.as_deref()
                    } else {
                        None
                    };
                    if let Some(json) = configured_overload {
                        if let Some(frame) = self.bounded_overload_frame(json) {
                            if !self.writing() {
                                self.output = frame;
                                self.pos = 0;
                                return;
                            }
                            if self.output.len() + frame.len() <= self.max_refusal {
                                self.output.extend_from_slice(&frame);
                                return;
                            }
                            self.close(1011);
                            return;
                        }
                        self.close(CLOSE_POLICY);
                        return;
                    }
                    self.close(1011);
                }
                Err(SubmitError::Disconnected(step)) => {
                    self.session.step = Some(step);
                    self.close(1011);
                }
            }
        } else {
            let (result, completed_at) = if let Some(m) = &self.metrics {
                m.attempted.fetch_add(1, Ordering::Relaxed);
                m.admitted.fetch_add(1, Ordering::Relaxed);
                m.enqueue_to_start.record(Duration::ZERO);
                m.active.fetch_add(1, Ordering::Relaxed);
                let start_at = Instant::now();
                let res = step(value);
                let done_at = Instant::now();
                m.execution.record(done_at.saturating_duration_since(start_at));
                m.active.fetch_sub(1, Ordering::Relaxed);
                m.completed.fetch_add(1, Ordering::Relaxed);
                (res, Some(done_at))
            } else {
                (step(value), None)
            };
            self.session.step = Some(step);
            self.answer(result);
            if self.writing() {
                self.delivery_since = completed_at;
            }
        }
    }

    fn answer(&mut self, result: Outcome) {
        match result {
            Ok(None) => {}
            Ok(Some(reply)) => {
                self.session.admitted = true;
                let finish = matches!(reply, Reply::Finish(_));
                let bytes = match reply {
                    Reply::Send(b) | Reply::Finish(b) => b,
                };
                if bytes.len() <= self.max_reply {
                    if let Some(frame) = self.codec.reply(&bytes) {
                        self.output = frame;
                        if finish {
                            self.close(CLOSE_NORMAL);
                        }
                        return;
                    }
                }
                self.close(CLOSE_POLICY);
            }
            Err(Refusal::Close(code)) if (4000..=4999).contains(&code) => self.close(code),
            Err(Refusal::Public { code, json })
                if (4000..=4999).contains(&code) && json.len() <= self.max_refusal =>
            {
                if let Some(frame) = self.codec.reply(&json) {
                    self.output = frame;
                    self.close(code);
                } else {
                    self.close(CLOSE_POLICY);
                }
            }
            Err(_) => self.close(CLOSE_POLICY),
        }
    }

    pub fn shutdown(&mut self, now: Instant) {
        if !self.closing {
            if !self.writing() {
                self.queued = now;
            }
            self.close(cascabel_ws::CLOSE_GOING_AWAY);
        }
    }

    /// Return true to retire this peer. The bounded turn also limits work
    /// from a client continuously writing small or fragmented messages.
    pub fn drive(&mut self, stream: &mut TcpStream, readable: bool, wake: &Arc<OwnedFd>) -> bool {
        let mut chunk = [0u8; 4096];
        let mut notice_deferred = false;
        for _ in 0..32 {
            let now = Instant::now();
            if self.writing() {
                match write_step(
                    stream,
                    &self.output,
                    &mut self.pos,
                    self.queued,
                    self.write,
                    now,
                ) {
                    Some(true) => {}
                    Some(false) => return false,
                    None => return true,
                }
                if self.writing() {
                    continue;
                }
                if let Some(since) = self.delivery_since.take() {
                    if let Some(m) = &self.metrics {
                        m.socket_delivery.record(now.saturating_duration_since(since));
                    }
                }
                if self.closing {
                    return true;
                }
                self.output.clear();
                self.pos = 0;
                self.sent = now;
            }
            if !self.session.admitted && now.duration_since(self.opened) >= Duration::from_secs(5) {
                self.queued = now;
                self.close(CLOSE_POLICY);
                continue;
            }
            if now.duration_since(self.heard) >= self.idle {
                self.shutdown(now);
                continue;
            }
            if let Some(wait) = &self.pending {
                self.queued = now;
                let expired = now >= wait.expires;
                match wait.done.try_recv() {
                    Ok((step, result, completed_at)) => {
                        self.pending = None;
                        self.session.step = Some(step);
                        self.answer(result);
                        if self.writing() {
                            self.delivery_since = completed_at;
                        }
                    }
                    Err(TryRecvError::Empty) if expired => {
                        if let Some(m) = &wait.metrics {
                            finish_outcome(m, &wait.outcome, OUTCOME_TIMED_OUT);
                        }
                        self.close(1011);
                    }
                    Err(TryRecvError::Empty) => return false,
                    Err(TryRecvError::Disconnected) => {
                        if let Some(m) = &wait.metrics {
                            finish_outcome(m, &wait.outcome, OUTCOME_FAILED);
                        }
                        self.close(1011);
                    }
                }
                continue;
            }
            if !self.session.guards.is_empty() {
                if self.session.defer_before_first {
                    if let Some(pool) = &self.session.workers {
                        if let Some(retry_at) = self.guard_retry_at {
                            if !pool.has_capacity() && now < retry_at {
                                return false;
                            }
                        }
                        let Some(slot) = pool.try_reserve() else {
                            self.set_guard_retry(Some(now + Duration::from_millis(2)));
                            return false;
                        };
                        self.set_guard_retry(None);
                        if let Some(check) = self.session.guards.pop_front() {
                            self.queued = now;
                            self.dispatch_with_slot(Input::Before(check), wake, Some(slot));
                            continue;
                        }
                        drop(slot);
                    }
                }
                if let Some(check) = self.session.guards.pop_front() {
                    self.queued = now;
                    self.dispatch(Input::Before(check), wake);
                    continue;
                }
            }
            if !self.prefer_frame && self.notice(wake, now, &mut notice_deferred) {
                continue;
            }
            let (used, result) = self.codec.read_message(&self.input);
            if used != 0 {
                self.input.drain(..used);
                self.heard = now;
            }
            self.queued = now;
            let action = match result {
                Ok(action) => action,
                Err(reason) if self.session.admitted && self.session.recover => {
                    self.dispatch(Input::Rejected(reason), wake);
                    continue;
                }
                Err(_) => self.codec.stop(CLOSE_POLICY),
            };
            match action {
                Action::NeedMore => {
                    // Two reasons to ping: we have been quiet for a heartbeat (a proxy may
                    // time out on silence), or the client has been, however much we sent it.
                    if now.duration_since(self.sent) >= self.heartbeat
                        || now.duration_since(self.heard.max(self.asked)) >= self.heartbeat
                    {
                        self.asked = now;
                        self.output = server_frame(OP_PING, b"");
                        continue;
                    }
                    // A wake can race client input while read interest is
                    // suspended. Try one nonblocking read between notices.
                    if !readable && !(self.prefer_frame && self.notified()) {
                        return false;
                    }
                    if self.input.len() > crate::ws::MAX_CLIENT_MESSAGE + 14 {
                        return true;
                    }
                    match stream.read(&mut chunk) {
                        Ok(0) => return true,
                        Ok(n) => self.input.extend_from_slice(&chunk[..n]),
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            if self.prefer_frame && self.notice(wake, now, &mut notice_deferred) {
                                continue;
                            }
                            return false;
                        }
                        Err(_) => return true,
                    }
                }
                Action::Continue => {}
                Action::Ended => return true,
                Action::Pong(frame) => self.output = frame,
                Action::Close(_, frame) => {
                    self.output = frame;
                    self.session.inbox = None;
                    self.closing = true;
                }
                Action::Message(value) => self.dispatch(Input::Frame(value), wake),
            }
        }
        false
    }
}

/// None retires the peer, false waits for write readiness, true made progress
/// or was interrupted. The start instant is immutable across partial writes.
pub(crate) fn write_step(
    stream: &mut impl Write,
    bytes: &[u8],
    pos: &mut usize,
    since: Instant,
    timeout: Duration,
    now: Instant,
) -> Option<bool> {
    if now.duration_since(since) >= timeout {
        return None;
    }
    match stream.write(&bytes[*pos..]) {
        Ok(0) => None,
        Ok(n) => {
            *pos += n;
            Some(true)
        }
        Err(e) if e.kind() == ErrorKind::Interrupted => Some(true),
        Err(e) if e.kind() == ErrorKind::WouldBlock => Some(false),
        Err(_) => None,
    }
}

/// Deterministic self-check for `Session::with_reply_limit` and `max_refusal` bounds.
pub(crate) fn self_check_reply_limit() -> Vec<String> {
    let mut failures = Vec::new();
    let mut check = |name: &str, ok: bool| {
        if !ok {
            failures.push(format!("duplex reply_limit: {}", name));
        }
    };
    let mk_session = || {
        Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
    };
    let mk_peer = |session: Session, max_event_bytes: usize| -> Peer {
        let mut cfg = crate::default_push_config();
        cfg.max_event_bytes = max_event_bytes;
        cfg.max_subscribers = 4;
        let router = crate::Router::<()>::public()
            .push_config(cfg)
            .build()
            .expect("router");
        let permit = router.hub().subscribe(&[], None).expect("permit");
        Peer::new(
            Start {
                accept: b"test".to_vec(),
                session,
                config: cfg,
                permit,
            },
            Vec::new(),
            Instant::now(),
        )
    };
    let mk_wake = || -> Arc<OwnedFd> {
        use std::os::fd::FromRawFd;
        let raw = std::os::linux::eventfd2(0, 0x800 | 0x8_0000);
        assert!(raw >= 0);
        Arc::new(unsafe { OwnedFd::from_raw_fd(raw as i32) })
    };

    // 1. Invalid configurations return None.
    check("reject 0", mk_session().with_reply_limit(0).is_none());
    check("reject 262145", mk_session().with_reply_limit(262145).is_none());
    check("reject usize::MAX", mk_session().with_reply_limit(usize::MAX).is_none());

    // 2. Exact valid boundaries return Some.
    for &limit in &[1usize, 4096, 65536, 262144] {
        let got = mk_session().with_reply_limit(limit).and_then(|s| s.reply_limit);
        check(&format!("accept boundary {}", limit), got == Some(limit));
    }

    // 3. Default limits (without with_reply_limit).
    let p_small = mk_peer(mk_session(), 128);
    check("default small max_reply", p_small.max_reply == 128);
    check("default small max_refusal", p_small.max_refusal == 128);
    let p_mid = mk_peer(mk_session(), 16384);
    check("default mid max_reply", p_mid.max_reply == 16384);
    check("default mid max_refusal", p_mid.max_refusal == 4096);
    let p_big = mk_peer(mk_session(), 200000);
    check("default big max_reply capped at 65536", p_big.max_reply == 65536);
    check("default big max_refusal capped at 4096", p_big.max_refusal == 4096);

    // 4. with_reply_limit(262144) with small max_event_bytes (128) NEVER raises refusal/overload bounds.
    let s_wide = mk_session().with_reply_limit(262144).expect("wide");
    let mut p_wide = mk_peer(s_wide, 128);
    check("wide max_reply == 262144", p_wide.max_reply == 262144);
    check("wide small-event max_refusal == 128", p_wide.max_refusal == 128);

    // 4a. overload_frame respects max_refusal (128), NOT max_reply.min(4096).
    let json_128 = format!("\"{}\"", "a".repeat(126)).into_bytes();
    let json_129 = format!("\"{}\"", "a".repeat(127)).into_bytes();
    p_wide.session.overload_reply = Some(json_128.clone());
    check("overload 128 accepted when max_refusal=128", p_wide.overload_frame().is_some());
    p_wide.session.overload_reply = Some(json_129.clone());
    check("overload 129 rejected when max_refusal=128", p_wide.overload_frame().is_none());

    // 4b. Refusal::Public respects max_refusal (128), NOT max_reply.min(4096).
    p_wide.output.clear();
    p_wide.pos = 0;
    p_wide.closing = false;
    p_wide.answer(Err(Refusal::Public { code: 4100, json: json_128 }));
    check(
        "public refusal 128 sends frame + code 4100",
        p_wide.closing && p_wide.output.ends_with(&server_frame(OP_CLOSE, &close_payload(4100))),
    );
    p_wide.output.clear();
    p_wide.pos = 0;
    p_wide.closing = false;
    p_wide.answer(Err(Refusal::Public { code: 4100, json: json_129 }));
    check(
        "public refusal 129 fails closed 1008",
        p_wide.closing && p_wide.output == server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY)),
    );

    // 4c. Queued overload frame in dispatch_with_slot respects max_refusal (128), NOT max_reply.min(4096).
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let entered = Arc::new(AtomicBool::new(false));
    let pool = Workers::new(1, 1, Duration::from_secs(2)).expect("pool");
    let wake = mk_wake();
    let gate_bg = gate.clone();
    let entered_bg = entered.clone();
    let hold_session = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        move |_, _| {
            entered_bg.store(true, Ordering::Release);
            let (lock, cv) = &*gate_bg;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            Ok(Reply::Send(b"{}".to_vec()))
        },
    )
    .on_workers(&pool);
    let mut holder = mk_peer(hold_session, 128);
    // First frame runs admit; drain it so the second frame runs the holding dispatch closure.
    holder.dispatch(Input::Frame(Json::Null), &wake);
    let (step_back, admit_res, _) = holder
        .pending
        .take()
        .expect("admit pending")
        .done
        .recv()
        .expect("admit done");
    holder.session.step = Some(step_back);
    holder.answer(admit_res);
    holder.output.clear();
    holder.pos = 0;
    holder.dispatch(Input::Frame(Json::Null), &wake);
    while !entered.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(1));
    }

    // Overload frame for b"\"ok\"" is 6 bytes (header 2 + payload 4).
    let s_q_fit = mk_session()
        .with_reply_limit(262144)
        .expect("fit")
        .on_workers(&pool)
        .on_overload(b"\"ok\"".to_vec());
    let mut p_q_fit = mk_peer(s_q_fit, 128);
    p_q_fit.session.admitted = true;
    p_q_fit.output = vec![b'x'; 122]; // 122 + 6 == 128 == max_refusal -> fits
    p_q_fit.pos = 0;
    p_q_fit.dispatch(Input::Frame(Json::Null), &wake);
    check(
        "queued overload at exact max_refusal stays open",
        !p_q_fit.closing && p_q_fit.output.len() == 128,
    );

    let s_q_over = mk_session()
        .with_reply_limit(262144)
        .expect("over")
        .on_workers(&pool)
        .on_overload(b"\"ok\"".to_vec());
    let mut p_q_over = mk_peer(s_q_over, 128);
    p_q_over.session.admitted = true;
    p_q_over.output = vec![b'x'; 123]; // 123 + 6 == 129 > 128 == max_refusal -> close 1011
    p_q_over.pos = 0;
    p_q_over.dispatch(Input::Frame(Json::Null), &wake);
    check(
        "queued overload over max_refusal closes 1011",
        p_q_over.closing && p_q_over.output.ends_with(&server_frame(OP_CLOSE, &close_payload(1011))),
    );

    // Oversized overload JSON fails closed with 1008 when pool is full.
    let s_ov_big = mk_session()
        .with_reply_limit(262144)
        .expect("ovbig")
        .on_workers(&pool)
        .on_overload(format!("\"{}\"", "z".repeat(127)).into_bytes());
    let mut p_ov_big = mk_peer(s_ov_big, 128);
    p_ov_big.session.admitted = true;
    p_ov_big.output.clear();
    p_ov_big.pos = 0;
    p_ov_big.dispatch(Input::Frame(Json::Null), &wake);
    check(
        "oversized overload json fails closed 1008",
        p_ov_big.closing && p_ov_big.output.ends_with(&server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY))),
    );

    // 4d. Pre-admission overload respects max_refusal (128 accepted, 129/invalid fail closed 1008,
    //     queued output overflow closes 1011).
    let s_ao_128 = mk_session()
        .with_reply_limit(262144)
        .expect("ao128")
        .on_workers(&pool)
        .on_admission_overload(format!("\"{}\"", "m".repeat(126)).into_bytes());
    let mut p_ao_128 = mk_peer(s_ao_128, 128);
    p_ao_128.output.clear();
    p_ao_128.pos = 0;
    p_ao_128.dispatch(Input::Frame(Json::Null), &wake);
    check(
        "admission overload 128 accepted when max_refusal=128",
        !p_ao_128.closing && !p_ao_128.session.admitted && p_ao_128.output.len() == 132,
    );

    let s_ao_129 = mk_session()
        .with_reply_limit(262144)
        .expect("ao129")
        .on_workers(&pool)
        .on_admission_overload(format!("\"{}\"", "m".repeat(127)).into_bytes());
    let mut p_ao_129 = mk_peer(s_ao_129, 128);
    p_ao_129.output.clear();
    p_ao_129.pos = 0;
    p_ao_129.dispatch(Input::Frame(Json::Null), &wake);
    check(
        "admission overload 129 fails closed 1008",
        p_ao_129.closing && p_ao_129.output.ends_with(&server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY))),
    );

    let s_ao_bad = mk_session()
        .with_reply_limit(262144)
        .expect("aobad")
        .on_workers(&pool)
        .on_admission_overload(b"{invalid".to_vec());
    let mut p_ao_bad = mk_peer(s_ao_bad, 128);
    p_ao_bad.output.clear();
    p_ao_bad.pos = 0;
    p_ao_bad.dispatch(Input::Frame(Json::Null), &wake);
    check(
        "admission overload invalid json fails closed 1008",
        p_ao_bad.closing && p_ao_bad.output.ends_with(&server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY))),
    );

    let s_ao_qover = mk_session()
        .with_reply_limit(262144)
        .expect("aoqover")
        .on_workers(&pool)
        .on_admission_overload(b"\"ok\"".to_vec());
    let mut p_ao_qover = mk_peer(s_ao_qover, 128);
    p_ao_qover.output = vec![b'x'; 123]; // 123 + 6 == 129 > 128 == max_refusal -> close 1011
    p_ao_qover.pos = 0;
    p_ao_qover.dispatch(Input::Frame(Json::Null), &wake);
    check(
        "queued admission overload over max_refusal closes 1011",
        p_ao_qover.closing && p_ao_qover.output.ends_with(&server_frame(OP_CLOSE, &close_payload(1011))),
    );

    // Release holder worker.
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    while pool.in_flight() > 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(holder);

    // 5. Small reply_limit (32) with large max_event_bytes (16384) clamps both max_reply and max_refusal to 32.
    let s_tight = mk_session()
        .with_reply_limit(32)
        .expect("tight")
        .on_overload(format!("\"{}\"", "q".repeat(31)).into_bytes());
    let mut p_tight = mk_peer(s_tight, 16384);
    check("tight max_reply == 32", p_tight.max_reply == 32);
    check("tight max_refusal == 32", p_tight.max_refusal == 32);
    check("tight overload 33 rejected", p_tight.overload_frame().is_none());
    p_tight.output.clear();
    p_tight.pos = 0;
    p_tight.closing = false;
    p_tight.answer(Ok(Some(Reply::Send(format!("\"{}\"", "r".repeat(30)).into_bytes()))));
    check("tight reply 32 allowed", !p_tight.closing && p_tight.output.len() == 34);
    p_tight.output.clear();
    p_tight.pos = 0;
    p_tight.closing = false;
    p_tight.answer(Ok(Some(Reply::Send(format!("\"{}\"", "r".repeat(31)).into_bytes()))));
    check(
        "tight reply 33 closes 1008",
        p_tight.closing && p_tight.output == server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY)),
    );

    failures
}

/// Minimal deterministic admission reproducer for duplex workers & mailboxes.
/// Distinguishes: (1) worker capacity saturation, (2) mailbox overflow,
/// (3) cancellation while queued, (4) running & queued expiry, and
/// (5) worker channel disconnect, plus FIFO notice deferral, zero busy loop,
/// quiet-peer fairness, and clean drain without silent drops or replay.
pub(crate) fn self_check_admission() -> Vec<String> {
    use std::net::TcpListener;
    use std::os::fd::FromRawFd;

    let mut failures = Vec::new();
    let mut check = |name: &str, ok: bool| {
        if !ok {
            failures.push(format!("duplex admission: {}", name));
        }
    };
    let mk_peer = |session: Session, max_event_bytes: usize| -> Peer {
        let mut cfg = crate::default_push_config();
        cfg.max_event_bytes = max_event_bytes;
        cfg.max_subscribers = 8;
        let router = crate::Router::<()>::public()
            .push_config(cfg)
            .build()
            .expect("router");
        let permit = router.hub().subscribe(&[], None).expect("permit");
        Peer::new(
            Start {
                accept: b"adm".to_vec(),
                session,
                config: cfg,
                permit,
            },
            Vec::new(),
            Instant::now(),
        )
    };
    let mk_wake = || -> Arc<OwnedFd> {
        let raw = std::os::linux::eventfd2(0, 0x800 | 0x8_0000);
        assert!(raw >= 0);
        Arc::new(unsafe { OwnedFd::from_raw_fd(raw as i32) })
    };
    let mk_stream_pair = || -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        let _ = server.set_nonblocking(true);
        (server, client)
    };
    let admit_sync = |peer: &mut Peer, wake: &Arc<OwnedFd>| -> bool {
        peer.dispatch(Input::Frame(Json::Bool(true)), wake);
        let Some(p) = peer.pending.take() else {
            return false;
        };
        match p.done.recv() {
            Ok((step, res, _)) => {
                peer.session.step = Some(step);
                peer.answer(res);
                peer.output.clear();
                peer.pos = 0;
                peer.session.admitted
            }
            Err(_) => false,
        }
    };
    let wake = mk_wake();
    let close_1011 = server_frame(OP_CLOSE, &close_payload(1011));

    // 1. Worker capacity saturation: default closes 1011; on_overload replies & stays open.
    //    Neither rejected input is executed or replayed.
    {
        let pool = Workers::new(1, 1, Duration::from_secs(2)).expect("pool");
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let entered = Arc::new(AtomicBool::new(false));
        let executed = Arc::new(AtomicUsize::new(0));

        let g = gate.clone();
        let e = entered.clone();
        let ex = executed.clone();
        let s_hold = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                ex.fetch_add(1, Ordering::SeqCst);
                e.store(true, Ordering::Release);
                let (lock, cv) = &*g;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
                Ok(Reply::Send(b"{\"ok\":true}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_hold = mk_peer(s_hold, 4096);
        check("sat: admit holder", admit_sync(&mut p_hold, &wake));
        p_hold.dispatch(Input::Frame(Json::Null), &wake);
        while !entered.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }

        let ex_b = executed.clone();
        let s_b = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                ex_b.fetch_add(1, Ordering::SeqCst);
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_b = mk_peer(s_b, 4096);
        p_b.session.admitted = true;
        p_b.output.clear();
        p_b.pos = 0;
        p_b.dispatch(Input::Frame(Json::Null), &wake);
        check(
            "sat: full pool closes 1011 without overload",
            p_b.closing && p_b.output == close_1011,
        );

        let ex_c = executed.clone();
        let s_c = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                ex_c.fetch_add(1, Ordering::SeqCst);
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool)
        .on_overload(b"\"busy\"".to_vec());
        let mut p_c = mk_peer(s_c, 4096);
        p_c.session.admitted = true;
        p_c.output.clear();
        p_c.pos = 0;
        p_c.dispatch(Input::Frame(Json::Null), &wake);
        check(
            "sat: on_overload sends frame and stays open",
            !p_c.closing && p_c.output == server_frame(OP_TEXT, b"\"busy\""),
        );

        // 6. FIFO notice deferral & zero busy loop on saturated pool.
        let got_order = Arc::new(Mutex::new(Vec::<u8>::new()));
        let tx_slot = Arc::new(Mutex::new(None::<Notify>));
        let tx_cap = tx_slot.clone();
        let ord_cap = got_order.clone();
        let s_n = Session::notified(
            |v| Ok(v),
            move |_, n| {
                *tx_cap.lock().unwrap() = Some(n);
                Ok(((), b"{}".to_vec()))
            },
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
            move |_, sig| {
                if let Some(&b) = sig.first() {
                    ord_cap.lock().unwrap().push(b);
                }
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_n = mk_peer(s_n, 4096);
        // Set wake fd directly and mark admitted via a synchronous dummy run before pool is full.
        if let Some(inbox) = &p_n.session.inbox {
            inbox.0.lock().unwrap().wake = Some(wake.clone());
        }
        // Admit using a separate free step so we can test deferral while pool is held.
        let mut admit_step = p_n.session.step.take().expect("step");
        let admit_out = admit_step(Input::Frame(Json::Bool(true)));
        p_n.session.step = Some(admit_step);
        p_n.answer(admit_out);
        p_n.output.clear();
        p_n.pos = 0;
        let notify_n = tx_slot.lock().unwrap().clone().expect("notify");
        for i in 0..4u8 {
            check("fifo: enqueue notice", notify_n.send(&[i]).is_ok());
        }
        let t0 = Instant::now();
        let mut deferred_1 = false;
        let r1 = p_n.notice(&wake, t0, &mut deferred_1);
        let d1 = p_n.next_deadline();
        check(
            "fifo: notice deferred without pop",
            !r1 && deferred_1 && d1 == Some(t0 + Duration::from_millis(2)),
        );
        check(
            "fifo: mailbox intact after deferral",
            p_n.session.inbox.as_ref().unwrap().0.lock().unwrap().queue.len() == 4,
        );
        // Zero busy loop: calling again before retry_at stays deferred with same deadline.
        let mut deferred_2 = false;
        let r2 = p_n.notice(&wake, t0 + Duration::from_micros(500), &mut deferred_2);
        check(
            "fifo: zero busy loop before retry_at",
            !r2 && deferred_2 && p_n.next_deadline() == d1,
        );

        // Release holder and drain all accepted work cleanly.
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        if let Some(p) = p_hold.pending.take() {
            let (step, res, _) = p.done.recv().expect("holder done");
            p_hold.session.step = Some(step);
            p_hold.answer(res);
        }
        while pool.in_flight() > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        check(
            "sat: rejected inputs never executed or replayed",
            executed.load(Ordering::SeqCst) == 1,
        );

        // Drain all 4 deferred notices and confirm exact FIFO order.
        for expected_idx in 0..4u8 {
            let mut d = false;
            let did = p_n.notice(&wake, Instant::now(), &mut d);
            check("fifo: dispatch after capacity frees", did && !d && p_n.next_deadline().is_none());
            if let Some(p) = p_n.pending.take() {
                let (step, res, _) = p.done.recv().expect("notice done");
                p_n.session.step = Some(step);
                p_n.answer(res);
                p_n.output.clear();
                p_n.pos = 0;
            }
            check(
                "fifo: notice count matches",
                got_order.lock().unwrap().len() == (expected_idx as usize) + 1,
            );
        }
        check("fifo: exact order 0..4", *got_order.lock().unwrap() == vec![0, 1, 2, 3]);
        check("sat+fifo: clean drain to 0", pool.in_flight() == 0);
    }

    // 2. Mailbox overflow (16 ok, 17th Full -> 1011), TooLarge (>4096), Closed after drop.
    // 7. Quiet peer fairness beside saturated busy peer's full mailbox.
    {
        let pool = Workers::new(1, 2, Duration::from_secs(2)).expect("pool");
        let busy_notify = Arc::new(Mutex::new(None::<Notify>));
        let bn = busy_notify.clone();
        let s_busy = Session::notified(
            |v| Ok(v),
            move |_, n| {
                *bn.lock().unwrap() = Some(n);
                Ok(((), b"{}".to_vec()))
            },
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .on_workers(&pool);
        let mut p_busy = mk_peer(s_busy, 4096);
        check("mbox: admit busy", admit_sync(&mut p_busy, &wake));
        let nb = busy_notify.lock().unwrap().clone().expect("busy notify");

        check(
            "mbox: 4097 rejected as TooLarge without poisoning",
            nb.send(&vec![b'x'; 4097]) == Err(NotifyError::TooLarge),
        );
        for _ in 0..16 {
            check("mbox: accept 1..=16", nb.send(b"n").is_ok());
        }
        check("mbox: 17th returns Full", nb.send(b"n") == Err(NotifyError::Full));

        let quiet_ran = Arc::new(AtomicUsize::new(0));
        let qr = quiet_ran.clone();
        let s_quiet = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                qr.fetch_add(1, Ordering::SeqCst);
                Ok(Reply::Send(b"\"quiet\"".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_quiet = mk_peer(s_quiet, 4096);
        check("fair: admit quiet", admit_sync(&mut p_quiet, &wake));
        p_quiet.dispatch(Input::Frame(Json::Null), &wake);
        let (step, res, _) = p_quiet.pending.take().expect("quiet pending").done.recv().expect("quiet done");
        p_quiet.session.step = Some(step);
        p_quiet.answer(res);
        check(
            "fair: quiet peer succeeds beside full busy mailbox",
            !p_quiet.closing
                && quiet_ran.load(Ordering::SeqCst) == 1
                && p_quiet.output == server_frame(OP_TEXT, b"\"quiet\""),
        );

        let mut d = false;
        let closed_now = p_busy.notice(&wake, Instant::now(), &mut d);
        check(
            "mbox: full mailbox closes busy peer with 1011",
            closed_now && p_busy.closing && p_busy.output == close_1011,
        );
        check("mbox: Closed after peer close", nb.send(b"after") == Err(NotifyError::Closed));
        check("mbox: clean drain to 0", pool.in_flight() == 0);
    }

    // 3. Cancellation: drop peer while job is queued -> handler never runs, slot released.
    {
        let pool = Workers::new(1, 2, Duration::from_secs(2)).expect("pool");
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let entered = Arc::new(AtomicBool::new(false));
        let cancel_ran = Arc::new(AtomicUsize::new(0));

        let g = gate.clone();
        let e = entered.clone();
        let s_hold = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                e.store(true, Ordering::Release);
                let (lock, cv) = &*g;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_hold = mk_peer(s_hold, 4096);
        check("cancel: admit holder", admit_sync(&mut p_hold, &wake));
        p_hold.dispatch(Input::Frame(Json::Null), &wake);
        while !entered.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }

        let cr = cancel_ran.clone();
        let s_q = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                cr.fetch_add(1, Ordering::SeqCst);
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_q = mk_peer(s_q, 4096);
        check("cancel: admit queued peer", {
            let mut st = p_q.session.step.take().expect("step");
            let r = st(Input::Frame(Json::Bool(true)));
            p_q.session.step = Some(st);
            p_q.answer(r);
            p_q.output.clear();
            p_q.pos = 0;
            p_q.session.admitted
        });
        p_q.dispatch(Input::Frame(Json::Null), &wake);
        check("cancel: both slots occupied", pool.in_flight() == 2);
        drop(p_q); // Pending::drop sets cancelled = true

        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let _ = p_hold.pending.take().expect("hold pending").done.recv();
        while pool.in_flight() > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        check("cancel: queued job never executed", cancel_ran.load(Ordering::SeqCst) == 0);
        check("cancel: slots released to 0", pool.in_flight() == 0);
    }

    // 4. Expiry: running timeout and queued timeout both close 1011; expired queued job never runs.
    //    The timeout is also the time the worker has to start the slow job, on a busy machine too.
    {
        let pool = Workers::new(1, 2, Duration::from_secs(2)).expect("pool");
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let entered = Arc::new(AtomicBool::new(false));
        let queued_ran = Arc::new(AtomicUsize::new(0));
        let g = gate.clone();
        let e = entered.clone();
        let s_slow = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                e.store(true, Ordering::Release);
                let (lock, cv) = &*g;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_slow = mk_peer(s_slow, 4096);
        check("expiry: admit slow", admit_sync(&mut p_slow, &wake));
        p_slow.dispatch(Input::Frame(Json::Null), &wake);
        let give_up = Instant::now() + Duration::from_secs(10);
        while !entered.load(Ordering::Acquire) && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(1));
        }
        check("expiry: slow job started", entered.load(Ordering::Acquire));

        let qr = queued_ran.clone();
        let s_q = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                qr.fetch_add(1, Ordering::SeqCst);
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_q = mk_peer(s_q, 4096);
        let mut st = p_q.session.step.take().expect("step");
        let r = st(Input::Frame(Json::Bool(true)));
        p_q.session.step = Some(st);
        p_q.answer(r);
        p_q.output.clear();
        p_q.pos = 0;
        p_q.dispatch(Input::Frame(Json::Null), &wake);

        // Wait past the queued job's own deadline while the running worker remains deterministically blocked.
        let wait_until = p_q.pending.as_ref().expect("queued pending").expires + Duration::from_millis(5);
        while Instant::now() < wait_until {
            std::thread::sleep(Duration::from_millis(1));
        }
        let (mut srv_s, _cli_s) = mk_stream_pair();
        let _ = p_slow.drive(&mut srv_s, false, &wake);
        check("expiry: running timeout closes 1011", p_slow.closing && p_slow.output == close_1011);
        let (mut srv_q, _cli_q) = mk_stream_pair();
        let _ = p_q.drive(&mut srv_q, false, &wake);
        check("expiry: queued timeout closes 1011", p_q.closing && p_q.output == close_1011);

        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        while pool.in_flight() > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        check("expiry: expired queued job never ran", queued_ran.load(Ordering::SeqCst) == 0);
        check("expiry: clean drain to 0", pool.in_flight() == 0);
    }

    // 5. Worker failure (channel disconnect on submit and while waiting -> 1011).
    {
        let (dead_tx, dead_rx) = sync_channel::<Job>(1);
        drop(dead_rx);
        let dead_pool = Workers {
            queue: dead_tx,
            used: Arc::new(AtomicUsize::new(0)),
            capacity: 1,
            timeout: Duration::from_secs(1),
            metrics: None,
        };
        let s_disc = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .on_workers(&dead_pool);
        let mut p_disc = mk_peer(s_disc, 4096);
        p_disc.output.clear();
        p_disc.pos = 0;
        p_disc.dispatch(Input::Frame(Json::Null), &wake);
        check(
            "worker_fail: SubmitError::Disconnected closes 1011",
            p_disc.closing && p_disc.output == close_1011 && dead_pool.in_flight() == 0,
        );

        let (done_tx, done_rx) = sync_channel::<Completion>(1);
        drop(done_tx);
        let s_wait = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        );
        let mut p_wait = mk_peer(s_wait, 4096);
        p_wait.output.clear();
        p_wait.pos = 0;
        p_wait.pending = Some(Pending {
            done: done_rx,
            cancelled: Arc::new(AtomicBool::new(false)),
            expires: Instant::now() + Duration::from_secs(5),
            metrics: None,
            outcome: Arc::new(AtomicU8::new(OUTCOME_OPEN)),
        });
        let (mut srv_w, _cli_w) = mk_stream_pair();
        let _ = p_wait.drive(&mut srv_w, false, &wake);
        check(
            "worker_fail: TryRecvError::Disconnected closes 1011",
            p_wait.closing && p_wait.output == close_1011,
        );
    }

    // 7. Pre-admission overload opt-in semantics and metrics conservation.
    {
        let m = DuplexMetrics::new();
        let pool = Workers::new(1, 1, Duration::from_secs(2))
            .expect("pool")
            .with_metrics(&m);
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let entered = Arc::new(AtomicBool::new(false));
        let g = gate.clone();
        let e = entered.clone();
        let s_hold = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            move |_, _| {
                e.store(true, Ordering::Release);
                let (lock, cv) = &*g;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
                Ok(Reply::Send(b"{}".to_vec()))
            },
        )
        .on_workers(&pool);
        let mut p_hold = mk_peer(s_hold, 4096);
        check("adm_ovl: admit holder", admit_sync(&mut p_hold, &wake));
        p_hold.dispatch(Input::Frame(Json::Null), &wake);
        while !entered.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }

        // 7a. on_overload alone STILL closes 1011 on pre-admission SubmitError::Full.
        let s_post_only = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .on_workers(&pool)
        .on_overload(b"{\"error\":\"overloaded\"}".to_vec());
        let mut p_post_only = mk_peer(s_post_only, 4096);
        p_post_only.output.clear();
        p_post_only.pos = 0;
        p_post_only.dispatch(Input::Frame(Json::Bool(true)), &wake);
        check(
            "adm_ovl: on_overload alone still closes 1011 pre-admission",
            p_post_only.closing && p_post_only.output == close_1011 && !p_post_only.session.admitted,
        );

        // 7b. on_admission_overload sends JSON, stays open, leaves admitted==false and admit unexecuted;
        //     retry after capacity frees succeeds with admit called exactly once.
        let admit_count = Arc::new(AtomicUsize::new(0));
        let ac = admit_count.clone();
        let s_retry = Session::new(
            |v| Ok(v),
            move |_| {
                ac.fetch_add(1, Ordering::SeqCst);
                Ok(((), b"{\"ok\":true}".to_vec()))
            },
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .on_workers(&pool)
        .on_admission_overload(b"{\"error\":\"overloaded\"}".to_vec());
        let mut p_retry = mk_peer(s_retry, 4096);
        p_retry.output.clear();
        p_retry.pos = 0;
        p_retry.dispatch(Input::Frame(Json::Bool(true)), &wake);
        check(
            "adm_ovl: pre-admission sends overload json and stays open",
            !p_retry.closing
                && !p_retry.session.admitted
                && admit_count.load(Ordering::SeqCst) == 0
                && p_retry.output == server_frame(OP_TEXT, b"{\"error\":\"overloaded\"}"),
        );

        // 7c. on_admission_overload alone does NOT cover post-admission frames.
        let s_adm_only = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .on_workers(&pool)
        .on_admission_overload(b"{\"error\":\"overloaded\"}".to_vec());
        let mut p_adm_only = mk_peer(s_adm_only, 4096);
        p_adm_only.session.admitted = true;
        p_adm_only.output.clear();
        p_adm_only.pos = 0;
        p_adm_only.dispatch(Input::Frame(Json::Null), &wake);
        check(
            "adm_ovl: on_admission_overload alone still closes 1011 post-admission",
            p_adm_only.closing && p_adm_only.output == close_1011,
        );

        // 7d. on_admission_overload NEVER covers Input::Before.
        let before_count = Arc::new(AtomicUsize::new(0));
        let bc = before_count.clone();
        let s_before = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .on_workers(&pool)
        .on_admission_overload(b"{\"error\":\"overloaded\"}".to_vec());
        let mut p_before = mk_peer(s_before, 4096);
        p_before.output.clear();
        p_before.pos = 0;
        p_before.dispatch(
            Input::Before(Box::new(move || {
                bc.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
            &wake,
        );
        check(
            "adm_ovl: before_first still closes 1011 with on_admission_overload",
            p_before.closing && p_before.output == close_1011 && before_count.load(Ordering::SeqCst) == 0,
        );

        // Release holder, drain pool, and retry admission on p_retry.
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        while pool.in_flight() > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let holder_res = p_hold.pending.take().expect("holder pending").done.recv();
        check("adm_ovl: holder finished", holder_res.is_ok());

        p_retry.output.clear();
        p_retry.pos = 0;
        check("adm_ovl: retry admits after drain", admit_sync(&mut p_retry, &wake));
        check("adm_ovl: admit ran exactly once", admit_count.load(Ordering::SeqCst) == 1);

        let snap = m.snapshot();
        check("adm_ovl: metrics conservation holds", snap.is_conserved());
        check(
            "adm_ovl: exact metrics counts",
            snap.attempted == 7
                && snap.admitted == 3
                && snap.refused == 4
                && snap.completed == 3
                && snap.timed_out == 0
                && snap.cancelled == 0
                && snap.failed == 0
                && snap.active == 0
                && snap.queued == 0
                && snap.deferred == 0,
        );
    }

    failures
}

/// Deterministic self-check for bounded `DuplexMetrics` conservation and histograms.
pub(crate) fn self_check_metrics() -> Vec<String> {
    use std::net::TcpListener;
    use std::os::fd::FromRawFd;

    let mut failures = Vec::new();
    let mut check = |name: &str, ok: bool| {
        if !ok {
            failures.push(format!("duplex metrics: {}", name));
        }
    };
    let mk_peer = |session: Session| -> Peer {
        let mut cfg = crate::default_push_config();
        cfg.max_event_bytes = 4096;
        cfg.max_subscribers = 8;
        let router = crate::Router::<()>::public()
            .push_config(cfg)
            .build()
            .expect("router");
        let permit = router.hub().subscribe(&[], None).expect("permit");
        Peer::new(
            Start {
                accept: b"met".to_vec(),
                session,
                config: cfg,
                permit,
            },
            Vec::new(),
            Instant::now(),
        )
    };
    let mk_wake = || -> Arc<OwnedFd> {
        let raw = std::os::linux::eventfd2(0, 0x800 | 0x8_0000);
        assert!(raw >= 0);
        Arc::new(unsafe { OwnedFd::from_raw_fd(raw as i32) })
    };
    let mk_stream_pair = || -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        let _ = server.set_nonblocking(true);
        (server, client)
    };
    let wake = mk_wake();

    // 1. Histogram bucket boundaries.
    check("bucket 0us", latency_bucket_index(0) == 0);
    check("bucket 100us", latency_bucket_index(100) == 0);
    check("bucket 101us", latency_bucket_index(101) == 1);
    check("bucket 1000us", latency_bucket_index(1_000) == 3);
    check("bucket 250000us", latency_bucket_index(250_000) == 8);
    check("bucket overflow", latency_bucket_index(250_001) == 9);

    // 2. Worker-mode conservation across completed, refused, cancelled, timed_out, deferred, failed.
    // The timeout is the time the worker has to start each of the holder's two jobs, on a busy
    // machine too; the second one is held until it is over.
    let m = DuplexMetrics::new();
    let pool_timeout = Duration::from_secs(2);
    let pool = Workers::new(1, 2, pool_timeout)
        .expect("pool")
        .with_metrics(&m);
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let entered = Arc::new(AtomicBool::new(false));
    let g = gate.clone();
    let e = entered.clone();
    let s_hold = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        move |_, _| {
            e.store(true, Ordering::Release);
            let (lock, cv) = &*g;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            Ok(Reply::Send(b"{\"ok\":true}".to_vec()))
        },
    )
    .on_workers(&pool);
    let mut p_hold = mk_peer(s_hold);
    // Admit (1 completed + socket delivery recorded).
    let (mut srv_h, mut cli_h) = mk_stream_pair();
    p_hold.dispatch(Input::Frame(Json::Bool(true)), &wake);
    while p_hold.pending.is_some() {
        let _ = p_hold.drive(&mut srv_h, false, &wake);
        std::thread::sleep(Duration::from_millis(1));
    }
    while p_hold.writing() {
        let _ = p_hold.drive(&mut srv_h, false, &wake);
    }
    let mut drain_buf = [0u8; 256];
    let _ = cli_h.read(&mut drain_buf);

    // Hold sole worker thread (will finish AFTER its timeout -> 1 timed_out). A job that never
    // starts fails the counts below instead of hanging here.
    // The test waits for the job's own expiry, so that is compared with the configured timeout
    // first. The pool reads its clock between `before` and `after`, however slow the machine is;
    // the idle limit is the other bound that `dispatch` sets.
    let before = Instant::now();
    p_hold.dispatch(Input::Frame(Json::Null), &wake);
    let after = Instant::now();
    let hold_expires = p_hold.pending.as_ref().map(|p| p.expires);
    check(
        "held job expires within the pool timeout",
        hold_expires.is_some_and(|at| at <= after + pool_timeout),
    );
    check(
        "held job has the whole pool timeout",
        hold_expires.is_some_and(|at| at >= (before + pool_timeout).min(p_hold.heard + p_hold.idle)),
    );
    let give_up = Instant::now() + Duration::from_secs(10);
    while !entered.load(Ordering::Acquire) && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(1));
    }

    // Queue a second job and cancel it by dropping peer (1 cancelled).
    let s_cancel = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
    )
    .on_workers(&pool);
    let mut p_cancel = mk_peer(s_cancel);
    p_cancel.session.admitted = true;
    p_cancel.dispatch(Input::Frame(Json::Null), &wake);

    // Third peer tries while capacity (2/2) is full (1 refused).
    let s_ref = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
    )
    .on_workers(&pool);
    let mut p_ref = mk_peer(s_ref);
    p_ref.session.admitted = true;
    p_ref.dispatch(Input::Frame(Json::Null), &wake);

    // Fourth peer defers a notice while full, then is dropped (deferred gauge returns to 0!).
    let tx_slot = Arc::new(Mutex::new(None::<Notify>));
    let tc = tx_slot.clone();
    let s_def = Session::notified(
        |v| Ok(v),
        move |_, n| {
            *tc.lock().unwrap() = Some(n);
            Ok(((), b"{}".to_vec()))
        },
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
    )
    .on_workers(&pool);
    let mut p_def = mk_peer(s_def);
    if let Some(inbox) = &p_def.session.inbox {
        inbox.0.lock().unwrap().wake = Some(wake.clone());
    }
    let mut st = p_def.session.step.take().expect("step");
    let _ = st(Input::Frame(Json::Bool(true)));
    p_def.session.step = Some(st);
    p_def.session.admitted = true;
    let nd = tx_slot.lock().unwrap().clone().expect("notify");
    let _ = nd.send(b"x");
    let mut deferred_flag = false;
    let _ = p_def.notice(&wake, Instant::now(), &mut deferred_flag);
    check("deferred gauge == 1 while waiting", m.snapshot().deferred == 1);
    drop(p_def);
    check("deferred gauge returns to 0 on drop", m.snapshot().deferred == 0);
    check("deferred_total == 1", m.snapshot().deferred_total == 1);

    // Cancel queued peer and let holder exceed timeout.
    drop(p_cancel);
    while hold_expires.is_some_and(|at| Instant::now() < at) {
        std::thread::sleep(Duration::from_millis(1));
    }
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    while pool.in_flight() > 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(p_hold);

    let snap = m.snapshot();
    check("worker conservation holds", snap.is_conserved());
    check(
        "worker exact counts",
        snap.attempted == 4
            && snap.admitted == 3
            && snap.refused == 1
            && snap.completed == 1
            && snap.timed_out == 1
            && snap.cancelled == 1
            && snap.failed == 0
            && snap.active == 0
            && snap.queued == 0
            && snap.deferred == 0,
    );
    check("enqueue_to_start recorded", snap.enqueue_to_start.count == 2);
    check("execution recorded", snap.execution.count == 2);
    check("socket_delivery recorded", snap.socket_delivery.count == 1);

    // The pool above has a long timeout, so it cannot show that a short one is kept. A second
    // pool with metrics has 80 ms. Only the job's expiry is compared, in the same way as above,
    // so its worker may be as late as it likes.
    {
        let short_timeout = Duration::from_millis(80);
        let short_pool = Workers::new(1, 1, short_timeout)
            .expect("short pool")
            .with_metrics(&DuplexMetrics::new());
        let s_short = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .on_workers(&short_pool);
        let mut p_short = mk_peer(s_short);
        p_short.session.admitted = true;
        let before = Instant::now();
        p_short.dispatch(Input::Frame(Json::Null), &wake);
        let after = Instant::now();
        let short_expires = p_short.pending.as_ref().map(|p| p.expires);
        check(
            "short pool timeout is not exceeded",
            short_expires.is_some_and(|at| at <= after + short_timeout),
        );
        check(
            "short pool timeout is given whole",
            short_expires
                .is_some_and(|at| at >= (before + short_timeout).min(p_short.heard + p_short.idle)),
        );
    }

    // 3. Explicit OUTCOME_FAILED recording on TryRecvError::Disconnected (no double-count on drop).
    {
        let fm = DuplexMetrics::new();
        let (done_tx, done_rx) = sync_channel::<Completion>(1);
        drop(done_tx);
        let s_fail = Session::new(
            |v| Ok(v),
            |_| Ok(((), b"{}".to_vec())),
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"{}".to_vec())),
        )
        .with_metrics(&fm);
        let mut p_fail = mk_peer(s_fail);
        p_fail.output.clear();
        p_fail.pos = 0;
        fm.attempted.fetch_add(1, Ordering::Relaxed);
        fm.admitted.fetch_add(1, Ordering::Relaxed);
        p_fail.pending = Some(Pending {
            done: done_rx,
            cancelled: Arc::new(AtomicBool::new(false)),
            expires: Instant::now() + Duration::from_secs(5),
            metrics: Some(fm.clone()),
            outcome: Arc::new(AtomicU8::new(OUTCOME_OPEN)),
        });
        let (mut srv_f, _cli_f) = mk_stream_pair();
        let _ = p_fail.drive(&mut srv_f, false, &wake);
        drop(p_fail);
        let fsnap = fm.snapshot();
        check("failed conservation holds", fsnap.is_conserved());
        check(
            "failed exact counts (OUTCOME_FAILED == 1)",
            fsnap.attempted == 1
                && fsnap.admitted == 1
                && fsnap.failed == 1
                && fsnap.cancelled == 0
                && fsnap.completed == 0
                && fsnap.timed_out == 0
                && fsnap.active == 0
                && fsnap.queued == 0,
        );
    }

    // 4. Reactor-mode (inline) metrics & conservation.
    let rm = DuplexMetrics::new();
    let s_inline = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{\"r\":1}".to_vec())),
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{\"r\":2}".to_vec())),
    )
    .with_metrics(&rm);
    let mut p_inline = mk_peer(s_inline);
    let (mut srv_i, mut cli_i) = mk_stream_pair();
    p_inline.dispatch(Input::Frame(Json::Bool(true)), &wake);
    while p_inline.writing() {
        let _ = p_inline.drive(&mut srv_i, false, &wake);
    }
    let _ = cli_i.read(&mut drain_buf);
    let rsnap = rm.snapshot();
    check("reactor conservation holds", rsnap.is_conserved());
    check(
        "reactor exact counts",
        rsnap.attempted == 1
            && rsnap.admitted == 1
            && rsnap.completed == 1
            && rsnap.enqueue_to_start.count == 1
            && rsnap.execution.count == 1
            && rsnap.socket_delivery.count == 1,
    );

    failures
}

/// Deterministic self-check for opt-in `Session::defer_before_first_on_overload`.
pub(crate) fn self_check_before_first_defer() -> Vec<String> {
    use std::net::TcpListener;
    use std::os::fd::FromRawFd;

    let mut failures = Vec::new();
    let mut check = |name: &str, ok: bool| {
        if !ok {
            failures.push(format!("duplex before_first_defer: {}", name));
        }
    };
    let mk_peer = |session: Session, input: Vec<u8>| -> Peer {
        let mut cfg = crate::default_push_config();
        cfg.max_event_bytes = 4096;
        cfg.max_subscribers = 8;
        let router = crate::Router::<()>::public()
            .push_config(cfg)
            .build()
            .expect("router");
        let permit = router.hub().subscribe(&[], None).expect("permit");
        let mut peer = Peer::new(
            Start {
                accept: b"bfd".to_vec(),
                session,
                config: cfg,
                permit,
            },
            input,
            Instant::now(),
        );
        peer.output.clear();
        peer.pos = 0;
        peer
    };
    let mk_wake = || -> Arc<OwnedFd> {
        let raw = std::os::linux::eventfd2(0, 0x800 | 0x8_0000);
        assert!(raw >= 0);
        Arc::new(unsafe { OwnedFd::from_raw_fd(raw as i32) })
    };
    let mk_stream_pair = || -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        let _ = server.set_nonblocking(true);
        (server, client)
    };
    let client_text_frame = |payload: &[u8]| -> Vec<u8> {
        let mask = [1u8, 2, 3, 4];
        let mut out = Vec::with_capacity(6 + payload.len());
        out.push(0x81);
        out.push(0x80 | (payload.len() as u8));
        out.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            out.push(b ^ mask[i & 3]);
        }
        out
    };
    let wake = mk_wake();
    let close_1011 = server_frame(OP_CLOSE, &close_payload(1011));
    let close_1008 = server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY));

    let m = DuplexMetrics::new();
    let pool = Workers::new(1, 1, Duration::from_secs(2))
        .expect("pool")
        .with_metrics(&m);
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let entered = Arc::new(AtomicBool::new(false));
    let g = gate.clone();
    let e = entered.clone();
    let s_hold = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        move |_, _| {
            e.store(true, Ordering::Release);
            let (lock, cv) = &*g;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            Ok(Reply::Send(b"{}".to_vec()))
        },
    )
    .on_workers(&pool);
    let mut p_hold = mk_peer(s_hold, Vec::new());
    p_hold.dispatch(Input::Frame(Json::Bool(true)), &wake);
    let (step, res, _) = p_hold
        .pending
        .take()
        .expect("hold admit pending")
        .done
        .recv()
        .expect("hold admit done");
    p_hold.session.step = Some(step);
    p_hold.answer(res);
    p_hold.output.clear();
    p_hold.pos = 0;
    p_hold.dispatch(Input::Frame(Json::Null), &wake);
    while !entered.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(1));
    }

    // 1. Default (defer_before_first == false): before_first under full pool still closes 1011.
    let def_bf = Arc::new(AtomicUsize::new(0));
    let dbf = def_bf.clone();
    let s_def = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
    )
    .before_first(move || {
        dbf.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .on_workers(&pool)
    .on_admission_overload(b"\"busy\"".to_vec());
    let mut p_def = mk_peer(s_def, Vec::new());
    let (mut srv_d, _cli_d) = mk_stream_pair();
    let _ = p_def.drive(&mut srv_d, false, &wake);
    check(
        "default closes 1011 without running guard",
        p_def.closing
            && p_def.output == close_1011
            && p_def.session.guards.is_empty()
            && !p_def.deferring_guard()
            && def_bf.load(Ordering::SeqCst) == 0,
    );

    // 2. Opt-in (defer_before_first == true): defers cleanly without popping guard or reading frames.
    let opt_bf = Arc::new(AtomicUsize::new(0));
    let opt_admit = Arc::new(AtomicUsize::new(0));
    let obf = opt_bf.clone();
    let oad = opt_admit.clone();
    // The guard waits here until the test has looked at the peer: a worker that finishes it
    // sooner lets the same `drive` call go on to the admission and beyond. It waits at most
    // 5 s, longer than the pool's own 2 s; a wait that ran out fails the check below.
    let opt_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let og = opt_gate.clone();
    let gate_late = Arc::new(AtomicBool::new(false));
    let gl = gate_late.clone();
    let pipelined = client_text_frame(b"true");
    let pipelined_len = pipelined.len();
    let s_opt = Session::new(
        |v| Ok(v),
        move |_| {
            oad.fetch_add(1, Ordering::SeqCst);
            Ok(((), b"{\"ok\":true}".to_vec()))
        },
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
    )
    .before_first(move || {
        obf.fetch_add(1, Ordering::SeqCst);
        let (lock, cv) = &*og;
        let open = lock.lock().unwrap();
        let (_open, wait) = cv
            .wait_timeout_while(open, Duration::from_secs(5), |open| !*open)
            .unwrap();
        gl.store(wait.timed_out(), Ordering::SeqCst);
        Ok(())
    })
    .on_workers(&pool)
    .on_admission_overload(b"\"busy\"".to_vec())
    .defer_before_first_on_overload();
    let mut p_opt = mk_peer(s_opt, pipelined);
    let (mut srv_o, mut cli_o) = mk_stream_pair();
    let _ = cli_o.write_all(&client_text_frame(b"false"));
    let closed_early = p_opt.drive(&mut srv_o, true, &wake);
    check(
        "opt-in defers without close, guard intact, deadline set, no frame read",
        !closed_early
            && !p_opt.closing
            && p_opt.session.guards.len() == 1
            && p_opt.deferring_guard()
            && p_opt.next_deadline().is_some()
            && p_opt.input.len() == pipelined_len
            && opt_bf.load(Ordering::SeqCst) == 0
            && opt_admit.load(Ordering::SeqCst) == 0
            && m.snapshot().deferred == 1
            && m.snapshot().deferred_total == 1,
    );
    // Calling again before retry_at does not double-count deferred_total. retry_at is only 2 ms
    // away: a call that came after it may rightly set a new one, so it is made again, for at
    // most 2 s. A deadline that changed before retry_at ends the loop and fails the check.
    let give_up = Instant::now() + Duration::from_secs(2);
    let mut d1 = p_opt.next_deadline();
    let _ = p_opt.drive(&mut srv_o, true, &wake);
    while p_opt.next_deadline() != d1
        && d1.is_some_and(|at| Instant::now() >= at)
        && Instant::now() < give_up
    {
        d1 = p_opt.next_deadline();
        let _ = p_opt.drive(&mut srv_o, true, &wake);
    }
    check(
        "opt-in zero busy loop before retry_at",
        p_opt.next_deadline() == d1
            && m.snapshot().deferred == 1
            && m.snapshot().deferred_total == 1
            && p_opt.input.len() == pipelined_len,
    );

    // 3. Peer dropped while deferred returns deferred gauge to 0.
    let s_drop = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
    )
    .before_first(|| Ok(()))
    .on_workers(&pool)
    .defer_before_first_on_overload();
    let mut p_drop = mk_peer(s_drop, Vec::new());
    let (mut srv_dr, _cli_dr) = mk_stream_pair();
    let _ = p_drop.drive(&mut srv_dr, false, &wake);
    check("deferred gauge == 2 with two waiting peers", m.snapshot().deferred == 2);
    drop(p_drop);
    check("deferred gauge == 1 after dropping waiting peer", m.snapshot().deferred == 1);

    // 4. Immutable 5s admission deadline fires cleanly under sustained saturation (no bypass).
    let exp_bf = Arc::new(AtomicUsize::new(0));
    let ebf = exp_bf.clone();
    let s_exp = Session::new(
        |v| Ok(v),
        |_| Ok(((), b"{}".to_vec())),
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"{}".to_vec())),
    )
    .before_first(move || {
        ebf.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .on_workers(&pool)
    .defer_before_first_on_overload();
    let mut p_exp = mk_peer(s_exp, client_text_frame(b"true"));
    let (mut srv_e, _cli_e) = mk_stream_pair();
    let _ = p_exp.drive(&mut srv_e, false, &wake);
    check("exp: deferred before deadline", p_exp.deferring_guard() && m.snapshot().deferred == 2);
    p_exp.opened = Instant::now() - Duration::from_secs(6);
    let _ = p_exp.drive(&mut srv_e, false, &wake);
    check(
        "exp: 5s admission deadline closes 1008, clears deferred, never bypasses before_first",
        p_exp.closing
            && p_exp.output == close_1008
            && !p_exp.deferring_guard()
            && exp_bf.load(Ordering::SeqCst) == 0
            && m.snapshot().deferred == 1,
    );

    // 5. Release holder and confirm deferred opt-in peer runs before_first once then admits once.
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    while pool.in_flight() > 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = p_hold.pending.take().expect("hold pending").done.recv();
    drop(p_hold);

    let _ = p_opt.drive(&mut srv_o, false, &wake);
    check(
        "opt-in dispatched after capacity frees and cleared deferred",
        p_opt.pending.is_some()
            && !gate_late.load(Ordering::SeqCst)
            && !p_opt.deferring_guard()
            && p_opt.session.guards.is_empty()
            && m.snapshot().deferred == 0,
    );
    {
        let (lock, cv) = &*opt_gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    // Longer than the 5 s admission deadline, so a peer that is never admitted fails the check
    // below instead of hanging here.
    let give_up = Instant::now() + Duration::from_secs(10);
    while (p_opt.pending.is_some() || !p_opt.session.admitted) && Instant::now() < give_up {
        let _ = p_opt.drive(&mut srv_o, false, &wake);
        std::thread::sleep(Duration::from_millis(1));
    }
    check(
        "opt-in ran before_first once then admitted once",
        !p_opt.closing
            && p_opt.session.admitted
            && opt_bf.load(Ordering::SeqCst) == 1
            && opt_admit.load(Ordering::SeqCst) == 1,
    );
    drop(p_opt);
    let snap = m.snapshot();
    check("before_first_defer: metrics conservation holds", snap.is_conserved());

    failures
}

/// Liveness on the default limits (heartbeat 15 s, idle limit 45 s) over a loopback socket
/// pair. `drive` reads the real clock, so virtual time passes by moving every stamp of the
/// peer back by the same step; nothing sleeps. The rule: a peer not heard for a heartbeat is
/// asked (ping) whatever the server has sent it meanwhile, so a client that answers every
/// ping is never closed as idle, and one that answers nothing is closed (1001) at the limit.
/// A server that is itself quiet for a heartbeat pings too, even a client it has just heard.
pub(crate) fn self_check_liveness() -> Vec<String> {
    use std::net::TcpListener;
    use std::os::fd::FromRawFd;

    const STEP_MS: u64 = 600;

    #[derive(Clone, Copy)]
    struct Case {
        name: &'static str,
        /// The server has a message for the client at every step.
        busy: bool,
        /// The client answers each ping with a pong.
        answers: bool,
        /// First byte of the frame the client sends unasked every 3 s, 0 for none.
        sends: u8,
        /// A ping each heartbeat; otherwise none is due.
        pinged: bool,
        run_ms: u64,
    }
    struct Seen {
        messages: usize,
        pings: Vec<u64>,
        close: Option<(u64, u16)>,
    }

    fn client_frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [1u8, 2, 3, 4];
        let mut out = vec![first, 0x80 | (payload.len() as u8)];
        out.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            out.push(b ^ mask[i & 3]);
        }
        out
    }

    fn run(case: Case) -> Seen {
        let target: Arc<Mutex<Option<Notify>>> = Arc::new(Mutex::new(None));
        let slot = target.clone();
        // Every client message gets a reply, as every session step must.
        let session = Session::notified(
            |v| Ok(v),
            move |_, notify| {
                *slot.lock().unwrap() = Some(notify);
                Ok(((), b"true".to_vec()))
            },
            |v| Ok(v),
            |_, _| Ok(Reply::Send(b"null".to_vec())),
            |_, bytes| Ok(Reply::Send(bytes)),
        );
        let cfg = crate::default_push_config();
        let router = crate::Router::<()>::public().push_config(cfg).build().expect("router");
        let permit = router.hub().subscribe(&[], None).expect("permit");
        let start = Start { accept: b"live".to_vec(), session, config: cfg, permit };
        let mut peer = Peer::new(start, client_frame(0x81, b"true"), Instant::now());
        peer.output.clear();
        let raw = std::os::linux::eventfd2(0, 0x800 | 0x8_0000);
        assert!(raw >= 0);
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(raw as i32) });
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (mut server, _) = listener.accept().expect("accept");
        server.set_nonblocking(true).expect("nonblocking");
        server.set_nodelay(true).expect("nodelay");
        client.set_nonblocking(true).expect("nonblocking");
        client.set_nodelay(true).expect("nodelay");

        assert!(!peer.drive(&mut server, true, &wake) && peer.session.admitted, "admission");
        let mut seen = Seen { messages: 0, pings: Vec::new(), close: None };
        let mut wire: Vec<u8> = Vec::new();
        let mut at = 0;
        while at < case.run_ms && seen.close.is_none() {
            at += STEP_MS;
            let step = Duration::from_millis(STEP_MS);
            peer.opened -= step;
            peer.heard -= step;
            peer.sent -= step;
            peer.asked -= step;
            peer.queued -= step;
            if case.busy {
                let sent = target.lock().unwrap().as_ref().map(|n| n.send(b"[1]"));
                assert!(sent == Some(Ok(())), "notice");
            }
            if case.sends != 0 && at % 3000 == 0 {
                let payload: &[u8] = if case.sends == 0x81 { b"[2]" } else { b"" };
                client.write_all(&client_frame(case.sends, payload)).expect("client write");
            }
            let ended = peer.drive(&mut server, true, &wake);
            let mut chunk = [0u8; 4096];
            loop {
                match client.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => wire.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            // Server frames here are unmasked and shorter than 126 bytes.
            while wire.len() >= 2 && wire.len() >= 2 + wire[1] as usize {
                let frame: Vec<u8> = wire.drain(..2 + wire[1] as usize).collect();
                match frame[0] & 15 {
                    OP_PING => {
                        seen.pings.push(at);
                        if case.answers {
                            client.write_all(&client_frame(0x8a, &frame[2..])).expect("pong");
                        }
                    }
                    OP_CLOSE => seen.close = Some((at, u16::from_be_bytes([frame[2], frame[3]]))),
                    _ => seen.messages += 1,
                }
            }
            if ended && seen.close.is_none() {
                seen.close = Some((at, 0));
            }
        }
        seen
    }

    let mut failures = Vec::new();
    let quiet = Case { name: "", busy: false, answers: true, sends: 0, pinged: true, run_ms: 180_000 };
    let cases = [
        // Must stay open for three minutes, four times the idle limit.
        (Case { name: "quiet server, client only answers pings", ..quiet }, true),
        (Case { name: "busy server, client only answers pings", busy: true, ..quiet }, true),
        (Case { name: "quiet server, client sends data every 3 s", answers: false, sends: 0x81, pinged: false, ..quiet }, true),
        (Case { name: "busy server, client sends data every 3 s", busy: true, answers: false, sends: 0x81, pinged: false, ..quiet }, true),
        (Case { name: "quiet server, client sends only unasked pongs", answers: false, sends: 0x8a, ..quiet }, true),
        (Case { name: "busy server, client sends only unasked pongs", busy: true, answers: false, sends: 0x8a, pinged: false, ..quiet }, true),
        // Must be asked within a heartbeat and closed at the limit, neither early nor late.
        (Case { name: "quiet server, silent client", answers: false, ..quiet }, false),
        (Case { name: "busy server, silent client", busy: true, answers: false, ..quiet }, false),
    ];
    for (case, stays) in cases {
        let seen = run(case);
        let first = seen.pings.first().copied();
        let what = format!(
            "{}: {} messages, {} pings (first at {:?} ms), close {:?} (ms, code)",
            case.name, seen.messages, seen.pings.len(), first, seen.close,
        );
        if std::env::var("CASCABEL_LIVENESS_TRACE").is_ok() {
            println!("duplex liveness: {}", what);
        }
        if stays && seen.close.is_some() {
            failures.push(format!("duplex liveness: live client closed; {}", what));
        }
        // 180 s hold 12 heartbeats.
        let due = if case.pinged { 11..=13 } else { 0..=0 };
        if stays && !due.contains(&seen.pings.len()) {
            failures.push(format!("duplex liveness: {:?} pings expected; {}", due, what));
        }
        if !stays {
            if !matches!(seen.close, Some((at, 1001)) if (45_000..=45_000 + STEP_MS).contains(&at)) {
                failures.push(format!("duplex liveness: silent client not closed 1001 at 45 s; {}", what));
            }
            if !first.is_some_and(|at| (15_000..=15_000 + STEP_MS).contains(&at)) {
                failures.push(format!("duplex liveness: silent client not pinged at 15 s; {}", what));
            }
        }
    }
    failures
}

/// Combined duplex internal self-check entry point (reply limits + admission + metrics + before_first_defer).
pub(crate) fn self_check() -> Vec<String> {
    let mut failures = self_check_reply_limit();
    failures.extend(self_check_admission());
    failures.extend(self_check_metrics());
    failures.extend(self_check_before_first_defer());
    failures
}
