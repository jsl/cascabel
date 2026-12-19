// Self-check for cascabel_ws, built by real Rattle (`./build.sh ws_check`). Vectors come
// from the standards: RFC 6455 §1.3 (the accept key), FIPS 180-2 Appendix A and the NIST
// SHA-1 examples, RFC 4648 §10 (base64), RFC 6455 §5.7 (frames), Unicode Table 3-7 (UTF-8).
// Prints one line per failure and a summary; exits 1 if anything failed.

use cascabel_ws::*;

struct Checks {
    run: u32,
    failed: u32,
}

impl Checks {
    fn truth(&mut self, name: &str, ok: bool) {
        self.run += 1;
        if !ok {
            self.failed += 1;
            std::println!("FAIL {}", name);
        }
    }

    fn bytes(&mut self, name: &str, got: &[u8], want: &[u8]) {
        self.run += 1;
        if got != want {
            self.failed += 1;
            std::println!("FAIL {}: got {:?}, want {:?}", name, got, want);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let digits = b"0123456789abcdef";
    let mut out = String::new();
    for &b in bytes {
        out.push(digits[(b / 16) as usize] as char);
        out.push(digits[(b % 16) as usize] as char);
    }
    out
}

fn no_mask() -> Mask {
    Mask { b0: 0, b1: 0, b2: 0, b3: 0 }
}

fn header(fin: bool, opcode: u8, masked: bool, mask: Mask, len: u64) -> Header {
    Header { fin, opcode, masked, mask, len, size: header_size(len, masked) }
}

fn same(a: &Header, b: &Header) -> bool {
    a.fin == b.fin && a.opcode == b.opcode && a.masked == b.masked && a.len == b.len && a.size == b.size
        && (!a.masked || (a.mask.b0 == b.mask.b0 && a.mask.b1 == b.mask.b1 && a.mask.b2 == b.mask.b2 && a.mask.b3 == b.mask.b3))
}

fn refused(p: Parsed) -> u16 {
    match p {
        Parsed::Refused(c) => c,
        Parsed::Incomplete => 1,
        Parsed::Frame(_) => 0,
    }
}

fn frame_of(p: Parsed) -> Option<Header> {
    match p {
        Parsed::Frame(h) => Some(h),
        _ => None,
    }
}

/// A client frame: masked with `mask`.
fn client_frame(fin: bool, opcode: u8, mask: Mask, payload: &[u8]) -> Vec<u8> {
    let h = header(fin, opcode, true, mask, payload.len() as u64);
    let mut out = encode_header(&h);
    out.extend_from_slice(&unmask(payload, mask, 0));
    out
}

fn event_name(e: &Event) -> String {
    match e {
        Event::Message(op, m) => format!("message {} {:?}", op, String::from_utf8_lossy(m)),
        Event::Control(op, m) => format!("control {} {}", op, m.len()),
        Event::Partial => "partial".to_string(),
        Event::Fail(c) => format!("fail {}", c),
    }
}

/// Feeds whole frames (header + masked payload) through parse_header, unmask and an
/// Assembler, the way server/src/ws.rs does; returns the events' names.
fn run(frames: &[Vec<u8>], max: usize) -> Vec<String> {
    let mut a = Assembler::new(max);
    let mut out = Vec::new();
    for f in frames.iter() {
        match parse_header(f, max as u64, true) {
            Parsed::Frame(h) => {
                let end = h.size + h.len as usize;
                if end > f.len() {
                    out.push("short".to_string());
                    continue;
                }
                let payload = unmask(&f[h.size..end], h.mask, 0);
                out.push(event_name(&a.push(&h, payload)));
            }
            Parsed::Refused(c) => out.push(format!("refused {}", c)),
            Parsed::Incomplete => out.push("incomplete".to_string()),
        }
    }
    out
}

fn main() {
    let mut c = Checks { run: 0, failed: 0 };

    // SHA-1: FIPS 180-2 Appendix A.1, A.2, the empty message, A.3 (one million 'a').
    c.bytes("sha1 abc", hex(&sha1(b"abc")).as_bytes(), b"a9993e364706816aba3e25717850c26c9cd0d89d");
    c.bytes(
        "sha1 448 bits",
        hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")).as_bytes(),
        b"84983e441c3bd26ebaae4aa1f95129e5e54670f1",
    );
    c.bytes("sha1 empty", hex(&sha1(b"")).as_bytes(), b"da39a3ee5e6b4b0d3255bfef95601890afd80709");
    let mut million = Vec::new();
    let mut i = 0;
    while i < 1000000 {
        million.push(97u8);
        i += 1;
    }
    c.bytes("sha1 million a", hex(&sha1(&million)).as_bytes(), b"34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    // Lengths around the padding boundary (55, 56, 63, 64, 65 bytes) must all give 20 bytes
    // and differ from each other.
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for n in [55usize, 56, 63, 64, 65, 119, 120] {
        let d = sha1(&million[..n]);
        c.truth("sha1 length 20", d.len() == 20);
        c.truth("sha1 distinct", !seen.contains(&d));
        seen.push(d);
    }
    c.bytes("sha1 quick brown fox", hex(&sha1(b"The quick brown fox jumps over the lazy dog")).as_bytes(),
        b"2fd4e1c67a2d28fced849ee1bb76e7391b93eb12");

    // Base64: RFC 4648 §10.
    let pairs: [(&[u8], &[u8]); 7] = [
        (b"", b""), (b"f", b"Zg=="), (b"fo", b"Zm8="), (b"foo", b"Zm9v"),
        (b"foob", b"Zm9vYg=="), (b"fooba", b"Zm9vYmE="), (b"foobar", b"Zm9vYmFy"),
    ];
    for (input, want) in pairs.iter() {
        c.bytes("base64", &base64_encode(input), want);
    }
    c.bytes("base64 high bytes", &base64_encode(&[255, 254, 253, 0, 62, 63]), b"//79AD4/");

    // The accept key: RFC 6455 §1.3.
    match accept_key(b"dGhlIHNhbXBsZSBub25jZQ==") {
        Some(k) => c.bytes("accept key rfc 6455", &k, b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        None => c.truth("accept key rfc 6455: refused", false),
    }
    c.truth("key too short", accept_key(b"dGhlIHNhbXBsZSBub25jZQ=").is_none());
    c.truth("key no padding", accept_key(b"dGhlIHNhbXBsZSBub25jZQAA").is_none());
    c.truth("key bad byte", accept_key(b"dGhlIHNhbXBsZSBub25j\r\n==").is_none());
    c.truth("key empty", accept_key(b"").is_none());

    // Frame headers: RFC 6455 §5.7 examples. A server's unmasked "Hello".
    let hello = server_frame(OP_TEXT, b"Hello");
    c.bytes("server text frame", &hello, &[0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]);
    match frame_of(parse_header(&hello, 1000, false)) {
        Some(h) => c.truth("parse server Hello", h.fin && h.opcode == 1 && !h.masked && h.len == 5 && h.size == 2),
        None => c.truth("parse server Hello", false),
    }
    // A client's masked "Hello".
    let masked = [0x81u8, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58];
    match frame_of(parse_header(&masked, 1000, true)) {
        Some(h) => {
            c.truth("parse client Hello", h.masked && h.len == 5 && h.size == 6 && h.mask.b0 == 0x37 && h.mask.b3 == 0x3d);
            c.bytes("unmask Hello", &unmask(&masked[6..], h.mask, 0), b"Hello");
            c.bytes("encode(parse) is the bytes", &encode_header(&h), &masked[..6]);
        }
        None => c.truth("parse client Hello", false),
    }
    // Fragmented text "Hel" + "lo" (§5.7), masked as a client.
    let m = Mask { b0: 1, b1: 2, b2: 3, b3: 4 };
    c.truth("fragments", run(&[client_frame(false, 1, m, b"Hel"), client_frame(true, 0, m, b"lo")], 1000)
        == vec!["partial".to_string(), "message 1 \"Hello\"".to_string()]);
    // 256 bytes (16-bit length) and 65536 bytes (64-bit length), from §5.7.
    let h256 = header(true, 2, false, no_mask(), 256);
    c.bytes("256 header", &encode_header(&h256), &[0x82, 0x7e, 0x01, 0x00]);
    let h64k = header(true, 2, false, no_mask(), 65536);
    c.bytes("65536 header", &encode_header(&h64k), &[0x82, 0x7f, 0, 0, 0, 0, 0, 1, 0, 0]);

    // decode(encode(h)) = h on every length form, masked and not, with trailing bytes.
    let lengths = [0u64, 1, 125, 126, 127, 65535, 65536, 1 << 32, (1u64 << 63) - 1];
    let mut roundtrips = 0;
    for &len in lengths.iter() {
        for masked in [false, true] {
            for (fin, op) in [(true, 1u8), (false, 2), (true, 0), (true, 9)] {
                if op >= 8 && len > 125 {
                    continue;
                }
                let h = header(fin, op, masked, Mask { b0: 9, b1: 8, b2: 7, b3: 6 }, len);
                let mut bytes = encode_header(&h);
                c.truth("encoded size", bytes.len() == h.size);
                bytes.push(42);
                match frame_of(parse_header(&bytes, u64::MAX, masked)) {
                    Some(back) => c.truth("roundtrip", same(&h, &back)),
                    None => c.truth("roundtrip refused", false),
                }
                // Every proper prefix of the header is Incomplete.
                let mut k = 0;
                while k < h.size {
                    let inc = match parse_header(&bytes[..k], u64::MAX, masked) {
                        Parsed::Incomplete => true,
                        _ => false,
                    };
                    c.truth("prefix incomplete", inc);
                    k += 1;
                }
                roundtrips += 1;
            }
        }
    }

    // Refusals.
    c.truth("unmasked client frame", refused(parse_header(&hello, 1000, true)) == 1002);
    c.truth("masked server frame", refused(parse_header(&masked, 1000, false)) == 1002);
    c.truth("rsv1", refused(parse_header(&[0xC1, 0x80, 0, 0, 0, 0], 1000, true)) == 1002);
    c.truth("rsv2", refused(parse_header(&[0xA1, 0x80, 0, 0, 0, 0], 1000, true)) == 1002);
    c.truth("rsv3", refused(parse_header(&[0x91, 0x80, 0, 0, 0, 0], 1000, true)) == 1002);
    for op in [3u8, 4, 5, 6, 7, 11, 12, 13, 14, 15] {
        c.truth("reserved opcode", refused(parse_header(&[0x80 + op, 0x80, 0, 0, 0, 0], 1000, true)) == 1002);
    }
    c.truth("fragmented ping", refused(parse_header(&[0x09, 0x80, 0, 0, 0, 0], 1000, true)) == 1002);
    c.truth("ping of 126", refused(parse_header(&[0x89, 0xFE, 0, 126, 0, 0, 0, 0], 1000, true)) == 1002);
    c.truth("16-bit length not minimal", refused(parse_header(&[0x82, 0xFE, 0, 125, 0, 0, 0, 0], 1000, true)) == 1002);
    c.truth("64-bit length not minimal", refused(parse_header(&[0x82, 0xFF, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0], u64::MAX, true)) == 1002);
    c.truth("64-bit length top bit", refused(parse_header(&[0x82, 0xFF, 128, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], u64::MAX, true)) == 1002);
    c.truth("over max payload", refused(parse_header(&[0x82, 0xFE, 1, 0, 0, 0, 0, 0], 255, true)) == 1009);
    c.truth("at max payload", frame_of(parse_header(&[0x82, 0xFE, 1, 0, 0, 0, 0, 0], 256, true)).is_some());
    c.truth("empty incomplete", refused(parse_header(&[], 1000, true)) == 1);

    // Unmask is its own inverse, at every offset.
    let text = b"The mask is applied byte by byte";
    for off in 0..6usize {
        let once = unmask(text, m, off);
        c.truth("unmask changes", once.as_slice() != &text[..]);
        c.bytes("unmask twice", &unmask(&once, m, off), text);
    }
    c.bytes("unmask offset 1", &unmask(&[0, 0, 0, 0], m, 1), &[2, 3, 4, 1]);

    // Close codes and payloads.
    for code in [1000u16, 1001, 1002, 1003, 1007, 1008, 1009, 1010, 1011, 3000, 4999] {
        c.truth("close code ok", close_code_ok(code));
    }
    for code in [0u16, 999, 1004, 1005, 1006, 1012, 1015, 1016, 2999, 5000, 65535] {
        c.truth("close code refused", !close_code_ok(code));
    }
    c.truth("close empty", match parse_close(b"") { Close::NoCode => true, _ => false });
    c.truth("close one byte", match parse_close(&[3]) { Close::Bad(1002) => true, _ => false });
    c.truth("close 1000 reason", match parse_close(&[3, 232, b'o', b'k']) { Close::Code(1000) => true, _ => false });
    c.truth("close 1005", match parse_close(&[3, 237]) { Close::Bad(1002) => true, _ => false });
    c.truth("close bad reason", match parse_close(&[3, 232, 0xC0, 0x80]) { Close::Bad(1007) => true, _ => false });
    c.bytes("close payload", &close_payload(1009), &[3, 241]);

    // UTF-8: Unicode Table 3-7 boundaries.
    let good: [&[u8]; 9] = [
        b"", b"plain", &[0xC2, 0x80], &[0xDF, 0xBF], &[0xE0, 0xA0, 0x80], &[0xED, 0x9F, 0xBF],
        &[0xEE, 0x80, 0x80], &[0xF0, 0x90, 0x80, 0x80], &[0xF4, 0x8F, 0xBF, 0xBF],
    ];
    for g in good.iter() {
        c.truth("utf8 accepts", is_utf8(g));
    }
    let bad: [&[u8]; 11] = [
        &[0x80], &[0xC0, 0x80], &[0xC1, 0xBF], &[0xE0, 0x9F, 0xBF], &[0xED, 0xA0, 0x80], &[0xF0, 0x8F, 0xBF, 0xBF],
        &[0xF4, 0x90, 0x80, 0x80], &[0xF5, 0x80, 0x80, 0x80], &[0xFF], &[0xE2, 0x82], &[0xCE, 0xBA, 0xE1],
    ];
    for b in bad.iter() {
        c.truth("utf8 refuses", !is_utf8(b));
    }
    // Against the language's own decoder on every 1-, 2- and 3-byte string over a
    // spread of bytes.
    let picks: [u8; 24] = [0, 65, 127, 128, 143, 144, 159, 160, 191, 192, 193, 194, 223, 224, 225, 237, 238, 239, 240, 241, 243, 244, 245, 255];
    let mut agree = 0;
    for &x in picks.iter() {
        for &y in picks.iter() {
            for &z in picks.iter() {
                let s = [x, y, z];
                for n in 1..4usize {
                    let ours = is_utf8(&s[..n]);
                    let theirs = core::str::from_utf8(&s[..n]).is_ok();
                    c.truth("utf8 agrees with from_utf8", ours == theirs);
                    agree += 1;
                }
            }
        }
    }

    // Reassembly.
    let cont = |fin: bool, p: &[u8]| client_frame(fin, 0, m, p);
    let txt = |fin: bool, p: &[u8]| client_frame(fin, 1, m, p);
    c.truth("continuation first", run(&[cont(true, b"x")], 100) == vec!["fail 1002".to_string()]);
    c.truth("text inside text", run(&[txt(false, b"a"), txt(true, b"b")], 100) == vec!["partial".to_string(), "fail 1002".to_string()]);
    c.truth("ping between fragments", run(&[txt(false, b"a"), client_frame(true, 9, m, b"p"), cont(true, b"b")], 100)
        == vec!["partial".to_string(), "control 9 1".to_string(), "message 1 \"ab\"".to_string()]);
    c.truth("too big", run(&[txt(false, b"aaaa"), cont(true, b"bbbb")], 6) == vec!["partial".to_string(), "fail 1009".to_string()]);
    c.truth("exactly max", run(&[txt(false, b"aaa"), cont(true, b"bbb")], 6) == vec!["partial".to_string(), "message 1 \"aaabbb\"".to_string()]);
    c.truth("bad utf8 at once", run(&[txt(false, &[0xFF]), cont(true, b"x")], 100) == vec!["fail 1007".to_string(), "fail 1002".to_string()]);
    c.truth("utf8 split across fragments", run(&[txt(false, &[0xE2, 0x82]), cont(true, &[0xAC])], 100)
        == vec!["partial".to_string(), format!("message 1 {:?}", "\u{20ac}")]);
    c.truth("utf8 cut at the end", run(&[txt(true, &[0xE2, 0x82])], 100) == vec!["fail 1007".to_string()]);
    c.truth("binary not checked", run(&[client_frame(true, 2, m, &[0xFF, 0xFE])], 100) == vec!["message 2 \"\u{fffd}\u{fffd}\"".to_string()]);
    let mut a = Assembler::new(10);
    let h = header(true, 1, true, m, 3);
    c.truth("length mismatch", match a.push(&h, b"ab".to_vec()) { Event::Fail(1002) => true, _ => false });
    c.truth("failed stays failed", a.failed() && match a.push(&h, b"abc".to_vec()) { Event::Fail(1002) => true, _ => false });

    std::println!(
        "cascabel_ws self-check: {} checks, {} failed ({} header roundtrips, {} UTF-8 comparisons)",
        c.run, c.failed, roundtrips, agree
    );
    if c.failed > 0 {
        std::process::exit(1);
    }
}
