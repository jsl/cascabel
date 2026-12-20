//! Connection admission precedes wrapping. The accept loop never invokes an application handler.
use crate::{Dispatch, Poll};
use cascabel::{Error, Method, Request, Response, Router};
use cascabel::server::{Transport, read_request};
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::linux;
use std::sync::{Arc, Condvar, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Limits {
    pub connections: usize,
    pub handshakes: usize,
    pub streams: usize,
    pub workers: usize,
    pub requests: usize,
    pub reply_bytes: usize,
    pub request_timeout: Duration,
    pub transport_timeout: Duration,
    pub grace: Duration,
}

/// Additive admission and aggregate request-byte budgets for `serve_bounded`.
#[derive(Clone, Copy)]
pub struct Budgets {
    pub max_per_peer_connections: usize,
    pub max_request_bytes: usize,
    pub max_aggregate_request_bytes: usize,
}

/// Optional outer probe and request-admission gate for `serve_bounded_with_gate`.
pub trait RequestGate: Send + Sync {
    /// Answers out-of-band health/readiness probes without entering the dispatch pool.
    fn probe(&self, req: &Request) -> Option<Response>;
    /// Wraps admitted dispatch execution (e.g., linear `InFlightToken` lifecycle tracking).
    fn execute(&self, dispatch_fn: &mut dyn FnMut() -> Option<Response>) -> Option<Response>;
}

struct Connection {
    socket: Arc<TcpStream>,
    worker: JoinHandle<()>,
    expires: Instant,
    streaming: Arc<AtomicBool>,
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => ip,
        },
        IpAddr::V4(_) => ip,
    }
}

struct PeerCap {
    limit: usize,
    counts: Mutex<HashMap<IpAddr, usize>>,
}

struct PeerLease {
    cap: Arc<PeerCap>,
    ip: IpAddr,
}

impl PeerCap {
    fn new(limit: usize) -> Arc<Self> {
        Arc::new(PeerCap { limit, counts: Mutex::new(HashMap::new()) })
    }

    fn try_acquire(self: &Arc<Self>, raw_ip: IpAddr) -> Option<PeerLease> {
        let ip = canonical_ip(raw_ip);
        let mut counts = self.counts.lock().unwrap();
        let current = counts.get(&ip).copied().unwrap_or(0);
        if current >= self.limit {
            return None;
        }
        counts.insert(ip, current + 1);
        Some(PeerLease { cap: Arc::clone(self), ip })
    }
}

impl Drop for PeerLease {
    fn drop(&mut self) {
        let mut counts = self.cap.counts.lock().unwrap();
        if let Some(n) = counts.get_mut(&self.ip) {
            if *n <= 1 {
                counts.remove(&self.ip);
            } else {
                *n -= 1;
            }
        }
    }
}

struct ByteBudget {
    limit: usize,
    used: Mutex<usize>,
}

struct ByteLease {
    budget: Arc<ByteBudget>,
    reserved: usize,
}

impl ByteBudget {
    fn new(limit: usize) -> Arc<Self> {
        Arc::new(ByteBudget { limit, used: Mutex::new(0) })
    }
}

impl ByteLease {
    fn new(budget: Arc<ByteBudget>) -> Self {
        ByteLease { budget, reserved: 0 }
    }

    fn try_grow(&mut self, extra: usize) -> bool {
        if extra == 0 {
            return true;
        }
        let mut used = self.budget.used.lock().unwrap();
        let next = match used.checked_add(extra) {
            Some(v) if v <= self.budget.limit => v,
            _ => return false,
        };
        *used = next;
        self.reserved += extra;
        true
    }
}

impl Drop for ByteLease {
    fn drop(&mut self) {
        if self.reserved > 0 {
            let mut used = self.budget.used.lock().unwrap();
            *used = used.saturating_sub(self.reserved);
        }
    }
}

/// Upper bound between disconnect checks while a request waits for its worker. An integer:
/// a `Duration` constant needs `const_eval` in the verified build.
const DISCONNECT_CHECK_MS: u64 = 1;
// On a one-request socket, retire queued work on reset or peer shutdown.
fn gone(socket: &TcpStream) -> bool {
    match socket.peek(&mut [0u8; 1]) {
        Ok(n) => n == 0,
        Err(e) => e.kind() != ErrorKind::WouldBlock && e.kind() != ErrorKind::Interrupted,
    }
}

fn receive(mut pending: Poll, socket: &TcpStream) -> Option<Response> {
    loop {
        match pending {
            Poll::Done(result) => return result.response,
            Poll::Waiting(ticket) => {
                if gone(socket) {
                    ticket.disconnect();
                    return None;
                }
                ticket.slot.settle(Instant::now() + Duration::from_millis(DISCONNECT_CHECK_MS));
                pending = ticket.poll();
            }
        }
    }
}

