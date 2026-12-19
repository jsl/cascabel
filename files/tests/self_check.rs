//! Self-check of cascabel_files (Rust dialect; run by files/check-with-rattle.sh as `files_check`).
//!
//! What the proofs do not cover is checked here, against code written independently in this
//! file: a reference multipart reader, a reference sanitiser property, the SHA-256 address,
//! the round trip through the crate's own encoder, a malformed-body corpus with expected
//! refusal codes, boundary edge cases, path traversal attempts, polyglot files, streaming
//! prefixes, a large upload, and the declarations. It prints one line per group and a total.
//!
//! `files_check --fuzz N` runs N extra random mutations (default 20000).

use cascabel_files::{
    blob_dir, blob_path, boundary_of, content_disposition, display_name, download_headers, encode, is_field_name,
    next_part, parse, receive, receive_with_boundary, sniff, temp_path, Boundary, DeclError, Digest, Field, Kind,
    KindSet, Limits, Refusal, Root, Step, UploadDecl, UploadError, Uploads, Visibility, ALL_KINDS, MB,
};

struct Checks {
    passed: u64,
    failed: u64,
    group: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        self.group += 1;
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
    fn done(&mut self, name: &str) {
        println!("{:<28} {} checks", name, self.group);
        self.group = 0;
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
        if n == 0 { 0 } else { self.next() % n }
    }
    fn byte(&mut self) -> u8 {
        (self.next() >> 56) as u8
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }
}

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

fn refusal_code(r: Result<Vec<cascabel_files::Part>, Refusal>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn boundary(text: &[u8]) -> Boundary {
    match Boundary::new(text) {
        Some(b) => b,
        None => panic!("bad test boundary"),
    }
}

fn big_limits() -> Limits {
    Limits::new(1000, 4096, 1 << 30)
}

// ------------------------------------------------------------------ independent references

/// Whether `pat` occurs in `hay` at `i`.
fn occurs(hay: &[u8], i: usize, pat: &[u8]) -> bool {
    i + pat.len() <= hay.len() && &hay[i..i + pat.len()] == pat
}

/// A display name as the crate promises: 1..=100 bytes of [A-Za-z0-9_.-], not starting with '.'.
fn reference_safe_name(n: &[u8]) -> bool {
    !n.is_empty()
        && n.len() <= 100
        && n[0] != b'.'
        && n.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c == b'.')
}

/// A reference reader for the framing (RFC 2046 §5.1.1 as the crate restricts it): returns
/// the content spans and field names, or None. Written from the RFC, not from the crate.
fn reference_parse(body: &[u8], b: &[u8]) -> Option<Vec<(Vec<u8>, usize, usize)>> {
    let mut delim = b"\r\n--".to_vec();
    delim.extend_from_slice(b);
    let mut open = b"--".to_vec();
    open.extend_from_slice(b);
    open.extend_from_slice(b"\r\n");
    if !body.starts_with(&open) {
        return None;
    }
    let mut at = open.len();
    let mut out = Vec::new();
    loop {
        // headers end at the first CRLF CRLF (or immediately, at CRLF)
        let mut p = at;
        let mut name: Option<Vec<u8>> = None;
        loop {
            if p + 2 > body.len() {
                return None;
            }
            if &body[p..p + 2] == b"\r\n" {
                p += 2;
                break;
            }
            let rel = body[p..].windows(2).position(|w| w == b"\r\n")?;
            let line = &body[p..p + rel];
            let lower: Vec<u8> = line.iter().map(|b| b.to_ascii_lowercase()).collect();
            if lower.starts_with(b"content-disposition:") {
                if name.is_some() {
                    return None;
                }
                let key = b"name=\"";
                let k = (0..lower.len()).find(|&k| {
                    lower[k..].starts_with(key) && k > 0 && (lower[k - 1] == b' ' || lower[k - 1] == b';')
                })?;
                let start = k + key.len();
                let end = start + line[start..].iter().position(|&c| c == b'"')?;
                name = Some(line[start..end].to_vec());
            }
            p = p + rel + 2;
        }
        let start = p;
        let mut e = start;
        while !occurs(body, e, &delim) {
            e += 1;
            if e > body.len() {
                return None;
            }
        }
        out.push((name?, start, e));
        let after = e + delim.len();
        if after + 2 > body.len() {
            return None;
        }
        if &body[after..after + 2] == b"--" {
            let rest = &body[after + 2..];
            if rest.is_empty() || rest == b"\r\n" {
                return Some(out);
            }
            return None;
        }
        if &body[after..after + 2] != b"\r\n" {
            return None;
        }
        at = after + 2;
    }
}

/// Every property the proofs state of a parse, checked again at run time.
fn parts_sound(c: &mut Checks, body: &[u8], b: &Boundary, parts: &[cascabel_files::Part], what: &str) {
    let d = b.delimiter();
    for p in parts {
        let ok = p.start() <= p.end()
            && p.end() <= body.len()
            && occurs(body, p.end(), d)
            && !(p.start()..p.end()).any(|j| occurs(body, j, d))
            && is_field_name(p.name())
            && reference_safe_name(p.filename());
        c.check(ok, what);
    }
}

// ------------------------------------------------------------------ groups

