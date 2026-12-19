//! `http_stream_loopback`: chunked bodies over a real TCP connection, both directions, with
//! bounded memory, and every malformed or smuggling-shaped request refused with its status.
//!
//! TEST ONLY. This file contains a tiny blocking accept loop of its own so the framing library
//! can be exercised over TCP. It is NOT a server, is linked into no app, and is on no request
//! path: Cascabel's one HTTP interpretation is `server/src/http.rs` (`parse_head`,
//! `body_length`), and production serving is `runtime/production`. The head reading and body
//! planning below (`test_head`) exist only here, to drive `request_framing` and the decoder
//! end to end; docs/streaming.md §8 names the single place the server would call them.
//!
//! The test loop listens on 127.0.0.1:39281 (39282 if busy). It reads each request head with core's proved parser, plans the body with
//! `request_framing` and the route's limit (`/small`: 1 KiB, else 64 MiB), streams a chunked
//! body through `ChunkedReader` (hashing it, keeping none of it), and answers a large chunked
//! response through `ChunkedWriter`. The client streams its upload through `ChunkedWriter` and
//! reads the response through `ChunkedReader`, also without holding either body.
//!
//! Memory: the process's peak RSS (VmHWM) is read before and after the transfer, and each
//! reader reports its buffer high-water mark. Last line: `http_stream_loopback: N passed, M failed`.

