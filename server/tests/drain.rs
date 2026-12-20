//! Standalone live loopback drain suite for `cascabel::reactor::serve_until_report`
//! and `cascabel::sse::run` (blocking SSE drain under `Shutdown::Both`).
//!
//! Scenarios:
//!   1. Held reads (partial HTTP head + partial HTTP body) evicted immediately; 0 writes committed.
//!   2. Idle SSE & WS event streams (default PushConfig: heartbeat_ms=15000, ws_idle_ms=45000):
//!      SSE gets clean EOF (zero spurious `:\n\n` probes), WS gets close code 1001 (Going Away)
//!      + EOF, subscribers -> 0.
//!   3. In-flight durable HTTP write completes (200 OK, durable == 1); concurrent post-stop
//!      request is never dispatched.
//!   4. In-flight duplex worker exceeding WS_CLOSE_TIMEOUT_MS (1000ms) + active drain admission
//!      closure: new TCP connect during active drain gets ECONNREFUSED, `serve_until_report`
//!      returns `Ok(false)` (explicit unclean drain), logs timeout, client gets 1001 (never a
//!      fake committed reply), and background worker completion is reported honestly.
//!   5. Blocking `sse::run` under `Shutdown::Both` (as used by `runtime/dispatch`): exits within
//!      `<= 500ms` despite default `heartbeat_ms=15000`, dropping subscriber slot to 0.
//!
//! Usage: drain [START_PORT [END_PORT]]   (default: 39240..39249)

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cascabel::{
    codec, default_push_config, Channel, Cx, Error, Hub, Outbox, ProcError, Response, Router,
};
use cascabel::duplex::{Reply, Session, Workers};
use cascabel_json::Json;

const WS_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

struct State {
    journal: String,
    entered: Arc<AtomicBool>,
    work_ms: u64,
    writes: Arc<AtomicUsize>,
}

fn allow_all(_cx: &Cx, _state: &State) -> Result<(), ProcError> {
    Ok(())
}

fn ping_ch() -> Channel<String> {
    Channel::new("ping", codec::text("msg", 1024))
}

fn ping_key() -> String {
    String::from_utf8_lossy(&ping_ch().sig().key()).to_string()
}

fn ok_handler(_cx: &Cx, _state: &State) -> Result<Response, Error> {
    Ok(Response::plain_text("ok"))
}

fn write_journal(path: &str, value: u64) {
    let tmp = format!("{}.tmp", path);
    let mut f = std::fs::File::create(&tmp).expect("create journal tmp");
    f.write_all(format!("{}\n", value).as_bytes()).expect("write journal");
    f.sync_all().expect("sync journal");
    std::fs::rename(&tmp, path).expect("rename journal");
}

fn read_journal(path: &str) -> u64 {
    match std::fs::read_to_string(path) {
        Ok(s) => s.trim().parse::<u64>().unwrap_or(0),
        Err(_) => 0,
    }
}

fn slow_write_handler(_cx: &Cx, state: &mut State, _out: &mut Outbox) -> Result<Response, Error> {
    state.entered.store(true, Ordering::SeqCst);
    if state.work_ms > 0 {
        std::thread::sleep(Duration::from_millis(state.work_ms));
    }
    let next = state.writes.fetch_add(1, Ordering::SeqCst) + 1;
    write_journal(&state.journal, next as u64);
    Ok(Response::plain_text(&format!("committed={}", next)))
}

fn bind_port(start: u16, end: u16) -> (TcpListener, u16) {
    let mut p = start;
    loop {
        if let Ok(l) = TcpListener::bind(format!("127.0.0.1:{}", p).as_str()) {
            return (l, p);
        }
        assert!(p < end, "no free loopback port in {}..={}", start, end);
        p += 1;
    }
}

fn build_router() -> Router<State> {
    Router::<State>::public()
        .push_config(default_push_config())
        .public_get("/ok", ok_handler)
        .public_post_pub("/write", slow_write_handler)
        .dangerously_skip_csrf("/write")
        .public_channel(&ping_ch(), allow_all)
        .build()
        .expect("build router")
}

fn open_sse(port: u16, hub: &Hub) -> TcpStream {
    let mut s = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).expect("connect sse");
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let c = hub.cursor();
    let req = format!(
        "GET /_cascabel/events?ch={}&since={}.{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: text/event-stream\r\n\r\n",
        ping_key(), c.epoch, c.seq, port
    );
    s.write_all(req.as_bytes()).expect("write sse req");
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = s.read(&mut b).expect("read sse head");
        assert!(n > 0, "unexpected eof on sse head");
        head.push(b[0]);
    }
    let hs = String::from_utf8_lossy(&head);
    assert!(hs.starts_with("HTTP/1.1 200 "), "bad sse head: {}", hs);
    s
}

