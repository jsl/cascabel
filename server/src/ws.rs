//! The event stream over WebSockets (RFC 6455): the socket shell around `cascabel_ws`.
//!
//! The router decides everything about the request (origin, version, key, channels,
//! hashes, `allow`, the subscriber cap) and returns a `Response` whose `stream` carries
//! `websocket: Some(..)`; `server::handle_connection` then hands the connection to `run`.
//! This module only moves bytes: every byte the client sent is judged by the plain-Rattle
//! crate `cascabel_ws` (`parse_header`, `unmask`, `Assembler`, `parse_close`).
//!
//! Server → client: one text message per delivery, holding exactly the text of the SSE
//! frame without its blank line (`id: E.S\nevent: c-NAME\ndata: {…}`; `resync`, `hb`,
//! `stale`, `denied` the same way), so both transports carry the same payloads and ids.
//! A ping goes out with every heartbeat (`heartbeat_ms` without a delivery), and also when
//! the client has not been heard for `heartbeat_ms`, however busy the stream is. A client
//! that sends nothing at all (not even a pong) for `ws_idle_ms` is closed with 1001.
//!
//! Client → server: only control frames. Procedure calls stay on HTTP POST, and the
//! resume cursor travels in the upgrade request's `since` query parameter, because the
//! subscription is made in the handshake, under the state read lock, together with the
//! hash and `allow` checks. A complete data message from the client is closed with 1008;
//! a broken frame with the code `cascabel_ws` gives (1002, 1007, 1009).
//!
//! Cost: still one OS thread per subscriber, as for SSE (DESIGN-SERVER-CALLS.md §6.5). The
//! thread waits on the subscription for at most `POLL_MS`, then reads whatever the client
//! sent without blocking long; a reactor would replace exactly this loop.

use std::io::ErrorKind;
use crate::server::Transport;
use std::time::{Duration, Instant};

use cascabel_ws::{
    close_payload, parse_close, parse_header, server_frame, unmask, Assembler, Close, Event, Parsed, CLOSE_GOING_AWAY,
    CLOSE_NORMAL, CLOSE_POLICY, CLOSE_PROTOCOL, OP_CLOSE, OP_PING, OP_PONG, OP_TEXT,
};

use crate::http::Response;
use crate::push::Delivery;

/// What the router decided about an upgrade request.
#[derive(Clone, Debug, PartialEq)]
pub enum Upgrade {
    /// Switch protocols with this `Sec-WebSocket-Accept` value (28 base64 bytes, from
    /// `cascabel_ws::accept_key`, so it cannot break the head).
    Accept(Vec<u8>),
    /// Another `Sec-WebSocket-Version` than 13: answer 426 naming 13.
    VersionRefused,
}

/// The most bytes one client frame may carry. Clients send only control frames
/// (≤ 125 bytes), so this bounds what a misbehaving client can make us buffer.
pub const MAX_CLIENT_MESSAGE: usize = 4096;
/// Hard ceiling for opt-in `ws_client_frame_limits` on `/_cascabel/events`.
pub const MAX_EVENT_CLIENT_FRAME_CEIL: usize = 65536;
/// How long the loop waits on the subscription before it looks at the socket.
pub const POLL_MS: u64 = 200;

/// Resolves an event-stream inbound client frame limit (`0` → `MAX_CLIENT_MESSAGE`,
/// capped at `MAX_EVENT_CLIENT_FRAME_CEIL`).
pub fn clamp_event_client_frame(bytes: usize) -> usize {
    if bytes == 0 {
        MAX_CLIENT_MESSAGE
    } else if bytes > MAX_EVENT_CLIENT_FRAME_CEIL {
        MAX_EVENT_CLIENT_FRAME_CEIL
    } else {
        bytes
    }
}

/// The head written for `Upgrade::VersionRefused`.
pub const VERSION_REFUSED: &[u8] =
    b"HTTP/1.1 426 Upgrade Required\r\nSec-WebSocket-Version: 13\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// The `101 Switching Protocols` head for an accept value.
pub fn switching_head(accept: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ");
    out.extend_from_slice(accept);
    out.extend_from_slice(b"\r\n\r\n");
    out
}

