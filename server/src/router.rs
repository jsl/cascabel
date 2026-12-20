//! The router: an explicit table of routes and layouts, built once.
//!
//! Inspired by Topcoat's `Router::builder()`, without its macros. App state
//! lives in one `RwLock<S>` owned by the server. Registration functions are
//! split by method so that mutation is a type distinction:
//!
//! * `page` (GET, wrapped by layouts) and `get` take functions that receive
//!   `&S`; they can't mutate state.
//! * `post`, `put`, `patch` and `delete` take functions that receive `&mut S`.
//!
//! There is no `route(Method, ..)` that takes any method, so a mutating
//! handler can't be registered under GET.

use std::sync::{Arc, RwLock};

use cascabel_concurrency::{acquire_app, enter_root, exit_root, release_app, send_reply, Level0, ReplyReceipt, ReplyToken};

use crate::access::{now_seconds, Access, Audience, Grant};
use crate::cx::Cx;
use crate::flashes::{binding_after, binding_of, FlashSetup};
use cascabel_flash::ErrorPages;
use crate::error::Error;
use crate::http::{self, Method, Request, RequestContentType, Response};
use crate::proc::{
    binary_err_reply, err_reply, invalid_reply, proc_binary_response, proc_response, record_from_json, stale_reply,
    wire_issues, wire, ChanSig, Codec, Issue, ProcError, ProcFormat, ProcReadFn, ProcSig, ProcWriteFn, ReadProc,
    Record, WriteProc, ARG_MAX_DEPTH, ARG_MAX_INPUT, RECORD_CONTENT_TYPE, SIG_HEADER,
};
use crate::pure;
use crate::pure::{HeaderName, HeaderValue, Href, Html, Segment};
use crate::push::{default_push_config, Channel, Cursor, EventFormat, Hub, Outbox, PushConfig};
use crate::route::RoutePattern;
use crate::sse::{self, EventStream, RETRY};
use crate::ws::{self, Upgrade};

pub type PageFn<S> = fn(&Cx, &S) -> Result<Html, Error>;
pub type LayoutFn<S> = fn(&Cx, &S, Html) -> Result<Html, Error>;
pub type ReadFn<S> = fn(&Cx, &S) -> Result<Response, Error>;
pub type WriteFn<S> = fn(&Cx, &mut S) -> Result<Response, Error>;
/// A classic write handler that may publish (`RouterBuilder::post_pub`).
pub type PubWriteFn<S> = fn(&Cx, &mut S, &mut Outbox) -> Result<Response, Error>;
/// Whether a request may listen on a channel (`RouterBuilder::channel`).
pub type AllowFn<S> = fn(&Cx, &S) -> Result<(), ProcError>;

/// A registered procedure, type-erased: the closure captures the two codecs and the
/// typed handler, and runs §5.1 steps 6 to 9 (decode, lock, handler, flush, encode).
pub(crate) type ProcRun<S> = Box<dyn Fn(&mut Cx, &Record, &RwLock<S>, &Arc<Hub>, ProcFormat, &Level0) -> Response + Send + Sync>;

pub(crate) struct ProcEntry<S> {
    pub(crate) sig: ProcSig,
    pub(crate) run: ProcRun<S>,
    /// Registered through `SecureBuilder`: refused with 401 before its arguments are read
    /// when the request has no live session.
    pub(crate) guarded: bool,
}

pub(crate) enum Endpoint<S> {
    Page(PageFn<S>, bool),
    Read(ReadFn<S>),
    Write(WriteFn<S>),
    WritePub(PubWriteFn<S>),
    Proc(ProcEntry<S>),
    Events,
    Duplex(fn(&Cx, &S) -> Result<crate::duplex::Session, Error>),
    /// `SecureBuilder::page_for` and friends: the router decides, then hands the handler
    /// its `Allowed`. The bool marks Wasm pages (`WASM_HTML_CSP`).
    GuardedPage(Grant, crate::secure::GuardedPageFn<S>, bool),
    GuardedRead(Grant, crate::secure::GuardedReadFn<S>),
    GuardedWrite(Grant, crate::secure::GuardedWriteFn<S>),
    /// GAP-11 object-guarded endpoints (`page_on`, `get_on`, `post_on` / `form_on`):
    /// locates and authorizes the target object under the state lock before the handler runs.
    GuardedPageOn(Grant, crate::secure::ObjectLoader<S>, crate::secure::GuardedPageFn<S>, bool),
    GuardedReadOn(Grant, crate::secure::ObjectLoader<S>, crate::secure::GuardedReadFn<S>),
    GuardedWriteOn(Grant, crate::secure::ObjectLoader<S>, crate::secure::GuardedWriteFn<S>),
}

pub(crate) struct ChanEntry<S> {
    pub(crate) sig: ChanSig,
    pub(crate) allow: AllowFn<S>,
    /// `SecureBuilder::channel_for`: the rule a listener needs, and who hears an event.
    pub(crate) guard: Option<(Grant, Audience)>,
}

/// The most `ch` parameters one event stream may name.
pub const MAX_STREAM_CHANNELS: usize = 16;

/// A compiled path pattern such as `/entries/{id}` or `/files/{*rest}`.
struct Pattern {
    text: String,
    segments: Vec<Segment>,
    names: Vec<String>,
}

/// Compiles a pattern. Panics on a malformed one, which is a bug in the
/// program: it must start with `/`, a literal segment is unreserved bytes
/// and not `.` or `..` (`pure::is_literal_segment`), a parameter is
/// `{name}` and a catch-all `{*name}` comes last.
fn compile(pattern: &str) -> Pattern {
    if !pattern.starts_with('/') {
        panic!("route pattern must start with '/': {:?}", pattern);
    }
    let mut segments = Vec::new();
    let mut names = Vec::new();
    if pattern.len() > 1 {
        let parts: Vec<&str> = pattern[1..].split('/').collect();
        let count = parts.len();
        for (i, part) in parts.iter().enumerate() {
            if part.starts_with("{*") && part.ends_with('}') {
                if i + 1 != count {
                    panic!("a catch-all must be the last segment: {:?}", pattern);
                }
                names.push(part[2..part.len() - 1].to_string());
                segments.push(Segment::CatchAll);
            } else if part.starts_with('{') && part.ends_with('}') {
                names.push(part[1..part.len() - 1].to_string());
                segments.push(Segment::Param);
            } else {
                if !pure::is_literal_segment(part.as_bytes()) {
                    panic!("bad literal segment {:?} in {:?}", part, pattern);
                }
                segments.push(Segment::Literal(part.as_bytes().to_vec()));
            }
        }
    }
    Pattern { text: pattern.to_string(), segments, names }
}

struct Entry<S> {
    method: Method,
    pattern: Pattern,
    endpoint: Endpoint<S>,
    /// `SecureBuilder::dangerously_skip_csrf`: this route takes unsafe-method requests from
    /// a live session without the session's token (a webhook that also gets cookies).
    skip_csrf: bool,
}

struct Layout<S> {
    prefix: Pattern,
    layout: LayoutFn<S>,
}

/// Topcoat's `OriginPolicy`: before a state-changing handler runs, a request
/// that a browser marks as cross-site is refused with 403. On by default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OriginPolicy {
    SameOrigin,
    DangerousDisable,
}

/// Which `Host` headers a router accepts (`421 Misdirected Request` otherwise).
///
/// Default on `SecureBuilder`: `HostPolicy::Local`, allowing `localhost`, `127.0.0.1`,
/// and `[::1]` with any port.
#[derive(Clone, Debug, PartialEq)]
pub enum HostPolicy {
    Local,
    AllowList(Vec<String>),
    DangerousAllowAny,
}

impl HostPolicy {
    pub fn allows(&self, req_host: &str, req_port: Option<u16>) -> bool {
        match self {
            HostPolicy::DangerousAllowAny => true,
            HostPolicy::Local => req_host == "localhost" || req_host == "127.0.0.1" || req_host == "[::1]",
            HostPolicy::AllowList(entries) => {
                for entry in entries.iter() {
                    if let Some((allowed_host, allowed_port)) = http::parse_host_header(entry) {
                        if req_host == allowed_host {
                            match allowed_port {
                                None => return true,
                                Some(p) if req_port == Some(p) => return true,
                                Some(_) => {}
                            }
                        }
                    }
                }
                false
            }
        }
    }
}

pub(crate) struct RouterBuilder<S> {
    routes: Vec<Entry<S>>,
    layouts: Vec<Layout<S>>,
    body_limit: usize,
    pub(crate) omit_log_paths: bool,
    origin_policy: OriginPolicy,
    pub(crate) host_policy: HostPolicy,
    pub(crate) hsts: Option<bool>,
    pub(crate) channels: Vec<ChanEntry<S>>,
    push_config: PushConfig,
    public_event_limit: Option<usize>,
    private_event_limit: Option<usize>,
    public_ws_frame_limit: usize,
    private_ws_frame_limit: usize,
    pub(crate) access: Option<Arc<Access>>,
    pub(crate) flash: Option<Arc<FlashSetup>>,
    pub(crate) error_pages: ErrorPages,
    pub(crate) error_formatter: Option<ErrorFormatter>,
    pub(crate) trusted_proxies: Vec<std::net::IpAddr>,
    pub(crate) session_check: Option<SessionCheck<S>>,
    /// The binding of the `GateKey` that `SecureBuilder::second_factor_gate` handed out.
    pub(crate) second_factor_gate: Option<u64>,
}

/// Whether a verified session is still current: `(state, principal, epoch)`, run under the
/// state read lock on every request that presents a live session cookie
/// (`SecureBuilder::session_check`; `cascabel_accounts_web` declares it).
pub type SessionCheck<S> = fn(&S, u64, u64) -> bool;