use std::io::{BufWriter, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cascabel_http_stream::{BodyLimit, Limits};
use cascabel_http_stream_shell::{peak_rss_kib, ChunkedReader, ChunkedWriter};
use test_head::{plan_body, read_head, Body};

/// Test-only head reading and body planning (moved here from the shell so no library offers a
/// second way to read a request head). Core's `find_head_end`/`parse_head`, then
/// `request_framing`.
mod test_head {
    use std::io::Read;
    use cascabel_core::{find_head_end, parse_head, MAX_HEAD_BYTES};
    use cascabel_http_stream::{request_framing, Field, Framing};

    /// A request head read from a stream: method, target, HTTP minor version, the fields, and
    /// the bytes read past the head.
    pub struct Head {
        pub method: Vec<u8>,
        pub target: Vec<u8>,
        pub minor: u8,
        pub fields: Vec<Field>,
        pub rest: Vec<u8>,
    }

    /// Reads and parses a request head (core's proved `find_head_end` and `parse_head`). Errors
    /// are statuses: 400, 431, 505; `Ok(None)` if the peer closed before sending anything.
    pub fn read_head<R: Read>(inner: &mut R) -> Result<Option<Head>, u16> {
        let mut buf: Vec<u8> = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(end) = find_head_end(&buf) {
                let spans = parse_head(&buf[..end])?;
                let mut fields = Vec::new();
                for p in spans.headers.iter() {
                    fields.push(Field { name: buf[p.key.start..p.key.end].to_vec(), value: buf[p.value.start..p.value.end].to_vec() });
                }
                return Ok(Some(Head {
                    method: buf[spans.line.method.start..spans.line.method.end].to_vec(),
                    target: buf[spans.line.target.start..spans.line.target.end].to_vec(),
                    minor: spans.line.minor,
                    fields,
                    rest: buf[end..].to_vec(),
                }));
            }
            if buf.len() > MAX_HEAD_BYTES {
                return Err(431);
            }
            let n = match inner.read(&mut chunk) {
                Ok(n) => n,
                Err(_) => return Err(400),
            };
            if n == 0 {
                if buf.is_empty() {
                    return Ok(None);
                }
                return Err(400);
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// How to read a request's body, from its framing and the route's limit.
    pub enum Body {
        /// No body.
        Empty,
        /// Exactly this many bytes (the prefix bytes count toward it).
        Length(u64),
        /// A chunked body.
        Chunked,
    }

    /// The body plan for a request: `request_framing` (refusals map to 400 or 501), then the
    /// route's limit (`Content-Length` above it is 413 before any body byte is read).
    pub fn plan_body(minor: u8, fields: &[Field], max_total: u64) -> Result<Body, u16> {
        match request_framing(minor, fields) {
            Ok(Framing::Empty) => Ok(Body::Empty),
            Ok(Framing::Length(n)) => {
                if n > max_total {
                    Err(413)
                } else {
                    Ok(Body::Length(n))
                }
            }
            Ok(Framing::Chunked) => Ok(Body::Chunked),
            Err(e) => Err(e.status()),
        }
    }
}

const BIG_LIMIT: u64 = 64 * 1024 * 1024;
const SMALL_LIMIT: u64 = 1024;
const UPLOAD: u64 = 5 * 1024 * 1024 + 12345;
const DOWNLOAD: u64 = 6 * 1024 * 1024 + 777;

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

fn pattern(seed: u64, i: u64) -> u8 {
    ((i.wrapping_mul(2654435761).wrapping_add(seed.wrapping_mul(40503))) >> 11) as u8
}

struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf29ce484222325)
    }
    fn add(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= *b as u64;
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
}

fn pattern_hash(seed: u64, n: u64) -> u64 {
    let mut h = Fnv::new();
    let mut buf = [0u8; 8192];
    let mut i = 0;
    while i < n {
        let k = std::cmp::min(8192, (n - i) as usize);
        for j in 0..k {
            buf[j] = pattern(seed, i + j as u64);
        }
        h.add(&buf[..k]);
        i += k as u64;
    }
    h.0
}

struct Stats {
    server_high_water: usize,
    uploads: u64,
}

fn respond(s: &mut TcpStream, status: u16, why: &str) {
    let text = format!("HTTP/1.1 {} {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", status, why);
    let _ = s.write_all(text.as_bytes());
    let _ = s.flush();
}

/// Closes after answering, draining what the client still sends so it reads the answer.
fn close(s: TcpStream) {
    let mut s = s;
    let _ = s.shutdown(Shutdown::Write);
    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
    let mut sink = [0u8; 4096];
    loop {
        match s.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

fn query_n(target: &[u8]) -> u64 {
    let t = String::from_utf8_lossy(target).to_string();
    match t.find("n=") {
        Some(at) => t[at + 2..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0),
        None => 0,
    }
}

fn note_high_water(stats: &Arc<Mutex<Stats>>, hw: usize, finished: bool) {
    if let Ok(mut st) = stats.lock() {
        if hw > st.server_high_water {
            st.server_high_water = hw;
        }
        if finished {
            st.uploads += 1;
        }
    }
}

fn handle(s: TcpStream, stats: &Arc<Mutex<Stats>>) {
    let mut s = s;
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let head = match read_head(&mut s) {
        Ok(Some(h)) => h,
        Ok(None) => return,
        Err(status) => {
            respond(&mut s, status, "bad head");
            close(s);
            return;
        }
    };
    let limit = if head.target.starts_with(b"/small") { SMALL_LIMIT } else { BIG_LIMIT };
    let mut hash = Fnv::new();
    let mut count: u64 = 0;
    let mut refused: Option<u16> = None;
    match plan_body(head.minor, &head.fields, limit) {
        Err(status) => refused = Some(status),
        Ok(Body::Empty) => {}
        Ok(Body::Length(n)) => {
            let mut have: Vec<u8> = head.rest.clone();
            let mut buf = [0u8; 8192];
            while (have.len() as u64) < n {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => have.extend_from_slice(&buf[..k]),
                }
            }
            let take = std::cmp::min(n as usize, have.len());
            hash.add(&have[..take]);
            count = take as u64;
        }
        Ok(Body::Chunked) => {
            let mut r = ChunkedReader::with_prefix(&mut s, &head.rest, Limits::new(BodyLimit::new(limit)));
            let mut buf = [0u8; 8192];
            loop {
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(k) => {
                        hash.add(&buf[..k]);
                        count += k as u64;
                    }
                    Err(_) => {
                        refused = Some(match r.refusal() {
                            Some(e) => e.status(),
                            None => 400,
                        });
                        break;
                    }
                }
            }
            note_high_water(stats, r.high_water(), refused.is_none());
        }
    }
    if let Some(status) = refused {
        respond(&mut s, status, "refused");
        close(s);
        return;
    }
    // The response: a chunked body of n bytes (its length is not given up front).
    let n = query_n(&head.target);
    let response_head = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-Count: {}\r\nX-Hash: {:016x}\r\nConnection: close\r\n\r\n",
        count, hash.0
    );
    if s.write_all(response_head.as_bytes()).is_err() {
        return;
    }
    {
        let mut w = ChunkedWriter::new(BufWriter::with_capacity(16384, &mut s));
        let mut buf = [0u8; 8192];
        let mut i = 0u64;
        let mut ok = true;
        while i < n && ok {
            let k = std::cmp::min(1 + (i % 8191) as usize, (n - i) as usize);
            for j in 0..k {
                buf[j] = pattern(7, i + j as u64);
            }
            ok = w.write_all(&buf[..k]).is_ok();
            i += k as u64;
        }
        if ok {
            let digest = format!("{:016x}", pattern_hash(7, n));
            let _ = w.finish_with_trailers(&[(b"X-Body-Hash", digest.as_bytes())]);
        }
    }
    close(s);
}

