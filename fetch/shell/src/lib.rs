//! cascabel_fetch_shell: the IO half of outbound HTTP and webhooks (Rust dialect).
//!
//! It moves bytes, addresses and clocks between the network and the pure crates
//! (`cascabel_fetch`, `cascabel_webhook`), and decides nothing they decide:
//!
//! - `Client::send` resolves the endpoint's declared host, checks *every* address with
//!   `OutboundDecl::check_address` (one refused address refuses the request), connects to the
//!   `CheckedAddr` it got (never to the name again), refuses to send an `https` request over a
//!   connection that is not secure, writes `serialize(&request)`, and feeds the answer to
//!   `parse_head` and a `BodyReader` under one deadline per attempt.
//! - `Connector` is the transport seam. `PlainTcp` is the only one here and refuses `https`
//!   with `fetch.net.tls_unavailable`; the `tls/` crate provides the secure one (see USAGE.md).
//! - `Resolve` is the DNS seam: `SystemResolver` (std's resolver and /etc/hosts) and
//!   `StaticResolver` (tests, and pinning a name).
//! - `describe` renders an app's outbound and webhook declarations as a Markdown table and as
//!   JSON, for review.
//! - `Queue` is the minimal seam to background jobs for outbound webhook deliveries; `MemQueue`
//!   is an in-memory one for tests.
//!
//! - `log`, `observe`: the logging seam (`FetchEvent`, `FetchLog`) and `ToLog`, which writes
//!   every event through a `cascabel_observe` `Log`. Events carry endpoint indexes, method
//!   names, statuses, sizes, times and error codes only: never a URL, query, header or body.
//!   The jobs-backed durable queue is the crate `cascabel_fetch_queue` (`fetch/queue/`).
//!
//! Tested, not proved (Rust dialect has no contracts). The pure crates carry the proofs.

mod log;
mod observe;

pub use log::{FetchEvent, FetchLog, MemoryLog, NoLog};
pub use observe::ToLog;

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use cascabel_fetch::{
    is_redirect, resolve_redirect, serialize, backoff_ms, retryable_status, BodyReader, CheckedAddr, ContentType,
    Endpoint, EndpointId, Feed, FetchError, Framing, Method, OutboundDecl, Request, RequestBuilder, Scheme,
};
pub use cascabel_webhook::{
    delivery_key, delivery_retryable, retry_delay, sign, verify, Body, ReplayGuard, Verified, WebhookDecl,
    WebhookError,
};
use cascabel_authz::Hmac;
use cascabel_json::{Json, Member, Number};

// ---------------------------------------------------------------------------
// Transport and DNS seams
// ---------------------------------------------------------------------------

/// One connection. `secure` is true only for a transport that authenticated the server
/// (TLS); a request to an `https` endpoint is never written to a connection where it is false.
pub trait Conn {
    fn send(&mut self, bytes: &[u8]) -> Result<(), FetchError>;
    /// Reads into `buf`; `Ok(0)` is end of stream. The deadline is enforced by the caller
    /// through `set_deadline`.
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, FetchError>;
    fn set_deadline(&mut self, remaining: Duration);
    fn secure(&self) -> bool;
}

/// Opens connections. `addr` is the address that passed the range check; `server_name` is
/// the declared host (for SNI and certificate checks); `secure` says the endpoint is `https`.
pub trait Connector: Send + Sync {
    /// Whether it can make secure (TLS) connections at all. `https` requests are refused
    /// before any lookup when it cannot.
    fn provides_tls(&self) -> bool;
    fn connect(&self, addr: &CheckedAddr, server_name: &[u8], secure: bool, timeout: Duration)
        -> Result<Box<dyn Conn>, FetchError>;
}

/// Plain TCP. Refuses `https` endpoints: it has no TLS.
pub struct PlainTcp;

pub struct TcpConn {
    stream: TcpStream,
}

