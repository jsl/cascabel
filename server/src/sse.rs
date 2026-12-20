//! The event stream's transport (DESIGN-SERVER-CALLS.md §5.3, §6.4): server-sent events
//! over the connection's own thread. `Router::handle` never touches a socket; it returns
//! a `Response` whose `stream` holds an `EventStream`, and `server::handle_connection`
//! hands that to `run`. This is the only place that blocks on a subscription, and the
//! only code a reactor would replace (§6.5).

use crate::server::Transport;
use std::io::ErrorKind;
use std::time::{Duration, Instant};

use crate::http::Response;
use crate::push::{Cursor, Delivery, Subscription};

/// Maximum wait on a subscription before checking the socket for peer EOF or
/// server-initiated shutdown (`Shutdown::Both`), matching `ws::POLL_MS`.
pub const POLL_MS: u64 = 200;

/// A streaming body. `subscription: None` is an in-band refusal: write the preamble and
/// close.
pub struct EventStream {
    pub preamble: Vec<u8>,
    pub subscription: Option<Subscription>,
    pub heartbeat_ms: u64,
    pub write_timeout_ms: u64,
    /// `Some`: the same stream over a WebSocket (`ws::run`); `preamble` is then the text
    /// of an in-band refusal, or empty.
    pub websocket: Option<crate::ws::Upgrade>,
    /// WebSocket only: close a client that has sent nothing for this long.
    pub ws_idle_ms: u64,
    /// WebSocket event streams only: maximum inbound client frame payload bytes
    /// (clamped by `ws::clamp_event_client_frame`; `0` uses `ws::MAX_CLIENT_MESSAGE`).
    pub max_client_frame: usize,
}

/// The first bytes of every stream: `retry: 2000\n\n`.
pub const RETRY: &[u8] = b"retry: 2000\n\n";

/// One frame of §5.3: `id: E.S\nevent: NAME\ndata: DATA\n\n`. `data` must hold no line
/// break (`record_json` output has none).
pub fn frame(cursor: Cursor, event: &str, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"id: ");
    out.extend_from_slice(cursor.text().as_bytes());
    out.extend_from_slice(b"\nevent: ");
    out.extend_from_slice(event.as_bytes());
    out.extend_from_slice(b"\ndata: ");
    out.extend_from_slice(data);
    out.extend_from_slice(b"\n\n");
    out
}

/// An in-band refusal (`stale`, `denied`): no id, so it does not move the cursor.
pub fn refusal(event: &str) -> Vec<u8> {
    let mut out = RETRY.to_vec();
    out.extend_from_slice(b"event: ");
    out.extend_from_slice(event.as_bytes());
    out.extend_from_slice(b"\ndata: 1\n\n");
    out
}

/// The bytes a delivery becomes on the wire.
pub fn delivery_bytes(delivery: &Delivery) -> Vec<u8> {
    match delivery {
        Delivery::Frame(bytes) => bytes.as_slice().to_vec(),
        Delivery::Resync(cursor) => frame(*cursor, "resync", b"1"),
        Delivery::Idle(cursor) => frame(*cursor, "hb", b"1"),
    }
}

/// Head, preamble, then deliveries until the first write error. The write timeout is set
/// before the first write, so a client that stops reading costs at most
/// `write_timeout_ms` per frame before the connection is closed.
pub fn run<T: Transport>(stream: &mut T, response: &Response) {
    let events = match &response.stream {
        Some(events) => events,
        None => return,
    };
    let timeout = if events.write_timeout_ms == 0 { 1 } else { events.write_timeout_ms };
    if stream.set_write_timeout(Some(Duration::from_millis(timeout))).is_err() {
        return;
    }
    let mut first = response.stream_head();
    if !response.stream_allows_body() {
        let _ = stream.write_all(&first);
        let _ = stream.flush();
        return;
    }
    first.extend_from_slice(&events.preamble);
    if stream.write_all(&first).is_err() || stream.flush().is_err() {
        return;
    }
    let subscription = match &events.subscription {
        Some(subscription) => subscription,
        None => return,
    };
    let heartbeat = if events.heartbeat_ms == 0 { 15000 } else { events.heartbeat_ms };
    let heartbeat_dur = Duration::from_millis(heartbeat);
    let poll_enabled = stream.set_read_timeout(Some(Duration::from_millis(1))).is_ok();
    let mut last_sent = Instant::now();
    let mut peer_eof = false;
    let mut probe_buf = [0u8; 64];
    loop {
        // Ended by the hub and everything written: end the response.
        if subscription.is_finished() {
            return;
        }
        let elapsed = last_sent.elapsed();
        let wait = if elapsed >= heartbeat_dur {
            0
        } else {
            let rem_ms = heartbeat_dur.saturating_sub(elapsed).as_millis() as u64;
            if rem_ms < POLL_MS {
                if rem_ms == 0 { 1 } else { rem_ms }
            } else {
                POLL_MS
            }
        };
        let delivery = subscription.next(wait);
        let due = match delivery {
            Delivery::Idle(_) => subscription.is_ended() || last_sent.elapsed() >= heartbeat_dur,
            _ => true,
        };
        if due {
            let bytes = delivery_bytes(&delivery);
            if stream.write_all(&bytes).is_err() || stream.flush().is_err() {
                return;
            }
            last_sent = Instant::now();
            continue;
        }
        if poll_enabled {
            match stream.read(&mut probe_buf) {
                Ok(0) => {
                    // Either peer write half-close (SHUT_WR) or server drain (Shutdown::Both).
                    // Probe once with a WHATWG SSE comment: a half-closed reader ACKs it and
                    // continues receiving events, while Shutdown::Both fails with BrokenPipe.
                    // Residual: if the peer previously sent SHUT_WR (or TLS close_notify),
                    // peer_eof is already true, so a later Shutdown::Both is noticed on the
                    // next event or heartbeat_ms (generic Transport has no raw fd for poll()).
                    if !peer_eof {
                        peer_eof = true;
                        if stream.write_all(b":\n\n").is_err() || stream.flush().is_err() {
                            return;
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    if e.kind() != ErrorKind::WouldBlock
                        && e.kind() != ErrorKind::TimedOut
                        && e.kind() != ErrorKind::Interrupted
                    {
                        return;
                    }
                }
            }
        }
    }
}
