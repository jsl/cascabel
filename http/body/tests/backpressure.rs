//! `http_body_backpressure`: a thin loop that drives `cascabel_http_body::Pipe` over a real TCP
//! connection, to show the decisions working against a socket. TEST ONLY: this is not a server
//! and is on no request path. It interprets nothing itself: the head is found and parsed by
//! main's own functions (`cascabel::pure::find_head_end`, `cascabel::http::parse_head`,
//! `cascabel::http::body_length`, `cascabel::http::validate_host_header`), exactly as
//! `runtime/dispatch` `read_request_bounded` calls them; the pipe then decides how much to read.
//!
//! Listens on 127.0.0.1:39281 (39282 if busy). Cases:
//! - a 32 MiB body through a 16 KiB pipe with a slow consumer: buffered bytes never exceed the
//!   capacity, the loop stops reading when the pipe is full (counted), the bytes arrive intact,
//!   and the bytes sent after the body are left unread on the socket;
//! - a body that ends early (peer closes): `Truncated`, 400, never a short body;
//! - a declared length above the route limit: 413 before any body byte is read;
//! - `Transfer-Encoding: chunked`: main's `body_length` answers 501 (this crate never sees it).
//!
//! Memory: VmHWM before and after the transfer. Last line: `http_body_backpressure: N passed, M failed`.

use cascabel_http_body::{stream_capacity, BodyLimit, Error as BodyError, Pipe};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const ROUTE_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_REQUEST_BYTES: u64 = 64 * 1024;
const WANTED_CAPACITY: u64 = 16 * 1024;
const BIG: u64 = 32 * 1024 * 1024;
const TRAILING: &[u8] = b"NEXT-REQUEST-BYTES";

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Report {
    status: u16,
    received: u64,
    consumed: u64,
    high_water: u64,
    capacity: u64,
    stalls: u64,
    hash: u64,
    left_on_socket: usize,
}

fn pattern(i: u64) -> u8 {
    (i.wrapping_mul(2654435761) >> 13) as u8
}

fn fnv(h: u64, bytes: &[u8]) -> u64 {
    let mut h = h;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn pattern_hash(n: u64) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let mut buf = [0u8; 8192];
    let mut i = 0;
    while i < n {
        let k = std::cmp::min(8192, (n - i) as usize);
        for j in 0..k {
            buf[j] = pattern(i + j as u64);
        }
        h = fnv(h, &buf[..k]);
        i += k as u64;
    }
    h
}

fn peak_rss_kib() -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest.trim().trim_end_matches("kB").trim().parse().unwrap_or(0);
        }
    }
    0
}

fn answer(s: &mut TcpStream, status: u16, body: &str) {
    let text = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", status, body.len(), body);
    let _ = s.write_all(text.as_bytes());
    let _ = s.flush();
}

/// One connection: main's head functions, then the pipe decides every read. The "handler"
/// consumes slowly (a pause after each 64 KiB), so the pipe fills and the loop must stop reading.
fn serve_one(mut s: TcpStream) -> Report {
    let mut r = Report::default();
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut head_buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(end) = cascabel::pure::find_head_end(&head_buf) {
            break end;
        }
        if head_buf.len() > cascabel::pure::MAX_HEAD_BYTES {
            r.status = 431;
            answer(&mut s, 431, "");
            return r;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => { r.status = 400; return r; }
            Ok(n) => head_buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = match cascabel::http::parse_head(&head_buf[..end]) {
        Ok(h) => h,
        Err(e) => { r.status = e.status(); answer(&mut s, e.status(), ""); return r; }
    };
    let route = BodyLimit::new(ROUTE_LIMIT);
    let length = match cascabel::http::body_length(&head, route.bytes() as usize) {
        Ok(n) => n as u64,
        Err(e) => { r.status = e.status(); answer(&mut s, e.status(), ""); return r; }
    };
    if let Err(e) = cascabel::http::validate_host_header(&head.headers) {
        r.status = e.status();
        answer(&mut s, e.status(), "");
        return r;
    }
    let capacity = match stream_capacity(WANTED_CAPACITY, MAX_REQUEST_BYTES, end as u64) {
        Ok(c) => c,
        Err(e) => { r.status = e.status(); answer(&mut s, e.status(), e.code()); return r; }
    };
    let mut pipe = match Pipe::open(length, route, capacity) {
        Ok(p) => p,
        Err(e) => { r.status = e.status(); answer(&mut s, e.status(), e.code()); return r; }
    };
    r.capacity = pipe.capacity();
    // Bytes already read past the head wait in `prefix`; they are admitted through the credit
    // like socket bytes. Bytes past the declared length are never admitted.
    let prefix: Vec<u8> = head_buf[end..].to_vec();
    let mut prefix_at = 0usize;
    let mut buffer: Vec<u8> = Vec::with_capacity(capacity as usize);
    let mut hash = 0xcbf29ce484222325u64;
    let mut since_pause = 0u64;
    let mut read_buf = vec![0u8; capacity as usize];
    loop {
        if pipe.wants_read() {
            let credit = pipe.credit() as usize;
            let n = if prefix_at < prefix.len() {
                let k = std::cmp::min(credit, prefix.len() - prefix_at);
                buffer.extend_from_slice(&prefix[prefix_at..prefix_at + k]);
                prefix_at += k;
                k
            } else {
                match s.read(&mut read_buf[..credit]) {
                    Ok(0) | Err(_) => {
                        let e = pipe.end_of_input().err().unwrap_or(BodyError::Truncated);
                        r.status = e.status();
                        r.received = pipe.received();
                        answer(&mut s, e.status(), e.code());
                        return r;
                    }
                    Ok(n) => { buffer.extend_from_slice(&read_buf[..n]); n }
                }
            };
            if pipe.accept(n as u64).is_err() {
                r.status = 500;
                answer(&mut s, 500, "body.overrun");
                return r;
            }
            if pipe.buffered() > r.high_water { r.high_water = pipe.buffered(); }
            // Credit 0 before the end: the loop reads nothing more until the handler consumes
            // (in the reactor: read interest dropped).
            if pipe.credit() == 0 && !pipe.is_complete() { r.stalls += 1; }
        }
        // The handler takes up to 4 KiB per turn, less than one read can bring.
        let take = pipe.consume(4096) as usize;
        hash = fnv(hash, &buffer[..take]);
        buffer.drain(..take);
        since_pause += take as u64;
        if since_pause >= 64 * 1024 {
            since_pause = 0;
            thread::sleep(Duration::from_millis(1));
        }
        if pipe.is_drained() {
            break;
        }
    }
    r.received = pipe.received();
    r.consumed = pipe.consumed();
    r.hash = hash;
    // What is left after the body (unadmitted prefix, then the socket) is the next request's.
    r.left_on_socket = prefix.len() - prefix_at;
    let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
    if let Ok(n) = s.read(&mut chunk) { r.left_on_socket += n; }
    r.status = 200;
    answer(&mut s, 200, &format!("{}", hash));
    r
}

fn bind() -> (TcpListener, u16) {
    for port in [39281u16, 39282] {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)) {
            return (l, port);
        }
    }
    panic!("ports 39281 and 39282 are both busy");
}