fn read_request_bounded<T: Transport>(
    stream: &mut T,
    body_limit: usize,
    budgets: Option<Budgets>,
    byte_budget: Option<&Arc<ByteBudget>>,
) -> Result<(Request, Option<ByteLease>), Error> {
    let (b, bb) = match (budgets, byte_budget) {
        (Some(b), Some(bb)) => (b, bb),
        _ => return read_request(stream, body_limit).map(|req| (req, None)),
    };
    let mut lease = ByteLease::new(Arc::clone(bb));
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut scanner = cascabel::pure::HeadScanner::new(cascabel::pure::MAX_HEAD_BYTES);
    let end = loop {
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(_) => return Err(Error::new(408, "request timeout")),
        };
        if n == 0 {
            return Err(Error::bad_request("connection closed before the head ended"));
        }
        if !lease.try_grow(n) {
            return Err(Error::new(503, "aggregate request byte budget exceeded"));
        }
        buffer.extend_from_slice(&chunk[..n]);
        match scanner.advance(&buffer) {
            cascabel::pure::HeadScanStatus::Found(end) => break end,
            cascabel::pure::HeadScanStatus::TooLarge => {
                return Err(Error::new(431, "request head too large"));
            }
            cascabel::pure::HeadScanStatus::Pending => {
                if buffer.len() > b.max_request_bytes {
                    return Err(Error::new(413, "request exceeds byte budget"));
                }
            }
        }
    };
    let head = cascabel::http::parse_head(&buffer[..end])?;
    let effective_body_limit = body_limit.min(b.max_request_bytes);
    let length = cascabel::http::body_length(&head, effective_body_limit)?;
    let total_bytes = match end.checked_add(length) {
        Some(total) if total <= b.max_request_bytes => total,
        _ => return Err(Error::new(413, "request exceeds byte budget")),
    };
    let _ = total_bytes;
    cascabel::http::validate_host_header(&head.headers)?;
    cascabel::http::validate_content_type_header(&head.headers)?;
    let mut body: Vec<u8> = buffer[end..].to_vec();
    if body.len() > length {
        body.truncate(length);
    }
    if body.len() < length {
        let already = buffer.len() - end;
        if length > already && !lease.try_grow(length - already) {
            return Err(Error::new(503, "aggregate request byte budget exceeded"));
        }
        let mut expects_continue = false;
        for (key, value) in head.headers.iter() {
            if key.eq_ignore_ascii_case("expect") && value.eq_ignore_ascii_case("100-continue") {
                expects_continue = true;
            }
        }
        if expects_continue {
            let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        }
    }
    while body.len() < length {
        let want = length - body.len();
        let take = if want < chunk.len() { want } else { chunk.len() };
        let n = match stream.read(&mut chunk[..take]) {
            Ok(n) => n,
            Err(_) => return Err(Error::new(408, "request timeout")),
        };
        if n == 0 {
            return Err(Error::bad_request("connection closed before the body ended"));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let req = Request {
        method: head.method,
        path: head.path,
        query: head.query,
        headers: head.headers,
        body,
        peer: None,
    };
    Ok((req, Some(lease)))
}

struct Service {
    dispatch: Dispatch,
    limits: Limits,
    budgets: Option<Budgets>,
    peer_cap: Option<Arc<PeerCap>>,
    byte_budget: Option<Arc<ByteBudget>>,
    gate: Option<Arc<dyn RequestGate>>,
    body_limit: usize,
    handshakes: AtomicUsize,
    streams: AtomicUsize,
}

impl Service {
    fn handle<T: Transport>(&self, mut io: T, socket: &TcpStream, id: u64, streaming: &AtomicBool,
                            peer: IpAddr, prepare: &dyn Fn(Request, IpAddr) -> Request) {
        let timeout = Some(self.limits.transport_timeout);
        if io.set_read_timeout(timeout).is_err() || io.set_write_timeout(timeout).is_err() { return; }
        let mut head = false;
        let response = match read_request_bounded(&mut io, self.body_limit, self.budgets, self.byte_budget.as_ref()) {
            Err(error) => Response::from_error(&error),
            Ok((req, _lease)) => {
                head = req.method == Method::Head;
                if let Some(gate) = &self.gate {
                    if let Some(probe_resp) = gate.probe(&req) {
                        probe_resp
                    } else {
                        let prepared = prepare(req, peer);
                        let mut pending_req = Some(prepared);
                        let dispatch = &self.dispatch;
                        let timeout = self.limits.request_timeout;
                        let mut run_dispatch = || -> Option<Response> {
                            let req_owned = pending_req.take()?;
                            let deadline = Instant::now() + timeout;
                            // The transport is idle during this interval. Both descriptors share O_NONBLOCK.
                            if socket.set_nonblocking(true).is_err() { return None; }
                            let outcome = receive(dispatch.submit(id, req_owned, deadline), socket);
                            if socket.set_nonblocking(false).is_err() { return None; }
                            outcome
                        };
                        match gate.execute(&mut run_dispatch) {
                            Some(reply) => reply,
                            None => return,
                        }
                    }
                } else {
                    let deadline = Instant::now() + self.limits.request_timeout;
                    // The transport is idle during this interval. Both descriptors share O_NONBLOCK.
                    if socket.set_nonblocking(true).is_err() { return; }
                    let outcome = receive(self.dispatch.submit(id, prepare(req, peer), deadline), socket);
                    if socket.set_nonblocking(false).is_err() { return; }
                    match outcome {
                        Some(reply) => reply,
                        None => return,
                    }
                }
            }
        };
        if let Some(events) = &response.stream {
            if head {
                let _ = io.write_all(&response.stream_head());
            } else if self.streams.fetch_add(1, Ordering::SeqCst) < self.limits.streams {
                streaming.store(true, Ordering::SeqCst);
                if events.websocket.is_some() { cascabel::ws::run(&mut io, &response); }
                else { cascabel::sse::run(&mut io, &response); }
                self.streams.fetch_sub(1, Ordering::SeqCst);
            } else {
                self.streams.fetch_sub(1, Ordering::SeqCst);
                let _ = io.write_all(&Response::new(503).to_bytes(false));
            }
        } else {
            let _ = io.write_all(&response.to_bytes(head));
        }
        let _ = io.flush();
    }
}

/// Accept one request per connection. Set stop to close admission and drain.
/// prepare attaches the actual accepted peer on server versions supporting it.
pub fn serve<S, T, F, P>(listener: TcpListener, router: Router<S>, state: S, limits: Limits,
                         stop: Arc<AtomicBool>, wrap: F, prepare: P) -> io::Result<bool>
where S: Send + Sync + 'static, T: Transport + Send + 'static,
      F: Fn(TcpStream) -> Option<T> + Send + Sync + 'static,
      P: Fn(Request, IpAddr) -> Request + Send + Sync + 'static,
{
    serve_inner(listener, router, state, limits, None, None, stop, wrap, prepare)
}

/// Like `serve`, adding per-peer connection limits and aggregate in-flight request-byte accounting.
pub fn serve_bounded<S, T, F, P>(listener: TcpListener, router: Router<S>, state: S, limits: Limits,
                                 budgets: Budgets, stop: Arc<AtomicBool>, wrap: F, prepare: P) -> io::Result<bool>
where S: Send + Sync + 'static, T: Transport + Send + 'static,
      F: Fn(TcpStream) -> Option<T> + Send + Sync + 'static,
      P: Fn(Request, IpAddr) -> Request + Send + Sync + 'static,
{
    serve_inner(listener, router, state, limits, Some(budgets), None, stop, wrap, prepare)
}

/// Like `serve_bounded`, with an outer `RequestGate` for out-of-band probes and admission control.
pub fn serve_bounded_with_gate<S, T, F, P, G>(listener: TcpListener, router: Router<S>, state: S,
                                            limits: Limits, budgets: Budgets, stop: Arc<AtomicBool>,
                                            wrap: F, prepare: P, gate: Arc<G>) -> io::Result<bool>
where S: Send + Sync + 'static, T: Transport + Send + 'static,
      F: Fn(TcpStream) -> Option<T> + Send + Sync + 'static,
      P: Fn(Request, IpAddr) -> Request + Send + Sync + 'static,
      G: RequestGate + 'static,
{
    let gate_obj: Arc<dyn RequestGate> = gate;
    serve_inner(listener, router, state, limits, Some(budgets), Some(gate_obj), stop, wrap, prepare)
}

/// Upper bound between `stop` flag checks while the supervisor waits on the accept inbox.
/// Integers: `Duration` constants need `const_eval` in the verified build.
const STOP_CHECK_MS: u64 = 10;
/// Maximum accepted sockets buffered between the accept thread and supervisor.
const ACCEPT_INBOX_CAP: usize = 8;

const EPOLLIN: u32 = 0x001;
const EPOLL_CTL_ADD: u32 = 1;
const EPOLL_CLOEXEC: u32 = 0x8_0000;
const EFD_NONBLOCK: u32 = 0x800;
const EFD_CLOEXEC: u32 = 0x8_0000;
const EINTR: i32 = 4;
const EAGAIN: i32 = 11;
/// Passed to `epoll_wait` as Linux's `-1` infinite timeout: 0% idle CPU, zero polling.
const EPOLL_WAIT_INFINITE: u32 = 0xffff_ffff;
const TAG_LISTENER: u64 = 1;
const TAG_WAKE: u64 = 2;
const MAX_ACCEPT_EVENTS: usize = 2;
const WAKE_WRITE_RETRIES: usize = 4;

fn sys_ok(answer: isize) -> io::Result<u32> {
    if answer < 0 {
        Err(io::Error::from_raw_os_error((-answer) as i32))
    } else {
        Ok(answer as u32)
    }
}

fn encode_event(events: u32, tag: u64) -> [u8; 12] {
    let e = events.to_le_bytes();
    let d = tag.to_le_bytes();
    [e[0], e[1], e[2], e[3], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

fn decode_event(buf: &[u8], index: usize) -> (u32, u64) {
    let base = match index {
        0 => 0,
        1 => 12,
        _ => return (0, 0),
    };
    if base + 12 > buf.len() {
        return (0, 0);
    }
    let events = u32::from_le_bytes([buf[base], buf[base + 1], buf[base + 2], buf[base + 3]]);
    let tag = u64::from_le_bytes([
        buf[base + 4], buf[base + 5], buf[base + 6], buf[base + 7],
        buf[base + 8], buf[base + 9], buf[base + 10], buf[base + 11],
    ]);
    (events, tag)
}

pub(crate) fn create_accept_watcher(listener: &TcpListener) -> io::Result<(OwnedFd, Arc<OwnedFd>)> {
    listener.set_nonblocking(true)?;
    let ep_raw = sys_ok(linux::epoll_create1(EPOLL_CLOEXEC))?;
    let epfd = unsafe { OwnedFd::from_raw_fd(ep_raw as RawFd) };
    let wake_raw = sys_ok(linux::eventfd2(0, EFD_NONBLOCK | EFD_CLOEXEC))?;
    let wake_fd = Arc::new(unsafe { OwnedFd::from_raw_fd(wake_raw as RawFd) });
    let listener_ev = encode_event(EPOLLIN, TAG_LISTENER);
    sys_ok(linux::epoll_ctl_add(ep_raw, EPOLL_CTL_ADD, listener.as_raw_fd() as u32, Some(&listener_ev)))?;
    let wake_ev = encode_event(EPOLLIN, TAG_WAKE);
    sys_ok(linux::epoll_ctl_add(ep_raw, EPOLL_CTL_ADD, wake_fd.as_raw_fd() as u32, Some(&wake_ev)))?;
    Ok((epfd, wake_fd))
}

fn signal_eventfd(wake_fd: &OwnedFd) -> bool {
    let one = 1u64.to_le_bytes();
    let fd = wake_fd.as_raw_fd() as u32;
    let mut attempt = 0usize;
    while attempt <= WAKE_WRITE_RETRIES {
        let rc = linux::write(fd, &one);
        if rc == 8 || rc == -(EAGAIN as isize) {
            return true;
        }
        if rc == -(EINTR as isize) {
            attempt += 1;
            continue;
        }
        return false;
    }
    false
}

#[cfg(feature = "drain_test")]
pub(crate) mod drain_seam {
    use std::os::fd::OwnedFd;
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}};
    use std::thread;
    use std::time::Duration;

    /// Wake mode:
    /// 0 = normal eventfd write (retries EINTR, treats EAGAIN as already signaled),
    /// 1 = simulated wake write failure,
    /// 2 = sleep remaining grace (bounded) then fail,
    /// 3 = simulated transient EINTR once then normal eventfd write,
    /// 4 = simulated EAGAIN (saturated counter -> treated as signaled, still wakes test via real write).
    pub(crate) static TEST_WAKE_MODE: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static TEST_EXIT_DELAY_MS: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static TEST_EXIT_GATE_HOLD: AtomicBool = AtomicBool::new(false);
    pub(crate) static TEST_EXIT_GATE_ENTERED: AtomicBool = AtomicBool::new(false);
    pub(crate) static TEST_EXIT_BEFORE_DROP_LISTENER: AtomicBool = AtomicBool::new(false);
    pub(crate) static TEST_PAUSE_SUPERVISOR_READ: AtomicBool = AtomicBool::new(false);

    pub(crate) static WAKE_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static WAKE_EINTR_RETRIES: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static WAKE_SAW_EAGAIN: AtomicBool = AtomicBool::new(false);
    pub(crate) static WAKE_LAST_TIMEOUT_MS: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static WAKE_LAST_OK: AtomicBool = AtomicBool::new(false);
    pub(crate) static ACCEPT_JOINED: AtomicBool = AtomicBool::new(false);
    pub(crate) static ACCEPT_DROPPED_UNJOINED: AtomicBool = AtomicBool::new(false);
    pub(crate) static ACCEPT_LISTENER_DROPPED: AtomicBool = AtomicBool::new(false);
    pub(crate) static ACCEPT_EPFD_DROPPED: AtomicBool = AtomicBool::new(false);
    pub(crate) static ACCEPT_DONE: AtomicBool = AtomicBool::new(false);
    pub(crate) static INBOX_DROPPED_ON_CLOSE: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static INBOX_PEAK_LEN: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static INBOX_SPACE_WAIT: AtomicBool = AtomicBool::new(false);
    pub(crate) static LAST_WAKE_FD: Mutex<Option<Arc<OwnedFd>>> = Mutex::new(None);

    pub(crate) fn reset() {
        TEST_WAKE_MODE.store(0, Ordering::SeqCst);
        TEST_EXIT_DELAY_MS.store(0, Ordering::SeqCst);
        TEST_EXIT_GATE_HOLD.store(false, Ordering::SeqCst);
        TEST_EXIT_GATE_ENTERED.store(false, Ordering::SeqCst);
        TEST_EXIT_BEFORE_DROP_LISTENER.store(false, Ordering::SeqCst);
        TEST_PAUSE_SUPERVISOR_READ.store(false, Ordering::SeqCst);
        WAKE_ATTEMPTS.store(0, Ordering::SeqCst);
        WAKE_EINTR_RETRIES.store(0, Ordering::SeqCst);
        WAKE_SAW_EAGAIN.store(false, Ordering::SeqCst);
        WAKE_LAST_TIMEOUT_MS.store(0, Ordering::SeqCst);
        WAKE_LAST_OK.store(false, Ordering::SeqCst);
        ACCEPT_JOINED.store(false, Ordering::SeqCst);
        ACCEPT_DROPPED_UNJOINED.store(false, Ordering::SeqCst);
        ACCEPT_LISTENER_DROPPED.store(false, Ordering::SeqCst);
        ACCEPT_EPFD_DROPPED.store(false, Ordering::SeqCst);
        ACCEPT_DONE.store(false, Ordering::SeqCst);
        INBOX_DROPPED_ON_CLOSE.store(0, Ordering::SeqCst);
        INBOX_PEAK_LEN.store(0, Ordering::SeqCst);
        INBOX_SPACE_WAIT.store(false, Ordering::SeqCst);
        *LAST_WAKE_FD.lock().unwrap() = None;
    }

    pub(crate) fn save_wake_fd(fd: &Arc<OwnedFd>) {
        *LAST_WAKE_FD.lock().unwrap() = Some(Arc::clone(fd));
    }

    pub(crate) fn release_saved_wake_fd() -> bool {
        let fd = LAST_WAKE_FD.lock().unwrap().take();
        match fd {
            Some(w) => super::signal_eventfd(&w),
            None => false,
        }
    }

    pub(crate) fn clear_saved_wake_fd() {
        *LAST_WAKE_FD.lock().unwrap() = None;
    }

    pub(crate) fn wait_exit_hook() {
        let delay_ms = TEST_EXIT_DELAY_MS.load(Ordering::SeqCst);
        if TEST_EXIT_GATE_HOLD.load(Ordering::SeqCst) {
            TEST_EXIT_GATE_ENTERED.store(true, Ordering::SeqCst);
            while TEST_EXIT_GATE_HOLD.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
        } else if delay_ms > 0 {
            TEST_EXIT_GATE_ENTERED.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(delay_ms as u64));
        }
    }
}

