// Deterministic P0 listener lifecycle & drain accounting regression tests and wake-latency probe.
// Built by tests/check-drain-accounting.sh as a crate root sharing src/ with --feature drain_test
// so pub(crate) seams are exercised with zero public API or CONTRACTS.lock changes.
use cascabel::{Response, Router};
use crate::listener::{self, Budgets, Limits, RequestGate, drain_seam, serve_bounded, serve_bounded_with_gate};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
use std::thread;
use std::time::{Duration, Instant};

struct App {
    slow_ms: u64,
    hits: AtomicUsize,
}

struct NoopGate;

impl RequestGate for NoopGate {
    fn probe(&self, _req: &cascabel::Request) -> Option<Response> {
        None
    }
    fn execute(&self, dispatch_fn: &mut dyn FnMut() -> Option<Response>) -> Option<Response> {
        dispatch_fn()
    }
}

fn default_limits(grace: Duration) -> Limits {
    Limits {
        connections: 8,
        handshakes: 4,
        streams: 1,
        workers: 2,
        requests: 4,
        reply_bytes: 4096,
        request_timeout: Duration::from_secs(2),
        transport_timeout: Duration::from_secs(2),
        grace,
    }
}

fn default_budgets() -> Budgets {
    Budgets {
        max_per_peer_connections: 8,
        max_request_bytes: 16 * 1024,
        max_aggregate_request_bytes: 64 * 1024,
    }
}

fn make_router(slow_ms: u64) -> (Router<App>, App) {
    let router = Router::<App>::public()
        .public_get("/ok", |_, app| {
            app.hits.fetch_add(1, Ordering::SeqCst);
            Ok(Response::new(200))
        })
        .public_get("/slow", |_, app| {
            thread::sleep(Duration::from_millis(app.slow_ms));
            Ok(Response::new(200))
        })
        .build()
        .unwrap();
    (router, App { slow_ms, hits: AtomicUsize::new(0) })
}

