// Loopback only. Admission fixture for tests/admission.py: plaintext, gate path, fixed port.
// Concepts adapted from prior dispatch admission work (Co-Authored-By: Claude Opus 5.5).
// The wrap waits for the first byte, standing in for a TLS handshake: a silent client holds
// a handshake slot, and a client that sent a partial head holds only a connection slot.
// Gate probes are the control channel: GET /gate/open, /gate/refuse or /gate/drop sets how
// `execute` treats later requests (dispatch, 503 without dispatch like a draining production
// gate, or no reply without dispatch). GET /slow holds a worker slot so the worker queue cap
// can be exercised separately from connection, handshake, per-peer and gate limits.
// The fixture counts what an application can see today; the listener's own refusals are
// invisible to it.
use cascabel::{Request, Response, Router};
use cascabel_dispatch::listener::{Budgets, Limits, RequestGate, serve_bounded_with_gate};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
use std::time::Duration;

struct State {
    stop: Arc<AtomicBool>,
    hits: Arc<AtomicUsize>,
    slow_hits: Arc<AtomicUsize>,
}

const OPEN: usize = 0;
const REFUSE: usize = 1;
const DROP: usize = 2;

struct Gate {
    mode: AtomicUsize,
    probes: AtomicUsize,
    refused: AtomicUsize,
    dropped: AtomicUsize,
}

impl RequestGate for Gate {
    fn probe(&self, req: &Request) -> Option<Response> {
        let mode = if req.path == "/gate/open" { OPEN }
            else if req.path == "/gate/refuse" { REFUSE }
            else if req.path == "/gate/drop" { DROP }
            else { return None; };
        self.mode.store(mode, Ordering::SeqCst);
        self.probes.fetch_add(1, Ordering::SeqCst);
        Some(Response::new(200))
    }

    fn execute(&self, dispatch_fn: &mut dyn FnMut() -> Option<Response>) -> Option<Response> {
        let mode = self.mode.load(Ordering::SeqCst);
        if mode == REFUSE {
            self.refused.fetch_add(1, Ordering::SeqCst);
            return Some(Response::new(503));
        }
        if mode == DROP {
            self.dropped.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        dispatch_fn()
    }
}

fn first_byte(tcp: TcpStream) -> Option<TcpStream> {
    if tcp.set_read_timeout(Some(Duration::from_secs(5))).is_err() { return None; }
    match tcp.peek(&mut [0u8; 1]) {
        Ok(n) if n > 0 => Some(tcp),
        _ => None,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port = &args[1];
    let stop = Arc::new(AtomicBool::new(false));
    let hits = Arc::new(AtomicUsize::new(0));
    let slow_hits = Arc::new(AtomicUsize::new(0));
    let state = State { stop: stop.clone(), hits: hits.clone(), slow_hits: slow_hits.clone() };
    let router = Router::<State>::public()
        .public_get("/ok", |_, app| { app.hits.fetch_add(1, Ordering::SeqCst); Ok(Response::new(200)) })
        .public_get("/slow", |_, app| {
            std::thread::sleep(Duration::from_millis(600));
            app.slow_hits.fetch_add(1, Ordering::SeqCst);
            Ok(Response::new(200))
        })
        .public_get("/stop", |_, app| { app.stop.store(true, Ordering::SeqCst); Ok(Response::new(200)) })
        .build().unwrap();
    let listener = TcpListener::bind(format!("127.0.0.1:{}", port)).unwrap();
    println!("ready {}", port);
    let limits = Limits { connections: 6, handshakes: 3, streams: 1, workers: 2, requests: 3,
        reply_bytes: 4096, request_timeout: Duration::from_secs(2),
        transport_timeout: Duration::from_secs(5), grace: Duration::from_secs(2) };
    let budgets = Budgets { max_per_peer_connections: 2, max_request_bytes: 16 * 1024,
        max_aggregate_request_bytes: 64 * 1024 };
    let gate = Arc::new(Gate { mode: AtomicUsize::new(OPEN), probes: AtomicUsize::new(0),
        refused: AtomicUsize::new(0), dropped: AtomicUsize::new(0) });
    let drained = serve_bounded_with_gate(listener, router, state, limits, budgets, stop,
        first_byte, |r, _| r, gate.clone());
    println!("fixture hits={} slow_hits={} probes={} gate_refused={} gate_dropped={} drained={}",
        hits.load(Ordering::SeqCst), slow_hits.load(Ordering::SeqCst),
        gate.probes.load(Ordering::SeqCst), gate.refused.load(Ordering::SeqCst),
        gate.dropped.load(Ordering::SeqCst), drained.as_ref().map_or(false, |d| *d));
    assert!(drained.unwrap());
}