/// Whether a request asks to switch to WebSocket: `Upgrade: websocket` and a
/// `Connection` header that lists `upgrade`.
pub fn wants_upgrade(upgrade: Option<&str>, connection: Option<&str>) -> bool {
    let upgrade_ok = match upgrade {
        Some(value) => value.split(',').any(|t| t.trim().eq_ignore_ascii_case("websocket")),
        None => false,
    };
    let connection_ok = match connection {
        Some(value) => value.split(',').any(|t| t.trim().eq_ignore_ascii_case("upgrade")),
        None => false,
    };
    upgrade_ok && connection_ok
}

/// The text message for one delivery: the SSE frame without its final blank line.
pub fn delivery_text(delivery: &Delivery) -> Vec<u8> {
    let mut bytes = crate::sse::delivery_bytes(delivery);
    while bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    bytes
}

/// The text of an in-band refusal: the SSE refusal without `retry:` and the blank line.
pub fn refusal_text(event: &str) -> Vec<u8> {
    let mut out = b"event: ".to_vec();
    out.extend_from_slice(event.as_bytes());
    out.extend_from_slice(b"\ndata: 1");
    out
}

/// Why the loop stopped (for the log and the tests).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ending {
    /// A write failed or timed out, or the peer went away: no close frame was sent.
    Gone,
    /// We sent a close frame with this code.
    Closed(u16),
}

struct Conn<'a, T: Transport> {
    stream: &'a mut T,
    input: Vec<u8>,
    assembler: Assembler,
    max_client_frame: usize,
    last_heard: Instant,
}

impl<'a, T: Transport> Conn<'a, T> {
    fn send(&mut self, opcode: u8, payload: &[u8]) -> bool {
        if opcode >= 16 {
            return false;
        }
        let frame = server_frame(opcode, payload);
        self.stream.write_all(&frame).is_ok() && self.stream.flush().is_ok()
    }

    /// Sends a close frame with `code`, then waits briefly for the client's close so the
    /// client, not us, ends up in TIME_WAIT (RFC 6455 §7.1.1).
    fn close(&mut self, code: u16) -> Ending {
        let _ = self.send(OP_CLOSE, &close_payload(code));
        let _ = self.stream.set_read_timeout(Some(Duration::from_millis(1000)));
        let mut chunk = [0u8; 512];
        let mut waited = 0;
        while waited < 4 {
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(_) => waited += 1,
                Err(_) => break,
            }
        }
        Ending::Closed(code)
    }

    /// Reads what the client has sent (waiting at most a millisecond) and acts on every
    /// whole frame. `Some(ending)` when the connection is over.
    fn pump(&mut self) -> Option<Ending> {
        let input_cap = self.max_client_frame.saturating_add(14);
        if self.input.len() < input_cap {
            let mut chunk = [0u8; 4096];
            let room = input_cap - self.input.len();
            let take = if room < chunk.len() { room } else { chunk.len() };
            match self.stream.read(&mut chunk[..take]) {
                Ok(0) => return Some(Ending::Gone),
                Ok(n) => {
                    self.input.extend_from_slice(&chunk[..n]);
                    self.last_heard = Instant::now();
                }
                Err(e) => {
                    if e.kind() != ErrorKind::WouldBlock && e.kind() != ErrorKind::TimedOut {
                        return Some(Ending::Gone);
                    }
                }
            }
        }
        loop {
            let header = match parse_header(&self.input, self.max_client_frame as u64, true) {
                Parsed::Incomplete => {
                    if self.input.len() >= input_cap {
                        return Some(self.close(CLOSE_PROTOCOL));
                    }
                    return None;
                }
                Parsed::Refused(code) => {
                    self.input.clear();
                    return Some(self.close(code));
                }
                Parsed::Frame(h) => h,
            };
            // parse_header bounds len by max_client_frame, so this cannot overflow.
            let end = header.size + header.len as usize;
            if self.input.len() < end {
                return None;
            }
            let payload = unmask(&self.input[header.size..end], header.mask, 0);
            self.input.drain(..end);
            match self.assembler.push(&header, payload) {
                Event::Partial => {}
                Event::Fail(code) => {
                    self.input.clear();
                    return Some(self.close(code));
                }
                Event::Message(_, _) => {
                    self.input.clear();
                    return Some(self.close(CLOSE_POLICY));
                }
                Event::Control(op, data) => {
                    if op == OP_PING {
                        if !self.send(OP_PONG, &data) {
                            return Some(Ending::Gone);
                        }
                    } else if op == OP_CLOSE {
                        let reply = match parse_close(&data) {
                            Close::NoCode => CLOSE_NORMAL,
                            Close::Code(_) => CLOSE_NORMAL,
                            Close::Bad(code) => code,
                        };
                        let _ = self.send(OP_CLOSE, &close_payload(reply));
                        return Some(Ending::Closed(reply));
                    }
                    // A pong only counts as having heard from the client.
                }
            }
        }
    }
}