fn spawn_server_addr(
    bind_addr: &str,
    gated: bool,
    limits: Limits,
    slow_ms: u64,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<(io::Result<bool>, Duration)> {
    let listener = TcpListener::bind(bind_addr).unwrap();
    let (router, app) = make_router(slow_ms);
    let budgets = default_budgets();
    thread::Builder::new().spawn(move || {
        let start = Instant::now();
        let res = if gated {
            let gate = Arc::new(NoopGate);
            serve_bounded_with_gate(listener, router, app, limits, budgets, stop, Some, |r, _| r, gate)
        } else {
            serve_bounded(listener, router, app, limits, budgets, stop, Some, |r, _| r)
        };
        (res, start.elapsed())
    }).unwrap()
}

fn spawn_server(
    port: u16,
    gated: bool,
    limits: Limits,
    slow_ms: u64,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<(io::Result<bool>, Duration)> {
    spawn_server_addr(&format!("127.0.0.1:{}", port), gated, limits, slow_ms, stop)
}

fn wait_until<F: Fn() -> bool>(timeout: Duration, label: &str, cond: F) {
    let deadline = Instant::now() + timeout;
    while !cond() {
        if Instant::now() >= deadline {
            panic!("timed out waiting for {}", label);
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn release_faulted_wake_and_wait_exit() {
    drain_seam::TEST_WAKE_MODE.store(0, Ordering::SeqCst);
    assert!(drain_seam::release_saved_wake_fd(), "expected saved wake_fd for fault cleanup");
    wait_until(Duration::from_secs(2), "accept thread exit after wake_fd release", || {
        drain_seam::ACCEPT_DONE.load(Ordering::SeqCst)
            && drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst)
            && drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst)
    });
}

fn wait_autonomous_exit(label: &str) -> u128 {
    let t0 = Instant::now();
    wait_until(Duration::from_secs(2), label, || {
        drain_seam::ACCEPT_DONE.load(Ordering::SeqCst)
            && drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst)
            && drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst)
    });
    t0.elapsed().as_millis()
}

fn assert_port_in_use_addr(bind_addr: &str, label: &str) {
    let err = TcpListener::bind(bind_addr).unwrap_err();
    assert!(
        err.kind() == ErrorKind::AddrInUse,
        "{}: expected AddrInUse while listener still owned on {}, got {:?}",
        label,
        bind_addr,
        err.kind()
    );
}

fn assert_port_in_use(port: u16, label: &str) {
    assert_port_in_use_addr(&format!("127.0.0.1:{}", port), label);
}

fn assert_immediate_rebind_addr(bind_addr: &str, label: &str) {
    let l = TcpListener::bind(bind_addr)
        .expect(&format!("{}: immediate rebind failed on {}", label, bind_addr));
    drop(l);
}

fn assert_immediate_rebind(port: u16, label: &str) {
    assert_immediate_rebind_addr(&format!("127.0.0.1:{}", port), label);
}

fn count_fds() -> usize {
    let mut n = 0usize;
    for entry in std::fs::read_dir("/proc/self/fd").unwrap() {
        if entry.is_ok() {
            n += 1;
        }
    }
    n
}

fn read_eof_or_reset(sock: &mut TcpStream, label: &str) {
    let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = [0u8; 64];
    match sock.read(&mut buf) {
        Ok(0) => {}
        Err(e) if e.kind() == ErrorKind::ConnectionReset || e.kind() == ErrorKind::BrokenPipe => {}
        other => panic!("{}: expected EOF/reset on dropped queued socket, got {:?}", label, other),
    }
}

fn pct_ms(samples_us: &Vec<u64>, num: usize, den: usize) -> f64 {
    let mut s = samples_us.clone();
    s.sort();
    let idx = ((s.len() * num + den - 1) / den).saturating_sub(1);
    (s[idx] as f64) / 1000.0
}

fn send_ok_request(connect_addr: &str, label: &str) {
    let mut s = TcpStream::connect(connect_addr)
        .expect(&format!("{}: connect {} failed", label, connect_addr));
    s.write_all(b"GET /ok HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert!(out.contains("200"), "{}: bad reply {:?}", label, out);
}

fn test_unavailable_wake(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    drain_seam::reset();
    drain_seam::TEST_WAKE_MODE.store(1, Ordering::SeqCst);
    let fds_before = count_fds();
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(80)), 0, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    assert!(matches!(res, Ok(false)), "unavailable_wake ({}): expected Ok(false), got {:?}", tag, res);
    assert!(drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst) == 1, "unavailable_wake ({}): wake_attempts", tag);
    assert!(!drain_seam::WAKE_LAST_OK.load(Ordering::SeqCst), "unavailable_wake ({}): wake_ok", tag);
    assert!(drain_seam::WAKE_LAST_TIMEOUT_MS.load(Ordering::SeqCst) <= 80, "unavailable_wake ({}): timeout cap", tag);
    assert!(elapsed_ms >= 70 && elapsed_ms < 220, "unavailable_wake ({}): elapsed={}ms", tag, elapsed_ms);
    assert!(!drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "unavailable_wake ({}): must not join", tag);
    assert!(drain_seam::ACCEPT_DROPPED_UNJOINED.load(Ordering::SeqCst), "unavailable_wake ({}): dropped_unjoined", tag);
    assert!(!drain_seam::ACCEPT_DONE.load(Ordering::SeqCst), "unavailable_wake ({}): still blocked", tag);
    assert!(!drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "unavailable_wake ({}): listener still owned", tag);
    assert_port_in_use(port, tag);
    // Clean up faulted accept thread using saved eventfd (ZERO TCP probe connections!).
    release_faulted_wake_and_wait_exit();
    let fds_after = count_fds();
    assert!(fds_after == fds_before, "unavailable_wake ({}): fd leak before={} after={}", tag, fds_before, fds_after);
    assert_immediate_rebind(port, tag);
    println!("PASS unavailable_wake {}: res=Ok(false) elapsed={}ms fds={}/{} (eventfd cleanup, 0 TCP probes)",
        tag, elapsed_ms, fds_before, fds_after);
}

