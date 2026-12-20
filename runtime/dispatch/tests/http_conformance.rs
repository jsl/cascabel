//! Portable 5-path live HTTP conformance, response-framing, header-ownership,
//! and request-framing regression suite.
//!
//! Exercises all 5 live Cascabel HTTP paths:
//!   1. in-memory:        cascabel::http::parse_request + router.handle + Response::{to_bytes, stream_head}
//!   2. blocking:         cascabel::server::serve_with
//!   3. reactor:          cascabel::reactor::serve_until
//!   4. worker:           cascabel_dispatch::listener::serve
//!   5. budgeted_worker:  cascabel_dispatch::listener::serve_bounded (max_request_bytes=256)
//!
//! Options:
//!   --port-base N   Bind 127.0.0.1:N..N+3 (default: $CONFORMANCE_PORT_BASE or 0 for OS-assigned ephemeral ports)
//!   --seed N        Seed for deterministic --exhaustive fuzzing (decimal or 0x hex)
//!   --fast          Default fast suite (47x5 cross-path + 74 response + live call-site & audit checks)
//!   --exhaustive    Add multi-offset split delivery and seeded live framing fuzz over all 4 socket paths

use cascabel::duplex::{Reply, Session};
use cascabel::http::{parse_request, reason_phrase, Method, Request, Response, ResponseSerializeError};
use cascabel::reactor;
use cascabel::router::Router;
use cascabel::server;
use cascabel::sse::EventStream;
use cascabel::{Cx, Error};
use cascabel_core::{header_name, parse_header_line, push_header, serialize_fixed_response, split_lines, HeaderName, HeaderValue, Pair, Span};
use cascabel_dispatch::listener::{self, Budgets, Limits};
use cascabel_json::Json;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

const BODY_LIMIT: usize = 64;
const BOUNDED_MAX_REQ_BYTES: usize = 256;

const CANONICAL_500_FIXED: &[u8] =
    b"HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const CANONICAL_500_STREAM: &[u8] =
    b"HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
const EXPECTED_204: &[u8] =
    b"HTTP/1.1 204 No Content\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
const EXPECTED_205: &[u8] =
    b"HTTP/1.1 205 Reset Content\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const EXPECTED_304: &[u8] =
    b"HTTP/1.1 304 Not Modified\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
const EXPECTED_SSE_200_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
const EXPECTED_SSE_204: &[u8] =
    b"HTTP/1.1 204 No Content\r\nContent-Type: text/event-stream\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
const SSE_PREAMBLE: &[u8] = b"retry: 2000\n\ndata: hello-sse\n\n";
const SSE_LEAK_PREAMBLE: &[u8] = b"retry: 2000\n\ndata: leak-sse\n\n";

struct AppState {
    calls: Arc<AtomicUsize>,
}

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng { state: if seed == 0 { 0x9e37_79b9_7f4a_7c15u64 } else { seed } }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn range(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next_u64() % (n as u64)) as usize }
    }
}

fn parse_u64_arg(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'0' && (bytes[1] == b'x' || bytes[1] == b'X') {
        let mut acc: u64 = 0;
        let mut i = 2;
        while i < bytes.len() {
            let b = bytes[i];
            let d = if b >= b'0' && b <= b'9' {
                (b - b'0') as u64
            } else if b >= b'a' && b <= b'f' {
                (b - b'a' + 10) as u64
            } else if b >= b'A' && b <= b'F' {
                (b - b'A' + 10) as u64
            } else if b == b'_' {
                i += 1;
                continue;
            } else {
                return None;
            };
            acc = acc.wrapping_mul(16).wrapping_add(d);
            i += 1;
        }
        return Some(acc);
    }
    let mut acc: u64 = 0;
    for &b in bytes.iter() {
        if b < b'0' || b > b'9' {
            return None;
        }
        acc = acc.wrapping_mul(10).wrapping_add((b - b'0') as u64);
    }
    Some(acc)
}

fn hv(s: &[u8]) -> HeaderValue {
    HeaderValue::new(s).expect("valid header value")
}

fn hex_encode(bytes: &[u8]) -> String {
    let digits = b"0123456789abcdef";
    let mut out = String::new();
    for &b in bytes.iter() {
        out.push(digits[(b >> 4) as usize] as char);
        out.push(digits[(b & 0x0f) as usize] as char);
    }
    out
}

fn format_echo(req: &Request) -> String {
    let mut out = String::new();
    out.push_str("METHOD:");
    out.push_str(req.method.as_str());
    out.push('\n');
    out.push_str("PATH:");
    out.push_str(&req.path);
    out.push('\n');
    out.push_str("QUERY:");
    out.push_str(&req.query);
    out.push('\n');
    out.push_str("HEADER_COUNT:");
    out.push_str(&req.headers.len().to_string());
    out.push('\n');
    for (k, v) in req.headers.iter() {
        out.push_str("H:");
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\n');
    }
    out.push_str("BODY_LEN:");
    out.push_str(&req.body.len().to_string());
    out.push('\n');
    out.push_str("BODY_HEX:");
    out.push_str(&hex_encode(&req.body));
    out.push('\n');
    out
}

fn echo_get(cx: &Cx, state: &AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::plain_text(&format_echo(cx.request())))
}

fn echo_post(cx: &Cx, state: &mut AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::plain_text(&format_echo(cx.request())))
}

fn empty_204(_cx: &Cx, state: &AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::new(204))
}

fn fixed_get(_cx: &Cx, state: &AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::plain_text("fixed-response-body-0123456789"))
}

fn h_204_body(_cx: &Cx, state: &AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::new(204).body(b"leak-204".to_vec()))
}

fn h_205_body(_cx: &Cx, state: &AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::new(205).body(b"leak-205".to_vec()))
}

fn h_304_body(_cx: &Cx, state: &AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::new(304).body(b"leak-304".to_vec()))
}

fn make_leaky_response(status: u16) -> Response {
    let mut r = Response::new(status)
        .header(HeaderName::Location, hv(b"/leak"))
        .body(b"secret-body".to_vec());
    r.extra_headers.push(("X-Leak", hv(b"bad")));
    r.set_oauth_cookie("secret-tok", 60).expect("set_oauth_cookie failed")
}

fn h_bad_100(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_leaky_response(100)) }
fn h_bad_101(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_leaky_response(101)) }
fn h_bad_0(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_leaky_response(0)) }
fn h_bad_99(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_leaky_response(99)) }
fn h_bad_1000(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_leaky_response(1000)) }

fn make_smuggled(name: &'static str, val: &[u8]) -> Response {
    let mut r = Response::new(200)
        .header(HeaderName::Location, hv(b"/leak"))
        .body(b"smuggled-body".to_vec());
    r.extra_headers.push((name, hv(val)));
    r.set_oauth_cookie("secret-tok", 60).expect("set_oauth_cookie failed")
}

fn h_smug_cl(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("Content-Length", b"1")) }
fn h_smug_te(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("Transfer-Encoding", b"chunked")) }
fn h_smug_conn(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("Connection", b"keep-alive")) }
fn h_smug_upgrade(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("Upgrade", b"h2c")) }
fn h_smug_trailer(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("Trailer", b"X-T")) }
fn h_smug_cookie(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("Set-Cookie", b"evil=1")) }
fn h_smug_badname(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("Bad:Name", b"1")) }
fn h_smug_empty(_cx: &Cx, s: &AppState) -> Result<Response, Error> { s.calls.fetch_add(1, Ordering::SeqCst); Ok(make_smuggled("", b"1")) }