/// Optional test-only barrier inserted between session identification in `dispatch`
/// and `state.read()` in `Router::events`. Always `None` in production.
pub(crate) struct EventsPreLockBarrier {
    state: std::sync::Mutex<PreLockBarrierState>,
    cv: std::sync::Condvar,
}

struct PreLockBarrierState {
    armed: bool,
    reached: bool,
    released: bool,
}

impl EventsPreLockBarrier {
    pub(crate) fn new() -> Arc<EventsPreLockBarrier> {
        Arc::new(EventsPreLockBarrier {
            state: std::sync::Mutex::new(PreLockBarrierState {
                armed: false,
                reached: false,
                released: false,
            }),
            cv: std::sync::Condvar::new(),
        })
    }

    pub(crate) fn arm(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.armed = true;
            s.reached = false;
            s.released = false;
        }
    }

    pub(crate) fn disarm(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.armed = false;
            s.reached = false;
            s.released = true;
            self.cv.notify_all();
        }
    }

    /// Called by `Router::events` after `dispatch` has identified the session and
    /// immediately before acquiring `state.read()`. No lock is held on entry.
    fn enter(&self) {
        let mut s = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if !s.armed {
            return;
        }
        s.reached = true;
        self.cv.notify_all();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while s.armed && !s.released {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            s = match self.cv.wait_timeout(s, deadline - now) {
                Ok((g, _)) => g,
                Err(_) => return,
            };
        }
    }

    /// Waits until a handshake thread has passed `dispatch` and parked before `state.read()`.
    pub(crate) fn wait_reached(&self) -> bool {
        let mut s = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !s.reached {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            s = match self.cv.wait_timeout(s, deadline - now) {
                Ok((g, _)) => g,
                Err(_) => return false,
            };
        }
        true
    }

    /// Releases the parked handshake thread and resets armed state.
    pub(crate) fn release(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.armed = false;
            s.released = true;
            self.cv.notify_all();
        }
    }
}

pub struct Router<S> {
    routes: Vec<Entry<S>>,
    layouts: Vec<Layout<S>>,
    body_limit: usize,
    pub(crate) omit_log_paths: bool,
    origin_policy: OriginPolicy,
    host_policy: HostPolicy,
    hsts: Option<bool>,
    channels: Vec<ChanEntry<S>>,
    hub: Arc<Hub>,
    public_ws_frame_limit: usize,
    private_ws_frame_limit: usize,
    access: Option<Arc<Access>>,
    flash: Option<Arc<FlashSetup>>,
    error_pages: ErrorPages,
    error_formatter: Option<ErrorFormatter>,
    trusted_proxies: Vec<std::net::IpAddr>,
    session_check: Option<SessionCheck<S>>,
    second_factor_gate: Option<u64>,
    events_pre_lock_barrier: Option<Arc<EventsPreLockBarrier>>,
}

impl<S> Router<S> {
    pub(crate) fn builder() -> RouterBuilder<S> {
        RouterBuilder {
            routes: Vec::new(),
            layouts: Vec::new(),
            body_limit: pure::DEFAULT_BODY_LIMIT,
            omit_log_paths: false,
            origin_policy: OriginPolicy::SameOrigin,
            host_policy: HostPolicy::Local,
            hsts: None,
            channels: Vec::new(),
            push_config: default_push_config(),
            public_event_limit: None,
            private_event_limit: None,
            public_ws_frame_limit: ws::MAX_CLIENT_MESSAGE,
            private_ws_frame_limit: ws::MAX_CLIENT_MESSAGE,
            access: None,
            flash: None,
            error_pages: ErrorPages::defaults(),
            error_formatter: None,
            trusted_proxies: Vec::new(),
            session_check: None,
            second_factor_gate: None,
        }
    }
}

impl<S> RouterBuilder<S> {
    /// Marks the unsafe-method routes at `path` as taking no CSRF token; false if there is none.
    pub(crate) fn skip_csrf(&mut self, path: &str) -> bool {
        let mut found = false;
        for route in self.routes.iter_mut() {
            if route.pattern.text == path && !route.method.is_safe() {
                route.skip_csrf = true;
                found = true;
            }
        }
        found
    }

    pub(crate) fn add(mut self, method: Method, path: String, endpoint: Endpoint<S>) -> RouterBuilder<S> {
        for route in self.routes.iter() {
            if route.method == method && route.pattern.text == path {
                panic!("duplicate route {} {}", method.as_str(), path);
            }
        }
        // A WebSocket client may require the literal final slash. Match it
        // directly instead of depending on the HTTP trailing-slash redirect.
        let pattern = if matches!(endpoint, Endpoint::Duplex(_)) && path.len() > 2 && path.ends_with('/') {
            let mut p = compile(&path[..path.len()-1]);
            if matches!(p.segments.last(), Some(Segment::CatchAll)) {
                panic!("a catch-all must be the last segment: {:?}", path);
            }
            p.segments.push(Segment::Literal(Vec::new()));
            p.text = path;
            p
        } else { compile(&path) };
        self.routes.push(Entry { method, pattern, endpoint, skip_csrf: false });
        self
    }

    // Every registration takes a `RoutePattern`: a pattern string such as
    // "/notes/{id}", or a typed route value (`crate::route`) from which the
    // links to it are built too.

    /// A page: served on GET (and HEAD), wrapped by the layouts whose
    /// prefixes match its pattern. A request with `X-Cascabel-Fragment: 1`
    /// gets the page alone, without layouts (`Response::fragment`).
    pub fn page<P: RoutePattern>(self, path: P, page: PageFn<S>) -> RouterBuilder<S> {
        self.add(Method::Get, path.pattern(), Endpoint::Page(page, false))
    }

    pub(crate) fn page_wasm<P: RoutePattern>(self, path: P, page: PageFn<S>) -> RouterBuilder<S> {
        self.add(Method::Get, path.pattern(), Endpoint::Page(page, true))
    }

    /// A GET handler that returns its own response (JSON, text, ...).
    pub fn get<P: RoutePattern>(self, path: P, handler: ReadFn<S>) -> RouterBuilder<S> {
        self.add(Method::Get, path.pattern(), Endpoint::Read(handler))
    }

    pub fn post<P: RoutePattern>(self, path: P, handler: WriteFn<S>) -> RouterBuilder<S> {
        self.add(Method::Post, path.pattern(), Endpoint::Write(handler))
    }

    pub fn put<P: RoutePattern>(self, path: P, handler: WriteFn<S>) -> RouterBuilder<S> {
        self.add(Method::Put, path.pattern(), Endpoint::Write(handler))
    }

    pub fn patch<P: RoutePattern>(self, path: P, handler: WriteFn<S>) -> RouterBuilder<S> {
        self.add(Method::Patch, path.pattern(), Endpoint::Write(handler))
    }

    pub fn delete<P: RoutePattern>(self, path: P, handler: WriteFn<S>) -> RouterBuilder<S> {
        self.add(Method::Delete, path.pattern(), Endpoint::Write(handler))
    }

    /// A layout for every page whose pattern starts with `prefix`, segment
    /// by segment (`{param}` matches `{param}` of any name). The least
    /// specific layout is outermost.
    pub fn layout<P: RoutePattern>(mut self, prefix: P, layout: LayoutFn<S>) -> RouterBuilder<S> {
        self.layouts.push(Layout { prefix: compile(&prefix.pattern()), layout });
        self
    }

    /// The most bytes a request body may have (default 2 MiB, as Topcoat).
    pub fn body_limit(mut self, bytes: usize) -> RouterBuilder<S> {
        self.body_limit = bytes;
        self
    }

    pub fn origin_policy(mut self, policy: OriginPolicy) -> RouterBuilder<S> {
        self.origin_policy = policy;
        self
    }

    /// A classic write handler (POST) that may publish: the stopwatch's form post. Its
    /// events are flushed under the write lock only if it returns `Ok`.
    pub fn post_pub<P: RoutePattern>(self, path: P, handler: PubWriteFn<S>) -> RouterBuilder<S> {
        self.add(Method::Post, path.pattern(), Endpoint::WritePub(handler))
    }