fn check_sniff(c: &mut Checks) {
    let png = [137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13];
    let cases: Vec<(Vec<u8>, Option<&str>, &str)> = vec![
        (png.to_vec(), Some("png"), "png"),
        (png[..7].to_vec(), None, "png cut to 7 bytes"),
        (vec![0xFF, 0xD8, 0xFF, 0xE0], Some("jpeg"), "jpeg"),
        (vec![0xFF, 0xD8], None, "jpeg cut"),
        (b"GIF89a\x01\x00".to_vec(), Some("gif"), "gif89a"),
        (b"GIF87a\x01\x00".to_vec(), Some("gif"), "gif87a"),
        (b"GIF86a".to_vec(), Some("text"), "gif86a is just text"),
        (b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec(), Some("webp"), "webp"),
        (b"RIFF\x10\x00\x00\x00WAVEfmt ".to_vec(), None, "riff wave is neither"),
        (b"%PDF-1.7\n".to_vec(), Some("pdf"), "pdf"),
        (b"PK\x03\x04\x14\x00".to_vec(), Some("zip"), "zip"),
        (b"hello, world\n".to_vec(), Some("text"), "ascii text"),
        ("caf\u{e9} \u{1F600}\r\n\ttab".as_bytes().to_vec(), Some("text"), "utf-8 text"),
        (b"".to_vec(), None, "empty"),
        (b"abc\x00def".to_vec(), None, "NUL is not text"),
        (b"abc\x1bdef".to_vec(), None, "ESC is not text"),
        (b"abc\x7fdef".to_vec(), None, "DEL is not text"),
        (vec![b'a', 0xC3], None, "cut UTF-8 is not text"),
        (vec![0xED, 0xA0, 0x80], None, "surrogate is not text"),
        // polyglots: the first magic wins, and the kind's headers make it inert
        (b"GIF89a/*<script>alert(1)</script>*/".to_vec(), Some("gif"), "GIF+JS polyglot is a gif"),
        (b"%PDF-1.4\n<html><script>x</script>".to_vec(), Some("pdf"), "PDF+HTML polyglot is a pdf"),
        (b"<!doctype html><script>alert(1)</script>".to_vec(), Some("text"), "HTML is only text"),
        (b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>".to_vec(), Some("text"), "SVG is only text"),
        (b"PK\x03\x04<html>".to_vec(), Some("zip"), "ZIP+HTML is a zip"),
    ];
    for (bytes, want, what) in cases.iter() {
        let got = sniff(bytes).map(|k| k.name());
        c.check(got == *want, what);
    }
    // every inline-safe kind is an image; nothing else is
    for k in ALL_KINDS.iter() {
        let img = matches!(k, Kind::Png | Kind::Jpeg | Kind::Gif | Kind::Webp);
        c.check(k.inline_safe() == img, k.name());
    }
    c.done("sniff and polyglots");
}

fn check_names(c: &mut Checks, rng: &mut Rng) {
    let cases: Vec<(&[u8], &[u8])> = vec![
        (b"report.pdf", b"report.pdf"),
        (b"../../etc/passwd", b"passwd"),
        (b"..\\..\\windows\\system32\\cmd.exe", b"cmd.exe"),
        (b"C:\\Users\\me\\evil.exe", b"evil.exe"),
        (b"/absolute/path/x.png", b"x.png"),
        (b".htaccess", b"htaccess"),
        (b"...", b"file"),
        (b"", b"file"),
        (b"/", b"file"),
        (b"dir/", b"file"),
        (b"a\r\nb.txt", b"a__b.txt"),
        (b"\"quoted\"; filename=evil.html", b"_quoted___filename_evil.html"),
        ("r\u{e9}sum\u{e9}.pdf".as_bytes(), b"r_sum_.pdf"),
        (b"%2e%2e%2fsecret", b"_2e_2e_2fsecret"),
        (b"nul\x00byte", b"nul_byte"),
        (b" leading space", b"_leading_space"),
        (b"..\x00/..", b"file"),
    ];
    for (raw, want) in cases.iter() {
        let got = display_name(raw);
        c.check(&got[..] == *want, &format!("display_name {:?} -> {:?}", s(raw), s(&got)));
    }
    let long = vec![b'a'; 300];
    c.check(display_name(&long).len() == 100, "display_name truncates to 100");
    for _ in 0..20000 {
        let n = rng.below(130) as usize;
        let raw = rng.bytes(n);
        c.check(reference_safe_name(&display_name(&raw)), "display_name property on random bytes");
    }
    // field names
    c.check(is_field_name(b"receipt"), "field name");
    c.check(is_field_name(b"a.b-c_D9"), "field name chars");
    c.check(!is_field_name(b""), "empty field name");
    c.check(!is_field_name(&[b'a'; 65]), "65-byte field name");
    c.check(is_field_name(&[b'a'; 64]), "64-byte field name");
    c.check(!is_field_name(b"a b"), "space in field name");
    c.check(!is_field_name(b"files[]"), "brackets in field name");
    c.done("names and traversal");
}

fn check_paths(c: &mut Checks) {
    let d = Digest::of(b"abc");
    let hex = d.hex();
    c.check(&hex[..] == b"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "sha256 abc");
    let e = Digest::of(b"");
    c.check(&e.hex()[..] == b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "sha256 empty");
    match Digest::from_hex(&hex) {
        Some(back) => c.check(back.same(&d), "from_hex round trip"),
        None => c.check(false, "from_hex round trip"),
    }
    let mut upper = hex.clone();
    upper[0] = b'B';
    c.check(Digest::from_hex(&upper).is_none(), "from_hex refuses upper case");
    c.check(Digest::from_hex(&hex[..63]).is_none(), "from_hex refuses 63 digits");
    c.check(Digest::from_hex(b"../../../../etc/passwd").is_none(), "from_hex refuses a path");
    let mut z = hex.clone();
    z[10] = b'g';
    c.check(Digest::from_hex(&z).is_none(), "from_hex refuses g");

    for good in [&b"/srv/files"[..], b"/srv/uploads-1/x_y", b"/a"] {
        c.check(Root::new(good).is_some(), &format!("root {}", s(good)));
    }
    for bad in [
        &b"relative/dir"[..], b"/", b"", b"/a/", b"/a/../b", b"/a/./b", b"/a/.hidden", b"/a b", b"/a\x00b", b"//x/.",
        b"/caf\xc3\xa9",
    ] {
        c.check(Root::new(bad).is_none(), &format!("root refused {:?}", s(bad)));
    }
    let root = match Root::new(b"/srv/files") {
        Some(r) => r,
        None => panic!("root"),
    };
    let p = blob_path(&root, &d);
    c.check(
        &p[..] == &b"/srv/files/ba/78/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"[..],
        "blob_path layout",
    );
    c.check(&blob_dir(&root, &d)[..] == b"/srv/files/ba/78", "blob_dir layout");
    let t = temp_path(&root, &[0xde, 0xad, 0xbe, 0xef]);
    c.check(&t[..] == b"/srv/files/tmp/deadbeef", "temp_path layout");
    // traversal: no digest can produce anything but [0-9a-f/] after the root
    let mut rng = Rng(7);
    for _ in 0..2000 {
        let len = rng.below(40) as usize;
        let content = rng.bytes(len);
        let p = blob_path(&root, &Digest::of(&content));
        let tail = &p[b"/srv/files".len()..];
        c.check(
            p.starts_with(b"/srv/files/") && tail.len() == 71 && tail.iter().all(|&b| b == b'/' || b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "blob_path stays under the root",
        );
    }
    c.done("digests and paths");
}

fn check_headers(c: &mut Checks) {
    for k in ALL_KINDS.iter() {
        for &want in [false, true].iter() {
            let v = content_disposition(*k, b"x.bin", want);
            let inline = want && k.inline_safe();
            let prefix: &[u8] = if inline { b"inline; filename=\"" } else { b"attachment; filename=\"" };
            c.check(v.starts_with(prefix), &format!("disposition of {} (inline asked {})", k.name(), want));
        }
    }
    let v = content_disposition(Kind::PlainText, b"\"; filename=evil.html\r\nSet-Cookie: x=1", true);
    c.check(&v[..] == &b"attachment; filename=\"___filename_evil.html__Set-Cookie__x_1\""[..], "header injection is inert");
    c.check(v.iter().all(|&b| b >= 32 && b < 127), "disposition is printable");
    c.check(v.iter().filter(|&&b| b == b'"').count() == 2, "disposition has two quotes");
    let h = download_headers(Kind::Pdf, b"a.pdf", true, Visibility::TenantPrivate);
    c.check(h.content_type() == b"application/pdf", "pdf content type");
    c.check(h.disposition().starts_with(b"attachment;"), "pdf is never inline");
    c.check(h.content_type_options() == b"nosniff", "nosniff");
    c.check(h.content_security_policy() == b"default-src 'none'; sandbox", "csp sandbox");
    c.check(h.cache_control() == b"private, no-store", "private cache");
    let h = download_headers(Kind::Png, b"a.png", true, Visibility::Public);
    c.check(h.disposition().starts_with(b"inline;"), "png may be inline");
    c.check(h.cache_control().starts_with(b"public"), "public cache");
    let h = download_headers(Kind::PlainText, b"a.html", true, Visibility::Public);
    c.check(h.content_type() == b"text/plain; charset=utf-8" && h.disposition().starts_with(b"attachment;"), "html-as-text is an attachment");
    c.done("download headers");
}

fn check_boundaries(c: &mut Checks) {
    let ok: Vec<&[u8]> = vec![b"x", b"----WebKitFormBoundary7MA4YWxkTrZu0gW", b"a'()+_,-./:=?z", b"with space x", &[b'b'; 70]];
    for b in ok.iter() {
        c.check(Boundary::new(b).is_some(), &format!("boundary {}", s(b)));
    }
    let bad: Vec<&[u8]> = vec![b"", b"trailing ", b"semi;colon", b"quote\"", b"cr\r", &[b'b'; 71], b"\xc3\xa9"];
    for b in bad.iter() {
        c.check(Boundary::new(b).is_none(), &format!("boundary refused {:?}", s(b)));
    }
    let b71_dup = format!("multipart/form-data; boundary={}; boundary=ok", "b".repeat(71));
    let cts: Vec<(&[u8], Option<&[u8]>)> = vec![
        (b"multipart/form-data; boundary=abc", Some(b"abc")),
        (b"Multipart/Form-Data; BOUNDARY=abc", Some(b"abc")),
        (b"multipart/form-data;boundary=\"a b:c\"", Some(b"a b:c")),
        (b"  multipart/form-data ; charset=utf-8; boundary=x1 ", Some(b"x1")),
        (b"multipart/form-data", None),
        (b"multipart/form-data; boundary=", None),
        (b"multipart/form-data; boundary=a; boundary=b", None),
        (b"multipart/form-data; boundary=\"\"; boundary=ok", None),
        (b71_dup.as_bytes(), None),
        (b"multipart/mixed; boundary=abc", None),
        (b"multipart/form-datax; boundary=abc", None),
        (b"text/plain; boundary=abc", None),
        (b"multipart/form-data; boundary=\"unterminated", None),
        (b"multipart/form-data; boundary=\"ends in space \"", None),
        (b"application/x-www-form-urlencoded", None),
    ];
    for (ct, want) in cts.iter() {
        let got = boundary_of(ct);
        let same = match (&got, want) {
            (Some(b), Some(w)) => b.text() == *w,
            (None, None) => true,
            _ => false,
        };
        c.check(same, &format!("boundary_of {:?}", s(ct)));
    }
    c.done("boundaries and content types");
}

fn body(parts: &[&[u8]], b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if i == 0 {
            out.extend_from_slice(b"--");
        } else {
            out.extend_from_slice(b"\r\n--");
        }
        out.extend_from_slice(b);
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(p);
    }
    out.extend_from_slice(b"\r\n--");
    out.extend_from_slice(b);
    out.extend_from_slice(b"--\r\n");
    out
}

fn check_corpus(c: &mut Checks) {
    let b = boundary(b"XyZ");
    let lim = big_limits();
    let field = b"Content-Disposition: form-data; name=\"a\"\r\n\r\nhello" as &[u8];
    let good = body(&[field], b"XyZ");
    c.check(refusal_code(parse(&good, &b, &lim)) == "ok", "a minimal body parses");
    let cases: Vec<(Vec<u8>, &str, &str)> = vec![
        (b"".to_vec(), "files.multipart.no_opening", "empty body"),
        (b"preamble\r\n--XyZ\r\n".to_vec(), "files.multipart.no_opening", "a preamble is refused"),
        (b"--XyZ\r\n".to_vec(), "files.multipart.truncated", "only the opening"),
        (b"--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello".to_vec(), "files.multipart.truncated", "no closing delimiter"),
        (b"--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--XyZ".to_vec(), "files.multipart.truncated", "closing cut after boundary"),
        (b"--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--XyZ-".to_vec(), "files.multipart.truncated", "closing cut after one dash"),
        (b"--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--XyZxx".to_vec(), "files.multipart.bad_delimiter", "delimiter then junk"),
        (body(&[b"\r\nhello"], b"XyZ"), "files.multipart.no_disposition", "no headers"),
        (body(&[b"Content-Type: text/plain\r\n\r\nhello"], b"XyZ"), "files.multipart.no_disposition", "no disposition"),
        (body(&[b"Content-Disposition: attachment; name=\"a\"\r\n\r\nx"], b"XyZ"), "files.multipart.bad_disposition", "not form-data"),
        (body(&[b"Content-Disposition: form-data\r\n\r\nx"], b"XyZ"), "files.multipart.bad_disposition", "no name"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"; name=\"b\"\r\n\r\nx"], b"XyZ"), "files.multipart.bad_disposition", "two names"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"; filename=\"x\"; filename=\"y\"\r\n\r\nx"], b"XyZ"), "files.multipart.bad_disposition", "two filenames"),
        (body(&[b"Content-Disposition: form-data; name=\"a\r\n\r\nx"], b"XyZ"), "files.multipart.bad_disposition", "unterminated quote"),
        (body(&[b"Content-Disposition: form-data; name=\"a\" junk\r\n\r\nx"], b"XyZ"), "files.multipart.bad_disposition", "junk after a parameter"),
        (body(&[b"Content-Disposition: form-data; name=\"a b\"\r\n\r\nx"], b"XyZ"), "files.multipart.bad_field_name", "space in name"),
        (body(&[b"Content-Disposition: form-data; name=\"\"\r\n\r\nx"], b"XyZ"), "files.multipart.bad_field_name", "empty name"),
        (body(&[b"Content-Disposition: form-data; name=\"../x\"\r\n\r\nx"], b"XyZ"), "files.multipart.bad_field_name", "traversal in a field name"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\nx"], b"XyZ"), "files.multipart.bad_header", "two dispositions"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"\r\nX-Evil\x00: 1\r\n\r\nx"], b"XyZ"), "files.multipart.bad_header", "NUL in a header"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"\r\nno colon here\r\n\r\nx"], b"XyZ"), "files.multipart.bad_header", "header without colon"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"\r\n: empty name\r\n\r\nx"], b"XyZ"), "files.multipart.bad_header", "empty header name"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"\nContent-Type: x\r\n\r\nx"], b"XyZ"), "files.multipart.bad_header", "bare LF in headers"),
        (body(&[b"Content-Disposition: form-data; name=\"a\"\r\n\r\nx"], b"XyZ").into_iter().chain(b"junk".iter().copied()).collect(), "files.multipart.trailing_bytes", "epilogue"),
    ];
    for (bytes, want, what) in cases.iter() {
        let got = refusal_code(parse(bytes, &b, &lim));
        c.check(got == *want, &format!("{}: got {} want {}", what, got, want));
    }
    // header too long
    let mut long = b"Content-Disposition: form-data; name=\"a\"\r\nX-Pad: ".to_vec();
    long.extend(std::iter::repeat(b'p').take(5000));
    long.extend_from_slice(b"\r\n\r\nx");
    c.check(refusal_code(parse(&body(&[&long], b"XyZ"), &b, &lim)) == "files.multipart.header_too_long", "long header");
    // an unterminated header line longer than the limit
    let mut open = b"--XyZ\r\n".to_vec();
    open.extend(std::iter::repeat(b'h').take(5000));
    c.check(refusal_code(parse(&open, &b, &lim)) == "files.multipart.header_too_long", "endless header line");
    // too many parts, too large
    let many: Vec<&[u8]> = vec![field; 5];
    let small = Limits::new(4, 1024, 1 << 20);
    c.check(refusal_code(parse(&body(&many, b"XyZ"), &b, &small)) == "files.multipart.too_many_parts", "five parts over a limit of four");
    let tiny = Limits::new(4, 1024, 10);
    c.check(refusal_code(parse(&good, &b, &tiny)) == "files.multipart.too_large", "body over max_total");
    // a CRLF epilogue is fine; filename* is ignored; unknown headers are ignored
    let mut crlf = good.clone();
    crlf.truncate(crlf.len() - 2);
    c.check(refusal_code(parse(&crlf, &b, &lim)) == "ok", "closing without CRLF");
    let ext = body(&[b"content-disposition: FORM-DATA; NAME=a; filename*=UTF-8''x.txt\r\nX-Other: y\r\n\r\nv"], b"XyZ");
    c.check(refusal_code(parse(&ext, &b, &lim)) == "ok", "case-insensitive disposition, token value, filename* ignored");
    c.done("malformed corpus");
}