/// The socket address of a checked address.
pub fn socket_addr(addr: &CheckedAddr) -> SocketAddr {
    let bits = addr.bits();
    let ip = if addr.is_v6() {
        IpAddr::V6(std::net::Ipv6Addr::from_bits(bits))
    } else {
        IpAddr::V4(Ipv4Addr::from_bits(bits as u32))
    };
    SocketAddr::new(ip, addr.port())
}

impl Connector for PlainTcp {
    fn provides_tls(&self) -> bool {
        false
    }
    fn connect(&self, addr: &CheckedAddr, _server_name: &[u8], secure: bool, timeout: Duration)
        -> Result<Box<dyn Conn>, FetchError>
    {
        if secure {
            return Err(FetchError::TlsUnavailable);
        }
        let stream = match TcpStream::connect_timeout(&socket_addr(addr), timeout) {
            Ok(s) => s,
            Err(_) => return Err(FetchError::ConnectFailed),
        };
        let _ = stream.set_nodelay(true);
        Ok(Box::new(TcpConn { stream }))
    }
}

impl Conn for TcpConn {
    fn send(&mut self, bytes: &[u8]) -> Result<(), FetchError> {
        match self.stream.write_all(bytes) {
            Ok(()) => Ok(()),
            Err(_) => Err(FetchError::Io),
        }
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, FetchError> {
        match self.stream.read(buf) {
            Ok(n) => Ok(n),
            Err(e) => {
                let k = e.kind();
                if k == std::io::ErrorKind::WouldBlock || k == std::io::ErrorKind::TimedOut {
                    Err(FetchError::Timeout)
                } else {
                    Err(FetchError::Io)
                }
            }
        }
    }
    fn set_deadline(&mut self, remaining: Duration) {
        let r = if remaining.as_millis() == 0 { Duration::from_millis(1) } else { remaining };
        let _ = self.stream.set_read_timeout(Some(r));
        let _ = self.stream.set_write_timeout(Some(r));
    }
    fn secure(&self) -> bool {
        false
    }
}

/// Finds a host's addresses.
pub trait Resolve: Send + Sync {
    fn resolve(&self, host: &[u8], port: u16) -> Result<Vec<IpAddr>, FetchError>;
}

/// std's resolver: /etc/hosts, then the system's name servers.
pub struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, host: &[u8], port: u16) -> Result<Vec<IpAddr>, FetchError> {
        let name = match std::str::from_utf8(host) {
            Ok(n) => n,
            Err(_) => return Err(FetchError::NoAddress),
        };
        match (name, port).to_socket_addrs() {
            Ok(it) => Ok(it.map(|a| a.ip()).collect()),
            Err(_) => Err(FetchError::NoAddress),
        }
    }
}

/// A fixed table of names (tests; or pinning a name to known addresses).
pub struct StaticResolver {
    entries: Vec<(Vec<u8>, Vec<IpAddr>)>,
}

impl StaticResolver {
    pub fn new() -> StaticResolver {
        StaticResolver { entries: Vec::new() }
    }
    pub fn add(mut self, host: &str, ips: Vec<IpAddr>) -> StaticResolver {
        self.entries.push((host.as_bytes().to_vec(), ips));
        self
    }
}

impl Resolve for StaticResolver {
    fn resolve(&self, host: &[u8], _port: u16) -> Result<Vec<IpAddr>, FetchError> {
        for (h, ips) in self.entries.iter() {
            if h.as_slice() == host {
                return Ok(ips.clone());
            }
        }
        Err(FetchError::NoAddress)
    }
}

