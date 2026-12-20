//! Single-threaded non-blocking Linux `epoll` reactor for HTTP, SSE, and WebSockets.
//!
//! Replaces thread-per-connection and thread-per-subscriber with one `epoll` loop:
//! - Non-blocking `TcpListener` accepts ready sockets until `WouldBlock`.
//! - HTTP request heads/bodies are read non-blockingly (`ReadingHead` -> `ReadingBody`),
//!   dispatched through `Router::handle_linear` with a linear `ReplyToken`, and written
//!   non-blockingly (`WritingClose`).
//! - SSE and WebSocket connections stay registered on the same `epoll` instance; `Hub`
//!   wakes the reactor via an `eventfd` whenever `publish_all` delivers an event.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::linux;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cascabel_concurrency::{begin_request, send_reply, ReplyReceipt, ReplyToken};
use cascabel_ws::{
    close_payload, parse_close, parse_header, server_frame, unmask, Assembler, Close, Event, Parsed, CLOSE_GOING_AWAY,
    CLOSE_NORMAL, CLOSE_POLICY, OP_CLOSE, OP_PING, OP_PONG, OP_TEXT,
};

use crate::error::Error;
use crate::http::{self, ParsedHead, Request, Response};
use crate::pure;
use crate::push::{Delivery, Hub};
use crate::router::Router;
use crate::server::App;
use crate::sse::{self, EventStream};
use crate::ws::{self, Upgrade};

const EPOLLIN: u32 = 0x001;
const EPOLLOUT: u32 = 0x004;
const EPOLLERR: u32 = 0x008;
const EPOLLHUP: u32 = 0x010;
const EPOLLRDHUP: u32 = 0x2000;

const EPOLL_CTL_ADD: u32 = 1;
const EPOLL_CTL_DEL: u32 = 2;
const EPOLL_CTL_MOD: u32 = 3;
const EPOLL_CLOEXEC: u32 = 0x8_0000;

const EFD_NONBLOCK: u32 = 0x800;
const EFD_CLOEXEC: u32 = 0x8_0000;

const EINTR: i32 = 4;

const TAG_LISTENER: u64 = 1;
const TAG_WAKE: u64 = 2;
const FIRST_CONN_ID: u64 = 3;

const MAX_EVENTS: usize = 64;
const TICK_MS: u32 = 50;
const READ_TIMEOUT_SECS: u64 = 10;
const WRITE_TIMEOUT_SECS: u64 = 10;
const WS_CLOSE_TIMEOUT_MS: u64 = 1000;
const SUB_OUT_CAP: usize = 64 * 1024;