fn test_wake_timeout_bound(port: u16, gated: bool, grace_ms: u64) {
    let tag = if gated { "gated" } else { "ungated" };
    drain_seam::reset();
    drain_seam::TEST_WAKE_MODE.store(2, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(grace_ms)), 0, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    let recorded_timeout = drain_seam::WAKE_LAST_TIMEOUT_MS.load(Ordering::SeqCst);
    assert!(matches!(res, Ok(false)), "wake_timeout ({}): expected Ok(false), got {:?}", tag, res);
    assert!(drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst) == 1, "wake_timeout ({}): wake_attempts", tag);
    assert!(recorded_timeout <= grace_ms as usize, "wake_timeout ({}): timeout={}ms > {}ms", tag, recorded_timeout, grace_ms);
    assert!(elapsed_ms >= (grace_ms as u128).saturating_sub(15) && elapsed_ms < (grace_ms as u128) + 140,
        "wake_timeout ({}): grace={}ms elapsed={}ms", tag, grace_ms, elapsed_ms);
    assert!(!drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "wake_timeout ({}): must not join", tag);
    assert!(drain_seam::ACCEPT_DROPPED_UNJOINED.load(Ordering::SeqCst), "wake_timeout ({}): dropped_unjoined", tag);
    assert_port_in_use(port, tag);
    release_faulted_wake_and_wait_exit();
    assert_immediate_rebind(port, tag);
    println!("PASS wake_timeout {} grace={}ms: res=Ok(false) elapsed={}ms wake_timeout_ms={}",
        tag, grace_ms, elapsed_ms, recorded_timeout);
}

fn test_wake_eintr_and_eagain(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    // Mode 3: transient EINTR retry then normal eventfd write.
    drain_seam::reset();
    drain_seam::TEST_WAKE_MODE.store(3, Ordering::SeqCst);
    let fds_before = count_fds();
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(500)), 0, stop.clone());
    thread::sleep(Duration::from_millis(20));
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    assert!(matches!(res, Ok(true)), "wake_eintr ({}): expected Ok(true), got {:?}", tag, res);
    assert!(drain_seam::WAKE_EINTR_RETRIES.load(Ordering::SeqCst) >= 1, "wake_eintr ({}): no retry", tag);
    assert!(drain_seam::WAKE_LAST_OK.load(Ordering::SeqCst), "wake_eintr ({}): wake_ok", tag);
    assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "wake_eintr ({}): joined", tag);
    assert!(drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "wake_eintr ({}): listener dropped", tag);
    assert!(drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst), "wake_eintr ({}): epfd dropped", tag);
    assert!(count_fds() == fds_before, "wake_eintr ({}): fd leak", tag);
    assert_immediate_rebind(port, tag);

    // Mode 4: simulated EAGAIN (saturated eventfd counter => already signaled).
    drain_seam::reset();
    drain_seam::TEST_WAKE_MODE.store(4, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(500)), 0, stop.clone());
    thread::sleep(Duration::from_millis(20));
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    assert!(matches!(res, Ok(true)), "wake_eagain ({}): expected Ok(true), got {:?}", tag, res);
    assert!(drain_seam::WAKE_SAW_EAGAIN.load(Ordering::SeqCst), "wake_eagain ({}): did not hit eagain", tag);
    assert!(drain_seam::WAKE_LAST_OK.load(Ordering::SeqCst), "wake_eagain ({}): wake_ok", tag);
    assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "wake_eagain ({}): joined", tag);
    assert!(count_fds() == fds_before, "wake_eagain ({}): fd leak", tag);
    assert_immediate_rebind(port, tag);
    println!("PASS wake_eintr_and_eagain {}: both Ok(true), fds={}/{}", tag, fds_before, count_fds());
}