fn check_edges(c: &mut Checks) {
    let b = boundary(b"bnd");
    let lim = big_limits();
    let mk = |data: &[u8]| -> Vec<u8> {
        let mut p = b"Content-Disposition: form-data; name=\"f\"; filename=\"x.bin\"\r\n\r\n".to_vec();
        p.extend_from_slice(data);
        body(&[&p], b"bnd")
    };
    let datas: Vec<&[u8]> = vec![
        b"",
        b"--bnd",
        b"x--bnd--",
        b"\r\n--bn",
        b"\r\n-",
        b"\r",
        b"\r\n",
        b"\r\n\r\n",
        b"--bnd\r\n",
        b"\n--bnd",
        b"\r--bnd",
        b"\r\n--BND",
    ];
    for d in datas.iter() {
        let bytes = mk(d);
        match parse(&bytes, &b, &lim) {
            Ok(parts) => {
                c.check(parts.len() == 1 && &bytes[parts[0].start()..parts[0].end()] == *d, &format!("edge content {:?} survives", s(d)));
                parts_sound(c, &bytes, &b, &parts, "edge soundness");
            }
            Err(e) => c.check(false, &format!("edge content {:?} refused {}", s(d), e.code())),
        }
    }
    // content that holds the delimiter cannot be a part: it ends the part there
    let bytes = mk(b"\r\n--bnd\r\nContent-Disposition: form-data; name=\"g\"\r\n\r\nsmuggled");
    match parse(&bytes, &b, &lim) {
        Ok(parts) => {
            c.check(parts.len() == 2 && parts[0].len() == 0, "an embedded delimiter splits the part (as the RFC says)");
            parts_sound(c, &bytes, &b, &parts, "embedded delimiter soundness");
        }
        Err(_) => c.check(false, "embedded delimiter"),
    }
    // the encoder refuses content holding the delimiter
    let f = vec![Field::file(b"f", b"x.bin", b"a\r\n--bnd")];
    c.check(encode(&b, &f).is_none(), "encoder refuses content holding the delimiter");
    let f = vec![Field::text(b"bad name", b"v")];
    c.check(encode(&b, &f).is_none(), "encoder refuses a bad field name");
    let f = vec![Field::file(b"f", b"../x", b"v")];
    c.check(encode(&b, &f).is_none(), "encoder refuses an unsafe filename");
    // a boundary that is a prefix of a line in the content
    let b2 = boundary(b"a");
    let mut p = b"Content-Disposition: form-data; name=\"f\"\r\n\r\n".to_vec();
    p.extend_from_slice(b"--ab\r\n-a");
    let bytes = body(&[&p], b"a");
    c.check(refusal_code(parse(&bytes, &b2, &lim)) == "ok", "one-byte boundary");
    c.done("boundary edge cases");
}