fn sys_ok(answer: isize) -> std::io::Result<u32> {
    if answer < 0 {
        Err(std::io::Error::from_raw_os_error((-answer) as i32))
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
    let base = index * 12;
    let events = u32::from_le_bytes([buf[base], buf[base + 1], buf[base + 2], buf[base + 3]]);
    let tag = u64::from_le_bytes([
        buf[base + 4],
        buf[base + 5],
        buf[base + 6],
        buf[base + 7],
        buf[base + 8],
        buf[base + 9],
        buf[base + 10],
        buf[base + 11],
    ]);
    (events, tag)
}

struct WakeGuard {
    hub: Arc<Hub>,
}

impl Drop for WakeGuard {
    fn drop(&mut self) {
        self.hub.clear_wake_fd();
    }
}

enum ReplyAction {
    WriteClose(Vec<u8>),
    Duplex(crate::duplex::Start),
    UpgradeSse { head: Vec<u8>, events: Arc<EventStream> },
    UpgradeWs { accept: Vec<u8>, events: Arc<EventStream> },
}

fn dispatch_reply<S>(app: &App<S>, req_result: Result<(Request, bool), Error>, tok: ReplyToken) -> (ReplyAction, ReplyReceipt) {
    match req_result {
        Ok((request, head_only)) => {
            let line = crate::server::format_request_log(&request);
            let (response, receipt) = app.router.handle_linear(request, &app.state, tok);
            eprintln!("{} -> {}", line, response.status);
            if let Some(slot) = response.duplex {
                let start = slot.lock().ok().and_then(|mut lock| lock.take());
                let action = match start {
                    Some(start) => ReplyAction::Duplex(start),
                    None => ReplyAction::WriteClose(Response::new(500).to_bytes(false)),
                };
                return (action, receipt);
            }
            let action = match response.stream.clone() {
                None => ReplyAction::WriteClose(response.to_bytes(head_only)),
                Some(events) => {
                    if head_only {
                        ReplyAction::WriteClose(response.stream_head())
                    } else {
                        match &events.websocket {
                            None => {
                                if response.stream_allows_body() {
                                    ReplyAction::UpgradeSse { head: response.stream_head(), events }
                                } else {
                                    ReplyAction::WriteClose(response.stream_head())
                                }
                            }
                            Some(Upgrade::VersionRefused) => ReplyAction::WriteClose(ws::VERSION_REFUSED.to_vec()),
                            Some(Upgrade::Accept(accept)) => ReplyAction::UpgradeWs { accept: accept.clone(), events },
                        }
                    }
                }
            };
            (action, receipt)
        }
        Err(error) => {
            let response = Response::from_error(&error);
            let receipt = send_reply(tok, response.status);
            eprintln!("(unparsed) -> {}", response.status);
            (ReplyAction::WriteClose(response.to_bytes(false)), receipt)
        }
    }
}

enum FlushStatus {
    Drained,
    Blocked,
    Closed,
}

fn flush_buf(stream: &mut TcpStream, buf: &mut Vec<u8>, pos: &mut usize) -> FlushStatus {
    while *pos < buf.len() {
        match stream.write(&buf[*pos..]) {
            Ok(0) => return FlushStatus::Closed,
            Ok(n) => *pos += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => return FlushStatus::Blocked,
            Err(_) => return FlushStatus::Closed,
        }
    }
    buf.clear();
    *pos = 0;
    FlushStatus::Drained
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WsState {
    Open,
    Closing(Instant),
    CloseAfterDrain,
}

struct SseConn {
    events: Arc<EventStream>,
    out: Vec<u8>,
    pos: usize,
    heartbeat: Duration,
    write_timeout: Duration,
    last_sent: Instant,
    stalled_since: Option<Instant>,
    close_after_drain: bool,
}

struct WsConn {
    events: Arc<EventStream>,
    out: Vec<u8>,
    pos: usize,
    input: Vec<u8>,
    assembler: Assembler,
    heartbeat: Duration,
    idle: Duration,
    write_timeout: Duration,
    last_sent: Instant,
    last_heard: Instant,
    stalled_since: Option<Instant>,
    state: WsState,
}

enum Phase {
    ReadingHead {
        buf: Vec<u8>,
        deadline: Instant,
    },
    ReadingBody {
        head: ParsedHead,
        body: Vec<u8>,
        expected: usize,
        continue_out: Vec<u8>,
        continue_pos: usize,
        deadline: Instant,
    },
    WritingClose {
        out: Vec<u8>,
        pos: usize,
        deadline: Instant,
    },
    Sse(SseConn),
    Ws(WsConn),
    Duplex(crate::duplex::Peer),
    DuplexDrain { deadline: Instant, remaining: usize },
}

struct Conn {
    wake: std::sync::Arc<OwnedFd>,
    stream: TcpStream,
    peer: Option<std::net::IpAddr>,
    fd: u32,
    interest: u32,
    phase: Phase,
}

impl Conn {
    fn wanted_interest(&self) -> u32 {
        match &self.phase {
            Phase::Duplex(peer) => if peer.writing() { EPOLLOUT } else if peer.busy() { EPOLLRDHUP } else { EPOLLIN },
            Phase::ReadingHead { .. } | Phase::DuplexDrain { .. } => EPOLLIN,
            Phase::ReadingBody { continue_out, continue_pos, .. } => {
                if *continue_pos < continue_out.len() {
                    EPOLLIN | EPOLLOUT
                } else {
                    EPOLLIN
                }
            }
            Phase::WritingClose { .. } => EPOLLOUT,
            Phase::Sse(s) => {
                if s.pos < s.out.len() {
                    EPOLLIN | EPOLLOUT
                } else {
                    EPOLLIN
                }
            }
            Phase::Ws(w) => {
                if w.pos < w.out.len() {
                    EPOLLIN | EPOLLOUT
                } else {
                    EPOLLIN
                }
            }
        }
    }
}

fn expects_continue(head: &ParsedHead) -> bool {
    for (key, value) in head.headers.iter() {
        if key.eq_ignore_ascii_case("expect") && value.eq_ignore_ascii_case("100-continue") {
            return true;
        }
    }
    false
}

fn phase_from_action(action: ReplyAction, now: Instant, tail: Vec<u8>) -> Phase {
    match action {
        ReplyAction::Duplex(start) => Phase::Duplex(crate::duplex::Peer::new(start, tail, now)),
        ReplyAction::WriteClose(out) => {
            Phase::WritingClose { out, pos: 0, deadline: now + Duration::from_secs(WRITE_TIMEOUT_SECS) }
        }
        ReplyAction::UpgradeSse { mut head, events } => {
            head.extend_from_slice(&events.preamble);
            let heartbeat = Duration::from_millis(if events.heartbeat_ms == 0 { 15000 } else { events.heartbeat_ms });
            let write_timeout =
                Duration::from_millis(if events.write_timeout_ms == 0 { 5000 } else { events.write_timeout_ms });
            let close_after_drain = events.subscription.is_none();
            let mut sse = SseConn {
                events,
                out: head,
                pos: 0,
                heartbeat,
                write_timeout,
                last_sent: now,
                stalled_since: None,
                close_after_drain,
            };
            drain_sse_sub(&mut sse, now);
            Phase::Sse(sse)
        }
        ReplyAction::UpgradeWs { accept, events } => {
            let mut out = ws::switching_head(&accept);
            if events.preamble.len() > 0 {
                out.extend_from_slice(&server_frame(OP_TEXT, &events.preamble));
            }
            let state = if events.subscription.is_none() {
                out.extend_from_slice(&server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY)));
                WsState::Closing(now)
            } else {
                WsState::Open
            };
            let heartbeat = Duration::from_millis(if events.heartbeat_ms == 0 { 15000 } else { events.heartbeat_ms });
            let idle = Duration::from_millis(if events.ws_idle_ms == 0 { 45000 } else { events.ws_idle_ms });
            let write_timeout =
                Duration::from_millis(if events.write_timeout_ms == 0 { 5000 } else { events.write_timeout_ms });
            let mut w = WsConn {
                events,
                out,
                pos: 0,
                input: Vec::new(),
                assembler: Assembler::new(ws::MAX_CLIENT_MESSAGE),
                heartbeat,
                idle,
                write_timeout,
                last_sent: now,
                last_heard: now,
                stalled_since: None,
                state,
            };
            drain_ws_sub(&mut w, now);
            Phase::Ws(w)
        }
    }
}

