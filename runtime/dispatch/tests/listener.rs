// Loopback only. The single-key test journal exercises post-commit reply loss.
// DISPATCH_LISTENER_PORT picks the port (default 0, ephemeral). DISPATCH_LISTENER_GATE=1 serves
// through serve_bounded_with_gate with a pass-through gate that answers GET /probe itself.
use cascabel::{Cx, Error, Request, Router, Response};
use cascabel_dispatch::listener::{Budgets, Limits, RequestGate, serve, serve_bounded_with_gate};
use std::net::TcpListener;
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
use std::time::Duration;
use std::io::Write;

struct State { stop: Arc<AtomicBool>, hits: AtomicUsize, journal: String }

struct Gate { executed: Arc<AtomicUsize> }

impl RequestGate for Gate {
    fn probe(&self, req: &Request) -> Option<Response> {
        if req.path == "/probe" { Some(Response::new(204)) } else { None }
    }
    fn execute(&self, dispatch_fn: &mut dyn FnMut() -> Option<Response>) -> Option<Response> {
        self.executed.fetch_add(1, Ordering::SeqCst);
        dispatch_fn()
    }
}

fn slow(_: &Cx, _: &State) -> Result<Response, Error> {
    std::thread::sleep(Duration::from_millis(600));
    Ok(Response::new(202))
}
fn write(cx: &Cx, app: &mut State) -> Result<Response, Error> {
    if cx.header("Idempotency-Key") != Some("once") { return Ok(Response::new(400)); }
    if let Ok(data) = std::fs::read(&app.journal) {
        return Ok(Response::new(if data == cx.request().body { 200 } else { 409 }));
    }
    let mut file = std::fs::File::create(&app.journal).unwrap();
    file.write_all(&cx.request().body).unwrap();
    file.sync_all().unwrap();
    slow(cx, app)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let stop = Arc::new(AtomicBool::new(false));
    let state = State { stop: stop.clone(), hits: AtomicUsize::new(0), journal: args[1].clone() };
    let router = Router::<State>::public()
        .public_get("/slow", slow)
        .public_get("/live", |_, _| Ok(Response::new(200)))
        .public_get("/hit", |_, app| { app.hits.fetch_add(1, Ordering::SeqCst); Ok(Response::new(200)) })
        .public_get("/count", |_, app| Ok(Response::new(200).body(app.hits.load(Ordering::SeqCst).to_string().into_bytes())))
        .public_get("/large", |_, _| Ok(Response::new(200).body(vec![0;8192])))
        .public_get("/stop", |_, app| { app.stop.store(true, Ordering::SeqCst); Ok(Response::new(200)) })
        .public_post("/commit", write).build().unwrap();
    let port = std::env::var("DISPATCH_LISTENER_PORT").unwrap_or("0".to_string());
    let listener = TcpListener::bind(format!("127.0.0.1:{}", port)).unwrap();
    println!("{}", listener.local_addr().unwrap().port());
    let limits = Limits { connections: 8, handshakes: 3, streams: 1, workers: 2, requests: 3,
        reply_bytes: 4096, request_timeout: Duration::from_millis(300),
        transport_timeout: Duration::from_secs(2), grace: Duration::from_secs(2) };
    let gated = std::env::var("DISPATCH_LISTENER_GATE").map_or(false, |v| v == "1");
    let budgets = Budgets { max_per_peer_connections: 8, max_request_bytes: 65536,
        max_aggregate_request_bytes: 262144 };
    let executed = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Gate { executed: executed.clone() });
    let drained = if args.len() == 4 {
        let config = cascabel_tls::ServerConfig::from_pem_files(&args[2], &args[3]).unwrap();
        let wrap = move |tcp| cascabel_tls::accept(tcp, &config, &cascabel_tls::Limits::standard()).ok();
        if gated { serve_bounded_with_gate(listener, router, state, limits, budgets, stop, wrap, |r, _| r, gate) }
        else { serve(listener, router, state, limits, stop, wrap, |r, _| r) }
    } else if gated {
        serve_bounded_with_gate(listener, router, state, limits, budgets, stop, Some, |r, _| r, gate)
    } else {
        serve(listener, router, state, limits, stop, Some, |r, _| r)
    };
    assert!(drained.unwrap());
    // Every dispatched request went through the gate; probes did not.
    assert!(gated == (executed.load(Ordering::SeqCst) > 0));
}
