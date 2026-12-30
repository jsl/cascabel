//! Operational conformance suite for `cascabel_production`.
//!
//! Runs standalone conformance checks by default, or acts as a supervised worker when
//! invoked with `--supervised-worker <journal_path>` (for `supervised_e2e.py`).

use cascabel::{Cx, Error, Method, Request, Response, Router};
use cascabel_deploy::{Cidr, Ipv4, LifecycleState, TrustedProxies, MAX_IN_FLIGHT_CAP};
use cascabel_observe_shell::{Check, Observe};
use cascabel_production::{
    resolve_request_origin, serve_production_tcp, serve_supervised_production, EffectiveScheme,
    PlanError, ProductionConfig, ProductionHooks, ProductionPlan, RestartPolicy, TransportMode,
};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

struct Runner {
    checks: usize,
    failed: usize,
}

impl Runner {
    fn new() -> Runner {
        Runner { checks: 0, failed: 0 }
    }

    fn check(&mut self, name: &str, ok: bool) {
        self.checks += 1;
        if !ok {
            self.failed += 1;
            eprintln!("FAIL: {}", name);
        }
    }
}

fn bind_port_in_range(start: u16, end: u16) -> (TcpListener, u16) {
    for port in start..=end {
        let addr = format!("127.0.0.1:{}", port);
        if let Ok(listener) = TcpListener::bind(addr.as_str()) {
            return (listener, port);
        }
    }
    panic!("no free port in {}..={}", start, end);
}

fn build_http_request(
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Vec<u8> {
    let mut raw = format!(
        "{} {} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n",
        method,
        path,
        body.len()
    );
    for (k, v) in headers {
        raw.push_str(&format!("{}: {}\r\n", k, v));
    }
    raw.push_str("\r\n");
    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn read_http_response(stream: &mut TcpStream) -> Option<(u16, String, Vec<u8>)> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        return None;
    }
    let marker = b"\r\n\r\n";
    let mut split = None;
    let mut i = 0;
    while i + 4 <= buf.len() {
        if &buf[i..i + 4] == marker {
            split = Some(i);
            break;
        }
        i += 1;
    }
    let head_end = split?;
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let first_line = head.lines().next()?;
    let mut parts = first_line.split_whitespace();
    let _ver = parts.next()?;
    let status = parts.next()?.parse::<u16>().ok()?;
    let body = buf[head_end + 4..].to_vec();
    Some((status, head, body))
}

fn send_raw(port: u16, raw: &[u8]) -> Option<(u16, String, Vec<u8>)> {
    let addr = format!("127.0.0.1:{}", port);
    let mut stream = TcpStream::connect(addr.as_str()).ok()?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    if stream.write_all(raw).is_err() {
        return None;
    }
    let _ = stream.flush();
    read_http_response(&mut stream)
}

fn http_get(port: u16, path: &str) -> (u16, String, Vec<u8>) {
    let raw = build_http_request("GET", path, &[], &[]);
    send_raw(port, &raw).expect("expected HTTP response for GET")
}

fn http_post(port: u16, path: &str, headers: &[(&str, &str)], body: &[u8]) -> (u16, String, Vec<u8>) {
    let raw = build_http_request("POST", path, headers, body);
    send_raw(port, &raw).expect("expected HTTP response for POST")
}

fn wait_until<F: Fn() -> bool>(cond: F, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(2));
    }
    cond()
}

// ---------------------------------------------------------------------------
// 1. ProductionPlan validation & deterministic manifest
// ---------------------------------------------------------------------------

fn expect_plan_err(r: &mut Runner, name: &str, cfg: ProductionConfig, expected: PlanError) {
    match ProductionPlan::validate(cfg) {
        Ok(_) => r.check(name, false),
        Err(e) => r.check(name, e == expected && !e.code().is_empty()),
    }
}