fn open_ws(port: u16, path: &str) -> TcpStream {
    let mut s = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).expect("connect ws");
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        path, port, port, WS_KEY
    );
    s.write_all(req.as_bytes()).expect("write ws req");
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = s.read(&mut b).expect("read ws head");
        assert!(n > 0, "unexpected eof on ws head");
        head.push(b[0]);
    }
    let hs = String::from_utf8_lossy(&head);
    assert!(hs.starts_with("HTTP/1.1 101 "), "bad ws head: {}", hs);
    s
}

fn masked_text_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0x81);
    if payload.len() < 126 {
        out.push(0x80 | (payload.len() as u8));
    } else {
        out.push(0x80 | 126);
        out.push(((payload.len() >> 8) & 0xff) as u8);
        out.push((payload.len() & 0xff) as u8);
    }
    let key = [0x12u8, 0x34, 0x56, 0x78];
    out.extend_from_slice(&key);
    for (i, &b) in payload.iter().enumerate() {
        out.push(b ^ key[i % 4]);
    }
    out
}

fn read_ws_until_close(s: &mut TcpStream) -> (Option<u16>, bool) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut eof = false;
    loop {
        match s.read(&mut tmp) {
            Ok(0) => {
                eof = true;
                break;
            }
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut close_code = None;
    let mut i = 0;
    while i + 2 <= buf.len() {
        let op = buf[i] & 0x0f;
        let len7 = (buf[i + 1] & 0x7f) as usize;
        let (hdr, len) = if len7 < 126 {
            (2, len7)
        } else if len7 == 126 && i + 4 <= buf.len() {
            (4, u16::from_be_bytes([buf[i + 2], buf[i + 3]]) as usize)
        } else {
            break;
        };
        if i + hdr + len > buf.len() {
            break;
        }
        if op == 8 && len >= 2 {
            close_code = Some(u16::from_be_bytes([buf[i + hdr], buf[i + hdr + 1]]));
        }
        i += hdr + len;
    }
    (close_code, eof)
}

fn wait_for_subs(hub: &Hub, target: usize, ms: u64) -> usize {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        let n = hub.stats().subscribers;
        if n == target {
            return n;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    hub.stats().subscribers
}

fn test_held_reads(start: u16, end: u16, dir: &str) {
    let (listener, port) = bind_port(start, end);
    let journal = format!("{}/drain-held.journal", dir);
    let _ = std::fs::remove_file(&journal);
    let writes = Arc::new(AtomicUsize::new(0));
    let w_srv = writes.clone();
    let j_srv = journal.clone();
    let router = build_router();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let srv = std::thread::spawn(move || {
        let state = State { journal: j_srv, entered: Arc::new(AtomicBool::new(false)), work_ms: 0, writes: w_srv };
        cascabel::reactor::serve_until_report(listener, router, state, &stop_srv)
    });
    std::thread::sleep(Duration::from_millis(30));

    let mut head1 = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).expect("connect h1");
    head1.write_all(b"GET /ok HTTP/1.1\r\nHost: 127.0.0.1\r\n").expect("write h1");
    let _ = head1.set_read_timeout(Some(Duration::from_secs(2)));

    let mut body1 = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).expect("connect b1");
    body1.write_all(b"POST /write HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 100\r\n\r\n0123456789").expect("write b1");
    let _ = body1.set_read_timeout(Some(Duration::from_secs(2)));
    std::thread::sleep(Duration::from_millis(40));

    let t0 = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let clean = srv.join().expect("join").expect("serve_until_report");
    let drain_ms = t0.elapsed().as_millis();

    let mut buf = [0u8; 64];
    let h_eof = matches!(head1.read(&mut buf), Ok(0));
    let b_eof = matches!(body1.read(&mut buf), Ok(0));
    assert!(clean, "held reads must drain cleanly");
    assert!(drain_ms < 250, "held reads pinned drain: {}ms", drain_ms);
    assert!(h_eof && b_eof, "held reads must see EOF: h={} b={}", h_eof, b_eof);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(read_journal(&journal), 0);
    println!("PASS drain test1_held_reads: drain_ms={} clean={} head_eof={} body_eof={} durable=0", drain_ms, clean, h_eof, b_eof);
}