fn random_field(rng: &mut Rng, i: usize) -> (Vec<u8>, Option<Vec<u8>>, Vec<u8>) {
    let name = format!("f{}_{}", i, rng.below(1000)).into_bytes();
    let filename = if rng.below(2) == 0 {
        None
    } else {
        let len = 1 + rng.below(20) as usize;
        Some(display_name(&rng.bytes(len)))
    };
    let n = match rng.below(4) {
        0 => 0,
        1 => rng.below(8) as usize,
        2 => rng.below(300) as usize,
        _ => rng.below(5000) as usize,
    };
    let mut data = rng.bytes(n);
    // seed bytes that look like delimiters
    if n > 8 && rng.below(2) == 0 {
        let k = rng.below((n - 6) as u64) as usize;
        data[k] = b'\r';
        data[k + 1] = b'\n';
        data[k + 2] = b'-';
        data[k + 3] = b'-';
    }
    (name, filename, data)
}

fn check_round_trip(c: &mut Checks, rng: &mut Rng) {
    let lim = big_limits();
    let mut encoded = 0;
    for round in 0..3000 {
        let btext = match round % 3 {
            0 => b"----cascabel7MA4YWxkTrZu0gW".to_vec(),
            1 => format!("b{}", rng.below(100)).into_bytes(),
            _ => b"x".to_vec(),
        };
        let b = boundary(&btext);
        let count = 1 + rng.below(6) as usize;
        let fields: Vec<(Vec<u8>, Option<Vec<u8>>, Vec<u8>)> = (0..count).map(|i| random_field(rng, i)).collect();
        let encoder: Vec<Field> = fields
            .iter()
            .map(|(n, f, d)| match f {
                Some(f) => Field::file(n, f, d),
                None => Field::text(n, d),
            })
            .collect();
        let bytes = match encode(&b, &encoder) {
            Some(b) => b,
            None => {
                // only when some content holds the delimiter
                let mut delim = b"\r\n--".to_vec();
                delim.extend_from_slice(&btext);
                c.check(fields.iter().any(|(_, _, d)| d.windows(delim.len()).any(|w| w == &delim[..])), "encoder refused only a delimiter in content");
                continue;
            }
        };
        encoded += 1;
        match parse(&bytes, &b, &lim) {
            Ok(parts) => {
                let same = parts.len() == fields.len()
                    && parts.iter().zip(fields.iter()).all(|(p, (n, f, d))| {
                        p.name() == &n[..]
                            && &bytes[p.start()..p.end()] == &d[..]
                            && match f {
                                Some(f) => p.filename() == &f[..] && p.is_file() == true,
                                None => !p.is_file(),
                            }
                    });
                c.check(same, "round trip");
                parts_sound(c, &bytes, &b, &parts, "round trip soundness");
                let r = reference_parse(&bytes, &btext);
                let agree = match r {
                    Some(rp) => rp.len() == parts.len()
                        && rp.iter().zip(parts.iter()).all(|((n, s0, e0), p)| &n[..] == p.name() && *s0 == p.start() && *e0 == p.end()),
                    None => false,
                };
                c.check(agree, "round trip agrees with the reference reader");
            }
            Err(e) => c.check(false, &format!("round trip refused: {}", e.code())),
        }
    }
    c.check(encoded > 2500, "most rounds encoded");
    c.done("round trip (encoder, parser, reference)");
}

