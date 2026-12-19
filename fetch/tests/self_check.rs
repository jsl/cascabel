//! Self-check of cascabel_fetch, cascabel_webhook and cascabel_fetch_shell (Rust dialect; run
//! by fetch/check-with-rattle.sh as `fetch_check`).
//!
//! Pure checks: the address table against an independent reference (vectors and 400,000
//! random addresses), SSRF host spellings, path prefixes, request building and injection
//! attempts, the serializer's lines, the response head parser's refusals, the body decoder
//! (chunked edge cases and 3,000 random round trips fed in random pieces), redirects, webhook
//! signing and verification (known answers from Python's hmac, every one-byte tamper,
//! window edges, replays), describe(), and the error codes.
//!
//! Live checks ("live ..." lines): a sink HTTP server on 127.0.0.1 (a port in 4900-5299)
//! answers malformed, oversized, slow, truncated, smuggling-shaped and redirecting responses;
//! SSRF attempts through DNS and literal addresses never reach it; outbound webhook deliveries
//! are verified by an `Inbound` on the sink and retried through `MemQueue`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cascabel_authz::Hmac;
use cascabel_fetch::{
    address_allowed, backoff_ms, is_dns_name, is_path_prefix, parse_dotted_quad, parse_head, public_v6, reserved_v4,
    resolve_redirect, serialize, BodyReader, ContentType, Endpoint, Feed, FetchError, Framing, Method, OutboundDecl,
    Scheme,
};
use cascabel_fetch_shell::{
    deliver, describe_json, describe_markdown, new_delivery, Client, Conn, Connector, Inbound, MemQueue, Outcome,
    OutboundHook, PlainTcp, StaticResolver, SystemResolver,
};
use cascabel_webhook::{retry_delay, sign, verify, Body, ReplayGuard, WebhookDecl, WebhookError};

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
    fn live(&mut self, ok: bool, what: &str) {
        self.check(ok, what);
        println!("live {} {}", if ok { "ok  " } else { "FAIL" }, what);
    }
}

/// xorshift64*, for reproducible random inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 56) as u8).collect()
    }
}

fn code<T>(r: &Result<T, FetchError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn wcode<T>(r: &Result<T, WebhookError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

// ---------------------------------------------------------------------------
// The reference address table, written independently: (prefix bits, length) pairs, masked.
// ---------------------------------------------------------------------------

fn v4n(a: u32, b: u32, c: u32, d: u32) -> u32 {
    (a << 24) | (b << 16) | (c << 8) | d
}

fn ref_reserved_v4(ip: u32) -> bool {
    let table: [(u32, u32); 18] = [
        (v4n(0, 0, 0, 0), 8), (v4n(10, 0, 0, 0), 8), (v4n(100, 64, 0, 0), 10), (v4n(127, 0, 0, 0), 8),
        (v4n(169, 254, 0, 0), 16), (v4n(172, 16, 0, 0), 12), (v4n(192, 0, 0, 0), 24), (v4n(192, 0, 2, 0), 24),
        (v4n(192, 31, 196, 0), 24), (v4n(192, 52, 193, 0), 24), (v4n(192, 88, 99, 0), 24), (v4n(192, 168, 0, 0), 16),
        (v4n(192, 175, 48, 0), 24), (v4n(198, 18, 0, 0), 15), (v4n(198, 51, 100, 0), 24), (v4n(203, 0, 113, 0), 24),
        (v4n(224, 0, 0, 0), 4), (v4n(240, 0, 0, 0), 4),
    ];
    table.iter().any(|&(base, len)| {
        let mask: u32 = if len == 0 { 0 } else { u32::MAX << (32 - len) };
        ip & mask == base & mask
    })
}

fn ref_public_v6(ip: u128) -> bool {
    if ip >> 32 == 0xffff {
        return !ref_reserved_v4(ip as u32);
    }
    let pfx = |base: u128, len: u32| -> bool {
        let mask: u128 = u128::MAX << (128 - len);
        ip & mask == base & mask
    };
    pfx(0x2000u128 << 112, 3) && !pfx(0x2001u128 << 112, 23) && !pfx(0x20010db8u128 << 96, 32)
        && !pfx(0x2002u128 << 112, 16) && !pfx(0x3fffu128 << 112, 20)
}

fn ip6(s: &str) -> u128 {
    match s.parse::<Ipv6Addr>() {
        Ok(a) => a.to_bits(),
        Err(_) => panic!("bad test address {}", s),
    }
}

fn check_addresses(c: &mut Checks) {
    let v4_cases: [(u32, bool); 30] = [
        (v4n(0, 0, 0, 0), true), (v4n(0, 255, 255, 255), true), (v4n(10, 1, 2, 3), true), (v4n(100, 64, 0, 1), true),
        (v4n(100, 63, 255, 255), false), (v4n(100, 128, 0, 0), false), (v4n(127, 0, 0, 1), true),
        (v4n(169, 254, 169, 254), true), (v4n(172, 15, 255, 255), false), (v4n(172, 16, 0, 1), true),
        (v4n(172, 31, 255, 255), true), (v4n(172, 32, 0, 0), false), (v4n(192, 0, 0, 1), true), (v4n(192, 0, 2, 5), true),
        (v4n(192, 88, 99, 1), true), (v4n(192, 168, 1, 1), true), (v4n(198, 18, 0, 1), true),
        (v4n(198, 19, 255, 255), true), (v4n(198, 20, 0, 0), false), (v4n(198, 51, 100, 7), true),
        (v4n(203, 0, 113, 9), true), (v4n(224, 0, 0, 1), true), (v4n(239, 255, 255, 255), true),
        (v4n(240, 0, 0, 1), true), (v4n(255, 255, 255, 255), true), (v4n(8, 8, 8, 8), false), (v4n(1, 1, 1, 1), false),
        (v4n(93, 184, 216, 34), false), (v4n(11, 0, 0, 1), false), (v4n(223, 255, 255, 255), false),
    ];
    for (ip, want) in v4_cases.iter() {
        c.check(reserved_v4(*ip) == *want, &format!("reserved_v4 {}", Ipv4Addr::from_bits(*ip)));
        c.check(ref_reserved_v4(*ip) == *want, &format!("reference reserved_v4 {}", Ipv4Addr::from_bits(*ip)));
    }
    let v6_cases: [(&str, bool); 20] = [
        ("::1", false), ("::", false), ("fe80::1", false), ("fc00::1", false), ("fd12:3456::1", false),
        ("ff02::1", false), ("2001:db8::1", false), ("2002:c000:204::1", false), ("2001::1", false),
        ("2001:1ff::1", false), ("2001:200::1", true), ("2606:4700::1111", true), ("::ffff:127.0.0.1", false),
        ("::ffff:169.254.169.254", false), ("::ffff:8.8.8.8", true), ("64:ff9b::808:808", false),
        ("::127.0.0.1", false), ("3fff::1", false), ("3fff:1000::1", true), ("4000::1", false),
    ];
    for (s, want) in v6_cases.iter() {
        c.check(public_v6(ip6(s)) == *want, &format!("public_v6 {}", s));
        c.check(ref_public_v6(ip6(s)) == *want, &format!("reference public_v6 {}", s));
    }
    let mut rng = Rng(0x5eed_f00d);
    let mut agree = true;
    for i in 0..200000 {
        // Half uniform, half near a range edge.
        let ip = if i % 2 == 0 { rng.next() as u32 } else { (v4n(172, 16, 0, 0)).wrapping_add((rng.below(1 << 22) as u32).wrapping_sub(1 << 21)) };
        if reserved_v4(ip) != ref_reserved_v4(ip) {
            agree = false;
            println!("v4 disagreement at {}", Ipv4Addr::from_bits(ip));
            break;
        }
    }
    c.check(agree, "reserved_v4 agrees with the reference on 200,000 addresses");
    let mut agree6 = true;
    for i in 0..200000 {
        let hi = match i % 4 {
            0 => rng.next() as u128,
            1 => (0x2001u128 << 48) | (rng.below(1 << 16) as u128) << 32 | rng.below(1 << 32) as u128,
            2 => 0x3fffu128 << 48 | rng.below(1 << 48) as u128,
            _ => 0,
        };
        let lo = if i % 4 == 3 { (0xffffu128 << 32) | rng.below(1 << 32) as u128 } else { rng.next() as u128 };
        let ip = (hi << 64) | lo;
        if public_v6(ip) != ref_public_v6(ip) {
            agree6 = false;
            println!("v6 disagreement at {}", Ipv6Addr::from_bits(ip));
            break;
        }
    }
    c.check(agree6, "public_v6 agrees with the reference on 200,000 addresses");
    c.check(address_allowed(true, false, v4n(127, 0, 0, 1) as u128), "internal endpoint may reach loopback");
    c.check(!address_allowed(false, false, v4n(127, 0, 0, 1) as u128), "public endpoint may not reach loopback");
    c.check(!address_allowed(false, false, 1u128 << 40), "an IPv4 above 2^32 is refused");
}

fn check_hosts(c: &mut Checks) {
    let refused = [
        "2130706433", "0x7f000001", "0177.0.0.1", "127.1", "127.0.0.01", "0x7f.0.0.1", "127.000.000.001", "LOCALHOST",
        "localhost", "a..b", "-a.com", "a-.com", "example.com.", "exa mple.com", "[::1]", "::1", "example.com:80", "",
        "evil.0x7f000001", "1.2.3.4.5", "256.0.0.1", "1.2.3", "Api.Pay.Example", "example.1com", "a.1com",
    ];
    for h in refused.iter() {
        let ok = Endpoint::new(b"x", Scheme::Http, h.as_bytes(), b"/").is_err();
        c.check(ok, &format!("host refused: {:?}", h));
    }
    let long = "a".repeat(64) + ".example";
    c.check(Endpoint::new(b"x", Scheme::Http, long.as_bytes(), b"/").is_err(), "64-byte label refused");
    let toolong = ("abcdefghi.".repeat(26)) + "com";
    c.check(!is_dns_name(toolong.as_bytes()), "263-byte name refused");
    let accepted = ["api.pay.example", "127.0.0.1", "8.8.8.8", "xn--bcher-kva.example", "a-b.c-d.io", "0.0.0.0"];
    for h in accepted.iter() {
        c.check(Endpoint::new(b"x", Scheme::Http, h.as_bytes(), b"/").is_ok(), &format!("host accepted: {:?}", h));
    }
    c.check(parse_dotted_quad(b"10.0.0.255") == Some(v4n(10, 0, 0, 255)), "dotted quad value");
    let prefixes_ok = ["/", "/v1", "/a/b-c", "/a.b/c_d~e"];
    let prefixes_bad = ["", "v1", "/v1/", "//", "/a//b", "/a/../b", "/./x", "/..", "/a b", "/a?b", "/%2e", "/a#b"];
    for p in prefixes_ok.iter() {
        c.check(is_path_prefix(p.as_bytes()), &format!("prefix accepted {:?}", p));
    }
    for p in prefixes_bad.iter() {
        c.check(!is_path_prefix(p.as_bytes()), &format!("prefix refused {:?}", p));
    }
    // A literal private address on a public endpoint is refused at check time.
    let mut decl = OutboundDecl::new();
    let meta = match decl.add(Endpoint::new(b"meta", Scheme::Http, b"169.254.169.254", b"/").ok().unwrap()) {
        Ok(id) => id,
        Err(_) => panic!("add"),
    };
    c.check(decl.check_address(meta, false, v4n(169, 254, 169, 254) as u128).is_none(), "metadata literal refused");
    c.check(decl.add(Endpoint::new(b"meta", Scheme::Http, b"a.example", b"/").ok().unwrap()).is_err(), "duplicate endpoint name refused");
    c.check(Endpoint::new(b"Bad-Name", Scheme::Http, b"a.example", b"/").is_err(), "endpoint name refused");
    let e = Endpoint::new(b"x", Scheme::Http, b"a.example", b"/").ok().unwrap();
    c.check(e.clone().timeout_ms(50).is_err() && e.clone().timeout_ms(200000).is_err(), "timeout bounds");
    c.check(e.clone().max_response(0).is_err() && e.clone().max_response(1 << 27).is_err(), "max_response bounds");
    c.check(e.clone().retries(6).is_err() && e.clone().follow_redirects(6).is_err(), "retry/redirect bounds");
    c.check(e.clone().port(0).is_err(), "port 0 refused");
}

fn sample_decl() -> (OutboundDecl, cascabel_fetch::EndpointId) {
    let mut decl = OutboundDecl::new();
    let ep = Endpoint::https(b"payments", b"api.pay.example", b"/v1").ok().unwrap().allow(Method::Post);
    let id = match decl.add(ep) {
        Ok(id) => id,
        Err(_) => panic!("add"),
    };
    (decl, id)
}

/// The lines of a head (up to the blank line), split at CR LF.
fn head_lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == 13 && bytes[i + 1] == 10 {
            if i == start {
                break;
            }
            lines.push(bytes[start..i].to_vec());
            start = i + 2;
            i += 2;
            continue;
        }
        i += 1;
    }
    lines
}

