//! WebSocket liveness on real sockets and the real clock, for the three WebSocket loops: the
//! reactor's duplex sessions, the reactor's event streams and the blocking `ws::run`. The
//! checks on the default limits, without sleeping, are `duplex::self_check_liveness` and
//! `reactor::self_check_ws_liveness`; here the limits are short (heartbeat 300 ms, idle limit
//! 1500 ms) and all the clients run at once, about four seconds in all.
//!
//! The server sends each client a message every 30 ms, so it is never quiet for a heartbeat.
//! A client that answers every ping must still be connected at the end; one that answers
//! nothing must have been asked, and closed with 1001 at the idle limit. One more client of
//! `ws::run` listens to a quiet channel: it must get one ping with each `hb` text, as before.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cascabel_ws::{OP_CLOSE, OP_PING};

use crate::duplex::{Notify, Refusal, Reply, Session};
use crate::http::Response;
use crate::push::{default_push_config, Channel, Cursor, Hub, PushConfig};
use crate::sse::EventStream;
use crate::ws::{self, Upgrade};
use crate::{Cx, Error, ProcError, Router};

const HEARTBEAT_MS: u64 = 300;
const IDLE_MS: u64 = 1500;
const RUN_MS: u64 = 4000;

type Targets = Arc<Mutex<Vec<Notify>>>;

fn channel() -> Channel<String> {
    Channel::new("busy", crate::codec::text("msg", 64))
}

fn allow(_cx: &Cx, _state: &Targets) -> Result<(), ProcError> {
    Ok(())
}

fn open(_cx: &Cx, state: &Targets) -> Result<Session, Error> {
    let targets = state.clone();
    Ok(Session::notified(
        |v| Ok(v),
        move |_, notify| {
            targets.lock().map_err(|_| Refusal::Policy)?.push(notify);
            Ok(((), b"true".to_vec()))
        },
        |v| Ok(v),
        |_, _| Ok(Reply::Send(b"null".to_vec())),
        |_, bytes| Ok(Reply::Send(bytes)),
    ))
}

fn config() -> PushConfig {
    let mut cfg = default_push_config();
    cfg.heartbeat_ms = HEARTBEAT_MS;
    cfg.ws_idle_ms = IDLE_MS;
    cfg
}

struct Seen {
    messages: usize,
    pings: usize,
    /// Milliseconds after the upgrade, and the close code (0: end of stream without one).
    ended: Option<(u64, u16)>,
}

/// Reads the 101 head, then frames for `RUN_MS`.
fn watch(mut s: TcpStream, answers: bool) -> std::io::Result<Seen> {
    s.set_read_timeout(Some(Duration::from_millis(20)))?;
    let start = Instant::now();
    let mut wire: Vec<u8> = Vec::new();
    let mut open = false;
    let mut seen = Seen { messages: 0, pings: 0, ended: None };
    while start.elapsed() < Duration::from_millis(RUN_MS) {
        let mut chunk = [0u8; 4096];
        match s.read(&mut chunk) {
            Ok(0) => {
                seen.ended = Some((start.elapsed().as_millis() as u64, 0));
                return Ok(seen);
            }
            Ok(n) => wire.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
        if !open {
            let Some(end) = wire.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            assert!(wire.starts_with(b"HTTP/1.1 101 "), "not upgraded");
            wire.drain(..end + 4);
            open = true;
        }
        // Server frames here are unmasked and shorter than 126 bytes.
        while wire.len() >= 2 && wire.len() >= 2 + wire[1] as usize {
            let frame: Vec<u8> = wire.drain(..2 + wire[1] as usize).collect();
            match frame[0] & 15 {
                OP_PING => {
                    seen.pings += 1;
                    if answers {
                        s.write_all(&[0x8a, 0x80, 1, 2, 3, 4])?;
                    }
                }
                OP_CLOSE => {
                    let code = u16::from_be_bytes([frame[2], frame[3]]);
                    seen.ended = Some((start.elapsed().as_millis() as u64, code));
                    return Ok(seen);
                }
                _ => seen.messages += 1,
            }
        }
    }
    Ok(seen)
}

fn upgrade(port: u16, path: &str) -> std::io::Result<TcpStream> {
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    let head = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        path, port, port
    );
    s.write_all(head.as_bytes())?;
    Ok(s)
}