fn mutate(rng: &mut Rng, bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let k = 1 + rng.below(4);
    for _ in 0..k {
        if out.is_empty() {
            out.push(rng.byte());
            continue;
        }
        let at = rng.below(out.len() as u64) as usize;
        match rng.below(6) {
            0 => out[at] = rng.byte(),
            1 => out.insert(at, b"\r\n-"[rng.below(3) as usize]),
            2 => {
                out.remove(at);
            }
            3 => out.truncate(at),
            4 => {
                let piece: Vec<u8> = out[at..(at + 8).min(out.len())].to_vec();
                let to = rng.below(out.len() as u64) as usize;
                for (i, b) in piece.into_iter().enumerate() {
                    out.insert(to + i, b);
                }
            }
            _ => out[at] = b"\r\n-\"; =:"[rng.below(8) as usize],
        }
    }
    out
}

fn check_fuzz(c: &mut Checks, rng: &mut Rng, rounds: usize) {
    let b = boundary(b"fz");
    let lim = Limits::new(16, 256, 1 << 20);
    let mut seeds = Vec::new();
    for i in 0..20 {
        let count = 1 + (i % 4);
        let fields: Vec<Field> = (0..count)
            .map(|j| {
                let (n, f, d) = random_field(rng, j);
                match f {
                    Some(f) => Field::file(&n, &f, &d[..d.len().min(200)]),
                    None => Field::text(&n, &d[..d.len().min(200)]),
                }
            })
            .collect();
        if let Some(bytes) = encode(&b, &fields) {
            seeds.push(bytes);
        }
    }
    let mut ok = 0u64;
    let mut agreed = 0u64;
    for r in 0..rounds {
        let seed = &seeds[r % seeds.len()];
        let bytes = mutate(rng, seed);
        let ours = parse(&bytes, &b, &lim);
        match &ours {
            Ok(parts) => {
                ok += 1;
                parts_sound(c, &bytes, &b, parts, "fuzz soundness");
                if let Some(rp) = reference_parse(&bytes, b"fz") {
                    let same = rp.len() == parts.len()
                        && rp.iter().zip(parts.iter()).all(|((n, s0, e0), p)| &n[..] == p.name() && *s0 == p.start() && *e0 == p.end());
                    c.check(same, "fuzz: accepted bodies agree with the reference reader");
                    agreed += 1;
                } else {
                    c.check(false, &format!("fuzz: crate accepted what the reference refused: {:?}", s(&bytes)));
                }
            }
            Err(_) => c.check(true, "fuzz refusal"),
        }
    }
    println!("    fuzz: {} rounds, {} accepted, {} compared with the reference", rounds, ok, agreed);
    c.done("mutation fuzz");
}