/// An address as the pure crate sees it: (is IPv6, bits).
pub fn ip_bits(ip: &IpAddr) -> (bool, u128) {
    match ip {
        IpAddr::V4(v4) => (false, v4.to_bits() as u128),
        IpAddr::V6(v6) => (true, v6.to_bits()),
    }
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

/// A complete response: status 200-599, headers (names lowercase), and the decoded body.
pub struct Response {
    pub status: u16,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Vec<u8>,
}

impl Response {
    /// The first header with this lowercase name.
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        for (n, v) in self.headers.iter() {
            if n.as_slice() == name.as_bytes() {
                return Some(v.as_slice());
            }
        }
        None
    }

    /// The body decoded as JSON with the hardened decoder's default limits.
    pub fn json(&self) -> Result<Json, FetchError> {
        match cascabel_json::decode(self.body.as_slice()) {
            Ok(j) => Ok(j),
            Err(_) => Err(FetchError::BadJson),
        }
    }

    pub fn ok(&self) -> bool {
        self.status >= 200 && self.status <= 299
    }
}

/// Sets a JSON body (POST, PUT, PATCH): encoded by `cascabel_json`.
pub fn json_body(builder: RequestBuilder, value: &Json) -> Result<RequestBuilder, FetchError> {
    builder.body(ContentType::Json, cascabel_json::encode(value))
}

// ---------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------

/// A method's name, for logs.
pub fn method_name(m: Method) -> &'static str {
    match m {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Patch => "PATCH",
        Method::Delete => "DELETE",
    }
}

/// Calls only the endpoints of its declaration.
pub struct Client {
    decl: OutboundDecl,
    connector: Box<dyn Connector>,
    resolver: Box<dyn Resolve>,
    log: Arc<dyn FetchLog>,
}

impl Client {
    /// Plain TCP and the system resolver. An `https` endpoint is refused until a TLS
    /// connector is given (`Client::with`).
    pub fn new(decl: OutboundDecl) -> Client {
        Client { decl, connector: Box::new(PlainTcp), resolver: Box::new(SystemResolver), log: Arc::new(NoLog) }
    }

    pub fn with(decl: OutboundDecl, connector: Box<dyn Connector>, resolver: Box<dyn Resolve>) -> Client {
        Client { decl, connector, resolver, log: Arc::new(NoLog) }
    }

    /// Sends one event per attempt (and per redirect) to `log`; without it they are discarded.
    pub fn logging(mut self, log: Arc<dyn FetchLog>) -> Client {
        self.log = log;
        self
    }

    pub fn decl(&self) -> &OutboundDecl {
        &self.decl
    }

    /// Starts a request to a declared endpoint.
    pub fn request(&self, id: EndpointId, method: Method) -> Result<RequestBuilder, FetchError> {
        self.decl.request(id, method)
    }

    /// Sends `req`, with the endpoint's retries and redirects.
    pub fn send(&self, req: Request) -> Result<Response, FetchError> {
        let mut req = req;
        let mut followed: u8 = 0;
        loop {
            let ep = self.decl.endpoint(req.endpoint())?;
            let resp = self.send_with_retries(&req, ep)?;
            if !is_redirect(resp.status) || ep.redirect_limit() == 0 {
                return Ok(resp);
            }
            if followed >= ep.redirect_limit() {
                return Err(FetchError::TooManyRedirects);
            }
            let location = match resp.header("location") {
                Some(l) => l.to_vec(),
                None => return Ok(resp),
            };
            let r = resolve_redirect(&self.decl, req.endpoint(), req.method(), resp.status, location.as_slice())?;
            let from = req.endpoint().index();
            req = req.redirected(&r);
            self.log.record(FetchEvent::Redirected { endpoint: from, to: req.endpoint().index(), status: resp.status });
            followed += 1;
        }
    }