fn test_zero_grace(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    // (a) Real zero_grace with ZERO fault injection and ZERO probe connections:
    //     Must return immediately (<= 20ms, typically <= 5ms), NEVER hang, and whether the
    //     eventfd-woken accept thread won the microsecond race (Ok(true)) or not (Ok(false)),
    //     the listener, epfd, and wake_fd MUST be autonomously released with ZERO client connections!
    drain_seam::reset();
    let fds_before = count_fds();
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(0)), 0, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    assert!(drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst) == 1,
        "zero_grace ({}): wake must ALWAYS fire even at grace=0, got {}",
        tag, drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst));
    assert!(drain_seam::WAKE_LAST_OK.load(Ordering::SeqCst), "zero_grace ({}): wake_ok must be true", tag);
    assert!(elapsed_ms < 40, "zero_grace ({}): elapsed={}ms", tag, elapsed_ms);
    let cleanup_ms = wait_autonomous_exit("zero_grace autonomous accept exit without probe");
    match res {
        Ok(false) => {
            assert!(!drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "zero_grace ({}): Ok(false) must not join", tag);
        }
        Ok(true) => {
            assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "zero_grace ({}): Ok(true) must have joined", tag);
        }
        other => panic!("zero_grace ({}): unexpected {:?}", tag, other),
    }
    let fds_after = count_fds();
    assert!(fds_after == fds_before, "zero_grace ({}): fd leak before={} after={}", tag, fds_before, fds_after);
    assert_immediate_rebind(port, tag);

    // (b) Deterministic zero_grace returning Ok(false) (accept exit delayed 25ms past t=0 deadline):
    //     Proves deadline return is immediate (Ok(false)), NOT extended, AND autonomous release
    //     frees the port & FDs once exit finishes with ZERO probe connections!
    drain_seam::reset();
    drain_seam::TEST_EXIT_BEFORE_DROP_LISTENER.store(true, Ordering::SeqCst);
    drain_seam::TEST_EXIT_DELAY_MS.store(25, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(0)), 0, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res_det, _) = jh.join().unwrap();
    let elapsed_det_ms = t_stop.elapsed().as_millis();
    assert!(matches!(res_det, Ok(false)), "zero_grace_det ({}): expected Ok(false), got {:?}", tag, res_det);
    assert!(elapsed_det_ms < 40, "zero_grace_det ({}): elapsed={}ms", tag, elapsed_det_ms);
    assert!(drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst) == 1, "zero_grace_det ({}): wake_attempts", tag);
    assert!(!drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "zero_grace_det ({}): must not join", tag);
    assert!(drain_seam::ACCEPT_DROPPED_UNJOINED.load(Ordering::SeqCst), "zero_grace_det ({}): dropped_unjoined", tag);
    let det_cleanup_ms = wait_autonomous_exit("zero_grace_det autonomous exit without probe");
    assert!(count_fds() == fds_before, "zero_grace_det ({}): fd leak", tag);
    assert_immediate_rebind(port, tag);
    println!("PASS zero_grace {}: real={:?} ({}ms, auto_cleanup={}ms) det=Ok(false) ({}ms, auto_cleanup={}ms) fds={}/{} (0 probes)",
        tag, res, elapsed_ms, cleanup_ms, elapsed_det_ms, det_cleanup_ms, fds_before, count_fds());
}

fn test_quiet_server(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    drain_seam::reset();
    let fds_before = count_fds();
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(200)), 0, stop.clone());
    thread::sleep(Duration::from_millis(30));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    assert!(matches!(res, Ok(true)), "quiet_server ({}): expected Ok(true), got {:?}", tag, res);
    assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "quiet_server ({}): joined", tag);
    assert!(drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "quiet_server ({}): listener dropped", tag);
    assert!(drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst), "quiet_server ({}): epfd dropped", tag);
    assert!(count_fds() == fds_before, "quiet_server ({}): fd leak", tag);
    assert_immediate_rebind(port, tag);
    println!("PASS quiet_server {}: res=Ok(true) elapsed={}ms fds={}/{}", tag, elapsed_ms, fds_before, count_fds());
}

fn test_exhausted_grace_gated(port: u16) {
    // Active /slow request (180ms) consumes ALL positive grace (80ms) on gated path.
    // Must return Ok(false) strictly at ~80ms AND autonomously release listener & FDs
    // with ZERO probe connections!
    drain_seam::reset();
    let fds_before = count_fds();
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, true, default_limits(Duration::from_millis(80)), 180, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let mut client = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
    client.write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
    thread::sleep(Duration::from_millis(20));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    drop(client);
    assert!(matches!(res, Ok(false)), "exhausted_grace_gated: expected Ok(false), got {:?}", res);
    assert!(elapsed_ms >= 70 && elapsed_ms < 200, "exhausted_grace_gated: elapsed={}ms", elapsed_ms);
    assert!(drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst) == 1, "exhausted_grace_gated: wake must fire even at remaining=0");
    assert!(drain_seam::WAKE_LAST_OK.load(Ordering::SeqCst), "exhausted_grace_gated: wake_ok");
    let cleanup_ms = wait_autonomous_exit("exhausted_grace_gated autonomous exit without probe");
    assert_immediate_rebind(port, "exhausted_grace_gated");
    // Wait for the detached /slow worker to finish so FD count returns strictly to baseline.
    wait_until(Duration::from_secs(1), "exhausted_grace_gated detached worker exit", || {
        count_fds() == fds_before
    });
    let fds_after = count_fds();
    assert!(fds_after == fds_before, "exhausted_grace_gated: fd leak before={} after={}", fds_before, fds_after);
    println!("PASS exhausted_grace_gated: res=Ok(false) elapsed={}ms auto_cleanup={}ms fds={}/{} (0 probes)",
        elapsed_ms, cleanup_ms, fds_before, fds_after);
}

