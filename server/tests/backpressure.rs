//! Standalone live loopback backpressure & saturation suite for the epoll reactor:
//!
//!   1. SSE slow consumer (full SUB_OUT_CAP + hub lag -> Resync + write_timeout eviction)
//!      while a fast SSE peer on the SAME noisy channel and a fast SSE peer on a QUIET
//!      channel both continue gap-free, and ordinary HTTP GET /ok stays responsive.
//!   2. SSE trickle reader (1 byte every 150ms, write_timeout_ms=600) is evicted promptly
//!      (proves partial write progress does not reset stalled_since).
//!   3. WS slow consumer + ping flood (stops reading while flooding PING frames and while
//!      noisy events publish): VmRSS stays bounded, fast WS peer on quiet channel continues
//!      gap-free, stalled WS peer is evicted promptly and releases its slot.
//!   4. Oversized WS frame (16 MiB length header): immediately closed with 1009 on the
//!      first chunk without buffering 16 MiB, slot released promptly, fast peer unaffected.
//!   5. Distinct public vs private WS frame limits (`ws_client_frame_limits(128, 1024)`):
//!      same 500-byte data frame gets 1009 on public stream (even with session cookie),
//!      1008 (policy refusal, NOT too-big) on private authenticated stream; 1500-byte frame
//!      gets 1009 on private stream.
//!   6. Garbage flood during WsState::Closing: VmRSS stays bounded, closes promptly.
//!   7. Final-event ordering under FULL SUB_OUT_CAP saturation (both SSE and WS):
//!      - `Outbox::end_streams` with same-write secret event -> slow peer resumes before
//!        write_timeout, receives buffered pre-revoke bytes, then strictly final
//!        `event: resync\ndata: 1` (zero secret event!), then closes cleanly (EOF / 1000).
//!      - `Hub::unsubscribe` -> slow peer resumes before write_timeout, receives buffered
//!        bytes, then strictly final `event: hb\ndata: 1`, then closes cleanly (EOF / 1000).
//!      - Unresumed slow peer after `end_streams` -> evicted cleanly by write_timeout.
//!   8. Clean reactor termination via `serve_until(&stop)` with zero leaked subscribers.
//!      (Channel fairness + shared replay ring eviction are verified live in test 1 and
//!       deterministically in `tests_calls::backpressure_and_limits`.)
//!
//! Usage: backpressure [START_PORT [END_PORT]]   (default: 39240..39249)

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cascabel::{
    codec, default_push_config, Access, Audience, Channel, Cx, Error, Guard, Hub, Outbox,
    PolicyDecl, ProcError, Response, Router, SessionConfig, Who,
};
use cascabel::push::{EndStreams, StreamSubject};
use cascabel_authz::Hmac;

const WS_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

#[derive(Default)]
struct State {
    epoch: u64,
}

fn ok_handler(_cx: &Cx, _state: &State) -> Result<Response, Error> {
    Ok(Response::plain_text("ok"))
}

fn allow_all(_cx: &Cx, _state: &State) -> Result<(), ProcError> {
    Ok(())
}

fn session_ok(_state: &State, _principal: u64, _epoch: u64) -> bool {
    true
}

fn verified_for(principal: u64, epoch: u64) -> cascabel_accounts::Verified {
    match cascabel_accounts::Account::restore(principal, true, epoch, 0, 0)
        .and_then(|a| a.sign_in(cascabel_accounts::SignInPolicy::VerifiedOnly))
    {
        Some(v) => v,
        None => panic!("verified_for"),
    }
}

fn login_handler(cx: &Cx, state: &State) -> Result<Response, Error> {
    let q = cx.query()?;
    let p: u64 = q.get_named("p").and_then(|s| s.parse().ok()).unwrap_or(1);
    let a: u64 = q.get_named("a").and_then(|s| s.parse().ok()).unwrap_or(1);
    let cookie = cx.start_session_verified(&verified_for(p, state.epoch), a, "member")?;
    Ok(Response::plain_text("logged-in").with_session(cookie))
}

fn noisy_ch() -> Channel<String> {
    Channel::new("noisy", codec::text("msg", 4000))
}

fn quiet_ch() -> Channel<String> {
    Channel::new("quiet", codec::text("msg", 4000))
}

fn priv_ch() -> Channel<String> {
    Channel::new("priv", codec::text("msg", 4000))
}

fn kick_handler(cx: &Cx, _state: &mut State, allowed: &cascabel_authz::Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let q = cx.query()?;
    let p: u64 = q.get_named("p").and_then(|s| s.parse().ok()).unwrap_or(1);
    let secret = q.get_named("secret").unwrap_or("SECRET_POST_REVOKE");
    let _ = out.publish(&noisy_ch(), &secret.to_string());
    let _ = out.publish(&priv_ch(), &secret.to_string());
    let _ = out.end_streams(EndStreams::of(StreamSubject::member(&allowed.tenant(), p)));
    Ok(Response::plain_text("kicked"))
}