    fn send_with_retries(&self, req: &Request, ep: &Endpoint) -> Result<Response, FetchError> {
        let retries = if req.retry_safe() { ep.retry_limit() as u32 } else { 0 };
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            let started = Instant::now();
            let result = self.send_once(req, ep);
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let (endpoint, method) = (req.endpoint().index(), method_name(req.method()));
            self.log.record(match &result {
                Ok(r) => FetchEvent::Answered { endpoint, method, attempt, status: r.status, bytes: r.body.len() as u64, elapsed_ms },
                Err(e) => FetchEvent::Failed { endpoint, method, attempt, code: e.code(), elapsed_ms },
            });
            let again = match &result {
                Ok(r) => retryable_status(r.status),
                Err(FetchError::ConnectFailed) | Err(FetchError::Timeout) | Err(FetchError::Io)
                | Err(FetchError::Truncated) => true,
                Err(_) => false,
            };
            if !again || attempt > retries {
                return result;
            }
            std::thread::sleep(Duration::from_millis(backoff_ms(attempt)));
        }
    }

    /// The addresses this request may connect to, checked. One refused address refuses all:
    /// a name that answers with a private address is not trusted for its public ones either.
    pub fn checked_address(&self, req: &Request, ep: &Endpoint) -> Result<CheckedAddr, FetchError> {
        let ips: Vec<IpAddr> = match ep.host().literal_v4() {
            Some(v) => vec![IpAddr::V4(Ipv4Addr::from_bits(v))],
            None => self.resolver.resolve(ep.host().as_bytes(), ep.port_number())?,
        };
        let mut first: Option<CheckedAddr> = None;
        for ip in ips.iter() {
            let (v6, bits) = ip_bits(ip);
            match self.decl.check_address(req.endpoint(), v6, bits) {
                Some(c) => {
                    if first.is_none() {
                        first = Some(c);
                    }
                }
                None => return Err(FetchError::AddressRefused),
            }
        }
        match first {
            Some(c) => Ok(c),
            None => Err(FetchError::NoAddress),
        }
    }

    fn send_once(&self, req: &Request, ep: &Endpoint) -> Result<Response, FetchError> {
        let timeout = Duration::from_millis(ep.timeout() as u64);
        let deadline = Instant::now() + timeout;
        if req.needs_tls() && !self.connector.provides_tls() {
            return Err(FetchError::TlsUnavailable);
        }
        let addr = self.checked_address(req, ep)?;
        let mut conn = self.connector.connect(&addr, ep.host().as_bytes(), req.needs_tls(), timeout)?;
        if req.needs_tls() && !conn.secure() {
            return Err(FetchError::TlsUnavailable);
        }
        conn.set_deadline(timeout);
        conn.send(serialize(req).as_slice())?;
        read_response(conn.as_mut(), req.method(), ep.response_limit(), deadline)
    }
}

/// Reads one response from `conn` before `deadline`: the head (at most 16 KiB), then the body
/// as its framing says, at most `limit` bytes. Bytes after a complete body are refused.
pub fn read_response(conn: &mut dyn Conn, method: Method, limit: u64, deadline: Instant) -> Result<Response, FetchError> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let end = loop {
        if let Some(e) = cascabel_fetch::head_end(buf.as_slice()) {
            break e;
        }
        if buf.len() >= cascabel_fetch::MAX_RESPONSE_HEAD {
            return Err(FetchError::HeadTooLarge);
        }
        let n = recv_before(conn, &mut chunk, deadline)?;
        if n == 0 {
            return Err(FetchError::Truncated);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = cascabel_fetch::parse_head(&buf[..end], method, limit)?;
    let mut reader = BodyReader::new(head.framing(), limit);
    let mut body: Vec<u8> = Vec::new();
    let mut finished = false;
    if end < buf.len() || reader.done() {
        match reader.feed(&buf[end..], &mut body)? {
            Feed::Done(k) => {
                if end + k < buf.len() {
                    return Err(FetchError::TrailingBytes);
                }
                finished = true;
            }
            Feed::More => {}
        }
    }
    while !finished {
        let n = recv_before(conn, &mut chunk, deadline)?;
        if n == 0 {
            reader.at_eof()?;
            break;
        }
        match reader.feed(&chunk[..n], &mut body)? {
            Feed::Done(k) => {
                if k < n {
                    return Err(FetchError::TrailingBytes);
                }
                finished = true;
            }
            Feed::More => {}
        }
    }
    let headers = head.headers().iter().map(|h| (h.name().to_vec(), h.value().to_vec())).collect();
    Ok(Response { status: head.status(), headers, body })
}

fn recv_before(conn: &mut dyn Conn, chunk: &mut [u8], deadline: Instant) -> Result<usize, FetchError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(FetchError::Timeout);
    }
    conn.set_deadline(deadline - now);
    conn.recv(chunk)
}

