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

    std::println!("cascabel_core self-check: {} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