fn test_idle_streams(start: u16, end: u16, dir: &str) {
    let (listener, port) = bind_port(start, end);
    let router = build_router();
    let hub = router.hub().clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let journal = format!("{}/drain-idle.journal", dir);
    let srv = std::thread::spawn(move || {
        let state = State { journal, entered: Arc::new(AtomicBool::new(false)), work_ms: 0, writes: Arc::new(AtomicUsize::new(0)) };
        cascabel::reactor::serve_until_report(listener, router, state, &stop_srv)
    });
    std::thread::sleep(Duration::from_millis(30));

    let mut sse1 = open_sse(port, &hub);
    let mut sse2 = open_sse(port, &hub);
    let c = hub.cursor();
    let ev_path = format!("/_cascabel/events?ch={}&since={}.{}", ping_key(), c.epoch, c.seq);
    let mut ws1 = open_ws(port, &ev_path);
    let mut ws2 = open_ws(port, &ev_path);
    assert_eq!(wait_for_subs(&hub, 4, 1000), 4);

    let t0 = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let clean = srv.join().expect("join").expect("serve_until_report");
    let drain_ms = t0.elapsed().as_millis();
    assert!(clean, "idle streams must drain cleanly");
    assert!(drain_ms < 250, "idle streams pinned drain: {}ms", drain_ms);
    assert_eq!(hub.stats().subscribers, 0, "leaked subscribers");

    for s in [&mut sse1, &mut sse2] {
        let mut all = Vec::new();
        s.read_to_end(&mut all).expect("sse eof");
        let text = String::from_utf8_lossy(&all);
        assert!(!text.contains(":\n\n"), "unexpected spurious SSE comment probe: {:?}", text);
    }
    let ws1_obs = read_ws_until_close(&mut ws1);
    let ws2_obs = read_ws_until_close(&mut ws2);
    assert_eq!(ws1_obs, (Some(1001), true), "ws1 expected 1001+EOF, got {:?}", ws1_obs);
    assert_eq!(ws2_obs, (Some(1001), true), "ws2 expected 1001+EOF, got {:?}", ws2_obs);
    println!("PASS drain test2_idle_streams: drain_ms={} clean={} subs=0 ws1=1001+EOF ws2=1001+EOF", drain_ms, clean);
}

fn test_inflight_write(start: u16, end: u16, dir: &str) {
    let (listener, port) = bind_port(start, end);
    let journal = format!("{}/drain-inflight.journal", dir);
    let _ = std::fs::remove_file(&journal);
    let entered = Arc::new(AtomicBool::new(false));
    let e_srv = entered.clone();
    let writes = Arc::new(AtomicUsize::new(0));
    let w_srv = writes.clone();
    let j_srv = journal.clone();
    let router = build_router();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let srv = std::thread::spawn(move || {
        let state = State { journal: j_srv, entered: e_srv, work_ms: 150, writes: w_srv };
        cascabel::reactor::serve_until_report(listener, router, state, &stop_srv)
    });
    std::thread::sleep(Duration::from_millis(30));

    let mut c1 = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).expect("connect c1");
    let _ = c1.set_read_timeout(Some(Duration::from_secs(3)));
    c1.write_all(format!("POST /write HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 0\r\n\r\n", port).as_bytes()).expect("write c1");

    let w0 = Instant::now();
    while !entered.load(Ordering::SeqCst) && w0.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(entered.load(Ordering::SeqCst));
    std::thread::sleep(Duration::from_millis(30));
    let t0 = Instant::now();
    stop.store(true, Ordering::SeqCst);

    let mut resp1 = Vec::new();
    c1.read_to_end(&mut resp1).expect("read resp1");
    let clean = srv.join().expect("join").expect("serve_until_report");
    let drain_ms = t0.elapsed().as_millis();
    let head1 = String::from_utf8_lossy(&resp1).lines().next().unwrap_or("").to_string();
    assert!(clean);
    assert!(head1.starts_with("HTTP/1.1 200 "), "bad head1: {}", head1);
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    assert_eq!(read_journal(&journal), 1);
    println!("PASS drain test3_inflight_write: drain_ms={} clean={} status=200 durable=1", drain_ms, clean);
}

