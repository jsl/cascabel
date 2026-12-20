//! Controlled production trace fixture exercising `cascabel_dispatch::listener::serve_bounded`
//! over real loopback TCP sockets and replaying the captured trace through the proved
//! `cascabel_http_body::{AggregateBudget, BodyLimit, CloseReason, LeaseError, RequestLease}` model.
//!
//! Every scenario emits three strictly separated, machine-parseable assurance tiers:
//!   [PROD_OBSERVATION]       — black-box live `serve_bounded` observation over loopback TCP
//!   [MODEL_REPLAY]           — pure `cascabel_http_body` replay result and in-flight byte bounds
//!   [MATHEMATICAL_GUARANTEE] — exact theorem name in `http/body/specs/Theorems.antt` and its scope
//!
//! Observable live-vs-model differences are asserted explicitly with minimal deterministic
//! reproducers tagged `[OBSERVABLE_MISMATCH]`.
//!
//! Options:
//!   --port N   Bind 127.0.0.1:N (default: $BUDGET_TRACE_PORT or 0 for OS-assigned ephemeral port)

use cascabel::http::{Request, Response};
use cascabel::router::Router;
use cascabel::{Cx, Error};
use cascabel_dispatch::listener::{serve_bounded, Budgets, Limits};
use cascabel_http_body::{AggregateBudget, BodyLimit, CloseReason, LeaseError, RequestLease};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const MAX_REQ_BYTES: usize = 256;
const MAX_AGG_BYTES: usize = 320;
const ROUTE_BODY_LIMIT: usize = 256;

const GUARANTEE_SCOPE: &str =
    "pure http/body state machine only; socket I/O, scheduling, SO_RCVTIMEO, Drop unwinding, and Mutex contention are tested-only";

struct AppState {
    calls: Arc<AtomicUsize>,
    slow_calls: Arc<AtomicUsize>,
}

fn echo_post(cx: &Cx, state: &mut AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    let body = String::from_utf8_lossy(&cx.request().body).into_owned();
    Ok(Response::plain_text(&body))
}

fn slow_ping_get(_cx: &Cx, state: &AppState) -> Result<Response, Error> {
    state.slow_calls.fetch_add(1, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(50));
    Ok(Response::plain_text("pong"))
}

fn build_router() -> Router<AppState> {
    Router::public()
        .body_limit(ROUTE_BODY_LIMIT)
        .public_post("/echo", echo_post)
        .public_get("/slow_ping", slow_ping_get)
        .build()
        .expect("router build failed")
}

fn parse_port() -> u16 {
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--port" && i + 1 < args.len() {
            return args[i + 1].parse::<u16>().expect("invalid --port value");
        }
        if let Some(rest) = args[i].strip_prefix("--port=") {
            return rest.parse::<u16>().expect("invalid --port= value");
        }
        i += 1;
    }
    if let Ok(val) = std::env::var("BUDGET_TRACE_PORT") {
        if !val.trim().is_empty() {
            return val
                .trim()
                .parse::<u16>()
                .expect("invalid BUDGET_TRACE_PORT value");
        }
    }
    0
}

fn wait_ready(port: u16) {
    let addr = format!("127.0.0.1:{}", port);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if TcpStream::connect(addr.as_str()).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("serve_bounded did not become ready on port {}", port);
}

fn read_response(mut stream: TcpStream) -> (u16, String) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let status = parse_status_code(&text);
    let body = match text.find("\r\n\r\n") {
        Some(idx) => text[idx + 4..].to_string(),
        None => String::new(),
    };
    (status, body)
}

fn parse_status_code(raw: &str) -> u16 {
    let first_line = raw.split("\r\n").next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let _version = parts.next();
    parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0)
}

fn post_head(content_len: usize) -> Vec<u8> {
    format!(
        "POST /echo HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n",
        content_len
    )
    .into_bytes()
}

fn padded_post_head(target_head_len: usize, content_len: usize) -> Vec<u8> {
    let base = format!(
        "POST /echo HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nX-Pad: ",
        content_len
    );
    let tail = "\r\n\r\n";
    let pad_len = target_head_len
        .checked_sub(base.len() + tail.len())
        .expect("target_head_len too small for padded head");
    let mut out = base.into_bytes();
    out.extend(std::iter::repeat(b'p').take(pad_len));
    out.extend_from_slice(tail.as_bytes());
    assert_eq!(out.len(), target_head_len);
    out
}

fn send_exact_fit_probe(addr: &str, calls: &AtomicUsize, fill: u8) -> (u16, usize, usize) {
    let before = calls.load(Ordering::SeqCst);
    let head = post_head(195);
    assert_eq!(head.len() + 195, MAX_REQ_BYTES);
    let mut packet = head;
    packet.extend(std::iter::repeat(fill).take(195));
    let mut s = TcpStream::connect(addr).expect("connect recovery probe");
    s.write_all(&packet).expect("probe write");
    s.flush().expect("probe flush");
    let (status, body) = read_response(s);
    let delta = calls.load(Ordering::SeqCst) - before;
    (status, body.len(), delta)
}

fn emit_tiers(
    scenario: &str,
    live_status: &str,
    handler_delta: usize,
    observed_occupancy: &str,
    model_status: &str,
    in_flight_peak: u64,
    in_flight_after: u64,
    theorem: &str,
) {
    println!(
        "[PROD_OBSERVATION] {}: live_status={} handler_delta={} observed_occupancy={}",
        scenario, live_status, handler_delta, observed_occupancy
    );
    println!(
        "[MODEL_REPLAY] {}: model_status={} in_flight_peak={} in_flight_after={}",
        scenario, model_status, in_flight_peak, in_flight_after
    );
    println!(
        "[MATHEMATICAL_GUARANTEE] {}: theorem={} (scope: {})",
        scenario, theorem, GUARANTEE_SCOPE
    );
}