fn test_delayed_exit_within_grace(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    drain_seam::reset();
    drain_seam::TEST_EXIT_DELAY_MS.store(45, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(300)), 0, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    assert!(matches!(res, Ok(true)), "delayed_in_grace ({}): expected Ok(true), got {:?}", tag, res);
    assert!(drain_seam::TEST_EXIT_GATE_ENTERED.load(Ordering::SeqCst), "delayed_in_grace ({}): hook entered", tag);
    assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "delayed_in_grace ({}): joined", tag);
    assert!(!drain_seam::ACCEPT_DROPPED_UNJOINED.load(Ordering::SeqCst), "delayed_in_grace ({}): no unjoined drop", tag);
    assert!(drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "delayed_in_grace ({}): listener dropped", tag);
    assert!(drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst), "delayed_in_grace ({}): epfd dropped", tag);
    assert!(drain_seam::ACCEPT_DONE.load(Ordering::SeqCst), "delayed_in_grace ({}): done", tag);
    assert!(elapsed_ms >= 40 && elapsed_ms < 250, "delayed_in_grace ({}): elapsed={}ms", tag, elapsed_ms);
    assert_immediate_rebind(port, tag);
    println!("PASS delayed_in_grace {}: res=Ok(true) elapsed={}ms", tag, elapsed_ms);
}

fn test_delayed_exit_past_grace(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    drain_seam::reset();
    drain_seam::TEST_EXIT_BEFORE_DROP_LISTENER.store(true, Ordering::SeqCst);
    drain_seam::TEST_EXIT_GATE_HOLD.store(true, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(90)), 0, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    assert!(matches!(res, Ok(false)), "delayed_past_grace ({}): expected Ok(false), got {:?}", tag, res);
    assert!(drain_seam::TEST_EXIT_GATE_ENTERED.load(Ordering::SeqCst), "delayed_past_grace ({}): gate entered", tag);
    assert!(elapsed_ms >= 80 && elapsed_ms < 220, "delayed_past_grace ({}): elapsed={}ms", tag, elapsed_ms);
    assert!(!drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "delayed_past_grace ({}): must not join", tag);
    assert!(drain_seam::ACCEPT_DROPPED_UNJOINED.load(Ordering::SeqCst), "delayed_past_grace ({}): dropped_unjoined", tag);
    assert!(!drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "delayed_past_grace ({}): listener still held", tag);
    assert_port_in_use(port, tag);
    drain_seam::TEST_EXIT_GATE_HOLD.store(false, Ordering::SeqCst);
    let cleanup_ms = wait_autonomous_exit("delayed accept thread autonomous release");
    assert_immediate_rebind(port, tag);
    println!("PASS delayed_past_grace {}: res=Ok(false) elapsed={}ms auto_cleanup={}ms", tag, elapsed_ms, cleanup_ms);
}

fn test_remaining_grace_after_slow_conn(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    drain_seam::reset();
    drain_seam::TEST_EXIT_DELAY_MS.store(170, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_millis(200)), 130, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let mut client = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
    client.write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
    thread::sleep(Duration::from_millis(20));
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    drop(client);
    if gated {
        assert!(matches!(res, Ok(false)), "remaining_grace (gated): expected Ok(false), got {:?}", res);
        assert!(elapsed_ms >= 185 && elapsed_ms < 290, "remaining_grace (gated): elapsed={}ms", elapsed_ms);
        assert!(!drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "remaining_grace (gated): must not join");
        assert!(drain_seam::ACCEPT_DROPPED_UNJOINED.load(Ordering::SeqCst), "remaining_grace (gated): dropped_unjoined");
        wait_autonomous_exit("gated delayed accept autonomous exit");
    } else {
        assert!(matches!(res, Ok(true)), "remaining_grace (ungated): expected Ok(true), got {:?}", res);
        assert!(elapsed_ms >= 150 && elapsed_ms < 260, "remaining_grace (ungated): elapsed={}ms", elapsed_ms);
        assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "remaining_grace (ungated): joined");
    }
    assert_immediate_rebind(port, tag);
    println!("PASS remaining_grace {}: res={:?} elapsed={}ms", tag, res, elapsed_ms);
}