fn check_requests(c: &mut Checks) {
    let (decl, id) = sample_decl();
    c.check(code(&decl.request(id, Method::Delete)) == "fetch.request.method_not_declared", "undeclared method refused");
    let b = decl.request(id, Method::Get).ok().unwrap();
    for seg in [&b""[..], b".", b".."] {
        c.check(code(&b.clone().segment(seg)) == "fetch.request.bad_segment", "dot or empty segment refused");
    }
    let r = b.clone().segment(b"a/../b?x#y\r\nHost: evil").ok().unwrap().finish();
    let t = r.target().to_vec();
    c.check(t == b"/v1/a%2F..%2Fb%3Fx%23y%0D%0AHost%3A%20evil".to_vec(), "segment percent-encoded");
    c.check(!t.iter().any(|&x| x == 13 || x == 10 || x == 32 || x == 35), "no CR LF SP # in target");
    for (n, v, want) in [
        (&b"X-Ok"[..], &b"fine"[..], "ok"),
        (b"X-Evil", b"a\r\nHost: evil", "fetch.request.bad_header_value"),
        (b"X-Evil", b"a\nb", "fetch.request.bad_header_value"),
        (b"X-Evil", b"a\x00b", "fetch.request.bad_header_value"),
        (b"X Evil", b"x", "fetch.request.bad_header_name"),
        (b"X-Evil:", b"x", "fetch.request.bad_header_name"),
        (b"", b"x", "fetch.request.bad_header_name"),
        (b"Host", b"evil.example", "fetch.request.reserved_header"),
        (b"content-LENGTH", b"0", "fetch.request.reserved_header"),
        (b"Transfer-Encoding", b"chunked", "fetch.request.reserved_header"),
        (b"Connection", b"keep-alive", "fetch.request.reserved_header"),
        (b"Content-Type", b"text/html", "fetch.request.reserved_header"),
    ] {
        c.check(code(&b.clone().header(n, v)) == want, &format!("header {:?}", String::from_utf8_lossy(n)));
    }
    c.check(code(&b.clone().body(ContentType::Json, b"{}".to_vec())) == "fetch.request.body_not_allowed", "GET body refused");
    c.check(code(&b.clone().idempotency_key(b"short")) == "fetch.request.bad_header_value", "short idempotency key refused");
    c.check(code(&b.clone().idempotency_key(b"has space in it")) == "fetch.request.bad_header_value", "idempotency key charset");
    // Golden request.
    let req = decl.request(id, Method::Post).ok().unwrap().segment(b"charges").ok().unwrap()
        .query(b"expand", b"customer items").header(b"Authorization", b"Bearer t0k").ok().unwrap()
        .idempotency_key(b"order-1234").ok().unwrap().body(ContentType::Json, b"{\"amount\":5}".to_vec()).ok().unwrap()
        .finish();
    let bytes = serialize(&req);
    let want = b"POST /v1/charges?expand=customer%20items HTTP/1.1\r\nHost: api.pay.example\r\nUser-Agent: cascabel-fetch\r\nAccept-Encoding: identity\r\nConnection: close\r\nAuthorization: Bearer t0k\r\nIdempotency-Key: order-1234\r\nContent-Type: application/json\r\nContent-Length: 12\r\n\r\n{\"amount\":5}";
    c.check(bytes == want.to_vec(), "golden serialized request");
    c.check(req.retry_safe() && req.needs_tls(), "POST with idempotency key is retry-safe; https needs TLS");
    // Non-default port and an empty body POST.
    let mut d2 = OutboundDecl::new();
    let id2 = match d2.add(Endpoint::new(b"local", Scheme::Http, b"127.0.0.1", b"/").ok().unwrap().port(8080).ok().unwrap().allow(Method::Post)) {
        Ok(i) => i,
        Err(_) => panic!(),
    };
    let r2 = d2.request(id2, Method::Post).ok().unwrap().finish();
    let s2 = serialize(&r2);
    c.check(s2.starts_with(b"POST / HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n"), "root target and explicit port");
    c.check(s2.ends_with(b"Content-Length: 0\r\n\r\n"), "empty POST has Content-Length: 0");
    // Fuzz: random segments, queries and header values never add a line.
    let mut rng = Rng(42);
    let mut lines_ok = true;
    for _ in 0..3000 {
        let mut b = decl.request(id, Method::Post).ok().unwrap();
        let mut added = 0;
        for _ in 0..rng.below(4) {
            let seg = { let n = (1 + rng.below(12)) as usize; rng.bytes(n) };
            if let Ok(nb) = b.clone().segment(&seg) {
                b = nb;
            }
        }
        for _ in 0..rng.below(3) {
            let k = { let n = (rng.below(8)) as usize; rng.bytes(n) };
            let v = { let n = (rng.below(8)) as usize; rng.bytes(n) };
            b = b.query(&k, &v);
        }
        for _ in 0..rng.below(4) {
            let mut name = { let n = (1 + rng.below(6)) as usize; rng.bytes(n) };
            if rng.below(2) == 0 {
                name = b"X-Test".to_vec();
            }
            let v = { let n = (rng.below(10)) as usize; rng.bytes(n) };
            if let Ok(nb) = b.clone().header(&name, &v) {
                b = nb;
                added += 1;
            }
        }
        let body = { let n = (rng.below(40)) as usize; rng.bytes(n) };
        b = b.body(ContentType::OctetStream, body).ok().unwrap();
        let bytes = serialize(&b.finish());
        let lines = head_lines(&bytes);
        // request line, Host, User-Agent, Accept-Encoding, Connection, app headers, Content-Type, Content-Length
        if lines.len() != 7 + added {
            lines_ok = false;
            break;
        }
        for line in lines.iter().skip(1) {
            match line.iter().position(|&x| x == 58) {
                Some(p) if p > 0 && line[..p].iter().all(|&x| cascabel_core::is_token_byte(x)) => {}
                _ => lines_ok = false,
            }
        }
    }
    c.check(lines_ok, "3,000 random requests: the head has exactly the expected lines");
}