/// Runs a WebSocket event stream on `stream` until it ends. Writes the head the router
/// chose (101 or 426), the in-band refusal if there is one, then deliveries, pings and
/// whatever the client's frames call for.
pub fn run<T: Transport>(stream: &mut T, response: &Response) -> Ending {
    let events = match &response.stream {
        Some(events) => events,
        None => return Ending::Gone,
    };
    let accept = match &events.websocket {
        Some(Upgrade::Accept(accept)) => accept.clone(),
        Some(Upgrade::VersionRefused) => {
            let _ = stream.write_all(VERSION_REFUSED);
            let _ = stream.flush();
            return Ending::Gone;
        }
        None => return Ending::Gone,
    };
    let timeout = if events.write_timeout_ms == 0 { 1 } else { events.write_timeout_ms };
    if stream.set_write_timeout(Some(Duration::from_millis(timeout))).is_err() {
        return Ending::Gone;
    }
    if stream.write_all(&switching_head(&accept)).is_err() || stream.flush().is_err() {
        return Ending::Gone;
    }
    let max_client_frame = clamp_event_client_frame(events.max_client_frame);
    let mut conn = Conn {
        stream,
        input: Vec::new(),
        assembler: Assembler::new(max_client_frame),
        max_client_frame,
        last_heard: Instant::now(),
    };
    if events.preamble.len() > 0 && !conn.send(OP_TEXT, &events.preamble) {
        return Ending::Gone;
    }
    let subscription = match &events.subscription {
        Some(subscription) => subscription,
        None => return conn.close(CLOSE_POLICY),
    };
    if conn.stream.set_read_timeout(Some(Duration::from_millis(1))).is_err() {
        return Ending::Gone;
    }
    let heartbeat = Duration::from_millis(if events.heartbeat_ms == 0 { 15000 } else { events.heartbeat_ms });
    let idle = Duration::from_millis(if events.ws_idle_ms == 0 { 45000 } else { events.ws_idle_ms });
    let mut last_sent = Instant::now();
    let mut last_asked = last_sent;
    loop {
        // Ended by the hub and everything written: close normally.
        if subscription.is_finished() {
            return conn.close(CLOSE_NORMAL);
        }
        let wait = if heartbeat.as_millis() < POLL_MS as u128 { heartbeat.as_millis() as u64 } else { POLL_MS };
        let delivery = subscription.next(wait);
        // One clock reading for both tests below, so a heartbeat cannot pass between them
        // and ping a silent client twice.
        let now = Instant::now();
        let due = match delivery {
            Delivery::Idle(_) => {
                subscription.is_ended() || now.saturating_duration_since(last_sent) >= heartbeat
            }
            _ => true,
        };
        if due {
            let text = delivery_text(&delivery);
            if !conn.send(OP_TEXT, &text) {
                return Ending::Gone;
            }
            if let Delivery::Idle(_) = delivery {
                if !subscription.is_ended() && !conn.send(OP_PING, b"") {
                    return Ending::Gone;
                }
            }
            last_sent = Instant::now();
            if let Delivery::Idle(_) = delivery {
                last_asked = last_sent;
            }
        }
        // A busy stream has no heartbeats: ask a client not heard for one anyway.
        if !subscription.is_ended()
            && now.saturating_duration_since(conn.last_heard.max(last_asked)) >= heartbeat
        {
            if !conn.send(OP_PING, b"") {
                return Ending::Gone;
            }
            last_asked = Instant::now();
        }
        if let Some(ending) = conn.pump() {
            return ending;
        }
        if conn.last_heard.elapsed() >= idle {
            return conn.close(CLOSE_GOING_AWAY);
        }
    }
}