pub(crate) struct AcceptQueue {
    items: VecDeque<io::Result<(TcpStream, SocketAddr)>>,
    pub(crate) closed: bool,
    pub(crate) done: bool,
    waiting_space: bool,
}

pub(crate) struct AcceptInbox {
    pub(crate) queue: Mutex<AcceptQueue>,
    pub(crate) ready: Condvar,
    space: Condvar,
    cap: usize,
}

impl AcceptInbox {
    pub(crate) fn new(cap: usize) -> Arc<Self> {
        Arc::new(AcceptInbox {
            queue: Mutex::new(AcceptQueue {
                items: VecDeque::new(),
                closed: false,
                done: false,
                waiting_space: false,
            }),
            ready: Condvar::new(),
            space: Condvar::new(),
            cap,
        })
    }

    fn close_queue(&self) -> (bool, bool, usize) {
        let (already_done, waiting_space, dropped) = {
            let mut q = self.queue.lock().unwrap();
            q.closed = true;
            let dropped = std::mem::take(&mut q.items);
            (q.done, q.waiting_space, dropped)
        };
        let dropped_count = dropped.len();
        drop(dropped);
        self.ready.notify_all();
        self.space.notify_all();
        (already_done, waiting_space, dropped_count)
    }

    fn is_done(&self) -> bool {
        self.queue.lock().unwrap().done
    }

