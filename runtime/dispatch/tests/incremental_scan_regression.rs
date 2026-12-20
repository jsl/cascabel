//! Portable, deterministic HTTP incremental head-scan regression suite and
//! independent one-shot oracle.
//!
//! Exercises 4 crisp sections:
//!   A. Independent one-shot oracle vs `cascabel_core::HeadScanner` across all
//!      8 edge-case families (delimiter splits, early EOF, exact limits, limit+1,
//!      empty fragments, coalesced body bytes, buffer reset/reuse, failure order).
//!   B. Deterministic inspected-byte / 4-byte-window-step bounded-work oracle
//!      comparing naive rescanning vs incremental scanning across `browser`
//!      (720 B) and `near_limit` (16,000 B) for chunk sizes 1/64/256/1024/4096
//!      and whole-head delivery.
//!   C. Live reader behavioral & failure-ordering parity across all 5 Cascabel
//!      HTTP paths (`in-memory`, `blocking`, `reactor`, `worker`,
//!      `budgeted_worker` with `max_request_bytes=256`), plus direct `408`
//!      timeout verification via a failing `Transport`.
//!   D. Deterministic per-reader bounded-work gate inspecting the 3 accumulating
//!      readers (`server/src/server.rs`, `runtime/dispatch/src/listener.rs`,
//!      `server/src/reactor.rs`) and confirming `server/src/http.rs` remains
//!      one-shot `find_head_end`. Fails on baseline commits where any
//!      accumulating reader still rescans from offset 0.
//!
//! Options:
//!   --port-base N     Bind 127.0.0.1:N..N+3 (default: $INCR_PORT_BASE or 0)
//!   --repo-root DIR   Repository root for Section D source inspection (default: ".")
//!   --oracle-only     Run Sections A + B + C only (skip Section D)
//!   --check-readers   Run Sections A + B + C + D (default)
//!   --allow-unwired   Run Section D and report unwired readers without exiting 1

use cascabel::http::{parse_request, Method, Response};
use cascabel::reactor;
use cascabel::router::Router;
use cascabel::server;
use cascabel::{Cx, Error};
use cascabel_core::{HeadScanStatus, HeadScanner, MAX_HEAD_BYTES};
use cascabel_dispatch::listener::{self, Budgets, Limits};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

const BODY_LIMIT: usize = 64;
const BOUNDED_MAX_REQ_BYTES: usize = 256;
const BROWSER_HEAD_LEN: usize = 720;
const NEAR_LIMIT_HEAD_LEN: usize = 16000;
const LINEAR_BUDGET_FACTOR: usize = 2;

struct AppState {
    calls: Arc<AtomicUsize>,
}

struct Tally {
    passed: usize,
    failed: usize,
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

// ---------------------------------------------------------------------------
// Independent one-shot oracle (does NOT call core::find_head_end or HeadScanner)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum OracleScan {
    Pending,
    Found(usize),
    TooLarge,
}

impl OracleScan {
    fn label(&self) -> &'static str {
        match *self {
            OracleScan::Pending => "Pending",
            OracleScan::Found(_) => "Found",
            OracleScan::TooLarge => "TooLarge",
        }
    }

    fn matches_core(&self, core: HeadScanStatus) -> bool {
        match (*self, core) {
            (OracleScan::Pending, HeadScanStatus::Pending) => true,
            (OracleScan::Found(a), HeadScanStatus::Found(b)) => a == b,
            (OracleScan::TooLarge, HeadScanStatus::TooLarge) => true,
            _ => false,
        }
    }
}

fn oracle_find_head_end(bytes: &[u8], limit: usize) -> OracleScan {
    let cap = if bytes.len() < limit { bytes.len() } else { limit };
    if cap >= 4 {
        let mut i = 0;
        while i + 4 <= cap {
            if bytes[i] == b'\r' && bytes[i + 1] == b'\n' && bytes[i + 2] == b'\r' && bytes[i + 3] == b'\n' {
                return OracleScan::Found(i + 4);
            }
            i += 1;
        }
    }
    if bytes.len() > limit {
        OracleScan::TooLarge
    } else {
        OracleScan::Pending
    }
}

fn oracle_parse_decimal(text: &[u8]) -> Option<usize> {
    if text.is_empty() || text.len() > 15 {
        return None;
    }
    let mut acc: usize = 0;
    let mut i = 0;
    while i < text.len() {
        let b = text[i];
        if b < b'0' || b > b'9' {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as usize)?;
        i += 1;
    }
    Some(acc)
}

fn oracle_trim_ows(bytes: &[u8]) -> &[u8] {
    let mut s = 0;
    while s < bytes.len() && (bytes[s] == b' ' || bytes[s] == b'\t') {
        s += 1;
    }
    let mut e = bytes.len();
    while e > s && (bytes[e - 1] == b' ' || bytes[e - 1] == b'\t') {
        e -= 1;
    }
    &bytes[s..e]
}

fn oracle_eq_ic(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        let ca = if a[i] >= b'A' && a[i] <= b'Z' { a[i] + 32 } else { a[i] };
        let cb = if b[i] >= b'A' && b[i] <= b'Z' { b[i] + 32 } else { b[i] };
        if ca != cb {
            return false;
        }
        i += 1;
    }
    true
}

struct OracleOutcome {
    status: u16,
    head_end: Option<usize>,
    body: Vec<u8>,
    residual: Vec<u8>,
}