    /// A channel that pages may listen on. `allow` runs at the stream handshake under the
    /// state read lock; `Err` refuses the stream in-band (`denied`).
    pub fn channel<T: 'static>(mut self, chan: &Channel<T>, allow: AllowFn<S>) -> RouterBuilder<S> {
        self.channels.push(ChanEntry { sig: chan.sig().clone(), allow, guard: None });
        self
    }

    /// Registers an opt-in typed HTTP error formatter for router error responses.
    ///
    /// Returning `Some(FormattedError)` replaces only `Content-Type` and `body`; the router
    /// preserves status, `Allow`, `WWW-Authenticate`, `Cache-Control`, `Vary`, security
    /// headers, HSTS, and `HEAD` semantics. Returning `None` keeps Cascabel's default error
    /// response. Does not intercept `303` login redirects, RPC procedure replies, SSE/WS
    /// in-band stream refusals, or unparsed wire-level rejections.
    pub fn error_formatter(mut self, formatter: ErrorFormatter) -> RouterBuilder<S> {
        self.error_formatter = Some(formatter);
        self
    }

    pub fn push_config(mut self, config: PushConfig) -> RouterBuilder<S> {
        self.push_config = config;
        self
    }

    /// Sets distinct outbound event payload limits (JSON and hex byte lengths) for
    /// public (`public_channel`) and private (`channel_for`) channels.
    pub fn event_frame_limits(mut self, public_max_bytes: usize, private_max_bytes: usize) -> RouterBuilder<S> {
        self.public_event_limit = Some(public_max_bytes);
        self.private_event_limit = Some(private_max_bytes);
        self
    }

    /// Sets distinct inbound WebSocket client frame limits on `/_cascabel/events` for
    /// public (`public_channel`) and private (`channel_for`) streams. Each limit is
    /// clamped by `ws::clamp_event_client_frame` (default `ws::MAX_CLIENT_MESSAGE`,
    /// 4096 bytes; ceiling 65536 bytes).
    pub fn ws_client_frame_limits(mut self, public_max_bytes: usize, private_max_bytes: usize) -> RouterBuilder<S> {
        self.public_ws_frame_limit = ws::clamp_event_client_frame(public_max_bytes);
        self.private_ws_frame_limit = ws::clamp_event_client_frame(private_max_bytes);
        self
    }

    /// Builds the router and its `Hub`. With at least one channel, `GET /_cascabel/events`
    /// is registered. Panics on two channels with one name.
    pub fn build(self) -> Router<S> {
        let mut builder = self;
        let mut sigs: Vec<ChanSig> = Vec::new();
        let mut partitioned: Vec<bool> = Vec::new();
        let mut private_channels: Vec<bool> = Vec::new();
        for entry in builder.channels.iter() {
            partitioned.push(matches!(entry.guard, Some((_, Audience::Tenant))));
            private_channels.push(entry.guard.is_some());
            for seen in sigs.iter() {
                if seen.name().as_bytes() == entry.sig.name().as_bytes() {
                    panic!("duplicate channel {}", String::from_utf8_lossy(seen.name().as_bytes()));
                }
            }
            sigs.push(entry.sig.clone());
        }
        if sigs.len() > 0 {
            let path = String::from_utf8_lossy(client_expr::wire::EVENTS_PATH).to_string();
            builder = builder.add(Method::Get, path, Endpoint::Events);
        }
        let hub = Arc::new(Hub::partitioned_with_limits(
            sigs,
            partitioned,
            private_channels,
            builder.public_event_limit,
            builder.private_event_limit,
            builder.push_config,
            epoch_now(),
        ));
        Router {
            routes: builder.routes,
            layouts: builder.layouts,
            body_limit: builder.body_limit,
            omit_log_paths: builder.omit_log_paths,
            origin_policy: builder.origin_policy,
            host_policy: builder.host_policy,
            hsts: builder.hsts,
            channels: builder.channels,
            hub,
            public_ws_frame_limit: builder.public_ws_frame_limit,
            private_ws_frame_limit: builder.private_ws_frame_limit,
            access: builder.access,
            flash: builder.flash,
            error_pages: builder.error_pages,
            error_formatter: builder.error_formatter,
            trusted_proxies: builder.trusted_proxies,
            session_check: builder.session_check,
            second_factor_gate: builder.second_factor_gate,
            events_pre_lock_barrier: None,
        }
    }
}

/// Milliseconds since the Unix epoch: the hub's epoch, so a restarted server never
/// matches an old cursor.
fn epoch_now() -> u64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as u64,
        Err(_) => 1,
    }
}

fn path_of(sig: &ProcSig) -> String {
    String::from_utf8_lossy(&sig.path()).to_string()
}

pub(crate) fn malformed(format: ProcFormat) -> Response {
    let issues = [Issue { field: String::new(), code: "malformed".to_string(), message: "malformed".to_string() }];
    match format {
        ProcFormat::Json => invalid_reply(&issues),
        ProcFormat::Record => binary_err_reply(422, wire::ERR_INVALID, &issues),
    }
}

pub(crate) fn internal_reply(format: ProcFormat) -> Response {
    match format {
        ProcFormat::Json => err_reply(500, "internal"),
        ProcFormat::Record => binary_err_reply(500, wire::ERR_TRANSPORT, &[]),
    }
}

pub(crate) fn format_response(result: Result<&Record, &ProcError>, shape: &wire::Shape, format: ProcFormat) -> Response {
    match format {
        ProcFormat::Json => proc_response(result, shape),
        ProcFormat::Record => proc_binary_response(result, shape),
    }
}

/// §5.1 step 9's encoding: a result that does not conform is a program bug → 500.
pub(crate) fn encode_reply<R>(codec: &Codec<R>, value: &R, format: ProcFormat) -> Response {
    match codec.encode(value) {
        Ok(record) => format_response(Ok(&record), codec.shape(), format),
        Err(_) => {
            eprintln!("procedure result does not conform to its shape");
            internal_reply(format)
        }
    }
}

fn run_read<S, A, R>(
    cx: &mut Cx,
    record: &Record,
    state: &RwLock<S>,
    hub: &Arc<Hub>,
    args: &Codec<A>,
    result: &Codec<R>,
    handler: ProcReadFn<S, A, R>,
    format: ProcFormat,
    l0: &Level0,
) -> Response {
    let value = match args.decode(record) {
        Some(value) => value,
        None => return malformed(format),
    };
    let l1 = acquire_app(l0);
    let guard = match state.read() {
        Ok(guard) => guard,
        Err(_) => {
            release_app(l1);
            return internal_reply(format);
        }
    };
    cx.set_event_cursor(hub.cursor_under(&l1).text());
    let outcome = handler(&*cx, &*guard, value);
    drop(guard);
    release_app(l1);
    match outcome {
        Ok(r) => encode_reply(result, &r, format),
        Err(e) => format_response(Err(&e), result.shape(), format),
    }
}

fn run_write<S, A, R>(
    cx: &mut Cx,
    record: &Record,
    state: &RwLock<S>,
    hub: &Arc<Hub>,
    args: &Codec<A>,
    result: &Codec<R>,
    handler: ProcWriteFn<S, A, R>,
    format: ProcFormat,
    l0: &Level0,
) -> Response {
    let value = match args.decode(record) {
        Some(value) => value,
        None => return malformed(format),
    };
    let l1 = acquire_app(l0);
    let mut guard = match state.write() {
        Ok(guard) => guard,
        Err(_) => {
            release_app(l1);
            return internal_reply(format);
        }
    };
    cx.set_event_cursor(hub.cursor_under(&l1).text());
    let mut outbox = Outbox::new(hub.clone());
    let outcome = handler(&*cx, &mut *guard, value, &mut outbox);
    // Decision 5: sequence the events while the write lock is still held, and only
    // after `Ok`. On `Err` the outbox is dropped unflushed.
    if outcome.is_ok() {
        outbox.flush_under(&l1);
    }
    drop(guard);
    release_app(l1);
    match outcome {
        Ok(r) => encode_reply(result, &r, format),
        Err(e) => format_response(Err(&e), result.shape(), format),
    }
}

impl<S: 'static> RouterBuilder<S> {
    /// A read procedure: `POST /_cascabel/rpc/NAME`, handler under the read lock.
    /// Registered through the duplicate check, so a name used twice panics.
    pub fn procedure<A: 'static, R: 'static>(self, proc: &ReadProc<A, R>, handler: ProcReadFn<S, A, R>) -> RouterBuilder<S> {
        let args = proc.args.clone();
        let result = proc.result.clone();
        let run: ProcRun<S> = Box::new(move |cx: &mut Cx, record: &Record, state: &RwLock<S>, hub: &Arc<Hub>, format: ProcFormat, l0: &Level0| {
            run_read(cx, record, state, hub, &args, &result, handler, format, l0)
        });
        let path = path_of(&proc.sig);
        self.add(Method::Post, path, Endpoint::Proc(ProcEntry { sig: proc.sig.clone(), run, guarded: false }))
    }

    /// A write procedure: handler under the write lock with an `Outbox`, flushed under
    /// that lock only after `Ok`.
    pub fn procedure_mut<A: 'static, R: 'static>(
        self,
        proc: &WriteProc<A, R>,
        handler: ProcWriteFn<S, A, R>,
    ) -> RouterBuilder<S> {
        let args = proc.args.clone();
        let result = proc.result.clone();
        let run: ProcRun<S> = Box::new(move |cx: &mut Cx, record: &Record, state: &RwLock<S>, hub: &Arc<Hub>, format: ProcFormat, l0: &Level0| {
            run_write(cx, record, state, hub, &args, &result, handler, format, l0)
        });
        let path = path_of(&proc.sig);
        self.add(Method::Post, path, Endpoint::Proc(ProcEntry { sig: proc.sig.clone(), run, guarded: false }))
    }
}

fn header_value(text: &str) -> HeaderValue {
    match HeaderValue::new(text.as_bytes()) {
        Some(value) => value,
        None => panic!("header value with a control byte: {:?}", text),
    }
}

fn decode_param(path: &[u8], span: pure::Span) -> Result<String, Error> {
    match String::from_utf8(pure::percent_decode(&path[span.start..span.end], false)) {
        Ok(text) => Ok(text),
        Err(_) => Err(Error::bad_request("path is not UTF-8")),
    }
}

/// Whether the request passes the origin policy. Browsers send
/// `Sec-Fetch-Site` and, on POST, `Origin`; a client that sends neither
/// (curl, a server) isn't a browser that could be confused into a
/// cross-site request, so it passes.
pub fn origin_allowed(request: &Request) -> bool {
    if let Some(site) = request.header("sec-fetch-site") {
        let site = site.trim();
        if !(site.eq_ignore_ascii_case("same-origin") || site.eq_ignore_ascii_case("none")) {
            return false;
        }
    }
    if let Some(origin) = request.header("origin") {
        let host = match request.header("host") {
            Some(host) => host.trim(),
            None => return false,
        };
        let origin = origin.trim();
        let http = format!("http://{}", host);
        let https = format!("https://{}", host);
        if !(origin.eq_ignore_ascii_case(&http) || origin.eq_ignore_ascii_case(&https)) {
            return false;
        }
    }
    true
}