    fn wait_done(&self, drain_deadline: Instant) -> bool {
        let mut q = self.queue.lock().unwrap();
        while !q.done {
            let remaining = drain_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            q = self.ready.wait_timeout(q, remaining).unwrap().0;
        }
        true
    }

    fn wait_next(&self, timeout: Duration) -> Option<io::Result<(TcpStream, SocketAddr)>> {
        let mut q = self.queue.lock().unwrap();
        if let Some(item) = q.items.pop_front() {
            if q.items.len() + 1 == self.cap {
                drop(q);
                self.space.notify_one();
            }
            return Some(item);
        }
        if timeout.is_zero() {
            return None;
        }
        q = self.ready.wait_timeout(q, timeout).unwrap().0;
        let item = q.items.pop_front();
        if item.is_some() && q.items.len() + 1 == self.cap {
            drop(q);
            self.space.notify_one();
        }
        item
    }
}

fn wake_accept(wake_fd: &OwnedFd, remaining: Duration, record: bool) -> bool {
    #[cfg(feature = "drain_test")]
    {
        if record {
            drain_seam::WAKE_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
            drain_seam::WAKE_LAST_TIMEOUT_MS.store(remaining.as_millis() as usize, Ordering::SeqCst);
        }
        let mode = drain_seam::TEST_WAKE_MODE.load(Ordering::SeqCst);
        if mode == 1 {
            if record {
                drain_seam::WAKE_LAST_OK.store(false, Ordering::SeqCst);
            }
            return false;
        }
        if mode == 2 {
            if !remaining.is_zero() {
                thread::sleep(remaining);
            }
            if record {
                drain_seam::WAKE_LAST_OK.store(false, Ordering::SeqCst);
            }
            return false;
        }
        if mode == 3 {
            drain_seam::WAKE_EINTR_RETRIES.fetch_add(1, Ordering::SeqCst);
            let ok = signal_eventfd(wake_fd);
            if record {
                drain_seam::WAKE_LAST_OK.store(ok, Ordering::SeqCst);
            }
            return ok;
        }
        if mode == 4 {
            drain_seam::WAKE_SAW_EAGAIN.store(true, Ordering::SeqCst);
            // Kernel eventfd counter saturation (-EAGAIN) means EPOLLIN is already asserted;
            // still perform a real write here because the test didn't fill u64::MAX - 1.
            let ok = signal_eventfd(wake_fd);
            if record {
                drain_seam::WAKE_LAST_OK.store(ok, Ordering::SeqCst);
            }
            return ok;
        }
    }
    let _ = remaining;
    let _ = record;
    let ok = signal_eventfd(wake_fd);
    #[cfg(feature = "drain_test")]
    if record {
        drain_seam::WAKE_LAST_OK.store(ok, Ordering::SeqCst);
    }
    ok
}

