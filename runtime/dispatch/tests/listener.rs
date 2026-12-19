// Loopback only. The single-key test journal exercises post-commit reply loss.
use cascabel::{Cx, Error, Router, Response};
use cascabel_dispatch::listener::{Limits, serve};
use std::net::TcpListener;
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
use std::time::Duration;
use std::io::Write;

struct State { stop: Arc<AtomicBool>, hits: AtomicUsize, journal: String }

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
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    println!("{}", listener.local_addr().unwrap().port());
    let limits = Limits { connections: 8, handshakes: 3, streams: 1, workers: 2, requests: 3,
        reply_bytes: 4096, request_timeout: Duration::from_millis(300),
        transport_timeout: Duration::from_secs(2), grace: Duration::from_secs(2) };
    let drained = if args.len() == 4 {
        let config = cascabel_tls::ServerConfig::from_pem_files(&args[2], &args[3]).unwrap();
        serve(listener, router, state, limits, stop, move |tcp|
            cascabel_tls::accept(tcp, &config, &cascabel_tls::Limits::standard()).ok(), |r, _| r)
    } else {
        serve(listener, router, state, limits, stop, Some, |r, _| r)
    };
    assert!(drained.unwrap());
}