fn collect_accept_header(request: &Request) -> Result<Option<Vec<u8>>, shed_media_type::Error> {
    let mut joined: Option<Vec<u8>> = None;
    for (name, value) in request.headers.iter() {
        if !name.eq_ignore_ascii_case("accept") {
            continue;
        }
        let bytes = value.as_bytes();
        match joined {
            None => {
                if bytes.len() > shed_media_type::MAX_HEADER_BYTES {
                    return Err(shed_media_type::Error::InputTooLong);
                }
                joined = Some(bytes.to_vec());
            }
            Some(ref mut buf) => {
                if bytes.len() > shed_media_type::MAX_HEADER_BYTES
                    || buf.len() + 2 > shed_media_type::MAX_HEADER_BYTES
                    || buf.len() + 2 + bytes.len() > shed_media_type::MAX_HEADER_BYTES
                {
                    return Err(shed_media_type::Error::InputTooLong);
                }
                buf.extend_from_slice(b", ");
                buf.extend_from_slice(bytes);
            }
        }
    }
    Ok(joined)
}

fn select_accept(request: &Request, offer_strs: &[&str]) -> Result<shed_media_type::Selection, shed_media_type::Error> {
    let mut offers = Vec::new();
    for s in offer_strs.iter() {
        offers.push(shed_media_type::MediaType::parse(s.as_bytes())?);
    }
    let collected = collect_accept_header(request)?;
    match collected {
        None => shed_media_type::select_header(None, &offers),
        Some(ref bytes) => shed_media_type::select_header(Some(bytes.as_slice()), &offers),
    }
}

#[derive(Clone, Copy)]
struct ErrorFormat {
    json: bool,
    negotiated_accept: bool,
}

/// The default representation selected for an HTTP error response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorMedia {
    /// HTML error document (`text/html; charset=utf-8`).
    Html,
    /// JSON error body (`application/json`).
    Json,
    /// Plain-text error body (`text/plain; charset=utf-8`) for unmapped client statuses.
    Text,
}

/// Generic framework classification of an HTTP error passed to an opt-in formatter.
/// Distinct from `cascabel_flash::ErrorKind`, which covers only the eight HTML error pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpErrorKind {
    NotFound,
    MethodNotAllowed,
    InvalidInput,
    UnsupportedMediaType,
    NotAcceptable,
    MisdirectedRequest,
    PayloadTooLarge,
    TooManyRequests,
    Conflict,
    Unauthorized,
    Forbidden,
    Internal,
    Unavailable,
    Other,
}

/// Read-only context passed to an opt-in [`ErrorFormatter`].
///
/// Carries only safe public metadata: never request headers, cookies, query strings,
/// request bodies, or internal 5xx error details.
pub struct ErrorContext<'a> {
    pub status: u16,
    pub kind: HttpErrorKind,
    pub message: &'a str,
    pub media: ErrorMedia,
    pub negotiated_accept: bool,
    pub method: &'a Method,
    pub path: &'a str,
}

/// Custom error body and validated `Content-Type` returned by an opt-in [`ErrorFormatter`].
///
/// Fields are private so `content_type` is always a valid non-wildcard media type with no
/// control bytes (CR/LF header injection is unrepresentable). The router preserves status,
/// `Allow`, `WWW-Authenticate`, `Cache-Control`, `Vary`, security headers, HSTS, and `HEAD`
/// semantics.
#[derive(Clone)]
pub struct FormattedError {
    content_type: HeaderValue,
    body: Vec<u8>,
}

impl FormattedError {
    /// Creates a custom error response body with a validated RFC 9110 media type.
    ///
    /// Returns `None` if `content_type` is empty, contains control bytes (CR/LF), is a
    /// wildcard (`*/*`, `type/*`), or fails media-type syntax validation.
    pub fn new(content_type: &str, body: Vec<u8>) -> Option<FormattedError> {
        let trimmed = content_type.trim_matches(|c| c == ' ' || c == '\t');
        let hv = HeaderValue::new(trimmed.as_bytes())?;
        match http::parse_request_content_type(Some(trimmed)) {
            RequestContentType::Valid(_) => Some(FormattedError { content_type: hv, body }),
            RequestContentType::Missing
            | RequestContentType::Wildcard
            | RequestContentType::Malformed => None,
        }
    }

    /// Convenience constructor for `application/json` error bodies built with `Json`.
    pub fn json(json: &crate::json::Json) -> FormattedError {
        FormattedError {
            content_type: header_value("application/json"),
            body: json.to_bytes(),
        }
    }

    /// Convenience constructor for `text/plain; charset=utf-8` error bodies.
    pub fn plain_text(text: &str) -> FormattedError {
        FormattedError {
            content_type: header_value("text/plain; charset=utf-8"),
            body: text.as_bytes().to_vec(),
        }
    }

    /// Convenience constructor for `text/html; charset=utf-8` error bodies.
    pub fn html(markup: Html) -> FormattedError {
        FormattedError {
            content_type: header_value("text/html; charset=utf-8"),
            body: markup.into_bytes(),
        }
    }

    pub fn content_type(&self) -> &HeaderValue {
        &self.content_type
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

/// Opt-in hook for formatting HTTP error bodies without replacing Cascabel's status,
/// authentication challenges, caching headers, negotiation headers, or default HTML pages.
///
/// Return `Some(FormattedError)` to replace only `Content-Type` and body; return `None` to
/// fall back to Cascabel's default error response.
pub type ErrorFormatter = fn(&ErrorContext<'_>) -> Option<FormattedError>;

fn http_error_kind(status: u16) -> HttpErrorKind {
    match status {
        400 | 422 => HttpErrorKind::InvalidInput,
        401 => HttpErrorKind::Unauthorized,
        403 => HttpErrorKind::Forbidden,
        404 => HttpErrorKind::NotFound,
        405 => HttpErrorKind::MethodNotAllowed,
        406 => HttpErrorKind::NotAcceptable,
        409 => HttpErrorKind::Conflict,
        413 => HttpErrorKind::PayloadTooLarge,
        415 => HttpErrorKind::UnsupportedMediaType,
        421 => HttpErrorKind::MisdirectedRequest,
        429 => HttpErrorKind::TooManyRequests,
        503 => HttpErrorKind::Unavailable,
        s if s >= 500 => HttpErrorKind::Internal,
        _ => HttpErrorKind::Other,
    }
}

fn error_media_for(status: u16, fmt: ErrorFormat) -> ErrorMedia {
    if fmt.json {
        ErrorMedia::Json
    } else if status >= 500 || cascabel_flash::kind_of_status(status).is_some() {
        ErrorMedia::Html
    } else {
        ErrorMedia::Text
    }
}

fn safe_error_message<'a>(error: &'a Error, status: u16) -> &'a str {
    if error.is_internal() || status >= 500 {
        let kind = match cascabel_flash::kind_of_status(status) {
            Some(kind) => kind,
            None => cascabel_flash::ErrorKind::Internal,
        };
        return kind.explanation();
    }
    let text = error.client_text();
    if !text.is_empty() {
        text
    } else {
        match cascabel_flash::kind_of_status(status) {
            Some(kind) => kind.explanation(),
            None => http::reason_phrase(status),
        }
    }
}

pub(crate) fn apply_error_formatter(
    formatter: ErrorFormatter,
    res: &mut Response,
    error: &Error,
    fmt: ErrorFormat,
    method: &Method,
    path: &str,
) {
    let status = res.status;
    let clean_path = match std::str::from_utf8(pure::path_part(path.as_bytes())) {
        Ok(s) => s,
        Err(_) => "",
    };
    let ctx = ErrorContext {
        status,
        kind: http_error_kind(status),
        message: safe_error_message(error, status),
        media: error_media_for(status, fmt),
        negotiated_accept: fmt.negotiated_accept,
        method,
        path: clean_path,
    };
    if let Some(formatted) = formatter(&ctx) {
        res.apply_formatted_error(formatted.content_type, formatted.body);
    }
}

fn has_duplicate_content_type(request: &Request) -> bool {
    http::validate_content_type_header(&request.headers).is_err()
}

fn error_format_for(request: &Request) -> ErrorFormat {
    if request.path.as_bytes().starts_with(b"/_cascabel/rpc/") {
        return ErrorFormat { json: true, negotiated_accept: false };
    }
    if !has_duplicate_content_type(request) {
        if let RequestContentType::Valid(ct) = http::parse_request_content_type(request.header("content-type")) {
            if ct.is_essence("application", "json") {
                return ErrorFormat { json: true, negotiated_accept: false };
            }
        }
    }
    let json = match select_accept(request, &["text/html", "application/json"]) {
        Ok(shed_media_type::Selection::Selected(choice)) => choice.index == 1,
        Ok(shed_media_type::Selection::NotAcceptable) | Ok(shed_media_type::Selection::NoOffers) | Err(_) => false,
    };
    ErrorFormat { json, negotiated_accept: true }
}

/// Whether errors for this request are answered as JSON: a procedure path, a JSON body, or
/// an `Accept` that selects JSON over HTML.
pub(crate) fn wants_json(request: &Request) -> bool {
    error_format_for(request).json
}

fn accept_wants_binary(request: &Request) -> bool {
    match select_accept(request, &["application/json", RECORD_CONTENT_TYPE]) {
        Ok(shed_media_type::Selection::Selected(choice)) => choice.index == 1,
        Ok(shed_media_type::Selection::NotAcceptable) | Ok(shed_media_type::Selection::NoOffers) | Err(_) => false,
    }
}

fn wants_binary_proc(request: &Request) -> bool {
    if !has_duplicate_content_type(request) {
        if let RequestContentType::Valid(ct) = http::parse_request_content_type(request.header("content-type")) {
            if ct.is_essence("application", "vnd.cascabel.record") {
                return true;
            }
        }
    }
    accept_wants_binary(request)
}

impl<S> Router<S> {
    pub(crate) fn duplex_path(&self, path: &str) -> bool {
        self.routes.iter().any(|route| matches!(route.endpoint, Endpoint::Duplex(_))
            && pure::match_path(&route.pattern.segments, path.as_bytes()).is_some())
    }