pub(crate) struct AcceptHandle {
    inbox: Arc<AcceptInbox>,
    wake_fd: Arc<OwnedFd>,
    thread: Option<JoinHandle<()>>,
    wake_attempted: bool,
    wake_succeeded: bool,
    drained: Option<bool>,
}

impl AcceptHandle {
    pub(crate) fn new(inbox: Arc<AcceptInbox>, wake_fd: Arc<OwnedFd>, thread: JoinHandle<()>) -> Self {
        #[cfg(feature = "drain_test")]
        {
            let mode = drain_seam::TEST_WAKE_MODE.load(Ordering::SeqCst);
            if mode == 1 || mode == 2 {
                drain_seam::save_wake_fd(&wake_fd);
            }
        }
        AcceptHandle {
            inbox,
            wake_fd,
            thread: Some(thread),
            wake_attempted: false,
            wake_succeeded: false,
            drained: None,
        }
    }

    fn initiate_close(&mut self, drain_deadline: Instant) {
        if self.drained.is_some() {
            return;
        }
        let (already_done, waiting_space, dropped_count) = self.inbox.close_queue();
        #[cfg(feature = "drain_test")]
        if dropped_count > 0 {
            drain_seam::INBOX_DROPPED_ON_CLOSE.fetch_add(dropped_count, Ordering::SeqCst);
        }
        let _ = dropped_count;
        if already_done {
            self.reap_done();
            return;
        }
        if waiting_space {
            // The accept thread holds the mutex invariant and is parked inside `space.wait`
            // with `closed == true`, so waking `space` guarantees exit without re-entering epoll.
            self.wake_attempted = true;
            self.wake_succeeded = true;
            return;
        }
        if !self.wake_attempted {
            self.wake_attempted = true;
            // Always fire the non-blocking eventfd wake even when remaining grace is zero so
            // the accept thread autonomously exits and releases the listener without any client.
            let remaining = drain_deadline.saturating_duration_since(Instant::now());
            self.wake_succeeded = wake_accept(&self.wake_fd, remaining, true);
        }
    }

