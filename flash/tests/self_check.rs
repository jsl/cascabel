//! Self-check of cascabel_flash (Rust dialect; built as `flash_check`). What the proofs cover is
//! in ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks: the catalogue's
//! refusals, the payload round trip, tampering and truncation of every byte of a sealed cookie,
//! session binding, expiry, the cookie attributes, the read-and-clear cycle, escaping when shown,
//! and every error page.

use cascabel_core::{AttrName, Attrs, Html, Tag};
use cascabel_crypto::{HmacKey, Key, Prk};
use cascabel_flash::{
    clear_cookie, decode_payload, default_page, describe_json, describe_markdown, encode_payload, find_cookie,
    kind_of_status, open, reopen, respond_json, seal, set_cookie, status_of, take, Binding, Catalogue, Entry,
    ErrorKind, ErrorPages, FlashError, FlashKey, InternalError, Level, ALL_KINDS, MAX_COOKIE_VALUE, MAX_MESSAGES,
    MAX_SET_COOKIE,
};

/// 290 letters whose 289 two-letter windows are all different (a de Bruijn sequence): names for
/// a catalogue of 257 entries without allocating `'static` strings.
const NAMES: &str = "aabacadaeafagahaiajakalamanaoapaqbbcbdbebfbgbhbibjbkblbmbnbobpbqccdcecfcgchcicjckclcmcncocpcqddedfdgdhdidjdkdldmdndodpdqeefegeheiejekelemeneoepeqffgfhfifjfkflfmfnfofpfqgghgigjgkglgmgngogpgqhhihjhkhlhmhnhohphqiijikiliminioipiqjjkjljmjnjojpjqkklkmknkokpkqllmlnlolplqmmnmompmqnnonpnqoopoqppqqa";
const TEXT_200: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
const TEXT_201: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";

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

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

fn key(seed: u8) -> FlashKey {
    let mut secret = [0u8; 32];
    for i in 0..32 {
        secret[i] = seed.wrapping_mul(31).wrapping_add(i as u8);
    }
    match HmacKey::new(&secret) {
        Ok(k) => FlashKey::new(k),
        Err(_) => panic!("test key refused"),
    }
}

fn entries() -> Vec<Entry> {
    vec![
        Entry::new("saved", Level::Success, "Saved."),
        Entry::new("link.expired", Level::Error, "That link has expired."),
        Entry::new("signed_out", Level::Info, "You are signed out."),
        Entry::new("check-input", Level::Warning, "Check the <b>highlighted</b> fields & \"try\" again."),
    ]
}

fn catalogue() -> Catalogue {
    match Catalogue::new(&entries()) {
        Ok(c) => c,
        Err(e) => panic!("catalogue refused: {}", e.code()),
    }
}

fn refused(c: &mut Checks, list: &[Entry], code: &str, what: &str) {
    match Catalogue::new(list) {
        Ok(_) => c.check(false, &format!("{}: accepted", what)),
        Err(e) => c.check(e.code() == code, &format!("{}: refused as {} (got {})", what, code, e.code())),
    }
}

const NOW: u64 = 1766000000;