fn read_all(s: &mut TcpStream) -> Vec<u8> {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut out = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        match s.read(&mut b) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&b[..n]),
        }
    }
    out
}

fn status_of(bytes: &[u8]) -> u16 {
    let text = String::from_utf8_lossy(bytes);
    text.get(9..12).and_then(|t| t.parse().ok()).unwrap_or(0)
}

fn report(reports: &Arc<Mutex<Vec<Report>>>, i: usize) -> Report {
    for _ in 0..5000 {
        if let Some(r) = reports.lock().unwrap().get(i) {
            return *r;
        }
        thread::sleep(Duration::from_millis(1));
    }
    Report::default()
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let (listener, port) = bind();
    let reports: Arc<Mutex<Vec<Report>>> = Arc::new(Mutex::new(Vec::new()));
    let rs = reports.clone();
    let server = thread::spawn(move || {
        for _ in 0..4 {
            if let Ok((s, _)) = listener.accept() {
                let r = serve_one(s);
                rs.lock().unwrap().push(r);
            }
        }
    });

    // 1. The big body, then bytes that belong to a next request.
    let rss_before = peak_rss_kib();
    let started = Instant::now();
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let head = format!("POST /upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n", BIG);
    s.write_all(head.as_bytes()).unwrap();
    let mut buf = vec![0u8; 65536];
    let mut i = 0u64;
    while i < BIG {
        let k = std::cmp::min(buf.len() as u64, BIG - i) as usize;
        for j in 0..k { buf[j] = pattern(i + j as u64); }
        s.write_all(&buf[..k]).unwrap();
        i += k as u64;
    }
    let sent_at = started.elapsed();
    s.write_all(TRAILING).unwrap();
    let reply = read_all(&mut s);
    let done_at = started.elapsed();
    let rss_after = peak_rss_kib();
    let r = report(&reports, 0);
    c.check(status_of(&reply) == 200, "32 MiB body: 200");
    c.check(r.received == BIG && r.consumed == BIG, "32 MiB body: received and consumed exactly the declared length");
    c.check(r.hash == pattern_hash(BIG), "32 MiB body: bytes intact (FNV-1a of the pattern)");
    c.check(r.high_water <= r.capacity && r.capacity == WANTED_CAPACITY, &format!("buffered never above capacity (high water {} of {})", r.high_water, r.capacity));
    c.check(r.stalls > 0, &format!("the loop stopped reading while the pipe was full ({} stalled turns)", r.stalls));
    c.check(r.left_on_socket == TRAILING.len(), &format!("bytes after the body left unread ({} of {})", r.left_on_socket, TRAILING.len()));
    let growth = rss_after.saturating_sub(rss_before);
    c.check(growth < 8 * 1024, &format!("peak RSS grew {} KiB while 32 MiB moved (bound 8 MiB)", growth));
    println!("big body: client finished writing at {:?}, reply at {:?}; peak RSS {} -> {} KiB; server high water {} B, {} stalled turns",
             sent_at, done_at, rss_before, rss_after, r.high_water, r.stalls);
    drop(s);

    // 2. Early close.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(b"POST /upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100000\r\n\r\n").unwrap();
    s.write_all(&vec![7u8; 30000]).unwrap();
    let _ = s.shutdown(Shutdown::Write);
    let reply = read_all(&mut s);
    let r = report(&reports, 1);
    c.check(status_of(&reply) == 400 && String::from_utf8_lossy(&reply).contains("body.truncated"),
            "early close: 400 body.truncated");
    c.check(r.received == 30000, "early close: the 30000 bytes sent were received, none invented");

    // 3. Over the route limit: refused before any body byte is read.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let head = format!("POST /upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n", ROUTE_LIMIT + 1);
    s.write_all(head.as_bytes()).unwrap();
    let reply = read_all(&mut s);
    let r = report(&reports, 2);
    c.check(status_of(&reply) == 413 && r.received == 0, "over the limit: 413 with no body byte read (main's body_length)");

    // 4. Chunked: main's one interpretation answers 501; the pipe is never opened.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(b"POST /upload HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n").unwrap();
    let reply = read_all(&mut s);
    c.check(status_of(&reply) == 501, "Transfer-Encoding: chunked is 501 from main's body_length");

    let _ = server.join();
    println!("http_body_backpressure: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