// ---------------------------------------------------------------------------
// Inbound webhooks
// ---------------------------------------------------------------------------

/// The value of the header `name` (lowercase) among `headers`, compared ignoring case.
pub fn find_header<'a>(headers: &'a [(Vec<u8>, Vec<u8>)], name: &[u8]) -> &'a [u8] {
    for (n, v) in headers.iter() {
        if n.len() == name.len() && n.iter().zip(name.iter()).all(|(a, b)| a.to_ascii_lowercase() == *b) {
            return v.as_slice();
        }
    }
    &[]
}

/// One inbound webhook endpoint: its declaration, its key, and its replay guard.
pub struct Inbound {
    decl: WebhookDecl,
    key: Hmac,
    guard: Mutex<ReplayGuard>,
    log: Arc<dyn FetchLog>,
    index: usize,
}

impl Inbound {
    /// `key` comes from configuration (`cascabel_authz::Secret` → `Hmac::from_secret`).
    pub fn new(decl: WebhookDecl, key: Hmac) -> Inbound {
        Inbound { decl, key, guard: Mutex::new(ReplayGuard::new(10000)), log: Arc::new(NoLog), index: 0 }
    }

    /// Records every verification (`webhook_verified` or `webhook_refused` with its code)
    /// in `log`, under `index` (this hook's position in the app's list of inbound hooks).
    pub fn logging(mut self, index: usize, log: Arc<dyn FetchLog>) -> Inbound {
        self.index = index;
        self.log = log;
        self
    }

    pub fn decl(&self) -> &WebhookDecl {
        &self.decl
    }

    /// Checks a request's headers and raw body at `now` (Unix seconds). The handler gets the
    /// `Verified` or nothing; the error's `status()` is the answer to send.
    pub fn verify(&self, headers: &[(Vec<u8>, Vec<u8>)], body: Body, now: u64) -> Result<Verified, WebhookError> {
        let sig = find_header(headers, self.decl.signature_header());
        let ts = find_header(headers, self.decl.timestamp_header());
        let id = match self.decl.id_header() {
            Some(h) => find_header(headers, h),
            None => &[],
        };
        let mut guard = match self.guard.lock() {
            Ok(g) => g,
            Err(_) => return Err(WebhookError::ReplayCacheFull),
        };
        let result = verify(&self.decl, &self.key, &mut guard, sig, ts, id, body, now);
        self.log.record(match &result {
            Ok(_) => FetchEvent::WebhookVerified { webhook: self.index },
            Err(e) => FetchEvent::WebhookRefused { webhook: self.index, code: e.code(), status: e.status() },
        });
        result
    }
}

/// Unix seconds now.
pub fn unix_now() -> u64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs(),
        Err(_) => 0,
    }
}

// ---------------------------------------------------------------------------
// Outbound webhooks: signed deliveries through a queue
// ---------------------------------------------------------------------------

/// One delivery to make: which hook, its idempotency key (also its message id), the body, and
/// how many attempts were already made.
#[derive(Clone, Debug)]
pub struct Delivery {
    pub hook: usize,
    pub key: Vec<u8>,
    pub body: Vec<u8>,
    pub attempt: u32,
}

/// The seam to background jobs: the `jobs` lane provides a durable queue; `MemQueue` is the
/// in-memory one used by tests.
pub trait Queue {
    fn enqueue(&self, delivery: Delivery, run_at: u64) -> Result<(), String>;
}

pub struct MemQueue {
    pub jobs: Mutex<Vec<(u64, Delivery)>>,
}