fn catalogue_checks(c: &mut Checks) {
    let cat = catalogue();
    c.check(cat.len() == 4, "catalogue keeps four entries");
    refused(c, &[], "flash.empty_catalogue", "empty catalogue");
    refused(c, &[Entry::new("Saved", Level::Info, "x")], "flash.bad_name", "upper-case name");
    refused(c, &[Entry::new("", Level::Info, "x")], "flash.bad_name", "empty name");
    refused(c, &[Entry::new("a b", Level::Info, "x")], "flash.bad_name", "name with a space");
    refused(c, &[Entry::new("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Level::Info, "x")], "flash.bad_name", "41-byte name");
    c.check(Catalogue::new(&[Entry::new("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Level::Info, "x")]).is_ok(), "40-byte name accepted");
    refused(c, &[Entry::new("a", Level::Info, "x"), Entry::new("a", Level::Info, "y")], "flash.duplicate_name", "duplicate name");
    refused(c, &[Entry::new("a", Level::Info, "")], "flash.empty_text", "empty text");
    refused(c, &[Entry::new("a", Level::Info, TEXT_201)], "flash.text_too_long", "201-byte text");
    c.check(Catalogue::new(&[Entry::new("a", Level::Info, TEXT_200)]).is_ok(), "200-byte text accepted");
    let mut many = Vec::new();
    for i in 0..257 {
        many.push(Entry::new(&NAMES[i..i + 2], Level::Info, "x"));
    }
    refused(c, &many, "flash.catalogue_full", "257 entries");
    many.pop();
    c.check(Catalogue::new(&many).map(|k| k.len()).unwrap_or(0) == 256, "256 entries accepted");
    match Catalogue::new(&many) {
        Ok(big) => c.check(big.key(&NAMES[255..257]).map(|k| k.index() == 255).unwrap_or(false), "the 256th entry is index 255"),
        Err(_) => c.check(false, "256 entries accepted"),
    }
    match cat.key("link.expired") {
        Ok(k) => c.check(k.index() == 1, "key(link.expired) is index 1"),
        Err(_) => c.check(false, "key(link.expired) found"),
    }
    match cat.key("nope") {
        Ok(_) => c.check(false, "unknown key refused"),
        Err(e) => c.check(e.code() == "flash.unknown_key", "unknown key refused as flash.unknown_key"),
    }
    let all = [
        FlashError::Full, FlashError::UnknownKey, FlashError::BadName, FlashError::DuplicateName, FlashError::EmptyText,
        FlashError::TextTooLong, FlashError::CatalogueFull, FlashError::EmptyCatalogue, FlashError::BadClock,
    ];
    let mut codes: Vec<&str> = Vec::new();
    for e in all.iter() {
        codes.push(e.code());
        c.check(e.code().starts_with("flash.") && !e.message().is_empty(), "error code starts with flash. and has a message");
    }
    codes.sort();
    codes.dedup();
    c.check(codes.len() == all.len(), "error codes are distinct");
}

fn flash_checks(c: &mut Checks) {
    let cat = catalogue();
    let saved = cat.key("saved").ok().unwrap();
    let mut f = cat.flash(NOW).ok().unwrap();
    c.check(f.is_empty() && f.expires() == NOW + 300, "a new flash is empty and expires in 300 s");
    for i in 0..MAX_MESSAGES {
        c.check(f.push(saved).is_ok(), &format!("push {} accepted", i + 1));
    }
    match f.push(saved) {
        Ok(_) => c.check(false, "fifth push refused"),
        Err(e) => c.check(e.code() == "flash.full", "fifth push refused as flash.full"),
    }
    c.check(f.len() == MAX_MESSAGES, "a full flash keeps four messages");
    match cat.flash(253402300800) {
        Ok(_) => c.check(false, "a clock past year 9999 refused"),
        Err(e) => c.check(e.code() == "flash.bad_clock", "a clock past year 9999 refused as flash.bad_clock"),
    }
    c.check(cat.flash(u64::MAX).is_err(), "u64::MAX clock refused");
}

fn codec_checks(c: &mut Checks) {
    let cat = catalogue();
    let mut keys = Vec::new();
    for n in ["saved", "link.expired", "signed_out", "check-input"].iter() {
        keys.push(cat.key(n).ok().unwrap());
    }
    let mut cases = 0;
    for n in 0..=MAX_MESSAGES {
        for start in 0..4 {
            let mut f = cat.flash(NOW + start as u64 * 977).ok().unwrap();
            for j in 0..n {
                let _ = f.push(keys[(start + j) % 4]);
            }
            let bytes = encode_payload(&f);
            c.check(bytes.len() == 9 + n, "payload is 9 bytes plus one per message");
            match decode_payload(&bytes, cat.len()) {
                Some(g) => c.check(g.expires() == f.expires() && g.indices() == f.indices(), "decode(encode(f)) == f"),
                None => c.check(false, "decode(encode(f)) is Some"),
            }
            c.check(reopen(&f, cat.len()).map(|g| g.indices() == f.indices()).unwrap_or(false), "reopen gives f back");
            for cut in 0..9 {
                c.check(decode_payload(&bytes[..cut], cat.len()).is_none(), "a payload cut inside its header decodes to None");
            }
            let mut bad = bytes.clone();
            bad[0] = 2;
            c.check(decode_payload(&bad, cat.len()).is_none(), "another version decodes to None");
            if n > 0 {
                let mut out = bytes.clone();
                out[9] = 4;
                c.check(decode_payload(&out, cat.len()).is_none(), "an index outside the catalogue decodes to None");
            }
            cases += 1;
        }
    }
    let long = [1u8, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0];
    c.check(decode_payload(&long, 4).is_none(), "five indices decode to None");
    let late = [1u8, 0, 0, 0, 59, 0, 0, 0, 0];
    c.check(decode_payload(&late, 4).is_none(), "an expiry past MAX_EXPIRES decodes to None");
    // Pseudo-random bytes: decoding never panics, and what decodes re-encodes to the same bytes.
    let mut x: u64 = 0x9e3779b97f4a7c15;
    let mut decoded = 0;
    for _ in 0..20000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let len = (x % 16) as usize;
        let mut b = Vec::new();
        let mut y = x;
        for i in 0..len {
            y = y.rotate_left(9) ^ (i as u64);
            b.push((y % 256) as u8);
        }
        if len > 0 {
            b[0] = if x % 3 == 0 { 2 } else { 1 };
        }
        if len > 1 && x % 5 != 0 {
            for i in 1..len.min(4) {
                b[i] = 0;
            }
        }
        if let Some(f) = decode_payload(&b, 256) {
            decoded += 1;
            c.check(encode_payload(&f) == b, "what decodes re-encodes to the same bytes");
        }
    }
    c.check(decoded > 100, &format!("random payloads: {} of 20000 decoded and re-encoded exactly", decoded));
    c.check(cases == 20, "codec cases ran");
}

fn is_hex_lower(b: &[u8]) -> bool {
    b.iter().all(|&x| (x >= b'0' && x <= b'9') || (x >= b'a' && x <= b'f'))
}

fn cookie_checks(c: &mut Checks) {
    let cat = catalogue();
    let k = key(1);
    let other_key = key(2);
    let alice = Binding::session(b"alice-session-nonce");
    let bob = Binding::session(b"bob-session-nonce");
    let anon = Binding::anonymous();
    let saved = cat.key("saved").ok().unwrap();
    let expired = cat.key("link.expired").ok().unwrap();
    let mut f = cat.one(NOW, saved).ok().unwrap();
    let _ = f.push(expired);
    let value = seal(&k, &f, &alice).unwrap();
    c.check(value.len() == 2 * (11 + 32), "cookie value is hex of payload and tag");
    c.check(value.len() <= MAX_COOKIE_VALUE && is_hex_lower(&value), "cookie value is lowercase hex within MAX_COOKIE_VALUE");
    match open(&k, &cat, &value, &alice, NOW) {
        Some(g) => c.check(g.indices() == f.indices() && g.expires() == f.expires(), "open(seal(f)) == f"),
        None => c.check(false, "open(seal(f)) is Some"),
    }
    c.check(open(&k, &cat, &value, &alice, NOW + 299).is_some(), "opens 1 s before expiry");
    c.check(open(&k, &cat, &value, &alice, NOW + 300).is_none(), "does not open at expiry");
    c.check(open(&k, &cat, &value, &bob, NOW).is_none(), "another session's binding: None");
    c.check(open(&k, &cat, &value, &anon, NOW).is_none(), "anonymous binding for a session's flash: None");
    c.check(open(&other_key, &cat, &value, &alice, NOW).is_none(), "another key: None");
    let one_entry = Catalogue::new(&entries()[..1]).ok().unwrap();
    c.check(open(&k, &one_entry, &value, &alice, NOW).is_none(), "an index outside the reader's catalogue: None");
    // Every single-character change and every truncation is refused.
    let mut changed = 0;
    for i in 0..value.len() {
        for &d in b"0123456789abcdef".iter() {
            if d == value[i] {
                continue;
            }
            let mut t = value.clone();
            t[i] = d;
            if open(&k, &cat, &t, &alice, NOW).is_some() {
                c.check(false, &format!("tampered at {} still opens", i));
            }
            changed += 1;
        }
    }
    c.check(changed == value.len() * 15, &format!("all {} one-character changes refused", changed));
    let mut cuts = 0;
    for cut in 0..value.len() {
        if open(&k, &cat, &value[..cut], &alice, NOW).is_some() {
            c.check(false, &format!("truncated to {} still opens", cut));
        }
        cuts += 1;
    }
    c.check(cuts == value.len(), &format!("all {} truncations refused", cuts));
    let mut upper = value.clone();
    upper.make_ascii_uppercase();
    c.check(open(&k, &cat, &upper, &alice, NOW).is_none(), "upper-case hex refused (one spelling per value)");
    let mut longer = value.clone();
    longer.extend_from_slice(b"00");
    c.check(open(&k, &cat, &longer, &alice, NOW).is_none(), "an appended byte refused");
    c.check(open(&k, &cat, b"", &alice, NOW).is_none(), "empty value: None");
    c.check(open(&k, &cat, &vec![b'a'; 4000], &alice, NOW).is_none(), "4000-byte value: None");
    // Anonymous flashes open anonymously.
    let anon_value = seal(&k, &f, &anon).unwrap();
    c.check(open(&k, &cat, &anon_value, &anon, NOW).is_some(), "anonymous flash opens anonymously");
    c.check(open(&k, &cat, &anon_value, &alice, NOW).is_none(), "anonymous flash does not open in a session");
    // A derived key.
    let master = Prk::from_key(Key::<32>::from_slice(&[7u8; 32]).ok().unwrap());
    let derived = FlashKey::derive(&master);
    let dv = seal(&derived, &f, &alice).unwrap();
    c.check(open(&derived, &cat, &dv, &alice, NOW).is_some() && open(&k, &cat, &dv, &alice, NOW).is_none(), "a derived key seals and opens alone");
}

fn header_checks(c: &mut Checks) {
    let cat = catalogue();
    let k = key(1);
    let alice = Binding::session(b"alice");
    let f = cat.one(NOW, cat.key("saved").ok().unwrap()).ok().unwrap();
    let set = set_cookie(&k, &f, &alice);
    let s = text(set.as_bytes());
    c.check(s.starts_with("__Host-flash="), "Set-Cookie starts with __Host-flash=");
    c.check(s.ends_with("; Max-Age=300; Path=/; Secure; HttpOnly; SameSite=Lax"), &format!("Set-Cookie attributes fixed ({})", s));
    c.check(set.as_bytes().len() <= MAX_SET_COOKIE, "Set-Cookie within MAX_SET_COOKIE");
    c.check(!set.as_bytes().iter().any(|&b| b < 32 || b == 127), "Set-Cookie has no control byte");
    let mut g = cat.flash(NOW).ok().unwrap();
    for _ in 0..4 {
        let _ = g.push(cat.key("check-input").ok().unwrap());
    }
    let full = set_cookie(&k, &g, &alice);
    c.check(full.as_bytes().len() == MAX_SET_COOKIE, &format!("a full flash's Set-Cookie is exactly MAX_SET_COOKIE ({} bytes)", full.as_bytes().len()));
    c.check(text(clear_cookie().as_bytes()) == "__Host-flash=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax", "clearing value exact");
    let mut line = Vec::new();
    set.write_header(&mut line);
    c.check(line.starts_with(b"Set-Cookie: __Host-flash=") && line.ends_with(b"\r\n"), "write_header writes one header line");
    // find_cookie
    let bytes = set.as_bytes();
    let v = text(&bytes[13..bytes.len() - 53]);
    let header = format!("theme=dark; __Host-flash={}; other=1", v);
    c.check(find_cookie(header.as_bytes()).map(|x| text(&x) == v).unwrap_or(false), "find_cookie among others");
    c.check(find_cookie(format!("__Host-flash={}", v).as_bytes()).map(|x| text(&x) == v).unwrap_or(false), "find_cookie alone");
    c.check(find_cookie(format!("a=1;\t __Host-flash={}", v).as_bytes()).is_some(), "find_cookie after spaces and a tab");
    c.check(find_cookie(b"__Host-flashx=1").is_none(), "a longer name is not the flash cookie");
    c.check(find_cookie(b"x__Host-flash=1").is_none(), "a prefixed name is not the flash cookie");
    c.check(find_cookie(b"__host-flash=1").is_none(), "the name is case-sensitive");
    c.check(find_cookie(b"__Host-flash").is_none(), "a name without = is not a value");
    c.check(find_cookie(b"__Host-flash=a; __Host-flash=b").map(|x| x == b"a".to_vec()).unwrap_or(false), "the first flash cookie wins");
    c.check(find_cookie(b"").is_none() && find_cookie(b";;;").is_none(), "empty headers have no flash");
    // take: read, show, clear.
    let header = format!("__Host-flash={}", v);
    let taken = take(&k, &cat, Some(header.as_bytes()), &alice, NOW + 1);
    let shown = taken.flash();
    c.check(taken.was_sent() && shown.as_ref().map(|g| g.indices() == f.indices()).unwrap_or(false), "take reads the flash");
    let html = text(cat.render(shown.as_ref()).as_bytes());
    c.check(html == "<div class=\"flashes\"><p class=\"flash flash-success\" role=\"status\">Saved.</p></div>", &format!("render ({})", html));
    match taken.clearing() {
        Some(cl) => c.check(text(cl.as_bytes()) == text(clear_cookie().as_bytes()), "take's obligation becomes the clearing cookie"),
        None => c.check(false, "a sent flash must be cleared"),
    }
    let none = take(&k, &cat, None, &alice, NOW);
    c.check(none.flash().is_none() && !none.was_sent(), "no Cookie header: no flash");
    c.check(none.clearing().is_none(), "no flash cookie: nothing to clear");
    let other = take(&k, &cat, Some(b"theme=dark"), &alice, NOW);
    c.check(other.clearing().is_none(), "a Cookie header without the flash: nothing to clear");
    let mut bad = header.clone().into_bytes();
    let last = bad.len() - 1;
    bad[last] = if bad[last] == b'0' { b'1' } else { b'0' };
    let tampered = take(&k, &cat, Some(&bad), &alice, NOW);
    c.check(tampered.flash().is_none() && tampered.was_sent(), "a tampered flash reads as none");
    c.check(tampered.clearing().is_some(), "a tampered flash cookie is still cleared");
    let replaced = take(&k, &cat, Some(header.as_bytes()), &alice, NOW).replace(set_cookie(&k, &f, &alice));
    c.check(text(replaced.as_bytes()).contains("Max-Age=300"), "replace gives the new flash's Set-Cookie");
    let replayed = take(&k, &cat, Some(header.as_bytes()), &Binding::session(b"mallory"), NOW);
    c.check(replayed.flash().is_none(), "alice's flash replayed in mallory's session: none");
    let _ = replayed.clearing();
}

fn render_checks(c: &mut Checks) {
    let cat = catalogue();
    let mut f = cat.flash(NOW).ok().unwrap();
    let _ = f.push(cat.key("check-input").ok().unwrap());
    let _ = f.push(cat.key("link.expired").ok().unwrap());
    let html = text(cat.render(Some(&f)).as_bytes());
    c.check(!html.contains("<b>") && html.contains("&lt;b&gt;highlighted&lt;/b&gt;"), "message text is escaped, not markup");
    c.check(html.contains("&amp;") && !html.contains("& "), "& is escaped");
    c.check(html.contains("class=\"flash flash-warning\" role=\"alert\""), "warning: class and alert role");
    c.check(html.contains("class=\"flash flash-error\" role=\"alert\""), "error: class and alert role");
    let empty = cat.flash(NOW).ok().unwrap();
    c.check(cat.render(Some(&empty)).as_bytes().is_empty() && cat.render(None).as_bytes().is_empty(), "no flash renders no markup");
    let info = cat.render_one(cat.key("signed_out").ok().unwrap());
    c.check(text(info.as_bytes()) == "<p class=\"flash flash-info\" role=\"status\">You are signed out.</p>", "info renders with status role");
    c.check(Level::Success.name() == "success" && Level::Error.name() == "error", "level names");
}

fn page_checks(c: &mut Checks) {
    let expected: [(ErrorKind, u16, &str); 8] = [
        (ErrorKind::NotFound, 404, "not_found"),
        (ErrorKind::Forbidden, 403, "forbidden"),
        (ErrorKind::MethodNotAllowed, 405, "method_not_allowed"),
        (ErrorKind::PayloadTooLarge, 413, "payload_too_large"),
        (ErrorKind::Unprocessable, 422, "unprocessable"),
        (ErrorKind::TooManyRequests, 429, "too_many_requests"),
        (ErrorKind::Internal, 500, "internal"),
        (ErrorKind::Unavailable, 503, "unavailable"),
    ];
    let pages = ErrorPages::defaults();
    for (kind, status, code) in expected.iter() {
        c.check(status_of(*kind) == *status && kind.code() == *code, &format!("{} is {}", code, status));
        c.check(kind_of_status(*status).map(|k| k.code() == *code).unwrap_or(false), &format!("kind_of_status({}) is {}", status, code));
        let r = pages.respond(*kind);
        let body = text(r.body());
        c.check(r.status() == *status && !r.is_json() && r.content_type() == b"text/html; charset=utf-8", &format!("{} HTML response pairs status", code));
        c.check(body.starts_with("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">"), &format!("{} page is a whole document ({})", code, body));
        c.check(body.contains(&format!("<title>{}</title>", kind.title())) && body.contains(kind.explanation()), &format!("{} page text", code));
        c.check(body == text(default_page(*kind).as_bytes()) && !pages.is_custom(*kind), &format!("{} page is the default", code));
        let j = respond_json(*kind);
        let want = format!("{{\"error\":{{\"status\":{},\"code\":\"{}\",\"message\":\"{}\"}}}}", status, code, kind.explanation());
        c.check(j.status() == *status && j.is_json() && j.content_type() == b"application/json" && text(j.body()) == want, &format!("{} JSON ({})", code, text(j.body())));
    }
    c.check(ALL_KINDS.len() == 8, "eight kinds");
    for s in [200u16, 301, 400, 401, 499, 501, 502, 504, 0, 65535].iter() {
        c.check(kind_of_status(*s).is_none(), &format!("kind_of_status({}) is none", s));
    }
    let custom = Html::element(Tag::Main, Attrs::new().set(AttrName::Class, b"mine"), Html::text(b"Nothing here <yet>"));
    let custom_bytes = custom.as_bytes().to_vec();
    let pages = ErrorPages::defaults().with(ErrorKind::NotFound, custom);
    let r = pages.respond(ErrorKind::NotFound);
    c.check(r.status() == 404 && r.body() == &custom_bytes[..] && pages.is_custom(ErrorKind::NotFound), "an override replaces the 404 page and keeps 404");
    c.check(!pages.is_custom(ErrorKind::Internal) && pages.respond(ErrorKind::Internal).status() == 500, "other pages stay default");
    let err = InternalError::new("db.down", b"connection to 10.0.0.5:5432 refused: password authentication failed for user admin");
    let r = err.respond(&pages);
    let body = text(r.body());
    c.check(r.status() == 500 && !body.contains("10.0.0.5") && !body.contains("password") && !body.contains("db.down"), "500 page shows no internal detail");
    c.check(err.code() == "db.down" && err.detail_for_log().len() > 10, "the detail stays available to the log");
    let md = text(&describe_markdown(&catalogue(), &pages));
    c.check(md.contains("| saved | success | Saved. |"), "describe: message row");
    c.check(md.contains("| Page not found | 404 | not_found | the app's own |"), "describe: overridden page row");
    c.check(md.contains("| Something went wrong | 500 | internal | default |"), "describe: default page row");
    c.check(md.contains("`Max-Age=300; Path=/; Secure; HttpOnly; SameSite=Lax` (fixed)"), "describe: cookie attributes");
    let js = text(&describe_json(&catalogue(), &pages));
    c.check(js.starts_with("{\"messages\":[{\"name\":\"saved\",\"level\":\"success\",\"text\":\"Saved.\"}"), &format!("describe JSON starts ({})", js));
    c.check(!js.contains("<b>"), "describe JSON escapes < in text");
    c.check(js.contains("{\"status\":404,\"code\":\"not_found\",\"page\":\"custom\"}") && js.ends_with("]}"), "describe JSON errors");
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    catalogue_checks(&mut c);
    flash_checks(&mut c);
    codec_checks(&mut c);
    cookie_checks(&mut c);
    header_checks(&mut c);
    render_checks(&mut c);
    page_checks(&mut c);
    println!("cascabel_flash self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
