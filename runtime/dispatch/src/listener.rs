//! Connection admission precedes wrapping. The accept loop never invokes an application handler.
use crate::{Dispatch, Poll};
use cascabel::{Error, Method, Request, Response, Router};
use cascabel::server::{Transport, read_request};
use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, IpAddr};
use std::net::Shutdown;
use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}};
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
    let end = loop {
        if let Some(end) = cascabel::pure::find_head_end(&buffer) {
            break end;
        }
        if buffer.len() > cascabel::pure::MAX_HEAD_BYTES {
            return Err(Error::new(431, "request head too large"));
        }
        if buffer.len() > b.max_request_bytes {
            return Err(Error::new(413, "request exceeds byte budget"));
        }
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
    listener.set_nonblocking(true)?;
    let body_limit = router.body_limit();
    let dispatch = Dispatch::bounded(router, state, limits.workers, limits.requests,
        limits.reply_bytes, || {}).map_err(|_| io::Error::other("invalid worker limits"))?;
    let service = Arc::new(Service { dispatch, limits, budgets, peer_cap, byte_budget, gate, body_limit,
        handshakes: AtomicUsize::new(0), streams: AtomicUsize::new(0) });
    let wrap = Arc::new(wrap);
    let prepare = Arc::new(prepare);
    let mut connections: Vec<Connection> = Vec::new();
    let mut id = 0u64;
    let mut end = None;
    let mut error = None;
    loop {
        let now = Instant::now();
        if end.is_none() && (stop.load(Ordering::SeqCst) || error.is_some()) {
            service.dispatch.close();
            end = Some(now + limits.grace);
        }
        let mut i = 0;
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
            }
            i += 1;
        }
        if let Some(deadline) = end {
            if connections.is_empty() || now >= deadline {
                let drained = service.dispatch.drain(deadline) && connections.is_empty();
                return match error { Some(e) => Err(e), None => Ok(drained) };
            }
            if service.gate.is_none() {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
        }
        let (tcp, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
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
        });
        match spawned {
            Ok(worker) => connections.push(Connection { socket, worker, streaming,
                expires: now + limits.transport_timeout + limits.request_timeout }),
            Err(e) => { service.handshakes.fetch_sub(1, Ordering::SeqCst); error = Some(e); }
        }
    }
}