fn check_streaming(c: &mut Checks, rng: &mut Rng) {
    let b = boundary(b"st");
    let lim = big_limits();
    for _ in 0..60 {
        let count = 1 + rng.below(3) as usize;
        let fields: Vec<Field> = (0..count)
            .map(|j| {
                let (n, f, d) = random_field(rng, j);
                let d = &d[..d.len().min(120)];
                match f {
                    Some(f) => Field::file(&n, &f, d),
                    None => Field::text(&n, d),
                }
            })
            .collect();
        let bytes = match encode(&b, &fields) {
            Some(x) => x,
            None => continue,
        };
        let at = b"--st\r\n".len();
        let full = match next_part(&bytes, at, &b, &lim, true) {
            Step::Got(p, next, _) => (p.start(), p.end(), next),
            _ => {
                c.check(false, "first part of a whole body");
                continue;
            }
        };
        for cut in at..bytes.len() {
            match next_part(&bytes[..cut], at, &b, &lim, false) {
                Step::NeedMore => c.check(true, "prefix asks for more"),
                Step::Got(p, next, _) => c.check((p.start(), p.end(), next) == full, "a prefix gives the same part or none"),
                Step::Refused(r) => c.check(false, &format!("prefix of a good body refused: {}", r.code())),
            }
        }
    }
    c.done("streaming prefixes");
}