fn test_full_inbox_stop(port: u16, gated: bool) {
    let tag = if gated { "gated" } else { "ungated" };
    drain_seam::reset();
    drain_seam::TEST_PAUSE_SUPERVISOR_READ.store(true, Ordering::SeqCst);
    let fds_before = count_fds();
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server(port, gated, default_limits(Duration::from_secs(1)), 0, stop.clone());
    thread::sleep(Duration::from_millis(25));
    let mut clients: Vec<TcpStream> = Vec::new();
    for _ in 0..8 {
        clients.push(TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap());
    }
    wait_until(Duration::from_secs(2), "inbox full (8)", || {
        drain_seam::INBOX_PEAK_LEN.load(Ordering::SeqCst) == 8
    });
    // 9th socket makes accept thread park in space.wait holding socket #9.
    clients.push(TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap());
    wait_until(Duration::from_secs(2), "accept parked in space.wait", || {
        drain_seam::INBOX_SPACE_WAIT.load(Ordering::SeqCst)
    });
    stop.store(true, Ordering::SeqCst);
    drain_seam::TEST_PAUSE_SUPERVISOR_READ.store(false, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    assert!(matches!(res, Ok(true)), "full_inbox ({}): expected Ok(true), got {:?}", tag, res);
    assert!(drain_seam::INBOX_DROPPED_ON_CLOSE.load(Ordering::SeqCst) == 8,
        "full_inbox ({}): dropped={} expected 8", tag, drain_seam::INBOX_DROPPED_ON_CLOSE.load(Ordering::SeqCst));
    assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "full_inbox ({}): joined", tag);
    assert!(!drain_seam::ACCEPT_DROPPED_UNJOINED.load(Ordering::SeqCst), "full_inbox ({}): no unjoined drop", tag);
    assert!(drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "full_inbox ({}): listener dropped", tag);
    assert!(drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst), "full_inbox ({}): epfd dropped", tag);
    assert!(drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst) == 0,
        "full_inbox ({}): expected space.notify skip wake, got {} attempts",
        tag, drain_seam::WAKE_ATTEMPTS.load(Ordering::SeqCst));
    for mut c in clients {
        read_eof_or_reset(&mut c, tag);
    }
    let fds_after = count_fds();
    assert!(fds_after == fds_before, "full_inbox ({}): fd leak before={} after={}", tag, fds_before, fds_after);
    assert_immediate_rebind(port, tag);
    println!("PASS full_inbox {}: res=Ok(true) dropped=8 fds_before={} fds_after={} wake_attempts=0",
        tag, fds_before, fds_after);
}

fn test_bind_regime(label: &str, bind_addr: &str, connect_addr: &str, gated: bool) {
    drain_seam::reset();
    let fds_before = count_fds();
    let stop = Arc::new(AtomicBool::new(false));
    let jh = spawn_server_addr(bind_addr, gated, default_limits(Duration::from_millis(500)), 0, stop.clone());
    thread::sleep(Duration::from_millis(15));
    send_ok_request(connect_addr, label);
    let t_stop = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let (res, _) = jh.join().unwrap();
    let elapsed_ms = t_stop.elapsed().as_millis();
    assert!(matches!(res, Ok(true)), "{}: expected Ok(true), got {:?}", label, res);
    assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "{}: joined", label);
    assert!(drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "{}: listener dropped", label);
    assert!(drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst), "{}: epfd dropped", label);
    assert_immediate_rebind_addr(bind_addr, label);
    assert!(count_fds() == fds_before, "{}: fd leak before={} after={}", label, fds_before, count_fds());
    println!("PASS bind_regime {} (bind={} connect={}): res=Ok(true) stop={}ms fds={}/{}",
        label, bind_addr, connect_addr, elapsed_ms, fds_before, count_fds());
}

fn test_parallel_listeners(port1: u16, port2: u16) {
    drain_seam::reset();
    let fds_before = count_fds();
    let stop1 = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::new(AtomicBool::new(false));
    let jh1 = spawn_server(port1, false, default_limits(Duration::from_millis(500)), 0, stop1.clone());
    let jh2 = spawn_server(port2, true, default_limits(Duration::from_millis(500)), 0, stop2.clone());
    thread::sleep(Duration::from_millis(20));
    send_ok_request(&format!("127.0.0.1:{}", port1), "parallel_1");
    send_ok_request(&format!("127.0.0.1:{}", port2), "parallel_2");
    // Stop listener 1 first; listener 2 must remain healthy and serving.
    stop1.store(true, Ordering::SeqCst);
    let (res1, _) = jh1.join().unwrap();
    assert!(matches!(res1, Ok(true)), "parallel_1: expected Ok(true), got {:?}", res1);
    assert_immediate_rebind(port1, "parallel_1");
    send_ok_request(&format!("127.0.0.1:{}", port2), "parallel_2_after_1_stopped");
    stop2.store(true, Ordering::SeqCst);
    let (res2, _) = jh2.join().unwrap();
    assert!(matches!(res2, Ok(true)), "parallel_2: expected Ok(true), got {:?}", res2);
    assert_immediate_rebind(port2, "parallel_2");
    let fds_after = count_fds();
    assert!(fds_after == fds_before, "parallel: fd leak before={} after={}", fds_before, fds_after);
    println!("PASS parallel_listeners ({}, {}): independent stop & rebind, fds={}/{}", port1, port2, fds_before, fds_after);
}