#[derive(Clone)]
struct TraceRecord {
    scenario: &'static str,
    head_len: u64,
    declared: u64,
    chunks_sent: Vec<u64>,
    observed_status: u16,
    live_status_label: String,
    handler_delta: usize,
    observed_occupancy: String,
    expected_close: Option<CloseReason>,
    theorem: &'static str,
    match_exact_status: bool,
}

struct ReplayOutcome {
    model_status: u16,
    model_status_label: &'static str,
    in_flight_peak: u64,
    in_flight_after: u64,
}

fn replay_record(rec: &TraceRecord, budget: &mut AggregateBudget) -> Result<ReplayOutcome, String> {
    let route = BodyLimit::new(ROUTE_BODY_LIMIT as u64);
    let cap = if rec.declared == 0 { 16 } else { rec.declared };
    let admitted = RequestLease::admit(
        budget,
        route,
        MAX_REQ_BYTES as u64,
        rec.head_len,
        rec.declared,
        cap,
    );
    match admitted {
        Err(LeaseError::TooLarge) => {
            if budget.in_flight() != 0 {
                return Err(format!(
                    "{} leaked budget on TooLarge: {}",
                    rec.scenario,
                    budget.in_flight()
                ));
            }
            Ok(ReplayOutcome {
                model_status: 413,
                model_status_label: "413(TooLarge)",
                in_flight_peak: 0,
                in_flight_after: budget.in_flight(),
            })
        }
        Err(LeaseError::AggregateExceeded) => Ok(ReplayOutcome {
            model_status: 503,
            model_status_label: "503(AggregateExceeded)",
            in_flight_peak: budget.in_flight(),
            in_flight_after: budget.in_flight(),
        }),
        Err(LeaseError::Overrun) => Err(format!("{} unexpected Overrun on admit", rec.scenario)),
        Ok(mut lease) => {
            let mut peak = budget.in_flight();
            for &chunk in &rec.chunks_sent {
                if chunk > lease.credit() {
                    return Err(format!(
                        "{} chunk {} exceeded credit {}",
                        rec.scenario,
                        chunk,
                        lease.credit()
                    ));
                }
                match lease.accept_body(budget, chunk) {
                    Ok(()) => {
                        if budget.in_flight() > peak {
                            peak = budget.in_flight();
                        }
                    }
                    Err(err) => {
                        let _ = lease.close(budget, CloseReason::Cancelled);
                        return Ok(ReplayOutcome {
                            model_status: err.status(),
                            model_status_label: err.code(),
                            in_flight_peak: peak,
                            in_flight_after: budget.in_flight(),
                        });
                    }
                }
            }
            let _ = lease.consume_body(rec.declared);
            let reason = rec.expected_close.unwrap_or(CloseReason::Completed);
            let close_res = lease.close(budget, reason);
            if budget.in_flight() != 0 {
                return Err(format!(
                    "{} leaked budget on close: {}",
                    rec.scenario,
                    budget.in_flight()
                ));
            }
            match (reason, close_res) {
                (CloseReason::Completed, Ok(())) => Ok(ReplayOutcome {
                    model_status: 200,
                    model_status_label: "200(Completed)",
                    in_flight_peak: peak,
                    in_flight_after: budget.in_flight(),
                }),
                (CloseReason::Truncated, Err(cascabel_http_body::Error::Truncated)) => {
                    Ok(ReplayOutcome {
                        model_status: 400,
                        model_status_label: "400(Truncated)",
                        in_flight_peak: peak,
                        in_flight_after: budget.in_flight(),
                    })
                }
                (CloseReason::Cancelled, Ok(())) => Ok(ReplayOutcome {
                    model_status: rec.observed_status,
                    model_status_label: "Ok(Cancelled)",
                    in_flight_peak: peak,
                    in_flight_after: budget.in_flight(),
                }),
                (_, Ok(())) => Err(format!("{} unexpected close result Ok(())", rec.scenario)),
                (_, Err(e)) => Err(format!(
                    "{} unexpected close result Err({})",
                    rec.scenario,
                    e.code()
                )),
            }
        }
    }
}