/// `ws::run` on its own thread, on a subscription to `channels` of `hub`.
fn blocking(hub: &Arc<Hub>, channels: &[usize]) -> std::io::Result<TcpStream> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (mut server, _) = listener.accept()?;
    server.set_nodelay(true)?;
    let sub = hub.subscribe(channels, Some(hub.cursor())).expect("subscribe");
    std::thread::spawn(move || {
        let mut response = Response::new(101);
        response.stream = Some(Arc::new(EventStream {
            preamble: Vec::new(),
            subscription: Some(sub),
            heartbeat_ms: HEARTBEAT_MS,
            write_timeout_ms: 1000,
            websocket: Some(Upgrade::Accept(b"live".to_vec())),
            ws_idle_ms: IDLE_MS,
            max_client_frame: 128,
        }));
        let _ = ws::run(&mut server, &response);
    });
    Ok(client)
}

/// Failures only.
pub fn self_check() -> Vec<String> {
    let router = Router::<Targets>::public()
        .push_config(config())
        .public_channel(&channel(), allow)
        .duplex("/duplex", open)
        .build()
        .expect("router");
    let hub = router.hub().clone();
    let targets: Targets = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let stop = Arc::new(AtomicBool::new(false));

    let (state, stop_server) = (targets.clone(), stop.clone());
    let server = std::thread::spawn(move || {
        crate::reactor::serve_until(listener, router, state, &stop_server).expect("reactor")
    });
    let (hub_out, stop_out) = (hub.clone(), stop.clone());
    let publisher = std::thread::spawn(move || {
        while !stop_out.load(Ordering::Acquire) {
            hub_out.publish_all(vec![(0, b"{\"msg\":\"x\"}".to_vec(), b"00".to_vec())]);
            for target in targets.lock().expect("targets").iter() {
                let _ = target.send(b"[1]");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    });

    let since = Cursor { epoch: hub.epoch(), seq: 0 }.text();
    let events = format!(
        "/_cascabel/events?ch={}&since={}",
        String::from_utf8_lossy(&channel().sig().key()),
        since
    );
    let mut watchers = Vec::new();
    for transport in ["reactor duplex", "reactor event stream", "blocking event stream"] {
        for answers in [true, false] {
            let client = match transport {
                "reactor duplex" => upgrade(port, "/duplex").map(|mut s| {
                    s.write_all(&[0x81, 0x84, 0, 0, 0, 0, b't', b'r', b'u', b'e']).expect("first message");
                    s
                }),
                "reactor event stream" => upgrade(port, &events),
                _ => blocking(&hub, &[0]),
            }
            .expect("client");
            watchers.push((transport, answers, std::thread::spawn(move || watch(client, answers))));
        }
    }
    let quiet_client = blocking(&hub, &[]).expect("client");
    let quiet = std::thread::spawn(move || watch(quiet_client, true));

    let mut failures = Vec::new();
    for (transport, answers, watcher) in watchers {
        let name = format!("{}, client {}", transport, if answers { "answers pings" } else { "silent" });
        let seen = match watcher.join() {
            Ok(Ok(seen)) => seen,
            _ => {
                failures.push(format!("live liveness: {}: client failed", name));
                continue;
            }
        };
        let what = format!("{}: {} messages, {} pings, ended {:?} (ms, code)", name, seen.messages, seen.pings, seen.ended);
        if std::env::var("CASCABEL_LIVENESS_TRACE").is_ok() {
            println!("live liveness: {}", what);
        }
        if answers {
            if seen.ended.is_some() {
                failures.push(format!("live liveness: live client closed; {}", what));
            }
        } else {
            // Late by at most a second, for a loaded host.
            if !matches!(seen.ended, Some((at, 1001)) if (IDLE_MS - 100..IDLE_MS + 1000).contains(&at)) {
                failures.push(format!("live liveness: silent client not closed 1001 at the idle limit; {}", what));
            }
            if seen.pings == 0 {
                failures.push(format!("live liveness: silent client never pinged; {}", what));
            }
        }
    }
    match quiet.join() {
        Ok(Ok(seen)) => {
            let what = format!("{} messages, {} pings, ended {:?} (ms, code)", seen.messages, seen.pings, seen.ended);
            if std::env::var("CASCABEL_LIVENESS_TRACE").is_ok() {
                println!("live liveness: blocking event stream, quiet channel: {}", what);
            }
            // At most 13 heartbeats fit; fewer on a loaded host. The last ping may be unread.
            if seen.ended.is_some() || !(5..=14).contains(&seen.pings) || seen.messages - seen.pings.min(seen.messages) > 1 {
                failures.push(format!("live liveness: quiet blocking event stream: {}", what));
            }
        }
        _ => failures.push("live liveness: quiet blocking event stream: client failed".to_string()),
    }
    stop.store(true, Ordering::Release);
    let _ = publisher.join();
    let _ = server.join();
    failures
}