    pub fn body_limit(&self) -> usize {
        self.body_limit
    }

    /// Every registered procedure's signature, in registration order: what
    /// `Islands::link` checks against.
    pub fn procedures(&self) -> Vec<ProcSig> {
        let mut out = Vec::new();
        for route in self.routes.iter() {
            if let Endpoint::Proc(entry) = &route.endpoint {
                out.push(entry.sig.clone());
            }
        }
        out
    }

    /// Every registered channel's signature, in registration order.
    pub fn channels(&self) -> Vec<ChanSig> {
        let mut out = Vec::new();
        for entry in self.channels.iter() {
            out.push(entry.sig.clone());
        }
        out
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// Maximum inbound WebSocket client frame payload bytes for public event streams.
    pub fn public_ws_frame_limit(&self) -> usize {
        self.public_ws_frame_limit
    }

    /// Maximum inbound WebSocket client frame payload bytes for private event streams.
    pub fn private_ws_frame_limit(&self) -> usize {
        self.private_ws_frame_limit
    }

    /// §5.1 steps 3 to 5, then the procedure's own steps 6 to 9.
    fn call(&self, entry: &ProcEntry<S>, cx: &mut Cx, state: &RwLock<S>, l0: &Level0) -> Response {
        let parsed_ct = http::parse_request_content_type(cx.header("content-type"));
        let is_record = matches!(&parsed_ct, RequestContentType::Valid(ct) if ct.is_essence("application", "vnd.cascabel.record"));
        let wants_binary = is_record || accept_wants_binary(cx.request());
        if entry.guarded && cx.subject().is_none() {
            if wants_binary {
                return binary_err_reply(401, wire::ERR_TRANSPORT, &[]);
            }
            return err_reply(401, "unauthenticated");
        }
        let sig_ok = match cx.header(SIG_HEADER) {
            Some(value) => value.trim().as_bytes() == entry.sig.hash(),
            None => false,
        };
        if !sig_ok {
            return stale_reply(wants_binary);
        }
        match parsed_ct {
            RequestContentType::Malformed => {
                if wants_binary {
                    binary_err_reply(400, wire::ERR_TRANSPORT, &[])
                } else {
                    err_reply(400, "bad_request")
                }
            }
            RequestContentType::Valid(ct) if ct.is_essence("application", "vnd.cascabel.record") => {
                if cx.request().body.len() > ARG_MAX_INPUT {
                    return binary_err_reply(400, wire::ERR_TRANSPORT, &[]);
                }
                let record = match wire::record_from_blob(entry.sig.args(), &cx.request().body) {
                    Ok(record) => record,
                    Err(wire::BlobDecodeError::Malformed) => return binary_err_reply(400, wire::ERR_TRANSPORT, &[]),
                    Err(wire::BlobDecodeError::Invalid(issues)) => {
                        return binary_err_reply(422, wire::ERR_INVALID, &wire_issues(&issues))
                    }
                };
                (entry.run)(cx, &record, state, &self.hub, ProcFormat::Record, l0)
            }
            RequestContentType::Valid(ct) if ct.is_essence("application", "json") => {
                let limits = cascabel_json::Limits::new().with_max_depth(ARG_MAX_DEPTH).with_max_input(ARG_MAX_INPUT);
                let json = match cascabel_json::decode_with(&cx.request().body, limits) {
                    Ok(json) => json,
                    Err(_) => return err_reply(400, "bad_request"),
                };
                let record = match record_from_json(entry.sig.args(), &json) {
                    Ok(record) => record,
                    Err(issues) => return invalid_reply(&wire_issues(&issues)),
                };
                (entry.run)(cx, &record, state, &self.hub, ProcFormat::Json, l0)
            }
            RequestContentType::Missing
            | RequestContentType::Wildcard
            | RequestContentType::Valid(_) => {
                if wants_binary {
                    binary_err_reply(415, wire::ERR_TRANSPORT, &[])
                } else {
                    err_reply(415, "bad_request")
                }
            }
        }
    }

    /// The stream's response. Over SSE: 200 `text/event-stream`, and `refusal` (if any)
    /// is the preamble. Over a WebSocket: 101 (426 for `VersionRefused`), whose head
    /// `ws::run` writes, and `refusal` becomes the text of one message.
    fn stream_response(
        &self,
        upgrade: &Option<Upgrade>,
        refusal: Option<&str>,
        subscription: Option<crate::push::Subscription>,
    ) -> Response {
        self.stream_response_with_limit(upgrade, refusal, subscription, self.public_ws_frame_limit)
    }

    fn stream_response_with_limit(
        &self,
        upgrade: &Option<Upgrade>,
        refusal: Option<&str>,
        subscription: Option<crate::push::Subscription>,
        max_client_frame: usize,
    ) -> Response {
        let config = self.hub.config();
        let (mut response, preamble) = match upgrade {
            None => {
                let preamble = match refusal {
                    Some(event) => sse::refusal(event),
                    None => RETRY.to_vec(),
                };
                let response = Response::new(200)
                    .header(HeaderName::ContentType, header_value("text/event-stream"))
                    .header(HeaderName::CacheControl, header_value("no-store"));
                (response, preamble)
            }
            Some(Upgrade::Accept(_)) => {
                let preamble = match refusal {
                    Some(event) => ws::refusal_text(event),
                    None => Vec::new(),
                };
                (Response::new(101), preamble)
            }
            Some(Upgrade::VersionRefused) => (Response::new(426), Vec::new()),
        };
        response.stream = Some(Arc::new(EventStream {
            preamble,
            subscription,
            heartbeat_ms: config.heartbeat_ms,
            write_timeout_ms: config.write_timeout_ms,
            websocket: upgrade.clone(),
            ws_idle_ms: config.ws_idle_ms,
            max_client_frame,
        }));
        response
    }

    /// Whether this request asks for the WebSocket transport, and what to answer it:
    /// `Ok(None)` for SSE; `Ok(Some(VersionRefused))` for another version than 13; 400 for
    /// a missing or malformed `Sec-WebSocket-Key`. Only GET upgrades.
    fn upgrade_of(&self, cx: &Cx) -> Result<Option<Upgrade>, Error> {
        if cx.method() != &Method::Get || !ws::wants_upgrade(cx.header("upgrade"), cx.header("connection")) {
            return Ok(None);
        }
        let version_ok = match cx.header("sec-websocket-version") {
            Some(version) => version.trim() == "13",
            None => false,
        };
        if !version_ok {
            return Ok(Some(Upgrade::VersionRefused));
        }
        let accept = match cx.header("sec-websocket-key") {
            Some(key) => cascabel_ws::accept_key(key.trim().as_bytes()),
            None => None,
        };
        match accept {
            Some(accept) => Ok(Some(Upgrade::Accept(accept))),
            None => Err(Error::bad_request("bad Sec-WebSocket-Key")),
        }
    }

    /// The handshake of §5.3 at `GET /_cascabel/events?ch=NAME.HASH&…[&since=E.S]`, for
    /// both transports: SSE, or a WebSocket upgrade of the same request (§5.4).
    fn events(&self, cx: &mut Cx, state: &RwLock<S>, l0: &Level0) -> Result<Response, Error> {
        let upgrade = self.upgrade_of(cx)?;
        if upgrade == Some(Upgrade::VersionRefused) {
            return Ok(self.stream_response(&upgrade, None, None));
        }
        let query = cx.query()?;
        let mut wanted: Vec<usize> = Vec::new();
        let mut since: Option<String> = None;
        let mut fmt = EventFormat::Json;
        let mut count = 0;
        let mut stale = false;
        for (key, value) in query.pairs().iter() {
            if key == "ch" {
                count += 1;
                if count > MAX_STREAM_CHANNELS {
                    return Err(Error::bad_request("too many channels"));
                }
                let (name, hash) = match value.find('.') {
                    Some(at) => (&value[..at], &value[at + 1..]),
                    None => (value.as_str(), ""),
                };
                let mut hit: Option<usize> = None;
                for (i, entry) in self.channels.iter().enumerate() {
                    if entry.sig.name().as_bytes() == name.as_bytes() {
                        hit = Some(i);
                    }
                }
                match hit {
                    Some(i) => {
                        if self.channels[i].sig.hash() != hash.as_bytes() {
                            stale = true;
                        } else if !wanted.contains(&i) {
                            wanted.push(i);
                        }
                    }
                    None => stale = true,
                }
            } else if key == "since" {
                since = Some(value.clone());
            } else if key == "fmt" {
                if value == "json" {
                    fmt = EventFormat::Json;
                } else if value == "hex" {
                    fmt = EventFormat::Hex;
                } else {
                    return Err(Error::bad_request("bad fmt"));
                }
            }
        }
        if count == 0 {
            return Err(Error::bad_request("no channel"));
        }
        if stale {
            return Ok(self.stream_response(&upgrade, Some("stale"), None));
        }
        let cursor = match cx.header("last-event-id") {
            Some(text) => Cursor::parse(text),
            None => match since {
                Some(text) => Cursor::parse(&text),
                None => None,
            },
        };
        if let Some(barrier) = &self.events_pre_lock_barrier {
            barrier.enter();
        }
        let l1 = acquire_app(l0);
        let guard = match state.read() {
            Ok(guard) => guard,
            Err(_) => {
                release_app(l1);
                return Err(Error::internal("state lock poisoned"));
            }
        };
        // Recheck session liveness and account epoch under `state.read()` so a revoking
        // write holding `state.write()` cannot slip between `dispatch` and hub registration
        // below. `access.live` is a leaf mutex; no I/O runs under the lock.
        if let (Some(access), Some(prior)) = (&self.access, cx.identity_cloned()) {
            let live = match access.identify(cx.request(), now_seconds()) {
                Some(current) => {
                    current.session_id == prior.session_id
                        && current.nonce == prior.nonce
                        && current.subject.principal() == prior.subject.principal()
                        && current.subject.account() == prior.subject.account()
                        && current.subject.role() == prior.subject.role()
                }
                None => false,
            };
            let epoch_ok = match (live, self.session_check) {
                (true, Some(check)) => check(&*guard, prior.subject.principal(), prior.epoch()),
                (true, None) => true,
                (false, _) => false,
            };
            if !epoch_ok {
                if live {
                    access.revoke(&prior.nonce);
                }
                drop(guard);
                release_app(l1);
                return Ok(self.stream_response(&upgrade, Some("denied"), None));
            }
        }
        cx.set_event_cursor(self.hub.cursor_under(&l1).text());
        let mut account: Option<u64> = None;
        for &i in wanted.iter() {
            if (self.channels[i].allow)(cx, &*guard).is_err() {
                drop(guard);
                release_app(l1);
                return Ok(self.stream_response(&upgrade, Some("denied"), None));
            }
            if let Some((grant, audience)) = self.channels[i].guard {
                match self.allowed_collection(cx, grant) {
                    Some(allowed) => {
                        if audience == Audience::Tenant {
                            account = Some(allowed.tenant().account());
                        }
                    }
                    None => {
                        drop(guard);
                        release_app(l1);
                        return Ok(self.stream_response(&upgrade, Some("denied"), None));
                    }
                }
            }
        }
        // The verified listener and opaque session id, so a later write can end this stream
        // by account-scoped membership (`EndStreams::of`), session-wide logout
        // (`EndStreams::of_session`), or explicit epoch revocation (`EndStreams::of_revoked`).
        let subject = cx.subject().map(|s| crate::push::StreamSubject::of(&s));
        let session = cx.session_id();
        let is_private_stream = wanted.iter().any(|&i| self.channels[i].guard.is_some());
        let max_client_frame = if is_private_stream {
            self.private_ws_frame_limit
        } else {
            self.public_ws_frame_limit
        };
        let subscription = self.hub.subscribe_session_under(&l1, &wanted, cursor, fmt, account, subject, session);
        drop(guard);
        release_app(l1);
        match subscription {
            Some(subscription) => Ok(self.stream_response_with_limit(&upgrade, None, Some(subscription), max_client_frame)),
            None => Err(Error::new(503, "too many event streams")),
        }
    }

    /// The object-level decision for a guarded HTTP registration (`page_on`, `get_on`,
    /// `post_on`, `form_on`), run inside the state lock before the handler runs:
    /// missing or cross-tenant objects return 404, policy refusals return 403.
    fn allowed_object(
        &self,
        cx: &Cx,
        state: &S,
        grant: Grant,
        locate: crate::secure::ObjectLoader<S>,
    ) -> Result<cascabel_authz::Allowed, Error> {
        let access = self.access.as_ref().ok_or_else(Error::forbidden)?;
        let subject = cx.subject().ok_or_else(|| Error::new(401, "unauthenticated"))?;
        let obj = match locate(cx, state)? {
            Some(o) => o,
            None => return Err(Error::not_found()),
        };
        if obj.account != subject.account() {
            return Err(Error::not_found());
        }
        let target = cascabel_authz::Target {
            resource: grant.resource,
            action: grant.action,
            object: obj.id,
            account: obj.account,
            owner: obj.owner,
        };
        cascabel_authz::authorize(access.policy(), subject, target).ok_or_else(Error::forbidden)
    }

    /// The collection-level decision for a guarded registration: `None` without a session
    /// or when no rule allows it. Every `Allowed` comes from `cascabel_authz::authorize`.
    fn allowed_collection(&self, cx: &Cx, grant: Grant) -> Option<cascabel_authz::Allowed> {
        let access = self.access.as_ref()?;
        let subject = cx.subject()?;
        let target = cascabel_authz::own_collection(&subject, grant.resource, grant.action);
        cascabel_authz::authorize(access.policy(), subject, target)
    }

    /// The refusal of a guarded page or handler: no session → 303 to the login page (pages,
    /// when one is declared) or 401; a session the policy refuses → 403.
    fn refuse(&self, cx: &Cx, page: bool) -> Result<Response, Error> {
        if cx.subject().is_some() {
            return Err(Error::forbidden());
        }
        if page {
            if let Some(login) = self.access.as_ref().and_then(|a| a.login()) {
                return Ok(Response::see_other(login).header(HeaderName::CacheControl, header_value("no-store")));
            }
        }
        Err(Error::new(401, "unauthenticated"))
    }

    /// The access table of a secure router, if it has one.
    pub fn access(&self) -> Option<&Arc<Access>> {
        self.access.as_ref()
    }

    /// Test-only hook: installs a barrier between session identification in `dispatch`
    /// and `state.read()` in `Router::events`. `None` in production.
    pub(crate) fn set_events_pre_lock_barrier(&mut self, barrier: Option<Arc<EventsPreLockBarrier>>) {
        self.events_pre_lock_barrier = barrier;
    }

    /// The CSRF token that this router's pages carry for the session in `cookie_header` (a
    /// `Cookie` request header), or `None` without a live session: what a test client or
    /// another in-process caller sends in `X-Cascabel-Csrf`, as a browser sends the page's.
    pub fn csrf_token_for_cookie(&self, cookie_header: &str) -> Option<String> {
        self.access.as_ref()?.csrf_token_for_cookie(cookie_header)
    }

    /// `request` with the `X-Cascabel-Csrf` header of its session (for unsafe methods with a
    /// live session cookie), as the client runtime and a page's form send it.
    pub fn with_csrf(&self, request: Request) -> Request {
        if request.method.is_safe() || request.header(crate::csrf::HEADER).is_some() {
            return request;
        }
        let token = match request.header("cookie") {
            Some(cookie) => self.csrf_token_for_cookie(cookie),
            None => None,
        };
        match token {
            Some(t) => request.with_header("X-Cascabel-Csrf", &t),
            None => request,
        }
    }

    fn any_route_matches(&self, path: &[u8]) -> bool {
        for route in self.routes.iter() {
            if pure::match_path(&route.pattern.segments, path).is_some() {
                return true;
            }
        }
        false
    }

    /// Enables HSTS (`Strict-Transport-Security`) when serving over TLS, unless
    /// `dangerously_disable_hsts()` explicitly turned it off.
    pub fn enable_tls_hsts(&mut self) {
        if self.hsts.is_none() {
            self.hsts = Some(true);
        }
    }

    /// Whether responses from this router carry `Strict-Transport-Security`.
    pub fn hsts_enabled(&self) -> bool {
        match self.hsts {
            Some(v) => v,
            None => match &self.access {
                Some(access) => access.secure_cookies(),
                None => false,
            },
        }
    }

    fn check_host(&self, request: &Request) -> Result<(), Error> {
        let mut host_val: Option<&str> = None;
        for (key, value) in request.headers.iter() {
            if key.eq_ignore_ascii_case("host") {
                if host_val.is_some() {
                    return Err(Error::bad_request("duplicate Host header"));
                }
                host_val = Some(value.as_str());
            }
        }
        let raw = match host_val {
            Some(val) => val,
            None => return Ok(()),
        };
        let (host, port) = match http::parse_host_header(raw) {
            Some(parsed) => parsed,
            None => return Err(Error::bad_request("malformed Host header")),
        };
        if !self.host_policy.allows(&host, port) {
            return Err(Error::new(421, "misdirected request: Host not allowed"));
        }
        Ok(())
    }

    // Decide before dispatch so unmatched paths (404/405) and handler errors
    // follow the same policy as successful requests on either listener.
    pub(crate) fn request_log(&self, request: &Request) -> String {
        if self.omit_log_paths {
            format!("{} [redacted]", request.method.as_str())
        } else {
            crate::server::format_request_log(request)
        }
    }

    /// Handles one request against the state in `state`. HEAD is answered
    /// by GET routes; the caller leaves the body out.
    pub fn handle(&self, request: Request, state: &RwLock<S>) -> Response {
        let l0 = enter_root();
        let fmt = error_format_for(&request);
        let req_meta = self.error_formatter.map(|_| (request.method.clone(), request.path.clone()));
        let line = self.request_log(&request);
        let mut token: Option<String> = None;
        let mut response = match self.dispatch(request, state, &l0, &mut token, fmt) {
            Ok(response) => response,
            Err(error) => self.error_response(&error, fmt, req_meta, &line),
        };
        exit_root(l0);
        // A response that starts a session carries that session's token; one that ends it, none.
        if let (Some(cookie), Some(access)) = (response.cookies().session(), &self.access) {
            token = cookie.nonce().map(|nonce| access.csrf_token_for(nonce));
        }
        if let Some(token) = token {
            let html = response.header_value(HeaderName::ContentType).map(|t| t.starts_with("text/html")).unwrap_or(false);
            if html && response.stream.is_none() {
                response.body = crate::csrf::insert_token(&response.body, &token);
            }
        }
        if self.hsts_enabled() && response.header_named("strict-transport-security").is_none() {
            response = response.extra_header(
                "Strict-Transport-Security",
                header_value("max-age=63072000; includeSubDomains"),
            );
        }
        response
    }

    /// The answer to an error: the declared page of its kind (or JSON for API requests), or
    /// its client text for a client status with no page, optionally shaped by the router's
    /// `error_formatter`. An internal error's detail goes to the log only, with the request's
    /// method and path (no query, header or body).
    fn error_response(&self, error: &Error, fmt: ErrorFormat, req_meta: Option<(Method, String)>, line: &str) -> Response {
        if error.is_internal() {
            eprintln!("{}", error.log_line(line));
        }
        let mut res = Response::for_error(error, &self.error_pages, fmt.json);
        if fmt.negotiated_accept && res.is_cacheable_for_vary() {
            res = res.add_vary("Accept");
        }
        if let (Some(formatter), Some((method, path))) = (self.error_formatter, req_meta) {
            apply_error_formatter(formatter, &mut res, error, fmt, &method, &path);
        }
        res
    }

    /// Handles one request while threading a linear `ReplyToken` so the type checker
    /// guarantees exactly one reply is produced on every path.
    pub fn handle_linear(&self, request: Request, state: &RwLock<S>, reply: ReplyToken) -> (Response, ReplyReceipt) {
        let response = self.handle(request, state);
        let receipt = send_reply(reply, response.status);
        (response, receipt)
    }

    fn dispatch(&self, request: Request, state: &RwLock<S>, l0: &Level0, token: &mut Option<String>, fmt: ErrorFormat) -> Result<Response, Error> {
        let mut request = request;
        self.check_host(&request)?;
        http::validate_content_type_header(&request.headers)?;
        let path = request.path.clone();
        let path_bytes = path.as_bytes();
        // Encoded slashes and dot segments are refused before matching, so
        // no pattern sees them (`pure::is_clean_path`).
        if !pure::is_clean_path(path_bytes) {
            return Err(Error::bad_request("bad path: encoded slash or dot segment"));
        }
        let wanted = if request.method == Method::Head { Method::Get } else { request.method.clone() };
        let mut allowed: Vec<&str> = Vec::new();
        let mut found: Option<(usize, Vec<pure::Span>)> = None;
        for (index, route) in self.routes.iter().enumerate() {
            if let Some(captures) = pure::match_path(&route.pattern.segments, path_bytes) {
                if route.method == wanted {
                    if found.is_none() {
                        found = Some((index, captures));
                    }
                } else {
                    allowed.push(route.method.as_str());
                }
            }
        }
        let (index, captures) = match found {
            Some(hit) => hit,
            None => {
                if !allowed.is_empty() {
                    let mut list = allowed.join(", ");
                    if allowed.contains(&"GET") {
                        list.push_str(", HEAD");
                    }
                    let value = match HeaderValue::new(list.as_bytes()) {
                        Some(value) => value,
                        None => return Err(Error::internal("bad allow list")),
                    };
                    let err = Error::new(405, "method not allowed");
                    let mut res = Response::for_error(&err, &self.error_pages, fmt.json)
                        .header(HeaderName::Allow, value);
                    if fmt.negotiated_accept && res.is_cacheable_for_vary() {
                        res = res.add_vary("Accept");
                    }
                    if let Some(formatter) = self.error_formatter {
                        apply_error_formatter(formatter, &mut res, &err, fmt, &request.method, &request.path);
                    }
                    return Ok(res);
                }
                return self.trailing_slash_redirect(&request);
            }
        };
        let route = &self.routes[index];
        let mut params = Vec::new();
        for (i, span) in captures.iter().enumerate() {
            params.push((route.pattern.names[i].clone(), decode_param(path_bytes, *span)?));
        }
        // The origin check runs for every state-changing endpoint, for procedures
        // (reads included) and for the event stream.
        // Every route under an unsafe method is checked too (a read-locked public POST
        // such as a login form, `SecureBuilder::public_post_read`).
        let checked = match route.endpoint {
            Endpoint::Write(_) | Endpoint::WritePub(_) | Endpoint::Proc(_) | Endpoint::Duplex(_) | Endpoint::Events | Endpoint::GuardedWrite(..) | Endpoint::GuardedWriteOn(..) => true,
            _ => !route.method.is_safe(),
        };
        if checked && self.origin_policy == OriginPolicy::SameOrigin && !origin_allowed(&request) {
            if let Endpoint::Proc(_) = route.endpoint {
                if wants_binary_proc(&request) {
                    return Ok(binary_err_reply(403, wire::ERR_FORBIDDEN, &[]));
                }
                return Ok(err_reply(403, "forbidden"));
            }
            return Err(Error::new(403, "cross-origin request refused"));
        }
        let identity = match &self.access {
            Some(access) => access.identify(&request, now_seconds()),
            None => None,
        };
        // A live session must also be current for its account (its epoch, carried in the
        // signed nonce, equals the stored one: a password reset moves it). The answer comes
        // from the app's database, so it holds across restarts and worker processes.
        let identity = match (identity, self.session_check, &self.access) {
            (Some(identity), Some(check), Some(access)) => {
                let l1 = acquire_app(l0);
                let current = match state.read() {
                    Ok(guard) => check(&*guard, identity.subject.principal(), identity.epoch()),
                    Err(_) => false,
                };
                release_app(l1);
                if current {
                    Some(identity)
                } else {
                    access.revoke(&identity.nonce);
                    None
                }
            }
            (identity, _, _) => identity,
        };
        // CSRF (crate::csrf): the token is read from the header or the body, the `_csrf` field
        // is stripped from every unsafe-method body before anything else sees it, and a
        // request from a live session must carry its session's token. For `multipart/form-data`,
        // the decoded boundary is parsed once here and passed into `Cx` for handlers.
        let mut multipart_boundary: Option<Vec<u8>> = None;
        if !route.method.is_safe() {
            let body_kind = match request.header("content-type") {
                Some(ct) => crate::csrf::parse_body_kind(ct),
                None => crate::csrf::BodyKind::Other,
            };
            let from_body = crate::csrf::token_from_body_with(&body_kind, &request.body);
            let body = std::mem::take(&mut request.body);
            request.body = crate::csrf::strip_body_with(&body_kind, body);
            multipart_boundary = body_kind.into_multipart_boundary();
            if let (Some(access), Some(identity)) = (&self.access, &identity) {
                if !route.skip_csrf {
                    let presented = request.header(crate::csrf::HEADER).map(|t| t.to_string()).or(from_body);
                    let ok = match presented {
                        Some(t) => access.verify_csrf_token(identity, &t),
                        None => false,
                    };
                    if !ok {
                        if let Endpoint::Proc(_) = route.endpoint {
                            if wants_binary_proc(&request) {
                                return Ok(binary_err_reply(403, wire::ERR_FORBIDDEN, &[]));
                            }
                            return Ok(err_reply(403, "forbidden"));
                        }
                        return Err(Error::new(403, "missing or invalid CSRF token"));
                    }
                }
            }
        }
        if let (Some(access), Some(identity)) = (&self.access, &identity) {
            *token = Some(access.csrf_token(identity));
        }
        let forwarded: Vec<&str> = request
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("x-forwarded-for"))
            .map(|(_, value)| value.as_str())
            .collect();
        let client = crate::client_ip::client_ip(request.peer, &forwarded, &self.trusted_proxies);
        drop(forwarded);
        let mut cx = Cx::new(request, params);
        cx.set_route(&route.pattern.text);
        cx.set_multipart_boundary(multipart_boundary);
        cx.set_client_ip(client);
        if let Some(access) = &self.access {
            cx.set_access(access.clone(), identity);
            cx.set_verified_sessions(self.session_check.is_some());
            cx.set_second_factor_gate(self.second_factor_gate);
        }
        let classic = !matches!(route.endpoint, Endpoint::Proc(_) | Endpoint::Duplex(_) | Endpoint::Events);
        let setup = match &self.flash {
            Some(setup) if classic => setup.clone(),
            _ => return self.run_endpoint(route, &mut cx, state, l0),
        };
        // Flash messages (flash/USAGE.md): read the cookie bound to this session, run the
        // handler, then set the next flash (bound to the session that will read it) or clear
        // the one that was shown. `Taken` is linear: every path below discharges it.
        let identity = cx.identity_cloned();
        let binding = binding_of(&identity);
        let taken = cascabel_flash::take(
            &setup.key,
            &setup.catalogue,
            cx.header("cookie").map(|h| h.as_bytes()),
            &binding,
            now_seconds(),
        );
        cx.set_flash(setup.clone(), taken.flash());
        let result = self.run_endpoint(route, &mut cx, state, l0);
        let (shown, next) = cx.take_flash_out();
        match result {
            Ok(mut response) => {
                let cookie = match next {
                    Some(flash) => {
                        let after = binding_after(&response, &identity);
                        Some(taken.replace(cascabel_flash::set_cookie(&setup.key, &flash, &after)))
                    }
                    None => {
                        let clear = taken.clearing();
                        if shown { clear } else { None }
                    }
                };
                if let Some(c) = cookie {
                    response = response.with_flash(c);
                }
                Ok(response)
            }
            Err(error) => {
                // The page was not shown: keep the flash for the next one.
                let _ = taken.clearing();
                Err(error)
            }
        }
    }