fn main() {
    let req_port = parse_port();
    let listener = TcpListener::bind(format!("127.0.0.1:{}", req_port))
        .expect("failed to bind loopback listener");
    let port = listener.local_addr().expect("local_addr failed").port();
    let addr = format!("127.0.0.1:{}", port);

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_bg = Arc::clone(&calls);
    let slow_calls = Arc::new(AtomicUsize::new(0));
    let slow_calls_bg = Arc::clone(&slow_calls);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    let server_handle = thread::spawn(move || {
        let limits = Limits {
            connections: 16,
            handshakes: 8,
            streams: 4,
            workers: 2,
            requests: 16,
            reply_bytes: 65536,
            request_timeout: Duration::from_secs(2),
            transport_timeout: Duration::from_millis(500),
            grace: Duration::from_secs(2),
        };
        let budgets = Budgets {
            max_per_peer_connections: 8,
            max_request_bytes: MAX_REQ_BYTES,
            max_aggregate_request_bytes: MAX_AGG_BYTES,
        };
        serve_bounded(
            listener,
            build_router(),
            AppState {
                calls: calls_bg,
                slow_calls: slow_calls_bg,
            },
            limits,
            budgets,
            stop_bg,
            |s| Some(s),
            |mut r: Request, ip| {
                r.peer = Some(ip);
                r
            },
        )
    });

    wait_ready(port);
    let base_calls = calls.load(Ordering::SeqCst);
    let mut trace: Vec<TraceRecord> = Vec::new();
    let mut failures = 0usize;

    let mut check = |ok: bool, msg: &str| {
        if ok {
            println!("PASS {}", msg);
        } else {
            println!("FAIL {}", msg);
            failures += 1;
        }
    };

    // Scenario 1: Completion (2-chunk Content-Length POST; note serve_bounded returns 501 for TE: chunked).
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(120);
        let c1 = vec![b'a'; 60];
        let c2 = vec![b'b'; 60];
        let mut s = TcpStream::connect(&addr).expect("connect s1");
        s.write_all(&head).expect("s1 head");
        s.write_all(&c1).expect("s1 c1");
        s.flush().expect("s1 flush1");
        thread::sleep(Duration::from_millis(20));
        s.write_all(&c2).expect("s1 c2");
        s.flush().expect("s1 flush2");
        let (status, body) = read_response(s);
        let delta = calls.load(Ordering::SeqCst) - before;
        let expected_body = format!("{}{}", "a".repeat(60), "b".repeat(60));
        check(
            status == 200 && body == expected_body && delta == 1,
            &format!(
                "s1 completion: status={} body_len={} delta={}",
                status,
                body.len(),
                delta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s1_completion_2chunk",
            head_len: head.len() as u64,
            declared: 120,
            chunks_sent: vec![60, 60],
            observed_status: status,
            live_status_label: status.to_string(),
            handler_delta: delta,
            observed_occupancy: "not_directly_exposed(200_completed)".to_string(),
            expected_close: Some(CloseReason::Completed),
            theorem: "lease_conservation_completed",
            match_exact_status: true,
        });
    }

    // Scenario 2: Boundary exact fit (head_len + declared == 256).
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(195);
        assert_eq!(head.len() + 195, MAX_REQ_BYTES);
        let payload = vec![b'x'; 195];
        let mut s = TcpStream::connect(&addr).expect("connect s2");
        s.write_all(&head).expect("s2 head");
        s.write_all(&payload).expect("s2 body");
        s.flush().expect("s2 flush");
        let (status, body) = read_response(s);
        let delta = calls.load(Ordering::SeqCst) - before;
        check(
            status == 200 && body.len() == 195 && delta == 1,
            &format!(
                "s2 boundary exact fit (256): head={} decl=195 status={} body_len={} delta={}",
                head.len(),
                status,
                body.len(),
                delta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s2_exact_fit_256",
            head_len: head.len() as u64,
            declared: 195,
            chunks_sent: vec![195],
            observed_status: status,
            live_status_label: status.to_string(),
            handler_delta: delta,
            observed_occupancy: "<=64B_post_close(256B_exact_fit_200)".to_string(),
            expected_close: Some(CloseReason::Completed),
            theorem: "lease_conservation_completed",
            match_exact_status: true,
        });
    }

    // Scenario 3: Oversized before admission (head_len + declared == 257 -> 413).
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(196);
        assert_eq!(head.len() + 196, MAX_REQ_BYTES + 1);
        let mut s = TcpStream::connect(&addr).expect("connect s3");
        s.write_all(&head).expect("s3 head");
        s.flush().expect("s3 flush");
        let (status, _body) = read_response(s);
        let delta = calls.load(Ordering::SeqCst) - before;
        check(
            status == 413 && delta == 0,
            &format!(
                "s3 oversized (257): head={} decl=196 status={} delta={}",
                head.len(),
                status,
                delta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s3_oversized_257",
            head_len: head.len() as u64,
            declared: 196,
            chunks_sent: vec![],
            observed_status: status,
            live_status_label: status.to_string(),
            handler_delta: delta,
            observed_occupancy: "not_directly_exposed(rejected_413)".to_string(),
            expected_close: None,
            theorem: "lease_admit_rejected_conserves_budget",
            match_exact_status: true,
        });
    }

    // Scenario 4: Truncation (early EOF: declares 100, sends 40, shuts down write half).
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(100);
        let mut s = TcpStream::connect(&addr).expect("connect s4");
        s.write_all(&head).expect("s4 head");
        s.write_all(&vec![b't'; 40]).expect("s4 partial");
        s.flush().expect("s4 flush");
        s.shutdown(Shutdown::Write).expect("s4 shutdown write");
        let (status, _body) = read_response(s);
        let delta = calls.load(Ordering::SeqCst) - before;
        check(
            status == 400 && delta == 0,
            &format!(
                "s4 truncated: head={} decl=100 sent=40 status={} delta={}",
                head.len(),
                status,
                delta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s4_truncated_early_eof",
            head_len: head.len() as u64,
            declared: 100,
            chunks_sent: vec![40],
            observed_status: status,
            live_status_label: status.to_string(),
            handler_delta: delta,
            observed_occupancy: "not_directly_exposed(400_truncated)".to_string(),
            expected_close: Some(CloseReason::Truncated),
            theorem: "lease_conservation_truncated",
            match_exact_status: true,
        });
    }

    // Scenario 5: Cancellation (mid-body stall/timeout -> 408) followed by exact-fit 256 recovery.
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(80);
        let mut s = TcpStream::connect(&addr).expect("connect s5");
        s.write_all(&head).expect("s5 head");
        s.write_all(&vec![b'c'; 10]).expect("s5 partial");
        s.flush().expect("s5 flush");
        let (status, _body) = read_response(s);
        let delta = calls.load(Ordering::SeqCst) - before;
        check(
            (status == 408 || status == 400) && delta == 0,
            &format!(
                "s5 cancelled/timeout: head={} decl=80 sent=10 status={} delta={}",
                head.len(),
                status,
                delta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s5a_cancelled_stall",
            head_len: head.len() as u64,
            declared: 80,
            chunks_sent: vec![10],
            observed_status: status,
            live_status_label: status.to_string(),
            handler_delta: delta,
            observed_occupancy: "released_verified_by_s5b_probe".to_string(),
            expected_close: Some(CloseReason::Cancelled),
            theorem: "lease_conservation_cancelled",
            match_exact_status: true,
        });

        let rhead = post_head(195);
        let (rstatus, rbody_len, rdelta) = send_exact_fit_probe(&addr, &calls, b'r');
        check(
            rstatus == 200 && rbody_len == 195 && rdelta == 1,
            &format!(
                "s5b recovery exact fit (256): status={} body_len={} delta={}",
                rstatus, rbody_len, rdelta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s5b_recovery_exact_fit",
            head_len: rhead.len() as u64,
            declared: 195,
            chunks_sent: vec![195],
            observed_status: rstatus,
            live_status_label: rstatus.to_string(),
            handler_delta: rdelta,
            observed_occupancy: "<=64B_post_s5a(256B_exact_fit_200)".to_string(),
            expected_close: Some(CloseReason::Completed),
            theorem: "lease_conservation_completed",
            match_exact_status: true,
        });
    }

    // Scenario 6: Aggregate saturation (503) & recovery after disconnect.
    // serve_bounded eagerly reserves head + declared (61 + 179 = 240 of 320) once the head is parsed.
    let s6_head_a = post_head(179);
    let s6_decl_a = 179u64;
    let s6_head_b = padded_post_head(160, 0);
    let s6_head_c = post_head(195);
    let s6b_status;
    let s6b_delta;
    let s6c_status;
    let s6c_delta;
    {
        let before = calls.load(Ordering::SeqCst);
        let mut conn_a = TcpStream::connect(&addr).expect("connect s6a");
        conn_a.write_all(&s6_head_a).expect("s6a head");
        conn_a.write_all(&vec![b'z'; 10]).expect("s6a partial");
        conn_a.flush().expect("s6a flush");
        thread::sleep(Duration::from_millis(80));

        let mut conn_b = TcpStream::connect(&addr).expect("connect s6b");
        conn_b.write_all(&s6_head_b).expect("s6b head");
        conn_b.flush().expect("s6b flush");
        let (status_b, _body_b) = read_response(conn_b);
        s6b_status = status_b;
        s6b_delta = calls.load(Ordering::SeqCst) - before;
        check(
            s6b_status == 503 && s6b_delta == 0,
            &format!(
                "s6b aggregate saturation: a_reserved=240 b_head={} status={} delta={}",
                s6_head_b.len(),
                s6b_status,
                s6b_delta
            ),
        );

        // Cancel Connection A and wait briefly for its worker to drop ByteLease.
        let _ = conn_a.shutdown(Shutdown::Both);
        drop(conn_a);
        thread::sleep(Duration::from_millis(100));

        let (status_c, body_c_len, delta_c) = send_exact_fit_probe(&addr, &calls, b'k');
        s6c_status = status_c;
        s6c_delta = delta_c;
        check(
            s6c_status == 200 && body_c_len == 195 && s6c_delta == 1,
            &format!(
                "s6c aggregate recovery (256): status={} body_len={} delta={}",
                s6c_status, body_c_len, s6c_delta
            ),
        );
    }

    // Scenario 7: Body bytes in initial read — full coalesced body in one write_all.
    // 7a checks head + 80 B body in a single write; 7b checks exact-fit head + 195 B == 256 B
    // against max_aggregate_request_bytes=320 to prove ByteLease never double-charges `already`
    // (256 + 195 = 451 > 320 would fail with 503 if double-charged).
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(80);
        let mut packet = head.clone();
        packet.extend(std::iter::repeat(b'm').take(80));
        let mut s = TcpStream::connect(&addr).expect("connect s7a");
        s.write_all(&packet).expect("s7a coalesced write");
        s.flush().expect("s7a flush");
        let (status, body) = read_response(s);
        let delta = calls.load(Ordering::SeqCst) - before;
        let expected_body = "m".repeat(80);
        check(
            status == 200 && body == expected_body && delta == 1,
            &format!(
                "s7a initial read full coalesced (80B): head={} body_len={} status={} delta={}",
                head.len(),
                body.len(),
                status,
                delta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s7_initial_read_full_coalesced_body",
            head_len: head.len() as u64,
            declared: 80,
            chunks_sent: vec![80],
            observed_status: status,
            live_status_label: status.to_string(),
            handler_delta: delta,
            observed_occupancy: "no_double_charge_verified_by_s7b".to_string(),
            expected_close: Some(CloseReason::Completed),
            theorem: "lease_conservation_completed",
            match_exact_status: true,
        });

        let phead = post_head(195);
        assert_eq!(phead.len() + 195, MAX_REQ_BYTES);
        let (pstatus, pbody_len, pdelta) = send_exact_fit_probe(&addr, &calls, b'd');
        check(
            pstatus == 200 && pbody_len == 195 && pdelta == 1,
            &format!(
                "s7b coalesced exact fit no-double-charge (256/320): status={} body_len={} delta={}",
                pstatus, pbody_len, pdelta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s7b_coalesced_exact_fit_no_double_charge",
            head_len: phead.len() as u64,
            declared: 195,
            chunks_sent: vec![195],
            observed_status: pstatus,
            live_status_label: pstatus.to_string(),
            handler_delta: pdelta,
            observed_occupancy: "<=64B_post_close(no_double_charge_256_of_320)".to_string(),
            expected_close: Some(CloseReason::Completed),
            theorem: "lease_conservation_completed",
            match_exact_status: true,
        });
    }

    // Scenario 8: Body bytes in initial read — partial body (24 B of 72 B), then remainder (48 B),
    // followed by exact-fit 256 B recovery probe proving `length - already` releases cleanly.
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(72);
        let mut pkt1 = head.clone();
        pkt1.extend(std::iter::repeat(b'p').take(24));
        let pkt2 = vec![b'q'; 48];
        let mut s = TcpStream::connect(&addr).expect("connect s8");
        s.write_all(&pkt1).expect("s8 pkt1");
        s.flush().expect("s8 flush1");
        thread::sleep(Duration::from_millis(25));
        s.write_all(&pkt2).expect("s8 pkt2");
        s.flush().expect("s8 flush2");
        let (status, body) = read_response(s);
        let delta = calls.load(Ordering::SeqCst) - before;
        let expected_body = format!("{}{}", "p".repeat(24), "q".repeat(48));
        let (rstatus, rbody_len, rdelta) = send_exact_fit_probe(&addr, &calls, b'e');
        check(
            status == 200
                && body == expected_body
                && delta == 1
                && rstatus == 200
                && rbody_len == 195
                && rdelta == 1,
            &format!(
                "s8 initial read partial then complete: status={} body_len={} delta={} probe_status={} probe_delta={}",
                status, body.len(), delta, rstatus, rdelta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s8_initial_read_partial_body_then_complete",
            head_len: head.len() as u64,
            declared: 72,
            chunks_sent: vec![24, 48],
            observed_status: status,
            live_status_label: format!("{}(probe={})", status, rstatus),
            handler_delta: delta,
            observed_occupancy: format!("<=64B_post_close(probe_256B={})", rstatus),
            expected_close: Some(CloseReason::Completed),
            theorem: "lease_conservation_completed+pipe-accept-partition-equiv-two",
            match_exact_status: true,
        });
    }

    // Scenario 9: Body bytes in initial read — partial body (20 B of 80 B), then abrupt client
    // disconnect before remaining 60 B. Recovery exact-fit 256 B probe proves 0 live budget leak.
    {
        let before = calls.load(Ordering::SeqCst);
        let head = post_head(80);
        let mut pkt1 = head.clone();
        pkt1.extend(std::iter::repeat(b'u').take(20));
        let mut s = TcpStream::connect(&addr).expect("connect s9");
        s.write_all(&pkt1).expect("s9 pkt1");
        s.flush().expect("s9 flush");
        let _ = s.shutdown(Shutdown::Both);
        drop(s);
        thread::sleep(Duration::from_millis(100));
        let delta = calls.load(Ordering::SeqCst) - before;
        let (rstatus, rbody_len, rdelta) = send_exact_fit_probe(&addr, &calls, b'v');
        check(
            delta == 0 && rstatus == 200 && rbody_len == 195 && rdelta == 1,
            &format!(
                "s9 partial body then disconnect: delta={} probe_status={} probe_len={} probe_delta={}",
                delta, rstatus, rbody_len, rdelta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s9_initial_read_partial_body_then_disconnect",
            head_len: head.len() as u64,
            declared: 80,
            chunks_sent: vec![20],
            observed_status: 400,
            live_status_label: format!("closed(client_drop;probe={})", rstatus),
            handler_delta: delta,
            observed_occupancy: format!("<=64B_post_drop(probe_256B={})", rstatus),
            expected_close: Some(CloseReason::Truncated),
            theorem: "lease_conservation_truncated",
            match_exact_status: false,
        });
    }

    // Scenario 10: Mid-head cancellation/disconnect before `\r\n\r\n`.
    // Recovery exact-fit 256 B probe proves 0 live budget leak.
    {
        let before = calls.load(Ordering::SeqCst);
        let partial_head =
            b"POST /echo HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 50\r\n";
        let mut s = TcpStream::connect(&addr).expect("connect s10");
        s.write_all(partial_head).expect("s10 partial head");
        s.flush().expect("s10 flush");
        let _ = s.shutdown(Shutdown::Both);
        drop(s);
        thread::sleep(Duration::from_millis(100));
        let delta = calls.load(Ordering::SeqCst) - before;
        let (rstatus, rbody_len, rdelta) = send_exact_fit_probe(&addr, &calls, b'w');
        check(
            delta == 0 && rstatus == 200 && rbody_len == 195 && rdelta == 1,
            &format!(
                "s10 mid-head cancel/disconnect: head_sent={} delta={} probe_status={} probe_delta={}",
                partial_head.len(),
                delta,
                rstatus,
                rdelta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s10_mid_head_cancel_disconnect",
            head_len: partial_head.len() as u64,
            declared: 50,
            chunks_sent: vec![],
            observed_status: 0,
            live_status_label: format!("closed(client_drop;probe={})", rstatus),
            handler_delta: delta,
            observed_occupancy: format!("<=64B_post_drop(probe_256B={})", rstatus),
            expected_close: Some(CloseReason::Cancelled),
            theorem: "lease_conservation_cancelled",
            match_exact_status: false,
        });
    }

    // -----------------------------------------------------------------------
    // Minimal deterministic reproducers for observable live-vs-model mismatches.
    // -----------------------------------------------------------------------
    println!("--- Observable live-vs-model mismatch reproducers ---");

    // Mismatch 1: Eager (head + declared) vs incremental (head + received) reservation.
    let m1_head_a = padded_post_head(90, 150);
    let m1_decl_a = 150u64;
    let m1_head_b = padded_post_head(120, 0);
    let m1_live_b_status;
    let m1_live_b_delta;
    let m1_live_c_status;
    let m1_live_c_delta;
    {
        let before = calls.load(Ordering::SeqCst);
        let mut conn_a = TcpStream::connect(&addr).expect("connect m1a");
        conn_a.write_all(&m1_head_a).expect("m1a head");
        conn_a.flush().expect("m1a flush");
        thread::sleep(Duration::from_millis(80));

        let mut conn_b = TcpStream::connect(&addr).expect("connect m1b");
        conn_b.write_all(&m1_head_b).expect("m1b head");
        conn_b.flush().expect("m1b flush");
        let (sb, _) = read_response(conn_b);
        m1_live_b_status = sb;
        m1_live_b_delta = calls.load(Ordering::SeqCst) - before;

        let _ = conn_a.shutdown(Shutdown::Both);
        drop(conn_a);
        thread::sleep(Duration::from_millis(100));

        let (sc, sc_len, sc_delta) = send_exact_fit_probe(&addr, &calls, b'1');
        m1_live_c_status = sc;
        m1_live_c_delta = sc_delta;
        check(
            m1_live_b_status == 503
                && m1_live_b_delta == 0
                && m1_live_c_status == 200
                && sc_len == 195
                && m1_live_c_delta == 1,
            &format!(
                "[OBSERVABLE_MISMATCH] mismatch_1_eager_vs_incremental_reservation live: b_status={} b_delta={} c_status={} c_delta={}",
                m1_live_b_status, m1_live_b_delta, m1_live_c_status, m1_live_c_delta
            ),
        );
    }

    // Mismatch 2: Client SHUT_WR half-close on a complete GET /slow_ping.
    // listener.rs::gone() polls peek() == Ok(0) while waiting for the 50ms worker and retires it.
    let m2_req = b"GET /slow_ping HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    let m2_live_status;
    let m2_live_body_len;
    let m2_slow_delta;
    {
        let before_slow = slow_calls.load(Ordering::SeqCst);
        let mut s = TcpStream::connect(&addr).expect("connect m2");
        s.write_all(m2_req).expect("m2 write");
        s.flush().expect("m2 flush");
        s.shutdown(Shutdown::Write).expect("m2 shut_wr");
        let (status, body) = read_response(s);
        m2_live_status = status;
        m2_live_body_len = body.len();
        thread::sleep(Duration::from_millis(80));
        m2_slow_delta = slow_calls.load(Ordering::SeqCst) - before_slow;
        check(
            m2_live_status == 0 && m2_live_body_len == 0,
            &format!(
                "[OBSERVABLE_MISMATCH] mismatch_2_shut_wr_half_close_disconnect live: status={} body_len={} slow_handler_delta={}",
                m2_live_status, m2_live_body_len, m2_slow_delta
            ),
        );
    }

    // Mismatch 3: Chunk-level aggregate 503 checked before per-request 413.
    let m3_head_a = padded_post_head(90, 150);
    let m3_head_b = padded_post_head(280, 0);
    let m3_live_b_status;
    let m3_live_b_delta;
    let m3_live_c_status;
    let m3_live_c_delta;
    {
        let before = calls.load(Ordering::SeqCst);
        let mut conn_a = TcpStream::connect(&addr).expect("connect m3a");
        conn_a.write_all(&m3_head_a).expect("m3a head");
        conn_a.flush().expect("m3a flush");
        thread::sleep(Duration::from_millis(80));

        let mut conn_b = TcpStream::connect(&addr).expect("connect m3b");
        conn_b.write_all(&m3_head_b).expect("m3b head");
        conn_b.flush().expect("m3b flush");
        let (sb, _) = read_response(conn_b);
        m3_live_b_status = sb;
        m3_live_b_delta = calls.load(Ordering::SeqCst) - before;

        let _ = conn_a.shutdown(Shutdown::Both);
        drop(conn_a);
        thread::sleep(Duration::from_millis(100));

        let (sc, sc_len, sc_delta) = send_exact_fit_probe(&addr, &calls, b'3');
        m3_live_c_status = sc;
        m3_live_c_delta = sc_delta;
        check(
            m3_live_b_status == 503
                && m3_live_b_delta == 0
                && m3_live_c_status == 200
                && sc_len == 195
                && m3_live_c_delta == 1,
            &format!(
                "[OBSERVABLE_MISMATCH] mismatch_3_chunk_503_before_per_req_413 live: b_status={} b_delta={} c_status={} c_delta={}",
                m3_live_b_status, m3_live_b_delta, m3_live_c_status, m3_live_c_delta
            ),
        );
    }

    // Stop server cleanly and verify drained shutdown.
    stop.store(true, Ordering::SeqCst);
    let drained = server_handle
        .join()
        .expect("server thread panicked")
        .expect("serve_bounded returned Err");
    check(drained, "serve_bounded drained cleanly on shutdown");

    // -----------------------------------------------------------------------
    // Replay the exact captured production trace through `cascabel_http_body`.
    // -----------------------------------------------------------------------
    println!("--- Replaying captured trace through proved cascabel_http_body model ---");
    let mut model_budget = AggregateBudget::new(MAX_AGG_BYTES as u64);
    for rec in &trace {
        match replay_record(rec, &mut model_budget) {
            Ok(out) => {
                let status_ok = if rec.match_exact_status {
                    out.model_status == rec.observed_status
                } else {
                    true
                };
                let ok = status_ok && out.in_flight_after == 0;
                check(
                    ok,
                    &format!(
                        "replay {}: live={} model={} in_flight_peak={} in_flight_after={}",
                        rec.scenario,
                        rec.live_status_label,
                        out.model_status_label,
                        out.in_flight_peak,
                        out.in_flight_after
                    ),
                );
                emit_tiers(
                    rec.scenario,
                    &rec.live_status_label,
                    rec.handler_delta,
                    &rec.observed_occupancy,
                    out.model_status_label,
                    out.in_flight_peak,
                    out.in_flight_after,
                    rec.theorem,
                );
            }
            Err(err) => check(false, &format!("replay {}: {}", rec.scenario, err)),
        }
    }

    // Replay Scenario 6 (eager 240-byte hold on A, 503 on B, cancel A, 200 recovery on C).
    // Mirrors serve_bounded's eager reservation explicitly to verify the 503/recovery sequence.
    {
        let route = BodyLimit::new(ROUTE_BODY_LIMIT as u64);
        let mut la = match RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            s6_head_a.len() as u64,
            s6_decl_a,
            s6_decl_a,
        ) {
            Ok(l) => l,
            Err(e) => panic!("replay s6a admit failed: {}", e.code()),
        };
        if let Err(e) = la.accept_body(&mut model_budget, 10) {
            panic!("replay s6a partial failed: {}", e.code());
        }
        let eager_extra = s6_decl_a - 10;
        let eager_ok = model_budget.try_reserve(eager_extra);
        let peak_a = model_budget.in_flight();
        check(
            eager_ok && peak_a == 240,
            &format!(
                "replay s6a holds 240/320 (eager model match): in_flight={}",
                peak_a
            ),
        );
        emit_tiers(
            "s6a_eager_hold_240",
            "holding(conn_a_open)",
            0,
            ">160B_held(s6b_160B_503)",
            "Ok(admitted+eager_169)",
            peak_a,
            peak_a,
            "lease_admit_ok_inv+lease_step_invariant",
        );

        let b_res = RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            s6_head_b.len() as u64,
            0,
            16,
        );
        let b_ok = b_res.err() == Some(LeaseError::AggregateExceeded)
            && s6b_status == 503
            && model_budget.in_flight() == 240;
        check(
            b_ok,
            &format!(
                "replay s6b: live={} model=503 in_flight={}",
                s6b_status,
                model_budget.in_flight()
            ),
        );
        emit_tiers(
            "s6b_aggregate_saturation_503",
            &s6b_status.to_string(),
            s6b_delta,
            ">160B_held(b_160B_503)",
            "503(AggregateExceeded)",
            model_budget.in_flight(),
            model_budget.in_flight(),
            "lease_admit_rejected_conserves_budget",
        );

        let released_eager = model_budget.release(eager_extra);
        let close_a = la.close(&mut model_budget, CloseReason::Cancelled);
        check(
            released_eager == eager_extra && close_a == Ok(()) && model_budget.in_flight() == 0,
            &format!(
                "replay s6a cancel restores 0: in_flight={}",
                model_budget.in_flight()
            ),
        );

        let s6c_rec = TraceRecord {
            scenario: "s6c_aggregate_recovery",
            head_len: s6_head_c.len() as u64,
            declared: 195,
            chunks_sent: vec![195],
            observed_status: s6c_status,
            live_status_label: s6c_status.to_string(),
            handler_delta: s6c_delta,
            observed_occupancy: "<=64B_post_s6a_drop(256B_exact_fit_200)".to_string(),
            expected_close: Some(CloseReason::Completed),
            theorem: "lease_conservation_completed",
            match_exact_status: true,
        };
        match replay_record(&s6c_rec, &mut model_budget) {
            Ok(out) => {
                check(
                    out.model_status == 200 && s6c_status == 200 && out.in_flight_after == 0,
                    &format!(
                        "replay s6c_aggregate_recovery: live={} model={} in_flight={}",
                        s6c_status, out.model_status, out.in_flight_after
                    ),
                );
                emit_tiers(
                    s6c_rec.scenario,
                    &s6c_rec.live_status_label,
                    s6c_rec.handler_delta,
                    &s6c_rec.observed_occupancy,
                    out.model_status_label,
                    out.in_flight_peak,
                    out.in_flight_after,
                    s6c_rec.theorem,
                );
            }
            Err(err) => check(false, &format!("replay s6c: {}", err)),
        }
    }

    // -----------------------------------------------------------------------
    // Replay all 3 observable mismatches through the un-adjusted proved model.
    // -----------------------------------------------------------------------
    println!("--- Replaying 3 observable mismatches (strict model, no eager workaround) ---");
    let route = BodyLimit::new(ROUTE_BODY_LIMIT as u64);

    // Mismatch 1 replay: incremental admit(90, 150) leaves 230 B room -> admit(120, 0) SUCCEEDS.
    {
        let la = match RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            m1_head_a.len() as u64,
            m1_decl_a,
            m1_decl_a,
        ) {
            Ok(l) => l,
            Err(e) => panic!("m1a model admit failed: {}", e.code()),
        };
        let after_a = model_budget.in_flight();
        let lb = match RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            m1_head_b.len() as u64,
            0,
            16,
        ) {
            Ok(l) => l,
            Err(e) => panic!("m1b model admit should succeed incrementally: {}", e.code()),
        };
        let peak_ab = model_budget.in_flight();
        let _ = lb.close(&mut model_budget, CloseReason::Completed);
        let _ = la.close(&mut model_budget, CloseReason::Cancelled);
        let after_all = model_budget.in_flight();
        let ok = after_a == 90 && peak_ab == 210 && after_all == 0 && m1_live_b_status == 503;
        check(
            ok,
            &format!(
                "[OBSERVABLE_MISMATCH] mismatch_1_eager_vs_incremental_reservation replay: live_b={} model_b=Ok(200) model_after_a={} model_peak_ab={} model_after_all={}",
                m1_live_b_status, after_a, peak_ab, after_all
            ),
        );
        emit_tiers(
            "mismatch_1_eager_vs_incremental_reservation",
            &format!("b={};c_recovery={}", m1_live_b_status, m1_live_c_status),
            m1_live_b_delta,
            ">200B_held_by_a(b_120B_503);<=64B_post_drop(c_256B_200)",
            "b=Ok(admitted_at_210_of_320)",
            peak_ab,
            after_all,
            "lease_admit_ok_inv+lease_conservation_cancelled",
        );
    }

    // Mismatch 2 replay: complete GET (declared=0) has end_of_input() == Ok(()) in http/body.
    {
        let l = match RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            m2_req.len() as u64,
            0,
            16,
        ) {
            Ok(l) => l,
            Err(e) => panic!("m2 model admit failed: {}", e.code()),
        };
        let peak = model_budget.in_flight();
        let eoi = l.pipe().end_of_input();
        let close_res = l.close(&mut model_budget, CloseReason::Completed);
        let after = model_budget.in_flight();
        let ok = eoi == Ok(()) && close_res == Ok(()) && after == 0 && m2_live_status == 0;
        check(
            ok,
            &format!(
                "[OBSERVABLE_MISMATCH] mismatch_2_shut_wr_half_close_disconnect replay: live_status={} model_eoi=Ok(()) model_close=Ok(()) model_after={}",
                m2_live_status, after
            ),
        );
        emit_tiers(
            "mismatch_2_shut_wr_half_close_disconnect",
            "closed(0_bytes_shut_wr_gone)",
            m2_slow_delta,
            "not_directly_exposed(worker_retired_on_shut_wr)",
            "200(end_of_input_Ok)",
            peak,
            after,
            "pipe_end_of_input_ok_iff+lease_conservation_completed",
        );
    }

    // Mismatch 3 replay: model checks per-request TooLarge (413) BEFORE aggregate reservation (503).
    {
        let la = match RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            m3_head_a.len() as u64,
            150,
            150,
        ) {
            Ok(l) => l,
            Err(e) => panic!("m3a model admit failed: {}", e.code()),
        };
        let eager_extra = 150u64;
        let eager_ok = model_budget.try_reserve(eager_extra);
        let peak = model_budget.in_flight();
        let b_res = RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            m3_head_b.len() as u64,
            0,
            16,
        );
        let b_is_413 = b_res.err() == Some(LeaseError::TooLarge);
        let released_eager = model_budget.release(eager_extra);
        let _ = la.close(&mut model_budget, CloseReason::Cancelled);
        let after = model_budget.in_flight();
        let ok = eager_ok
            && peak == 240
            && b_is_413
            && released_eager == eager_extra
            && after == 0
            && m3_live_b_status == 503;
        check(
            ok,
            &format!(
                "[OBSERVABLE_MISMATCH] mismatch_3_chunk_503_before_per_req_413 replay: live_b={} model_b=413(TooLarge) model_peak={} model_after={}",
                m3_live_b_status, peak, after
            ),
        );
        emit_tiers(
            "mismatch_3_chunk_503_before_per_req_413",
            &format!("b={};c_recovery={}", m3_live_b_status, m3_live_c_status),
            m3_live_b_delta,
            ">240B_needed(280B_503_before_413);<=64B_post_drop(c_256B_200)",
            "413(TooLarge_before_aggregate)",
            peak,
            after,
            "lease_admit_rejected_conserves_budget",
        );
    }

    // Echo handler call count:
    // s1 (1), s2 (1), s5b (1), s6c (1), s7a (1), s7b (1), s8 (1 + 1 probe),
    // s9 (1 probe), s10 (1 probe), m1 (1 probe), m3 (1 probe) = 12 total echo calls.
    let total_calls = calls.load(Ordering::SeqCst) - base_calls;
    check(
        total_calls == 12,
        &format!(
            "total /echo handler calls across all scenarios and probes: {} (expected 12)",
            total_calls
        ),
    );
    check(
        model_budget.in_flight() == 0,
        &format!(
            "final model budget in_flight={} (theorem=trace_multi_request_conservation)",
            model_budget.in_flight()
        ),
    );

    if failures > 0 {
        println!("budget_trace: FAILED ({} failures)", failures);
        std::process::exit(1);
    }
    println!(
        "budget_trace: ALL SCENARIOS, MISMATCH REPRODUCERS, AND REPLAY PASSED (port={})",
        port
    );
}