    fn reap_done(&mut self) -> bool {
        if let Some(d) = self.drained {
            return d;
        }
        if !self.inbox.is_done() {
            return false;
        }
        if let Some(handle) = self.thread.take() {
            let ok = handle.join().is_ok();
            #[cfg(feature = "drain_test")]
            drain_seam::ACCEPT_JOINED.store(true, Ordering::SeqCst);
            self.drained = Some(ok);
            ok
        } else {
            self.drained = Some(true);
            true
        }
    }

    pub(crate) fn close_and_wake(&mut self, drain_deadline: Instant) -> bool {
        if let Some(d) = self.drained {
            return d;
        }
        self.initiate_close(drain_deadline);
        if let Some(d) = self.drained {
            return d;
        }
        if self.inbox.wait_done(drain_deadline) {
            return self.reap_done();
        }
        // Accept thread did not finish before `drain_deadline`; do not join/block past grace.
        self.drained = Some(false);
        false
    }
}

impl Drop for AcceptHandle {
    fn drop(&mut self) {
        if self.thread.is_some() {
            #[cfg(feature = "drain_test")]
            drain_seam::ACCEPT_DROPPED_UNJOINED.store(true, Ordering::SeqCst);
            // Belt-and-suspenders: ensure queue is closed and wake_fd signaled if handle is
            // dropped before shutdown finished (never blocking).
            let (already_done, waiting_space, _) = self.inbox.close_queue();
            if !already_done && !waiting_space && !self.wake_succeeded {
                self.wake_succeeded = wake_accept(&self.wake_fd, Duration::ZERO, false);
            }
        }
    }
}