fn test_repeated_stop(port: u16) {
    drain_seam::reset();
    let fds_before = count_fds();
    let listener = TcpListener::bind(format!("127.0.0.1:{}", port)).unwrap();
    let (epfd, wake_fd) = listener::create_accept_watcher(&listener).unwrap();
    let inbox = listener::AcceptInbox::new(8);
    let accept_inbox = inbox.clone();
    let accept_wake = wake_fd.clone();
    let th = thread::Builder::new().spawn(move || {
        listener::accept_loop(listener, epfd, accept_wake, accept_inbox, 8);
    }).unwrap();
    let mut handle = listener::AcceptHandle::new(inbox, wake_fd, th);
    thread::sleep(Duration::from_millis(5));
    let d = Instant::now() + Duration::from_secs(1);
    assert!(handle.close_and_wake(d), "repeated_stop: first close");
    assert!(handle.close_and_wake(d), "repeated_stop: second close");
    assert!(handle.close_and_wake(d), "repeated_stop: third close");
    drop(handle);
    assert_immediate_rebind(port, "repeated_stop");
    let fds_after = count_fds();
    assert!(fds_after == fds_before, "repeated_stop: fd leak before={} after={}", fds_before, fds_after);
    println!("PASS repeated_stop: 3x idempotent close_and_wake, fds={}/{}", fds_before, fds_after);
}

fn test_restart_cycles(port: u16, cycles: usize) {
    drain_seam::reset();
    let fds_before = count_fds();
    let t0 = Instant::now();
    for i in 0..cycles {
        drain_seam::reset();
        let gated = (i & 1) == 1;
        let stop = Arc::new(AtomicBool::new(false));
        let jh = spawn_server(port, gated, default_limits(Duration::from_millis(500)), 0, stop.clone());
        // Exercise both active-request cycles and quiet (no-client) cycles.
        if (i % 3) != 0 {
            send_ok_request(&format!("127.0.0.1:{}", port), &format!("restart_{}", i));
        } else {
            thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::SeqCst);
        let (res, _) = jh.join().unwrap();
        assert!(matches!(res, Ok(true)), "restart_{} (gated={}): expected Ok(true), got {:?}", i, gated, res);
        assert!(drain_seam::ACCEPT_JOINED.load(Ordering::SeqCst), "restart_{}: joined", i);
        assert!(drain_seam::ACCEPT_LISTENER_DROPPED.load(Ordering::SeqCst), "restart_{}: listener dropped", i);
        assert!(drain_seam::ACCEPT_EPFD_DROPPED.load(Ordering::SeqCst), "restart_{}: epfd dropped", i);
        if (i + 1) % 25 == 0 {
            let fds_mid = count_fds();
            assert!(fds_mid == fds_before, "restart_{}: fd drift before={} mid={}", i, fds_before, fds_mid);
        }
    }
    let fds_after = count_fds();
    assert!(fds_after == fds_before, "restart_cycles: fd leak before={} after={}", fds_before, fds_after);
    assert_immediate_rebind(port, "restart_cycles");
    println!("PASS restart_cycles: {} consecutive bind/serve/stop cycles on port {} in {}ms, fds={}/{}",
        cycles, port, t0.elapsed().as_millis(), fds_before, fds_after);
}