fn test_plan_validation_and_manifest(r: &mut Runner) {
    let valid_cfg = ProductionConfig::standard("127.0.0.1:39100");
    let plan = ProductionPlan::validate(valid_cfg.clone()).unwrap();
    r.check("valid plan transport", plan.transport() == TransportMode::PlainTcp);
    r.check("valid plan port", plan.bind_socket_addr().port() == 39100);
    r.check("valid plan workers", plan.worker_threads() == 4);

    let mut c = valid_cfg.clone();
    c.bind_addr = "not-an-addr".to_string();
    expect_plan_err(r, "bad bind_addr", c, PlanError::InvalidBindAddress);

    let mut c = valid_cfg.clone();
    c.max_connections = 0;
    expect_plan_err(r, "zero max_connections", c, PlanError::ZeroMaxConnections);

    let mut c = valid_cfg.clone();
    c.max_connections = (MAX_IN_FLIGHT_CAP as usize) + 1;
    expect_plan_err(r, "max_connections exceeds cap", c, PlanError::ConnectionsExceedCap);

    let mut c = valid_cfg.clone();
    c.max_per_peer_connections = 0;
    expect_plan_err(r, "zero per_peer", c, PlanError::ZeroPerPeerConnections);

    let mut c = valid_cfg.clone();
    c.max_per_peer_connections = c.max_connections + 1;
    expect_plan_err(r, "per_peer > max_connections", c, PlanError::PerPeerExceedsConnections);

    let mut c = valid_cfg.clone();
    c.max_tls_handshakes = 0;
    expect_plan_err(r, "zero handshakes", c, PlanError::ZeroHandshakes);

    let mut c = valid_cfg.clone();
    c.max_tls_handshakes = c.max_connections + 1;
    expect_plan_err(r, "handshakes > max_connections", c, PlanError::HandshakesExceedConnections);

    let mut c = valid_cfg.clone();
    c.max_request_bytes = 0;
    expect_plan_err(r, "zero max_request_bytes", c, PlanError::ZeroMaxRequestBytes);

    let mut c = valid_cfg.clone();
    c.max_aggregate_request_bytes = c.max_request_bytes - 1;
    expect_plan_err(r, "agg < max_request_bytes", c, PlanError::AggregateRequestBytesTooSmall);

    let mut c = valid_cfg.clone();
    c.max_response_bytes = 1023;
    expect_plan_err(r, "response_bytes < 1024", c, PlanError::ResponseBytesTooSmall);

    let mut c = valid_cfg.clone();
    c.worker_threads = 0;
    expect_plan_err(r, "zero worker_threads", c, PlanError::ZeroWorkerThreads);

    let mut c = valid_cfg.clone();
    c.max_pending_requests = 0;
    expect_plan_err(r, "zero pending_requests", c, PlanError::ZeroPendingRequests);

    let mut c = valid_cfg.clone();
    c.max_pending_requests = c.worker_threads - 1;
    expect_plan_err(r, "pending_requests < workers", c, PlanError::PendingRequestsLessThanWorkers);

    let mut c = valid_cfg.clone();
    c.max_pending_requests = (MAX_IN_FLIGHT_CAP as usize) + 1;
    expect_plan_err(r, "pending_requests > cap", c, PlanError::PendingRequestsExceedCap);

    let mut c = valid_cfg.clone();
    c.max_pending_bytes = 0;
    expect_plan_err(r, "zero pending_bytes", c, PlanError::ZeroPendingBytes);

    let mut c = valid_cfg.clone();
    c.max_pending_bytes = c.max_request_bytes - 1;
    expect_plan_err(r, "pending_bytes < max_request_bytes", c, PlanError::PendingBytesTooSmall);

    let mut c = valid_cfg.clone();
    c.max_db_conns = 0;
    expect_plan_err(r, "zero max_db_conns", c, PlanError::ZeroDbConns);

    let mut c = valid_cfg.clone();
    c.max_outbound_conns = 0;
    expect_plan_err(r, "zero max_outbound_conns", c, PlanError::ZeroOutboundConns);

    let mut c = valid_cfg.clone();
    c.max_stream_subscribers = 0;
    expect_plan_err(r, "zero max_stream_subscribers", c, PlanError::ZeroStreamSubscribers);

    let mut c = valid_cfg.clone();
    c.max_stream_subscribers = c.max_connections + 1;
    expect_plan_err(r, "streams > connections", c, PlanError::StreamSubscribersExceedConnections);

    let mut c = valid_cfg.clone();
    c.handshake_timeout_ms = 0;
    expect_plan_err(r, "zero handshake_timeout", c, PlanError::ZeroHandshakeTimeout);

    let mut c = valid_cfg.clone();
    c.read_timeout_ms = 0;
    expect_plan_err(r, "zero read_timeout", c, PlanError::ZeroReadTimeout);

    let mut c = valid_cfg.clone();
    c.handler_timeout_ms = 0;
    expect_plan_err(r, "zero handler_timeout", c, PlanError::ZeroHandlerTimeout);

    let mut c = valid_cfg.clone();
    c.drain_grace_ms = 0;
    expect_plan_err(r, "zero drain_grace", c, PlanError::ZeroDrainGrace);

    let mut c = valid_cfg.clone();
    c.restart_policy = RestartPolicy { max_restarts: 2, restart_window_ms: 0 };
    expect_plan_err(r, "zero restart_window", c, PlanError::ZeroRestartWindow);

    let mut c = valid_cfg.clone();
    c.readiness.livez_path = "livez".to_string();
    expect_plan_err(r, "invalid probe path", c, PlanError::InvalidProbePath);

    let mut c = valid_cfg.clone();
    c.readiness.readyz_path = c.readiness.livez_path.clone();
    expect_plan_err(r, "duplicate probe paths", c, PlanError::DuplicateProbePaths);

    let mut c = valid_cfg;
    c.readiness.fail_closed_on_drain = false;
    expect_plan_err(r, "drain must fail closed", c, PlanError::DrainMustFailClosed);

    // Deterministic manifest lines + JSON parseable by cascabel_json::decode.
    let plan2 = ProductionPlan::validate(ProductionConfig::standard("127.0.0.1:39100")).unwrap();
    r.check("manifest_lines deterministic", plan.manifest_lines() == plan2.manifest_lines());
    let json1 = plan.manifest_json();
    let json2 = plan2.manifest_json();
    r.check("manifest_json deterministic", json1 == json2);
    r.check("manifest_json decodes cleanly", cascabel_json::decode(&json1).is_ok());
    let json_text = plan.manifest_json_string();
    r.check("manifest_json has schema", json_text.contains("cascabel-production-plan/1"));
    r.check("manifest_json has max_per_peer_connections", json_text.contains("max_per_peer_connections"));
}