pub(crate) fn accept_loop(
    listener: TcpListener,
    epfd: OwnedFd,
    wake_fd: Arc<OwnedFd>,
    accept_inbox: Arc<AcceptInbox>,
    accept_cap: usize,
) {
    let ep_u32 = epfd.as_raw_fd() as u32;
    let mut events_buf = [0u8; MAX_ACCEPT_EVENTS * 12];
    'outer: loop {
        if accept_inbox.queue.lock().unwrap().closed {
            break 'outer;
        }
        let n = linux::epoll_wait(ep_u32, &mut events_buf, MAX_ACCEPT_EVENTS as u32, EPOLL_WAIT_INFINITE);
        if n < 0 {
            let err = (-n) as i32;
            if err == EINTR {
                continue 'outer;
            }
            let mut q = accept_inbox.queue.lock().unwrap();
            if !q.closed {
                q.items.push_back(Err(io::Error::from_raw_os_error(err)));
            }
            drop(q);
            accept_inbox.ready.notify_one();
            break 'outer;
        }
        let count = (n as usize).min(MAX_ACCEPT_EVENTS);
        let mut wake_ready = false;
        let mut listener_ready = false;
        for idx in 0..count {
            let (_, tag) = decode_event(&events_buf, idx);
            if tag == TAG_WAKE {
                wake_ready = true;
            } else if tag == TAG_LISTENER {
                listener_ready = true;
            }
        }
        if wake_ready || accept_inbox.queue.lock().unwrap().closed {
            break 'outer;
        }
        if !listener_ready {
            continue 'outer;
        }
        loop {
            match listener.accept() {
                Ok(pair) => {
                    if pair.0.set_nonblocking(false).is_err() {
                        drop(pair);
                        continue;
                    }
                    let mut q = accept_inbox.queue.lock().unwrap();
                    while !q.closed && q.items.len() >= accept_cap {
                        q.waiting_space = true;
                        #[cfg(feature = "drain_test")]
                        drain_seam::INBOX_SPACE_WAIT.store(true, Ordering::SeqCst);
                        q = accept_inbox.space.wait(q).unwrap();
                        q.waiting_space = false;
                    }
                    if q.closed {
                        drop(q);
                        drop(pair);
                        break 'outer;
                    }
                    q.items.push_back(Ok(pair));
                    #[cfg(feature = "drain_test")]
                    {
                        let len = q.items.len();
                        let mut peak = drain_seam::INBOX_PEAK_LEN.load(Ordering::SeqCst);
                        while len > peak {
                            match drain_seam::INBOX_PEAK_LEN.compare_exchange_weak(
                                peak, len, Ordering::SeqCst, Ordering::SeqCst
                            ) {
                                Ok(_) => break,
                                Err(actual) => peak = actual,
                            }
                        }
                    }
                    drop(q);
                    accept_inbox.ready.notify_one();
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    let mut q = accept_inbox.queue.lock().unwrap();
                    if !q.closed {
                        q.items.push_back(Err(e));
                    }
                    drop(q);
                    accept_inbox.ready.notify_one();
                    break 'outer;
                }
            }
        }
    }
    #[cfg(feature = "drain_test")]
    let before_drop = drain_seam::TEST_EXIT_BEFORE_DROP_LISTENER.load(Ordering::SeqCst);
    #[cfg(feature = "drain_test")]
    if before_drop {
        drain_seam::wait_exit_hook();
    }
    drop(listener);
    #[cfg(feature = "drain_test")]
    drain_seam::ACCEPT_LISTENER_DROPPED.store(true, Ordering::SeqCst);
    drop(epfd);
    #[cfg(feature = "drain_test")]
    drain_seam::ACCEPT_EPFD_DROPPED.store(true, Ordering::SeqCst);
    drop(wake_fd);
    #[cfg(feature = "drain_test")]
    if !before_drop {
        drain_seam::wait_exit_hook();
    }
    accept_inbox.queue.lock().unwrap().done = true;
    #[cfg(feature = "drain_test")]
    drain_seam::ACCEPT_DONE.store(true, Ordering::SeqCst);
    accept_inbox.ready.notify_all();
}

fn serve_inner<S, T, F, P>(listener: TcpListener, router: Router<S>, state: S, limits: Limits,
                           budgets: Option<Budgets>, gate: Option<Arc<dyn RequestGate>>,
                           stop: Arc<AtomicBool>, wrap: F, prepare: P) -> io::Result<bool>
