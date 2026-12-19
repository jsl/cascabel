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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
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

type Completion = (Handler, Outcome);

struct Job {
    step: Handler,
    value: Input,
    done: SyncSender<Completion>,
    cancelled: Arc<AtomicBool>,
    wake: Arc<OwnedFd>,
    expires: Instant,
}

struct Pending {
    done: Receiver<Completion>,
    cancelled: Arc<AtomicBool>,
    expires: Instant,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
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
            let count = used.clone();
            std::thread::Builder::new().spawn(move || loop {
                let next = match jobs.lock() {
                    Ok(rx) => rx.recv(),
                    Err(_) => break,
                };
                let Ok(mut job) = next else {
                    break;
                };
                if job.cancelled.load(Ordering::Acquire) || Instant::now() >= job.expires {
                    count.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let result = (job.step)(job.value);
                count.fetch_sub(1, Ordering::AcqRel);
                if job.done.try_send((job.step, result)).is_ok() {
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
        })
    }

    /// Number of jobs reserved, queued or executing.
    pub fn in_flight(&self) -> usize {
        self.used.load(Ordering::Acquire).min(self.capacity)
    }

    fn submit(
        &self,
        step: Handler,
        value: Input,
        wake: Arc<OwnedFd>,
        limit: Instant,
    ) -> Option<Pending> {
        let expires = limit.min(Instant::now() + self.timeout);
        if self.used.fetch_add(1, Ordering::AcqRel) >= self.capacity {
            self.used.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        let (tx, done) = sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = Job {
            step,
            value,
            done: tx,
            wake,
            expires,
            cancelled: cancelled.clone(),
        };
        if self.queue.try_send(job).is_err() {
            self.used.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(Pending {
            done,
            cancelled,
            expires,
        })
    }
}

/// Unless on_workers is selected, all callbacks run on the reactor thread and must be
/// bounded and nonblocking. Capture only owned, per-peer state. Each command
/// must check its current authorization in the application.
pub struct Session {
    inbox: Option<Inbox>,
    guards: std::collections::VecDeque<Guard>,
    recover: bool,
    step: Option<Handler>,
    workers: Option<Workers>,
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
            admitted: false,
            recover: rejected.is_some(),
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
    codec: JsonPeer,
    input: Vec<u8>,
    output: Vec<u8>,
    pos: usize,
    closing: bool,
    idle: Duration,
    heartbeat: Duration,
    write: Duration,
    max_reply: usize,
    opened: Instant,
    heard: Instant,
    sent: Instant,
    queued: Instant,
}

impl Peer {
    pub fn new(start: Start, input: Vec<u8>, now: Instant) -> Self {
        let cfg = start.config;
        let duration =
            |millis, fallback| Duration::from_millis(if millis == 0 { fallback } else { millis });
        Self {
            _permit: start.permit,
            session: start.session,
            pending: None,
            prefer_frame: false,
            codec: JsonPeer::new(),
            input,
            output: crate::ws::switching_head(&start.accept),
            pos: 0,
            closing: false,
            idle: duration(cfg.ws_idle_ms, 45000),
            heartbeat: duration(cfg.heartbeat_ms, 15000),
            write: duration(cfg.write_timeout_ms, 5000),
            max_reply: cfg.max_event_bytes.min(65536),
            opened: now,
            heard: now,
            sent: now,
            queued: now,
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
        self.closing = true;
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

    fn notice(&mut self, wake: &Arc<OwnedFd>, now: Instant) -> bool {
        if !self.session.admitted {
            return false;
        }
        let Some(inbox) = &self.session.inbox else {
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
            None => self.close(1011),
            Some(None) => return false,
            Some(Some(signal)) => self.dispatch(Input::Notice(signal), wake),
        }
        true
    }

    fn dispatch(&mut self, value: Input, wake: &Arc<OwnedFd>) {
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
            self.pending = pool.submit(step, value, wake.clone(), limit);
            if self.pending.is_none() {
                self.close(1011);
            }
        } else {
            let result = step(value);
            self.session.step = Some(step);
            self.answer(result);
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
                if (4000..=4999).contains(&code) && json.len() <= self.max_reply.min(4096) =>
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
                if now >= wait.expires {
                    self.close(1011);
                    continue;
                }
                match wait.done.try_recv() {
                    Ok((step, result)) => {
                        self.pending = None;
                        self.session.step = Some(step);
                        self.answer(result);
                    }
                    Err(TryRecvError::Empty) => return false,
                    Err(TryRecvError::Disconnected) => self.close(1011),
                }
                continue;
            }
            if let Some(check) = self.session.guards.pop_front() {
                self.queued = now;
                self.dispatch(Input::Before(check), wake);
                continue;
            }
            if !self.prefer_frame && self.notice(wake, now) {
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
                    if now.duration_since(self.sent) >= self.heartbeat {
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
                            if self.prefer_frame && self.notice(wake, now) {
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