// ---------------------------------------------------------------------------
// 2. RequestOrigin spoof-proof resolution
// ---------------------------------------------------------------------------

fn test_request_origin(r: &mut Runner) {
    let mut proxies = TrustedProxies::loopback();
    proxies.add_cidr(Cidr::from_octets(10, 0, 0, 0, 8).ok().unwrap()).ok().unwrap();

    let untrusted: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 44));
    let spoof_req = Request::new(Method::Get, "/items")
        .with_header("Host", "app.local")
        .with_header("X-Forwarded-For", "203.0.113.10")
        .with_header("X-Forwarded-Proto", "https")
        .with_header("X-Forwarded-Host", "evil.example");
    let origin_untrusted = resolve_request_origin(&proxies, untrusted, &spoof_req, false);
    r.check("untrusted via_trusted_proxy false", !origin_untrusted.via_trusted_proxy());
    r.check("untrusted keeps transport_peer", origin_untrusted.transport_peer() == untrusted);
    r.check("untrusted resolved_client == peer", origin_untrusted.resolved_client() == untrusted);
    r.check("untrusted scheme Http", origin_untrusted.effective_scheme() == EffectiveScheme::Http);
    r.check("untrusted host ignores XFH", origin_untrusted.effective_host() == Some("app.local"));

    let origin_tls = resolve_request_origin(&proxies, untrusted, &spoof_req, true);
    r.check("untrusted TLS scheme Https", origin_tls.effective_scheme() == EffectiveScheme::Https);
    r.check("untrusted TLS still untrusted", !origin_tls.via_trusted_proxy());

    let loopback: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let proxy_req = Request::new(Method::Get, "/app")
        .with_header("Host", "127.0.0.1:39100")
        .with_header("X-Forwarded-For", "198.51.100.1, 203.0.113.8, 10.2.3.4")
        .with_header("X-Forwarded-Proto", "HTTPS")
        .with_header("X-Forwarded-Host", "app.example.com:8443");
    let origin_trusted = resolve_request_origin(&proxies, loopback, &proxy_req, false);
    r.check("trusted via_trusted_proxy true", origin_trusted.via_trusted_proxy());
    r.check("trusted preserves transport_peer", origin_trusted.transport_peer() == loopback);
    r.check(
        "trusted resolves rightmost untrusted client",
        origin_trusted.resolved_client() == IpAddr::V4(Ipv4Addr::new(203, 0, 113, 8)),
    );
    r.check("trusted effective_scheme Https", origin_trusted.effective_scheme() == EffectiveScheme::Https);
    r.check(
        "trusted effective_host",
        origin_trusted.effective_host() == Some("app.example.com:8443"),
    );
    r.check(
        "trusted origin_url",
        origin_trusted.origin_url().as_deref() == Some("https://app.example.com:8443"),
    );

    // Duplicate X-Forwarded-Host / X-Forwarded-Proto from trusted proxy fails closed.
    let dup_req = Request::new(Method::Get, "/app")
        .with_header("Host", "127.0.0.1:39100")
        .with_header("X-Forwarded-Proto", "https")
        .with_header("X-Forwarded-Proto", "http")
        .with_header("X-Forwarded-Host", "a.example")
        .with_header("X-Forwarded-Host", "b.example");
    let origin_dup = resolve_request_origin(&proxies, loopback, &dup_req, false);
    r.check("dup XFP fails closed to Http", !origin_dup.is_https());
    r.check("dup XFH fails closed to None", origin_dup.effective_host().is_none());

    // IPv4-mapped IPv6 trusted peer.
    let mapped_loopback: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
    let origin_mapped = resolve_request_origin(&proxies, mapped_loopback, &proxy_req, false);
    r.check("mapped loopback trusted", origin_mapped.via_trusted_proxy());
    r.check(
        "mapped loopback resolved_client",
        origin_mapped.resolved_client() == IpAddr::V4(Ipv4Addr::new(203, 0, 113, 8)),
    );
}