where S: Send + Sync + 'static, T: Transport + Send + 'static,
      F: Fn(TcpStream) -> Option<T> + Send + Sync + 'static,
      P: Fn(Request, IpAddr) -> Request + Send + Sync + 'static,
{
    if limits.connections == 0 || limits.handshakes == 0 || limits.reply_bytes < 1024 ||
       limits.request_timeout.is_zero() || limits.transport_timeout.is_zero() {
        return Err(io::Error::other("invalid admission limits"));
    }
    let (peer_cap, byte_budget) = match budgets {
        Some(b) => {
            if b.max_per_peer_connections == 0 || b.max_per_peer_connections > limits.connections ||
               b.max_request_bytes == 0 || b.max_aggregate_request_bytes < b.max_request_bytes {
                return Err(io::Error::other("invalid admission budgets"));
            }
            (Some(PeerCap::new(b.max_per_peer_connections)), Some(ByteBudget::new(b.max_aggregate_request_bytes)))
        }
        None => (None, None),
    };
    let (epfd, wake_fd) = create_accept_watcher(&listener)?;
    let body_limit = router.body_limit();
    let dispatch = Dispatch::bounded(router, state, limits.workers, limits.requests,
        limits.reply_bytes, || {}).map_err(|_| io::Error::other("invalid worker limits"))?;
    let service = Arc::new(Service { dispatch, limits, budgets, peer_cap, byte_budget, gate, body_limit,
        handshakes: AtomicUsize::new(0), streams: AtomicUsize::new(0) });
    let wrap = Arc::new(wrap);
    let prepare = Arc::new(prepare);
    let accept_cap = limits.connections.min(ACCEPT_INBOX_CAP).max(1);
    let inbox = AcceptInbox::new(accept_cap);
    let accept_inbox = inbox.clone();
    let accept_wake = wake_fd.clone();
    let accept_thread = thread::Builder::new().spawn(move || {
        accept_loop(listener, epfd, accept_wake, accept_inbox, accept_cap);
    })?;
    let mut accept_handle = AcceptHandle::new(inbox.clone(), wake_fd, accept_thread);
    let mut connections: Vec<Connection> = Vec::new();
    let mut id = 0u64;
    let mut end = None;
    let mut error = None;
    loop {
        let now = Instant::now();
        if end.is_none() && (stop.load(Ordering::SeqCst) || error.is_some()) {
            service.dispatch.close();
            let drain_deadline = now + limits.grace;
            end = Some(drain_deadline);
            if service.gate.is_none() {
                accept_handle.initiate_close(drain_deadline);
                accept_handle.reap_done();
            }
        } else if end.is_some() && service.gate.is_none() {
            accept_handle.reap_done();
        }
        let mut i = 0;
        let mut next_deadline: Option<Instant> = end;
        while i < connections.len() {
            if connections[i].worker.is_finished() {
                let _ = connections.swap_remove(i).worker.join();
                continue;
            }
            let conn = &connections[i];
            let stream = conn.streaming.load(Ordering::SeqCst);
            if (stream && end.is_some()) || (!stream && now >= conn.expires) ||
                end.map_or(false, |deadline| now >= deadline) {
                let _ = conn.socket.shutdown(Shutdown::Both);
            } else if !stream {
                next_deadline = match next_deadline {
                    Some(d) if d < conn.expires => Some(d),
                    _ => Some(conn.expires),
                };
            }
            i += 1;
        }
        if let Some(deadline) = end {
            if connections.is_empty() || now >= deadline {
                let accept_drained = accept_handle.close_and_wake(deadline);
                let workers_drained = service.dispatch.drain(deadline);
                let mut j = 0;
                while j < connections.len() {
                    if connections[j].worker.is_finished() {
                        let _ = connections.swap_remove(j).worker.join();
                        continue;
                    }
                    j += 1;
                }
                let conns_drained = connections.is_empty();
                let drained = workers_drained && conns_drained && accept_drained;
                return match error { Some(e) => Err(e), None => Ok(drained) };
            }
            if service.gate.is_none() {
                let mut wait = Duration::from_millis(STOP_CHECK_MS);
                let left = deadline - now;
                if left < wait { wait = left; }
                let _ = inbox.wait_next(wait);
                continue;
            }
        }
        #[cfg(feature = "drain_test")]
        if end.is_none() && drain_seam::TEST_PAUSE_SUPERVISOR_READ.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(STOP_CHECK_MS));
            continue;
        }
        let mut wait = Duration::from_millis(STOP_CHECK_MS);
        if let Some(deadline) = next_deadline {
            if deadline <= now {
                wait = Duration::from_millis(0);
            } else {
                let left = deadline - now;
                if left < wait { wait = left; }
            }
        }
        let item = match inbox.wait_next(wait) {
            Some(item) => item,
            None => continue,
        };
        let (tcp, peer) = match item {
            Ok(pair) => pair,
            Err(e) => { error = Some(e); continue; }
        };
        if connections.len() >= limits.connections ||
            service.handshakes.load(Ordering::SeqCst) >= limits.handshakes { continue; }
        let peer_lease = match &service.peer_cap {
            Some(cap) => match cap.try_acquire(peer.ip()) {
                Some(lease) => Some(lease),
                None => continue,
            },
            None => None,
        };
        let socket = match tcp.try_clone() {
            Ok(clone) => Arc::new(clone),
            Err(_) => continue,
        };
        let streaming = Arc::new(AtomicBool::new(false));
        let s = service.clone();
        let w = wrap.clone();
        let p = prepare.clone();
        let monitor = socket.clone();
        let live = streaming.clone();
        let done_notify = inbox.clone();
        id = id.wrapping_add(1);
        service.handshakes.fetch_add(1, Ordering::SeqCst);
        let spawned = thread::Builder::new().spawn(move || {
            let _peer_lease = peer_lease;
            let transport = (*w)(tcp);
            s.handshakes.fetch_sub(1, Ordering::SeqCst);
            if let Some(io) = transport {
                s.handle(io, &monitor, id, &live, peer.ip(), &*p);
            }
            // The accept loop keeps a duplicate descriptor until it reaps this thread. Send FIN now.
            let _ = monitor.shutdown(Shutdown::Write);
            done_notify.ready.notify_one();
        });
        match spawned {
            Ok(worker) => connections.push(Connection { socket, worker, streaming,
                expires: now + limits.transport_timeout + limits.request_timeout }),
            Err(e) => { service.handshakes.fetch_sub(1, Ordering::SeqCst); error = Some(e); }
        }
    }
}