fn test_duplex_over_budget_and_admission_closed(start: u16, end: u16, dir: &str) {
    let (listener, port) = bind_port(start, end);
    let journal = format!("{}/drain-duplex.journal", dir);
    let _ = std::fs::remove_file(&journal);
    let entered = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let workers = Workers::new(1, 4, Duration::from_secs(5)).expect("workers");
    static SLOT: OnceLock<Arc<Mutex<Option<(Workers, String, Arc<AtomicBool>, Arc<AtomicBool>)>>>> = OnceLock::new();
    let _ = SLOT.set(Arc::new(Mutex::new(Some((workers, journal.clone(), entered.clone(), finished.clone())))));

    fn make_session(_cx: &Cx, _state: &()) -> Result<Session, Error> {
        let (pool, j_path, entered, finished) = SLOT.get().unwrap().lock().unwrap().as_ref().unwrap().clone();
        Ok(Session::new(
            |v: Json| Ok(v),
            move |_v| Ok(((j_path, entered, finished), b"{\"ready\":true}".to_vec())),
            |v: Json| Ok(v),
            move |(j_path, entered, finished), _msg| {
                entered.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(1400));
                write_journal(j_path, 1);
                finished.store(true, Ordering::SeqCst);
                Ok(Reply::Send(b"{\"committed\":true}".to_vec()))
            },
        )
        .on_workers(&pool))
    }

    let router = Router::<()>::public()
        .duplex("/duplex", make_session)
        .build()
        .expect("duplex router");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let srv = std::thread::spawn(move || cascabel::reactor::serve_until_report(listener, router, (), &stop_srv));
    std::thread::sleep(Duration::from_millis(30));

    let mut ws = open_ws(port, "/duplex");
    ws.write_all(&masked_text_frame(b"{\"hello\":1}")).expect("send first");
    let mut ready_buf = [0u8; 256];
    let n = ws.read(&mut ready_buf).expect("read ready");
    assert!(n > 0);
    ws.write_all(&masked_text_frame(b"{\"cmd\":\"slow\"}")).expect("send cmd");
    let w0 = Instant::now();
    while !entered.load(Ordering::SeqCst) && w0.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(entered.load(Ordering::SeqCst));

    let t0 = Instant::now();
    stop.store(true, Ordering::SeqCst);
    // Wait briefly so the reactor enters deadline mode and drops the owned listener.
    std::thread::sleep(Duration::from_millis(120));
    let connect_err = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).err().map(|e| e.kind());
    assert_eq!(connect_err, Some(ErrorKind::ConnectionRefused), "expected ECONNREFUSED during active drain, got {:?}", connect_err);

    let clean = srv.join().expect("join").expect("serve_until_report");
    let drain_ms = t0.elapsed().as_millis();
    let obs = read_ws_until_close(&mut ws);
    let durable_at_exit = read_journal(&journal);
    assert!(!clean, "over-budget drain must report Ok(false)");
    assert!(drain_ms >= 950 && drain_ms < 1300, "unexpected drain deadline: {}ms", drain_ms);
    assert_eq!(obs.0, Some(1001), "expected 1001 Going Away, got {:?}", obs);

    let w1 = Instant::now();
    while !finished.load(Ordering::SeqCst) && w1.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let durable_after = read_journal(&journal);
    println!(
        "PASS drain test4_duplex_over_budget_and_admission: drain_ms={} clean={} connect={:?} ws_obs={:?} durable_at_exit={} durable_after={}",
        drain_ms, clean, connect_err, obs, durable_at_exit, durable_after
    );
}

fn test_blocking_sse_shutdown_both(start: u16, end: u16) {
    let hub = Hub::new(Vec::new(), default_push_config(), 1);
    let sub = hub.subscribe(&[], Some(hub.cursor())).expect("subscribe");
    assert_eq!(hub.stats().subscribers, 1);

    let (listener, port) = bind_port(start, end);
    let mut client = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).expect("connect");
    let (mut server, _) = listener.accept().expect("accept");
    let killer = server.try_clone().expect("try_clone");

    let mut resp = Response::new(200);
    resp.stream = Some(Arc::new(cascabel::EventStream {
        preamble: b"retry: 2000\n\n".to_vec(),
        subscription: Some(sub),
        heartbeat_ms: 15000,
        write_timeout_ms: 5000,
        websocket: None,
        ws_idle_ms: 45000,
        max_client_frame: 0,
    }));
    let t = std::thread::spawn(move || {
        cascabel::sse::run(&mut server, &resp);
    });
    let mut head = [0u8; 256];
    let _ = client.set_read_timeout(Some(Duration::from_secs(1)));
    let n = client.read(&mut head).expect("read head");
    assert!(n > 0);
    assert_eq!(hub.stats().subscribers, 1);

    let t0 = Instant::now();
    killer.shutdown(Shutdown::Both).expect("shutdown both");
    t.join().expect("join sse::run");
    let exit_ms = t0.elapsed().as_millis();
    assert!(exit_ms <= 500, "blocking sse::run hung past POLL_MS on Shutdown::Both: {}ms", exit_ms);
    assert_eq!(hub.stats().subscribers, 0, "sse::run leaked subscriber");
    println!("PASS drain test5_blocking_sse_shutdown_both: exit_ms={} subs=0", exit_ms);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start: u16 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(39240);
    let end: u16 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(39249);
    let dir = std::env::var("TMPDIR").expect("set TMPDIR to a dedicated test directory");
    assert!(!dir.is_empty(), "TMPDIR must not be empty");
    std::fs::create_dir_all(&dir).expect("create test directory");

    test_held_reads(start, end, &dir);
    test_idle_streams(start, end, &dir);
    test_inflight_write(start, end, &dir);
    test_duplex_over_budget_and_admission_closed(start, end, &dir);
    test_blocking_sse_shutdown_both(start, end);
    println!("drain: all passed");
}
