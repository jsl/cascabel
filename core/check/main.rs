// Self-check for cascabel_core, built by real Rattle (`rattle build --unproved`,
// see ../RATTLE-COMPILE.md) and also by the rustc proxy. Each check compares a
// function's output with a value worked out by hand from the doc comments and
// the specs in ../specs/Lib.antt. It prints one line per failure and a summary,
// and exits 1 if anything failed.

use cascabel_core::*;

struct Checks {
    run: u32,
    failed: u32,
}

impl Checks {
    fn bytes(&mut self, name: &str, got: &[u8], want: &[u8]) {
        self.run += 1;
        if got != want {
            self.failed += 1;
            std::println!("FAIL {}: got {:?}, want {:?}", name, show(got), show(want));
        }
    }

    fn truth(&mut self, name: &str, ok: bool) {
        self.run += 1;
        if !ok {
            self.failed += 1;
            std::println!("FAIL {}", name);
        }
    }
}

fn show(bytes: &[u8]) -> &str {
    match core::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => "<not utf-8>",
    }
}

fn span_bytes<'a>(bytes: &'a [u8], span: Span) -> &'a [u8] {
    &bytes[span.start..span.end]
}

fn main() {
    let mut c = Checks { run: 0, failed: 0 };

    // Escaping.
    c.bytes("escape_text", escape_text(b"a<b>&c\"'").as_slice(), b"a&lt;b&gt;&amp;c\"'");
    c.bytes("escape_attribute", escape_attribute(b"a<b>&c\"'").as_slice(), b"a&lt;b&gt;&amp;c&quot;&#39;");
    let mut out = Vec::new();
    push_json_string(&mut out, b"q\"\\\n\r\t<\x01\x7f");
    c.bytes("push_json_string", out.as_slice(), b"\"q\\\"\\\\\\n\\r\\t\\u003C\\u0001\\u007F\"");

    // Names and tags.
    c.truth("is_valid_name ok", is_valid_name(b"data-x_1:a.b"));
    c.truth("is_valid_name empty", !is_valid_name(b""));
    c.truth("is_valid_name space", !is_valid_name(b"a b"));
    let mut tag = Vec::new();
    c.truth("push_start_tag_open bad", !push_start_tag_open(&mut tag, b"a>"));
    c.bytes("push_start_tag_open bad appends nothing", tag.as_slice(), b"");
    c.truth("push_attribute", push_attribute(&mut tag, b"title", b"x\"y"));
    c.truth("push_flag", push_flag(&mut tag, b"hidden"));
    c.truth("push_end_tag", push_end_tag(&mut tag, b"p"));
    c.bytes("attribute bytes", tag.as_slice(), b" title=\"x&quot;y\" hidden</p>");

    // Bytes and numbers.
    c.truth("bytes_equal", bytes_equal(b"abc", b"abc") && !bytes_equal(b"abc", b"abd") && !bytes_equal(b"ab", b"abc"));
    c.truth("span_equals_ignore_case", span_equals_ignore_case(b"xHtTp/1.1", Span { start: 1, end: 9 }, b"HTTP/1.1"));
    c.truth("span_equals_ignore_case out of bounds", !span_equals_ignore_case(b"ab", Span { start: 1, end: 5 }, b"b"));
    c.truth("parse_decimal", parse_decimal(b"0123") == Some(123));
    c.truth("parse_decimal sign", parse_decimal(b"-1").is_none());
    c.truth("parse_decimal 16 digits", parse_decimal(b"1234567890123456").is_none());
    c.truth("parse_u64 max", parse_u64(b"18446744073709551615") == Some(18446744073709551615));
    c.truth("parse_u64 max+1", parse_u64(b"18446744073709551616").is_none());
    c.truth("parse_u64 empty", parse_u64(b"").is_none());

    // Percent-coding.
    c.bytes("percent_decode", percent_decode(b"a%41+%2x%", false).as_slice(), b"aA+%2x%");
    c.bytes("percent_decode plus", percent_decode(b"a+b%20c", true).as_slice(), b"a b c");
    c.bytes("percent_encode", percent_encode(b"a b/~\xff").as_slice(), b"a%20b%2F~%FF");
    let form = b"a=1&&b&c=x%3D";
    match split_urlencoded(form) {
        Some(pairs) => {
            c.truth("split_urlencoded count", pairs.len() == 3);
            if pairs.len() == 3 {
                c.bytes("pair 0 key", span_bytes(form, pairs[0].key), b"a");
                c.bytes("pair 0 value", span_bytes(form, pairs[0].value), b"1");
                c.bytes("pair 1 key", span_bytes(form, pairs[1].key), b"b");
                c.bytes("pair 1 value", span_bytes(form, pairs[1].value), b"");
                c.bytes("pair 2 value", span_bytes(form, pairs[2].value), b"x%3D");
            }
        }
        None => c.truth("split_urlencoded", false),
    }
    let mut many = Vec::new();
    let mut k = 0;
    while k <= MAX_PAIRS {
        many.push(b'a');
        many.push(b'&');
        k += 1;
    }
    c.truth("split_urlencoded over MAX_PAIRS", split_urlencoded(many.as_slice()).is_none());

    // HTTP heads.
    let request = b"GET /a?b=1 HTTP/1.1\r\nHost: x\r\nX-Pad:  v \t\r\n\r\nbody";
    let end = find_head_end(request);
    c.truth("find_head_end", end == Some(45));
    match parse_head(&request[..45]) {
        Ok(head) => {
            c.bytes("method", span_bytes(request, head.line.method), b"GET");
            c.bytes("target", span_bytes(request, head.line.target), b"/a?b=1");
            c.truth("minor", head.line.minor == 1);
            c.truth("header count", head.headers.len() == 2);
            if head.headers.len() == 2 {
                c.bytes("header name", span_bytes(request, head.headers[1].key), b"X-Pad");
                c.bytes("header value trimmed", span_bytes(request, head.headers[1].value), b"v");
            }
        }
        Err(status) => {
            std::println!("parse_head failed with {}", status);
            c.truth("parse_head", false);
        }
    }
    c.truth("parse_head 505", matches!(parse_head(b"GET / HTTP/2.0\r\n\r\n"), Err(505)));
    c.truth("parse_head 400 target", matches!(parse_head(b"GET a HTTP/1.1\r\n\r\n"), Err(400)));
    c.truth("parse_head 400 header", matches!(parse_head(b"GET / HTTP/1.0\r\nbad header\r\n\r\n"), Err(400)));

    // M1: is_token_span acceptance & refusal.
    c.truth("is_token_span GET", is_token_span(b"GET", Span { start: 0, end: 3 }));
    c.truth("is_token_span subspan", is_token_span(b"__GET__", Span { start: 2, end: 5 }));
    let tchars = b"X-Custom_1!#$%&'*+-.^_`|~";
    c.truth("is_token_span tchars", is_token_span(tchars, Span { start: 0, end: tchars.len() }));
    c.truth("is_token_span empty", !is_token_span(b"GET", Span { start: 1, end: 1 }));
    c.truth("is_token_span inverted", !is_token_span(b"GET", Span { start: 2, end: 1 }));
    c.truth("is_token_span oob", !is_token_span(b"GET", Span { start: 0, end: 4 }));
    c.truth("is_token_span space", !is_token_span(b"A B", Span { start: 0, end: 3 }));
    c.truth("is_token_span tab", !is_token_span(b"A\tB", Span { start: 0, end: 3 }));
    c.truth("is_token_span colon", !is_token_span(b"A:B", Span { start: 0, end: 3 }));
    c.truth("is_token_span ctl 0", !is_token_span(b"A\x00B", Span { start: 0, end: 3 }));
    c.truth("is_token_span ctl 31", !is_token_span(b"A\x1fB", Span { start: 0, end: 3 }));
    c.truth("is_token_span cr", !is_token_span(b"A\rB", Span { start: 0, end: 3 }));
    c.truth("is_token_span lf", !is_token_span(b"A\nB", Span { start: 0, end: 3 }));
    c.truth("is_token_span del", !is_token_span(b"A\x7fB", Span { start: 0, end: 3 }));
    c.truth("is_token_span high 0x80", !is_token_span(b"A\x80B", Span { start: 0, end: 3 }));
    c.truth("is_token_span high 0xff", !is_token_span(b"A\xffB", Span { start: 0, end: 3 }));
    let seps = b"()<>@,;:\\\"/[]?={}";
    let mut si = 0;
    while si < seps.len() {
        c.truth("is_token_span separator", !is_token_span(seps, Span { start: si, end: si + 1 }));
        si += 1;
    }

    // M1: parse_header_line exact-offset acceptance & refusal.
    match parse_header_line(b"Host: example.com", Span { start: 0, end: 17 }) {
        Some(p) => c.truth("hdr host exact", p.key.start == 0 && p.key.end == 4 && p.value.start == 6 && p.value.end == 17),
        None => c.truth("hdr host", false),
    }
    match parse_header_line(b"X-Col: a:b:c", Span { start: 0, end: 12 }) {
        Some(p) => {
            c.truth("hdr first colon exact", p.key.start == 0 && p.key.end == 5 && p.value.start == 7 && p.value.end == 12);
            c.bytes("hdr first colon val", span_bytes(b"X-Col: a:b:c", p.value), b"a:b:c");
        }
        None => c.truth("hdr first colon", false),
    }
    let padded = b"X-Pad: \t  a \t b  \t ";
    match parse_header_line(padded, Span { start: 0, end: 19 }) {
        Some(p) => {
            c.truth("hdr ows exact", p.key.start == 0 && p.key.end == 5 && p.value.start == 10 && p.value.end == 15);
            c.bytes("hdr ows val", span_bytes(padded, p.value), b"a \t b");
        }
        None => c.truth("hdr ows", false),
    }
    match parse_header_line(b"X-Empty:", Span { start: 0, end: 8 }) {
        Some(p) => c.truth("hdr empty exact", p.key.start == 0 && p.key.end == 7 && p.value.start == 8 && p.value.end == 8),
        None => c.truth("hdr empty", false),
    }
    match parse_header_line(b"X-OWS:  \t ", Span { start: 0, end: 10 }) {
        Some(p) => c.truth("hdr all-ows exact == line.end", p.key.start == 0 && p.key.end == 5 && p.value.start == 10 && p.value.end == 10),
        None => c.truth("hdr all-ows", false),
    }
    let subbuf = b"PREFIXHost: vSUFFIX";
    match parse_header_line(subbuf, Span { start: 6, end: 13 }) {
        Some(p) => {
            c.truth("hdr subspan exact", p.key.start == 6 && p.key.end == 10 && p.value.start == 12 && p.value.end == 13);
            c.bytes("hdr subspan key", span_bytes(subbuf, p.key), b"Host");
            c.bytes("hdr subspan val", span_bytes(subbuf, p.value), b"v");
        }
        None => c.truth("hdr subspan", false),
    }
    let obstext = b"X: \x80\xff";
    match parse_header_line(obstext, Span { start: 0, end: 5 }) {
        Some(p) => c.truth("hdr obs-text exact", p.key.start == 0 && p.key.end == 1 && p.value.start == 3 && p.value.end == 5),
        None => c.truth("hdr obs-text", false),
    }
    c.truth("hdr inverted", parse_header_line(b"Host: x", Span { start: 5, end: 3 }).is_none());
    c.truth("hdr oob", parse_header_line(b"Host: x", Span { start: 0, end: 100 }).is_none());
    c.truth("hdr empty line", parse_header_line(b"", Span { start: 0, end: 0 }).is_none());
    c.truth("hdr no colon", parse_header_line(b"Host example.com", Span { start: 0, end: 16 }).is_none());
    c.truth("hdr empty name", parse_header_line(b": value", Span { start: 0, end: 7 }).is_none());
    c.truth("hdr sp before colon", parse_header_line(b"Host : x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr leading sp", parse_header_line(b" Host: x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr leading tab", parse_header_line(b"\tHost: x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr bad name @", parse_header_line(b"H@st: x", Span { start: 0, end: 7 }).is_none());
    c.truth("hdr bad name 0x80", parse_header_line(b"Host\x80: x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr val NUL", parse_header_line(b"X: a\x00b", Span { start: 0, end: 6 }).is_none());
    c.truth("hdr val CR", parse_header_line(b"X: a\rb", Span { start: 0, end: 6 }).is_none());
    c.truth("hdr val LF", parse_header_line(b"X: a\nb", Span { start: 0, end: 6 }).is_none());
    c.truth("hdr val bare CR", parse_header_line(b"X: \r", Span { start: 0, end: 4 }).is_none());
    c.truth("hdr val DEL", parse_header_line(b"X: \x7f", Span { start: 0, end: 4 }).is_none());
    c.truth("hdr val US 0x1f", parse_header_line(b"X: \x1f", Span { start: 0, end: 4 }).is_none());

    // M2: span_equals_ignore_case edge cases.
    c.truth("eq_ic empty", span_equals_ignore_case(b"", Span { start: 0, end: 0 }, b""));
    c.truth("eq_ic empty subspan", span_equals_ignore_case(b"abc", Span { start: 2, end: 2 }, b""));
    c.truth("eq_ic inverted", !span_equals_ignore_case(b"abc", Span { start: 2, end: 1 }, b""));
    c.truth("eq_ic oob", !span_equals_ignore_case(b"abc", Span { start: 0, end: 4 }, b"abc"));
    c.truth("eq_ic len mismatch", !span_equals_ignore_case(b"HTTP/1.10", Span { start: 0, end: 9 }, b"HTTP/1.1"));
    c.truth("eq_ic mixed case", span_equals_ignore_case(b"hTtP/1.0", Span { start: 0, end: 8 }, b"HTTP/1.0"));
    c.truth("eq_ic mismatch char", !span_equals_ignore_case(b"HTTP/1.2", Span { start: 0, end: 8 }, b"HTTP/1.1"));
    c.truth("eq_ic non-alpha boundary", !span_equals_ignore_case(b"[", Span { start: 0, end: 1 }, b"{"));
    c.truth("eq_ic @ vs `", !span_equals_ignore_case(b"@", Span { start: 0, end: 1 }, b"`"));
    c.truth("eq_ic a vs A", span_equals_ignore_case(b"azAZ", Span { start: 0, end: 4 }, b"AZaz"));

    // M2: parse_request_line exact offsets, spaces, method, target, version, 400-before-505.
    let rl11 = b"GET /a?b=1 HTTP/1.1";
    match parse_request_line(rl11, Span { start: 0, end: rl11.len() }) {
        Ok(r) => {
            c.truth("rl 1.1 offsets", r.method.start == 0 && r.method.end == 3 && r.target.start == 4 && r.target.end == 10 && r.minor == 1);
            c.bytes("rl 1.1 method", span_bytes(rl11, r.method), b"GET");
            c.bytes("rl 1.1 target", span_bytes(rl11, r.target), b"/a?b=1");
        }
        Err(_) => c.truth("rl 1.1", false),
    }
    let rl10 = b"POST /x HTTP/1.0";
    match parse_request_line(rl10, Span { start: 0, end: rl10.len() }) {
        Ok(r) => c.truth("rl 1.0 offsets", r.method.start == 0 && r.method.end == 4 && r.target.start == 5 && r.target.end == 7 && r.minor == 0),
        Err(_) => c.truth("rl 1.0", false),
    }
    let rl_mix = b"HEAD / hTtP/1.1";
    match parse_request_line(rl_mix, Span { start: 0, end: rl_mix.len() }) {
        Ok(r) => c.truth("rl mixed-case 1.1", r.method.start == 0 && r.method.end == 4 && r.target.start == 5 && r.target.end == 6 && r.minor == 1),
        Err(_) => c.truth("rl mixed-case 1.1", false),
    }
    let rl_mix10 = b"GET / http/1.0";
    match parse_request_line(rl_mix10, Span { start: 0, end: rl_mix10.len() }) {
        Ok(r) => c.truth("rl lower 1.0", r.method.start == 0 && r.method.end == 3 && r.target.start == 4 && r.target.end == 5 && r.minor == 0),
        Err(_) => c.truth("rl lower 1.0", false),
    }
    let rl_sub = b"PRE__PUT /p/1 HTTP/1.1__POST";
    match parse_request_line(rl_sub, Span { start: 5, end: 22 }) {
        Ok(r) => {
            c.truth("rl subspan offsets", r.method.start == 5 && r.method.end == 8 && r.target.start == 9 && r.target.end == 13 && r.minor == 1);
            c.bytes("rl subspan method", span_bytes(rl_sub, r.method), b"PUT");
            c.bytes("rl subspan target", span_bytes(rl_sub, r.target), b"/p/1");
        }
        Err(_) => c.truth("rl subspan", false),
    }
    let rl_obs = b"GET /\x80\xff HTTP/1.1";
    match parse_request_line(rl_obs, Span { start: 0, end: rl_obs.len() }) {
        Ok(r) => c.truth("rl obs-text target ok", r.target.start == 4 && r.target.end == 7 && r.minor == 1),
        Err(_) => c.truth("rl obs-text target ok", false),
    }
    // Malformed spans.
    c.truth("rl inverted", matches!(parse_request_line(rl11, Span { start: 5, end: 3 }), Err(400)));
    c.truth("rl oob", matches!(parse_request_line(rl11, Span { start: 0, end: 100 }), Err(400)));
    c.truth("rl empty", matches!(parse_request_line(b"", Span { start: 0, end: 0 }), Err(400)));
    // Space counts: 0, 1, 3+.
    c.truth("rl 0 spaces", matches!(parse_request_line(b"GET", Span { start: 0, end: 3 }), Err(400)));
    c.truth("rl 1 space", matches!(parse_request_line(b"GET /", Span { start: 0, end: 5 }), Err(400)));
    c.truth("rl 1 space trailing", matches!(parse_request_line(b"GET ", Span { start: 0, end: 4 }), Err(400)));
    c.truth("rl 3 spaces", matches!(parse_request_line(b"GET /  HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl 3 spaces trailing", matches!(parse_request_line(b"GET / HTTP/1.1 ", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl 4 spaces", matches!(parse_request_line(b" GET /  HTTP/1.1", Span { start: 0, end: 16 }), Err(400)));
    // Bad methods.
    c.truth("rl empty method", matches!(parse_request_line(b" / HTTP/1.1", Span { start: 0, end: 11 }), Err(400)));
    c.truth("rl bad method !", matches!(parse_request_line(b"G@T / HTTP/1.1", Span { start: 0, end: 14 }), Err(400)));
    c.truth("rl bad method tab", matches!(parse_request_line(b"G\tT / HTTP/1.1", Span { start: 0, end: 14 }), Err(400)));
    // Bad targets.
    c.truth("rl empty target", matches!(parse_request_line(b"GET  HTTP/1.1", Span { start: 0, end: 13 }), Err(400)));
    c.truth("rl target no slash", matches!(parse_request_line(b"GET index.html HTTP/1.1", Span { start: 0, end: 23 }), Err(400)));
    c.truth("rl target NUL", matches!(parse_request_line(b"GET /\x00 HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target tab", matches!(parse_request_line(b"GET /\t HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target CR", matches!(parse_request_line(b"GET /\r HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target LF", matches!(parse_request_line(b"GET /\n HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target US 0x1f", matches!(parse_request_line(b"GET /\x1f HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target DEL", matches!(parse_request_line(b"GET /\x7f HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    // 400 precedes 505!
    c.truth("rl 400 before 505 bad target", matches!(parse_request_line(b"GET bad HTTP/2.0", Span { start: 0, end: 16 }), Err(400)));
    c.truth("rl 400 before 505 bad method", matches!(parse_request_line(b"B@D / HTTP/2.0", Span { start: 0, end: 14 }), Err(400)));
    c.truth("rl 400 before 505 3 spaces", matches!(parse_request_line(b"GET /  HTTP/2.0", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl 400 before 505 target DEL", matches!(parse_request_line(b"GET /\x7f HTTP/2.0", Span { start: 0, end: 15 }), Err(400)));
    // 505 unsupported versions.
    c.truth("rl 505 HTTP/2.0", matches!(parse_request_line(b"GET / HTTP/2.0", Span { start: 0, end: 14 }), Err(505)));
    c.truth("rl 505 HTTP/1.2", matches!(parse_request_line(b"GET / HTTP/1.2", Span { start: 0, end: 14 }), Err(505)));
    c.truth("rl 505 empty version", matches!(parse_request_line(b"GET / ", Span { start: 0, end: 6 }), Err(505)));
    c.truth("rl 505 garbage version", matches!(parse_request_line(b"GET / FOO", Span { start: 0, end: 9 }), Err(505)));

    // M3: parse_head exact composition, boundaries, and precedence.
    c.truth("ph empty input", matches!(parse_head(b""), Err(400)));
    c.truth("ph crlfcrlf find_head_end == 4", find_head_end(b"\r\n\r\n") == Some(4));
    c.truth("ph crlfcrlf 400", matches!(parse_head(b"\r\n\r\n"), Err(400)));
    let zero_hdr = b"GET / HTTP/1.1\r\n\r\n";
    match parse_head(zero_hdr) {
        Ok(h) => {
            c.truth("ph zero headers offsets", h.line.method.start == 0 && h.line.method.end == 3 && h.line.target.start == 4 && h.line.target.end == 5 && h.line.minor == 1);
            c.truth("ph zero headers count", h.headers.len() == 0);
        }
        Err(_) => c.truth("ph zero headers", false),
    }
    let dup_hdr = b"GET / HTTP/1.1\r\nX-A: 1\r\nX-A: 2\r\n\r\n";
    match parse_head(dup_hdr) {
        Ok(h) => {
            c.truth("ph dup headers count", h.headers.len() == 2);
            if h.headers.len() == 2 {
                c.bytes("ph dup 0 key", span_bytes(dup_hdr, h.headers[0].key), b"X-A");
                c.bytes("ph dup 0 val", span_bytes(dup_hdr, h.headers[0].value), b"1");
                c.bytes("ph dup 1 key", span_bytes(dup_hdr, h.headers[1].key), b"X-A");
                c.bytes("ph dup 1 val", span_bytes(dup_hdr, h.headers[1].value), b"2");
            }
        }
        Err(_) => c.truth("ph dup headers", false),
    }
    // Exact byte boundary: MAX_HEAD_BYTES (16384) accepted vs 16385 rejected with 431 even with bad request line.
    let mut exact_max = Vec::new();
    exact_max.extend_from_slice(b"GET / HTTP/1.1\r\nX: ");
    while exact_max.len() + 4 < MAX_HEAD_BYTES {
        exact_max.push(b'a');
    }
    exact_max.extend_from_slice(b"\r\n\r\n");
    c.truth("ph exact MAX_HEAD_BYTES len", exact_max.len() == MAX_HEAD_BYTES);
    c.truth("ph exact MAX_HEAD_BYTES ok", match parse_head(exact_max.as_slice()) {
        Ok(h) => h.headers.len() == 1 && h.headers[0].value.end - h.headers[0].value.start == MAX_HEAD_BYTES - 23,
        Err(_) => false,
    });
    let mut over_max_bad_rl = Vec::new();
    over_max_bad_rl.extend_from_slice(b"BAD");
    while over_max_bad_rl.len() < MAX_HEAD_BYTES + 1 {
        over_max_bad_rl.push(b'!');
    }
    c.truth("ph MAX_HEAD_BYTES+1 len", over_max_bad_rl.len() == MAX_HEAD_BYTES + 1);
    c.truth("ph MAX_HEAD_BYTES+1 431 before 400 rl", matches!(parse_head(over_max_bad_rl.as_slice()), Err(431)));
    // Exact header count boundary: 100 accepted, 100 + trailing empty lines accepted, 101 valid -> 431, 100 valid + malformed 101st -> 431.
    let mut h100 = Vec::new();
    h100.extend_from_slice(b"GET / HTTP/1.1\r\n");
    let mut hi = 0;
    while hi < MAX_HEADERS {
        h100.extend_from_slice(b"X: 1\r\n");
        hi += 1;
    }
    let mut h100_term = h100.clone();
    h100_term.extend_from_slice(b"\r\n");
    c.truth("ph 100 headers ok", match parse_head(h100_term.as_slice()) {
        Ok(h) => h.headers.len() == MAX_HEADERS,
        Err(_) => false,
    });
    let mut h100_empty = h100.clone();
    h100_empty.extend_from_slice(b"\r\n\r\n\r\n");
    c.truth("ph 100 headers + trailing empty lines ok", match parse_head(h100_empty.as_slice()) {
        Ok(h) => h.headers.len() == MAX_HEADERS,
        Err(_) => false,
    });
    let mut h101 = h100.clone();
    h101.extend_from_slice(b"X: 2\r\n\r\n");
    c.truth("ph 101 valid headers 431", matches!(parse_head(h101.as_slice()), Err(431)));
    let mut h101_bad = h100.clone();
    h101_bad.extend_from_slice(b"bad header\r\n\r\n");
    c.truth("ph 100 valid + malformed 101st 431 before 400", matches!(parse_head(h101_bad.as_slice()), Err(431)));
    // Direct arbitrary slice skips interior empty line vs prefix cut at find_head_end stops at first \r\n\r\n.
    let with_interior = b"GET / HTTP/1.1\r\n\r\nHost: x\r\n";
    let cut_at = find_head_end(with_interior);
    c.truth("ph find_head_end cuts before interior hdr", cut_at == Some(18));
    match parse_head(&with_interior[..18]) {
        Ok(h) => c.truth("ph cut at find_head_end has 0 headers", h.headers.len() == 0),
        Err(_) => c.truth("ph cut at find_head_end", false),
    }
    match parse_head(with_interior) {
        Ok(h) => {
            c.truth("ph direct slice skips interior empty line", h.headers.len() == 1);
            if h.headers.len() == 1 {
                c.bytes("ph direct slice hdr key", span_bytes(with_interior, h.headers[0].key), b"Host");
                c.bytes("ph direct slice hdr val", span_bytes(with_interior, h.headers[0].value), b"x");
            }
        }
        Err(_) => c.truth("ph direct slice", false),
    }
    // Precedence: 505 before 400 header; 400 request line before 431 header count.
    c.truth("ph 505 before 400 header", matches!(parse_head(b"GET / HTTP/2.0\r\nbad\r\n\r\n"), Err(505)));
    let mut bad_rl_101 = Vec::new();
    bad_rl_101.extend_from_slice(b"BAD\r\n");
    let mut bi = 0;
    while bi < MAX_HEADERS + 1 {
        bad_rl_101.extend_from_slice(b"X: 1\r\n");
        bi += 1;
    }
    bad_rl_101.extend_from_slice(b"\r\n");
    c.truth("ph 400 rl before 431 header count", matches!(parse_head(bad_rl_101.as_slice()), Err(400)));
    // split_lines exact spans on direct slice and terminated head.
    let sl = split_lines(b"A\r\n\r\nB");
    c.truth("split_lines exact spans", sl.len() == 3 && sl[0].start == 0 && sl[0].end == 1 && sl[1].start == 3 && sl[1].end == 3 && sl[2].start == 5 && sl[2].end == 6);

    // M4: Incremental reading — earliest head, suffix stability, minimal prefix, every 2-way split.
    let m4_incomplete = [b"".as_slice(), b"\r\n", b"\r\n\r", b"\r\r\n", b"\n\r\n", b"\r\n\n", b"GET / HTTP/1.1\r\n\r"];
    let mut ii = 0;
    while ii < m4_incomplete.len() {
        c.truth("m4 incomplete find_head_end none", find_head_end(m4_incomplete[ii]).is_none());
        ii += 1;
    }
    let m4_fixtures = [
        (b"GET / HTTP/1.1\r\n\r\n".as_slice(), 18usize, 0usize),
        (b"GET /a HTTP/1.1\r\nX-A: 1\r\n\r\n".as_slice(), 27usize, 0usize),
        (b"POST /x HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello".as_slice(), 39usize, 5usize),
        (b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhelloGET /2 HTTP/1.1\r\n\r\n".as_slice(), 38usize, 5usize),
    ];
    let mut fi = 0;
    while fi < m4_fixtures.len() {
        let (buf, want_end, want_body_len) = m4_fixtures[fi];
        c.truth("m4 fixture find_head_end", find_head_end(buf) == Some(want_end));
        c.truth("m4 minimal prefix complete", find_head_end(&buf[..want_end]) == Some(want_end));
        // Every strict prefix returns None.
        let mut p = 0;
        while p < want_end {
            c.truth("m4 strict prefix none", find_head_end(&buf[..p]).is_none());
            p += 1;
        }
        // Every 2-way split reproduces the exact same head end and head/body/suffix slices.
        let mut k = 0;
        while k <= buf.len() {
            let left = &buf[..k];
            let right = &buf[k..];
            let scanned = match find_head_end(left) {
                Some(e) => {
                    c.truth("m4 early stop in left", e == want_end && e <= k);
                    Some(e)
                }
                None => {
                    let mut acc = Vec::new();
                    acc.extend_from_slice(left);
                    acc.extend_from_slice(right);
                    find_head_end(acc.as_slice())
                }
            };
            c.truth("m4 2-way split matches full", scanned == Some(want_end));
            // Also verify suffix stability for every prefix that already completed the head.
            if k >= want_end {
                c.truth("m4 suffix stable", find_head_end(left) == Some(want_end));
            }
            k += 1;
        }
        // Check consumed prefix + preserved suffix via parse_head & parse_decimal.
        match parse_head(&buf[..want_end]) {
            Ok(h) => {
                let mut body_len = 0usize;
                let mut hi = 0;
                while hi < h.headers.len() {
                    if span_equals_ignore_case(&buf[..want_end], h.headers[hi].key, b"content-length") {
                        match parse_decimal(span_bytes(&buf[..want_end], h.headers[hi].value)) {
                            Some(n) => body_len = n as usize,
                            None => c.truth("m4 parse_decimal content-length", false),
                        }
                    }
                    hi += 1;
                }
                c.truth("m4 body_len exact", body_len == want_body_len);
                let total = want_end + body_len;
                c.truth("m4 conservation", total <= buf.len());
            }
            Err(_) => c.truth("m4 parse_head fixture", false),
        }
        fi += 1;
    }
    // 3-way split witness matching Incremental.antt::frame_request-witness-pipelined (split inside \r\n|\r\n and hel|lo).
    let pipe_chunks = [
        b"POST / HTTP/1.1\r\nContent-Length: 5\r\n".as_slice(),
        b"\r\nhel".as_slice(),
        b"loGET /2 HTTP/1.1\r\n\r\n".as_slice(),
    ];
    let mut p_acc = Vec::new();
    let mut p_end: Option<usize> = None;
    let mut ci = 0;
    while ci < pipe_chunks.len() {
        p_acc.extend_from_slice(pipe_chunks[ci]);
        if p_end.is_none() {
            p_end = find_head_end(p_acc.as_slice());
        }
        ci += 1;
    }
    c.truth("m4 3-way pipelined head end", p_end == Some(38));
    if let Some(pe) = p_end {
        match parse_head(&p_acc[..pe]) {
            Ok(h) => {
                c.bytes("m4 3-way method", span_bytes(p_acc.as_slice(), h.line.method), b"POST");
                c.bytes("m4 3-way target", span_bytes(p_acc.as_slice(), h.line.target), b"/");
                c.truth("m4 3-way header count", h.headers.len() == 1);
                if h.headers.len() == 1 {
                    let cl_val = span_bytes(p_acc.as_slice(), h.headers[0].value);
                    c.truth("m4 3-way cl == 5", parse_decimal(cl_val) == Some(5));
                    let total = pe + 5;
                    c.bytes("m4 3-way body", &p_acc[pe..total], b"hello");
                    c.bytes("m4 3-way suffix", &p_acc[total..], b"GET /2 HTTP/1.1\r\n\r\n");
                }
            }
            Err(_) => c.truth("m4 3-way parse_head", false),
        }
    }

    // M5: fixed_body_length adequacy, limits, and refusal precedence.
    let m5_absent = b"Host: x";
    let m5_absent_h = [Pair { key: Span { start: 0, end: 4 }, value: Span { start: 6, end: 7 } }];
    c.truth("m5 absent limit 0", matches!(fixed_body_length(m5_absent, &m5_absent_h, 0), Ok(0)));
    c.truth("m5 empty headers limit 0", matches!(fixed_body_length(b"", &[], 0), Ok(0)));
    let m5_agree = b"Content-Length: 05\r\ncontent-length: 5";
    let m5_agree_h = [
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 16, end: 18 } },
        Pair { key: Span { start: 20, end: 34 }, value: Span { start: 36, end: 37 } },
    ];
    c.truth("m5 agreeing 05+5 ok at limit 5", matches!(fixed_body_length(m5_agree, &m5_agree_h, 5), Ok(5)));
    c.truth("m5 agreeing 05+5 413 at limit 4", matches!(fixed_body_length(m5_agree, &m5_agree_h, 4), Err(413)));
    let m5_conflict = b"Content-Length: 5\r\nContent-Length: 6";
    let m5_conflict_h = [
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 16, end: 17 } },
        Pair { key: Span { start: 19, end: 33 }, value: Span { start: 35, end: 36 } },
    ];
    c.truth("m5 conflicting 5+6 400", matches!(fixed_body_length(m5_conflict, &m5_conflict_h, 100), Err(400)));
    // Malformed / overflow CL.
    c.truth("m5 empty cl 400", matches!(fixed_body_length(b"content-length", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 14 } }], 100), Err(400)));
    c.truth("m5 sign +5 cl 400", matches!(fixed_body_length(b"content-length+5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 16 } }], 100), Err(400)));
    c.truth("m5 sign -5 cl 400", matches!(fixed_body_length(b"content-length-5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 16 } }], 100), Err(400)));
    c.truth("m5 comma-list cl 400", matches!(fixed_body_length(b"content-length5, 5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 18 } }], 100), Err(400)));
    c.truth("m5 16-digit cl 400", matches!(fixed_body_length(b"content-length1234567890123456", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 30 } }], 10000000000000000), Err(400)));
    // 15-digit CL accepted when within limit, 413 when above.
    c.truth("m5 15-digit cl ok", matches!(fixed_body_length(b"content-length999999999999999", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 29 } }], 999999999999999), Ok(999999999999999)));
    c.truth("m5 15-digit cl 413", matches!(fixed_body_length(b"content-length999999999999999", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 29 } }], 999999999999998), Err(413)));
    // Limit boundary.
    c.truth("m5 cl 0 limit 0 ok", matches!(fixed_body_length(b"content-length0", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 0), Ok(0)));
    c.truth("m5 cl 1 limit 0 413", matches!(fixed_body_length(b"content-length1", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 0), Err(413)));
    c.truth("m5 cl 5 limit 5 ok", matches!(fixed_body_length(b"content-length5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 5), Ok(5)));
    c.truth("m5 cl 6 limit 5 413", matches!(fixed_body_length(b"content-length6", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 5), Err(413)));
    // Refusal precedence.
    c.truth("m5 te before malformed cl 501", matches!(fixed_body_length(b"Transfer-Encodingcontent-lengtha", &[
        Pair { key: Span { start: 0, end: 17 }, value: Span { start: 0, end: 0 } },
        Pair { key: Span { start: 17, end: 31 }, value: Span { start: 31, end: 32 } },
    ], 100), Err(501)));
    c.truth("m5 malformed cl before te 400", matches!(fixed_body_length(b"content-lengthaTransfer-Encoding", &[
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } },
        Pair { key: Span { start: 15, end: 32 }, value: Span { start: 15, end: 15 } },
    ], 100), Err(400)));
    c.truth("m5 oversize cl before te 501", matches!(fixed_body_length(b"content-length50Transfer-Encoding", &[
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 16 } },
        Pair { key: Span { start: 16, end: 33 }, value: Span { start: 16, end: 16 } },
    ], 10), Err(501)));
    c.truth("m5 conflict cl before te 400", matches!(fixed_body_length(b"Content-Length: 5\r\nContent-Length: 6Transfer-Encoding", &[
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 16, end: 17 } },
        Pair { key: Span { start: 19, end: 33 }, value: Span { start: 35, end: 36 } },
        Pair { key: Span { start: 36, end: 53 }, value: Span { start: 36, end: 36 } },
    ], 100), Err(400)));
    // OOB spans.
    c.truth("m5 oob cl value 400", matches!(fixed_body_length(b"content-length", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 0, end: 15 } }], 100), Err(400)));
    c.truth("m5 inverted cl value 400", matches!(fixed_body_length(b"content-length5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 15, end: 14 } }], 100), Err(400)));
    c.truth("m5 oob key skipped ok", matches!(fixed_body_length(b"content-length", &[Pair { key: Span { start: 0, end: 20 }, value: Span { start: 0, end: 0 } }], 100), Ok(0)));
    c.truth("m5 mixed-case TE 501", matches!(fixed_body_length(b"tRaNsFeR-eNcOdInG", &[Pair { key: Span { start: 0, end: 17 }, value: Span { start: 0, end: 0 } }], 100), Err(501)));

    // Paths.
    c.truth("is_clean_path", is_clean_path(b"/a/b/"));
    c.truth("is_clean_path dot-dot", !is_clean_path(b"/a/%2e%2e/b"));
    c.truth("is_clean_path slash", !is_clean_path(b"/a%2Fb"));
    let pattern = [Segment::Literal(b"about".to_vec()), Segment::Param, Segment::CatchAll];
    let path = b"/%61bout/42/x/y";
    match match_path(&pattern, path) {
        Some(captures) => {
            c.truth("match_path captures", captures.len() == 2);
            if captures.len() == 2 {
                c.bytes("param", span_bytes(path, captures[0]), b"42");
                c.bytes("catch-all", span_bytes(path, captures[1]), b"x/y");
            }
        }
        None => c.truth("match_path", false),
    }
    c.truth("match_path too short", match_path(&pattern, b"/about/42").is_none());
    c.truth("match_path trailing slash", match_path(&pattern[..2], b"/about/42/").is_none());
    c.truth("is_pattern_prefix", is_pattern_prefix(&pattern[..2], &pattern));

    // Safe values.
    c.truth("Href javascript:", Href::parse(b"javascript:alert(1)").is_none());
    c.truth("Href //host", Href::parse(b"//evil.example").is_none());
    c.truth("Href::from_static unclean", Href::from_static(b"/a/../b").is_none());
    let link = PathBuilder::root().push_segment(b"notes").and_then(|p| p.push_segment(b"a b?c"));
    match link {
        Some(builder) => {
            let href = builder.query().push(b"q", b"x&y").push(b"n", b"1").finish();
            c.bytes("PathBuilder + QueryBuilder", href.as_bytes(), b"/notes/a%20b%3Fc?q=x%26y&n=1");
            let value = HeaderValue::from_href(&href);
            let mut head = Vec::new();
            push_header(&mut head, HeaderName::Location, &value);
            c.bytes("push_header", head.as_slice(), b"Location: /notes/a%20b%3Fc?q=x%26y&n=1\r\n");
        }
        None => c.truth("PathBuilder", false),
    }
    c.truth("push_segment dot-dot", PathBuilder::root().push_segment(b"..").is_none());
    c.truth("HeaderValue CRLF", HeaderValue::new(b"a\r\nSet-Cookie: x").is_none());

    // M7: All 10 HeaderName variants, HeaderValue checks, multi-header order, and round-trip.
    let all_headers: [(HeaderName, &[u8]); 10] = [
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
    let mut multi = Vec::new();
    let mut hi = 0;
    while hi < all_headers.len() {
        let (hn, expected_name) = all_headers[hi];
        c.bytes("m7 header_name", header_name(hn), expected_name);
        c.truth("m7 header_name token", is_token_span(header_name(hn), Span { start: 0, end: header_name(hn).len() }));
        match HeaderValue::new(b"v\t1") {
            Some(hv) => {
                c.bytes("m7 HeaderValue::as_bytes", hv.as_bytes(), b"v\t1");
                let mut one = Vec::new();
                push_header(&mut one, hn, &hv);
                let mut want = Vec::new();
                want.extend_from_slice(expected_name);
                want.extend_from_slice(b": v\t1\r\n");
                c.bytes("m7 push_header exact", one.as_slice(), want.as_slice());
                let body = &one.as_slice()[..one.len() - 2];
                match parse_header_line(body, Span { start: 0, end: body.len() }) {
                    Some(p) => {
                        c.bytes("m7 roundtrip key", span_bytes(body, p.key), expected_name);
                        c.bytes("m7 roundtrip val", span_bytes(body, p.value), b"v\t1");
                    }
                    None => c.truth("m7 roundtrip parse_header_line", false),
                }
                push_header(&mut multi, hn, &hv);
            }
            None => c.truth("m7 HeaderValue::new valid tab", false),
        }
        hi += 1;
    }
    let lines = split_lines(multi.as_slice());
    c.truth("m7 multi-header line count", lines.len() == 10);
    let mut li = 0;
    while li < lines.len() && li < all_headers.len() {
        let mut want = Vec::new();
        want.extend_from_slice(all_headers[li].1);
        want.extend_from_slice(b": v\t1");
        c.bytes("m7 multi-header order", span_bytes(multi.as_slice(), lines[li]), want.as_slice());
        li += 1;
    }
    c.truth("m7 HeaderValue rejects CR", HeaderValue::new(b"a\rb").is_none());
    c.truth("m7 HeaderValue rejects LF", HeaderValue::new(b"a\nb").is_none());
    c.truth("m7 HeaderValue rejects NUL", HeaderValue::new(b"a\x00b").is_none());
    c.truth("m7 HeaderValue rejects 0x1f", HeaderValue::new(b"a\x1fb").is_none());
    c.truth("m7 HeaderValue rejects DEL", HeaderValue::new(b"a\x7fb").is_none());
    c.truth("m7 HeaderValue allows HTAB", HeaderValue::new(b"\t").is_some());
    c.truth("m7 HeaderValue allows empty", HeaderValue::new(b"").is_some());
    c.truth("m7 HeaderValue allows obs-text", HeaderValue::new(b"\x80\xff").is_some());
    match Href::parse(b"/items/42?q=ok") {
        Some(href) => {
            let hv = HeaderValue::from_href(&href);
            c.bytes("m7 from_href roundtrip", hv.as_bytes(), href.as_bytes());
        }
        None => c.truth("m7 Href::parse", false),
    }

    let mut page = Html::doctype();
    let attrs = Attrs::new().set(AttrName::Class, b"x\"y").flag(Flag::Hidden, true).data(b"id", b"<7>").data(b"Bad", b"z");
    page.push(Html::element(Tag::P, attrs, Html::text(b"<script>")));
    page.push(Html::void_element(VoidTag::Br, Attrs::new()));
    let cells = Node::<InRow>::td(Attrs::new(), Html::text(b"1"));
    let rows = Node::<InRowGroup>::tr(Attrs::new(), cells);
    page.push(Html::table(Attrs::new(), Node::<InTable>::tbody(Attrs::new(), rows)));
    c.bytes(
        "Html",
        page.as_bytes(),
        b"<!DOCTYPE html><p class=\"x&quot;y\" hidden data-id=\"&lt;7&gt;\">&lt;script&gt;</p><br><table><tbody><tr><td>1</td></tr></tbody></table>",
    );

    // Slice 2: Final HTTP/1.1 response framing policy.
    c.truth("rf info 99", !is_informational_status(99));
    c.truth("rf info 100", is_informational_status(100));
    c.truth("rf info 101", is_informational_status(101));
    c.truth("rf info 199", is_informational_status(199));
    c.truth("rf info 200", !is_informational_status(200));

    c.truth("rf valid 0", !is_valid_final_status(0));
    c.truth("rf valid 199", !is_valid_final_status(199));
    c.truth("rf valid 200", is_valid_final_status(200));
    c.truth("rf valid 204", is_valid_final_status(204));
    c.truth("rf valid 205", is_valid_final_status(205));
    c.truth("rf valid 304", is_valid_final_status(304));
    c.truth("rf valid 599", is_valid_final_status(599));
    c.truth("rf valid 600", !is_valid_final_status(600));
    c.truth("rf valid 1000", !is_valid_final_status(1000));

    c.truth("rf bodyless 99", !is_bodyless_status(99));
    c.truth("rf bodyless 100", is_bodyless_status(100));
    c.truth("rf bodyless 199", is_bodyless_status(199));
    c.truth("rf bodyless 200", !is_bodyless_status(200));
    c.truth("rf bodyless 204", is_bodyless_status(204));
    c.truth("rf bodyless 205", !is_bodyless_status(205));
    c.truth("rf bodyless 304", is_bodyless_status(304));

    let f200_get = decide_response_framing(200, 42, false, ResponseMode::Fixed);
    c.truth("rf 200 get", f200_get.status == 200 && f200_get.status_valid && f200_get.emit_content_length && f200_get.content_length == 42 && f200_get.emit_body);
    let f200_head = decide_response_framing(200, 42, true, ResponseMode::Fixed);
    c.truth("rf 200 head", f200_head.status == 200 && f200_head.status_valid && f200_head.emit_content_length && f200_head.content_length == 42 && !f200_head.emit_body);
    let f204_get = decide_response_framing(204, 17, false, ResponseMode::Fixed);
    c.truth("rf 204 fixed get", f204_get.status == 204 && f204_get.status_valid && !f204_get.emit_content_length && f204_get.content_length == 0 && !f204_get.emit_body);
    let f204_head = decide_response_framing(204, 17, true, ResponseMode::Fixed);
    c.truth("rf 204 fixed head", f204_head.status == 204 && f204_head.status_valid && !f204_head.emit_content_length && f204_head.content_length == 0 && !f204_head.emit_body);
    let f204_stream = decide_response_framing(204, 17, false, ResponseMode::Stream);
    c.truth("rf 204 stream", f204_stream.status == 204 && f204_stream.status_valid && !f204_stream.emit_content_length && f204_stream.content_length == 0 && !f204_stream.emit_body);
    let f205_fixed_get = decide_response_framing(205, 17, false, ResponseMode::Fixed);
    c.truth("rf 205 fixed get", f205_fixed_get.status == 205 && f205_fixed_get.status_valid && f205_fixed_get.emit_content_length && f205_fixed_get.content_length == 0 && !f205_fixed_get.emit_body);
    let f205_fixed_head = decide_response_framing(205, 17, true, ResponseMode::Fixed);
    c.truth("rf 205 fixed head", f205_fixed_head.status == 205 && f205_fixed_head.status_valid && f205_fixed_head.emit_content_length && f205_fixed_head.content_length == 0 && !f205_fixed_head.emit_body);
    let f205_stream = decide_response_framing(205, 17, false, ResponseMode::Stream);
    c.truth("rf 205 stream", f205_stream.status == 205 && f205_stream.status_valid && !f205_stream.emit_content_length && f205_stream.content_length == 0 && !f205_stream.emit_body);
    let f304_get = decide_response_framing(304, 17, false, ResponseMode::Fixed);
    c.truth("rf 304 fixed get", f304_get.status == 304 && f304_get.status_valid && !f304_get.emit_content_length && f304_get.content_length == 0 && !f304_get.emit_body);
    let f304_head = decide_response_framing(304, 17, true, ResponseMode::Fixed);
    c.truth("rf 304 fixed head", f304_head.status == 304 && f304_head.status_valid && !f304_head.emit_content_length && f304_head.content_length == 0 && !f304_head.emit_body);
    let f304_stream = decide_response_framing(304, 17, false, ResponseMode::Stream);
    c.truth("rf 304 stream", f304_stream.status == 304 && f304_stream.status_valid && !f304_stream.emit_content_length && f304_stream.content_length == 0 && !f304_stream.emit_body);

    let invalid_statuses: [u16; 6] = [0, 99, 100, 101, 600, 1000];
    let mut inv_i = 0;
    while inv_i < invalid_statuses.len() {
        let st = invalid_statuses[inv_i];
        let ff_get = decide_response_framing(st, 9, false, ResponseMode::Fixed);
        c.truth("rf invalid fixed get", ff_get.status == 500 && !ff_get.status_valid && ff_get.emit_content_length && ff_get.content_length == 0 && !ff_get.emit_body);
        let ff_head = decide_response_framing(st, 9, true, ResponseMode::Fixed);
        c.truth("rf invalid fixed head", ff_head.status == 500 && !ff_head.status_valid && ff_head.emit_content_length && ff_head.content_length == 0 && !ff_head.emit_body);
        let fs_get = decide_response_framing(st, 9, false, ResponseMode::Stream);
        c.truth("rf invalid stream get", fs_get.status == 500 && !fs_get.status_valid && !fs_get.emit_content_length && fs_get.content_length == 0 && !fs_get.emit_body);
        let fs_head = decide_response_framing(st, 9, true, ResponseMode::Stream);
        c.truth("rf invalid stream head", fs_head.status == 500 && !fs_head.status_valid && !fs_head.emit_content_length && fs_head.content_length == 0 && !fs_head.emit_body);
        inv_i += 1;
    }

    let fsse_get = decide_response_framing(200, 42, false, ResponseMode::Stream);
    c.truth("rf sse get", fsse_get.status == 200 && fsse_get.status_valid && !fsse_get.emit_content_length && fsse_get.content_length == 0 && fsse_get.emit_body);
    let fsse_head = decide_response_framing(200, 42, true, ResponseMode::Stream);
    c.truth("rf sse head", fsse_head.status == 200 && fsse_head.status_valid && !fsse_head.emit_content_length && fsse_head.content_length == 0 && !fsse_head.emit_body);

    // Slice 3: bytes_equal_ignore_case, is_valid_header_name, is_reserved_response_header, classify_response_header_name.
    c.truth("eq_ic_slice empty", bytes_equal_ignore_case(b"", b""));
    c.truth("eq_ic_slice mixed", bytes_equal_ignore_case(b"cOnTeNt-LeNgTh", b"content-length"));
    c.truth("eq_ic_slice len ne", !bytes_equal_ignore_case(b"content-length", b"content-length2"));
    c.truth("eq_ic_slice mismatch", !bytes_equal_ignore_case(b"content-length", b"content-lengtx"));
    c.truth("eq_ic_slice non-alpha [/{", !bytes_equal_ignore_case(b"[", b"{"));
    c.truth("eq_ic_slice non-alpha @/`", !bytes_equal_ignore_case(b"@", b"`"));
    c.truth("eq_ic_slice azAZ", bytes_equal_ignore_case(b"azAZ", b"AZaz"));

    c.truth("vhn ok", is_valid_header_name(b"X-Custom_1!#$%&'*+-.^_`|~"));
    c.truth("vhn empty", !is_valid_header_name(b""));
    c.truth("vhn space", !is_valid_header_name(b"X Bad"));
    c.truth("vhn tab", !is_valid_header_name(b"X\tBad"));
    c.truth("vhn colon", !is_valid_header_name(b"X:Y"));
    c.truth("vhn paren", !is_valid_header_name(b"X(Bad)"));
    c.truth("vhn cr", !is_valid_header_name(b"X\rY"));
    c.truth("vhn lf", !is_valid_header_name(b"X\nY"));
    c.truth("vhn del", !is_valid_header_name(b"X\x7fY"));
    c.truth("vhn high", !is_valid_header_name(b"X\x80Y"));
    let mut hi = 0;
    while hi < seps.len() {
        c.truth("vhn separator", !is_valid_header_name(&seps[hi..hi + 1]));
        hi += 1;
    }

    let reserved_names: [&[u8]; 8] = [
        b"Content-Length",
        b"cOnTeNt-LeNgTh",
        b"Transfer-Encoding",
        b"Connection",
        b"Upgrade",
        b"Trailer",
        b"Set-Cookie",
        b"sEt-CoOkIe",
    ];
    let mut ri = 0;
    while ri < reserved_names.len() {
        c.truth("reserved true", is_reserved_response_header(reserved_names[ri]));
        c.truth("classify reserved", classify_response_header_name(reserved_names[ri]) == ResponseHeaderClass::Reserved);
        ri += 1;
    }

    let invalid_names: [&[u8]; 4] = [b"", b"X Bad", b"X(Bad)", b"X:Y"];
    let mut ni = 0;
    while ni < invalid_names.len() {
        c.truth("classify invalid", classify_response_header_name(invalid_names[ni]) == ResponseHeaderClass::InvalidName);
        ni += 1;
    }

    let allowed_names: [&[u8]; 5] = [
        b"Retry-After",
        b"Strict-Transport-Security",
        b"Vary",
        b"Link",
        b"X-Cascabel-Stale",
    ];
    let mut ai = 0;
    while ai < allowed_names.len() {
        c.truth("reserved false", !is_reserved_response_header(allowed_names[ai]));
        c.truth("classify allowed", classify_response_header_name(allowed_names[ai]) == ResponseHeaderClass::Allowed);
        ai += 1;
    }

    let typed_names: [HeaderName; 10] = [
        HeaderName::ContentType,
        HeaderName::Location,
        HeaderName::CacheControl,
        HeaderName::Allow,
        HeaderName::Vary,
        HeaderName::XContentTypeOptions,
        HeaderName::ContentSecurityPolicy,
        HeaderName::ReferrerPolicy,
        HeaderName::XFrameOptions,
        HeaderName::CascabelLocation,
    ];
    let mut ti = 0;
    while ti < typed_names.len() {
        c.truth("typed HeaderName allowed", classify_response_header_name(header_name(typed_names[ti])) == ResponseHeaderClass::Allowed);
        ti += 1;
    }

    // Slice 4: FixedLengthError & FixedLengthFold direct checks.
    c.truth("flf err malformed status", FixedLengthError::MalformedContentLength.status() == 400);
    c.truth("flf err conflicting status", FixedLengthError::ConflictingContentLength.status() == 400);
    c.truth("flf err too large status", FixedLengthError::TooLarge.status() == 413);
    c.truth("flf err te status", FixedLengthError::TransferEncodingNotSupported.status() == 501);
    c.truth("flf absent limit 0", FixedLengthFold::new().finish(0) == Ok(0));
    let flf_other = FixedLengthFold::new().step(b"Host", b"example.com");
    c.truth("flf ignores non-framing header", flf_other == Ok(FixedLengthFold::new()));
    let flf_one = FixedLengthFold::new().step(b"Content-Length", b"05");
    c.truth("flf valid cl 05", matches!(flf_one, Ok(_)));
    if let Ok(f) = flf_one {
        c.truth("flf dup numeric 05+5", matches!(f.step(b"content-length", b"5"), Ok(_)));
        if let Ok(f2) = f.step(b"content-length", b"5") {
            c.truth("flf dup finish exact limit", f2.finish(5) == Ok(5));
            c.truth("flf dup finish too large", f2.finish(4) == Err(FixedLengthError::TooLarge));
        }
        c.truth("flf conflict 05+6", f.step(b"Content-Length", b"6") == Err(FixedLengthError::ConflictingContentLength));
        c.truth("flf te after cl", f.step(b"tRaNsFeR-eNcOdInG", b"chunked") == Err(FixedLengthError::TransferEncodingNotSupported));
    }
    c.truth("flf malformed abc", FixedLengthFold::new().step(b"content-length", b"abc") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed empty", FixedLengthFold::new().step(b"content-length", b"") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed +5", FixedLengthFold::new().step(b"content-length", b"+5") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed comma", FixedLengthFold::new().step(b"content-length", b"5, 5") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed 16 digits", FixedLengthFold::new().step(b"content-length", b"1234567890123456") == Err(FixedLengthError::MalformedContentLength));
    if let Ok(f15) = FixedLengthFold::new().step(b"content-length", b"999999999999999") {
        c.truth("flf 15 digits exact", f15.finish(999999999999999) == Ok(999999999999999));
        c.truth("flf 15 digits over", f15.finish(999999999999998) == Err(FixedLengthError::TooLarge));
    } else {
        c.truth("flf 15 digits step", false);
    }

    std::println!("cascabel_core self-check: {} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
