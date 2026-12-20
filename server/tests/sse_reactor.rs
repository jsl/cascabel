//! Standalone loopback regression binary for the SSE reactor fix:
//! - immediate subscriber slot release at cap=1 on full disconnect (with 15s heartbeat)
//! - graceful write half-close (Shutdown::Write) preserves legitimate SSE readers
//! - backpressure preserved (SUB_OUT_CAP -> Hub queue lag-to-resync -> write_timeout eviction,
//!   without blocking ordinary HTTP requests) for both open and half-closed slow readers
//! - clean reactor termination via `cascabel::reactor::serve_until`
//!
//! Usage: sse_reactor [START_PORT [END_PORT]]   (default: 39240..39249)

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cascabel::{
    codec, default_push_config, Channel, Cx, Error, Hub, ProcError, Response, Router,
};

fn ok_handler(_cx: &Cx, _state: &()) -> Result<Response, Error> {
    Ok(Response::plain_text("ok"))
}

fn allow_all(_cx: &Cx, _state: &()) -> Result<(), ProcError> {
    Ok(())
}

fn bind_in_range(start: u16, end: u16) -> (TcpListener, u16) {
    if start > end {
        panic!("invalid port range {}..{}", start, end);
    }
    let mut port = start;
    loop {
        let addr = format!("127.0.0.1:{}", port);
        if let Ok(listener) = TcpListener::bind(addr.as_str()) {
            return (listener, port);
        }
        if port == end {
            break;
        }
        port += 1;
    }
    panic!("no free loopback port in {}..{}", start, end);
}

fn http_get(port: u16, path: &str) -> (u16, String) {
    let addr = format!("127.0.0.1:{}", port);
    let mut s = TcpStream::connect(addr.as_str()).expect("connect http_get");
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", path, port);
    s.write_all(req.as_bytes()).expect("write http_get");
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, text)
}

fn open_sse(port: u16, ch_key: &str, half_close: bool) -> (TcpStream, u16, Vec<u8>) {
    let addr = format!("127.0.0.1:{}", port);
    let mut s = TcpStream::connect(addr.as_str()).expect("connect sse");
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let req = format!(
        "GET /_cascabel/events?ch={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        ch_key, port
    );
    s.write_all(req.as_bytes()).expect("write sse head");
    if half_close {
        s.shutdown(Shutdown::Write).expect("shutdown write");
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some(idx) = find_bytes(&buf, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..idx]).to_string();
            let status = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse::<u16>().ok())
                .unwrap_or(0);
            let rest = buf[idx + 4..].to_vec();
            return (s, status, rest);
        }
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => panic!("read sse head failed: {}", e),
        }
    }
    panic!("incomplete sse head");
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn count_bytes(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    let mut count = 0usize;
    let mut i = 0usize;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            count += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    count
}

fn read_until(s: &mut TcpStream, buf: &mut Vec<u8>, needle: &[u8], timeout_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let _ = s.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
    let mut chunk = [0u8; 4096];
    while find_bytes(buf, needle).is_none() {
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {:?}; got {:?}",
                String::from_utf8_lossy(needle),
                String::from_utf8_lossy(buf)
            );
        }
        match s.read(&mut chunk) {
            Ok(0) => panic!(
                "unexpected EOF waiting for {:?}; got {:?}",
                String::from_utf8_lossy(needle),
                String::from_utf8_lossy(buf)
            ),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => panic!("read_until error: {}", e),
        }
    }
}