fn make_sse_response(status: u16, preamble: &[u8], smuggle_te: bool, leak_hdr: bool) -> Response {
    let mut r = Response::new(status);
    if leak_hdr {
        r = r.header(HeaderName::Location, hv(b"/leak"));
        r.extra_headers.push(("X-Leak", hv(b"sse")));
    } else {
        r = r.header(HeaderName::ContentType, hv(b"text/event-stream"));
    }
    if smuggle_te {
        r.extra_headers.push(("Transfer-Encoding", hv(b"chunked")));
    }
    r.stream = Some(Arc::new(EventStream {
        preamble: preamble.to_vec(),
        subscription: None,
        heartbeat_ms: 1000,
        write_timeout_ms: 1000,
        websocket: None,
        ws_idle_ms: 1000,
        max_client_frame: 0,
    }));
    r
}

fn h_sse_200(_cx: &Cx, s: &AppState) -> Result<Response, Error> {
    s.calls.fetch_add(1, Ordering::SeqCst);
    Ok(make_sse_response(200, SSE_PREAMBLE, false, false))
}

fn h_sse_204(_cx: &Cx, s: &AppState) -> Result<Response, Error> {
    s.calls.fetch_add(1, Ordering::SeqCst);
    Ok(make_sse_response(204, SSE_LEAK_PREAMBLE, false, false))
}

fn h_sse_100(_cx: &Cx, s: &AppState) -> Result<Response, Error> {
    s.calls.fetch_add(1, Ordering::SeqCst);
    Ok(make_sse_response(100, SSE_LEAK_PREAMBLE, false, true))
}

fn h_sse_smug_te(_cx: &Cx, s: &AppState) -> Result<Response, Error> {
    s.calls.fetch_add(1, Ordering::SeqCst);
    Ok(make_sse_response(200, SSE_LEAK_PREAMBLE, true, true))
}

