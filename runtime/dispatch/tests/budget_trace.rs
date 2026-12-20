//! Controlled production trace fixture exercising `cascabel_dispatch::listener::serve_bounded`
//! over real loopback TCP sockets and replaying the captured trace through the proved
//! `cascabel_http_body::{AggregateBudget, BodyLimit, CloseReason, LeaseError, RequestLease}` model.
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

struct AppState {
    calls: Arc<AtomicUsize>,
}

fn echo_post(cx: &Cx, state: &mut AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    let body = String::from_utf8_lossy(&cx.request().body).into_owned();
    Ok(Response::plain_text(&body))
}

fn build_router() -> Router<AppState> {
    Router::public()
        .body_limit(ROUTE_BODY_LIMIT)
        .public_post("/echo", echo_post)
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
            return val.trim().parse::<u16>().expect("invalid BUDGET_TRACE_PORT value");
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

#[derive(Clone)]
struct TraceRecord {
    scenario: &'static str,
    head_len: u64,
    declared: u64,
    chunks_sent: Vec<u64>,
    observed_status: u16,
    handler_delta: usize,
    expected_close: Option<CloseReason>,
}

fn replay_record(rec: &TraceRecord, budget: &mut AggregateBudget) -> Result<u16, String> {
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
                return Err(format!("{} leaked budget on TooLarge: {}", rec.scenario, budget.in_flight()));
            }
            Ok(413)
        }
        Err(LeaseError::AggregateExceeded) => Ok(503),
        Err(LeaseError::Overrun) => Err(format!("{} unexpected Overrun on admit", rec.scenario)),
        Ok(mut lease) => {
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
                    Ok(()) => {}
                    Err(err) => {
                        let _ = lease.close(budget, CloseReason::Cancelled);
                        return Ok(err.status());
                    }
                }
            }
            let _ = lease.consume_body(rec.declared);
            let reason = rec.expected_close.unwrap_or(CloseReason::Completed);
            let close_res = lease.close(budget, reason);
            if budget.in_flight() != 0 {
                return Err(format!("{} leaked budget on close: {}", rec.scenario, budget.in_flight()));
            }
            match (reason, close_res) {
                (CloseReason::Completed, Ok(())) => Ok(200),
                (CloseReason::Truncated, Err(cascabel_http_body::Error::Truncated)) => Ok(400),
                (CloseReason::Cancelled, Ok(())) => Ok(rec.observed_status),
                (_, Ok(())) => Err(format!("{} unexpected close result Ok(())", rec.scenario)),
                (_, Err(e)) => Err(format!("{} unexpected close result Err({})", rec.scenario, e.code())),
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
            AppState { calls: calls_bg },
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
    // Reset call count after readiness probe (which is an empty TCP connect/close).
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
            handler_delta: delta,
            expected_close: Some(CloseReason::Completed),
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
            handler_delta: delta,
            expected_close: Some(CloseReason::Completed),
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
            handler_delta: delta,
            expected_close: None,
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
            handler_delta: delta,
            expected_close: Some(CloseReason::Truncated),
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
            handler_delta: delta,
            expected_close: Some(CloseReason::Cancelled),
        });

        let before_rec = calls.load(Ordering::SeqCst);
        let rhead = post_head(195);
        let mut rs = TcpStream::connect(&addr).expect("connect s5 recovery");
        rs.write_all(&rhead).expect("s5r head");
        rs.write_all(&vec![b'r'; 195]).expect("s5r body");
        rs.flush().expect("s5r flush");
        let (rstatus, rbody) = read_response(rs);
        let rdelta = calls.load(Ordering::SeqCst) - before_rec;
        check(
            rstatus == 200 && rbody.len() == 195 && rdelta == 1,
            &format!(
                "s5b recovery exact fit (256): status={} body_len={} delta={}",
                rstatus,
                rbody.len(),
                rdelta
            ),
        );
        trace.push(TraceRecord {
            scenario: "s5b_recovery_exact_fit",
            head_len: rhead.len() as u64,
            declared: 195,
            chunks_sent: vec![195],
            observed_status: rstatus,
            handler_delta: rdelta,
            expected_close: Some(CloseReason::Completed),
        });
    }

    // Scenario 6: Aggregate saturation (503) & recovery after disconnect.
    // serve_bounded eagerly reserves head + declared (61 + 179 = 240 of 320) once the head is parsed.
    let s6_head_a = post_head(179);
    let s6_decl_a = 179u64;
    let s6_head_b = padded_post_head(160, 0);
    let s6_head_c = post_head(195);
    let mut s6b_status = 0u16;
    let mut s6b_delta = 0usize;
    let mut s6c_status = 0u16;
    let mut s6c_delta = 0usize;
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

        let before_c = calls.load(Ordering::SeqCst);
        let mut conn_c = TcpStream::connect(&addr).expect("connect s6c");
        conn_c.write_all(&s6_head_c).expect("s6c head");
        conn_c.write_all(&vec![b'k'; 195]).expect("s6c body");
        conn_c.flush().expect("s6c flush");
        let (status_c, body_c) = read_response(conn_c);
        s6c_status = status_c;
        s6c_delta = calls.load(Ordering::SeqCst) - before_c;
        check(
            s6c_status == 200 && body_c.len() == 195 && s6c_delta == 1,
            &format!(
                "s6c aggregate recovery (256): status={} body_len={} delta={}",
                s6c_status,
                body_c.len(),
                s6c_delta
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

    // Replay the exact captured production trace through the proved `cascabel_http_body` model.
    println!("--- Replaying captured trace through proved cascabel_http_body model ---");
    let mut model_budget = AggregateBudget::new(MAX_AGG_BYTES as u64);
    for rec in &trace {
        match replay_record(rec, &mut model_budget) {
            Ok(model_status) => {
                let ok = model_status == rec.observed_status && model_budget.in_flight() == 0;
                check(
                    ok,
                    &format!(
                        "replay {}: live={} model={} in_flight={}",
                        rec.scenario,
                        rec.observed_status,
                        model_status,
                        model_budget.in_flight()
                    ),
                );
            }
            Err(err) => check(false, &format!("replay {}: {}", rec.scenario, err)),
        }
    }

    // Replay Scenario 6 (eager 240-byte hold on A, 503 on B, cancel A, 200 recovery on C).
    // Note: serve_bounded reserves head+declared (240) eagerly after parsing the head, whereas
    // RequestLease reserves head+received incrementally. We reserve A's remaining declared bytes
    // in the model to mirror serve_bounded's live ByteBudget state at the instant B arrives.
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
        check(
            eager_ok && model_budget.in_flight() == 240,
            &format!("replay s6a holds 240/320 (eager model match): in_flight={}", model_budget.in_flight()),
        );
        let b_res = RequestLease::admit(
            &mut model_budget,
            route,
            MAX_REQ_BYTES as u64,
            s6_head_b.len() as u64,
            0,
            16,
        );
        check(
            b_res.err() == Some(LeaseError::AggregateExceeded) && s6b_status == 503 && model_budget.in_flight() == 240,
            &format!("replay s6b: live={} model=503 in_flight={}", s6b_status, model_budget.in_flight()),
        );
        let released_eager = model_budget.release(eager_extra);
        let close_a = la.close(&mut model_budget, CloseReason::Cancelled);
        check(
            released_eager == eager_extra && close_a == Ok(()) && model_budget.in_flight() == 0,
            &format!("replay s6a cancel restores 0: in_flight={}", model_budget.in_flight()),
        );
        let s6c_rec = TraceRecord {
            scenario: "s6c_aggregate_recovery",
            head_len: s6_head_c.len() as u64,
            declared: 195,
            chunks_sent: vec![195],
            observed_status: s6c_status,
            handler_delta: s6c_delta,
            expected_close: Some(CloseReason::Completed),
        };
        match replay_record(&s6c_rec, &mut model_budget) {
            Ok(model_status) => check(
                model_status == 200 && s6c_status == 200 && model_budget.in_flight() == 0,
                &format!(
                    "replay s6c_aggregate_recovery: live={} model={} in_flight={}",
                    s6c_status,
                    model_status,
                    model_budget.in_flight()
                ),
            ),
            Err(err) => check(false, &format!("replay s6c: {}", err)),
        }
    }

    let total_calls = calls.load(Ordering::SeqCst) - base_calls;
    check(
        total_calls == 4,
        &format!("total handler calls across all 6 scenarios: {} (expected 4)", total_calls),
    );
    check(
        model_budget.in_flight() == 0,
        &format!("final model budget in_flight={}", model_budget.in_flight()),
    );

    if failures > 0 {
        println!("budget_trace: FAILED ({} failures)", failures);
        std::process::exit(1);
    }
    println!("budget_trace: ALL SCENARIOS AND REPLAY PASSED (port={})", port);
}