fn check_large(c: &mut Checks) {
    let b = boundary(b"large");
    let size = 64 * 1024 * 1024;
    let mut data = vec![0u8; size];
    let mut rng = Rng(99);
    for chunk in data.chunks_mut(8) {
        let v = rng.next().to_le_bytes();
        for (d, s) in chunk.iter_mut().zip(v.iter()) {
            *d = *s;
        }
    }
    let f = vec![Field::file(b"big", b"big.bin", &data)];
    let bytes = match encode(&b, &f) {
        Some(x) => x,
        None => panic!("large encode"),
    };
    let start = std::time::Instant::now();
    let lim = Limits::new(2, 1024, size + 4096);
    match parse(&bytes, &b, &lim) {
        Ok(parts) => c.check(parts.len() == 1 && parts[0].len() == size, "64 MiB upload parses"),
        Err(e) => c.check(false, &format!("64 MiB upload refused {}", e.code())),
    }
    let ms = start.elapsed().as_millis();
    println!("    64 MiB body parsed in {} ms", ms);
    let small = Limits::new(2, 1024, size);
    c.check(refusal_code(parse(&bytes, &b, &small)) == "files.multipart.too_large", "64 MiB over a 64 MiB body limit is refused");
    // adversarial: content made of near-delimiters
    let mut evil = Vec::new();
    while evil.len() < 8 * 1024 * 1024 {
        evil.extend_from_slice(b"\r\n--larg");
    }
    let f = vec![Field::file(b"big", b"big.bin", &evil)];
    let bytes = match encode(&b, &f) {
        Some(x) => x,
        None => panic!("evil encode"),
    };
    let start = std::time::Instant::now();
    match parse(&bytes, &b, &Limits::new(2, 1024, 1 << 30)) {
        Ok(parts) => c.check(parts.len() == 1 && parts[0].len() == evil.len(), "8 MiB of near-delimiters parses"),
        Err(e) => c.check(false, &format!("near-delimiters refused {}", e.code())),
    }
    println!("    8 MiB of near-delimiters parsed in {} ms", start.elapsed().as_millis());
    c.done("large uploads");
}

fn decls() -> Vec<UploadDecl> {
    vec![
        UploadDecl::private(b"receipt", &[Kind::Pdf, Kind::Png, Kind::Jpeg], 5 * MB),
        UploadDecl::public(b"avatar", &[Kind::Png, Kind::Jpeg, Kind::Webp], 2 * MB),
    ]
}

fn uploads() -> Uploads {
    match Uploads::with_text_fields(&decls(), 2, 200) {
        Ok(u) => u,
        Err(e) => panic!("decls: {}", e.code()),
    }
}