fn start_server(stats: Arc<Mutex<Stats>>) -> u16 {
    let mut port = 39281;
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => break l,
            Err(_) => {
                port += 1;
                if port > 39282 {
                    panic!("ports 39281 and 39282 are both busy");
                }
            }
        }
    };
    std::thread::spawn(move || {
        for s in listener.incoming() {
            if let Ok(s) = s {
                handle(s, &stats);
            }
        }
    });
    port
}

/// A response: status, header fields, the bytes read past the head.
fn read_response_head(s: &mut TcpStream) -> Option<(u16, Vec<(String, String)>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let text = String::from_utf8_lossy(&buf[..at]).to_string();
            let mut lines = text.split("\r\n");
            let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
            let mut fields = Vec::new();
            for line in lines {
                if let Some(c) = line.find(':') {
                    fields.push((line[..c].to_ascii_lowercase(), line[c + 1..].trim().to_string()));
                }
            }
            return Some((status, fields, buf[at + 4..].to_vec()));
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(k) => buf.extend_from_slice(&chunk[..k]),
        }
    }
}

fn field(fields: &[(String, String)], name: &str) -> Option<String> {
    fields.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
}

fn transfer(c: &mut Checks, port: u16) -> usize {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
    let head = format!("POST /upload?n={} HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n", DOWNLOAD);
    s.write_all(head.as_bytes()).expect("head");
    // The upload, generated as it is sent, in slices of varying size.
    {
        let mut w = ChunkedWriter::new(BufWriter::with_capacity(16384, &mut s));
        let mut buf = vec![0u8; 20000];
        let mut i = 0u64;
        let mut size = 1usize;
        while i < UPLOAD {
            size = (size * 7 + 13) % 20000 + 1;
            let k = std::cmp::min(size, (UPLOAD - i) as usize);
            for j in 0..k {
                buf[j] = pattern(3, i + j as u64);
            }
            w.write_all(&buf[..k]).expect("upload");
            i += k as u64;
        }
        w.finish().expect("finish");
    }
    let (status, fields, rest) = match read_response_head(&mut s) {
        Some(r) => r,
        None => {
            c.check(false, "transfer: no response");
            return 0;
        }
    };
    c.check(status == 200, &format!("transfer: status {}", status));
    c.check(field(&fields, "x-count") == Some(UPLOAD.to_string()), "server decoded every upload byte");
    c.check(field(&fields, "x-hash") == Some(format!("{:016x}", pattern_hash(3, UPLOAD))), "server's hash of the upload matches");
    c.check(
        field(&fields, "transfer-encoding") == Some("chunked".to_string()) && field(&fields, "content-length").is_none(),
        "response is chunked",
    );
    let mut r = ChunkedReader::with_prefix(&mut s, &rest, Limits::new(BodyLimit::new(BIG_LIMIT)));
    let mut h = Fnv::new();
    let mut n = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => {
                h.add(&buf[..k]);
                n += k as u64;
            }
            Err(e) => {
                c.check(false, &format!("download refused: {}", e));
                break;
            }
        }
    }
    c.check(n == DOWNLOAD, &format!("downloaded {} of {} bytes", n, DOWNLOAD));
    c.check(h.0 == pattern_hash(7, DOWNLOAD), "download hash matches");
    r.high_water()
}

fn status_of(port: u16, raw: &[u8]) -> Option<u16> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.write_all(raw);
    let _ = s.shutdown(Shutdown::Write);
    read_response_head(&mut s).map(|(st, _, _)| st)
}