fn wait_subs(hub: &Hub, want: usize, timeout_ms: u64) -> Option<u128> {
    let start = Instant::now();
    let deadline = start + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if hub.stats().subscribers == want {
            return Some(start.elapsed().as_millis());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if hub.stats().subscribers == want {
        Some(start.elapsed().as_millis())
    } else {
        None
    }
}

fn make_router(max_subs: usize, write_timeout_ms: u64) -> (Router<()>, String) {
    let ch: Channel<String> = Channel::new("blob", codec::text("msg", 4000));
    let key = String::from_utf8_lossy(&ch.sig().key()).to_string();
    let mut cfg = default_push_config();
    cfg.max_subscribers = max_subs;
    cfg.heartbeat_ms = 15000;
    cfg.write_timeout_ms = write_timeout_ms;
    cfg.queue_events = 32;
    cfg.replay_events = 16;
    cfg.replay_bytes = 65536;
    let router = Router::public()
        .public_get("/ok", ok_handler)
        .public_channel(&ch, allow_all)
        .push_config(cfg)
        .build()
        .expect("build router");
    (router, key)
}

fn make_blob_json(tag: usize, pad_len: usize) -> Vec<u8> {
    let mut out = format!("{{\"msg\":\"k{}-", tag).into_bytes();
    let mut i = 0;
    while i < pad_len {
        out.push(b'a');
        i += 1;
    }
    out.extend_from_slice(b"\"}");
    out
}

fn run_cap1_and_backpressure(start_port: u16, end_port: u16) {
    let (router, ch_key) = make_router(1, 600);
    let hub = router.hub().clone();
    let (listener, port) = bind_in_range(start_port, end_port);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let server = std::thread::spawn(move || {
        cascabel::reactor::serve_until(listener, router, (), &stop_srv).expect("serve_until");
    });

    // Wait for listener readiness
    let (st, _) = http_get(port, "/ok");
    assert_eq!(st, 200);

    // 1. Immediate slot reuse at cap=1 (heartbeat is 15000ms)
    let (mut s1, c1, mut b1) = open_sse(port, &ch_key, false);
    assert_eq!(c1, 200);
    read_until(&mut s1, &mut b1, b"event: resync\ndata: 1\n\n", 2000);
    assert_eq!(hub.stats().subscribers, 1);

    let (s_deny, c_deny, _) = open_sse(port, &ch_key, false);
    assert_eq!(c_deny, 503);
    drop(s_deny);

    let t_drop = Instant::now();
    drop(s1);
    let freed_ms = wait_subs(&hub, 0, 500).expect("slot not freed promptly on full disconnect");
    assert!(freed_ms < 250, "slot freed too slowly: {}ms", freed_ms);

    let (mut s2, c2, mut b2) = open_sse(port, &ch_key, false);
    let reused_ms = t_drop.elapsed().as_millis();
    assert_eq!(c2, 200);
    read_until(&mut s2, &mut b2, b"event: resync\ndata: 1\n\n", 2000);
    drop(s2);
    wait_subs(&hub, 0, 500).expect("s2 slot not freed");
    println!(
        "PASS sse_reactor cap1_immediate_reuse: freed={}ms reused={}ms",
        freed_ms, reused_ms
    );

    // 2. Graceful write half-close (after resync is drained) sends exactly one ":\n\n" probe,
    // preserves the legitimate reader, and continues delivering live events.
    let (mut s_hc, c_hc, mut b_hc) = open_sse(port, &ch_key, false);
    assert_eq!(c_hc, 200);
    read_until(&mut s_hc, &mut b_hc, b"event: resync\ndata: 1\n\n", 2000);
    s_hc.shutdown(Shutdown::Write).expect("shutdown write");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(hub.stats().subscribers, 1, "half-closed reader must stay subscribed");

    hub.publish_all(vec![(0, b"{\"msg\":\"hello-half-close\"}".to_vec(), Vec::new())]);
    read_until(
        &mut s_hc,
        &mut b_hc,
        b"event: c-blob\ndata: {\"msg\":\"hello-half-close\"}\n\n",
        2000,
    );
    let probes = count_bytes(&b_hc, b":\n\n");
    assert_eq!(
        probes, 1,
        "expected exactly one comment probe after drained half-close, got {}: {:?}",
        probes,
        String::from_utf8_lossy(&b_hc)
    );
    // Close the half-closed client, then publish one event -> triggers RST & immediate cleanup
    drop(s_hc);
    hub.publish_all(vec![(0, b"{\"msg\":\"after-close\"}".to_vec(), Vec::new())]);
    let hc_freed = wait_subs(&hub, 0, 500).expect("half-closed->closed not freed on next publish");
    println!(
        "PASS sse_reactor half_close_preserved: probes={} next_publish_cleanup={}ms",
        probes, hc_freed
    );

    // 3. Backpressure preserved for BOTH open slow reader and half-closed slow reader
    for &(label, half_close) in &[("open_slow", false), ("half_closed_slow", true)] {
        let lagged_before = hub.stats().lagged;
        let (slow, c_slow, _) = open_sse(port, &ch_key, half_close);
        assert_eq!(c_slow, 200);
        assert_eq!(hub.stats().subscribers, 1);

        // Publish 3500-byte frames in small batches (4 < queue_events=32) with brief yields
        // so the reactor drains them into the kernel send buffer until write() genuinely
        // returns WouldBlock (FlushStatus::Blocked), filling SUB_OUT_CAP (64 KiB) and then
        // overflowing the Hub queue (lagged_delta > 0).
        let mut published = 0usize;
        let mut batch = Vec::new();
        while published < 4000 && hub.stats().lagged == lagged_before {
            batch.clear();
            let mut k = 0;
            while k < 4 {
                published += 1;
                batch.push((0, make_blob_json(published, 3500), Vec::new()));
                k += 1;
            }
            hub.publish_all(std::mem::take(&mut batch));
            if published % 16 == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let lagged_delta = hub.stats().lagged - lagged_before;
        assert!(
            lagged_delta > 0,
            "{}: expected Hub lag under backpressure (published={})",
            label,
            published
        );

        // Reactor must stay responsive for ordinary HTTP requests while SSE write is stalled
        let t_http = Instant::now();
        let (ok_status, _) = http_get(port, "/ok");
        let http_ms = t_http.elapsed().as_millis();
        assert_eq!(ok_status, 200);
        assert!(http_ms < 200, "{}: HTTP blocked while SSE stalled ({}ms)", label, http_ms);

        // write_timeout_ms (600ms) must evict the stalled slow reader well before 15s heartbeat
        let evicted_ms = wait_subs(&hub, 0, 2500).expect("stalled slow reader not evicted by write_timeout");
        drop(slow);

        // Slot is immediately reusable by a healthy reader
        let (mut healthy, c_h, mut b_h) = open_sse(port, &ch_key, false);
        assert_eq!(c_h, 200);
        read_until(&mut healthy, &mut b_h, b"event: resync\ndata: 1\n\n", 2000);
        hub.publish_all(vec![(0, b"{\"msg\":\"after-evict\"}".to_vec(), Vec::new())]);
        read_until(
            &mut healthy,
            &mut b_h,
            b"event: c-blob\ndata: {\"msg\":\"after-evict\"}\n\n",
            2000,
        );
        drop(healthy);
        wait_subs(&hub, 0, 500).expect("healthy reader not freed");
        println!(
            "PASS sse_reactor backpressure ({}): published={} lagged_delta={} http={}ms evicted={}ms",
            label, published, lagged_delta, http_ms, evicted_ms
        );
    }

    // 4. Clean reactor termination via serve_until(&stop)
    let (mut s_open, c_o, mut b_o) = open_sse(port, &ch_key, false);
    assert_eq!(c_o, 200);
    read_until(&mut s_open, &mut b_o, b"event: resync\ndata: 1\n\n", 2000);
    assert_eq!(hub.stats().subscribers, 1);

    let t_stop = Instant::now();
    stop.store(true, Ordering::Release);
    server.join().expect("server thread join");
    let stop_ms = t_stop.elapsed().as_millis();
    assert!(stop_ms < 1500, "serve_until shutdown took too long: {}ms", stop_ms);
    assert_eq!(hub.stats().subscribers, 0, "subscriber leaked on shutdown");

    // Client socket sees EOF cleanly
    let _ = s_open.set_read_timeout(Some(Duration::from_secs(1)));
    let mut drain = [0u8; 256];
    let eof_ok = match s_open.read(&mut drain) {
        Ok(0) => true,
        Err(_) => true,
        Ok(_) => false,
    };
    assert!(eof_ok, "client did not observe close on shutdown");
    println!("PASS sse_reactor clean_termination: stop={}ms subscribers=0", stop_ms);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start_port: u16 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(39240);
    let end_port: u16 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| start_port.saturating_add(9));
    run_cap1_and_backpressure(start_port, end_port);
    println!("sse_reactor: all passed");
}