/// Independent one-shot HTTP request oracle mirroring Cascabel's framing and
/// failure-ordering rules without calling `core::find_head_end` or `HeadScanner`.
fn oracle_classify_wire(
    wire: &[u8],
    head_limit: usize,
    body_limit: usize,
    max_request_bytes: Option<usize>,
    aggregate_ok: bool,
) -> OracleOutcome {
    let scan = oracle_find_head_end(wire, head_limit);
    let end = match scan {
        OracleScan::TooLarge => {
            return OracleOutcome { status: 431, head_end: None, body: Vec::new(), residual: Vec::new() };
        }
        OracleScan::Pending => {
            if let Some(max_req) = max_request_bytes {
                if wire.len() > max_req {
                    return OracleOutcome { status: 413, head_end: None, body: Vec::new(), residual: Vec::new() };
                }
            }
            if !aggregate_ok {
                return OracleOutcome { status: 503, head_end: None, body: Vec::new(), residual: Vec::new() };
            }
            return OracleOutcome { status: 400, head_end: None, body: Vec::new(), residual: Vec::new() };
        }
        OracleScan::Found(e) => e,
    };
    if !aggregate_ok {
        return OracleOutcome { status: 503, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
    }
    let head = &wire[..end];
    let mut lines: Vec<&[u8]> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i + 1 < head.len() {
        if head[i] == b'\r' && head[i + 1] == b'\n' {
            lines.push(&head[start..i]);
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    if lines.is_empty() {
        return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
    }
    // Parse request line: METHOD SP TARGET SP HTTP/1.x
    let req_line = lines[0];
    let mut sp1: Option<usize> = None;
    let mut sp2: Option<usize> = None;
    let mut p = 0;
    while p < req_line.len() {
        if req_line[p] == b' ' {
            if sp1.is_none() {
                sp1 = Some(p);
            } else if sp2.is_none() {
                sp2 = Some(p);
            } else {
                return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
            }
        }
        p += 1;
    }
    let (s1, s2) = match (sp1, sp2) {
        (Some(a), Some(b)) if a > 0 && b > a + 1 && b + 1 < req_line.len() => (a, b),
        _ => return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() },
    };
    let version = &req_line[s2 + 1..];
    if version != b"HTTP/1.1" && version != b"HTTP/1.0" {
        if version.starts_with(b"HTTP/") {
            return OracleOutcome { status: 505, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
        }
        return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
    }
    let mut host_count: usize = 0;
    let mut has_te = false;
    let mut cl: Option<usize> = None;
    let mut li = 1;
    let mut hdr_count: usize = 0;
    while li < lines.len() {
        let line = lines[li];
        if line.is_empty() {
            li += 1;
            continue;
        }
        hdr_count += 1;
        if hdr_count > 128 {
            return OracleOutcome { status: 431, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
        }
        let mut colon: Option<usize> = None;
        let mut ci = 0;
        while ci < line.len() {
            if line[ci] == b':' {
                colon = Some(ci);
                break;
            }
            ci += 1;
        }
        let c = match colon {
            Some(c) if c > 0 => c,
            _ => return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() },
        };
        let key = &line[..c];
        let val = oracle_trim_ows(&line[c + 1..]);
        if oracle_eq_ic(key, b"transfer-encoding") {
            has_te = true;
        } else if oracle_eq_ic(key, b"content-length") {
            let parsed = match oracle_parse_decimal(val) {
                Some(n) => n,
                None => return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() },
            };
            if let Some(prev) = cl {
                if prev != parsed {
                    return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
                }
            } else {
                cl = Some(parsed);
            }
        } else if oracle_eq_ic(key, b"host") {
            host_count += 1;
            if val.is_empty() {
                return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
            }
        }
        li += 1;
    }
    if has_te {
        return OracleOutcome { status: 501, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
    }
    let length = cl.unwrap_or(0);
    let eff_body_limit = match max_request_bytes {
        Some(m) if m < body_limit => m,
        _ => body_limit,
    };
    if length > eff_body_limit {
        return OracleOutcome { status: 413, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
    }
    if let Some(max_req) = max_request_bytes {
        match end.checked_add(length) {
            Some(total) if total <= max_req => {}
            _ => return OracleOutcome { status: 413, head_end: Some(end), body: Vec::new(), residual: Vec::new() },
        }
    }
    if host_count != 1 {
        return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
    }
    let avail = wire.len() - end;
    if avail < length {
        return OracleOutcome { status: 400, head_end: Some(end), body: Vec::new(), residual: Vec::new() };
    }
    let body = wire[end..end + length].to_vec();
    let residual = wire[end + length..].to_vec();
    OracleOutcome { status: 200, head_end: Some(end), body, residual }
}

// ---------------------------------------------------------------------------
// Deterministic window / byte-touch counters (no wall-clock noise!)
// ---------------------------------------------------------------------------

fn count_naive_rescan_windows(chunks: &[Vec<u8>], limit: usize) -> (usize, usize, OracleScan) {
    let mut buf: Vec<u8> = Vec::new();
    let mut windows: usize = 0;
    let mut bytes_touched: usize = 0;
    for chunk in chunks.iter() {
        if chunk.is_empty() {
            continue;
        }
        buf.extend_from_slice(chunk);
        let cap = if buf.len() < limit { buf.len() } else { limit };
        let mut found: Option<usize> = None;
        if cap >= 4 {
            let mut i = 0;
            while i + 4 <= cap {
                windows += 1;
                bytes_touched += 4;
                if buf[i] == b'\r' && buf[i + 1] == b'\n' && buf[i + 2] == b'\r' && buf[i + 3] == b'\n' {
                    found = Some(i + 4);
                    break;
                }
                i += 1;
            }
        }
        if let Some(end) = found {
            return (windows, bytes_touched, OracleScan::Found(end));
        }
        if buf.len() > limit {
            return (windows, bytes_touched, OracleScan::TooLarge);
        }
    }
    (windows, bytes_touched, OracleScan::Pending)
}

fn count_incremental_scan_windows(chunks: &[Vec<u8>], limit: usize) -> (usize, usize, usize, OracleScan) {
    let mut buf: Vec<u8> = Vec::new();
    let mut scanned: usize = 0;
    let mut windows: usize = 0;
    let mut bytes_touched: usize = 0;
    let mut pending_steps: usize = 0;
    let mut status = OracleScan::Pending;
    for chunk in chunks.iter() {
        buf.extend_from_slice(chunk);
        if status == OracleScan::Pending {
            let start = if scanned <= buf.len() {
                if scanned >= 3 { scanned - 3 } else { 0 }
            } else {
                0
            };
            let cap = if buf.len() < limit { buf.len() } else { limit };
            let mut found: Option<usize> = None;
            if cap >= 4 {
                let mut i = start;
                while i + 4 <= cap {
                    windows += 1;
                    bytes_touched += 4;
                    if buf[i] == b'\r' && buf[i + 1] == b'\n' && buf[i + 2] == b'\r' && buf[i + 3] == b'\n' {
                        found = Some(i + 4);
                        break;
                    }
                    i += 1;
                }
            }
            if let Some(end) = found {
                status = OracleScan::Found(end);
            } else if buf.len() > limit {
                status = OracleScan::TooLarge;
            } else {
                scanned = buf.len();
                pending_steps += 1;
            }
        }
    }
    (windows, bytes_touched, pending_steps, status)
}

// ---------------------------------------------------------------------------
// Fixture builders & helpers
// ---------------------------------------------------------------------------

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

fn make_post_head_of_len(head_len: usize, content_length: usize) -> Vec<u8> {
    let prefix = format!("POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nX-Pad: ", content_length);
    let suffix = b"\r\n\r\n";
    let pad_len = head_len - prefix.len() - suffix.len();
    let mut out = Vec::with_capacity(head_len);
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(&repeat_byte(b'p', pad_len));
    out.extend_from_slice(suffix);
    out
}

fn make_bounded_req(total_bytes: usize, body_len: usize) -> Vec<u8> {
    let mut out = make_post_head_of_len(total_bytes - body_len, body_len);
    out.extend_from_slice(&repeat_byte(b'b', body_len));
    out
}

fn split_chunks(data: &[u8], chunk_size: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let end = if i + chunk_size < data.len() { i + chunk_size } else { data.len() };
        out.push(data[i..end].to_vec());
        i = end;
    }
    out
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

fn run_scanner_and_compare(
    label: &str,
    chunks: &[Vec<u8>],
    limit: usize,
    t: &mut Tally,
) -> (Vec<u8>, HeadScanStatus) {
    let mut buf: Vec<u8> = Vec::new();
    let mut scanner = HeadScanner::new(limit);
    let mut all_match = true;
    let mut last_status = scanner.status();
    let mut detail = String::new();
    for (ci, chunk) in chunks.iter().enumerate() {
        buf.extend_from_slice(chunk);
        let got = scanner.advance(&buf);
        let want = oracle_find_head_end(&buf, limit);
        if ci == 0 || last_status == HeadScanStatus::Pending {
            if !want.matches_core(got) {
                all_match = false;
                detail = format!("step={} buf_len={} want={}", ci, buf.len(), want.label());
            }
            if scanner.status() != got {
                all_match = false;
                detail = format!("step={} status() mismatch", ci);
            }
        } else if got != last_status {
            // Terminal status must remain sticky once reached.
            all_match = false;
            detail = format!("step={} terminal status changed", ci);
        }
        last_status = got;
    }
    t.check(label, all_match, &detail);
    (buf, last_status)
}

// ---------------------------------------------------------------------------
// Section A — Independent One-Shot Oracle vs HeadScanner (8 edge-case families)
// ---------------------------------------------------------------------------

fn run_section_a(t: &mut Tally) {
    let start_pass = t.passed;
    let start_fail = t.failed;

    let simple_head = b"GET /echo HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let hlen = simple_head.len();

    // 1. Delimiter splits (\r|\n\r\n, \r\n|\r\n, \r\n\r|\n, 1 B, 3 B, 64 B, 4096 B).
    for split_off in [hlen - 3, hlen - 2, hlen - 1] {
        let chunks = vec![simple_head[..split_off].to_vec(), simple_head[split_off..].to_vec()];
        let (_, st) = run_scanner_and_compare(&format!("secA split_delim[{}]", split_off), &chunks, MAX_HEAD_BYTES, t);
        t.check(&format!("secA split_delim[{}]_exact_end", split_off), st == HeadScanStatus::Found(hlen), "");
    }
    for csz in [1usize, 3, 64, 4096] {
        let chunks = split_chunks(simple_head, csz);
        let (_, st) = run_scanner_and_compare(&format!("secA simple_chunk_{}", csz), &chunks, MAX_HEAD_BYTES, t);
        t.check(&format!("secA simple_chunk_{}_exact_end", csz), st == HeadScanStatus::Found(hlen), "");
    }
    let near = make_head_of_len(NEAR_LIMIT_HEAD_LEN);
    for csz in [64usize, 4096] {
        let chunks = split_chunks(&near, csz);
        let (_, st) = run_scanner_and_compare(&format!("secA near_limit_chunk_{}", csz), &chunks, MAX_HEAD_BYTES, t);
        t.check(&format!("secA near_limit_chunk_{}_exact_end", csz), st == HeadScanStatus::Found(NEAR_LIMIT_HEAD_LEN), "");
    }
    let false_prefix = b"GET /echo HTTP/1.1\r\nHost: localhost\r\nX-A: \r\n\rX\r\r\n\r\n";
    let fp_want = oracle_find_head_end(false_prefix, MAX_HEAD_BYTES);
    let (_, fp_st) = run_scanner_and_compare("secA false_partial_1b", &split_chunks(false_prefix, 1), MAX_HEAD_BYTES, t);
    t.check("secA false_partial_1b_exact", fp_want.matches_core(fp_st), "");

    // 2. Early EOF (0 bytes, mid-request-line, mid-header, mid-delimiter).
    let eof_cases: [(&str, Vec<Vec<u8>>); 5] = [
        ("eof_empty", vec![]),
        ("eof_zero_frag", vec![vec![]]),
        ("eof_mid_reqline", vec![b"GET /ec".to_vec()]),
        ("eof_mid_header", vec![b"GET /echo HTTP/1.1\r\nHost: local".to_vec()]),
        ("eof_mid_delim", vec![b"GET /echo HTTP/1.1\r\nHost: localhost\r\n\r".to_vec()]),
    ];
    for (name, chunks) in eof_cases.iter() {
        let (buf, st) = run_scanner_and_compare(&format!("secA {}", name), chunks, MAX_HEAD_BYTES, t);
        let oc = oracle_classify_wire(&buf, MAX_HEAD_BYTES, BODY_LIMIT, None, true);
        t.check(&format!("secA {}_pending_400", name), st == HeadScanStatus::Pending && oc.status == 400, "");
    }

    // 3. Exact limits (MAX_HEAD_BYTES == 16384 with 0 body & coalesced body; budgeted 256).
    let exact_head = make_head_of_len(MAX_HEAD_BYTES);
    for csz in [1usize, 64, 4096, MAX_HEAD_BYTES] {
        let (_, st) = run_scanner_and_compare(&format!("secA exact_16384_c{}", csz), &split_chunks(&exact_head, csz), MAX_HEAD_BYTES, t);
        t.check(&format!("secA exact_16384_c{}_found", csz), st == HeadScanStatus::Found(MAX_HEAD_BYTES), "");
    }
    let mut exact_with_body = make_post_head_of_len(MAX_HEAD_BYTES, 16);
    exact_with_body.extend_from_slice(b"0123456789abcdef");
    let (ewb_buf, ewb_st) = run_scanner_and_compare(
        "secA exact_16384_plus_16_body_single",
        &[exact_with_body.clone()],
        MAX_HEAD_BYTES,
        t,
    );
    t.check(
        "secA exact_16384_plus_16_body_residual",
        ewb_st == HeadScanStatus::Found(MAX_HEAD_BYTES) && &ewb_buf[MAX_HEAD_BYTES..] == b"0123456789abcdef",
        "",
    );
    let (ewb2_buf, ewb2_st) = run_scanner_and_compare(
        "secA exact_16384_plus_16_body_split_16382",
        &[exact_with_body[..MAX_HEAD_BYTES - 2].to_vec(), exact_with_body[MAX_HEAD_BYTES - 2..].to_vec()],
        MAX_HEAD_BYTES,
        t,
    );
    t.check(
        "secA exact_16384_plus_16_body_split_residual",
        ewb2_st == HeadScanStatus::Found(MAX_HEAD_BYTES) && &ewb2_buf[MAX_HEAD_BYTES..] == b"0123456789abcdef",
        "",
    );
    let mut exact_with_4k = make_post_head_of_len(MAX_HEAD_BYTES, 16);
    exact_with_4k.extend_from_slice(&repeat_byte(b'z', 4096));
    let (_, e4k_st) = run_scanner_and_compare("secA exact_16384_plus_4096_coalesced", &[exact_with_4k], MAX_HEAD_BYTES, t);
    t.check("secA exact_16384_plus_4096_found", e4k_st == HeadScanStatus::Found(MAX_HEAD_BYTES), "");

    let exact_256 = make_head_of_len(BOUNDED_MAX_REQ_BYTES);
    let (_, b256_st) = run_scanner_and_compare("secA exact_256_head", &[exact_256.clone()], MAX_HEAD_BYTES, t);
    let b256_oc = oracle_classify_wire(&exact_256, MAX_HEAD_BYTES, BODY_LIMIT, Some(BOUNDED_MAX_REQ_BYTES), true);
    t.check("secA exact_256_ok", b256_st == HeadScanStatus::Found(BOUNDED_MAX_REQ_BYTES) && b256_oc.status == 200, "");
    let exact_256_body = make_bounded_req(BOUNDED_MAX_REQ_BYTES, 32);
    let b256b_oc = oracle_classify_wire(&exact_256_body, MAX_HEAD_BYTES, BODY_LIMIT, Some(BOUNDED_MAX_REQ_BYTES), true);
    t.check("secA exact_256_with_body_ok", b256b_oc.status == 200 && b256b_oc.body.len() == 32, "");

    // 4. Limit plus one (16385 in 4096 B, 64 B, 1 B chunks -> TooLarge / 431; budgeted 257 -> 413).
    let over_head = make_head_of_len(MAX_HEAD_BYTES + 1);
    for csz in [4096usize, 64, 1] {
        let (_, st) = run_scanner_and_compare(&format!("secA over_16385_delim_c{}", csz), &split_chunks(&over_head, csz), MAX_HEAD_BYTES, t);
        t.check(&format!("secA over_16385_delim_c{}_toolarge", csz), st == HeadScanStatus::TooLarge, "");
    }
    let over_nodelim = repeat_byte(b'x', MAX_HEAD_BYTES + 1);
    for csz in [4096usize, 64, 1] {
        let (_, st) = run_scanner_and_compare(&format!("secA over_16385_nodelim_c{}", csz), &split_chunks(&over_nodelim, csz), MAX_HEAD_BYTES, t);
        t.check(&format!("secA over_16385_nodelim_c{}_toolarge", csz), st == HeadScanStatus::TooLarge, "");
    }
    let over_257 = make_head_of_len(BOUNDED_MAX_REQ_BYTES + 1);
    let (_, b257_st) = run_scanner_and_compare("secA over_257_bounded", &[over_257.clone()], MAX_HEAD_BYTES, t);
    let b257_oc = oracle_classify_wire(&over_257, MAX_HEAD_BYTES, BODY_LIMIT, Some(BOUNDED_MAX_REQ_BYTES), true);
    t.check("secA over_257_bounded_413", b257_st == HeadScanStatus::Found(BOUNDED_MAX_REQ_BYTES + 1) && b257_oc.status == 413, "");

    // 5. Empty fragments interleaved before, inside delimiter, and after Found/TooLarge.
    let empty_interleaved: Vec<Vec<u8>> = vec![
        vec![],
        b"GET /echo HTTP/1.1\r\n".to_vec(),
        vec![],
        b"Host: localhost\r".to_vec(),
        vec![],
        b"\n".to_vec(),
        vec![],
        b"\r".to_vec(),
        vec![],
        b"\n".to_vec(),
        vec![],
        b"extra".to_vec(),
        vec![],
    ];
    let (_, ei_st) = run_scanner_and_compare("secA empty_fragments_interleaved", &empty_interleaved, MAX_HEAD_BYTES, t);
    t.check("secA empty_fragments_interleaved_found", ei_st == HeadScanStatus::Found(hlen), "");
    let empty_after_toolarge: Vec<Vec<u8>> = vec![
        vec![],
        repeat_byte(b'q', MAX_HEAD_BYTES + 1),
        vec![],
        b"\r\n\r\n".to_vec(),
    ];
    let (_, eat_st) = run_scanner_and_compare("secA empty_after_toolarge", &empty_after_toolarge, MAX_HEAD_BYTES, t);
    t.check("secA empty_after_toolarge_sticky", eat_st == HeadScanStatus::TooLarge, "");

    // 6. Coalesced body bytes (partial, exact, trailing pipelined, body containing \r\n\r\n).
    let post_head = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\n";
    let phlen = post_head.len();
    let mut partial = post_head.to_vec();
    partial.extend_from_slice(b"he");
    let (pb, pst) = run_scanner_and_compare("secA coalesced_partial", &[partial.clone()], MAX_HEAD_BYTES, t);
    t.check("secA coalesced_partial_res", pst == HeadScanStatus::Found(phlen) && &pb[phlen..] == b"he", "");

    let mut exact = post_head.to_vec();
    exact.extend_from_slice(b"hello");
    let (eb, est) = run_scanner_and_compare("secA coalesced_exact", &[exact.clone()], MAX_HEAD_BYTES, t);
    let e_oc = oracle_classify_wire(&exact, MAX_HEAD_BYTES, BODY_LIMIT, None, true);
    t.check(
        "secA coalesced_exact_res",
        est == HeadScanStatus::Found(phlen) && &eb[phlen..] == b"hello" && e_oc.body == b"hello" && e_oc.residual.is_empty(),
        "",
    );

    let mut piped = post_head.to_vec();
    piped.extend_from_slice(b"helloGET /next HTTP/1.1\r\nHost: localhost\r\n\r\n");
    let (ppb, ppst) = run_scanner_and_compare("secA coalesced_pipelined", &[piped.clone()], MAX_HEAD_BYTES, t);
    let pp_oc = oracle_classify_wire(&piped, MAX_HEAD_BYTES, BODY_LIMIT, None, true);
    t.check(
        "secA coalesced_pipelined_res",
        ppst == HeadScanStatus::Found(phlen)
            && &ppb[phlen..phlen + 5] == b"hello"
            && pp_oc.body == b"hello"
            && pp_oc.residual == b"GET /next HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "",
    );

    let body_with_sep = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 8\r\n\r\na\r\n\r\nbcd";
    let bws_end = body_with_sep.len() - 8;
    let (_, bws_st) = run_scanner_and_compare("secA coalesced_body_with_crlfcrlf", &[body_with_sep.to_vec()], MAX_HEAD_BYTES, t);
    t.check("secA coalesced_body_with_crlfcrlf_first_end", bws_st == HeadScanStatus::Found(bws_end), "");

    // 7. Buffer reset / reuse + negative checks for stale unreset scanner.
    let mut reuse_buf: Vec<u8> = Vec::new();
    let seq_reqs: [Vec<u8>; 3] = [
        simple_head.to_vec(),
        near.clone(),
        exact_with_body.clone(),
    ];
    let seq_ends: [usize; 3] = [hlen, NEAR_LIMIT_HEAD_LEN, MAX_HEAD_BYTES];
    for i in 0..3 {
        reuse_buf.clear();
        let mut sc = HeadScanner::new(MAX_HEAD_BYTES);
        reuse_buf.extend_from_slice(&seq_reqs[i]);
        let st = sc.advance(&reuse_buf);
        t.check(&format!("secA reset_reuse_req_{}", i), st == HeadScanStatus::Found(seq_ends[i]), "");
    }
    // Negative check 1: forgetting to reset a Found scanner after buf.clear() keeps OLD Found(end).
    let mut stale_found = HeadScanner::new(MAX_HEAD_BYTES);
    reuse_buf.clear();
    reuse_buf.extend_from_slice(&near);
    let first_found = stale_found.advance(&reuse_buf);
    reuse_buf.clear();
    reuse_buf.extend_from_slice(simple_head);
    let stale_after_clear = stale_found.advance(&reuse_buf);
    t.check(
        "secA neg_unreset_found_stays_stale",
        first_found == HeadScanStatus::Found(NEAR_LIMIT_HEAD_LEN)
            && stale_after_clear == HeadScanStatus::Found(NEAR_LIMIT_HEAD_LEN)
            && stale_after_clear != HeadScanStatus::Found(hlen),
        "",
    );
    // Negative check 2: forgetting to reset a TooLarge scanner after buf.clear() rejects a valid small head.
    let mut stale_tl = HeadScanner::new(MAX_HEAD_BYTES);
    reuse_buf.clear();
    reuse_buf.extend_from_slice(&over_nodelim);
    let tl_first = stale_tl.advance(&reuse_buf);
    reuse_buf.clear();
    reuse_buf.extend_from_slice(simple_head);
    let tl_after_clear = stale_tl.advance(&reuse_buf);
    t.check(
        "secA neg_unreset_toolarge_stays_terminal",
        tl_first == HeadScanStatus::TooLarge && tl_after_clear == HeadScanStatus::TooLarge,
        "",
    );
    // Defensive behavior check: stale Pending scanner with scanned > buf.len() resets start to 0.
    let mut stale_pending = HeadScanner::new(MAX_HEAD_BYTES);
    reuse_buf.clear();
    reuse_buf.extend_from_slice(b"GET /echo HTTP/1.1\r\nHost: long-incomplete-header");
    let p_first = stale_pending.advance(&reuse_buf);
    reuse_buf.clear();
    reuse_buf.extend_from_slice(simple_head);
    let p_after_clear = stale_pending.advance(&reuse_buf);
    t.check(
        "secA pending_scanned_gt_len_defensive",
        p_first == HeadScanStatus::Pending && p_after_clear == HeadScanStatus::Found(hlen),
        "",
    );

    // 8. Failure ordering matrix (431 vs 413 vs 503 vs 400 vs 501).
    let o_431 = oracle_classify_wire(&over_nodelim, MAX_HEAD_BYTES, BODY_LIMIT, Some(BOUNDED_MAX_REQ_BYTES), false);
    t.check("secA order_431_beats_413_and_503", o_431.status == 431, "");
    let o_413 = oracle_classify_wire(&repeat_byte(b'x', BOUNDED_MAX_REQ_BYTES + 1), MAX_HEAD_BYTES, BODY_LIMIT, Some(BOUNDED_MAX_REQ_BYTES), false);
    t.check("secA order_413_pending_beats_503_and_400", o_413.status == 413, "");
    let o_503 = oracle_classify_wire(simple_head, MAX_HEAD_BYTES, BODY_LIMIT, Some(BOUNDED_MAX_REQ_BYTES), false);
    t.check("secA order_503_aggregate_budget", o_503.status == 503, "");
    let o_501 = oracle_classify_wire(b"POST /echo HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n", MAX_HEAD_BYTES, BODY_LIMIT, None, true);
    t.check("secA order_501_beats_missing_host_400", o_501.status == 501, "");
    let o_400_host = oracle_classify_wire(b"GET /echo HTTP/1.1\r\nX-A: 1\r\n\r\n", MAX_HEAD_BYTES, BODY_LIMIT, None, true);
    t.check("secA order_400_missing_host", o_400_host.status == 400, "");
    let o_400_bad = oracle_classify_wire(b"BADLINE\r\nHost: localhost\r\n\r\n", MAX_HEAD_BYTES, BODY_LIMIT, None, true);
    t.check("secA order_400_malformed_reqline", o_400_bad.status == 400, "");

    println!(
        "SECTION A_oracle_vs_scanner: passed={} failed={}",
        t.passed - start_pass,
        t.failed - start_fail
    );
}

// ---------------------------------------------------------------------------
// Section B — Deterministic Inspected-Byte / Window-Step Bounded-Work Oracle
// ---------------------------------------------------------------------------

fn run_section_b(t: &mut Tally) {
    let start_pass = t.passed;
    let start_fail = t.failed;

    let browser = make_head_of_len(BROWSER_HEAD_LEN);
    let near = make_head_of_len(NEAR_LIMIT_HEAD_LEN);
    let sizes: [usize; 6] = [1, 64, 256, 1024, 4096, 16000];

    println!("SECTION B_work_table: head len chunk chunks naive_win naive_bytes inc_win inc_bytes ratio");
    for (name, data) in [("browser", browser.as_slice()), ("near_limit", near.as_slice())] {
        let head_sizes: [usize; 6] = if data.len() == BROWSER_HEAD_LEN {
            [1, 64, 256, 720, 1024, 4096]
        } else {
            sizes
        };
        for &csz in head_sizes.iter() {
            if data.len() == BROWSER_HEAD_LEN && csz > 1024 {
                continue;
            }
            let eff_csz = if csz > data.len() { data.len() } else { csz };
            let chunks = split_chunks(data, eff_csz);
            let (n_win, n_bytes, n_st) = count_naive_rescan_windows(&chunks, MAX_HEAD_BYTES);
            let (i_win, i_bytes, i_pend, i_st) = count_incremental_scan_windows(&chunks, MAX_HEAD_BYTES);
            let cap = if data.len() < MAX_HEAD_BYTES { data.len() } else { MAX_HEAD_BYTES };
            let bound = cap + 3 * i_pend;
            let ratio_x100 = if i_win > 0 { (n_win * 100) / i_win } else { 0 };
            println!(
                "WORK {} {} {} {} {} {} {} {} {}.{:02}x",
                name,
                data.len(),
                csz,
                chunks.len(),
                n_win,
                n_bytes,
                i_win,
                i_bytes,
                ratio_x100 / 100,
                ratio_x100 % 100
            );
            let ok = n_st == OracleScan::Found(data.len())
                && i_st == OracleScan::Found(data.len())
                && i_win <= bound
                && i_bytes <= 4 * i_win
                && n_bytes == 4 * n_win;
            t.check(&format!("secB {}_c{}_linear_bound", name, csz), ok, &format!("inc={} bound={} naive={}", i_win, bound, n_win));
        }
    }

    // Explicitly verify naive rescanning VIOLATES linear bound on near_limit (16,000 B).
    let near_64 = split_chunks(&near, 64);
    let (n64, _, _) = count_naive_rescan_windows(&near_64, MAX_HEAD_BYTES);
    let (i64, _, _, _) = count_incremental_scan_windows(&near_64, MAX_HEAD_BYTES);
    let linear_cap = LINEAR_BUDGET_FACTOR * NEAR_LIMIT_HEAD_LEN;
    t.check(
        "secB naive_64b_violates_linear_cap_125x",
        n64 == 2007250 && i64 == 15997 && n64 > linear_cap && (n64 / i64) >= 125,
        &format!("naive={} inc={} cap={}", n64, i64, linear_cap),
    );

    let near_1 = split_chunks(&near, 1);
    let (n1, _, _) = count_naive_rescan_windows(&near_1, MAX_HEAD_BYTES);
    let (i1, _, _, _) = count_incremental_scan_windows(&near_1, MAX_HEAD_BYTES);
    t.check(
        "secB naive_1b_violates_linear_cap_7999x",
        n1 == 127960003 && i1 == 15997 && n1 > linear_cap && (n1 / i1) >= 7999,
        &format!("naive={} inc={} cap={}", n1, i1, linear_cap),
    );

    // Verify empty fragments obey `min(total, limit) + 3 * pending_steps`.
    let mut with_empties: Vec<Vec<u8>> = Vec::new();
    for ch in near_64.iter() {
        with_empties.push(vec![]);
        with_empties.push(ch.clone());
    }
    let (ie_win, ie_bytes, ie_pend, ie_st) = count_incremental_scan_windows(&with_empties, MAX_HEAD_BYTES);
    let ie_bound = NEAR_LIMIT_HEAD_LEN + 3 * ie_pend;
    t.check(
        "secB empty_fragments_still_linear",
        ie_st == OracleScan::Found(NEAR_LIMIT_HEAD_LEN) && ie_win <= ie_bound && ie_bytes <= 4 * ie_win,
        &format!("inc={} bound={} pend={}", ie_win, ie_bound, ie_pend),
    );

    println!(
        "SECTION B_bounded_work_oracle: passed={} failed={}",
        t.passed - start_pass,
        t.failed - start_fail
    );
}

// ---------------------------------------------------------------------------
// Section C — Live Reader Behavioral & Failure-Ordering Parity (5 paths)
// ---------------------------------------------------------------------------

fn format_echo(req: &cascabel::http::Request) -> String {
    let mut out = String::new();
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

fn format_frame_echo(req: &cascabel::http::Request) -> String {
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
    out.push_str("HDR_COUNT:");
    out.push_str(&req.headers.len().to_string());
    out.push('\n');
    for (k, v) in req.headers.iter() {
        out.push_str("HDR:");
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

fn echo_frame_post(cx: &Cx, state: &mut AppState) -> Result<Response, Error> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    Ok(Response::plain_text(&format_frame_echo(cx.request())))
}

fn build_router() -> Router<AppState> {
    Router::public()
        .body_limit(BODY_LIMIT)
        .public_get("/echo", echo_get)
        .public_post("/echo", echo_post)
        .public_post("/echo_frame", echo_frame_post)
        .build()
        .expect("router build failed")
}

struct FailReadTransport {
    kind: ErrorKind,
}

impl Read for FailReadTransport {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(self.kind, "injected read error"))
    }
}

impl Write for FailReadTransport {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl server::Transport for FailReadTransport {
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
    response.to_bytes(head_only)
}

#[derive(Clone, Copy)]
enum SendMode {
    All,
    SplitAt(usize, u64),
    Chunks(usize, u64),
    ShutdownAfterWrite,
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

fn send_socket(port: u16, wire: &[u8], mode: SendMode) -> Vec<u8> {
    let addr = format!("127.0.0.1:{}", port);
    let mut stream = TcpStream::connect(addr.as_str()).expect("connect failed");
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    match mode {
        SendMode::All => {
            let _ = stream.write_all(wire);
            let _ = stream.flush();
            read_all_with_timeout(&mut stream)
        }
        SendMode::SplitAt(at, pause_ms) => {
            let split = if at < wire.len() { at } else { wire.len() };
            let _ = stream.write_all(&wire[..split]);
            let _ = stream.flush();
            if pause_ms > 0 {
                thread::sleep(Duration::from_millis(pause_ms));
            }
            let _ = stream.write_all(&wire[split..]);
            let _ = stream.flush();
            read_all_with_timeout(&mut stream)
        }
        SendMode::Chunks(size, pause_ms) => {
            let mut i = 0;
            while i < wire.len() {
                let end = if i + size < wire.len() { i + size } else { wire.len() };
                if stream.write_all(&wire[i..end]).is_err() {
                    break;
                }
                let _ = stream.flush();
                if pause_ms > 0 {
                    thread::sleep(Duration::from_millis(pause_ms));
                }
                i = end;
            }
            read_all_with_timeout(&mut stream)
        }
        SendMode::ShutdownAfterWrite => {
            if !wire.is_empty() {
                let _ = stream.write_all(wire);
                let _ = stream.flush();
            }
            let _ = stream.shutdown(Shutdown::Write);
            read_all_with_timeout(&mut stream)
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

struct LiveCase {
    name: &'static str,
    wire: Vec<u8>,
    mode: SendMode,
}

fn build_live_cases() -> Vec<LiveCase> {
    let simple = b"GET /echo HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let sl = simple.len();
    let near = make_head_of_len(NEAR_LIMIT_HEAD_LEN);
    let exact_0 = make_head_of_len(MAX_HEAD_BYTES);
    let mut exact_16 = make_post_head_of_len(MAX_HEAD_BYTES, 16);
    exact_16.extend_from_slice(b"0123456789abcdef");
    let over_16385 = make_head_of_len(MAX_HEAD_BYTES + 1);
    let post_partial = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n0123456789";
    let post_exact = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhello";
    let mut post_trailing = post_exact.to_vec();
    post_trailing.extend_from_slice(b"GET /ignored HTTP/1.1\r\nHost: localhost\r\n\r\n");

    vec![
        LiveCase { name: "delim_split_cr", wire: simple.to_vec(), mode: SendMode::SplitAt(sl - 3, 5) },
        LiveCase { name: "delim_split_crlf", wire: simple.to_vec(), mode: SendMode::SplitAt(sl - 2, 5) },
        LiveCase { name: "delim_split_crlfcr", wire: simple.to_vec(), mode: SendMode::SplitAt(sl - 1, 5) },
        LiveCase { name: "near_limit_16000_64b", wire: near, mode: SendMode::Chunks(64, 0) },
        LiveCase { name: "eof_0_bytes", wire: vec![], mode: SendMode::ShutdownAfterWrite },
        LiveCase { name: "eof_mid_head", wire: b"GET /echo HTTP/1.1\r\nHost: loc".to_vec(), mode: SendMode::ShutdownAfterWrite },
        LiveCase { name: "eof_mid_delim", wire: b"GET /echo HTTP/1.1\r\nHost: localhost\r\n\r".to_vec(), mode: SendMode::ShutdownAfterWrite },
        LiveCase { name: "exact_16384_body0", wire: exact_0, mode: SendMode::Chunks(4096, 0) },
        LiveCase { name: "exact_16384_body16", wire: exact_16, mode: SendMode::SplitAt(MAX_HEAD_BYTES - 2, 5) },
        LiveCase { name: "over_16385_4k", wire: over_16385.clone(), mode: SendMode::Chunks(4096, 0) },
        LiveCase { name: "over_16385_64b", wire: over_16385, mode: SendMode::Chunks(64, 0) },
        LiveCase { name: "coalesced_partial_body", wire: post_partial.to_vec(), mode: SendMode::SplitAt(post_partial.len() - 6, 5) },
        LiveCase { name: "coalesced_exact_body", wire: post_exact.to_vec(), mode: SendMode::All },
        LiveCase { name: "coalesced_trailing_bytes", wire: post_trailing, mode: SendMode::All },
        LiveCase { name: "order_malformed_400", wire: b"BADLINE\r\nHost: localhost\r\n\r\n".to_vec(), mode: SendMode::All },
        LiveCase { name: "order_missing_host_400", wire: b"GET /echo HTTP/1.1\r\nX-A: 1\r\n\r\n".to_vec(), mode: SendMode::All },
        LiveCase { name: "order_te_501", wire: b"POST /echo HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(), mode: SendMode::All },
        LiveCase { name: "budget_exact_256", wire: make_bounded_req(BOUNDED_MAX_REQ_BYTES, 16), mode: SendMode::All },
        LiveCase { name: "budget_over_257", wire: make_bounded_req(BOUNDED_MAX_REQ_BYTES + 1, 16), mode: SendMode::All },
    ]
}

fn run_section_c(port_base: u16, t: &mut Tally) {
    let start_pass = t.passed;
    let start_fail = t.failed;

    let (l_blocking, port_blocking) = bind_listener(port_base, 0);
    let (l_reactor, port_reactor) = bind_listener(port_base, 1);
    let (l_worker, port_worker) = bind_listener(port_base, 2);
    let (l_bounded, port_bounded) = bind_listener(port_base, 3);
    println!(
        "SECTION C_live_ports: port_base={} ports=[{},{},{},{}]",
        port_base, port_blocking, port_reactor, port_worker, port_bounded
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

    let cases = build_live_cases();
    for case in cases.iter() {
        let oc_unb = oracle_classify_wire(&case.wire, MAX_HEAD_BYTES, BODY_LIMIT, None, true);
        let oc_bnd_raw = oracle_classify_wire(&case.wire, MAX_HEAD_BYTES, BODY_LIMIT, Some(BOUNDED_MAX_REQ_BYTES), true);
        // On a live chunked bounded reader (max_request_bytes=256), a request whose
        // first chunk crosses 256 without ending the head returns 413 immediately
        // before reading up to MAX_HEAD_BYTES+1 (16385).
        let oc_bnd_status = match case.mode {
            SendMode::Chunks(csz, _)
                if csz <= MAX_HEAD_BYTES
                    && case.wire.len() > BOUNDED_MAX_REQ_BYTES
                    && oracle_find_head_end(&case.wire[..case.wire.len().min(BOUNDED_MAX_REQ_BYTES)], MAX_HEAD_BYTES)
                        == OracleScan::Pending =>
            {
                413
            }
            _ => oc_bnd_raw.status,
        };
        let want_echo_unb = format!("BODY_LEN:{}\nBODY_HEX:{}\n", oc_unb.body.len(), hex_encode(&oc_unb.body));
        let want_echo_bnd = format!("BODY_LEN:{}\nBODY_HEX:{}\n", oc_bnd_raw.body.len(), hex_encode(&oc_bnd_raw.body));

        // 1. in-memory
        let mb = mem_calls.load(Ordering::SeqCst);
        let m_resp = run_in_memory(&mem_router, &mem_state, &case.wire);
        let m_delta = mem_calls.load(Ordering::SeqCst) - mb;
        let m_status = parse_status(&m_resp).unwrap_or(0);
        let m_body = find_bytes(&m_resp, b"\r\n\r\n").map(|s| &m_resp[s + 4..]);
        let m_ok = m_status == oc_unb.status
            && if oc_unb.status == 200 {
                m_delta == 1 && m_body == Some(want_echo_unb.as_bytes())
            } else {
                m_delta == 0
            };
        t.check(&format!("[in-memory] {}", case.name), m_ok, &format!("status={} want={} calls={}", m_status, oc_unb.status, m_delta));

        // 2-5. socket paths: blocking, reactor, worker, budgeted_worker
        let socket_paths: [(&str, u16, &Arc<AtomicUsize>, bool); 4] = [
            ("blocking", port_blocking, &blk_calls, false),
            ("reactor", port_reactor, &rct_calls, false),
            ("worker", port_worker, &wrk_calls, false),
            ("budgeted_worker", port_bounded, &bnd_calls, true),
        ];
        for (label, port, calls, is_bounded) in socket_paths.iter() {
            let want_status = if *is_bounded { oc_bnd_status } else { oc_unb.status };
            let want_echo = if *is_bounded { &want_echo_bnd } else { &want_echo_unb };
            let before = calls.load(Ordering::SeqCst);
            let resp = send_socket(*port, &case.wire, case.mode);
            let delta = calls.load(Ordering::SeqCst) - before;
            let status = parse_status(&resp).unwrap_or(0);
            let resp_body = find_bytes(&resp, b"\r\n\r\n").map(|s| &resp[s + 4..]);
            let ok = status == want_status
                && if want_status == 200 {
                    delta == 1 && resp_body == Some(want_echo.as_bytes())
                } else {
                    delta == 0
                };
            t.check(&format!("[{}] {}", label, case.name), ok, &format!("status={} want={} calls={}", status, want_status, delta));
        }
    }

    // Raw response bytes (status + headers + framing + body) AND parsed frame
    // equality across all 5 paths on a multi-header chunked request with CRLFCRLF body.
    let mh_wire = b"POST /echo_frame?a=1&b=2 HTTP/1.1\r\nHost: localhost\r\nX-One:  alpha \t\r\nX-Two: beta\r\nX-One: gamma\r\nContent-Length: 9\r\n\r\nhi\r\n\r\nbye";
    let mh_mem_resp = run_in_memory(&mem_router, &mem_state, mh_wire);
    let mh_want_frame = concat!(
        "METHOD:POST\n",
        "PATH:/echo_frame\n",
        "QUERY:a=1&b=2\n",
        "HDR_COUNT:5\n",
        "HDR:Host=localhost\n",
        "HDR:X-One=alpha\n",
        "HDR:X-Two=beta\n",
        "HDR:X-One=gamma\n",
        "HDR:Content-Length=9\n",
        "BODY_LEN:9\n",
        "BODY_HEX:68690d0a0d0a627965\n"
    );
    let mh_mem_body = find_bytes(&mh_mem_resp, b"\r\n\r\n").map(|s| &mh_mem_resp[s + 4..]);
    let mh_mem_ok = parse_status(&mh_mem_resp) == Some(200) && mh_mem_body == Some(mh_want_frame.as_bytes());
    t.check(
        "[in-memory] multi_header_chunked_raw_and_parsed_frame",
        mh_mem_ok,
        &format!("status={:?}", parse_status(&mh_mem_resp)),
    );
    let mh_paths: [(&str, u16, SendMode); 4] = [
        ("blocking", port_blocking, SendMode::Chunks(3, 1)),
        ("reactor", port_reactor, SendMode::Chunks(1, 0)),
        ("worker", port_worker, SendMode::Chunks(7, 1)),
        ("budgeted_worker", port_bounded, SendMode::Chunks(5, 1)),
    ];
    for (label, port, mode) in mh_paths.iter() {
        let resp = send_socket(*port, mh_wire, *mode);
        let raw_eq = resp == mh_mem_resp;
        let head_end = find_bytes(&resp, b"\r\n\r\n");
        let parsed_eq = head_end
            .map(|s| &resp[s + 4..] == mh_want_frame.as_bytes())
            .unwrap_or(false);
        let framing_eq = head_end
            .and_then(|s| find_bytes(&mh_mem_resp, b"\r\n\r\n").map(|ms| &resp[..s + 4] == &mh_mem_resp[..ms + 4]))
            .unwrap_or(false);
        t.check(
            &format!("[{}] multi_header_chunked_raw_and_parsed_frame", label),
            raw_eq && parsed_eq && framing_eq,
            &format!("raw_eq={} framing_eq={} parsed_eq={} got_len={} want_len={}", raw_eq, framing_eq, parsed_eq, resp.len(), mh_mem_resp.len()),
        );
    }

    // Explicit multi-pause WouldBlock delivery on live reactor across split delimiter.
    let wb_wire = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhello";
    let wb_before = rct_calls.load(Ordering::SeqCst);
    let wb_resp = send_socket(port_reactor, wb_wire, SendMode::Chunks(4, 3));
    let wb_delta = rct_calls.load(Ordering::SeqCst) - wb_before;
    let wb_body = find_bytes(&wb_resp, b"\r\n\r\n").map(|s| &wb_resp[s + 4..]);
    t.check(
        "[reactor] wouldblock_multi_pause_4b",
        parse_status(&wb_resp) == Some(200) && wb_delta == 1 && wb_body == Some(b"BODY_LEN:5\nBODY_HEX:68656c6c6f\n".as_slice()),
        "",
    );

    // Deterministic 408 timeout verification via FailReadTransport.
    let mut ft = FailReadTransport { kind: ErrorKind::TimedOut };
    let ft_res = server::read_request(&mut ft, BODY_LIMIT);
    let ft_408 = match ft_res {
        Err(err) => err.status() == 408,
        Ok(_) => false,
    };
    t.check("[read_request] timeout_408_deterministic", ft_408, "");

    rct_stop.store(true, Ordering::Release);
    wrk_stop.store(true, Ordering::SeqCst);
    bnd_stop.store(true, Ordering::SeqCst);
    let _ = rct_handle.join();
    let _ = wrk_handle.join();
    let _ = bnd_handle.join();

    println!(
        "SECTION C_live_parity: passed={} failed={}",
        t.passed - start_pass,
        t.failed - start_fail
    );
}

// ---------------------------------------------------------------------------
// Section D — Deterministic Per-Reader Bounded-Work Gate
// ---------------------------------------------------------------------------

/// Skips a Rust char literal (`'x'`, `'\x'`, `'\x41'`, `'\u{...}'`) or byte
/// literal (`b'x'`, `b'\x'`) starting at `i`, returning the index immediately
/// after the closing `'`. Returns `None` for lifetimes like `'a` or `'static`.
fn skip_char_or_byte_lit(bytes: &[u8], i: usize) -> Option<usize> {
    let q = if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
        i + 2
    } else if bytes[i] == b'\'' {
        i + 1
    } else {
        return None;
    };
    if q >= bytes.len() || bytes[q] == b'\n' || bytes[q] == b'\'' {
        return None;
    }
    if bytes[q] == b'\\' {
        let mut j = q + 1;
        let max_j = if q + 12 < bytes.len() { q + 12 } else { bytes.len() };
        while j < max_j && bytes[j] != b'\n' {
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            j += 1;
        }
        return None;
    }
    let mut j = q + 1;
    while j < bytes.len() && (bytes[j] & 0xC0) == 0x80 {
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'\'' {
        Some(j + 1)
    } else {
        None
    }
}

/// Skips a Rust string literal (`"..."`) or byte string literal (`b"..."`)
/// starting at `i`, returning the index immediately after the closing `"`.
fn skip_string_lit(bytes: &[u8], i: usize) -> Option<usize> {
    let mut j = if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
        i + 2
    } else if bytes[i] == b'"' {
        i + 1
    } else {
        return None;
    };
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if bytes[j] == b'"' {
            return Some(j + 1);
        }
        j += 1;
    }
    Some(bytes.len())
}

/// Strips `//` line comments and `/* ... */` block comments while preserving
/// string literals and char/byte literals (so `b'"'` never flips string mode).
fn strip_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = skip_string_lit(bytes, i) {
            out.extend_from_slice(&bytes[i..end]);
            i = end;
        } else if let Some(end) = skip_char_or_byte_lit(bytes, i) {
            out.extend_from_slice(&bytes[i..end]);
            i = end;
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push(b'\n');
                }
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_balanced_block(text: &str, marker: &str) -> Option<String> {
    let pos = text.find(marker)?;
    let tail = &text[pos..];
    let brace_rel = tail.find('{')?;
    let bytes = tail.as_bytes();
    let mut depth: usize = 0;
    let mut i = brace_rel;
    while i < bytes.len() {
        if let Some(end) = skip_string_lit(bytes, i) {
            i = end;
            continue;
        }
        if let Some(end) = skip_char_or_byte_lit(bytes, i) {
            i = end;
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(tail[..=i].to_string());
            }
        }
        i += 1;
    }
    None
}

fn extract_call_arg(text: &str, call_prefix: &str) -> Option<String> {
    let pos = text.find(call_prefix)?;
    let after = &text[pos + call_prefix.len()..];
    let bytes = after.as_bytes();
    let mut depth: usize = 1;
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = skip_string_lit(bytes, i) {
            i = end;
            continue;
        }
        if let Some(end) = skip_char_or_byte_lit(bytes, i) {
            i = end;
            continue;
        }
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' {
            depth -= 1;
            if depth == 0 {
                let mut compact = String::new();
                for &b in after[..i].as_bytes().iter() {
                    if b != b' ' && b != b'\t' && b != b'\r' && b != b'\n' {
                        compact.push(b as char);
                    }
                }
                return Some(compact);
            }
        }
        i += 1;
    }
    None
}

fn is_valid_max_head_bytes_arg(arg_compact: &str) -> bool {
    arg_compact == "MAX_HEAD_BYTES"
        || arg_compact == "pure::MAX_HEAD_BYTES"
        || arg_compact == "crate::pure::MAX_HEAD_BYTES"
        || arg_compact == "cascabel::pure::MAX_HEAD_BYTES"
        || arg_compact == "cascabel_core::MAX_HEAD_BYTES"
}

fn extract_match_arm_block(text: &str, marker: &str) -> Option<String> {
    let pos = text.find(marker)?;
    let tail = &text[pos..];
    let arrow_rel = tail.find("=>")?;
    extract_balanced_block(&tail[arrow_rel..], "=>")
}

fn join_repo_path(repo_root: &str, rel: &str) -> String {
    if repo_root.ends_with('/') {
        format!("{}{}", repo_root, rel)
    } else {
        format!("{}/{}", repo_root, rel)
    }
}

fn check_accumulating_reader(
    label: &str,
    path: &str,
    outer_marker: Option<&str>,
    marker: &str,
    is_match_arm: bool,
    whole_file_init: bool,
    require_max_head_bytes_limit: bool,
    naive_windows: usize,
    inc_windows: usize,
    linear_cap: usize,
    t: &mut Tally,
) -> bool {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => {
            t.check(&format!("secD {}", label), false, "failed to read source file");
            return false;
        }
    };
    let clean = strip_comments(&raw);
    let search_text = match outer_marker {
        Some(outer) => match extract_balanced_block(&clean, outer) {
            Some(b) => b,
            None => {
                t.check(&format!("secD {}", label), false, "outer reader function not found");
                return false;
            }
        },
        None => clean.clone(),
    };
    let body_opt = if is_match_arm {
        extract_match_arm_block(&search_text, marker)
    } else {
        extract_balanced_block(&search_text, marker)
    };
    let body = match body_opt {
        Some(b) => b,
        None => {
            t.check(&format!("secD {}", label), false, "reader block not found");
            return false;
        }
    };
    let has_naive = body.contains("find_head_end(");

    // Verify scanner initialization is strictly OUTSIDE the read loop / match arm.
    let (has_scanner_new, has_scanner_new_in_loop, has_advance, init_scope) = if whole_file_init {
        let adv = body.contains(".advance(");
        let new_in_arm = body.contains("HeadScanner::new(");
        let new_in_file = clean.contains("HeadScanner::new(");
        (new_in_file, new_in_arm, adv, clean.as_str())
    } else {
        match body.find("loop {") {
            Some(lp) => {
                let pre = &body[..lp];
                let loop_blk = extract_balanced_block(&body[lp..], "loop {").unwrap_or_default();
                let new_pre = pre.contains("HeadScanner::new(");
                let new_in = loop_blk.contains("HeadScanner::new(");
                let adv = loop_blk.contains(".advance(");
                (new_pre, new_in, adv, pre)
            }
            None => (body.contains("HeadScanner::new("), false, body.contains(".advance("), body.as_str()),
        }
    };

    let mut bad_limit = false;
    if require_max_head_bytes_limit && has_scanner_new {
        bad_limit = match extract_call_arg(init_scope, "HeadScanner::new(") {
            Some(arg) => !is_valid_max_head_bytes_arg(arg.as_str()),
            None => true,
        };
    }

    if has_scanner_new && !has_scanner_new_in_loop && has_advance && !has_naive && !bad_limit {
        let ok = inc_windows <= linear_cap;
        println!(
            "READER {}: PASS mode=incremental windows={} cap={} (<= {}x{})",
            label, inc_windows, linear_cap, LINEAR_BUDGET_FACTOR, NEAR_LIMIT_HEAD_LEN
        );
        t.check(&format!("secD {}", label), ok, &format!("incremental windows={} cap={}", inc_windows, linear_cap));
        ok
    } else if has_scanner_new_in_loop {
        println!(
            "READER {}: FAIL mode=loop_local_scanner (HeadScanner::new inside loop/arm is still quadratic)",
            label
        );
        t.check(&format!("secD {}", label), false, "HeadScanner::new inside loop/match arm resets state per read");
        false
    } else if has_naive {
        println!(
            "READER {}: FAIL mode=naive windows={} cap={} ({}.{:02}x over incremental)",
            label,
            naive_windows,
            linear_cap,
            naive_windows / inc_windows,
            ((naive_windows * 100) / inc_windows) % 100
        );
        t.check(
            &format!("secD {}", label),
            false,
            &format!("naive find_head_end rescanning ({} > {})", naive_windows, linear_cap),
        );
        false
    } else if bad_limit {
        println!("READER {}: FAIL mode=bad_scanner_limit (must pass MAX_HEAD_BYTES)", label);
        t.check(&format!("secD {}", label), false, "HeadScanner::new argument must be MAX_HEAD_BYTES");
        false
    } else {
        println!("READER {}: FAIL mode=unknown (has_new={} has_adv={} has_naive={})", label, has_scanner_new, has_advance, has_naive);
        t.check(&format!("secD {}", label), false, "unrecognized reader scanning strategy");
        false
    }
}

fn run_section_d(repo_root: &str, t: &mut Tally) -> usize {
    let start_fail = t.failed;
    let start_pass = t.passed;

    // Self-check: strip_comments & extract_balanced_block handle char/byte literals
    // (including b'"', '\'', b'}', lifetimes 'a), strings with braces, and comments.
    let sample = "fn f<'a>(x: &'a [u8]) { let q = b'\"'; let br = b'}'; /* { */ let s = \"} // keep\"; // { }\n let ok = true; }";
    let stripped = strip_comments(sample);
    let blk = extract_balanced_block(&stripped, "fn f<");
    let lex_ok = stripped.contains("let ok = true;")
        && stripped.contains("} // keep")
        && !stripped.contains("/* { */")
        && !stripped.contains("// { }")
        && blk.as_ref().map(|b| b.ends_with("let ok = true; }")).unwrap_or(false);
    t.check("secD lexer_char_byte_lit_selfcheck", lex_ok, "strip_comments/extract_balanced_block literal handling");

    let near = make_head_of_len(NEAR_LIMIT_HEAD_LEN);
    let near_64 = split_chunks(&near, 64);
    let (naive_windows, _, _) = count_naive_rescan_windows(&near_64, MAX_HEAD_BYTES);
    let (inc_windows, _, _, _) = count_incremental_scan_windows(&near_64, MAX_HEAD_BYTES);
    let linear_cap = LINEAR_BUDGET_FACTOR * NEAR_LIMIT_HEAD_LEN;

    let _ = check_accumulating_reader(
        "server/src/server.rs::read_request",
        &join_repo_path(repo_root, "server/src/server.rs"),
        None,
        "pub fn read_request<",
        false,
        false,
        true,
        naive_windows,
        inc_windows,
        linear_cap,
        t,
    );
    let _ = check_accumulating_reader(
        "runtime/dispatch/src/listener.rs::read_request_bounded",
        &join_repo_path(repo_root, "runtime/dispatch/src/listener.rs"),
        None,
        "fn read_request_bounded<",
        false,
        false,
        true,
        naive_windows,
        inc_windows,
        linear_cap,
        t,
    );
    let _ = check_accumulating_reader(
        "server/src/reactor.rs::step_http_read/ReadingHead",
        &join_repo_path(repo_root, "server/src/reactor.rs"),
        Some("fn step_http_read<"),
        "Phase::ReadingHead {",
        true,
        true,
        true,
        naive_windows,
        inc_windows,
        linear_cap,
        t,
    );

    // Confirm server/src/http.rs::parse_request stays on one-shot find_head_end.
    let http_path = join_repo_path(repo_root, "server/src/http.rs");
    let http_ok = match std::fs::read_to_string(&http_path) {
        Ok(raw) => {
            let clean = strip_comments(&raw);
            match extract_balanced_block(&clean, "pub fn parse_request(") {
                Some(body) => {
                    let ok = body.contains("find_head_end(") && !body.contains("HeadScanner") && !body.contains("loop {");
                    if ok {
                        println!("READER server/src/http.rs::parse_request: PASS mode=one_shot windows={}", inc_windows);
                    } else {
                        println!("READER server/src/http.rs::parse_request: FAIL expected one-shot find_head_end");
                    }
                    ok
                }
                None => false,
            }
        }
        Err(_) => false,
    };
    t.check("secD server/src/http.rs::parse_request_oneshot", http_ok, "expected one-shot find_head_end without HeadScanner/loop");

    let sec_d_failed = t.failed - start_fail;
    println!(
        "SECTION D_reader_work_gate: passed={} failed={}",
        t.passed - start_pass,
        sec_d_failed
    );
    sec_d_failed
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut port_base: u16 = std::env::var("INCR_PORT_BASE")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(0);
    let mut repo_root = String::from(".");
    let mut oracle_only = false;
    let mut allow_unwired = false;

    let mut ai = 1;
    while ai < args.len() {
        if args[ai] == "--oracle-only" {
            oracle_only = true;
        } else if args[ai] == "--check-readers" {
            oracle_only = false;
        } else if args[ai] == "--allow-unwired" {
            allow_unwired = true;
        } else if args[ai] == "--port-base" {
            if ai + 1 >= args.len() {
                println!("missing value for --port-base");
                std::process::exit(2);
            }
            port_base = args[ai + 1].parse::<u16>().expect("invalid --port-base");
            ai += 1;
        } else if let Some(val) = args[ai].strip_prefix("--port-base=") {
            port_base = val.parse::<u16>().expect("invalid --port-base");
        } else if args[ai] == "--repo-root" {
            if ai + 1 >= args.len() {
                println!("missing value for --repo-root");
                std::process::exit(2);
            }
            repo_root = args[ai + 1].clone();
            ai += 1;
        } else if let Some(val) = args[ai].strip_prefix("--repo-root=") {
            repo_root = val.to_string();
        } else {
            println!("unknown argument: {}", args[ai]);
            std::process::exit(2);
        }
        ai += 1;
    }

    println!(
        "incremental_scan_regression: mode={} allow_unwired={} port_base={} repo_root={}",
        if oracle_only { "oracle-only" } else { "full" },
        allow_unwired,
        port_base,
        repo_root
    );

    let mut t = Tally { passed: 0, failed: 0 };
    run_section_a(&mut t);
    run_section_b(&mut t);
    run_section_c(port_base, &mut t);
    let abc_failed = t.failed;
    let mut d_failed: usize = 0;
    if !oracle_only {
        d_failed = run_section_d(&repo_root, &mut t);
    }

    println!(
        "incremental_scan_regression TOTAL: passed={} failed={} (abc_failed={} d_failed={})",
        t.passed, t.failed, abc_failed, d_failed
    );
    if abc_failed > 0 || (d_failed > 0 && !allow_unwired) {
        std::process::exit(1);
    }
}