fn bench_stop_wake_latency(port: u16, gated: bool, trials: usize) {
    let tag = if gated { "gated" } else { "ungated" };
    let mut samples_us: Vec<u64> = Vec::with_capacity(trials);
    for i in 0..trials {
        drain_seam::reset();
        let stop = Arc::new(AtomicBool::new(false));
        let jh = spawn_server(port, gated, default_limits(Duration::from_secs(1)), 0, stop.clone());
        send_ok_request(&format!("127.0.0.1:{}", port), "bench_stop");
        thread::sleep(Duration::from_millis(10 + (i as u64 % 10)));
        let t0 = Instant::now();
        stop.store(true, Ordering::SeqCst);
        let (res, _) = jh.join().unwrap();
        let elapsed_us = t0.elapsed().as_micros() as u64;
        assert!(matches!(res, Ok(true)), "bench_stop ({}): expected Ok(true), got {:?}", tag, res);
        samples_us.push(elapsed_us);
    }
    println!(
        "LATENCY stop_to_return {}: n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        tag,
        trials,
        pct_ms(&samples_us, 50, 100),
        pct_ms(&samples_us, 95, 100),
        pct_ms(&samples_us, 100, 100),
    );
}

fn bench_pure_close_and_wake_latency(port: u16, trials: usize) {
    let mut samples_us: Vec<u64> = Vec::with_capacity(trials);
    for _ in 0..trials {
        drain_seam::reset();
        let listener = TcpListener::bind(format!("127.0.0.1:{}", port)).unwrap();
        let (epfd, wake_fd) = listener::create_accept_watcher(&listener).unwrap();
        let inbox = listener::AcceptInbox::new(8);
        let accept_inbox = inbox.clone();
        let accept_wake = wake_fd.clone();
        let th = thread::Builder::new().spawn(move || {
            listener::accept_loop(listener, epfd, accept_wake, accept_inbox, 8);
        }).unwrap();
        let mut handle = listener::AcceptHandle::new(inbox, wake_fd, th);
        thread::sleep(Duration::from_millis(2));
        let t0 = Instant::now();
        let ok = handle.close_and_wake(Instant::now() + Duration::from_secs(1));
        let elapsed_us = t0.elapsed().as_micros() as u64;
        assert!(ok, "pure close_and_wake failed");
        samples_us.push(elapsed_us);
    }
    println!(
        "LATENCY pure_close_and_wake: n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        trials,
        pct_ms(&samples_us, 50, 100),
        pct_ms(&samples_us, 95, 100),
        pct_ms(&samples_us, 100, 100),
    );
}

pub fn run() {
    let base: u16 = std::env::var("PORT_BASE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(39221);
    let p_fault: u16 = base;
    let p_inbox: u16 = base + 1;
    let p_par1: u16 = base + 2;
    let p_par2: u16 = base + 3;
    let p_wild4: u16 = base + 4;
    let p_wild6: u16 = base + 5;
    let p_restart: u16 = base + 6;

    for gated in [false, true] {
        test_unavailable_wake(p_fault, gated);
        test_wake_timeout_bound(p_fault, gated, 60);
        test_wake_timeout_bound(p_fault, gated, 200);
        test_wake_eintr_and_eagain(p_fault, gated);
        test_zero_grace(p_fault, gated);
        test_quiet_server(p_fault, gated);
        test_delayed_exit_within_grace(p_fault, gated);
        test_delayed_exit_past_grace(p_fault, gated);
        test_remaining_grace_after_slow_conn(p_fault, gated);
        test_full_inbox_stop(p_inbox, gated);
    }

    test_exhausted_grace_gated(p_fault);
    test_bind_regime("ipv4_loopback", &format!("127.0.0.1:{}", p_fault), &format!("127.0.0.1:{}", p_fault), false);
    test_bind_regime("ipv4_wildcard", &format!("0.0.0.0:{}", p_wild4), &format!("127.0.0.1:{}", p_wild4), true);

    let ipv6_ok = TcpListener::bind(&format!("[::1]:{}", p_wild6)).map(|l| { drop(l); true }).unwrap_or(false);
    if ipv6_ok {
        test_bind_regime("ipv6_loopback", &format!("[::1]:{}", p_wild6), &format!("[::1]:{}", p_wild6), false);
        test_bind_regime("ipv6_wildcard", &format!("[::]:{}", p_wild6), &format!("[::1]:{}", p_wild6), true);
    } else {
        println!("SKIP ipv6_loopback/ipv6_wildcard: host does not support binding [::1]");
    }

    test_parallel_listeners(p_par1, p_par2);
    test_repeated_stop(p_fault);
    test_restart_cycles(p_restart, 100);

    bench_stop_wake_latency(p_restart, false, 20);
    bench_stop_wake_latency(p_restart, true, 20);
    bench_pure_close_and_wake_latency(p_restart, 20);
    println!("ALL drain accounting tests passed");
}