// ---------------------------------------------------------------------------
// 3. Live loopback bounded TCP, probes, per-peer cap, byte budget, drain, replay
// ---------------------------------------------------------------------------

static DEPS_OK: AtomicBool = AtomicBool::new(true);
fn check_deps_probe() -> bool {
    DEPS_OK.load(Ordering::SeqCst)
}

struct LiveApp {
    slow_started: AtomicBool,
    slow_release: AtomicBool,
    hits: AtomicUsize,
    commit_release: AtomicBool,
    commit_runs: AtomicUsize,
    commit_writes: AtomicUsize,
    commit_done: AtomicUsize,
    journal: String,
}

fn slow_handler(_: &Cx, app: &LiveApp) -> Result<Response, Error> {
    app.slow_started.store(true, Ordering::SeqCst);
    let _ = wait_until(|| app.slow_release.load(Ordering::SeqCst), 2000);
    Ok(Response::new(200).body(b"slow-done".to_vec()))
}

/// The first commit writes the journal and then stays in the handler until the test releases it,
/// so its client always gets the deadline's 504, however long the disk takes.
fn commit_handler(cx: &Cx, app: &LiveApp) -> Result<Response, Error> {
    app.commit_runs.fetch_add(1, Ordering::SeqCst);
    if cx.header("Idempotency-Key") != Some("k1") {
        return Ok(Response::new(400));
    }
    if let Ok(existing) = std::fs::read(&app.journal) {
        return Ok(Response::new(if existing == cx.request().body { 200 } else { 409 })
            .body(existing));
    }
    let tmp = format!("{}.tmp", app.journal);
    let mut f = std::fs::File::create(&tmp).unwrap();
    f.write_all(&cx.request().body).unwrap();
    f.sync_all().unwrap();
    std::fs::rename(&tmp, &app.journal).unwrap();
    app.commit_writes.fetch_add(1, Ordering::SeqCst);
    let _ = wait_until(|| app.commit_release.load(Ordering::SeqCst), 10_000);
    app.commit_done.fetch_add(1, Ordering::SeqCst);
    Ok(Response::new(201).body(cx.request().body.clone()))
}