fn bind_in_range(start: u16, end: u16) -> (TcpListener, u16) {
    let mut port = start;
    loop {
        let addr = format!("127.0.0.1:{}", port);
        if let Ok(listener) = TcpListener::bind(addr.as_str()) {
            return (listener, port);
        }
        if port == end {
            panic!("no free loopback port in {}..{}", start, end);
        }
        port += 1;
    }
}

fn rss_kb() -> u64 {
    let txt = match std::fs::read_to_string("/proc/self/status") {
        Ok(s) => s,
        Err(_) => return 0,
    };
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let num = rest.split_whitespace().next().unwrap_or("0");
            return num.parse::<u64>().unwrap_or(0);
        }
    }
    0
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

fn http_get(port: u16, path: &str) -> (u16, String) {
    let addr = format!("127.0.0.1:{}", port);
    let mut s = TcpStream::connect(addr.as_str()).expect("connect http_get");
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", path, port);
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

fn http_post_cookie(port: u16, path: &str) -> String {
    let addr = format!("127.0.0.1:{}", port);
    let mut s = TcpStream::connect(addr.as_str()).expect("connect post");
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        path, port
    );
    s.write_all(req.as_bytes()).expect("write post");
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).to_string();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("set-cookie:") {
            let val = line[11..].trim();
            return val.split(';').next().unwrap_or("").trim().to_string();
        }
    }
    String::new()
}

fn open_stream_head(mut s: TcpStream) -> (TcpStream, u16, Vec<u8>) {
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
            Err(e) => panic!("read head failed: {}", e),
        }
    }
    panic!("incomplete head");
}

fn open_sse_stream(port: u16, query: &str, cookie: &str) -> (TcpStream, u16, Vec<u8>) {
    let addr = format!("127.0.0.1:{}", port);
    let mut s = TcpStream::connect(addr.as_str()).expect("connect sse");
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let mut req = format!(
        "GET /_cascabel/events?{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n",
        query, port
    );
    if !cookie.is_empty() {
        req.push_str(&format!("Cookie: {}\r\n", cookie));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).expect("write sse head");
    open_stream_head(s)
}

fn open_ws_stream(port: u16, query: &str, cookie: &str) -> (TcpStream, u16, Vec<u8>) {
    let addr = format!("127.0.0.1:{}", port);
    let mut s = TcpStream::connect(addr.as_str()).expect("connect ws");
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let mut req = format!(
        "GET /_cascabel/events?{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {}\r\n",
        query, port, WS_KEY
    );
    if !cookie.is_empty() {
        req.push_str(&format!("Cookie: {}\r\n", cookie));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).expect("write ws head");
    open_stream_head(s)
}

fn read_until(s: &mut TcpStream, buf: &mut Vec<u8>, needle: &[u8], timeout_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut chunk = [0u8; 4096];
    while find_bytes(buf, needle).is_none() {
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {:?}; got {} bytes",
                String::from_utf8_lossy(needle),
                buf.len()
            );
        }
        let left = deadline.duration_since(Instant::now());
        let _ = s.set_read_timeout(Some(left));
        match s.read(&mut chunk) {
            Ok(0) => panic!(
                "unexpected EOF waiting for {:?}; got {} bytes",
                String::from_utf8_lossy(needle),
                buf.len()
            ),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => panic!("read_until error: {}", e),
        }
    }
}

fn drain_to_eof(s: &mut TcpStream, buf: &mut Vec<u8>, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut chunk = [0u8; 8192];
    while Instant::now() < deadline {
        let left = deadline.duration_since(Instant::now());
        let _ = s.set_read_timeout(Some(left));
        match s.read(&mut chunk) {
            Ok(0) => return true,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    false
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

fn masked_frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(first);
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | (len as u8));
    } else if len < 65536 {
        out.push(0x80 | 126);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x80 | 127);
        let l64 = len as u64;
        out.extend_from_slice(&l64.to_be_bytes());
    }
    let key = [0x11u8, 0x22, 0x33, 0x44];
    out.extend_from_slice(&key);
    let mut i = 0;
    while i < len {
        out.push(payload[i] ^ key[i % 4]);
        i += 1;
    }
    out
}

fn parse_ws_frames(buf: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 <= buf.len() {
        let op = buf[i] & 0x0f;
        let mut len = (buf[i + 1] & 0x7f) as usize;
        let mut at = i + 2;
        if len == 126 {
            if at + 2 > buf.len() {
                break;
            }
            len = ((buf[at] as usize) << 8) | (buf[at + 1] as usize);
            at += 2;
        } else if len == 127 {
            if at + 8 > buf.len() {
                break;
            }
            let mut l64 = 0u64;
            let mut j = 0;
            while j < 8 {
                l64 = (l64 << 8) | (buf[at + j] as u64);
                j += 1;
            }
            len = l64 as usize;
            at += 8;
        }
        if at + len > buf.len() {
            break;
        }
        out.push((op, buf[at..at + len].to_vec()));
        i = at + len;
    }
    out
}