    /// Runs the matched endpoint with its checks and lock.
    fn run_endpoint(&self, route: &Entry<S>, cx: &mut Cx, state: &RwLock<S>, l0: &Level0) -> Result<Response, Error> {
        match &route.endpoint {
            Endpoint::Proc(entry) => Ok(self.call(entry, &mut *cx, state, l0)),
            Endpoint::Duplex(open) => {
                let req = cx.request();
                if !req.query.is_empty() || !req.body.is_empty() || !origin_allowed(req) {
                    return Err(Error::new(403, "duplex request refused"));
                }
                for name in ["host", "origin", "connection", "upgrade", "sec-websocket-key",
                             "sec-websocket-version", "sec-fetch-site"] {
                    let count = req.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).count();
                    if count > 1 || (name == "origin" && count != 1) {
                        return Err(Error::new(403, "ambiguous or missing upgrade header"));
                    }
                }
                let accept = match self.upgrade_of(cx)? {
                    None => return Err(Error::bad_request("WebSocket upgrade required")),
                    Some(Upgrade::VersionRefused) => return Ok(self.stream_response(&Some(Upgrade::VersionRefused), None, None)),
                    Some(Upgrade::Accept(bytes)) => bytes,
                };
                let l1 = acquire_app(l0);
                let opened = match state.read() {
                    Ok(guard) => open(cx, &*guard),
                    Err(_) => Err(Error::internal("state lock poisoned")),
                };
                let cursor = self.hub.cursor_under(&l1);
                // An empty channel set reserves capacity without subscribing to events.
                let permit = self.hub.subscribe_with_as_under(&l1, &[], Some(cursor), EventFormat::Json, None);
                release_app(l1);
                let session = opened?;
                let permit = permit.ok_or_else(|| Error::new(503, "too many streams"))?;
                let start = crate::duplex::Start { accept, session, permit, config: self.hub.config() };
                let mut response = Response::new(101);
                response.duplex = Some(Arc::new(std::sync::Mutex::new(Some(start))));
                Ok(response)
            }
            Endpoint::Events => self.events(&mut *cx, state, l0),
            Endpoint::Page(..) | Endpoint::GuardedPage(..) | Endpoint::GuardedPageOn(..) => {
                let (collection_allowed, wasm) = match &route.endpoint {
                    Endpoint::Page(_, wasm) => (None, *wasm),
                    Endpoint::GuardedPage(grant, _, wasm) => match self.allowed_collection(&*cx, *grant) {
                        Some(allowed) => (Some(allowed), *wasm),
                        None => return self.refuse(&*cx, true),
                    },
                    Endpoint::GuardedPageOn(_, _, _, wasm) => {
                        if cx.subject().is_none() {
                            return self.refuse(&*cx, true);
                        }
                        (None, *wasm)
                    }
                    _ => return Err(Error::internal("page without its evidence")),
                };
                let l1 = acquire_app(l0);
                let guard = match state.read() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let page_res = match (&route.endpoint, &collection_allowed) {
                    (Endpoint::Page(page, _), _) => page(&*cx, &*guard),
                    (Endpoint::GuardedPage(_, page, _), Some(allowed)) => page(&*cx, &*guard, allowed),
                    (Endpoint::GuardedPageOn(grant, locate, page, _), _) => {
                        match self.allowed_object(&*cx, &*guard, *grant, *locate) {
                            Ok(allowed) => page(&*cx, &*guard, &allowed),
                            Err(e) => Err(e),
                        }
                    }
                    _ => Err(Error::internal("page without its evidence")),
                };
                let mut html = match page_res {
                    Ok(html) => html,
                    Err(e) => {
                        drop(guard);
                        release_app(l1);
                        return Err(e);
                    }
                };
                let vary = match HeaderValue::new(crate::cx::FRAGMENT_HEADER.as_bytes()) {
                    Some(value) => value,
                    None => {
                        drop(guard);
                        release_app(l1);
                        return Err(Error::internal("bad vary header"));
                    }
                };
                if cx.wants_fragment() {
                    drop(guard);
                    release_app(l1);
                    return Ok(Response::fragment(html).header(HeaderName::Vary, vary));
                }
                for layout in self.layouts_for(&route.pattern) {
                    match layout(&*cx, &*guard, html) {
                        Ok(next) => html = next,
                        Err(e) => {
                            drop(guard);
                            release_app(l1);
                            return Err(e);
                        }
                    }
                }
                drop(guard);
                release_app(l1);
                let resp = if wasm { Response::wasm_html(html) } else { Response::html(html) };
                Ok(resp.header(HeaderName::Vary, vary))
            }
            Endpoint::Read(handler) => {
                let l1 = acquire_app(l0);
                let guard = match state.read() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let outcome = handler(&*cx, &*guard);
                drop(guard);
                release_app(l1);
                outcome
            }
            Endpoint::Write(handler) => {
                let l1 = acquire_app(l0);
                let mut guard = match state.write() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let outcome = handler(&*cx, &mut *guard);
                drop(guard);
                release_app(l1);
                outcome
            }
            Endpoint::WritePub(handler) => {
                let l1 = acquire_app(l0);
                let mut guard = match state.write() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let mut outbox = Outbox::new(self.hub.clone());
                let outcome = handler(&*cx, &mut *guard, &mut outbox);
                if outcome.is_ok() {
                    outbox.flush_under(&l1);
                }
                drop(guard);
                release_app(l1);
                outcome
            }
            Endpoint::GuardedRead(grant, handler) => {
                let allowed = match self.allowed_collection(&*cx, *grant) {
                    Some(allowed) => allowed,
                    None => return self.refuse(&*cx, false),
                };
                let l1 = acquire_app(l0);
                let guard = match state.read() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let outcome = handler(&*cx, &*guard, &allowed);
                drop(guard);
                release_app(l1);
                outcome
            }
            Endpoint::GuardedWrite(grant, handler) => {
                let allowed = match self.allowed_collection(&*cx, *grant) {
                    Some(allowed) => allowed,
                    None => return self.refuse(&*cx, false),
                };
                let l1 = acquire_app(l0);
                let mut guard = match state.write() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let mut outbox = Outbox::new(self.hub.clone());
                let outcome = handler(&*cx, &mut *guard, &allowed, &mut outbox);
                if outcome.is_ok() {
                    outbox.flush_under(&l1);
                }
                drop(guard);
                release_app(l1);
                outcome
            }
            Endpoint::GuardedReadOn(grant, locate, handler) => {
                if cx.subject().is_none() {
                    return self.refuse(&*cx, false);
                }
                let l1 = acquire_app(l0);
                let guard = match state.read() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                let allowed = match self.allowed_object(&*cx, &*guard, *grant, *locate) {
                    Ok(allowed) => allowed,
                    Err(e) => {
                        drop(guard);
                        release_app(l1);
                        return Err(e);
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let outcome = handler(&*cx, &*guard, &allowed);
                drop(guard);
                release_app(l1);
                outcome
            }
            Endpoint::GuardedWriteOn(grant, locate, handler) => {
                if cx.subject().is_none() {
                    return self.refuse(&*cx, false);
                }
                let l1 = acquire_app(l0);
                let mut guard = match state.write() {
                    Ok(guard) => guard,
                    Err(_) => {
                        release_app(l1);
                        return Err(Error::internal("state lock poisoned"));
                    }
                };
                let allowed = match self.allowed_object(&*cx, &*guard, *grant, *locate) {
                    Ok(allowed) => allowed,
                    Err(e) => {
                        drop(guard);
                        release_app(l1);
                        return Err(e);
                    }
                };
                cx.set_event_cursor(self.hub.cursor_under(&l1).text());
                let mut outbox = Outbox::new(self.hub.clone());
                let outcome = handler(&*cx, &mut *guard, &allowed, &mut outbox);
                if outcome.is_ok() {
                    outbox.flush_under(&l1);
                }
                drop(guard);
                release_app(l1);
                outcome
            }
        }
    }

    /// The layouts for a route, innermost (longest prefix) first.
    fn layouts_for(&self, pattern: &Pattern) -> Vec<LayoutFn<S>> {
        let mut matching: Vec<(usize, LayoutFn<S>)> = Vec::new();
        for layout in self.layouts.iter() {
            if pure::is_pattern_prefix(&layout.prefix.segments, &pattern.segments) {
                matching.push((layout.prefix.segments.len(), layout.layout));
            }
        }
        // Insertion sort by depth, deepest first; equal depths keep their
        // registration order.
        let mut ordered: Vec<LayoutFn<S>> = Vec::new();
        let mut depth = 64;
        loop {
            for (d, layout) in matching.iter() {
                if *d == depth {
                    ordered.push(*layout);
                }
            }
            if depth == 0 {
                break;
            }
            depth -= 1;
        }
        ordered
    }

    /// Topcoat redirects trailing-slash mismatches. GET/HEAD only.
    fn trailing_slash_redirect(&self, request: &Request) -> Result<Response, Error> {
        if !request.method.is_safe() || request.path.len() <= 1 {
            return Err(Error::not_found());
        }
        let other = if request.path.ends_with('/') {
            request.path[..request.path.len() - 1].to_string()
        } else {
            format!("{}/", request.path)
        };
        if !self.any_route_matches(other.as_bytes()) {
            return Err(Error::not_found());
        }
        let with_query = if request.query.is_empty() { other.clone() } else { format!("{}?{}", other, request.query) };
        let target = match Href::parse(with_query.as_bytes()) {
            Some(href) => href,
            None => match Href::parse(other.as_bytes()) {
                Some(href) => href,
                None => return Err(Error::not_found()),
            },
        };
        Ok(Response::permanent_redirect(&target))
    }
}