fn test_live_loopback_and_drain(r: &mut Runner, scratch: &str) {
    let journal = format!("{}/live_journal", scratch);
    let _ = std::fs::remove_file(&journal);
    DEPS_OK.store(true, Ordering::SeqCst);

    let (listener, port) = bind_port_in_range(39100, 39149);
    let mut cfg = ProductionConfig::standard(&format!("127.0.0.1:{}", port));
    cfg.max_connections = 6;
    cfg.max_per_peer_connections = 3;
    cfg.max_tls_handshakes = 3;
    cfg.max_request_bytes = 2048;
    cfg.max_aggregate_request_bytes = 2600;
    cfg.max_response_bytes = 4096;
    cfg.worker_threads = 1;
    cfg.max_pending_requests = 2;
    cfg.max_pending_bytes = 2600;
    cfg.max_stream_subscribers = 2;
    cfg.handshake_timeout_ms = 500;
    cfg.read_timeout_ms = 1500;
    cfg.handler_timeout_ms = 1000;
    cfg.drain_grace_ms = 1500;
    let plan = ProductionPlan::validate(cfg).unwrap();

    let mut obs = Observe::new(32);
    let health = Arc::new(
        obs.health(&[(Check { name: "deps", critical: true }, check_deps_probe)])
            .ok()
            .unwrap(),
    );

    let state = Arc::new(LiveApp {
        slow_started: AtomicBool::new(false),
        slow_release: AtomicBool::new(false),
        hits: AtomicUsize::new(0),
        commit_release: AtomicBool::new(false),
        commit_runs: AtomicUsize::new(0),
        commit_writes: AtomicUsize::new(0),
        commit_done: AtomicUsize::new(0),
        journal: journal.clone(),
    });
    let state_ref = state.clone();

    let router = Router::<Arc<LiveApp>>::public()
        .public_get("/ok", |_, _| Ok(Response::new(200).body(b"ok".to_vec())))
        .public_get("/slow", |cx, app| slow_handler(cx, app))
        .public_get("/hit", |_, app| {
            app.hits.fetch_add(1, Ordering::SeqCst);
            Ok(Response::new(200))
        })
        .public_post("/echo", |cx, _| {
            Ok(Response::new(200).body(cx.request().body.clone()))
        })
        .public_post("/hold", |cx, app| slow_handler(cx, app))
        .public_post("/commit", |cx, app| commit_handler(cx, app))
        .build()
        .unwrap();

    let coord = plan.drain_coordinator();
    let ready_flag = Arc::new(AtomicBool::new(false));
    let ready_clone = ready_flag.clone();
    let hooks = ProductionHooks::new().with_on_ready(move |_| {
        ready_clone.store(true, Ordering::SeqCst);
    });

    let plan_clone = plan.clone();
    let coord_srv = coord.clone();
    let server_handle = thread::spawn(move || {
        serve_production_tcp(
            &plan_clone,
            listener,
            router,
            state_ref,
            coord_srv,
            Some(health),
            hooks,
        )
    });

    r.check("server became ready", wait_until(|| ready_flag.load(Ordering::SeqCst), 2000));

    // 1. /livez & /readyz
    let (st, hdrs, _) = http_get(port, "/livez");
    r.check("GET /livez 200", st == 200 && hdrs.to_ascii_lowercase().contains("no-store"));
    let (st, _, _) = http_get(port, "/readyz");
    r.check("GET /readyz 200", st == 200);

    DEPS_OK.store(false, Ordering::SeqCst);
    let (st, _, _) = http_get(port, "/readyz");
    r.check("unhealthy critical dep -> /readyz 503", st == 503);
    let (st, _, _) = http_get(port, "/livez");
    r.check("unhealthy dep -> /livez still 200", st == 200);
    DEPS_OK.store(true, Ordering::SeqCst);
    let (st, _, _) = http_get(port, "/readyz");
    r.check("healthy again -> /readyz 200", st == 200);

    // 2. Per-peer cap (max_per_peer_connections = 3)
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).unwrap());
    }
    thread::sleep(Duration::from_millis(30));
    let extra_raw = build_http_request("GET", "/livez", &[], &[]);
    let extra = send_raw(port, &extra_raw);
    r.check("per-peer cap rejects 4th connection", extra.is_none());
    drop(held);
    thread::sleep(Duration::from_millis(40));
    let (st, _, _) = http_get(port, "/livez");
    r.check("after releasing peer slots, /livez 200", st == 200);

    // 3. Per-request limit (413) & aggregate request-byte budget (503)
    let big_body = vec![b'a'; 2100];
    let (st, _, _) = http_post(port, "/echo", &[], &big_body);
    r.check("oversized single request -> 413", st == 413);

    state.slow_started.store(false, Ordering::SeqCst);
    state.slow_release.store(false, Ordering::SeqCst);
    let hold_body = vec![b'b'; 1500];
    let hold_thread = thread::spawn(move || http_post(port, "/hold", &[], &hold_body));
    r.check("hold request started", wait_until(|| state.slow_started.load(Ordering::SeqCst), 1000));

    // 1500 (held) + 1500 (second) > 2600 (max_aggregate_request_bytes) -> 503
    let (st, _, _) = http_post(port, "/echo", &[], &vec![b'c'; 1500]);
    r.check("aggregate request-byte budget exceeded -> 503", st == 503);
    state.slow_release.store(true, Ordering::SeqCst);
    let (st_hold, _, _) = hold_thread.join().unwrap();
    r.check("held request completes", st_hold == 200 || st_hold == 504);

    //Wait for worker slot to be free cleanly.
    thread::sleep(Duration::from_millis(20));

    // 4. Overload rejection (503) & queued disconnect retirement (Guarantee #3)
    state.slow_started.store(false, Ordering::SeqCst);
    state.slow_release.store(false, Ordering::SeqCst);
    state.hits.store(0, Ordering::SeqCst);

    let slow_t = thread::spawn(move || http_get(port, "/slow"));
    r.check("slow_t started", wait_until(|| state.slow_started.load(Ordering::SeqCst), 1000));

    // 2nd slot (queued in Dispatch, since max_pending_requests = 2) -> disconnect before starting
    let mut queued_sock = TcpStream::connect(format!("127.0.0.1:{}", port).as_str()).unwrap();
    queued_sock
        .write_all(&build_http_request("GET", "/hit", &[], &[]))
        .unwrap();
    thread::sleep(Duration::from_millis(30));

    // 3rd request hits full queue (2/2) -> 503
    let (st, _, _) = http_get(port, "/ok");
    r.check("overload queue full -> 503", st == 503);

    // Drop queued connection before slow_t finishes
    drop(queued_sock);
    thread::sleep(Duration::from_millis(30));
    state.slow_release.store(true, Ordering::SeqCst);
    let (st_slow, _, _) = slow_t.join().unwrap();
    r.check("slow_t returned 200", st_slow == 200);
    thread::sleep(Duration::from_millis(20));
    r.check(
        "disconnected queued request retired without execution",
        state.hits.load(Ordering::SeqCst) == 0,
    );

    // 5. Running write timeout (504) & idempotent replay safety (Guarantees #4 & #5)
    let commit_start = Instant::now();
    let (st, _, _) = http_post(port, "/commit", &[("Idempotency-Key", "k1")], b"alpha");
    let commit_ms = commit_start.elapsed().as_millis() as u64;
    r.check("slow commit timed out client side -> 504", st == 504);
    // The handler is held, so the status alone would accept any deadline: check the time as well.
    println!("  504 after {} ms (handler_timeout_ms is 1000)", commit_ms);
    r.check("504 comes at handler_timeout_ms", (1000..1100).contains(&commit_ms));
    // The one worker is busy until the timed-out handler returns. A request sent before that waits
    // in the queue and can reach its own deadline, so wait for the handler, not for a time.
    state.commit_release.store(true, Ordering::SeqCst);
    r.check(
        "timed-out commit still finishes",
        wait_until(|| state.commit_done.load(Ordering::SeqCst) == 1, 10_000),
    );
    let (st, _, body) = http_post(port, "/commit", &[("Idempotency-Key", "k1")], b"alpha");
    r.check("idempotent replay returns 200 alpha", st == 200 && body == b"alpha");
    let (st, _, _) = http_post(port, "/commit", &[("Idempotency-Key", "k1")], b"beta");
    r.check("conflicting idempotent body returns 409", st == 409);
    r.check(
        "three commit requests: three handler runs, one write",
        state.commit_runs.load(Ordering::SeqCst) == 3
            && state.commit_writes.load(Ordering::SeqCst) == 1,
    );

    // 6. Graceful drain: /readyz flips 503 immediately while in-flight finishes, exits < drain_grace_ms
    state.slow_started.store(false, Ordering::SeqCst);
    state.slow_release.store(false, Ordering::SeqCst);
    let drain_slow_t = thread::spawn(move || http_get(port, "/slow"));
    r.check(
        "in-flight request started before drain",
        wait_until(|| state.slow_started.load(Ordering::SeqCst), 1000),
    );

    let drain_start = Instant::now();
    coord.begin_drain();
    let admit_refused = match coord.admit() {
        Some(t) => {
            coord.finish(t);
            false
        }
        None => true,
    };
    r.check("admission closed monotonically", admit_refused);
    r.check("mark_ready cannot revive draining", !coord.mark_ready());

    // /readyz over live TCP flips 503 while in-flight request is still running!
    let (st_rz, _, _) = http_get(port, "/readyz");
    r.check("live /readyz flips 503 during drain", st_rz == 503);
    let (st_lz, _, _) = http_get(port, "/livez");
    r.check("live /livez stays 200 during drain", st_lz == 200);
    let (st_new, _, _) = http_get(port, "/hit");
    r.check("new app work during drain -> 503", st_new == 503);

    // Release in-flight request and verify clean exit within drain_grace_ms.
    state.slow_release.store(true, Ordering::SeqCst);
    let (st_in_flight, _, body_in_flight) = drain_slow_t.join().unwrap();
    r.check(
        "in-flight request finishes 200",
        st_in_flight == 200 && body_in_flight == b"slow-done",
    );

    let drained = server_handle.join().unwrap().unwrap();
    let elapsed_ms = drain_start.elapsed().as_millis() as u64;
    r.check("graceful drain returned Ok(true)", drained);
    r.check("graceful drain finished before drain_grace_ms", elapsed_ms < 1200);
    r.check("post-drain state Stopped", coord.state() == LifecycleState::Stopped);
    r.check("post-drain /livez 503", coord.livez().status == 503);
    r.check("new /hit never ran during drain", state.hits.load(Ordering::SeqCst) == 0);
}