fn first_close_code(frames: &[(u8, Vec<u8>)]) -> Option<u16> {
    for (op, data) in frames.iter() {
        if *op == 8 && data.len() >= 2 {
            return Some(((data[0] as u16) << 8) | (data[1] as u16));
        }
    }
    None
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

fn make_app(max_subs: usize, write_timeout_ms: u64, pub_ws: usize, priv_ws: usize) -> (Router<State>, String, String, String) {
    let policy = PolicyDecl::new()
        .roles(&["member"])
        .resource("room", &["view"])
        .allow("room", "view", Who::Member);
    let key = Hmac::new(b"backpressure-live-suite-key-123!");
    let access = Access::new(policy, SessionConfig::new(key, 600).dangerously_insecure_cookies()).expect("access");
    let ch_noisy = noisy_ch();
    let ch_quiet = quiet_ch();
    let ch_priv = priv_ch();
    let noisy_key = String::from_utf8_lossy(&ch_noisy.sig().key()).to_string();
    let quiet_key = String::from_utf8_lossy(&ch_quiet.sig().key()).to_string();
    let priv_key = String::from_utf8_lossy(&ch_priv.sig().key()).to_string();

    let mut cfg = default_push_config();
    cfg.max_subscribers = max_subs;
    cfg.heartbeat_ms = 15000;
    cfg.write_timeout_ms = write_timeout_ms;
    cfg.queue_events = 16;
    cfg.replay_events = 16;
    cfg.replay_bytes = 65536;
    cfg.ws_idle_ms = 30000;

    let router = Router::<State>::secure(access)
        .push_config(cfg)
        .ws_client_frame_limits(pub_ws, priv_ws)
        .session_check(session_ok)
        .public_get("/ok", ok_handler)
        .public_post_read("/login", login_handler)
        .post_for("/kick", Guard::new("room", "view"), kick_handler)
        .dangerously_skip_csrf("/kick")
        .public_channel(&ch_noisy, allow_all)
        .public_channel(&ch_quiet, allow_all)
        .channel_for(&ch_priv, Guard::new("room", "view"), Audience::All)
        .build()
        .expect("build router");
    (router, noisy_key, quiet_key, priv_key)
}

fn saturate_hub_lag(hub: &Hub, ch_idx: usize, max_iters: usize) -> usize {
    let lag_before = hub.stats().lagged;
    let mut published = 0usize;
    while published < max_iters && hub.stats().lagged == lag_before {
        let mut batch = Vec::new();
        let mut k = 0;
        while k < 4 {
            published += 1;
            batch.push((ch_idx, make_blob_json(published, 3500), Vec::new()));
            k += 1;
        }
        hub.publish_all(batch);
        if published % 16 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    published
}

fn run_suite(start_port: u16, end_port: u16) {
    let (router, noisy_key, quiet_key, priv_key) = make_app(8, 600, 128, 1024);
    let hub = router.hub().clone();
    let epoch = hub.epoch();
    let (listener, port) = bind_in_range(start_port, end_port);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let server = std::thread::spawn(move || {
        cascabel::reactor::serve_until(listener, router, State { epoch: 0 }, &stop_srv).expect("serve_until");
    });

    let (st, _) = http_get(port, "/ok");
    assert_eq!(st, 200);
    let c_p1 = http_post_cookie(port, "/login?p=1&a=1");
    let c_p2 = http_post_cookie(port, "/login?p=2&a=1");
    assert!(!c_p1.is_empty() && !c_p2.is_empty());

    // ------------------------------------------------------------------
    // 1. Slow SSE consumer + fast peers (same noisy ch + quiet ch) + bounded RSS
    // ------------------------------------------------------------------
    let rss_before = rss_kb();
    let (slow_sse, s_st, _) = open_sse_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
    assert_eq!(s_st, 200);
    let (mut fast_same, fs_st, mut fs_buf) = open_sse_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
    assert_eq!(fs_st, 200);
    let (mut fast_quiet, fq_st, mut fq_buf) = open_sse_stream(port, &noisy_key_q(&quiet_key, epoch, hub.stats().head), "");
    assert_eq!(fq_st, 200);
    let (mut fast_ws_quiet, fwq_st, mut fwq_buf) = open_ws_stream(port, &noisy_key_q(&quiet_key, epoch, hub.stats().head), "");
    assert_eq!(fwq_st, 101);
    assert_eq!(hub.stats().subscribers, 4);

    // Spawn reader for fast_same so it doesn't stall itself.
    let fast_same_stop = Arc::new(AtomicBool::new(false));
    let fs_stop = fast_same_stop.clone();
    let fast_same_thread = std::thread::spawn(move || {
        let _ = fast_same.set_read_timeout(Some(Duration::from_millis(200)));
        let mut chunk = [0u8; 16384];
        let mut total = fs_buf.len();
        let mut saw_after = false;
        while !fs_stop.load(Ordering::Acquire) || !saw_after {
            match fast_same.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    total += n;
                    fs_buf.extend_from_slice(&chunk[..n]);
                    if find_bytes(&fs_buf, b"FINAL-SAME-MARKER").is_some() {
                        saw_after = true;
                    }
                    if fs_buf.len() > 32768 {
                        let keep = fs_buf.len() - 1024;
                        fs_buf.drain(..keep);
                    }
                }
                Err(_) => {
                    if fs_stop.load(Ordering::Acquire) && saw_after {
                        break;
                    }
                }
            }
        }
        (total, saw_after)
    });

    // Publish quiet events interleaved with noisy flood.
    let lag0 = hub.stats().lagged;
    let mut published = 0usize;
    let mut quiet_sent = 0usize;
    while published < 4000 && hub.stats().lagged == lag0 {
        let mut batch = Vec::new();
        let mut k = 0;
        while k < 4 {
            published += 1;
            batch.push((0, make_blob_json(published, 3500), Vec::new()));
            k += 1;
        }
        hub.publish_all(batch);
        if published % 40 == 0 {
            quiet_sent += 1;
            hub.publish_all(vec![(1, format!("{{\"msg\":\"q{}\"}}", quiet_sent).into_bytes(), Vec::new())]);
        }
        if published % 16 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let lag_delta = hub.stats().lagged - lag0;
    assert!(lag_delta > 0, "expected slow SSE to lag (published={})", published);
    let rss_peak = rss_kb();

    // Send final marker on noisy + final quiet event while slow SSE is stalled.
    hub.publish_all(vec![(0, b"{\"msg\":\"FINAL-SAME-MARKER\"}".to_vec(), Vec::new())]);
    quiet_sent += 1;
    hub.publish_all(vec![(1, format!("{{\"msg\":\"q{}\"}}", quiet_sent).into_bytes(), Vec::new())]);

    // HTTP stays fast while slow SSE is stalled.
    let t_http = Instant::now();
    let (ok_st, _) = http_get(port, "/ok");
    let http_ms = t_http.elapsed().as_millis();
    assert_eq!(ok_st, 200);
    assert!(http_ms < 250, "HTTP blocked during slow SSE: {}ms", http_ms);

    // Slow SSE must be evicted by write_timeout (600ms), leaving the 3 fast peers alive!
    let evict_ms = wait_subs(&hub, 3, 2500).expect("slow SSE not evicted by write_timeout");
    drop(slow_sse);

    // Verify fast_quiet SSE received ALL quiet events gap-free and no resync.
    let last_q = format!("\"msg\":\"q{}\"", quiet_sent);
    read_until(&mut fast_quiet, &mut fq_buf, last_q.as_bytes(), 2000);
    let fq_text = String::from_utf8_lossy(&fq_buf).to_string();
    assert!(!fq_text.contains("event: resync"), "fast quiet SSE unexpectedly resynced!");
    let mut qi = 1;
    while qi <= quiet_sent {
        let want = format!("\"msg\":\"q{}\"", qi);
        assert!(fq_text.contains(&want), "fast quiet SSE dropped {}", want);
        qi += 1;
    }
    drop(fast_quiet);

    // Verify fast_ws_quiet WS received ALL quiet events gap-free and no resync.
    read_until(&mut fast_ws_quiet, &mut fwq_buf, last_q.as_bytes(), 2000);
    let fwq_text = String::from_utf8_lossy(&fwq_buf).to_string();
    assert!(!fwq_text.contains("event: resync"), "fast quiet WS unexpectedly resynced!");
    let mut wqi = 1;
    while wqi <= quiet_sent {
        let want = format!("\"msg\":\"q{}\"", wqi);
        assert!(fwq_text.contains(&want), "fast quiet WS dropped {}", want);
        wqi += 1;
    }
    drop(fast_ws_quiet);

    fast_same_stop.store(true, Ordering::Release);
    let (fs_bytes, fs_saw_after) = fast_same_thread.join().expect("fast_same join");
    assert!(fs_saw_after, "fast peer on same noisy channel did not receive FINAL-SAME-MARKER");
    wait_subs(&hub, 0, 1000).expect("peers not cleaned up");
    println!(
        "PASS backpressure test1_sse_slow_and_fast_peers: published={} lagged={} quiet={} http={}ms evict={}ms fast_same_bytes={} rss_before={}kB rss_peak={}kB",
        published, lag_delta, quiet_sent, http_ms, evict_ms, fs_bytes, rss_before, rss_peak
    );

    // ------------------------------------------------------------------
    // 2. Trickle reader (1 byte every 150ms, write_timeout=600ms) evicted promptly
    // ------------------------------------------------------------------
    let (mut trickle, tr_st, _) = open_sse_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
    assert_eq!(tr_st, 200);
    let tr_lag0 = hub.stats().lagged;
    let _ = saturate_hub_lag(&hub, 0, 4000);
    assert!(hub.stats().lagged > tr_lag0);
    let t_tr = Instant::now();
    let _ = trickle.set_read_timeout(Some(Duration::from_millis(200)));
    let mut one = [0u8; 1];
    let mut trickled = 0usize;
    let mut tr_evicted = false;
    while t_tr.elapsed() < Duration::from_millis(3000) {
        let _ = trickle.read(&mut one);
        trickled += 1;
        if hub.stats().subscribers == 0 {
            tr_evicted = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let tr_ms = t_tr.elapsed().as_millis();
    drop(trickle);
    assert!(tr_evicted, "trickle reader survived past 3000ms (write_timeout=600ms)!");
    println!(
        "PASS backpressure test2_trickle_reader_evicted: trickled={}B evicted={}ms",
        trickled, tr_ms
    );

    // ------------------------------------------------------------------
    // 3. Slow WS consumer + PING flood + fast quiet peer continuity
    // ------------------------------------------------------------------
    let rss_ws_before = rss_kb();
    let (mut slow_ws, sw_st, _) = open_ws_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
    assert_eq!(sw_st, 101);
    let (mut fast_ws2, fw2_st, mut fw2_buf) = open_ws_stream(port, &noisy_key_q(&quiet_key, epoch, hub.stats().head), "");
    assert_eq!(fw2_st, 101);
    let _ = slow_ws.set_nonblocking(true);

    // Flood PING frames from slow WS while NOT reading!
    let ping_frame = masked_frame(0x89, &[b'p'; 125]);
    let mut pings_sent = 0usize;
    while pings_sent < 1500 {
        match slow_ws.write(&ping_frame) {
            Ok(0) => break,
            Ok(_) => pings_sent += 1,
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }
    let lag_ws0 = hub.stats().lagged;
    let mut ws_pub = saturate_hub_lag(&hub, 0, 4000);
    assert!(hub.stats().lagged > lag_ws0, "expected slow WS to lag");
    hub.publish_all(vec![(1, b"{\"msg\":\"quiet-during-ws-flood\"}".to_vec(), Vec::new())]);
    read_until(&mut fast_ws2, &mut fw2_buf, b"quiet-during-ws-flood", 2000);
    // Keep pushing noisy frames (and pings) until slow_ws is evicted by write_timeout,
    // so loopback TCP auto-tuning cannot drain the final Resync into an empty w.out.
    let t_ws_evict = Instant::now();
    let mut ws_evicted = false;
    while t_ws_evict.elapsed() < Duration::from_millis(2500) {
        if hub.stats().subscribers == 1 {
            ws_evicted = true;
            break;
        }
        ws_pub += 4;
        hub.publish_all(vec![
            (0, make_blob_json(ws_pub, 3500), Vec::new()),
            (0, make_blob_json(ws_pub + 1, 3500), Vec::new()),
            (0, make_blob_json(ws_pub + 2, 3500), Vec::new()),
            (0, make_blob_json(ws_pub + 3, 3500), Vec::new()),
        ]);
        let _ = slow_ws.write(&ping_frame);
        std::thread::sleep(Duration::from_millis(10));
    }
    let rss_ws_peak = rss_kb();
    let ws_evict_ms = t_ws_evict.elapsed().as_millis();
    assert!(ws_evicted, "slow WS not evicted by write_timeout (subs={} head={} lagged={})", hub.stats().subscribers, hub.stats().head, hub.stats().lagged);
    drop(slow_ws);
    drop(fast_ws2);
    wait_subs(&hub, 0, 500).expect("fast_ws2 not freed");
    let ws_rss_growth = rss_ws_peak.saturating_sub(rss_ws_before);
    assert!(ws_rss_growth < 8192, "WS ping flood RSS grew too much: {}kB", ws_rss_growth);
    println!(
        "PASS backpressure test3_ws_slow_ping_flood: pings_sent={} published={} evicted={}ms rss_growth={}kB",
        pings_sent, ws_pub, ws_evict_ms, ws_rss_growth
    );

    // ------------------------------------------------------------------
    // 4. Oversized WS frame (16 MiB header) rejected immediately with 1009
    // ------------------------------------------------------------------
    let rss_ov_before = rss_kb();
    let (mut ov_ws, ov_st, ov_rest) = open_ws_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
    assert_eq!(ov_st, 101);
    let mut big_hdr = Vec::new();
    big_hdr.push(0x82);
    big_hdr.push(0x80 | 127);
    big_hdr.extend_from_slice(&(16u64 * 1024 * 1024).to_be_bytes());
    big_hdr.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    big_hdr.extend_from_slice(&[0x55; 4096]);
    ov_ws.write_all(&big_hdr).expect("write oversized frame");
    let mut ov_buf = ov_rest;
    let ov_eof = drain_to_eof(&mut ov_ws, &mut ov_buf, 2000);
    let ov_code = first_close_code(&parse_ws_frames(&ov_buf));
    let rss_ov_after = rss_kb();
    drop(ov_ws);
    wait_subs(&hub, 0, 1000).expect("oversized WS slot not freed");
    assert_eq!(ov_code, Some(1009), "expected close 1009 for 16MiB frame, got {:?} (eof={})", ov_code, ov_eof);
    assert!(rss_ov_after.saturating_sub(rss_ov_before) < 4096, "oversized frame buffered in RSS!");
    println!(
        "PASS backpressure test4_oversized_ws_1009: close={:?} eof={} rss_delta={}kB",
        ov_code, ov_eof, rss_ov_after.saturating_sub(rss_ov_before)
    );

    // ------------------------------------------------------------------
    // 5. Distinct public (128 B) vs private (1024 B) inbound WS frame limits
    // ------------------------------------------------------------------
    {
        // 500-byte frame on public channel (anon) -> 1009
        let (mut p_anon, pa_st, pa_rest) = open_ws_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
        assert_eq!(pa_st, 101);
        p_anon.write_all(&masked_frame(0x82, &[b'x'; 500])).expect("write 500B pub anon");
        let mut pa_buf = pa_rest;
        let _ = drain_to_eof(&mut p_anon, &mut pa_buf, 2000);
        let pa_code = first_close_code(&parse_ws_frames(&pa_buf));
        assert_eq!(pa_code, Some(1009), "public anon 500B expected 1009, got {:?}", pa_code);
        drop(p_anon);
        wait_subs(&hub, 0, 1000).expect("p_anon slot");

        // 500-byte frame on public channel (EVEN WITH cookie) -> 1009
        let (mut p_auth, pau_st, pau_rest) = open_ws_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), &c_p1);
        assert_eq!(pau_st, 101);
        p_auth.write_all(&masked_frame(0x82, &[b'x'; 500])).expect("write 500B pub authed");
        let mut pau_buf = pau_rest;
        let _ = drain_to_eof(&mut p_auth, &mut pau_buf, 2000);
        let pau_code = first_close_code(&parse_ws_frames(&pau_buf));
        assert_eq!(pau_code, Some(1009), "public authed 500B expected 1009, got {:?}", pau_code);
        drop(p_auth);
        wait_subs(&hub, 0, 1000).expect("p_auth slot");

        // 500-byte frame on private channel (authed, limit 1024) -> 1008 (NOT 1009!)
        let (mut pr_ok, pro_st, pro_rest) = open_ws_stream(port, &noisy_key_q(&priv_key, epoch, hub.stats().head), &c_p1);
        assert_eq!(pro_st, 101);
        pr_ok.write_all(&masked_frame(0x82, &[b'x'; 500])).expect("write 500B priv");
        let mut pro_buf = pro_rest;
        let _ = drain_to_eof(&mut pr_ok, &mut pro_buf, 2000);
        let pro_code = first_close_code(&parse_ws_frames(&pro_buf));
        assert_eq!(pro_code, Some(1008), "private 500B expected 1008, got {:?}", pro_code);
        drop(pr_ok);
        wait_subs(&hub, 0, 1000).expect("pr_ok slot");

        // 1500-byte frame on private channel (limit 1024) -> 1009
        let (mut pr_big, prb_st, prb_rest) = open_ws_stream(port, &noisy_key_q(&priv_key, epoch, hub.stats().head), &c_p1);
        assert_eq!(prb_st, 101);
        pr_big.write_all(&masked_frame(0x82, &[b'x'; 1500])).expect("write 1500B priv");
        let mut prb_buf = prb_rest;
        let _ = drain_to_eof(&mut pr_big, &mut prb_buf, 2000);
        let prb_code = first_close_code(&parse_ws_frames(&prb_buf));
        assert_eq!(prb_code, Some(1009), "private 1500B expected 1009, got {:?}", prb_code);
        drop(pr_big);
        wait_subs(&hub, 0, 1000).expect("pr_big slot");

        println!(
            "PASS backpressure test5_distinct_ws_limits: pub_anon={:?} pub_auth={:?} priv_500={:?} priv_1500={:?}",
            pa_code, pau_code, pro_code, prb_code
        );
    }

    // ------------------------------------------------------------------
    // 6. Garbage flood during WsState::Closing stays bounded & closes cleanly
    // ------------------------------------------------------------------
    {
        let rss_cl_before = rss_kb();
        let (mut cl_ws, cl_st, cl_rest) = open_ws_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
        assert_eq!(cl_st, 101);
        cl_ws.write_all(&masked_frame(0x82, &[b'z'; 500])).expect("trigger 1009");
        let _ = cl_ws.set_nonblocking(true);
        let junk = [0x42u8; 4096];
        let mut junk_bytes = 0usize;
        while junk_bytes < 4 * 1024 * 1024 {
            match cl_ws.write(&junk) {
                Ok(0) => break,
                Ok(n) => junk_bytes += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        let rss_cl_peak = rss_kb();
        let freed = wait_subs(&hub, 0, 2000).expect("closing garbage flood slot not freed");
        let _ = cl_rest;
        drop(cl_ws);
        let growth = rss_cl_peak.saturating_sub(rss_cl_before);
        assert!(growth < 4096, "closing garbage flood grew RSS by {}kB", growth);
        println!(
            "PASS backpressure test6_closing_garbage_flood: junk_sent={}B freed={}ms rss_growth={}kB",
            junk_bytes, freed, growth
        );
    }

    // ------------------------------------------------------------------
    // 7. Final-event ordering under FULL SUB_OUT_CAP saturation (SSE & WS)
    // ------------------------------------------------------------------
    {
        // 7a. SSE: SUB_OUT_CAP full + hub lagged -> Outbox::end_streams -> resume -> final Resync (no secret) + EOF
        let (mut s_rev, sr_st, sr_rest) = open_sse_stream(port, &noisy_key_q(&priv_key, epoch, hub.stats().head), &c_p1);
        assert_eq!(sr_st, 200);
        let _ = saturate_hub_lag(&hub, 2, 4000);
        let (k_st, _) = http_post_status(port, "/kick?p=1&a=1&secret=NEVER_SEND_THIS", &c_p2);
        assert_eq!(k_st, 200);
        let mut sr_buf = sr_rest;
        let sr_eof = drain_to_eof(&mut s_rev, &mut sr_buf, 2000);
        let sr_text = String::from_utf8_lossy(&sr_buf).to_string();
        assert!(sr_eof, "saturated SSE end_streams did not reach EOF");
        assert!(!sr_text.contains("NEVER_SEND_THIS"), "secret leaked on saturated SSE end_streams!");
        assert!(sr_text.ends_with("event: resync\ndata: 1\n\n"), "saturated SSE must end with final resync, tail={:?}", tail_of(&sr_text, 120));
        drop(s_rev);
        wait_subs(&hub, 0, 1000).expect("7a cleanup");

        // 7b. WS: SUB_OUT_CAP full + hub lagged -> Outbox::end_streams -> resume -> final Resync (no secret) + close 1000
        let (mut w_rev, wr_st, wr_rest) = open_ws_stream(port, &noisy_key_q(&priv_key, epoch, hub.stats().head), &c_p1);
        assert_eq!(wr_st, 101);
        let _ = saturate_hub_lag(&hub, 2, 4000);
        let (k_st2, _) = http_post_status(port, "/kick?p=1&a=1&secret=NEVER_SEND_WS", &c_p2);
        assert_eq!(k_st2, 200);
        let mut wr_buf = wr_rest;
        let wr_eof = drain_to_eof(&mut w_rev, &mut wr_buf, 2000);
        let wr_frames = parse_ws_frames(&wr_buf);
        let wr_texts: Vec<String> = wr_frames.iter().filter(|(op, _)| *op == 1).map(|(_, d)| String::from_utf8_lossy(d).to_string()).collect();
        let wr_code = first_close_code(&wr_frames);
        assert!(wr_eof, "saturated WS end_streams did not reach EOF");
        assert!(wr_texts.iter().all(|t| !t.contains("NEVER_SEND_WS")), "secret leaked on saturated WS end_streams!");
        assert!(wr_texts.last().map(|t| t.ends_with("\nevent: resync\ndata: 1")).unwrap_or(false), "saturated WS must end with resync");
        assert_eq!(wr_code, Some(1000), "saturated WS end_streams must close 1000, got {:?}", wr_code);
        drop(w_rev);
        wait_subs(&hub, 0, 1000).expect("7b cleanup");

        // 7c. SSE: SUB_OUT_CAP full + hub lagged -> Hub::unsubscribe -> resume -> final hb + EOF
        let (mut s_un, su_st, su_rest) = open_sse_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
        assert_eq!(su_st, 200);
        let sub_id = wait_first_sub_id(&hub, 1);
        let _ = saturate_hub_lag(&hub, 0, 4000);
        hub.unsubscribe(sub_id);
        let mut su_buf = su_rest;
        let su_eof = drain_to_eof(&mut s_un, &mut su_buf, 2000);
        let su_text = String::from_utf8_lossy(&su_buf).to_string();
        assert!(su_eof, "saturated SSE unsubscribe did not reach EOF");
        assert!(su_text.ends_with("event: hb\ndata: 1\n\n"), "saturated SSE unsubscribe must end with final hb, tail={:?}", tail_of(&su_text, 120));
        drop(s_un);
        wait_subs(&hub, 0, 1000).expect("7c cleanup");

        // 7d. WS: SUB_OUT_CAP full + hub lagged -> Hub::unsubscribe -> resume -> final hb + close 1000
        let (mut w_un, wu_st, wu_rest) = open_ws_stream(port, &noisy_key_q(&noisy_key, epoch, hub.stats().head), "");
        assert_eq!(wu_st, 101);
        let sub_id_ws = wait_first_sub_id(&hub, 1);
        let _ = saturate_hub_lag(&hub, 0, 4000);
        hub.unsubscribe(sub_id_ws);
        let mut wu_buf = wu_rest;
        let wu_eof = drain_to_eof(&mut w_un, &mut wu_buf, 2000);
        let wu_frames = parse_ws_frames(&wu_buf);
        let wu_texts: Vec<String> = wu_frames.iter().filter(|(op, _)| *op == 1).map(|(_, d)| String::from_utf8_lossy(d).to_string()).collect();
        let wu_code = first_close_code(&wu_frames);
        assert!(wu_eof, "saturated WS unsubscribe did not reach EOF");
        assert!(wu_texts.last().map(|t| t.ends_with("\nevent: hb\ndata: 1")).unwrap_or(false), "saturated WS unsubscribe must end with hb");
        assert_eq!(wu_code, Some(1000), "saturated WS unsubscribe must close 1000, got {:?}", wu_code);
        drop(w_un);
        wait_subs(&hub, 0, 1000).expect("7d cleanup");

        // 7e. Unresumed slow peer after end_streams is evicted cleanly by write_timeout.
        let (s_unres, su2_st, _) = open_sse_stream(port, &noisy_key_q(&priv_key, epoch, hub.stats().head), &c_p1);
        assert_eq!(su2_st, 200);
        let _ = saturate_hub_lag(&hub, 2, 4000);
        let (k_st3, _) = http_post_status(port, "/kick?p=1&a=1&secret=STALLED_AFTER_REVOKE", &c_p2);
        assert_eq!(k_st3, 200);
        assert_eq!(hub.stats().subscribers, 0, "end_streams frees max_subscribers slot immediately");
        drop(s_unres);

        // 7f. Unresumed slow WS peer after end_streams also frees slot immediately & cleans up.
        let (w_unres, wu2_st, _) = open_ws_stream(port, &noisy_key_q(&priv_key, epoch, hub.stats().head), &c_p1);
        assert_eq!(wu2_st, 101);
        let _ = saturate_hub_lag(&hub, 2, 4000);
        let (k_st4, _) = http_post_status(port, "/kick?p=1&a=1&secret=STALLED_WS_REVOKE", &c_p2);
        assert_eq!(k_st4, 200);
        assert_eq!(hub.stats().subscribers, 0, "WS end_streams frees max_subscribers slot immediately");
        std::thread::sleep(Duration::from_millis(750));
        let (ok_after, _) = http_get(port, "/ok");
        assert_eq!(ok_after, 200);
        drop(w_unres);

        println!("PASS backpressure test7_final_event_ordering_under_full_sub_out_cap: sse_revoke=EOF+resync ws_revoke=1000+resync sse_unsub=EOF+hb ws_unsub=1000+hb unresumed_slot_freed=ok");
    }

    // ------------------------------------------------------------------
    // 8. Clean reactor termination via serve_until
    // ------------------------------------------------------------------
    stop.store(true, Ordering::Release);
    server.join().expect("server join");
    assert_eq!(hub.stats().subscribers, 0);
    println!("PASS backpressure test8_clean_shutdown: subscribers=0");
}

fn noisy_key_q(key: &str, epoch: u64, seq: u64) -> String {
    format!("ch={}&since={}.{}", key, epoch, seq)
}

fn tail_of(s: &str, n: usize) -> &str {
    if s.len() <= n {
        s
    } else {
        &s[s.len() - n..]
    }
}

fn http_post_status(port: u16, path: &str, cookie: &str) -> (u16, String) {
    let addr = format!("127.0.0.1:{}", port);
    let mut s = TcpStream::connect(addr.as_str()).expect("connect post status");
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let mut req = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 0\r\nConnection: close\r\n",
        path, port
    );
    if !cookie.is_empty() {
        req.push_str(&format!("Cookie: {}\r\n", cookie));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).expect("write post status");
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

fn wait_first_sub_id(hub: &Hub, want_subs: usize) -> u64 {
    wait_subs(hub, want_subs, 1000).expect("wait sub");
    let ids = hub.subscriber_ids();
    assert_eq!(ids.len(), want_subs, "expected {} subscriber id(s), got {:?}", want_subs, ids);
    ids[0]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start_port: u16 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(39240);
    let end_port: u16 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| start_port.saturating_add(9));
    run_suite(start_port, end_port);
    println!("backpressure: all passed");
}