impl MemQueue {
    pub fn new() -> MemQueue {
        MemQueue { jobs: Mutex::new(Vec::new()) }
    }
    /// The jobs due at `now`, removed from the queue.
    pub fn due(&self, now: u64) -> Vec<Delivery> {
        let mut jobs = match self.jobs.lock() {
            Ok(j) => j,
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::new();
        let mut rest = Vec::new();
        for (at, d) in jobs.drain(..) {
            if at <= now { out.push(d) } else { rest.push((at, d)) }
        }
        *jobs = rest;
        out
    }
}

impl Queue for MemQueue {
    fn enqueue(&self, delivery: Delivery, run_at: u64) -> Result<(), String> {
        match self.jobs.lock() {
            Ok(mut j) => {
                j.push((run_at, delivery));
                Ok(())
            }
            Err(_) => Err(String::from("queue lock poisoned")),
        }
    }
}

/// An outbound webhook: the signing scheme, the declared endpoint it posts to, and the key.
pub struct OutboundHook {
    pub scheme: WebhookDecl,
    pub endpoint: EndpointId,
    pub key: Hmac,
}

/// What one attempt of a delivery came to.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// A 2xx answer.
    Delivered(u16),
    /// Queued again for this time (Unix seconds).
    Retry(u64),
    /// A permanent failure: the status, or the error code.
    GaveUp(String),
}

/// The signed POST of `body` to `hook`'s endpoint at `now` (Unix seconds): the signature,
/// timestamp and id headers of its scheme, and `key` as the `Idempotency-Key` and the id.
/// The signing key is the hook's, held in memory; it is never part of a stored delivery.
pub fn hook_request(client: &Client, hook: &OutboundHook, key: &[u8], body: Vec<u8>, now: u64) -> Result<Request, FetchError> {
    let signed = sign(&hook.scheme, &hook.key, key, now, body.as_slice());
    let mut b = client.request(hook.endpoint, Method::Post)?;
    b = b.header(hook.scheme.signature_header(), signed.signature())?;
    b = b.header(hook.scheme.timestamp_header(), signed.timestamp())?;
    if let Some(h) = hook.scheme.id_header() {
        b = b.header(h, key)?;
    }
    b = b.idempotency_key(key)?;
    b = b.body(ContentType::Json, body)?;
    Ok(b.finish())
}

/// Whether a failed attempt may succeed later: no connection, no complete answer, no address.
pub fn transient(e: FetchError) -> bool {
    matches!(e, FetchError::ConnectFailed | FetchError::Timeout | FetchError::Io | FetchError::Truncated | FetchError::NoAddress)
}

/// A new delivery for `hook`, with a fresh random key; `None` if the OS gave no randomness.
pub fn new_delivery(hook: usize, body: Vec<u8>) -> Option<Delivery> {
    let mut random = [0u8; 16];
    // Fail closed: a key from a failed or short read would be guessable (all zeros), and
    // receivers deduplicate on it.
    if std::os::linux::getrandom(&mut random, 0) != 16 {
        return None;
    }
    Some(Delivery { hook, key: delivery_key(&random), body, attempt: 0 })
}

/// Makes one attempt of `delivery` at `now`: a signed POST of the JSON body to the hook's
/// endpoint, with the signature, timestamp, id and `Idempotency-Key` headers. A 2xx is
/// delivered; no answer, 408, 425, 429 or 5xx is queued again on the retry schedule; any
/// other answer, or the 8th failure, gives up.
pub fn deliver(client: &Client, hooks: &[OutboundHook], queue: &dyn Queue, delivery: Delivery, now: u64) -> Outcome {
    let hook = match hooks.get(delivery.hook) {
        Some(h) => h,
        None => return Outcome::GaveUp(String::from("fetch.delivery.unknown_hook")),
    };
    let attempt = delivery.attempt + 1;
    let req = match hook_request(client, hook, delivery.key.as_slice(), delivery.body.clone(), now) {
        Ok(r) => r,
        Err(e) => return Outcome::GaveUp(String::from(e.code())),
    };
    let status = match client.send(req) {
        Ok(r) => {
            if r.ok() {
                return Outcome::Delivered(r.status);
            }
            if !delivery_retryable(r.status) {
                return Outcome::GaveUp(format!("status {}", r.status));
            }
            r.status
        }
        Err(e) => match e {
            FetchError::ConnectFailed | FetchError::Timeout | FetchError::Io | FetchError::Truncated
            | FetchError::NoAddress => 0,
            other => return Outcome::GaveUp(String::from(other.code())),
        },
    };
    let _ = status;
    match retry_delay(attempt) {
        Some(d) => {
            let at = now + d;
            let next = Delivery { hook: delivery.hook, key: delivery.key, body: delivery.body, attempt };
            match queue.enqueue(next, at) {
                Ok(()) => Outcome::Retry(at),
                Err(e) => Outcome::GaveUp(e),
            }
        }
        None => Outcome::GaveUp(String::from("fetch.delivery.attempts_exhausted")),
    }
}