fn build_router() -> Router<AppState> {
    Router::public()
        .body_limit(BODY_LIMIT)
        .public_get("/echo", echo_get)
        .public_post("/echo", echo_post)
        .public_get("/empty204", empty_204)
        .public_get("/fixed", fixed_get)
        .public_get("/r204", h_204_body)
        .public_get("/r205", h_205_body)
        .public_get("/r304", h_304_body)
        .public_get("/bad100", h_bad_100)
        .public_get("/bad101", h_bad_101)
        .public_get("/bad0", h_bad_0)
        .public_get("/bad99", h_bad_99)
        .public_get("/bad1000", h_bad_1000)
        .public_get("/smug-cl", h_smug_cl)
        .public_get("/smug-te", h_smug_te)
        .public_get("/smug-conn", h_smug_conn)
        .public_get("/smug-upgrade", h_smug_upgrade)
        .public_get("/smug-trailer", h_smug_trailer)
        .public_get("/smug-cookie", h_smug_cookie)
        .public_get("/smug-badname", h_smug_badname)
        .public_get("/smug-empty", h_smug_empty)
        .public_get("/sse-200", h_sse_200)
        .public_get("/sse-204", h_sse_204)
        .public_get("/sse-100", h_sse_100)
        .public_get("/sse-smug-te", h_sse_smug_te)
        .build()
        .expect("router build failed")
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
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

fn parse_status(resp: &[u8]) -> Option<u16> {
    if resp.len() < 12 || !resp.starts_with(b"HTTP/1.1 ") {
        return None;
    }
    std::str::from_utf8(&resp[9..12]).ok()?.parse::<u16>().ok()
}

fn check_head_cl_and_empty_body(resp: &[u8]) -> Option<usize> {
    let sep = find_bytes(resp, b"\r\n\r\n")?;
    if sep + 4 != resp.len() {
        return None;
    }
    let head = String::from_utf8_lossy(&resp[..sep]);
    for line in head.split("\r\n") {
        if line.to_ascii_lowercase().starts_with("content-length:") {
            return line[15..].trim().parse::<usize>().ok();
        }
    }
    None
}

fn head_has_header_ic(resp: &[u8], name: &str) -> bool {
    let sep = find_bytes(resp, b"\r\n\r\n").unwrap_or(resp.len());
    let head = String::from_utf8_lossy(&resp[..sep]);
    let prefix = format!("{}:", name.to_ascii_lowercase());
    for line in head.split("\r\n") {
        if line.to_ascii_lowercase().starts_with(prefix.as_str()) {
            return true;
        }
    }
    false
}

fn repeat_byte(b: u8, count: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(count);
    for _ in 0..count {
        v.push(b);
    }
    v
}

fn make_head_of_len(target_len: usize) -> Vec<u8> {
    let prefix = b"GET /echo HTTP/1.1\r\nHost: localhost\r\nX-Pad: ";
    let suffix = b"\r\n\r\n";
    let pad_len = target_len - prefix.len() - suffix.len();
    let mut out = Vec::with_capacity(target_len);
    out.extend_from_slice(prefix);
    out.extend_from_slice(&repeat_byte(b'a', pad_len));
    out.extend_from_slice(suffix);
    out
}

fn make_many_headers(total_headers: usize, trailing_line: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GET /echo HTTP/1.1\r\nHost: localhost\r\n");
    for i in 0..(total_headers - 1) {
        out.extend_from_slice(format!("X-H{:03}: v\r\n", i).as_bytes());
    }
    if let Some(bad) = trailing_line {
        out.extend_from_slice(bad);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

fn make_bounded_req(total_bytes: usize, body_len: usize) -> Vec<u8> {
    let prefix = format!("POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nX-Pad: ", body_len);
    let suffix = b"\r\n\r\n";
    let pad_len = total_bytes - prefix.len() - suffix.len() - body_len;
    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(&repeat_byte(b'p', pad_len));
    out.extend_from_slice(suffix);
    out.extend_from_slice(&repeat_byte(b'b', body_len));
    out
}

#[derive(Clone, Copy)]
enum SendMode {
    All,
    OneByte,
    SplitAt(usize),
    ShutdownAfterWrite,
    ExpectContinue(usize),
    Chunks(usize),
}

struct Case {
    name: &'static str,
    wire: Vec<u8>,
    send_mode: SendMode,
    expected_status: u16,
    expected_bounded_status: u16,
    is_head: bool,
    expect_100: bool,
    forbid_100: bool,
    bounded_exact_match: bool,
    must_contain: &'static str,
    is_204: bool,
    eof_wording_diff: bool,
}

fn case_basic(
    name: &'static str,
    wire: Vec<u8>,
    send_mode: SendMode,
    expected_status: u16,
    must_contain: &'static str,
) -> Case {
    Case {
        name,
        wire,
        send_mode,
        expected_status,
        expected_bounded_status: expected_status,
        is_head: false,
        expect_100: false,
        forbid_100: false,
        bounded_exact_match: true,
        must_contain,
        is_204: false,
        eof_wording_diff: false,
    }
}

fn case_bounded_diff(
    name: &'static str,
    wire: Vec<u8>,
    expected_status: u16,
    expected_bounded_status: u16,
    must_contain: &'static str,
) -> Case {
    Case {
        name,
        wire,
        send_mode: SendMode::All,
        expected_status,
        expected_bounded_status,
        is_head: false,
        expect_100: false,
        forbid_100: false,
        bounded_exact_match: false,
        must_contain,
        is_204: false,
        eof_wording_diff: false,
    }
}

fn build_47_corpus() -> Vec<Case> {
    let mut cases = Vec::new();

    // Group A: Supported requests (15)
    cases.push(case_basic(
        "get_basic",
        b"GET /echo HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec(),
        SendMode::All,
        200,
        "METHOD:GET\nPATH:/echo\nQUERY:\nHEADER_COUNT:1\nH:Host=localhost\nBODY_LEN:0\n",
    ));
    let mut head_case = case_basic("head_fixed", b"HEAD /fixed HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 200, "");
    head_case.is_head = true;
    cases.push(head_case);
    cases.push(case_basic("get_fixed", b"GET /fixed HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 200, "fixed-response-body-0123456789"));
    cases.push(case_basic(
        "post_body",
        b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 11\r\n\r\nhello world".to_vec(),
        SendMode::All,
        200,
        "METHOD:POST\nPATH:/echo\nQUERY:\nHEADER_COUNT:2\nH:Host=localhost\nH:Content-Length=11\nBODY_LEN:11\nBODY_HEX:68656c6c6f20776f726c64\n",
    ));
    cases.push(case_basic("post_empty_cl0", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n".to_vec(), SendMode::All, 200, "BODY_LEN:0\nBODY_HEX:\n"));
    cases.push(case_basic("query_and_fragment", b"GET /echo?a=1&b=two%20words#ignored-frag HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 200, "PATH:/echo\nQUERY:a=1&b=two%20words\n"));
    cases.push(case_basic("http_1_0_with_host", b"GET /echo HTTP/1.0\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 200, "METHOD:GET\nPATH:/echo\n"));
    cases.push(case_basic("mixed_case_http_1_1", b"GET /echo hTtP/1.1\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 200, "METHOD:GET\nPATH:/echo\n"));
    cases.push(case_basic(
        "duplicate_headers_order",
        b"GET /echo HTTP/1.1\r\nHost: localhost\r\nX-Dup: first\r\nX-Other: mid\r\nX-Dup: second\r\nX-Dup: first\r\n\r\n".to_vec(),
        SendMode::All,
        200,
        "HEADER_COUNT:5\nH:Host=localhost\nH:X-Dup=first\nH:X-Other=mid\nH:X-Dup=second\nH:X-Dup=first\n",
    ));
    cases.push(case_basic("ows_padded_header", b"GET /echo HTTP/1.1\r\nHost: localhost\r\nX-Pad: \t  val with space  \t \r\n\r\n".to_vec(), SendMode::All, 200, "H:X-Pad=val with space\n"));
    cases.push(case_basic("multiple_colons_value", b"GET /echo HTTP/1.1\r\nHost: localhost\r\nX-Colon: a:b:c::d\r\n\r\n".to_vec(), SendMode::All, 200, "H:X-Colon=a:b:c::d\n"));
    cases.push(case_basic("empty_header_value", b"GET /echo HTTP/1.1\r\nHost: localhost\r\nX-Empty:\r\nX-Empty-Ows:   \t  \r\n\r\n".to_vec(), SendMode::All, 200, "H:X-Empty=\nH:X-Empty-Ows=\n"));
    cases.push(case_basic("agreeing_numeric_cl", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 05\r\nContent-Length: 5\r\n\r\n12345".to_vec(), SendMode::All, 200, "H:Content-Length=05\nH:Content-Length=5\nBODY_LEN:5\nBODY_HEX:3132333435\n"));

    let expect_wire = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\nabcde".to_vec();
    let expect_head_len = expect_wire.len() - 5;
    let mut expect_case = case_basic(
        "expect_100_continue",
        expect_wire,
        SendMode::ExpectContinue(expect_head_len),
        200,
        "H:Expect=100-continue\nH:Content-Length=5\nBODY_LEN:5\nBODY_HEX:6162636465\n",
    );
    expect_case.expect_100 = true;
    cases.push(expect_case);

    let mut c204 = case_basic("empty_204", b"GET /empty204 HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 204, "");
    c204.is_204 = true;
    cases.push(c204);

    // Group B: Split reads over TCP (4)
    cases.push(case_basic("split_1byte_get", b"GET /echo?split=1 HTTP/1.1\r\nHost: localhost\r\nX-A: b\r\n\r\n".to_vec(), SendMode::OneByte, 200, "PATH:/echo\nQUERY:split=1\nHEADER_COUNT:2\nH:Host=localhost\nH:X-A=b\n"));
    cases.push(case_basic("split_1byte_post", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 9\r\nX-Split: yes\r\n\r\n012345678".to_vec(), SendMode::OneByte, 200, "H:X-Split=yes\nBODY_LEN:9\nBODY_HEX:303132333435363738\n"));
    let crlf_wire = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\ntest".to_vec();
    cases.push(case_basic("split_across_crlf_crlf", crlf_wire.clone(), SendMode::SplitAt(crlf_wire.len() - 6), 200, "BODY_LEN:4\nBODY_HEX:74657374\n"));
    let mid_wire = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\nabcdefghij".to_vec();
    cases.push(case_basic("split_mid_body", mid_wire.clone(), SendMode::SplitAt(mid_wire.len() - 7), 200, "BODY_LEN:10\nBODY_HEX:6162636465666768696a\n"));

    // Group C: Limit edges (10)
    cases.push(case_bounded_diff("head_exact_16384", make_head_of_len(16384), 200, 413, "BODY_LEN:0\n"));
    cases.push(case_bounded_diff("head_16385_431", make_head_of_len(16385), 431, 413, ""));
    cases.push(case_bounded_diff("headers_exact_100", make_many_headers(100, None), 200, 413, "HEADER_COUNT:100\n"));
    cases.push(case_basic("headers_101_431_single_read", make_many_headers(101, None), SendMode::All, 431, ""));
    cases.push(case_basic("headers_100_valid_plus_malformed_101st_431", make_many_headers(100, Some(b"bad header no colon")), SendMode::All, 431, ""));
    let mut headers_101_chunked = case_bounded_diff("headers_101_chunked_128", make_many_headers(101, None), 431, 413, "");
    headers_101_chunked.send_mode = SendMode::Chunks(128);
    cases.push(headers_101_chunked);

    let mut body64 = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 64\r\n\r\n".to_vec();
    body64.extend_from_slice(&repeat_byte(b'x', 64));
    cases.push(case_basic("body_exact_64", body64, SendMode::All, 200, "BODY_LEN:64\n"));
    let mut body65 = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 65\r\n\r\n".to_vec();
    body65.extend_from_slice(&repeat_byte(b'y', 65));
    cases.push(case_basic("body_65_413", body65, SendMode::All, 413, ""));
    cases.push(case_basic("bounded_exact_256", make_bounded_req(BOUNDED_MAX_REQ_BYTES, 64), SendMode::All, 200, "BODY_LEN:64\n"));
    cases.push(case_bounded_diff("bounded_257_413", make_bounded_req(BOUNDED_MAX_REQ_BYTES + 1, 64), 200, 413, "BODY_LEN:64\n"));

    // Group D: Precedence & errors (15)
    cases.push(case_basic("missing_host_400", b"GET /echo HTTP/1.1\r\n\r\n".to_vec(), SendMode::All, 400, "missing Host"));
    cases.push(case_basic("duplicate_host_400", b"GET /echo HTTP/1.1\r\nHost: localhost\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 400, "duplicate Host"));
    cases.push(case_basic("malformed_host_400", b"GET /echo HTTP/1.1\r\nHost: bad host\r\n\r\n".to_vec(), SendMode::All, 400, "malformed Host"));
    cases.push(case_basic("duplicate_content_type_400", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\ncontent-type: application/json\r\nContent-Length: 0\r\n\r\n".to_vec(), SendMode::All, 400, "duplicate Content-Type"));
    cases.push(case_basic("malformed_cl_alpha_400", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: abc\r\n\r\n".to_vec(), SendMode::All, 400, "malformed content-length"));
    cases.push(case_basic("malformed_cl_overflow_400", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1234567890123456\r\n\r\n".to_vec(), SendMode::All, 400, "malformed content-length"));
    cases.push(case_basic("conflicting_cl_400", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n12345".to_vec(), SendMode::All, 400, "conflicting content-length"));
    cases.push(case_basic("te_chunked_501", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec(), SendMode::All, 501, ""));
    cases.push(case_basic("cl_malformed_before_te_400", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: abc\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(), SendMode::All, 400, "malformed content-length"));
    cases.push(case_basic("te_before_cl_malformed_501", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\nContent-Length: abc\r\n\r\n".to_vec(), SendMode::All, 501, ""));
    cases.push(case_basic("http_2_0_505", b"GET /echo HTTP/2.0\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 505, ""));
    cases.push(case_basic("bad_target_http_2_0_400", b"GET no-slash HTTP/2.0\r\nHost: localhost\r\n\r\n".to_vec(), SendMode::All, 400, "malformed request head"));
    let mut non_utf8 = b"GET /echo HTTP/1.1\r\nHost: localhost\r\nX-Bad: ".to_vec();
    non_utf8.push(0xff);
    non_utf8.push(0xfe);
    non_utf8.extend_from_slice(b"\r\n\r\n");
    cases.push(case_basic("non_utf8_header_value_400", non_utf8, SendMode::All, 400, "not UTF-8"));
    let mut inc_head = case_basic("incomplete_head_eof_400", b"GET /echo HTTP/1.1\r\nHost: localhost\r\n".to_vec(), SendMode::ShutdownAfterWrite, 400, "incomplete request head");
    inc_head.eof_wording_diff = true;
    cases.push(inc_head);
    let mut inc_body = case_basic("incomplete_body_eof_400", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n1234".to_vec(), SendMode::ShutdownAfterWrite, 400, "incomplete request body");
    inc_body.eof_wording_diff = true;
    cases.push(inc_body);

    // Group E: Extra precedence regressions (3)
    cases.push(case_basic("body_limit_precedes_missing_host_413", b"POST /echo HTTP/1.1\r\nContent-Length: 65\r\n\r\n".to_vec(), SendMode::All, 413, ""));
    cases.push(case_basic("cl_over_limit_precedes_te_501", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 65\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(), SendMode::All, 501, ""));
    let mut dup_ct_no_100 = case_basic(
        "dup_ct_no_100_continue",
        b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\nExpect: 100-continue\r\nContent-Length: 10\r\n\r\n".to_vec(),
        SendMode::All,
        400,
        "duplicate Content-Type",
    );
    dup_ct_no_100.forbid_100 = true;
    cases.push(dup_ct_no_100);

    cases
}

struct MemTransport {
    out: Vec<u8>,
}

impl Read for MemTransport {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Ok(0)
    }
}

impl Write for MemTransport {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl server::Transport for MemTransport {
    fn set_read_timeout(&self, _timeout: Option<Duration>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_write_timeout(&self, _timeout: Option<Duration>) -> std::io::Result<()> {
        Ok(())
    }
}

fn run_in_memory(router: &Router<AppState>, state: &RwLock<AppState>, wire: &[u8]) -> Vec<u8> {
    let (response, head_only) = match parse_request(wire, router.body_limit()) {
        Ok(req) => {
            let head_only = req.method == Method::Head;
            (router.handle(req, state), head_only)
        }
        Err(err) => (Response::from_error(&err), false),
    };
    if response.stream.is_some() {
        if head_only {
            return response.stream_head();
        }
        let mut mem = MemTransport { out: Vec::new() };
        cascabel::sse::run(&mut mem, &response);
        return mem.out;
    }
    response.to_bytes(head_only)
}

fn read_all_with_timeout(stream: &mut TcpStream) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => break,
            Err(_) => break,
        }
    }
    out
}

fn read_until_100(stream: &mut TcpStream) -> (bool, Vec<u8>) {
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];
    let preface = b"HTTP/1.1 100 Continue\r\n\r\n";
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match stream.read(&mut buf) {
            Ok(0) => return (false, out),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.starts_with(preface) {
                    return (true, out[preface.len()..].to_vec());
                }
                if out.starts_with(b"HTTP/1.1 ") && out.len() >= 12 && &out[9..12] != b"100" {
                    return (false, out);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => break,
            Err(_) => return (false, out),
        }
    }
    (false, out)
}

fn send_socket(port: u16, wire: &[u8], mode: SendMode) -> (bool, Vec<u8>) {
    let addr = format!("127.0.0.1:{}", port);
    let mut stream = TcpStream::connect(addr.as_str()).expect("connect failed");
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    match mode {
        SendMode::All => {
            let _ = stream.write_all(wire);
            let _ = stream.flush();
            let raw = read_all_with_timeout(&mut stream);
            let preface = b"HTTP/1.1 100 Continue\r\n\r\n";
            if raw.starts_with(preface) {
                (true, raw[preface.len()..].to_vec())
            } else {
                (false, raw)
            }
        }
        SendMode::SplitAt(at) => {
            let split = if at < wire.len() { at } else { wire.len() };
            let _ = stream.write_all(&wire[..split]);
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(5));
            let _ = stream.write_all(&wire[split..]);
            let _ = stream.flush();
            (false, read_all_with_timeout(&mut stream))
        }
        SendMode::OneByte => {
            let mut i = 0;
            while i < wire.len() {
                if stream.write_all(&wire[i..i + 1]).is_err() {
                    break;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(1));
                i += 1;
            }
            (false, read_all_with_timeout(&mut stream))
        }
        SendMode::Chunks(size) => {
            let mut i = 0;
            while i < wire.len() {
                let end = if i + size < wire.len() { i + size } else { wire.len() };
                if stream.write_all(&wire[i..end]).is_err() {
                    break;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(2));
                i = end;
            }
            (false, read_all_with_timeout(&mut stream))
        }
        SendMode::ShutdownAfterWrite => {
            let _ = stream.write_all(wire);
            let _ = stream.flush();
            let _ = stream.shutdown(Shutdown::Write);
            (false, read_all_with_timeout(&mut stream))
        }
        SendMode::ExpectContinue(head_len) => {
            let split = if head_len < wire.len() { head_len } else { wire.len() };
            let _ = stream.write_all(&wire[..split]);
            let _ = stream.flush();
            let (got_100, mut resp) = read_until_100(&mut stream);
            if got_100 {
                let _ = stream.write_all(&wire[split..]);
                let _ = stream.flush();
                let tail = read_all_with_timeout(&mut stream);
                resp.extend_from_slice(&tail);
            }
            (got_100, resp)
        }
    }
}

fn bind_listener(port_base: u16, offset: u16) -> (TcpListener, u16) {
    let port = if port_base == 0 { 0 } else { port_base + offset };
    let addr = format!("127.0.0.1:{}", port);
    let listener = TcpListener::bind(addr.as_str()).expect("bind failed");
    let actual = listener.local_addr().expect("local_addr").port();
    (listener, actual)
}

fn wait_port_ready(port: u16) {
    let addr = format!("127.0.0.1:{}", port);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if TcpStream::connect(addr.as_str()).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("server on port {} did not become ready", port);
}

fn base_limits() -> Limits {
    Limits {
        connections: 16,
        handshakes: 8,
        streams: 8,
        workers: 2,
        requests: 16,
        reply_bytes: 65536,
        request_timeout: Duration::from_secs(3),
        transport_timeout: Duration::from_secs(3),
        grace: Duration::from_secs(2),
    }
}

struct Tally {
    passed: usize,
    failed: usize,
    documented_diffs: usize,
}

impl Tally {
    fn check(&mut self, name: &str, ok: bool, detail: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            if detail.is_empty() {
                println!("FAIL {}", name);
            } else {
                println!("FAIL {}: {}", name, detail);
            }
        }
    }
}

fn run_74_normative_response_checks(t: &mut Tally) {
    let start_pass = t.passed;
    let start_fail = t.failed;

    // 1. Core HeaderName + push_header roundtrip (51 checks)
    let all_names: [(HeaderName, &[u8]); 10] = [
        (HeaderName::ContentType, b"Content-Type"),
        (HeaderName::Location, b"Location"),
        (HeaderName::CacheControl, b"Cache-Control"),
        (HeaderName::Allow, b"Allow"),
        (HeaderName::Vary, b"Vary"),
        (HeaderName::XContentTypeOptions, b"X-Content-Type-Options"),
        (HeaderName::ContentSecurityPolicy, b"Content-Security-Policy"),
        (HeaderName::ReferrerPolicy, b"Referrer-Policy"),
        (HeaderName::XFrameOptions, b"X-Frame-Options"),
        (HeaderName::CascabelLocation, b"X-Cascabel-Location"),
    ];
    let mut all_buf = Vec::new();
    for (hn, expected) in all_names.iter() {
        t.check("resp74 core header_name", header_name(*hn) == *expected, "");
        push_header(&mut all_buf, *hn, &hv(b"val"));
    }
    let lines = split_lines(&all_buf);
    t.check("resp74 core 10 serialized lines", lines.len() == 10, "");
    for (i, sp) in lines.iter().enumerate() {
        let line_slice = &all_buf[sp.start..sp.end];
        let mut want = Vec::new();
        want.extend_from_slice(all_names[i].1);
        want.extend_from_slice(b": val");
        t.check("resp74 core line order", line_slice == want.as_slice(), "");
        let parsed = parse_header_line(line_slice, Span { start: 0, end: line_slice.len() });
        t.check("resp74 core line roundtrip", parsed.is_some(), "");
        if let Some(p) = parsed {
            t.check("resp74 core roundtrip key", &line_slice[p.key.start..p.key.end] == all_names[i].1, "");
            t.check("resp74 core roundtrip val", &line_slice[p.value.start..p.value.end] == b"val", "");
        }
    }

    // 2. 200 GET & HEAD (2 checks)
    let ok_resp = Response::new(200).header(HeaderName::ContentType, hv(b"text/plain")).body(b"hello".to_vec());
    t.check(
        "resp74 200 GET",
        ok_resp.to_bytes(false) == b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
        "",
    );
    t.check(
        "resp74 200 HEAD",
        ok_resp.to_bytes(true) == b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 5\r\nConnection: close\r\n\r\n",
        "",
    );

    // 3. 204 No Content (3 checks — converted from bug-char to NORMATIVE)
    let nc_empty = Response::new(204);
    let nc_body = Response::new(204).body(b"oops".to_vec());
    t.check("resp74 204 empty GET (normative: no CL, no body)", nc_empty.to_bytes(false) == EXPECTED_204, "");
    t.check("resp74 204 non-empty GET (normative: no CL, no body)", nc_body.to_bytes(false) == EXPECTED_204, "");
    t.check("resp74 204 non-empty HEAD (normative: no CL, no body)", nc_body.to_bytes(true) == EXPECTED_204, "");

    // 4. 304 Not Modified (4 checks — converted from bug-char to NORMATIVE)
    t.check("resp74 reason_phrase(304) == Not Modified", reason_phrase(304) == "Not Modified", "");
    let nm_empty = Response::new(304);
    let nm_body = Response::new(304).body(b"stale".to_vec());
    t.check("resp74 304 empty GET (normative)", nm_empty.to_bytes(false) == EXPECTED_304, "");
    t.check("resp74 304 non-empty GET (normative)", nm_body.to_bytes(false) == EXPECTED_304, "");
    t.check("resp74 304 non-empty HEAD (normative)", nm_body.to_bytes(true) == EXPECTED_304, "");

    // 5. 1xx standalone statuses (4 checks — converted from bug-char to NORMATIVE fail-closed 500)
    t.check("resp74 100 empty GET -> canonical 500", Response::new(100).to_bytes(false) == CANONICAL_500_FIXED, "");
    t.check("resp74 100 non-empty GET -> canonical 500", Response::new(100).body(b"hi".to_vec()).to_bytes(false) == CANONICAL_500_FIXED, "");
    t.check("resp74 reason_phrase(101) == Switching Protocols", reason_phrase(101) == "Switching Protocols", "");
    t.check("resp74 101 empty GET -> canonical 500", Response::new(101).to_bytes(false) == CANONICAL_500_FIXED, "");

    // 6. Out-of-range statuses clamped to canonical 500 (3 checks)
    for bad_status in [0u16, 99, 1000] {
        t.check(
            &format!("resp74 out-of-range {} -> canonical 500", bad_status),
            Response::new(bad_status).to_bytes(false) == CANONICAL_500_FIXED,
            "",
        );
    }

    // 7. Multi-header ordering (2 checks)
    let ordered = Response::new(200)
        .header(HeaderName::Allow, hv(b"GET"))
        .header(HeaderName::Vary, hv(b"Accept"))
        .extra_header("X-Cascabel-Stale", hv(b"1"))
        .clear_oauth_cookie()
        .body(b"ok".to_vec());
    t.check(
        "resp74 multi-header ordering to_bytes",
        ordered.to_bytes(false)
            == b"HTTP/1.1 200 OK\r\nAllow: GET\r\nVary: Accept\r\nCache-Control: no-store\r\nX-Cascabel-Stale: 1\r\nSet-Cookie: __Host-oauth=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        "",
    );
    t.check(
        "resp74 multi-header ordering stream_head",
        ordered.stream_head()
            == b"HTTP/1.1 200 OK\r\nAllow: GET\r\nVary: Accept\r\nCache-Control: no-store\r\nX-Cascabel-Stale: 1\r\nSet-Cookie: __Host-oauth=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        "",
    );

    // 8. Adapter boundary (1 check — converted from bug-char to NORMATIVE refusal)
    t.check(
        "resp74 try_extra_header forbids Content-Length",
        matches!(
            Response::new(200).try_extra_header("Content-Length", hv(b"999")),
            Err(ResponseSerializeError::ReservedHeader("Content-Length"))
        ),
        "",
    );

    // 9. Duplex pending upgrade falls back to 501 (4 checks)
    let duplex_router = Router::<()>::public()
        .duplex("/ws", |_cx, _s| {
            Ok(Session::new(
                |_j: Json| Ok(()),
                |_first| Ok(((), b"ok".to_vec())),
                |_j: Json| Ok(()),
                |_ev, _cmd| Ok(Reply::Send(b"ok".to_vec())),
            ))
        })
        .build()
        .expect("duplex router");
    let duplex_state = RwLock::new(());
    let duplex_req = Request::new(Method::Get, "/ws")
        .with_header("Host", "127.0.0.1:8080")
        .with_header("Origin", "http://127.0.0.1:8080")
        .with_header("Connection", "Upgrade")
        .with_header("Upgrade", "websocket")
        .with_header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Sec-Fetch-Site", "same-origin");
    let duplex_resp = duplex_router.handle(duplex_req, &duplex_state);
    t.check("resp74 duplex status == 101", duplex_resp.status == 101, "");
    t.check("resp74 duplex to_bytes(false) == 501", duplex_resp.to_bytes(false) == Response::new(501).to_bytes(false), "");
    t.check("resp74 duplex to_bytes(true) == 501", duplex_resp.to_bytes(true) == Response::new(501).to_bytes(true), "");
    t.check(
        "resp74 duplex to_bytes exact wire",
        duplex_resp.to_bytes(false) == b"HTTP/1.1 501 Not Implemented\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        "",
    );

    println!(
        "SECTION response_74: passed={} failed={}",
        t.passed - start_pass,
        t.failed - start_fail
    );
}

fn run_callsite_checks_on_path(
    label: &str,
    port: Option<u16>,
    router: &Router<AppState>,
    mem_state: &RwLock<AppState>,
    calls: &Arc<AtomicUsize>,
    is_bounded: bool,
    t: &mut Tally,
) {
    let start_pass = t.passed;
    let start_fail = t.failed;
    let mut rejected_calls = 0usize;

    let exec = |wire: &[u8], mode: SendMode| -> (bool, Vec<u8>, usize) {
        let before = calls.load(Ordering::SeqCst);
        let (got_100, bytes) = match port {
            None => (false, run_in_memory(router, mem_state, wire)),
            Some(p) => send_socket(p, wire, mode),
        };
        let delta = calls.load(Ordering::SeqCst) - before;
        (got_100, bytes, delta)
    };

    // Response framing routes.
    let fixed_cases: [(&str, &[u8], &[u8]); 8] = [
        ("r204", b"GET /r204 HTTP/1.1\r\nHost: localhost\r\n\r\n", EXPECTED_204),
        ("r205", b"GET /r205 HTTP/1.1\r\nHost: localhost\r\n\r\n", EXPECTED_205),
        ("r304", b"GET /r304 HTTP/1.1\r\nHost: localhost\r\n\r\n", EXPECTED_304),
        ("bad100", b"GET /bad100 HTTP/1.1\r\nHost: localhost\r\n\r\n", CANONICAL_500_FIXED),
        ("bad101", b"GET /bad101 HTTP/1.1\r\nHost: localhost\r\n\r\n", CANONICAL_500_FIXED),
        ("bad0", b"GET /bad0 HTTP/1.1\r\nHost: localhost\r\n\r\n", CANONICAL_500_FIXED),
        ("bad99", b"GET /bad99 HTTP/1.1\r\nHost: localhost\r\n\r\n", CANONICAL_500_FIXED),
        ("bad1000", b"GET /bad1000 HTTP/1.1\r\nHost: localhost\r\n\r\n", CANONICAL_500_FIXED),
    ];
    for (name, wire, want) in fixed_cases.iter() {
        let (_, got, _) = exec(wire, SendMode::All);
        t.check(&format!("[{}] {}", label, name), got == *want, &format!("got={:?}", String::from_utf8_lossy(&got)));
    }

    // Header ownership / smuggling routes.
    let smug_routes: [&str; 8] = [
        "/smug-cl", "/smug-te", "/smug-conn", "/smug-upgrade",
        "/smug-trailer", "/smug-cookie", "/smug-badname", "/smug-empty",
    ];
    for path in smug_routes.iter() {
        let wire = format!("GET {} HTTP/1.1\r\nHost: localhost\r\n\r\n", path);
        let (_, got, _) = exec(wire.as_bytes(), SendMode::All);
        t.check(&format!("[{}] {}", label, path), got == CANONICAL_500_FIXED, &format!("got={:?}", String::from_utf8_lossy(&got)));
    }

    // SSE routes including HEAD /sse-200 audit nit.
    {
        let (_, got, _) = exec(b"GET /sse-200 HTTP/1.1\r\nHost: localhost\r\n\r\n", SendMode::All);
        let ok = got.starts_with(EXPECTED_SSE_200_HEAD) && got.ends_with(SSE_PREAMBLE) && !head_has_header_ic(&got, "Content-Length");
        t.check(&format!("[{}] GET /sse-200", label), ok, &format!("got={:?}", String::from_utf8_lossy(&got)));

        let (_, got_head, _) = exec(b"HEAD /sse-200 HTTP/1.1\r\nHost: localhost\r\n\r\n", SendMode::All);
        let head_ok = got_head == EXPECTED_SSE_200_HEAD && !head_has_header_ic(&got_head, "Content-Length") && find_bytes(&got_head, b"retry:").is_none();
        t.check(&format!("[{}] HEAD /sse-200 (head only, no preamble)", label), head_ok, &format!("got={:?}", String::from_utf8_lossy(&got_head)));

        let (_, got_204, _) = exec(b"GET /sse-204 HTTP/1.1\r\nHost: localhost\r\n\r\n", SendMode::All);
        t.check(&format!("[{}] GET /sse-204", label), got_204 == EXPECTED_SSE_204, &format!("got={:?}", String::from_utf8_lossy(&got_204)));

        let (_, got_100, _) = exec(b"GET /sse-100 HTTP/1.1\r\nHost: localhost\r\n\r\n", SendMode::All);
        t.check(&format!("[{}] GET /sse-100", label), got_100 == CANONICAL_500_STREAM, &format!("got={:?}", String::from_utf8_lossy(&got_100)));

        let (_, got_smug, _) = exec(b"GET /sse-smug-te HTTP/1.1\r\nHost: localhost\r\n\r\n", SendMode::All);
        t.check(&format!("[{}] GET /sse-smug-te", label), got_smug == CANONICAL_500_STREAM, &format!("got={:?}", String::from_utf8_lossy(&got_smug)));
    }

    // Rejected request framing + Expect: 100-continue audit nit (got_100 == false, handler_calls == 0).
    let reject_expect_cases: [(&str, &[u8], u16); 6] = [
        ("rej_expect_413", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 65\r\n\r\n", 413),
        ("rej_expect_501_te", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n", 501),
        ("rej_expect_501_te_before_bad_cl", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\nContent-Length: abc\r\n\r\n", 501),
        ("rej_expect_400_malformed_cl", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: abc\r\n\r\n", 400),
        ("rej_expect_400_conflict_cl", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n", 400),
        ("rej_expect_400_bad_cl_before_te", b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: abc\r\nTransfer-Encoding: chunked\r\n\r\n", 400),
    ];
    for (name, wire, want_status) in reject_expect_cases.iter() {
        let mode = if port.is_some() { SendMode::ExpectContinue(wire.len()) } else { SendMode::All };
        let (got_100, got, delta) = exec(wire, mode);
        rejected_calls += delta;
        let st = parse_status(&got).unwrap_or(0);
        let no_100 = !got_100 && find_bytes(&got, b"100 Continue").is_none();
        t.check(
            &format!("[{}] {}", label, name),
            st == *want_status && no_100 && delta == 0,
            &format!("status={} want={} got_100={} delta={}", st, want_status, got_100, delta),
        );
    }

    // Socket-specific partial-read checks.
    if port.is_some() {
        let post_wire = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhello";
        let (_, p1, _) = exec(post_wire, SendMode::SplitAt(3));
        t.check(&format!("[{}] partial_mid_status_line", label), parse_status(&p1) == Some(200) && find_bytes(&p1, b"BODY_HEX:68656c6c6f").is_some(), "");
        let (_, p2, _) = exec(post_wire, SendMode::SplitAt(post_wire.len() - 7));
        t.check(&format!("[{}] partial_mid_crlfcrlf", label), parse_status(&p2) == Some(200) && find_bytes(&p2, b"BODY_HEX:68656c6c6f").is_some(), "");
        let (_, p3, _) = exec(post_wire, SendMode::OneByte);
        t.check(&format!("[{}] partial_one_byte_chunks", label), parse_status(&p3) == Some(200) && find_bytes(&p3, b"BODY_HEX:68656c6c6f").is_some(), "");
        let exp_wire = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\nabcde";
        let (got_100, p4, _) = exec(exp_wire, SendMode::ExpectContinue(exp_wire.len() - 5));
        t.check(&format!("[{}] expect_100_continue_valid", label), got_100 && parse_status(&p4) == Some(200) && find_bytes(&p4, b"BODY_HEX:6162636465").is_some(), "");
        if is_bounded {
            let over = make_bounded_req(BOUNDED_MAX_REQ_BYTES + 1, 64);
            let (_, pb, bdelta) = exec(&over, SendMode::All);
            rejected_calls += bdelta;
            t.check(&format!("[{}] bounded_over_256_413", label), parse_status(&pb) == Some(413) && bdelta == 0, "");
        }
    }

    println!(
        "SECTION callsite[{}]: passed={} failed={} rejected_handler_calls={}",
        label,
        t.passed - start_pass,
        t.failed - start_fail,
        rejected_calls
    );
}

fn run_exhaustive_live_fuzz(
    ports: [(&str, u16, bool); 4],
    router: &Router<AppState>,
    mem_state: &RwLock<AppState>,
    seed: u64,
    t: &mut Tally,
) {
    let start_pass = t.passed;
    let start_fail = t.failed;
    let mut rng = Rng::new(seed);

    // 1. Multi-offset split delivery of POST /echo and HEAD /sse-200.
    let post_wire = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 8\r\nX-Fuzz: 1\r\n\r\nabcdefgh";
    let mem_post = run_in_memory(router, mem_state, post_wire);
    for split in [1usize, 4, 12, 20, 38, post_wire.len() - 10, post_wire.len() - 4, post_wire.len() - 1] {
        for (name, port, _) in ports.iter() {
            let (_, got) = send_socket(*port, post_wire, SendMode::SplitAt(split));
            t.check(&format!("exh split[{}] {} POST", split, name), got == mem_post, "");
        }
    }

    // 2. Seeded live framing fuzz (20 vectors x 4 socket paths vs in-memory).
    let cl_pool: [&str; 6] = ["0", "5", "05", "6", "65", "abc"];
    for i in 0..20 {
        let mut wire = String::from("POST /echo HTTP/1.1\r\nHost: localhost\r\n");
        let n_hdr = 1 + rng.range(3);
        let mut cl_len: Option<usize> = None;
        for _ in 0..n_hdr {
            let kind = rng.range(5);
            if kind < 3 {
                let v = cl_pool[rng.range(cl_pool.len())];
                wire.push_str(&format!("Content-Length: {}\r\n", v));
                if cl_len.is_none() {
                    cl_len = v.parse::<usize>().ok();
                }
            } else if kind == 3 {
                wire.push_str("Transfer-Encoding: chunked\r\n");
            } else {
                wire.push_str("Expect: 100-continue\r\n");
            }
        }
        wire.push_str("\r\n");
        let body_n = match cl_len {
            Some(n) if n <= 16 => n,
            _ => 0,
        };
        for _ in 0..body_n {
            wire.push('z');
        }
        let wire_bytes = wire.into_bytes();
        let mem_resp = run_in_memory(router, mem_state, &wire_bytes);
        let mem_status = parse_status(&mem_resp).unwrap_or(0);
        for (name, port, is_bounded) in ports.iter() {
            let (_, got) = send_socket(*port, &wire_bytes, SendMode::All);
            let got_status = parse_status(&got).unwrap_or(0);
            let ok = if *is_bounded && wire_bytes.len() > BOUNDED_MAX_REQ_BYTES && got_status == 413 {
                true
            } else {
                got == mem_resp && got_status == mem_status
            };
            t.check(&format!("exh fuzz[{}] {}", i, name), ok, &format!("status={} mem={}", got_status, mem_status));
        }
    }

    println!(
        "SECTION exhaustive_live (seed=0x{:x}): passed={} failed={}",
        seed,
        t.passed - start_pass,
        t.failed - start_fail
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut port_base: u16 = std::env::var("CONFORMANCE_PORT_BASE")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(0);
    let mut exhaustive = false;
    let mut seed: u64 = 0xC45C_AB31_0006_C04Fu64;

    let mut ai = 1;
    while ai < args.len() {
        if args[ai] == "--fast" {
            exhaustive = false;
        } else if args[ai] == "--exhaustive" {
            exhaustive = true;
        } else if args[ai] == "--port-base" {
            if ai + 1 >= args.len() {
                println!("missing value for --port-base");
                std::process::exit(2);
            }
            port_base = args[ai + 1].parse::<u16>().expect("invalid --port-base");
            ai += 1;
        } else if let Some(val) = args[ai].strip_prefix("--port-base=") {
            port_base = val.parse::<u16>().expect("invalid --port-base");
        } else if args[ai] == "--seed" {
            if ai + 1 >= args.len() {
                println!("missing value for --seed");
                std::process::exit(2);
            }
            seed = parse_u64_arg(&args[ai + 1]).expect("invalid --seed");
            ai += 1;
        } else if let Some(val) = args[ai].strip_prefix("--seed=") {
            seed = parse_u64_arg(val).expect("invalid --seed");
        } else {
            println!("unknown argument: {}", args[ai]);
            std::process::exit(2);
        }
        ai += 1;
    }

    let mut t = Tally { passed: 0, failed: 0, documented_diffs: 0 };

    // Bind 4 isolated loopback listeners (port_base == 0 -> OS-assigned ephemeral ports).
    let (l_blocking, port_blocking) = bind_listener(port_base, 0);
    let (l_reactor, port_reactor) = bind_listener(port_base, 1);
    let (l_worker, port_worker) = bind_listener(port_base, 2);
    let (l_bounded, port_bounded) = bind_listener(port_base, 3);

    println!(
        "http_conformance: mode={} port_base={} ports=[{},{},{},{}] seed=0x{:x}",
        if exhaustive { "exhaustive" } else { "fast" },
        port_base,
        port_blocking,
        port_reactor,
        port_worker,
        port_bounded,
        seed
    );

    let mem_calls = Arc::new(AtomicUsize::new(0));
    let mem_router = build_router();
    let mem_state = RwLock::new(AppState { calls: Arc::clone(&mem_calls) });

    let blk_calls = Arc::new(AtomicUsize::new(0));
    let blk_calls_bg = Arc::clone(&blk_calls);
    let _blk_handle = thread::spawn(move || {
        let _ = server::serve_with(l_blocking, build_router(), AppState { calls: blk_calls_bg }, |s| Some(s));
    });

    let rct_calls = Arc::new(AtomicUsize::new(0));
    let rct_calls_bg = Arc::clone(&rct_calls);
    let rct_stop = Arc::new(AtomicBool::new(false));
    let rct_stop_bg = Arc::clone(&rct_stop);
    let rct_handle = thread::spawn(move || {
        let _ = reactor::serve_until(l_reactor, build_router(), AppState { calls: rct_calls_bg }, &rct_stop_bg);
    });

    let wrk_calls = Arc::new(AtomicUsize::new(0));
    let wrk_calls_bg = Arc::clone(&wrk_calls);
    let wrk_stop = Arc::new(AtomicBool::new(false));
    let wrk_stop_bg = Arc::clone(&wrk_stop);
    let wrk_handle = thread::spawn(move || {
        let _ = listener::serve(
            l_worker,
            build_router(),
            AppState { calls: wrk_calls_bg },
            base_limits(),
            wrk_stop_bg,
            |s| Some(s),
            |mut r, ip| { r.peer = Some(ip); r },
        );
    });

    let bnd_calls = Arc::new(AtomicUsize::new(0));
    let bnd_calls_bg = Arc::clone(&bnd_calls);
    let bnd_stop = Arc::new(AtomicBool::new(false));
    let bnd_stop_bg = Arc::clone(&bnd_stop);
    let bnd_handle = thread::spawn(move || {
        let budgets = Budgets {
            max_per_peer_connections: 8,
            max_request_bytes: BOUNDED_MAX_REQ_BYTES,
            max_aggregate_request_bytes: 4096,
        };
        let _ = listener::serve_bounded(
            l_bounded,
            build_router(),
            AppState { calls: bnd_calls_bg },
            base_limits(),
            budgets,
            bnd_stop_bg,
            |s| Some(s),
            |mut r, ip| { r.peer = Some(ip); r },
        );
    });

    wait_port_ready(port_blocking);
    wait_port_ready(port_reactor);
    wait_port_ready(port_worker);
    wait_port_ready(port_bounded);

    // Suite A: 47 cross-path conformance cases x 5 paths = 235 checks (normative 204!).
    let ref_fixed = run_in_memory(&mem_router, &mem_state, b"GET /fixed HTTP/1.1\r\nHost: localhost\r\n\r\n");
    let ref_sep = find_bytes(&ref_fixed, b"\r\n\r\n").expect("ref sep");
    let fixed_body_len = ref_fixed.len() - (ref_sep + 4);
    let corpus = build_47_corpus();
    let cp_start_pass = t.passed;
    let cp_start_fail = t.failed;
    for case in corpus.iter() {
        let mem_bytes = run_in_memory(&mem_router, &mem_state, &case.wire);
        let mem_status = parse_status(&mem_bytes).unwrap_or(0);
        let mem_text = String::from_utf8_lossy(&mem_bytes);
        let mut mem_ok = mem_status == case.expected_status;
        if !case.must_contain.is_empty() && !mem_text.contains(case.must_contain) {
            mem_ok = false;
        }
        if case.is_head && check_head_cl_and_empty_body(&mem_bytes) != Some(fixed_body_len) {
            mem_ok = false;
        }
        if case.is_204 && mem_bytes != EXPECTED_204 {
            mem_ok = false;
        }
        t.check(&format!("[in-memory] {}", case.name), mem_ok, &format!("status={} want={}", mem_status, case.expected_status));

        let exact_paths: [(&str, u16); 3] = [
            ("blocking", port_blocking),
            ("reactor", port_reactor),
            ("worker", port_worker),
        ];
        let mut first_socket_bytes: Option<Vec<u8>> = None;
        for (label, port) in exact_paths.iter() {
            let (got_100, got_bytes) = send_socket(*port, &case.wire, case.send_mode);
            let got_status = parse_status(&got_bytes).unwrap_or(0);
            let mut ok = true;
            if case.eof_wording_diff {
                if got_status != case.expected_status {
                    ok = false;
                }
                match &first_socket_bytes {
                    None => first_socket_bytes = Some(got_bytes.clone()),
                    Some(rb) => if &got_bytes != rb { ok = false; },
                }
            } else if got_bytes != mem_bytes {
                ok = false;
            }
            if case.expect_100 && !got_100 {
                ok = false;
            }
            if case.forbid_100 && (got_100 || find_bytes(&got_bytes, b"100 Continue").is_some()) {
                ok = false;
            }
            t.check(&format!("[{}] {}", label, case.name), ok, &format!("status={} mem={}", got_status, mem_status));
        }

        let (b_100, b_bytes) = send_socket(port_bounded, &case.wire, case.send_mode);
        let b_status = parse_status(&b_bytes).unwrap_or(0);
        let mut bok = b_status == case.expected_bounded_status;
        if case.eof_wording_diff {
            if let Some(rb) = &first_socket_bytes {
                if &b_bytes != rb {
                    bok = false;
                }
            }
            t.documented_diffs += 1;
        } else if case.bounded_exact_match && b_bytes != mem_bytes {
            bok = false;
        } else if !case.bounded_exact_match && b_status != mem_status {
            t.documented_diffs += 1;
        }
        if case.expect_100 && !b_100 {
            bok = false;
        }
        if case.forbid_100 && (b_100 || find_bytes(&b_bytes, b"100 Continue").is_some()) {
            bok = false;
        }
        t.check(&format!("[budgeted_worker] {}", case.name), bok, &format!("status={} want={}", b_status, case.expected_bounded_status));
    }
    println!(
        "SECTION cross_path_47x5: cases={} checks={} passed={} failed={} documented_diffs={}",
        corpus.len(),
        corpus.len() * 5,
        t.passed - cp_start_pass,
        t.failed - cp_start_fail,
        t.documented_diffs
    );

    // Suite B: 74 normative response cases (including 12 converted from Slice 1 bug-char).
    run_74_normative_response_checks(&mut t);

    // Suite C: Live call-site checks + audit nits (HEAD /sse-200 & Expect: 100-continue on rejected framing).
    run_callsite_checks_on_path("in-memory", None, &mem_router, &mem_state, &mem_calls, false, &mut t);
    run_callsite_checks_on_path("blocking", Some(port_blocking), &mem_router, &mem_state, &blk_calls, false, &mut t);
    run_callsite_checks_on_path("reactor", Some(port_reactor), &mem_router, &mem_state, &rct_calls, false, &mut t);
    run_callsite_checks_on_path("worker", Some(port_worker), &mem_router, &mem_state, &wrk_calls, false, &mut t);
    run_callsite_checks_on_path("budgeted_worker", Some(port_bounded), &mem_router, &mem_state, &bnd_calls, true, &mut t);

    // Suite D: Optional exhaustive live split & fuzz suite.
    if exhaustive {
        run_exhaustive_live_fuzz(
            [
                ("blocking", port_blocking, false),
                ("reactor", port_reactor, false),
                ("worker", port_worker, false),
                ("budgeted_worker", port_bounded, true),
            ],
            &mem_router,
            &mem_state,
            seed,
            &mut t,
        );
    }

    // Suite E (Reserve Slice 10): Live socket byte-for-byte cross-check against core::serialize_fixed_response.
    {
        let s10_start_pass = t.passed;
        let s10_start_fail = t.failed;
        let mut hbuf = Vec::new();
        let ks = hbuf.len();
        hbuf.extend_from_slice(b"Content-Type");
        let ke = hbuf.len();
        let vs = hbuf.len();
        hbuf.extend_from_slice(b"text/plain; charset=utf-8");
        let ve = hbuf.len();
        let ct_pair = [Pair { key: Span { start: ks, end: ke }, value: Span { start: vs, end: ve } }];
        let live_cases: [(&str, &[u8], Option<Vec<u8>>); 5] = [
            (
                "s10 live GET /fixed",
                b"GET /fixed HTTP/1.1\r\nHost: localhost\r\n\r\n",
                serialize_fixed_response(200, b"OK", hbuf.as_slice(), &ct_pair, false, b"fixed-response-body-0123456789"),
            ),
            (
                "s10 live HEAD /fixed",
                b"HEAD /fixed HTTP/1.1\r\nHost: localhost\r\n\r\n",
                serialize_fixed_response(200, b"OK", hbuf.as_slice(), &ct_pair, true, b"fixed-response-body-0123456789"),
            ),
            (
                "s10 live GET /r204",
                b"GET /r204 HTTP/1.1\r\nHost: localhost\r\n\r\n",
                serialize_fixed_response(204, b"No Content", b"", &[], false, b"leak-204"),
            ),
            (
                "s10 live GET /r205",
                b"GET /r205 HTTP/1.1\r\nHost: localhost\r\n\r\n",
                serialize_fixed_response(205, b"Reset Content", b"", &[], false, b"leak-205"),
            ),
            (
                "s10 live GET /r304",
                b"GET /r304 HTTP/1.1\r\nHost: localhost\r\n\r\n",
                serialize_fixed_response(304, b"Not Modified", b"", &[], false, b"leak-304"),
            ),
        ];
        let live_ports: [(&str, u16); 4] = [
            ("blocking", port_blocking),
            ("reactor", port_reactor),
            ("worker", port_worker),
            ("budgeted_worker", port_bounded),
        ];
        for (name, req, want_opt) in live_cases.iter() {
            let want = match want_opt {
                Some(w) => w.as_slice(),
                None => {
                    t.check(name, false, "serialize_fixed_response returned None");
                    continue;
                }
            };
            for (label, port) in live_ports.iter() {
                let (_got_100, got) = send_socket(*port, req, SendMode::All);
                t.check(&format!("[{}] {}", label, name), got.as_slice() == want, "wire bytes mismatch");
            }
        }
        println!(
            "SECTION s10_live_wire_crosscheck: passed={} failed={}",
            t.passed - s10_start_pass,
            t.failed - s10_start_fail
        );
    }

    // Guaranteed clean shutdown of stoppable listeners.
    rct_stop.store(true, Ordering::Release);
    wrk_stop.store(true, Ordering::SeqCst);
    bnd_stop.store(true, Ordering::SeqCst);
    let _ = rct_handle.join();
    let _ = wrk_handle.join();
    let _ = bnd_handle.join();

    println!(
        "http_conformance TOTAL: passed={} failed={} documented_diffs={}",
        t.passed, t.failed, t.documented_diffs
    );
    if t.failed > 0 {
        std::process::exit(1);
    }
}