fn drain_sse_sub(sse: &mut SseConn, now: Instant) {
    if let Some(sub) = &sse.events.subscription {
        while sse.out.len() < SUB_OUT_CAP {
            match sub.try_next() {
                Some(delivery) => {
                    sse.out.extend_from_slice(&sse::delivery_bytes(&delivery));
                    sse.last_sent = now;
                }
                None => break,
            }
        }
    }
}

fn drain_ws_sub(w: &mut WsConn, now: Instant) {
    if w.state != WsState::Open {
        return;
    }
    if let Some(sub) = &w.events.subscription {
        while w.out.len() < SUB_OUT_CAP {
            match sub.try_next() {
                Some(delivery) => {
                    let text = ws::delivery_text(&delivery);
                    w.out.extend_from_slice(&server_frame(OP_TEXT, &text));
                    if let Delivery::Idle(_) = delivery {
                        w.out.extend_from_slice(&server_frame(OP_PING, b""));
                    }
                    w.last_sent = now;
                }
                None => break,
            }
        }
    }
}

/// Drives one connection forward; returns `true` when the connection must be closed.
fn drive_conn<S>(conn: &mut Conn, ev_bits: u32, app: &App<S>, conn_id: u64, now: Instant) -> bool {
    if (ev_bits & EPOLLERR) != 0 {
        return true;
    }

    // 1. Handle readable events (and EOF / HUP).
    if (ev_bits & (EPOLLIN | EPOLLHUP | EPOLLRDHUP)) != 0 {
        match &mut conn.phase {
            Phase::ReadingHead { .. } | Phase::ReadingBody { .. } => {
                if step_http_read(conn, app, conn_id, now) {
                    return true;
                }
            }
            Phase::Duplex(_) | Phase::DuplexDrain { .. } | Phase::WritingClose { .. } => {}
            Phase::Sse(_) => {
                // Only close SSE on HUP/ERR; a client that half-closed write side stays readable.
                if (ev_bits & EPOLLHUP) != 0 {
                    return true;
                }
            }
            Phase::Ws(_) => {
                if step_ws_read(conn, now) {
                    return true;
                }
            }
        }
    }

    // 2. Drain any newly queued subscription frames and flush outgoing bytes.
    loop {
        match &mut conn.phase {
            Phase::Duplex(peer) => {
                let readable = ev_bits & (EPOLLIN | EPOLLHUP | EPOLLRDHUP) != 0;
                if peer.busy() && ev_bits & (EPOLLHUP | EPOLLRDHUP) != 0 { return true; }
                if !peer.drive(&mut conn.stream, readable, &conn.wake) {
                    return false;
                }
                if !peer.close_sent() || conn.stream.shutdown(std::net::Shutdown::Write).is_err() {
                    return true;
                }
                // Dropping a TCP socket with unread input can reset the connection
                // before the peer observes our close frame. Release all application
                // state and capacity now, then discard only a bounded amount.
                conn.phase = Phase::DuplexDrain {
                    deadline: now + Duration::from_millis(WS_CLOSE_TIMEOUT_MS),
                    remaining: 65536,
                };
            }
            Phase::DuplexDrain { deadline, remaining } => {
                if now >= *deadline {
                    return true;
                }
                let mut buf = [0u8; 4096];
                let limit = (*remaining).min(buf.len());
                return match conn.stream.read(&mut buf[..limit]) {
                    Ok(0) => true,
                    Ok(n) => {
                        *remaining -= n;
                        *remaining == 0
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted || e.kind() == ErrorKind::WouldBlock => false,
                    Err(_) => true,
                };
            }
            Phase::ReadingHead { .. } => return false,
            Phase::ReadingBody { continue_out, continue_pos, .. } => {
                if *continue_pos < continue_out.len() {
                    if let FlushStatus::Closed = flush_buf(&mut conn.stream, continue_out, continue_pos) {
                        return true;
                    }
                }
                return false;
            }
            Phase::WritingClose { out, pos, .. } => match flush_buf(&mut conn.stream, out, pos) {
                FlushStatus::Drained | FlushStatus::Closed => return true,
                FlushStatus::Blocked => return false,
            },
            Phase::Sse(s) => {
                drain_sse_sub(s, now);
                if s.pos < s.out.len() {
                    let prev_pos = s.pos;
                    match flush_buf(&mut conn.stream, &mut s.out, &mut s.pos) {
                        FlushStatus::Closed => return true,
                        FlushStatus::Drained => {
                            s.stalled_since = None;
                            if s.close_after_drain {
                                return true;
                            }
                            // Loop once more in case subscription received more while draining.
                            if s.events.subscription.as_ref().map(|sub| sub.queued()).unwrap_or(0) > 0 {
                                continue;
                            }
                            return false;
                        }
                        FlushStatus::Blocked => {
                            if s.pos > prev_pos || s.stalled_since.is_none() {
                                s.stalled_since = Some(now);
                            }
                            return false;
                        }
                    }
                } else if s.close_after_drain {
                    return true;
                } else {
                    return false;
                }
            }
            Phase::Ws(w) => {
                drain_ws_sub(w, now);
                if w.pos < w.out.len() {
                    let prev_pos = w.pos;
                    match flush_buf(&mut conn.stream, &mut w.out, &mut w.pos) {
                        FlushStatus::Closed => return true,
                        FlushStatus::Drained => {
                            w.stalled_since = None;
                            if w.state == WsState::CloseAfterDrain {
                                return true;
                            }
                            if w.state == WsState::Open
                                && w.events.subscription.as_ref().map(|sub| sub.queued()).unwrap_or(0) > 0
                            {
                                continue;
                            }
                            return false;
                        }
                        FlushStatus::Blocked => {
                            if w.pos > prev_pos || w.stalled_since.is_none() {
                                w.stalled_since = Some(now);
                            }
                            return false;
                        }
                    }
                } else if w.state == WsState::CloseAfterDrain {
                    return true;
                } else {
                    return false;
                }
            }
        }
    }
}

fn step_http_read<S>(conn: &mut Conn, app: &App<S>, conn_id: u64, now: Instant) -> bool {
    let body_limit = app.router.body_limit();
    let mut tail = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        enum Action {
            Continue,
            Return(bool),
            Complete(Result<(Request, bool), Error>),
            ToBody(ParsedHead, Vec<u8>, usize),
        }

        let action = match &mut conn.phase {
            Phase::ReadingHead { buf, deadline } => {
                match conn.stream.read(&mut chunk) {
                    Ok(0) => Action::Complete(Err(Error::bad_request("connection closed before the head ended"))),
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        *deadline = now + Duration::from_secs(READ_TIMEOUT_SECS);
                        match pure::find_head_end(buf) {
                            None => {
                                if buf.len() > pure::MAX_HEAD_BYTES {
                                    Action::Complete(Err(Error::new(431, "request head too large")))
                                } else {
                                    Action::Continue
                                }
                            }
                            Some(end) => match http::parse_head(&buf[..end]) {
                                Err(err) => Action::Complete(Err(err)),
                                Ok(head) if !buf[..end].split(|b| *b == 13).next().unwrap_or(&[]).ends_with(b" HTTP/1.1")
                                    && app.router.duplex_path(&head.path) =>
                                    Action::Complete(Err(Error::bad_request("duplex requires HTTP/1.1"))),
                                Ok(head) => match http::body_length(&head, body_limit) {
                                    Err(err) => Action::Complete(Err(err)),
                                    Ok(length) => match http::validate_host_header(&head.headers) {
                                        Err(err) => Action::Complete(Err(err)),
                                        Ok(()) => match http::validate_content_type_header(&head.headers) {
                                            Err(err) => Action::Complete(Err(err)),
                                            Ok(()) => {
                                                let mut body = buf[end..].to_vec();
                                                if body.len() >= length {
                                                    tail = body.split_off(length);
                                                    let head_only = head.method == http::Method::Head;
                                                    let req = Request {
                                                        method: head.method,
                                                        path: head.path,
                                                        query: head.query,
                                                        headers: head.headers,
                                                        body,
                                                        peer: conn.peer,
                                                    };
                                                    Action::Complete(Ok((req, head_only)))
                                                } else {
                                                    Action::ToBody(head, body, length)
                                                }
                                            }
                                        },
                                    },
                                },
                            },
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => Action::Continue,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => Action::Return(false),
                    Err(_) => Action::Complete(Err(Error::new(408, "request timeout"))),
                }
            }
            Phase::ReadingBody { head, body, expected, .. } => {
                let want = *expected - body.len();
                let take = if want < chunk.len() { want } else { chunk.len() };
                match conn.stream.read(&mut chunk[..take]) {
                    Ok(0) => Action::Complete(Err(Error::bad_request("connection closed before the body ended"))),
                    Ok(n) => {
                        body.extend_from_slice(&chunk[..n]);
                        if body.len() >= *expected {
                            let head_only = head.method == http::Method::Head;
                            let req = Request {
                                method: head.method.clone(),
                                path: head.path.clone(),
                                query: head.query.clone(),
                                headers: head.headers.clone(),
                                body: std::mem::take(body),
                                peer: conn.peer,
                            };
                            Action::Complete(Ok((req, head_only)))
                        } else {
                            Action::Continue
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => Action::Continue,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => Action::Return(false),
                    Err(_) => Action::Complete(Err(Error::new(408, "request timeout"))),
                }
            }
            _ => return false,
        };

        match action {
            Action::Continue => continue,
            Action::Return(done) => return done,
            Action::ToBody(head, body, expected) => {
                let continue_out = if expects_continue(&head) {
                    b"HTTP/1.1 100 Continue\r\n\r\n".to_vec()
                } else {
                    Vec::new()
                };
                conn.phase = Phase::ReadingBody {
                    head,
                    body,
                    expected,
                    continue_out,
                    continue_pos: 0,
                    deadline: now + Duration::from_secs(READ_TIMEOUT_SECS),
                };
                continue;
            }
            Action::Complete(req_res) => {
                let tok = begin_request(conn_id);
                let (reply_action, _receipt) = dispatch_reply(app, req_res, tok);
                conn.phase = phase_from_action(reply_action, now, tail);
                return false;
            }
        }
    }
}

fn step_ws_read(conn: &mut Conn, now: Instant) -> bool {
    let w = match &mut conn.phase {
        Phase::Ws(w) => w,
        _ => return false,
    };

    let mut chunk = [0u8; 4096];
    let mut eof = false;
    loop {
        match conn.stream.read(&mut chunk) {
            Ok(0) => {
                eof = true;
                break;
            }
            Ok(n) => {
                w.input.extend_from_slice(&chunk[..n]);
                w.last_heard = now;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(_) => return true,
        }
    }

    if w.state != WsState::Open {
        // In Closing/CloseAfterDrain: once peer closes (EOF) or sends any bytes (close frame),
        // we can finish draining and close.
        if eof && w.pos >= w.out.len() {
            return true;
        }
        if eof {
            w.state = WsState::CloseAfterDrain;
        }
        return false;
    }

    if eof && w.input.is_empty() {
        return true;
    }

    loop {
        let header = match parse_header(&w.input, ws::MAX_CLIENT_MESSAGE as u64, true) {
            Parsed::Incomplete => break,
            Parsed::Refused(code) => {
                w.out.extend_from_slice(&server_frame(OP_CLOSE, &close_payload(code)));
                w.state = WsState::Closing(now);
                return false;
            }
            Parsed::Frame(h) => h,
        };
        let end = header.size + header.len as usize;
        if w.input.len() < end {
            break;
        }
        let payload = unmask(&w.input[header.size..end], header.mask, 0);
        w.input.drain(..end);
        match w.assembler.push(&header, payload) {
            Event::Partial => {}
            Event::Fail(code) => {
                w.out.extend_from_slice(&server_frame(OP_CLOSE, &close_payload(code)));
                w.state = WsState::Closing(now);
                return false;
            }
            Event::Message(_, _) => {
                w.out.extend_from_slice(&server_frame(OP_CLOSE, &close_payload(CLOSE_POLICY)));
                w.state = WsState::Closing(now);
                return false;
            }
            Event::Control(op, data) => {
                if op == OP_PING {
                    w.out.extend_from_slice(&server_frame(OP_PONG, &data));
                } else if op == OP_CLOSE {
                    let reply = match parse_close(&data) {
                        Close::NoCode => CLOSE_NORMAL,
                        Close::Code(_) => CLOSE_NORMAL,
                        Close::Bad(code) => code,
                    };
                    w.out.extend_from_slice(&server_frame(OP_CLOSE, &close_payload(reply)));
                    w.state = WsState::CloseAfterDrain;
                    return false;
                }
            }
        }
    }

    eof
}

/// Runs periodic heartbeats, idle checks, and read/write deadlines across all active connections.
/// Returns `true` if the connection should be closed.
fn tick_conn(conn: &mut Conn, now: Instant) -> bool {
    match &mut conn.phase {
        Phase::Duplex(_) => false, // drive_conn checks absolute deadlines even on timer ticks
        Phase::ReadingHead { deadline, .. }
        | Phase::ReadingBody { deadline, .. }
        | Phase::DuplexDrain { deadline, .. }
        | Phase::WritingClose { deadline, .. } => now >= *deadline,
        Phase::Sse(s) => {
            if let Some(stalled) = s.stalled_since {
                if now.duration_since(stalled) >= s.write_timeout {
                    return true;
                }
            }
            if !s.close_after_drain && s.pos >= s.out.len() && now.duration_since(s.last_sent) >= s.heartbeat {
                if let Some(sub) = &s.events.subscription {
                    if let Some(delivery) = sub.poll_or_idle(true) {
                        s.out.extend_from_slice(&sse::delivery_bytes(&delivery));
                        s.last_sent = now;
                    }
                }
            }
            false
        }
        Phase::Ws(w) => {
            if let Some(stalled) = w.stalled_since {
                if now.duration_since(stalled) >= w.write_timeout {
                    return true;
                }
            }
            match w.state {
                WsState::Closing(since) => {
                    if now.duration_since(since) >= Duration::from_millis(WS_CLOSE_TIMEOUT_MS) {
                        return true;
                    }
                }
                WsState::CloseAfterDrain => {
                    if w.pos >= w.out.len() {
                        return true;
                    }
                }
                WsState::Open => {
                    if now.duration_since(w.last_heard) >= w.idle {
                        w.out.extend_from_slice(&server_frame(OP_CLOSE, &close_payload(CLOSE_GOING_AWAY)));
                        w.state = WsState::Closing(now);
                        return false;
                    }
                    if w.pos >= w.out.len() && now.duration_since(w.last_sent) >= w.heartbeat {
                        if let Some(sub) = &w.events.subscription {
                            if let Some(delivery) = sub.poll_or_idle(true) {
                                let text = ws::delivery_text(&delivery);
                                w.out.extend_from_slice(&server_frame(OP_TEXT, &text));
                                if let Delivery::Idle(_) = delivery {
                                    w.out.extend_from_slice(&server_frame(OP_PING, b""));
                                }
                                w.last_sent = now;
                            }
                        }
                    }
                }
            }
            false
        }
    }
}

fn update_interest(epfd: u32, conn_id: u64, conn: &mut Conn) {
    let wanted = conn.wanted_interest();
    if wanted != conn.interest {
        let ev = encode_event(wanted, conn_id);
        let _ = linux::epoll_ctl_mod(epfd, EPOLL_CTL_MOD, conn.fd, Some(&ev));
        conn.interest = wanted;
    }
}

fn close_conn(epfd: u32, conns: &mut HashMap<u64, Conn>, conn_id: u64) {
    if let Some(conn) = conns.remove(&conn_id) {
        let _ = linux::epoll_ctl_del(epfd, EPOLL_CTL_DEL, conn.fd);
        drop(conn);
    }
}

fn drain_wake_fd(fd: u32) {
    let mut buf = [0u8; 8];
    loop {
        let r = linux::read(fd, &mut buf);
        if r <= 0 {
            break;
        }
    }
}

/// Runs the non-blocking `epoll` reactor until an unrecoverable OS error occurs.
pub(crate) fn run<S>(listener: TcpListener, router: Router<S>, state: S) -> std::io::Result<()> {
    let app = App { router, state: std::sync::RwLock::new(state) };
    run_with_app(&listener, &app)
}

/// Runs the `epoll` reactor against a borrowed `TcpListener` and `App<S>`.
/// Shared by `serve` and `serve_supervised`.
pub(crate) fn run_with_app<S>(listener: &TcpListener, app: &App<S>) -> std::io::Result<()> {
    run_until(listener, app, &std::sync::atomic::AtomicBool::new(false))
}

/// Opt-in shutdown stops accepting, then bounds the drain of outstanding
/// writes and duplex close frames. No more request or message dispatch.
pub fn serve_until<S: Send + Sync + 'static>(
    listener: TcpListener, router: Router<S>, state: S, stop: &std::sync::atomic::AtomicBool,
) -> std::io::Result<()> {
    let app = App { router, state: std::sync::RwLock::new(state) };
    run_until(&listener, &app, stop)
}

fn run_until<S>(listener: &TcpListener, app: &App<S>, stop: &std::sync::atomic::AtomicBool) -> std::io::Result<()> {
    let mut deadline = None;
    let epfd_raw = sys_ok(linux::epoll_create1(EPOLL_CLOEXEC))?;
    let epfd = unsafe { OwnedFd::from_raw_fd(epfd_raw as RawFd) };
    let wake_raw = sys_ok(linux::eventfd2(0, EFD_NONBLOCK | EFD_CLOEXEC))?;
    let wake = std::sync::Arc::new(unsafe { OwnedFd::from_raw_fd(wake_raw as RawFd) });

    app.router.hub().set_wake_fd(wake.as_raw_fd());
    let _wake_guard = WakeGuard { hub: app.router.hub().clone() };

    listener.set_nonblocking(true)?;
    let listener_fd = listener.as_raw_fd() as u32;
    let wake_fd = wake.as_raw_fd() as u32;
    let ep_u32 = epfd.as_raw_fd() as u32;

    let listener_ev = encode_event(EPOLLIN, TAG_LISTENER);
    sys_ok(linux::epoll_ctl_add(ep_u32, EPOLL_CTL_ADD, listener_fd, Some(&listener_ev)))?;
    let wake_ev = encode_event(EPOLLIN, TAG_WAKE);
    sys_ok(linux::epoll_ctl_add(ep_u32, EPOLL_CTL_ADD, wake_fd, Some(&wake_ev)))?;

    let mut conns: HashMap<u64, Conn> = HashMap::new();
    let mut next_id: u64 = FIRST_CONN_ID;
    let mut events_buf = [0u8; MAX_EVENTS * 12];
    let mut last_tick = Instant::now();
    let tick_interval = Duration::from_millis(TICK_MS as u64);

    loop {
        let ready = linux::epoll_wait(ep_u32, &mut events_buf, MAX_EVENTS as u32, TICK_MS);
        if ready < 0 {
            let err = (-ready) as i32;
            if err == EINTR {
                continue;
            }
            return Err(std::io::Error::from_raw_os_error(err));
        }

        let now = Instant::now();
        if deadline.is_none() && stop.load(std::sync::atomic::Ordering::Acquire) {
            deadline = Some(now + Duration::from_millis(WS_CLOSE_TIMEOUT_MS));
            sys_ok(linux::epoll_ctl_del(ep_u32, EPOLL_CTL_DEL, listener_fd))?;
            let mut discard = Vec::new();
            for (&id, conn) in conns.iter_mut() {
                match &mut conn.phase {
                    Phase::Duplex(peer) => {
                        peer.shutdown(now);
                        update_interest(ep_u32, id, conn);
                    }
                    Phase::DuplexDrain { .. } | Phase::WritingClose { .. } => {}
                    _ => discard.push(id),
                }
            }
            for id in discard { close_conn(ep_u32, &mut conns, id); }
        }
        if let Some(end) = deadline {
            if now >= end || conns.is_empty() { return Ok(()); }
        }
        let count = ready as usize;
        let mut woken = false;

        let mut i = 0;
        while i < count {
            let (ev_bits, tag) = decode_event(&events_buf, i);
            i += 1;

            if tag == TAG_LISTENER {
                if deadline.is_some() { continue; }
                while !stop.load(std::sync::atomic::Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, peer_addr)) => {
                            if stream.set_nonblocking(true).is_err() {
                                continue;
                            }
                            let _ = stream.set_nodelay(true);
                            let fd = stream.as_raw_fd() as u32;
                            let id = next_id;
                            next_id += 1;
                            let ev = encode_event(EPOLLIN, id);
                            if linux::epoll_ctl_add(ep_u32, EPOLL_CTL_ADD, fd, Some(&ev)) < 0 {
                                continue;
                            }
                            conns.insert(
                                id,
                                Conn {
                                    wake: wake.clone(),
                                    stream,
                                    peer: Some(peer_addr.ip()),
                                    fd,
                                    interest: EPOLLIN,
                                    phase: Phase::ReadingHead {
                                        buf: Vec::new(),
                                        deadline: now + Duration::from_secs(READ_TIMEOUT_SECS),
                                    },
                                },
                            );
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) => {
                            eprintln!("accept failed: {}", e);
                            break;
                        }
                    }
                }
            } else if tag == TAG_WAKE {
                drain_wake_fd(wake_fd);
                woken = true;
            } else {
                let close = match conns.get_mut(&tag) {
                    Some(conn) => {
                        let c = drive_conn(conn, ev_bits, app, tag, now);
                        if !c {
                            update_interest(ep_u32, tag, conn);
                        }
                        c
                    }
                    None => false,
                };
                if close {
                    close_conn(ep_u32, &mut conns, tag);
                }
            }
        }

        if woken {
            let mut to_close: Vec<u64> = Vec::new();
            for (&id, conn) in conns.iter_mut() {
                let is_stream = matches!(&conn.phase, Phase::Sse(_) | Phase::Ws(_));
                if is_stream || matches!(&conn.phase, Phase::Duplex(peer) if peer.busy() || peer.notified()) {
                    if drive_conn(conn, 0, app, id, now) {
                        to_close.push(id);
                    } else {
                        update_interest(ep_u32, id, conn);
                    }
                }
            }
            for id in to_close {
                close_conn(ep_u32, &mut conns, id);
            }
        }

        if now.duration_since(last_tick) >= tick_interval {
            last_tick = now;
            let mut to_close: Vec<u64> = Vec::new();
            for (&id, conn) in conns.iter_mut() {
                if tick_conn(conn, now) {
                    to_close.push(id);
                } else if drive_conn(conn, 0, app, id, now) {
                    to_close.push(id);
                } else {
                    update_interest(ep_u32, id, conn);
                }
            }
            for id in to_close {
                close_conn(ep_u32, &mut conns, id);
            }
        }
    }
}