fn check_refusals(c: &mut Checks, port: u16) {
    let te = "POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n";
    let with_body = |body: &str| -> Vec<u8> { format!("{}{}", te, body).into_bytes() };
    let big_chunk = with_body(&format!("{:x}\r\n", 32 * 1024 * 1024));
    let small_body = format!(
        "POST /small HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n7d0\r\n{}\r\n0\r\n\r\n",
        "x".repeat(2000)
    )
    .into_bytes();
    let vectors: Vec<(&str, Vec<u8>, u16)> = vec![
        ("TE and CL (CL.TE / TE.CL smuggling)", b"POST /upload HTTP/1.1\r\nHost: a\r\nContent-Length: 6\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\nG".to_vec(), 400),
        ("CL after TE", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("two differing Content-Length", b"POST /upload HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello!".to_vec(), 400),
        ("Content-Length list", b"POST /upload HTTP/1.1\r\nHost: a\r\nContent-Length: 5, 5\r\n\r\nhello".to_vec(), 400),
        ("Content-Length with a sign", b"POST /upload HTTP/1.1\r\nHost: a\r\nContent-Length: +5\r\n\r\nhello".to_vec(), 400),
        ("chunked twice", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked, chunked\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("chunked in two fields", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("chunked not final", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked, identity\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("xchunked", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: xchunked\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("chunked with a parameter", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked;x=1\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("gzip before chunked (unsupported)", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n".to_vec(), 501),
        ("TE in HTTP/1.0", b"POST /upload HTTP/1.0\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("obs-fold continuation of TE", b"POST /upload HTTP/1.1\r\nHost: a\r\nTransfer-Encoding:\r\n chunked\r\n\r\n0\r\n\r\n".to_vec(), 400),
        ("bare LF in a chunk-size line", with_body("5\nhello\r\n0\r\n\r\n"), 400),
        ("bare LF after chunk data", with_body("5\r\nhello\n0\r\n\r\n"), 400),
        ("bare CR", with_body("5\rhello"), 400),
        ("chunk longer than declared", with_body("3\r\nhello\r\n0\r\n\r\n"), 400),
        ("0x prefix", with_body("0x5\r\nhello\r\n0\r\n\r\n"), 400),
        ("17 size digits", with_body("00000000000000005\r\nhello\r\n0\r\n\r\n"), 400),
        ("hex overflow", with_body("FFFFFFFFFFFFFFFFFFFF\r\n"), 413),
        ("chunk above max_chunk", big_chunk, 413),
        ("chunked body above the route limit", small_body, 413),
        ("Content-Length above the route limit", b"POST /small HTTP/1.1\r\nHost: a\r\nContent-Length: 5000\r\n\r\n".to_vec(), 413),
        ("forbidden trailer", with_body("5\r\nhello\r\n0\r\nContent-Length: 5\r\n\r\n"), 400),
        ("obs-fold in trailers", with_body("0\r\nX: 1\r\n folded\r\n\r\n"), 400),
        ("control byte in an extension", with_body("5;\x01\r\nhello\r\n0\r\n\r\n"), 400),
        ("space before the colon of a trailer", with_body("0\r\nX : 1\r\n\r\n"), 400),
        ("body cut short", with_body("5\r\nhel"), 400),
    ];
    let mut n = 0;
    for (name, raw, want) in vectors.iter() {
        let got = status_of(port, raw);
        c.check(got == Some(*want), &format!("{}: got {:?}, want {}", name, got, want));
        n += 1;
    }
    let ok = status_of(port, b"POST /small HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5;e=1\r\nhello\r\n0\r\nX-Sum: 5\r\n\r\n");
    c.check(ok == Some(200), "a valid chunked body with an extension and a trailer is served");
    println!("refusal vectors over TCP: {}", n);
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let stats = Arc::new(Mutex::new(Stats { server_high_water: 0, uploads: 0 }));
    let port = start_server(stats.clone());
    std::thread::sleep(Duration::from_millis(50));
    // Warm up both paths once, so the baseline includes thread stacks and buffers.
    let warm = status_of(port, b"POST /upload?n=100 HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n");
    c.check(warm == Some(200), "warm-up request");
    let before = peak_rss_kib();
    let started = std::time::Instant::now();
    let client_hw = transfer(&mut c, port);
    let seconds = started.elapsed().as_secs_f64();
    let after = peak_rss_kib();
    let (server_hw, uploads) = match stats.lock() {
        Ok(st) => (st.server_high_water, st.uploads),
        Err(_) => (0, 0),
    };
    let moved = UPLOAD + DOWNLOAD;
    println!(
        "transfer: {} bytes up + {} bytes down chunked in {:.2} s; peak RSS {} KiB -> {} KiB (+{} KiB); reader buffers: server {} B, client {} B",
        UPLOAD, DOWNLOAD, seconds, before, after, after.saturating_sub(before), server_hw, client_hw
    );
    c.check(uploads >= 2, "server finished the uploads");
    c.check(UPLOAD > 4 * 1024 * 1024 && DOWNLOAD > 4 * 1024 * 1024, "more than 4 MiB each way");
    c.check(server_hw <= 2 * 16384 && client_hw <= 2 * 16384, "reader buffers stay within 32 KiB");
    c.check(after.saturating_sub(before) * 1024 < moved / 4, "peak RSS grew by less than a quarter of the bytes moved");
    check_refusals(&mut c, port);
    println!("http_stream_loopback: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
