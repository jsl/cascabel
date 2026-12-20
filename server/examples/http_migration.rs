// Runnable migration example for docs/http-migration.md.
// Built and run by server/check-http-migration.sh.
use cascabel::http::{reason_phrase, ResponseSerializeError};
use cascabel::{HeaderName, HeaderValue, Response};
use cascabel_core::{HeadScanStatus, HeadScanner, MAX_HEAD_BYTES};

struct Runner {
    passed: usize,
    failed: usize,
}

impl Runner {
    fn new() -> Runner {
        Runner { passed: 0, failed: 0 }
    }

    fn check(&mut self, label: &str, ok: bool) {
        if ok {
            self.passed += 1;
            println!("ok: {}", label);
        } else {
            self.failed += 1;
            println!("FAIL: {}", label);
        }
    }
}

fn hv(text: &str) -> HeaderValue {
    HeaderValue::new(text.as_bytes()).expect("valid header value")
}

fn wire_str(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("ascii wire bytes")
}

fn main() {
    let mut r = Runner::new();

    // 1. try_extra_header accepts valid non-reserved names and rejects reserved/invalid ones.
    let ok_retry = Response::new(503).try_extra_header("Retry-After", hv("120"));
    r.check("try_extra_header accepts Retry-After", ok_retry.is_ok());

    let bad_cl = Response::new(200).try_extra_header("Content-Length", hv("0"));
    r.check(
        "try_extra_header rejects Content-Length",
        matches!(bad_cl, Err(ResponseSerializeError::ReservedHeader("Content-Length"))),
    );

    let bad_sc = Response::new(200).try_extra_header("Set-Cookie", hv("a=b"));
    r.check(
        "try_extra_header rejects Set-Cookie",
        matches!(bad_sc, Err(ResponseSerializeError::ReservedHeader("Set-Cookie"))),
    );

    let bad_tok = Response::new(200).try_extra_header("Bad:Name", hv("x"));
    r.check(
        "try_extra_header rejects Bad:Name",
        matches!(bad_tok, Err(ResponseSerializeError::InvalidHeaderName("Bad:Name"))),
    );

    // 2. Direct extra_headers writes are caught before emitting any wire bytes.
    let canonical_500 =
        "HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let mut smuggled = Response::new(200)
        .header(HeaderName::Location, hv("/leaked"))
        .body(b"secret-body".to_vec());
    smuggled = smuggled.set_oauth_cookie("leaked", 60).expect("oauth cookie");
    smuggled.extra_headers.push(("Content-Length", hv("999")));
    r.check(
        "direct push Content-Length caught by try_to_bytes",
        matches!(smuggled.try_to_bytes(false), Err(ResponseSerializeError::ReservedHeader("Content-Length"))),
    );
    let smuggled_wire = wire_str(&smuggled.to_bytes(false));
    r.check(
        "direct push Content-Length fails closed to canonical 500",
        smuggled_wire == canonical_500,
    );

    // 3. Standalone 100 fails closed to canonical empty 500.
    let interim = Response::new(100).body(b"never-sent".to_vec());
    r.check(
        "standalone 100 caught by try_to_bytes",
        matches!(interim.try_to_bytes(false), Err(ResponseSerializeError::InvalidStatus(100))),
    );
    r.check(
        "standalone 100 fails closed to canonical 500",
        wire_str(&interim.to_bytes(false)) == canonical_500,
    );

    // 4. 204, 205, 304, and HEAD on 200.
    let w204 = wire_str(&Response::new(204).body(b"ignored".to_vec()).to_bytes(false));
    r.check(
        "204 omits Content-Length and body",
        w204 == "HTTP/1.1 204 No Content\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
    );

    let w205 = wire_str(&Response::new(205).body(b"ignored".to_vec()).to_bytes(false));
    r.check(
        "205 emits Reset Content with Content-Length: 0 and no body",
        reason_phrase(205) == "Reset Content"
            && w205 == "HTTP/1.1 205 Reset Content\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );

    let w304 = wire_str(&Response::new(304).body(b"ignored".to_vec()).to_bytes(false));
    r.check(
        "304 emits Not Modified with no Content-Length and no body",
        reason_phrase(304) == "Not Modified"
            && w304 == "HTTP/1.1 304 Not Modified\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
    );

    let get200 = Response::new(200).body(b"hello world".to_vec());
    let head200_wire = wire_str(&get200.to_bytes(true));
    let get200_wire = wire_str(&get200.to_bytes(false));
    r.check(
        "HEAD on 200 preserves exact GET Content-Length with empty body",
        get200_wire.ends_with("\r\n\r\nhello world")
            && head200_wire == "HTTP/1.1 200 OK\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 11\r\nConnection: close\r\n\r\n",
    );

    // 5. HeadScanner over 3 append-only chunks splitting `\r|\n\r\n`, then reset on buf.clear().
    let mut buf: Vec<u8> = Vec::new();
    let mut scanner = HeadScanner::new(MAX_HEAD_BYTES);

    buf.extend_from_slice(b"POST /items HTTP/1.1\r\nHost: example.test\r");
    r.check("HeadScanner chunk 1 pending", scanner.advance(buf.as_slice()) == HeadScanStatus::Pending);

    buf.extend_from_slice(b"\n");
    r.check("HeadScanner chunk 2 pending", scanner.advance(buf.as_slice()) == HeadScanStatus::Pending);

    buf.extend_from_slice(b"\r\nbody");
    let st3 = scanner.advance(buf.as_slice());
    let end = match st3 {
        HeadScanStatus::Found(n) => n,
        _ => 0,
    };
    r.check(
        "HeadScanner chunk 3 found delimiter and body",
        st3 == HeadScanStatus::Found(44) && &buf[end..] == b"body",
    );
    // Terminal absorption: further advance calls keep Found(44) and scanned offset unchanged.
    let saved_scanned = scanner.scanned();
    buf.extend_from_slice(b"more");
    r.check(
        "HeadScanner absorbing after Found",
        scanner.advance(buf.as_slice()) == HeadScanStatus::Found(44) && scanner.scanned() == saved_scanned,
    );

    // Buffer reuse requires a fresh HeadScanner.
    buf.clear();
    scanner = HeadScanner::new(MAX_HEAD_BYTES);
    buf.extend_from_slice(b"GET /next HTTP/1.1\r\nHost: example.test\r\n\r\n");
    r.check(
        "HeadScanner reset scans second request",
        scanner.advance(buf.as_slice()) == HeadScanStatus::Found(buf.len()),
    );

    println!("http_migration: {} checks, {} failed", r.passed + r.failed, r.failed);
    if r.failed > 0 {
        std::process::exit(1);
    }
}
