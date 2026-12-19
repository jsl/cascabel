//! `csrf_check`: cascabel_csrf on concrete bodies (the proved functions, run).
//! Last line: `csrf check: N checks, M failed`.

use cascabel_csrf::{
    epoch_nonce, has_csrf_in_form, has_meta_in_head, hidden_input, insert_token, is_post_form, key_of,
    meta_tag, names_field, nonce_epoch, strip_segments, token_matches, token_message,
};

fn split(body: &[u8]) -> Vec<Vec<u8>> {
    body.split(|b| *b == b'&').map(|s| s.to_vec()).collect()
}

fn join(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, s) in segments.iter().enumerate() {
        if i > 0 {
            out.push(b'&');
        }
        out.extend_from_slice(s);
    }
    out
}

fn main() {
    let (mut n, mut failed) = (0, 0);
    let mut check = |ok: bool, what: &str| {
        n += 1;
        if !ok {
            failed += 1;
            println!("FAIL {}", what);
        }
    };
    check(token_message(b"abc") == b"csrf:abc".to_vec(), "token message");
    check(token_matches(b"0123", b"0123") && !token_matches(b"0123", b"0124") && !token_matches(b"0123", b"012"), "token_matches");
    check(key_of(b"a=b=c") == b"a".to_vec() && key_of(b"abc") == b"abc".to_vec(), "key_of");
    for (seg, field) in [
        (&b"_csrf=1"[..], true),
        (b"_csrf", true),
        (b"%5Fcsrf=1", true),
        (b"%5fcsrf=x", true),
        (b"_%63srf=x", true),
        (b"_csrf_=1", false),
        (b"csrf=1", false),
        (b"title=_csrf", false),
        (b"_csr=1", false),
        (b"+_csrf=1", false),
    ] {
        check(names_field(seg) == field, &format!("names_field({})", String::from_utf8_lossy(seg)));
    }
    let body = b"title=hi&_csrf=abc&%5Fcsrf=def&body=x%26y&_csrf";
    let stripped = join(&strip_segments(&split(body)));
    check(stripped == b"title=hi&body=x%26y".to_vec(), "strip a body");
    check(join(&strip_segments(&split(b"a=1&b=2"))) == b"a=1&b=2".to_vec(), "strip keeps a body without the field");
    check(join(&strip_segments(&split(b"_csrf=1"))).is_empty(), "strip a body that is only the field");
    let nonce = epoch_nonce(&[1, 2, 3, 4, 5, 6, 7, 8], 0x0102_0304_0506_0708);
    check(nonce.len() == 16 && nonce_epoch(&nonce) == Some(0x0102_0304_0506_0708), "epoch round trip");
    check(nonce_epoch(&epoch_nonce(&[0; 8], u64::MAX)) == Some(u64::MAX) && nonce_epoch(&[0; 15]).is_none(), "epoch bounds");
    // HTML CSRF token insertion, escaping, and idempotency / no-duplicate-injection.
    check(hidden_input(b"T\"<>") == b"<input type=\"hidden\" name=\"_csrf\" value=\"T&quot;&lt;&gt;\">".to_vec(), "hidden_input escapes attribute");
    check(meta_tag(b"T&\"") == b"<meta name=\"cascabel-csrf\" content=\"T&amp;&quot;\">".to_vec(), "meta_tag escapes attribute");
    check(is_post_form(b" method=\"post\" action=\"/a\"") && !is_post_form(b" action=\"/s\""), "is_post_form");
    check(has_csrf_in_form(b"<input type=\"hidden\" name=\"_csrf\" value=\"x\"></form>"), "has_csrf_in_form detects existing field");
    check(!has_csrf_in_form(b"</form><form method=\"post\"><input name=\"_csrf\">"), "has_csrf_in_form stops at </form>");
    check(has_meta_in_head(b"<meta name=\"cascabel-csrf\" content=\"x\"></head>"), "has_meta_in_head detects existing meta");
    let page = b"<html><head><title>t</title></head><body><form method=\"post\" action=\"/a\"><button>x</button></form><form action=\"/s\"></form></body></html>";
    let once = insert_token(page, b"TOK");
    let twice = insert_token(&once, b"TOK");
    check(once == twice, "insert_token is idempotent");
    let pre = b"<html><head><meta name=\"cascabel-csrf\" content=\"TOK\"></head><body><form method=\"post\" action=\"/a\"><input type=\"hidden\" name=\"_csrf\" value=\"TOK\"><button>x</button></form></body></html>";
    check(insert_token(pre, b"TOK") == pre.to_vec(), "insert_token does not duplicate structural token");
    println!("csrf check: {} checks, {} failed", n, failed);
    if failed > 0 {
        std::process::exit(1);
    }
}