fn test_forced_drain_upper_bound(r: &mut Runner) {
    let (listener, port) = bind_port_in_range(39150, 39179);
    let mut cfg = ProductionConfig::standard(&format!("127.0.0.1:{}", port));
    cfg.worker_threads = 1;
    cfg.max_pending_requests = 2;
    cfg.max_connections = 4;
    cfg.max_per_peer_connections = 4;
    cfg.max_tls_handshakes = 2;
    cfg.max_stream_subscribers = 1;
    cfg.handler_timeout_ms = 1000;
    cfg.read_timeout_ms = 1000;
    cfg.drain_grace_ms = 80;
    let plan = ProductionPlan::validate(cfg).unwrap();

    let started = Arc::new(AtomicBool::new(false));
    let started_h = started.clone();
    let router = Router::<Arc<AtomicBool>>::public()
        .public_get("/stuck", |_, flag| {
            flag.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(450));
            Ok(Response::new(200))
        })
        .build()
        .unwrap();

    let coord = plan.drain_coordinator();
    let ready = Arc::new(AtomicBool::new(false));
    let ready_c = ready.clone();
    let hooks = ProductionHooks::new().with_on_ready(move |_| {
        ready_c.store(true, Ordering::SeqCst);
    });

    let plan_c = plan.clone();
    let coord_c = coord.clone();
    let srv = thread::spawn(move || {
        serve_production_tcp(&plan_c, listener, router, started_h, coord_c, None, hooks)
    });
    r.check("forced drain server ready", wait_until(|| ready.load(Ordering::SeqCst), 2000));

    let client = thread::spawn(move || send_raw(port, &build_http_request("GET", "/stuck", &[], &[])));
    r.check("stuck handler started", wait_until(|| started.load(Ordering::SeqCst), 1000));

    let t0 = Instant::now();
    coord.begin_drain();
    let drained = srv.join().unwrap().unwrap();
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    r.check("forced drain returns Ok(false)", !drained);
    r.check("forced drain bounded by drain_grace_ms", elapsed_ms < 350);
    let _ = client.join();
}