fn upload_code(r: Result<cascabel_files::Received, UploadError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn check_decls(c: &mut Checks) {
    let derr = |r: Result<Uploads, DeclError>| match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    };
    c.check(derr(Uploads::new(&decls())) == "ok", "good declarations");
    c.check(derr(Uploads::new(&[])) == "files.decl.field_count", "no declarations");
    c.check(derr(Uploads::new(&[UploadDecl::private(b"a b", &[Kind::Png], MB)])) == "files.decl.field_name", "bad field name");
    c.check(derr(Uploads::new(&[UploadDecl::private(b"a", &[], MB)])) == "files.decl.no_kinds", "no kinds");
    c.check(derr(Uploads::new(&[UploadDecl::private(b"a", &[Kind::Png], 0)])) == "files.decl.file_size", "zero size");
    c.check(derr(Uploads::new(&[UploadDecl::private(b"a", &[Kind::Png], 257 * MB)])) == "files.decl.file_size", "over 256 MiB");
    let dup = [UploadDecl::private(b"a", &[Kind::Png], MB), UploadDecl::public(b"a", &[Kind::Png], MB)];
    c.check(derr(Uploads::new(&dup)) == "files.decl.duplicate_field", "duplicate field");
    let three = [
        UploadDecl::private(b"a", &[Kind::Png], 200 * MB),
        UploadDecl::private(b"b", &[Kind::Png], 200 * MB),
        UploadDecl::private(b"c", &[Kind::Png], 200 * MB),
    ];
    c.check(derr(Uploads::new(&three)) == "files.decl.body_size", "over 512 MiB together");
    c.check(derr(Uploads::with_text_fields(&decls(), 65, 10)) == "files.decl.text_allowance", "too many text fields");
    let u = uploads();
    let l = u.limits();
    c.check(l.max_parts() == 4, "limits: parts");
    c.check(l.max_total() as u64 == 1024 + 5 * MB + 1024 + 2 * MB + 1024 + 2 * (200 + 1024), "limits: total");
    c.check(KindSet::of(&[Kind::Pdf]).allows(Kind::Pdf) && !KindSet::of(&[Kind::Pdf]).allows(Kind::Png), "kind set");
    c.check(KindSet::images().allows(Kind::Webp) && !KindSet::images().allows(Kind::PlainText), "images set");

    let ct = b"multipart/form-data; boundary=dd";
    let b = boundary(b"dd");
    let pdf = b"%PDF-1.7\n1 0 obj\n".to_vec();
    let png = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3];
    let enc = |fs: Vec<Field>| -> Vec<u8> {
        match encode(&b, &fs) {
            Some(x) => x,
            None => panic!("encode"),
        }
    };
    let ok = enc(vec![Field::file(b"receipt", b"r.pdf", &pdf), Field::text(b"note", b"thanks"), Field::file(b"avatar", b"me.png", &png)]);
    match receive(&u, ct, &ok) {
        Ok(r) => {
            c.check(r.files().len() == 2 && r.fields().len() == 1, "received two files and one field");
            c.check(r.files()[0].kind().name() == "pdf" && r.files()[0].field() == b"receipt", "receipt is a pdf");
            c.check(r.files()[1].kind().name() == "png" && r.files()[1].visibility().name() == "public", "avatar is a public png");
            c.check(r.fields()[0].value() == b"thanks", "plain field value");
        }
        Err(e) => c.check(false, &format!("good upload refused {}", e.code())),
    }
    match receive_with_boundary(&u, &b, &ok) {
        Ok(r) => {
            c.check(r.files().len() == 2 && r.fields().len() == 1, "receive_with_boundary: two files and one field");
            c.check(r.files()[0].kind().name() == "pdf" && r.files()[0].field() == b"receipt", "receive_with_boundary: receipt is pdf");
        }
        Err(e) => c.check(false, &format!("receive_with_boundary refused {}", e.code())),
    }
    let wrong_b = boundary(b"other");
    c.check(
        upload_code(receive_with_boundary(&u, &wrong_b, &ok)) == "files.multipart.no_opening",
        "receive_with_boundary: mismatched boundary refused",
    );
    let cases: Vec<(Vec<u8>, &[u8], &str, &str)> = vec![
        (ok.clone(), b"text/plain", "files.multipart.content_type", "not multipart"),
        (enc(vec![Field::file(b"other", b"x.pdf", &pdf)]), ct, "files.upload.unknown_field", "undeclared file field"),
        (enc(vec![Field::file(b"receipt", b"x.pdf", &pdf), Field::file(b"receipt", b"y.pdf", &pdf)]), ct, "files.upload.duplicate_field", "two files for one field"),
        (enc(vec![Field::text(b"receipt", b"not a file")]), ct, "files.upload.not_a_file", "text in a file field"),
        (enc(vec![Field::file(b"receipt", b"x.pdf", b"")]), ct, "files.upload.empty_file", "empty file"),
        (enc(vec![Field::file(b"avatar", b"x.png", &[&png[..], &vec![0u8; 3 * MB as usize]].concat())]), ct, "files.upload.too_large", "avatar over 2 MiB"),
        (enc(vec![Field::file(b"receipt", b"x.exe", b"MZ\x90\x00\x03")]), ct, "files.upload.unrecognised_kind", "an executable"),
        (enc(vec![Field::file(b"receipt", b"x.pdf", b"GIF89a....")]), ct, "files.upload.kind_not_allowed", "a GIF named .pdf"),
        (enc(vec![Field::file(b"avatar", b"x.png", b"<svg onload=alert(1)>")]), ct, "files.upload.kind_not_allowed", "SVG as an avatar"),
        (enc(vec![Field::text(b"a", b"1"), Field::text(b"b", b"2"), Field::text(b"c", b"3")]), ct, "files.upload.too_many_fields", "three text fields"),
        (enc(vec![Field::text(b"a", &[b'x'; 201])]), ct, "files.upload.field_too_long", "long text field"),
        (enc(vec![Field::text(b"a", b"\xff\xfe")]), ct, "files.upload.field_not_text", "binary text field"),
        (enc(vec![Field::text(b"a", b"1"), Field::text(b"a", b"2")]), ct, "files.upload.duplicate_field", "two values for a field"),
    ];
    for (bytes, ctype, want, what) in cases.iter() {
        let got = upload_code(receive(&u, ctype, bytes));
        c.check(got == *want, &format!("{}: got {} want {}", what, got, want));
    }
    // a browser's empty part for "no file chosen" is simply absent
    let none = b"--dd\r\nContent-Disposition: form-data; name=\"receipt\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n--dd--\r\n".to_vec();
    match receive(&u, ct, &none) {
        Ok(r) => c.check(r.files().is_empty(), "no file chosen"),
        Err(e) => c.check(false, &format!("no file chosen refused {}", e.code())),
    }
    // stable, distinct codes
    let mut codes: Vec<&str> = vec![
        Refusal::BadContentType, Refusal::BodyTooLarge, Refusal::NoOpening, Refusal::HeaderTooLong, Refusal::BadHeader,
        Refusal::NoDisposition, Refusal::BadDisposition, Refusal::BadFieldName, Refusal::Truncated,
        Refusal::BadDelimiter, Refusal::TooManyParts, Refusal::TrailingBytes,
    ]
    .iter()
    .map(|r| r.code())
    .collect();
    codes.extend(
        [
            UploadError::UnknownField, UploadError::DuplicateField, UploadError::NotAFile, UploadError::EmptyFile,
            UploadError::FileTooLarge, UploadError::UnrecognisedKind, UploadError::KindNotAllowed,
            UploadError::TooManyFields, UploadError::FieldTooLong, UploadError::FieldNotText,
        ]
        .iter()
        .map(|e| e.code()),
    );
    codes.extend(
        [
            DeclError::FieldName, DeclError::DuplicateDecl, DeclError::NoKinds, DeclError::FileSize, DeclError::FieldCount,
            DeclError::TextAllowance, DeclError::BodySize,
        ]
        .iter()
        .map(|e| e.code()),
    );
    let n = codes.len();
    let all_prefixed = codes.iter().all(|c| c.starts_with("files."));
    codes.sort();
    codes.dedup();
    c.check(codes.len() == n && all_prefixed, "error codes are distinct and prefixed");
    c.done("declarations and receive");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut rounds = 20000;
    if args.len() > 2 && args[1] == "--fuzz" {
        rounds = args[2].parse().unwrap_or(20000);
    }
    let mut c = Checks { passed: 0, failed: 0, group: 0 };
    let mut rng = Rng(0x5eed_f11e5);
    check_sniff(&mut c);
    check_names(&mut c, &mut rng);
    check_paths(&mut c);
    check_headers(&mut c);
    check_boundaries(&mut c);
    check_corpus(&mut c);
    check_edges(&mut c);
    check_round_trip(&mut c, &mut rng);
    check_fuzz(&mut c, &mut rng, rounds);
    check_streaming(&mut c, &mut rng);
    check_large(&mut c);
    check_decls(&mut c);
    println!("files_check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