fn ph(text: &[u8], method: Method, max: u64) -> &'static str {
    code(&parse_head(text, method, max))
}

fn check_heads(c: &mut Checks) {
    let cases: [(&[u8], &str); 31] = [
        (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n", "ok"),
        (b"HTTP/1.1 200\r\n\r\n", "ok"),
        (b"HTTP/1.0 200 OK\r\n\r\n", "ok"),
        (b"HTTP/1.1 101 Switching\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/1.1 100 Continue\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/1.1 600 Odd\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/2 200 OK\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/1.1 20 OK\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/1.1 200OK\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/1.1 200 O\x01K\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/1.1 200 OK\nContent-Length: 5\r\n\r\n", "fetch.response.bad_status_line"),
        (b"HTTP/1.1 200 OK\r\nA: b\nC: d\r\n\r\n", "fetch.response.bad_header_line"),
        (b"HTTP/1.1 200 OK\r\nA: b\r\n folded\r\n\r\n", "fetch.response.bad_header_line"),
        (b"HTTP/1.1 200 OK\r\nContent-Length : 5\r\n\r\n", "fetch.response.bad_header_line"),
        (b"HTTP/1.1 200 OK\r\n: x\r\n\r\n", "fetch.response.bad_header_line"),
        (b"HTTP/1.1 200 OK\r\nNoColon\r\n\r\n", "fetch.response.bad_header_line"),
        (b"HTTP/1.1 200 OK\r\nA: b\x00c\r\n\r\n", "fetch.response.bad_header_line"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n", "fetch.response.conflicting_framing"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n", "fetch.response.conflicting_framing"),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\ntransfer-encoding: chunked\r\n\r\n", "fetch.response.conflicting_framing"),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n", "fetch.response.bad_transfer_encoding"),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: identity\r\n\r\n", "fetch.response.bad_transfer_encoding"),
        (b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", "fetch.response.bad_transfer_encoding"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: +5\r\n\r\n", "fetch.response.bad_content_length"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n", "fetch.response.bad_content_length"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 5, 5\r\n\r\n", "fetch.response.bad_content_length"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 0x10\r\n\r\n", "fetch.response.bad_content_length"),
        (b"HTTP/1.1 200 OK\r\nContent-Length:\r\n\r\n", "fetch.response.bad_content_length"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 2000000\r\n\r\n", "fetch.response.too_large"),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n", "ok"),
        (b"HTTP/1.1 200 OK\r\nX:   padded value \t \r\n\r\n", "ok"),
    ];
    for (text, want) in cases.iter() {
        let got = ph(text, Method::Get, 1 << 20);
        c.check(got == *want, &format!("head {:?}: {} (wanted {})", String::from_utf8_lossy(text), got, want));
    }
    let mut many = b"HTTP/1.1 200 OK\r\n".to_vec();
    for i in 0..101 {
        many.extend_from_slice(format!("X-{}: v\r\n", i).as_bytes());
    }
    many.extend_from_slice(b"\r\n");
    c.check(ph(&many, Method::Get, 100) == "fetch.response.too_many_headers", "101 headers refused");
    let mut huge = b"HTTP/1.1 200 OK\r\nX: ".to_vec();
    huge.extend(std::iter::repeat(b'a').take(17000));
    huge.extend_from_slice(b"\r\n\r\n");
    c.check(ph(&huge, Method::Get, 100) == "fetch.response.head_too_large", "17 KB head refused");
    // Framing decisions.
    let f = |t: &[u8], m: Method| match parse_head(t, m, 1 << 20) {
        Ok(h) => match h.framing() {
            Framing::Empty => 0,
            Framing::Length(n) => 1000 + n as i64,
            Framing::Chunked => 2,
            Framing::UntilClose => 3,
        },
        Err(_) => -1,
    };
    c.check(f(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n", Method::Head) == 0, "HEAD has no body");
    c.check(f(b"HTTP/1.1 204 No Content\r\n\r\n", Method::Get) == 0, "204 has no body");
    c.check(f(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 9\r\n\r\n", Method::Get) == 0, "304 has no body");
    c.check(f(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n", Method::Get) == 1007, "length framing");
    c.check(f(b"HTTP/1.1 200 OK\r\ntransfer-encoding: CHUNKED\r\n\r\n", Method::Get) == 2, "chunked framing");
    c.check(f(b"HTTP/1.1 200 OK\r\n\r\n", Method::Get) == 3, "close-delimited framing");
    c.check(f(b"HTTP/1.1 204 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n", Method::Head) == -1, "conflict refused even without a body");
    match parse_head(b"HTTP/1.1 302 Found\r\nLocation: /v1/x\r\nX-UP: Mixed\r\n\r\n", Method::Get, 10) {
        Ok(h) => {
            c.check(h.status() == 302 && h.header(b"location") == Some(&b"/v1/x"[..]), "status and header lookup");
            c.check(h.header(b"x-up") == Some(&b"Mixed"[..]), "names lowercased, values kept");
        }
        Err(_) => c.check(false, "302 head"),
    }
}

/// Feeds `input` to a reader in pieces chosen by `rng`; the body, or the error code.
fn decode(framing: Framing, max: u64, input: &[u8], rng: &mut Rng) -> Result<(Vec<u8>, usize), &'static str> {
    let mut r = BodyReader::new(framing, max);
    let mut out = Vec::new();
    let mut at = 0;
    while at < input.len() {
        let n = 1 + rng.below(9) as usize;
        let end = std::cmp::min(input.len(), at + n);
        match r.feed(&input[at..end], &mut out) {
            Ok(Feed::Done(k)) => return Ok((out, at + k)),
            Ok(Feed::More) => {}
            Err(e) => return Err(e.code()),
        }
        at = end;
    }
    match r.at_eof() {
        Ok(()) => Ok((out, input.len())),
        Err(e) => Err(e.code()),
    }
}

fn chunked(body: &[u8], rng: &mut Rng, upper: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let n = std::cmp::min(body.len() - at, 1 + rng.below(40) as usize);
        let size = if upper { format!("{:X}", n) } else { format!("{:x}", n) };
        out.extend_from_slice(size.as_bytes());
        if rng.below(4) == 0 {
            out.extend_from_slice(b";ext=\"v\"");
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&body[at..at + n]);
        out.extend_from_slice(b"\r\n");
        at += n;
    }
    out.extend_from_slice(b"0\r\n");
    if rng.below(3) == 0 {
        out.extend_from_slice(b"X-Trailer: yes\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

fn check_bodies(c: &mut Checks) {
    let mut rng = Rng(7);
    let ch = Framing::Chunked;
    let d = |t: &[u8], rng: &mut Rng| decode(Framing::Chunked, 64, t, rng);
    c.check(d(b"5\r\nhello\r\n0\r\n\r\n", &mut rng) == Ok((b"hello".to_vec(), 15)), "basic chunked");
    c.check(d(b"A\r\n0123456789\r\n0\r\n\r\n", &mut rng).map(|x| x.0) == Ok(b"0123456789".to_vec()), "upper-case size");
    c.check(d(b"3;a=b;c\r\nabc\r\n0\r\nT: v\r\nU: w\r\n\r\n", &mut rng).map(|x| x.0) == Ok(b"abc".to_vec()), "extensions and trailers");
    c.check(d(b"0\r\n\r\nEXTRA", &mut rng) == Ok((Vec::new(), 5)), "Done before trailing bytes");
    for (t, want) in [
        (&b"0x5\r\nhello\r\n0\r\n\r\n"[..], "fetch.response.bad_chunk"),
        (b"5\nhello\r\n0\r\n\r\n", "fetch.response.bad_chunk"),
        (b"5\r\nhelloX\r\n0\r\n\r\n", "fetch.response.bad_chunk"),
        (b"5\r\nhello\n0\r\n\r\n", "fetch.response.bad_chunk"),
        (b" 5\r\nhello\r\n0\r\n\r\n", "fetch.response.bad_chunk"),
        (b"5 \r\nhello\r\n0\r\n\r\n", "fetch.response.bad_chunk"),
        (b"\r\n", "fetch.response.bad_chunk"),
        (b"-1\r\n", "fetch.response.bad_chunk"),
        (b"00000000000000001\r\nx\r\n0\r\n\r\n", "fetch.response.bad_chunk"),
        (b"FFFFFFFFFFFFFFFF\r\n", "fetch.response.too_large"),
        (b"41\r\n", "fetch.response.too_large"),
        (b"5\r\nhel", "fetch.response.truncated"),
        (b"5\r\nhello\r\n", "fetch.response.truncated"),
        (b"3;\x01\r\nabc\r\n0\r\n\r\n", "fetch.response.bad_chunk"),
        (b"0\r\nBad Trailer\r\n\r\n", "fetch.response.bad_chunk"),
    ] {
        let got = d(t, &mut rng);
        let g = match &got {
            Ok(_) => "ok",
            Err(e) => *e,
        };
        c.check(g == want, &format!("chunked {:?}: {}", String::from_utf8_lossy(t), g));
    }
    // A failed reader stays failed.
    let mut r = BodyReader::new(ch, 64);
    let mut out = Vec::new();
    let _ = r.feed(b"zz", &mut out);
    c.check(r.feed(b"5\r\nhello\r\n0\r\n\r\n", &mut out).is_err() && r.at_eof().is_err(), "failure is sticky");
    // Length framing.
    c.check(decode(Framing::Length(5), 10, b"hello", &mut rng) == Ok((b"hello".to_vec(), 5)), "length body");
    c.check(decode(Framing::Length(5), 10, b"hel", &mut rng) == Err("fetch.response.truncated"), "short length body");
    c.check(decode(Framing::Length(2), 10, b"okHTTP", &mut rng) == Ok((b"ok".to_vec(), 2)), "length stops at its end");
    c.check(decode(Framing::UntilClose, 4, b"abcd", &mut rng) == Ok((b"abcd".to_vec(), 4)), "close-delimited at limit");
    c.check(decode(Framing::UntilClose, 4, b"abcde", &mut rng) == Err("fetch.response.too_large"), "close-delimited over limit");
    c.check(decode(Framing::Empty, 4, b"", &mut rng) == Ok((Vec::new(), 0)), "empty body");
    // Random round trips, fed in random pieces.
    let mut all = true;
    for i in 0..3000 {
        let body = { let n = (rng.below(300)) as usize; rng.bytes(n) };
        let enc = chunked(&body, &mut rng, i % 2 == 0);
        match decode(Framing::Chunked, 1 << 20, &enc, &mut rng) {
            Ok((b, k)) if b == body && k == enc.len() => {}
            _ => {
                all = false;
                println!("round trip failed for {:?}", String::from_utf8_lossy(&enc));
                break;
            }
        }
    }
    c.check(all, "3,000 random chunked bodies decode to themselves, fed in random pieces");
    // Limits hold whatever the input.
    let mut bounded = true;
    for _ in 0..3000 {
        let junk = { let n = (rng.below(200)) as usize; rng.bytes(n) };
        let mut r = BodyReader::new(Framing::Chunked, 16);
        let mut out = Vec::new();
        let _ = r.feed(&junk, &mut out);
        if out.len() > 16 || out.len() > junk.len() {
            bounded = false;
        }
    }
    c.check(bounded, "3,000 random inputs: never more than max or input bytes out");
}

fn check_redirects(c: &mut Checks) {
    let mut decl = OutboundDecl::new();
    let api = match decl.add(Endpoint::https(b"api", b"api.pay.example", b"/v1").ok().unwrap().allow(Method::Post).follow_redirects(3).ok().unwrap()) {
        Ok(i) => i,
        Err(_) => panic!(),
    };
    let files = match decl.add(Endpoint::https(b"files", b"files.pay.example", b"/dl").ok().unwrap()) {
        Ok(i) => i,
        Err(_) => panic!(),
    };
    let off = match decl.add(Endpoint::https(b"off", b"off.example", b"/").ok().unwrap()) {
        Ok(i) => i,
        Err(_) => panic!(),
    };
    let r = |loc: &[u8], status: u16, m: Method| match resolve_redirect(&decl, api, m, status, loc) {
        Ok(r) => format!("{}:{}", r.endpoint().index(), String::from_utf8_lossy(r.target())),
        Err(e) => String::from(e.code()),
    };
    c.check(r(b"/v1/next", 302, Method::Get) == "0:/v1/next", "relative redirect under prefix");
    c.check(r(b"/v1", 302, Method::Get) == "0:/v1", "redirect to the prefix itself");
    c.check(r(b"/v1/a?b=c#frag", 302, Method::Get) == "0:/v1/a?b=c", "fragment dropped");
    c.check(r(b"HTTPS://FILES.PAY.EXAMPLE/dl/x", 302, Method::Get) == "1:/dl/x", "absolute redirect to another declared endpoint");
    c.check(r(b"https://files.pay.example:443/dl/x", 307, Method::Get) == "1:/dl/x", "explicit default port");
    for (loc, why) in [
        (&b"http://169.254.169.254/latest/meta-data"[..], "metadata"),
        (b"https://evil.example/v1/x", "undeclared host"),
        (b"//evil.example/v1/x", "network-path reference"),
        (b"http://api.pay.example/v1/x", "https to http downgrade"),
        (b"https://api.pay.example:8443/v1/x", "other port"),
        (b"/admin", "outside the prefix"),
        (b"/v1x", "prefix without a boundary"),
        (b"/v1/../admin", "dot-dot"),
        (b"/v1/%2e%2e/admin", "encoded dot-dot"),
        (b"/v1/%2E%2E/admin", "encoded dot-dot upper"),
        (b"/v1/a b", "space"),
        (b"/v1/a\r\nX: y", "CRLF"),
        (b"javascript:alert(1)", "other scheme"),
        (b"https://api.pay.example@evil.example/v1", "userinfo"),
        (b"https://api.pay.example", "no path"),
        (b"https://2130706433/v1", "decimal IP"),
        (b"", "empty"),
    ] {
        c.check(r(loc, 302, Method::Get) == "fetch.redirect.not_declared", &format!("redirect refused: {}", why));
    }
    c.check(r(b"/v1/x", 303, Method::Post) == "0:/v1/x", "303 after POST becomes GET");
    c.check(r(b"https://files.pay.example/dl/x", 307, Method::Post) == "fetch.redirect.not_declared", "307 keeps POST; target must allow it");
    let o = match resolve_redirect(&decl, off, Method::Get, 302, b"/x") {
        Ok(_) => "ok",
        Err(e) => e.code(),
    };
    c.check(o == "fetch.redirect.off", "redirects off by default");
    c.check(backoff_ms(1) == 200 && backoff_ms(2) == 400 && backoff_ms(30) == 5000, "backoff schedule");
}

fn webhook_decl(with_id: bool) -> WebhookDecl {
    let d = WebhookDecl::new(b"pay_events", b"Pay-Signature", b"Pay-Timestamp", 300).ok().unwrap();
    if with_id { d.with_id_header(b"Pay-Id").ok().unwrap() } else { d }
}

fn check_webhooks(c: &mut Checks) {
    let key = b"whsec-test-key-0123456789";
    let body = b"{\"event\":\"paid\"}".to_vec();
    let decl = webhook_decl(false);
    let s = sign(&decl, &Hmac::new(key), b"", 1700000000, &body);
    c.check(s.signature() == b"858f9d489c52582bcb02aadf08ced6b52a566a0db87f81c7da7a8d2e5ac56bcd", "signature matches Python hmac");
    c.check(s.timestamp() == b"1700000000", "timestamp text");
    let decl_id = webhook_decl(true);
    let s2 = sign(&decl_id, &Hmac::new(key), b"msg_1", 1700000000, &body);
    c.check(s2.signature() == b"5990fc0bbad4b19c36f56137d4cd63ccb4f0e34c060ad83c91fe3ce38001cac5", "id-signed matches Python hmac");
    let now = 1700000100;
    let v = |d: &WebhookDecl, g: &mut ReplayGuard, sig: &[u8], ts: &[u8], id: &[u8], b: &[u8], now: u64| {
        verify(d, &Hmac::new(key), g, sig, ts, id, Body::new(b.to_vec()), now)
    };
    let mut g = ReplayGuard::new(100);
    let ok = v(&decl, &mut g, s.signature(), s.timestamp(), b"", &body, now);
    match &ok {
        Ok(vf) => c.check(vf.body() == body.as_slice() && vf.timestamp() == 1700000000 && vf.webhook() == b"pay_events", "verified body is the raw body"),
        Err(e) => c.check(false, &format!("verify: {}", e.code())),
    }
    c.check(wcode(&v(&decl, &mut g, s.signature(), s.timestamp(), b"", &body, now)) == "webhook.verify.replayed", "replay refused");
    // Every one-byte change of body, signature and timestamp is refused.
    let mut all = true;
    for i in 0..body.len() {
        for delta in [1u8, 128] {
            let mut b = body.clone();
            b[i] ^= delta;
            let mut g = ReplayGuard::new(10);
            if v(&decl, &mut g, s.signature(), s.timestamp(), b"", &b, now).is_ok() {
                all = false;
            }
        }
    }
    for i in 0..s.signature().len() {
        let mut sig = s.signature().to_vec();
        sig[i] = if sig[i] == b'0' { b'1' } else { b'0' };
        let mut g = ReplayGuard::new(10);
        if v(&decl, &mut g, &sig, s.timestamp(), b"", &body, now).is_ok() {
            all = false;
        }
    }
    let mut g = ReplayGuard::new(10);
    if v(&decl, &mut g, s.signature(), b"1700000001", b"", &body, now).is_ok() {
        all = false;
    }
    c.check(all, "every one-byte tamper of body, signature or timestamp is refused");
    let upper = String::from_utf8_lossy(s.signature()).to_uppercase();
    let mut g = ReplayGuard::new(10);
    c.check(wcode(&v(&decl, &mut g, upper.as_bytes(), s.timestamp(), b"", &body, now)) == "webhook.verify.bad_signature", "upper-case hex refused");
    let mut g = ReplayGuard::new(10);
    c.check(wcode(&v(&decl, &mut g, b"", s.timestamp(), b"", &body, now)) == "webhook.verify.missing_signature", "missing signature");
    c.check(wcode(&v(&decl, &mut g, s.signature(), b"", b"", &body, now)) == "webhook.verify.missing_timestamp", "missing timestamp");
    c.check(wcode(&v(&decl, &mut g, s.signature(), b"17e8", b"", &body, now)) == "webhook.verify.bad_timestamp", "bad timestamp");
    // Window edges: exactly the tolerance passes, one more second does not, either way.
    for (t, want) in [(1700000000u64 + 300, "ok"), (1700000000 + 301, "webhook.verify.stale"), (1700000000 - 300, "ok"), (1700000000 - 301, "webhook.verify.stale")] {
        let mut g = ReplayGuard::new(10);
        c.check(wcode(&v(&decl, &mut g, s.signature(), s.timestamp(), b"", &body, t)) == want, &format!("window at now={}", t));
    }
    // Id scheme.
    let mut g = ReplayGuard::new(10);
    c.check(wcode(&v(&decl_id, &mut g, s2.signature(), s2.timestamp(), b"msg_1", &body, now)) == "ok", "id scheme verifies");
    let mut g = ReplayGuard::new(10);
    c.check(wcode(&v(&decl_id, &mut g, s2.signature(), s2.timestamp(), b"msg_2", &body, now)) == "webhook.verify.bad_signature", "id tamper refused");
    c.check(wcode(&v(&decl_id, &mut g, s2.signature(), s2.timestamp(), b"", &body, now)) == "webhook.verify.missing_id", "missing id");
    c.check(wcode(&v(&decl_id, &mut g, s2.signature(), s2.timestamp(), b"a b", &body, now)) == "webhook.verify.bad_id", "bad id");
    // Body limit.
    let small = webhook_decl(false).max_body(4).ok().unwrap();
    let mut g = ReplayGuard::new(10);
    let e = v(&small, &mut g, s.signature(), s.timestamp(), b"", &body, now);
    c.check(wcode(&e) == "webhook.verify.body_too_large" && e.err().map(|x| x.status()) == Some(413), "oversized body: 413");
    // The guard: full of live entries refuses; once they expire, it admits again.
    let mut g = ReplayGuard::new(2);
    let keyh = Hmac::new(key);
    let mut codes = Vec::new();
    for i in 0..3u64 {
        let b = format!("{{\"n\":{}}}", i).into_bytes();
        let s = sign(&decl, &keyh, b"", 1700000000, &b);
        codes.push(wcode(&verify(&decl, &keyh, &mut g, s.signature(), s.timestamp(), b"", Body::new(b), now)));
    }
    c.check(codes == vec!["ok", "ok", "webhook.verify.replay_cache_full"], "full guard refuses (fails closed)");
    let b = b"{\"n\":9}".to_vec();
    let later = 1700000000 + 1000;
    let s3 = sign(&decl, &keyh, b"", later, &b);
    c.check(wcode(&verify(&decl, &keyh, &mut g, s3.signature(), s3.timestamp(), b"", Body::new(b), later)) == "ok" && g.len() == 1, "expired entries are dropped");
    // Declarations.
    c.check(WebhookDecl::new(b"x", b"Sig", b"Ts", 0).is_err() && WebhookDecl::new(b"x", b"Sig", b"Ts", 901).is_err(), "tolerance bounds");
    c.check(WebhookDecl::new(b"x", b"Sig Name", b"Ts", 60).is_err(), "header name must be a token");
    c.check(retry_delay(1) == Some(10) && retry_delay(7) == Some(43200) && retry_delay(8).is_none(), "delivery retry schedule");
    // Inbound helper: header names compared ignoring case.
    let ilog = Arc::new(cascabel_fetch_shell::MemoryLog::new());
    let inbound = Inbound::new(webhook_decl(false), Hmac::new(key)).logging(3, ilog.clone());
    let headers = vec![
        (b"PAY-SIGNATURE".to_vec(), s.signature().to_vec()),
        (b"pay-timestamp".to_vec(), s.timestamp().to_vec()),
    ];
    c.check(inbound.verify(&headers, Body::new(body.clone()), now).is_ok(), "Inbound finds headers in any case");
    c.check(wcode(&inbound.verify(&headers, Body::new(body.clone()), now)) == "webhook.verify.replayed", "Inbound keeps its guard");
    let ev = ilog.events();
    c.check(ev.len() == 2 && ev[0] == cascabel_fetch_shell::FetchEvent::WebhookVerified { webhook: 3 }
        && matches!(ev[1], cascabel_fetch_shell::FetchEvent::WebhookRefused { webhook: 3, code: "webhook.verify.replayed", status: _ }),
        "Inbound logs verified and refused, by index and code only");
}

fn check_codes(c: &mut Checks) {
    let all = [
        FetchError::BadName, FetchError::BadHost, FetchError::BadPathPrefix, FetchError::BadPort, FetchError::BadLimit,
        FetchError::DuplicateEndpoint, FetchError::TooManyEndpoints, FetchError::UnknownEndpoint,
        FetchError::MethodNotDeclared, FetchError::BadSegment, FetchError::BadHeaderName, FetchError::ReservedHeader,
        FetchError::BadHeaderValue, FetchError::TooManyHeaders, FetchError::BodyNotAllowed, FetchError::RequestTooLarge,
        FetchError::NoAddress, FetchError::AddressRefused, FetchError::TlsUnavailable, FetchError::ConnectFailed,
        FetchError::Timeout, FetchError::Io, FetchError::HeadTooLarge, FetchError::BadStatusLine, FetchError::BadHeaderLine,
        FetchError::TooManyResponseHeaders, FetchError::ConflictingFraming, FetchError::BadContentLength,
        FetchError::BadTransferEncoding, FetchError::BadChunk, FetchError::ResponseTooLarge, FetchError::Truncated,
        FetchError::TrailingBytes, FetchError::BadJson, FetchError::RedirectsOff, FetchError::RedirectNotDeclared,
        FetchError::TooManyRedirects,
    ];
    let wall = [
        WebhookError::BadName, WebhookError::BadHeaderName, WebhookError::BadTolerance, WebhookError::BadLimit,
        WebhookError::MissingSignature, WebhookError::MissingTimestamp, WebhookError::MissingId, WebhookError::BadId,
        WebhookError::BadTimestamp, WebhookError::Stale, WebhookError::BodyTooLarge, WebhookError::BadSignature,
        WebhookError::Replayed, WebhookError::ReplayCacheFull,
    ];
    let mut codes: Vec<&str> = all.iter().map(|e| e.code()).collect();
    codes.extend(wall.iter().map(|e| e.code()));
    let well_formed = codes.iter().all(|s| {
        let parts: Vec<&str> = s.split('.').collect();
        parts.len() == 3 && (parts[0] == "fetch" || parts[0] == "webhook")
            && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
    });
    let mut sorted = codes.clone();
    sorted.sort();
    sorted.dedup();
    c.check(well_formed, "every code is <lib>.<area>.<reason>");
    c.check(sorted.len() == codes.len(), "codes are distinct");
}

fn check_describe(c: &mut Checks) {
    let (mut decl, _) = sample_decl();
    let hooks = match decl.add(Endpoint::https(b"partner_hooks", b"hooks.partner.example", b"/in").ok().unwrap().allow(Method::Post).internal()) {
        Ok(i) => i,
        Err(_) => panic!(),
    };
    let inbound = webhook_decl(true);
    let out = OutboundHook { scheme: webhook_decl(false), endpoint: hooks, key: Hmac::new(b"k") };
    let md = describe_markdown(&decl, &[&inbound], &[&out]);
    c.check(md.contains("| payments | https://api.pay.example/v1 | GET POST | 10000 ms | 1048576 B | 0 | off | public only |"), "describe: endpoint row");
    c.check(md.contains("**INTERNAL: private ranges allowed**"), "describe: internal is loud");
    c.check(md.contains("| pay_events | pay-signature | pay-timestamp | pay-id | HMAC-SHA-256 hex of `id.timestamp.body` | 300 s | 1048576 B |"), "describe: webhook row");
    let js = describe_json(&decl, &[&inbound], &[&out]);
    match cascabel_json::decode(&js) {
        Ok(cascabel_json::Json::Object(members)) => {
            let keys: Vec<String> = members.iter().map(|m| String::from_utf8_lossy(&m.key).into_owned()).collect();
            c.check(keys == vec!["outbound", "webhooks_inbound", "webhooks_outbound"], "describe: JSON keys");
        }
        _ => c.check(false, "describe: JSON decodes"),
    }
    let text = String::from_utf8_lossy(&js).into_owned();
    c.check(text.contains("\"url\":\"https://api.pay.example/v1\"") && text.contains("\"internal\":true"), "describe: JSON fields");
}

// ---------------------------------------------------------------------------
// The live sink
// ---------------------------------------------------------------------------

struct Sink {
    port: u16,
    requests: Arc<Mutex<Vec<Vec<u8>>>>,
}

fn read_request(s: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let _ = s.set_read_timeout(Some(Duration::from_millis(2000)));
    loop {
        if let Some(end) = cascabel_fetch::head_end(&buf) {
            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
            let mut len = 0;
            for line in head.split("\r\n") {
                if let Some(v) = line.strip_prefix("content-length: ") {
                    len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
            if buf.len() >= end + len {
                return buf;
            }
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return buf,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

fn path_of(req: &[u8]) -> String {
    let line = req.split(|&b| b == b'\r').next().unwrap_or(&[]);
    let text = String::from_utf8_lossy(line).into_owned();
    text.split(' ').nth(1).unwrap_or("").to_string()
}

fn header_of(req: &[u8], name: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(req).into_owned();
    for line in text.split("\r\n") {
        if let Some(p) = line.find(':') {
            if line[..p].eq_ignore_ascii_case(name) {
                return line[p + 1..].trim().as_bytes().to_vec();
            }
        }
    }
    Vec::new()
}

fn body_of(req: &[u8]) -> Vec<u8> {
    match cascabel_fetch::head_end(req) {
        Some(e) => req[e..].to_vec(),
        None => Vec::new(),
    }
}

fn serve(mut s: TcpStream, requests: Arc<Mutex<Vec<Vec<u8>>>>, flaky: Arc<Mutex<u32>>, inbound: Arc<Inbound>) {
    let req = read_request(&mut s);
    if let Ok(mut r) = requests.lock() {
        r.push(req.clone());
    }
    let path = path_of(&req);
    let w = |s: &mut TcpStream, b: &[u8]| {
        let _ = s.write_all(b);
    };
    match path.as_str() {
        "/v1/ok" => w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}"),
        "/v1/chunked" => w(&mut s, b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;x=y\r\npedia\r\nE\r\n in\r\n\r\nchunks.\r\n0\r\nT: 1\r\n\r\n"),
        "/v1/big" => w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 2000000\r\n\r\n"),
        "/v1/bigclose" => {
            w(&mut s, b"HTTP/1.1 200 OK\r\n\r\n");
            let block = vec![b'x'; 65536];
            for _ in 0..40 {
                if s.write_all(&block).is_err() {
                    break;
                }
            }
        }
        "/v1/bigchunk" => w(&mut s, b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1FFFFF\r\n"),
        "/v1/slow" => {
            w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n");
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(150));
                if s.write_all(b"x").is_err() {
                    break;
                }
            }
        }
        "/v1/stall" => std::thread::sleep(Duration::from_millis(2500)),
        "/v1/slowhead" => {
            for b in b"HTTP/1.1 200 OK\r\n".iter() {
                std::thread::sleep(Duration::from_millis(100));
                if s.write_all(&[*b]).is_err() {
                    break;
                }
            }
        }
        "/v1/malformed" => w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello!"),
        "/v1/smuggle" => w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
        "/v1/folded" => w(&mut s, b"HTTP/1.1 200 OK\r\nX: a\r\n b\r\nContent-Length: 0\r\n\r\n"),
        "/v1/garbage" => w(&mut s, b"\x00\x01\x02 not http at all\r\n\r\n"),
        "/v1/truncated" => w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhello"),
        "/v1/trailing" => w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokHTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"),
        "/v1/redirect-out" => w(&mut s, b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nContent-Length: 0\r\n\r\n"),
        "/v1/redirect-in" => w(&mut s, b"HTTP/1.1 302 Found\r\nLocation: /v1/ok\r\nContent-Length: 0\r\n\r\n"),
        "/v1/redirect-loop" => w(&mut s, b"HTTP/1.1 302 Found\r\nLocation: /v1/redirect-loop\r\nContent-Length: 0\r\n\r\n"),
        "/v1/flaky" => {
            let n = match flaky.lock() {
                Ok(mut f) => {
                    *f += 1;
                    *f
                }
                Err(_) => 0,
            };
            if n <= 2 {
                w(&mut s, b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n");
            } else {
                w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        }
        "/v1/echo" => {
            let mut out = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", req.len()).into_bytes();
            out.extend_from_slice(&req);
            w(&mut s, &out);
        }
        "/hooks/in" | "/hooks/bad" => {
            let first = match flaky.lock() {
                Ok(mut f) => {
                    *f += 1;
                    *f == 1
                }
                Err(_) => false,
            };
            if path == "/hooks/bad" {
                w(&mut s, b"HTTP/1.1 400 Bad\r\nContent-Length: 0\r\n\r\n");
            } else if first {
                w(&mut s, b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n");
            } else {
                let headers = vec![
                    (b"pay-signature".to_vec(), header_of(&req, "pay-signature")),
                    (b"pay-timestamp".to_vec(), header_of(&req, "pay-timestamp")),
                    (b"pay-id".to_vec(), header_of(&req, "pay-id")),
                ];
                match inbound.verify(&headers, Body::new(body_of(&req)), cascabel_fetch_shell::unix_now()) {
                    Ok(_) => w(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"),
                    Err(e) => w(&mut s, format!("HTTP/1.1 {} No\r\nContent-Length: 0\r\n\r\n", e.status()).as_bytes()),
                }
            }
        }
        _ => w(&mut s, b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
    }
}

/// The ports a live check may bind: `CASCABEL_TEST_PORTS=LO-HI` (inclusive) on a shared host,
/// else the default range.
fn port_range(lo: u16, hi: u16) -> (u16, u16) {
    let text = match std::env::var("CASCABEL_TEST_PORTS") {
        Ok(t) => t,
        Err(_) => return (lo, hi),
    };
    let mut parts = text.split('-');
    let a = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    let b = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    match (a, b) {
        (Some(a), Some(b)) if a <= b => (a, b),
        _ => (lo, hi),
    }
}

fn start_sink(flaky: Arc<Mutex<u32>>, inbound: Arc<Inbound>) -> Sink {
    let (lo, hi) = port_range(4900, 5299);
    let mut port = lo;
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => break l,
            Err(_) => {
                port += 1;
                if port > hi {
                    panic!("no free port in the test range (CASCABEL_TEST_PORTS)");
                }
            }
        }
    };
    let requests: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let r2 = requests.clone();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            if let Ok(s) = s {
                let r3 = r2.clone();
                let f = flaky.clone();
                let i = inbound.clone();
                std::thread::spawn(move || serve(s, r3, f, i));
            }
        }
    });
    Sink { port, requests }
}

/// A connector that claims to make `https` connections but hands back a plain socket: the
/// client must still refuse to write an `https` request to it.
struct LyingTls;

impl Connector for LyingTls {
    fn provides_tls(&self) -> bool {
        true
    }
    fn connect(&self, addr: &cascabel_fetch::CheckedAddr, n: &[u8], _secure: bool, t: Duration) -> Result<Box<dyn Conn>, FetchError> {
        PlainTcp.connect(addr, n, false, t)
    }
}

/// How many requests with any bytes the sink has received.
fn count(s: &Sink) -> usize {
    match s.requests.lock() {
        Ok(r) => r.iter().filter(|q| !q.is_empty()).count(),
        Err(_) => 0,
    }
}

fn check_live(c: &mut Checks) {
    let key = b"whsec-live-key-abcdef";
    let inbound = Arc::new(Inbound::new(webhook_decl(true), Hmac::new(key)));
    let flaky = Arc::new(Mutex::new(0u32));
    let sink = start_sink(flaky.clone(), inbound.clone());
    let port = sink.port;
    println!("live sink on 127.0.0.1:{}", port);
    let mut decl = OutboundDecl::new();
    let ep = Endpoint::new(b"sink", Scheme::Http, b"127.0.0.1", b"/v1").ok().unwrap().port(port).ok().unwrap()
        .allow(Method::Post).internal().timeout_ms(1000).ok().unwrap().retries(2).ok().unwrap()
        .follow_redirects(3).ok().unwrap();
    let sink_id = match decl.add(ep) { Ok(i) => i, Err(_) => panic!() };
    let noredir = match decl.add(Endpoint::new(b"sink_plain", Scheme::Http, b"127.0.0.1", b"/v1").ok().unwrap().port(port).ok().unwrap().internal()) { Ok(i) => i, Err(_) => panic!() };
    let public = match decl.add(Endpoint::new(b"public_api", Scheme::Http, b"api.pay.example", b"/v1").ok().unwrap().port(port).ok().unwrap()) { Ok(i) => i, Err(_) => panic!() };
    let rebind = match decl.add(Endpoint::new(b"rebind", Scheme::Http, b"rebind.example", b"/v1").ok().unwrap().port(port).ok().unwrap()) { Ok(i) => i, Err(_) => panic!() };
    let literal = match decl.add(Endpoint::new(b"literal", Scheme::Http, b"127.0.0.1", b"/v1").ok().unwrap().port(port).ok().unwrap()) { Ok(i) => i, Err(_) => panic!() };
    let secure = match decl.add(Endpoint::new(b"secure", Scheme::Https, b"127.0.0.1", b"/v1").ok().unwrap().port(port).ok().unwrap().internal()) { Ok(i) => i, Err(_) => panic!() };
    let hooks = match decl.add(Endpoint::new(b"hooks", Scheme::Http, b"127.0.0.1", b"/hooks").ok().unwrap().port(port).ok().unwrap().allow(Method::Post).internal()) { Ok(i) => i, Err(_) => panic!() };
    let resolver = StaticResolver::new()
        .add("api.pay.example", vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))])
        .add("rebind.example", vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7))]);
    let flog = Arc::new(cascabel_fetch_shell::MemoryLog::new());
    let client = Client::with(decl.clone(), Box::new(PlainTcp), Box::new(resolver)).logging(flog.clone());
    let get = |id, seg: &str| client.request(id, Method::Get).ok().unwrap().segment(seg.as_bytes()).ok().unwrap().finish();

    match client.send(get(sink_id, "ok")) {
        Ok(r) => {
            let j = r.json();
            c.live(r.status == 200 && r.body == b"{\"ok\":true}".to_vec() && j.is_ok(), "GET 200 with a JSON body");
        }
        Err(e) => c.live(false, &format!("GET ok: {}", e.code())),
    }
    match client.send(get(sink_id, "chunked")) {
        Ok(r) => c.live(r.body == b"Wikipedia in\r\n\r\nchunks.".to_vec(), "chunked response with extensions and trailers"),
        Err(e) => c.live(false, &format!("chunked: {}", e.code())),
    }
    let cases = [
        ("big", "fetch.response.too_large", "declared Content-Length over max_response"),
        ("bigclose", "fetch.response.too_large", "close-delimited body over max_response"),
        ("bigchunk", "fetch.response.too_large", "chunk size over max_response"),
        ("slow", "fetch.net.timeout", "slow body (a byte every 150 ms) hits the 1 s deadline"),
        ("slowhead", "fetch.net.timeout", "slow head hits the deadline"),
        ("malformed", "fetch.response.conflicting_framing", "two Content-Lengths"),
        ("smuggle", "fetch.response.conflicting_framing", "Content-Length with Transfer-Encoding"),
        ("folded", "fetch.response.bad_header_line", "obs-fold"),
        ("garbage", "fetch.response.bad_status_line", "not HTTP"),
        ("truncated", "fetch.response.truncated", "body shorter than Content-Length"),
        ("trailing", "fetch.response.trailing_bytes", "bytes after the body"),
        ("redirect-out", "fetch.redirect.not_declared", "redirect to the metadata address"),
        ("redirect-loop", "fetch.redirect.too_many", "redirect loop stops"),
    ];
    for (seg, want, what) in cases.iter() {
        let started = Instant::now();
        let got = code(&client.send(get(sink_id, seg)));
        let quick = started.elapsed() < Duration::from_millis(5000);
        c.live(got == *want && quick, &format!("{}: {}", what, got));
    }
    let before = count(&sink);
    let got = code(&client.send(get(sink_id, "stall")));
    c.live(got == "fetch.net.timeout" && count(&sink) == before + 3, &format!("no answer: timeout, retried twice (GET is idempotent): {}", got));
    match client.send(get(sink_id, "redirect-in")) {
        Ok(r) => c.live(r.status == 200 && r.body == b"{\"ok\":true}".to_vec(), "redirect to a declared path followed"),
        Err(e) => c.live(false, &format!("redirect-in: {}", e.code())),
    }
    match client.send(get(noredir, "redirect-in")) {
        Ok(r) => c.live(r.status == 302, "redirects off: the 302 is returned, not followed"),
        Err(e) => c.live(false, &format!("redirect off: {}", e.code())),
    }
    let seen = flog.events().len();
    match client.send(get(sink_id, "flaky")) {
        Ok(r) => c.live(r.status == 200, "503, 503, then 200: retried"),
        Err(e) => c.live(false, &format!("flaky: {}", e.code())),
    }
    {
        use cascabel_fetch_shell::FetchEvent;
        let ev = flog.events();
        let tail: Vec<(u32, u16)> = ev[seen..].iter().filter_map(|e| match e {
            FetchEvent::Answered { endpoint, method: "GET", attempt, status, .. } if *endpoint == sink_id.index() => Some((*attempt, *status)),
            _ => None,
        }).collect();
        c.live(tail == vec![(1, 503), (2, 503), (3, 200)], "log: one entry per attempt (endpoint index, method, attempt, status)");
        c.live(ev.iter().any(|e| matches!(e, FetchEvent::Failed { code: "fetch.net.timeout", .. }))
            && ev.iter().any(|e| matches!(e, FetchEvent::Redirected { status: 302, .. })), "log: failures by code, redirects by endpoint index");
    }
    if let Ok(mut f) = flaky.lock() {
        *f = 0;
    }
    let post = client.request(sink_id, Method::Post).ok().unwrap().segment(b"flaky").ok().unwrap().finish();
    match client.send(post) {
        Ok(r) => c.live(r.status == 503, "POST without an idempotency key is not retried"),
        Err(e) => c.live(false, &format!("post flaky: {}", e.code())),
    }
    // The request on the wire.
    let json = cascabel_json::decode(b"{\"amount\":5,\"note\":\"a\\r\\nb\"}").ok().unwrap();
    let b = client.request(sink_id, Method::Post).ok().unwrap().segment(b"echo").ok().unwrap();
    let req = cascabel_fetch_shell::json_body(b, &json).ok().unwrap().finish();
    match client.send(req) {
        Ok(r) => {
            let expect = format!("POST /v1/echo HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUser-Agent: cascabel-fetch\r\nAccept-Encoding: identity\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: 28\r\n\r\n{{\"amount\":5,\"note\":\"a\\r\\nb\"}}", port);
            if r.body != expect.clone().into_bytes() {
                println!("echo got {:?}", String::from_utf8_lossy(&r.body));
            }
            c.live(r.body == expect.into_bytes(), "the server received exactly the serialized request");
        }
        Err(e) => c.live(false, &format!("echo: {}", e.code())),
    }
    // SSRF: none of these reaches the sink.
    let before = count(&sink);
    c.live(code(&client.send(get(public, "ok"))) == "fetch.net.address_refused", "public endpoint whose name resolves to 127.0.0.1 is refused");
    c.live(code(&client.send(get(rebind, "ok"))) == "fetch.net.address_refused", "a name answering one public and one private address is refused");
    c.live(code(&client.send(get(literal, "ok"))) == "fetch.net.address_refused", "a public endpoint at a loopback literal is refused");
    c.live(code(&client.send(get(secure, "ok"))) == "fetch.net.tls_unavailable", "https over the plain transport is refused");
    let liar = Client::with(decl.clone(), Box::new(LyingTls), Box::new(SystemResolver));
    c.live(code(&liar.send(liar.request(secure, Method::Get).ok().unwrap().finish())) == "fetch.net.tls_unavailable", "an insecure connection is never sent an https request");
    std::thread::sleep(Duration::from_millis(100));
    c.live(count(&sink) == before, "the sink received nothing from the refused requests");
    // Outbound webhooks through the queue, verified on the sink by an Inbound.
    if let Ok(mut f) = flaky.lock() {
        *f = 0;
    }
    let hook = OutboundHook { scheme: webhook_decl(true), endpoint: hooks, key: Hmac::new(key) };
    let hooks_list = vec![hook];
    let hooks_client = Client::with(decl.clone(), Box::new(PlainTcp), Box::new(SystemResolver));
    let mut hc = hooks_client.request(hooks, Method::Post).ok().unwrap();
    hc = hc.segment(b"in").ok().unwrap();
    let _ = hc;
    let queue = MemQueue::new();
    // The hook posts to the endpoint's prefix itself; point it at /hooks/in by prefix.
    let mut d2 = OutboundDecl::new();
    let hin = match d2.add(Endpoint::new(b"hooks_in", Scheme::Http, b"127.0.0.1", b"/hooks/in").ok().unwrap().port(port).ok().unwrap().allow(Method::Post).internal()) { Ok(i) => i, Err(_) => panic!() };
    let hbad = match d2.add(Endpoint::new(b"hooks_bad", Scheme::Http, b"127.0.0.1", b"/hooks/bad").ok().unwrap().port(port).ok().unwrap().allow(Method::Post).internal()) { Ok(i) => i, Err(_) => panic!() };
    let c2 = Client::with(d2, Box::new(PlainTcp), Box::new(SystemResolver));
    let hooks2 = vec![
        OutboundHook { scheme: webhook_decl(true), endpoint: hin, key: Hmac::new(key) },
        OutboundHook { scheme: webhook_decl(true), endpoint: hbad, key: Hmac::new(key) },
    ];
    let now = cascabel_fetch_shell::unix_now();
    let d = new_delivery(0, b"{\"event\":\"paid\"}".to_vec()).unwrap();
    let k = d.key.clone();
    let first = deliver(&c2, &hooks2, &queue, d, now);
    c.live(first == Outcome::Retry(now + 10), &format!("first delivery answered 503: queued for +10 s ({:?})", first));
    let due = queue.due(now + 10);
    c.live(due.len() == 1 && due[0].attempt == 1 && due[0].key == k, "the queued retry keeps its idempotency key");
    let mut second = Outcome::GaveUp(String::from("none"));
    for d in due {
        second = deliver(&c2, &hooks2, &queue, d, cascabel_fetch_shell::unix_now());
    }
    c.live(second == Outcome::Delivered(200), &format!("second delivery verified by the receiver's Inbound ({:?})", second));
    let keys: Vec<Vec<u8>> = match sink.requests.lock() {
        Ok(r) => r.iter().filter(|q| path_of(q) == "/hooks/in").map(|q| header_of(q, "idempotency-key")).collect(),
        Err(_) => Vec::new(),
    };
    c.live(keys.len() == 2 && keys[0] == k && keys[1] == k, "both attempts carried the same Idempotency-Key");
    let bad = deliver(&c2, &hooks2, &queue, new_delivery(1, b"{}".to_vec()).unwrap(), now);
    c.live(bad == Outcome::GaveUp(String::from("status 400")), "a 400 gives up at once");
    let k1 = new_delivery(0, Vec::new()).unwrap().key;
    let k2 = new_delivery(0, Vec::new()).unwrap().key;
    c.check(k1 != k2 && k1.len() == 32 && k1 != vec![b'0'; 32], "delivery keys are random 32-hex-digit strings");
    let _ = hooks_list;
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    check_addresses(&mut c);
    check_hosts(&mut c);
    check_requests(&mut c);
    check_heads(&mut c);
    check_bodies(&mut c);
    check_redirects(&mut c);
    check_webhooks(&mut c);
    check_codes(&mut c);
    check_describe(&mut c);
    let pure = c.passed + c.failed;
    check_live(&mut c);
    println!("fetch_check: pure checks {}, live checks {}", pure, c.passed + c.failed - pure);
    println!("fetch_check: {} passed, {} failed", c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