// ---------------------------------------------------------------------------
// Supervised worker mode (--supervised-worker <journal_path>)
// ---------------------------------------------------------------------------

fn run_supervised_worker(journal: String) -> io::Result<()> {
    let mut cfg = ProductionConfig::standard("127.0.0.1:0");
    cfg.max_connections = 16;
    cfg.max_per_peer_connections = 8;
    cfg.max_tls_handshakes = 4;
    cfg.worker_threads = 2;
    cfg.max_pending_requests = 8;
    cfg.max_stream_subscribers = 2;
    cfg.handler_timeout_ms = 500;
    cfg.read_timeout_ms = 1000;
    cfg.drain_grace_ms = 1000;
    let plan = ProductionPlan::validate(cfg).map_err(|e| io::Error::other(e.code()))?;
    let coord = plan.drain_coordinator();

    unsafe {
        serve_supervised_production(
            &plan,
            coord,
            move || {
                let router = Router::<String>::public()
                    .public_get("/state", |_, path| {
                        let bytes = std::fs::read(path).unwrap_or_default();
                        Ok(Response::new(200).body(bytes))
                    })
                    .public_post("/commit", |cx, path| {
                        if let Ok(existing) = std::fs::read(path.as_str()) {
                            return Ok(Response::new(if existing == cx.request().body {
                                200
                            } else {
                                409
                            })
                            .body(existing));
                        }
                        let tmp = format!("{}.tmp", path);
                        let mut f = std::fs::File::create(&tmp).unwrap();
                        f.write_all(&cx.request().body).unwrap();
                        f.sync_all().unwrap();
                        std::fs::rename(&tmp, path.as_str()).unwrap();
                        Ok(Response::new(201).body(cx.request().body.clone()))
                    })
                    .public_post("/crash", |_, _| std::process::exit(17))
                    .build()
                    .unwrap();
                Ok((router, journal))
            },
            None,
            true,
            Some,
        )
    }
}