// ---------------------------------------------------------------------------
// describe: the declarations as a reviewer reads them
// ---------------------------------------------------------------------------

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn methods_of(e: &Endpoint) -> Vec<&'static str> {
    let mut out = Vec::new();
    for (m, n) in [
        (Method::Get, "GET"),
        (Method::Head, "HEAD"),
        (Method::Post, "POST"),
        (Method::Put, "PUT"),
        (Method::Patch, "PATCH"),
        (Method::Delete, "DELETE"),
    ] {
        if e.allows(m) {
            out.push(n);
        }
    }
    out
}

fn url_of(e: &Endpoint) -> String {
    let scheme = match e.scheme() {
        Scheme::Https => "https",
        Scheme::Http => "http",
    };
    let default = match e.scheme() {
        Scheme::Https => 443,
        Scheme::Http => 80,
    };
    let port = if e.port_number() == default { String::new() } else { format!(":{}", e.port_number()) };
    let prefix = text(e.prefix());
    format!("{}://{}{}{}", scheme, text(e.host().as_bytes()), port, if prefix == "/" { String::from("/") } else { prefix })
}

fn signed_string(w: &WebhookDecl) -> &'static str {
    if w.id_header().is_some() { "id.timestamp.body" } else { "timestamp.body" }
}

/// The declarations as Markdown: one row per endpoint, one per inbound webhook, one per
/// outbound hook. A reviewer reads this, not the code.
pub fn describe_markdown(decl: &OutboundDecl, inbound: &[&WebhookDecl], outbound: &[&OutboundHook]) -> String {
    let mut s = String::new();
    s.push_str("### Outbound endpoints\n\n");
    s.push_str("| Endpoint | URL | Methods | Timeout | Max response | Retries | Redirects | Addresses |\n");
    s.push_str("|---|---|---|---|---|---|---|---|\n");
    for e in decl.endpoints() {
        s.push_str(&format!(
            "| {} | {} | {} | {} ms | {} B | {} | {} | {} |\n",
            text(e.name()),
            url_of(e),
            methods_of(e).join(" "),
            e.timeout(),
            e.response_limit(),
            e.retry_limit(),
            if e.redirect_limit() == 0 { String::from("off") } else { format!("up to {}, declared only", e.redirect_limit()) },
            if e.is_internal() { "**INTERNAL: private ranges allowed**" } else { "public only" },
        ));
    }
    s.push_str("\n### Inbound webhooks\n\n");
    s.push_str("| Webhook | Signature header | Timestamp header | Id header | Signed string | Tolerance | Max body |\n");
    s.push_str("|---|---|---|---|---|---|---|\n");
    for w in inbound {
        s.push_str(&format!(
            "| {} | {} | {} | {} | HMAC-SHA-256 hex of `{}` | {} s | {} B |\n",
            text(w.name()),
            text(w.signature_header()),
            text(w.timestamp_header()),
            match w.id_header() { Some(h) => text(h), None => String::from("-") },
            signed_string(w),
            w.tolerance(),
            w.body_limit(),
        ));
    }
    s.push_str("\n### Outbound webhooks\n\n");
    s.push_str("| Hook | Posts to | Signature header | Signed string | Retries |\n");
    s.push_str("|---|---|---|---|---|\n");
    for h in outbound {
        let ep = match decl.endpoint(h.endpoint) {
            Ok(e) => text(e.name()),
            Err(e) => String::from(e.code()),
        };
        s.push_str(&format!(
            "| {} | {} | {} | `{}` | {} attempts: 10 s, 1 min, 5 min, 30 min, 2 h, 6 h, 12 h |\n",
            text(h.scheme.name()),
            ep,
            text(h.scheme.signature_header()),
            signed_string(&h.scheme),
            cascabel_webhook::MAX_DELIVERY_ATTEMPTS,
        ));
    }
    s
}