/// Self-check helper exercising `step_http_read` directly with duplicate `Content-Type`
/// headers, `Expect: 100-continue`, and `Content-Length: 10`: verifies immediate 400 close
/// (`Phase::WritingClose`) without transitioning to `Phase::ReadingBody` or reading the body.
pub(crate) fn self_check_dup_content_type() -> bool {
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(_) => return false,
    };
    let addr = match listener.local_addr() {
        Ok(a) => a,
        Err(_) => return false,
    };
    let mut client = match TcpStream::connect(addr) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let (server_stream, peer) = match listener.accept() {
        Ok(pair) => pair,
        Err(_) => return false,
    };
    if server_stream.set_nonblocking(true).is_err() {
        return false;
    }
    let head = b"POST /x HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\nExpect: 100-continue\r\nContent-Length: 10\r\n\r\n";
    if client.write_all(head).is_err() {
        return false;
    }
    let wake_raw = match sys_ok(linux::eventfd2(0, EFD_NONBLOCK | EFD_CLOEXEC)) {
        Ok(fd) => fd,
        Err(_) => return false,
    };
    let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(wake_raw as RawFd) });
    let fd = server_stream.as_raw_fd() as u32;
    let now = Instant::now();
    let mut conn = Conn {
        wake,
        stream: server_stream,
        peer: Some(peer.ip()),
        fd,
        interest: EPOLLIN,
        phase: Phase::ReadingHead {
            buf: Vec::new(),
            deadline: now + Duration::from_secs(READ_TIMEOUT_SECS),
        },
    };
    let router = match Router::<()>::public().build() {
        Ok(r) => r,
        Err(_) => return false,
    };
    let app = App { router, state: std::sync::RwLock::new(()) };
    let closed = step_http_read(&mut conn, &app, 1, now);
    if closed {
        return false;
    }
    match &conn.phase {
        Phase::WritingClose { out, .. } => {
            let text = String::from_utf8_lossy(out);
            text.starts_with("HTTP/1.1 400 ")
                && text.contains("duplicate Content-Type")
                && !text.contains("100 Continue")
        }
        _ => false,
    }
}