fn run_stdin_drain_worker(port: u16) -> io::Result<()> {
    let mut cfg = ProductionConfig::standard(&format!("127.0.0.1:{}", port));
    cfg.max_connections = 8;
    cfg.max_per_peer_connections = 4;
    cfg.max_tls_handshakes = 2;
    cfg.worker_threads = 1;
    cfg.max_pending_requests = 4;
    cfg.max_stream_subscribers = 1;
    cfg.drain_grace_ms = 500;
    let plan = ProductionPlan::validate(cfg).map_err(|e| io::Error::other(e.code()))?;
    let coord = plan.drain_coordinator();
    let listener = TcpListener::bind(plan.bind_socket_addr())?;
    let router = Router::<()>::public()
        .public_get("/ok", |_, _| Ok(Response::new(200)))
        .build()
        .unwrap();
    let hooks = ProductionHooks::new()
        .with_stdin_drain(true)
        .with_on_ready(|p| {
            println!("READY {}", p);
        });
    let drained = serve_production_tcp(&plan, listener, router, (), coord, None, hooks)?;
    if drained {
        Ok(())
    } else {
        Err(io::Error::other("stdin drain expired"))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--supervised-worker" {
        if let Err(e) = run_supervised_worker(args[2].clone()) {
            eprintln!("supervised worker error: {}", e);
            std::process::exit(1);
        }
        return;
    }
    if args.len() >= 3 && args[1] == "--stdin-drain-worker" {
        let port = args[2].parse::<u16>().expect("valid port");
        if let Err(e) = run_stdin_drain_worker(port) {
            eprintln!("stdin drain worker error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    let scratch = format!("prod-conformance-{}", std::process::id());
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();

    let mut r = Runner::new();
    test_plan_validation_and_manifest(&mut r);
    test_request_origin(&mut r);
    test_live_loopback_and_drain(&mut r, &scratch);
    test_forced_drain_upper_bound(&mut r);

    let _ = std::fs::remove_dir_all(&scratch);
    println!("production conformance: {} checks, {} failed", r.checks, r.failed);
    if r.failed != 0 {
        std::process::exit(1);
    }
}