fn jstr(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn jnum(n: u64) -> Json {
    Json::Number(Number::from_u64(n))
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

/// The same declarations as JSON, for tooling.
pub fn describe_json(decl: &OutboundDecl, inbound: &[&WebhookDecl], outbound: &[&OutboundHook]) -> Vec<u8> {
    let mut eps = Vec::new();
    for e in decl.endpoints() {
        let methods = methods_of(e).into_iter().map(jstr).collect();
        eps.push(Json::Object(vec![
            member("name", jstr(&text(e.name()))),
            member("url", jstr(&url_of(e))),
            member("methods", Json::Array(methods)),
            member("timeout_ms", jnum(e.timeout() as u64)),
            member("max_response_bytes", jnum(e.response_limit())),
            member("retries", jnum(e.retry_limit() as u64)),
            member("redirects", jnum(e.redirect_limit() as u64)),
            member("internal", Json::Bool(e.is_internal())),
        ]));
    }
    let mut ins = Vec::new();
    for w in inbound {
        ins.push(Json::Object(vec![
            member("name", jstr(&text(w.name()))),
            member("signature_header", jstr(&text(w.signature_header()))),
            member("timestamp_header", jstr(&text(w.timestamp_header()))),
            member("id_header", match w.id_header() { Some(h) => jstr(&text(h)), None => Json::Null }),
            member("signed_string", jstr(signed_string(w))),
            member("scheme", jstr("hmac-sha256-hex")),
            member("tolerance_secs", jnum(w.tolerance())),
            member("max_body_bytes", jnum(w.body_limit() as u64)),
        ]));
    }
    let mut outs = Vec::new();
    for h in outbound {
        let ep = match decl.endpoint(h.endpoint) {
            Ok(e) => text(e.name()),
            Err(e) => String::from(e.code()),
        };
        outs.push(Json::Object(vec![
            member("name", jstr(&text(h.scheme.name()))),
            member("endpoint", jstr(&ep)),
            member("signature_header", jstr(&text(h.scheme.signature_header()))),
            member("signed_string", jstr(signed_string(&h.scheme))),
            member("max_attempts", jnum(cascabel_webhook::MAX_DELIVERY_ATTEMPTS as u64)),
        ]));
    }
    let doc = Json::Object(vec![
        member("outbound", Json::Array(eps)),
        member("webhooks_inbound", Json::Array(ins)),
        member("webhooks_outbound", Json::Array(outs)),
    ]);
    let bytes = cascabel_json::encode(&doc);
    cascabel_json::dispose(doc);
    bytes
}

/// A one-line English reading of an error code, for logs and the review page.
pub fn explain(e: FetchError) -> &'static str {
    match e {
        FetchError::AddressRefused => "the host resolved to a private, loopback, link-local or reserved address and the endpoint is not declared internal",
        FetchError::TlsUnavailable => "the endpoint is https and the client has no TLS connector; nothing was sent",
        FetchError::ConflictingFraming => "the response had more than one Content-Length/Transfer-Encoding, or both",
        FetchError::RedirectNotDeclared => "the redirect pointed outside the declared endpoints",
        FetchError::ResponseTooLarge => "the response body exceeded the endpoint's max_response",
        FetchError::Timeout => "the endpoint did not answer within its timeout",
        _ => "see the code",
    }
}
