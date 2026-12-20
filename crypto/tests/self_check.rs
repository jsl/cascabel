//! Self-check of cascabel_crypto (Rust dialect; built as `crypto_check`). Prints one line per
//! failure and a summary with counts by group; exits 1 if anything failed.
//!
//! - `vectors`: the published vectors (src/vectors.rs).
//! - `differential`: 763 random cases computed by independent implementations
//!   (tests/differential.txt, from scripts/gen_vectors.py).
//! - `aead`: round trips and every one-byte change refused, for both AEAD keys.
//! - `codec`: round trips and non-canonical spellings refused.
//! - `password`, `declare`, `errors`, `random`: the rest of the public API.
//! - `authz`: hashes made by cascabel_authz verify here and the reverse (same format).
//! `--status` prints the counts as JSON for scripts/status.py.

use cascabel_crypto::*;
use cascabel_crypto::keys::{COUNTER_OVERHEAD, X_OVERHEAD};

struct Checks {
    groups: Vec<(&'static str, u32, u32)>,
}

impl Checks {
    fn check(&mut self, group: &'static str, ok: bool, what: &str) {
        let mut found = false;
        for g in self.groups.iter_mut() {
            if g.0 == group {
                if ok { g.1 += 1; } else { g.2 += 1; }
                found = true;
            }
        }
        if !found {
            self.groups.push((group, if ok { 1 } else { 0 }, if ok { 0 } else { 1 }));
        }
        if !ok {
            println!("FAIL [{}] {}", group, what);
        }
    }
}

fn unhex(s: &str) -> Vec<u8> {
    if s == "-" { return Vec::new(); }
    hex_decode(s.as_bytes()).unwrap_or_default()
}

fn hex(b: &[u8]) -> String {
    String::from_utf8(hex_encode(b)).unwrap_or_default()
}

/// xorshift64*, for reproducible inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 56) as u8).collect()
    }
}

fn differential(c: &mut Checks) {
    let text = include_str!("differential.txt");
    for line in text.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        let ok = match f[0] {
            "sha256" => hex(&sha256(&unhex(f[1]))) == f[2],
            "sha512" => hex(&sha512(&unhex(f[1]))) == f[2],
            "hmac256" => hex(&hmac_sha256(&unhex(f[1]), &unhex(f[2]))) == f[3],
            "hmac512" => hex(&hmac_sha512(&unhex(f[1]), &unhex(f[2]))) == f[3],
            "poly" => cascabel_crypto::vectors::poly1305_hex(&unhex(f[1]), &unhex(f[2])) == f[3],
            "chacha" => {
                let ctr: u32 = f[3].parse().unwrap_or(0);
                cascabel_crypto::vectors::chacha_hex(&unhex(f[1]), &unhex(f[2]), ctr, &unhex(f[4])) == f[5]
                    || (f[4] == "-" && f[5] == "-")
            }
            "aead" => cascabel_crypto::vectors::aead_hex(&unhex(f[1]), &unhex(f[2]), &unhex(f[3]), &unhex(f[4])) == f[5],
            "xaead" => cascabel_crypto::vectors::xaead_hex(&unhex(f[1]), &unhex(f[2]), &unhex(f[3]), &unhex(f[4])) == f[5],
            "b64" => {
                let m = unhex(f[1]);
                let std_text = if f[2] == "-" { Vec::new() } else { f[2].as_bytes().to_vec() };
                let url_text = if f[3] == "-" { Vec::new() } else { f[3].as_bytes().to_vec() };
                base64_encode(&m) == std_text && base64url_encode(&m) == url_text
                    && base64_decode(&std_text).as_deref() == Some(&m[..])
                    && base64url_decode(&url_text).as_deref() == Some(&m[..])
            }
            "hkdf" => {
                let n: usize = f[4].parse().unwrap_or(0);
                hkdf_sha256(&unhex(f[1]), &unhex(f[2]), &unhex(f[3]), n).map(|v| hex(&v)).unwrap_or_default()
                    == if f[5] == "-" { "" } else { f[5] }
            }
            _ => false,
        };
        c.check("differential", ok, line.get(..60).unwrap_or(line));
    }
}

fn aead(c: &mut Checks) {
    let mut rng = Rng(0x5eed_c0ffee);
    // XKey: random nonces, configured key.
    let key = match random::random_key() { Ok(k) => k, Err(_) => { c.check("aead", false, "random key"); return; } };
    let text = key.to_base64url();
    c.check("aead", text.len() == 43, "a 32-byte key is 43 base64url characters");
    let xkey = match KeyDecl::encrypt_cookies("cookies", "COOKIE_KEY").load(&text) {
        Ok(k) => k,
        Err(_) => { c.check("aead", false, "load a key from base64url"); return; }
    };
    for n in [0usize, 1, 15, 16, 17, 63, 64, 65, 200] {
        let m = rng.bytes(n);
        let sealed = match xkey.seal(random::nonce().ok().unwrap(), b"ctx", &m) { Ok(v) => v, Err(_) => Vec::new() };
        c.check("aead", sealed.len() == n + X_OVERHEAD, "XKey sealed length");
        c.check("aead", xkey.open(b"ctx", &sealed).ok().as_deref() == Some(&m[..]), "XKey round trip");
        c.check("aead", matches!(xkey.open(b"ctX", &sealed), Err(CryptoError::Forged)), "XKey: other context refused");
        let mut refused = true;
        for i in 0..sealed.len() {
            for bit in [1u8, 128] {
                let mut t = sealed.clone();
                t[i] ^= bit;
                if !matches!(xkey.open(b"ctx", &t), Err(CryptoError::Forged)) { refused = false; }
            }
        }
        c.check("aead", refused, "XKey: every flipped bit (low and high of each byte) refused");
        let short = &sealed[..sealed.len() - 1];
        c.check("aead", xkey.open(b"ctx", short).is_err(), "XKey: truncated refused");
        let mut longer = sealed.clone();
        longer.push(0);
        c.check("aead", xkey.open(b"ctx", &longer).is_err(), "XKey: extended refused");
    }
    c.check("aead", matches!(xkey.open(b"", &[0u8; 39]), Err(CryptoError::BadLength)), "XKey: under 40 bytes is BadLength");
    let s1 = xkey.seal(random::nonce().ok().unwrap(), b"", b"same").ok().unwrap_or_default();
    let s2 = xkey.seal(random::nonce().ok().unwrap(), b"", b"same").ok().unwrap_or_default();
    c.check("aead", s1[..24] != s2[..24] && s1 != s2, "two seals of one message differ (fresh nonces)");
    let t = xkey.seal_text(random::nonce().ok().unwrap(), b"cookie", b"user=7").ok().unwrap_or_default();
    c.check("aead", xkey.open_text(b"cookie", &t).ok().as_deref() == Some(&b"user=7"[..]), "seal_text/open_text round trip");
    let mut bad = t.clone();
    bad.push(b'=');
    c.check("aead", matches!(xkey.open_text(b"cookie", &bad), Err(CryptoError::NotCanonical)), "open_text: padded text refused");
    let other = KeyDecl::encrypt_cookies("c2", "K2").load(&random::random_key().ok().unwrap().to_base64url()).ok().unwrap();
    c.check("aead", matches!(other.open(b"ctx", &s1), Err(CryptoError::Forged)), "XKey: another key refused");

    // SealingKey: counter nonces, fresh key.
    let (mut sk, ok) = SealingKey::new(random::fresh_key().ok().unwrap());
    let mut nonces: Vec<Vec<u8>> = Vec::new();
    for n in 0..40usize {
        let m = rng.bytes(n * 3);
        let sealed = sk.seal(b"ephemeral", &m).ok().unwrap_or_default();
        c.check("aead", sealed.len() == m.len() + COUNTER_OVERHEAD, "SealingKey sealed length");
        c.check("aead", ok.open(b"ephemeral", &sealed).ok().as_deref() == Some(&m[..]), "SealingKey round trip");
        let mut expect = vec![0u8; 4];
        expect.extend_from_slice(&(n as u64).to_le_bytes());
        c.check("aead", sealed[..12] == expect[..], "SealingKey nonce is the counter");
        nonces.push(sealed[..12].to_vec());
        let mut refused = true;
        for i in 0..sealed.len() {
            let mut t = sealed.clone();
            t[i] ^= 1;
            if ok.open(b"ephemeral", &t).is_ok() { refused = false; }
        }
        c.check("aead", refused, "SealingKey: every changed byte refused");
    }
    nonces.sort();
    nonces.dedup();
    c.check("aead", nonces.len() == 40 && sk.sealed() == 40, "40 seals, 40 distinct nonces");
    c.check("aead", matches!(ok.open(b"", &[0u8; 27]), Err(CryptoError::BadLength)), "OpeningKey: under 28 bytes is BadLength");
}

fn codec(c: &mut Checks) {
    let mut rng = Rng(77);
    for n in 0..300usize {
        let m = rng.bytes(n % 70);
        c.check("codec", hex_decode(&hex_encode(&m)).as_deref() == Some(&m[..]), "hex round trip");
        c.check("codec", base64_decode(&base64_encode(&m)).as_deref() == Some(&m[..]), "base64 round trip");
        c.check("codec", base64url_decode(&base64url_encode(&m)).as_deref() == Some(&m[..]), "base64url round trip");
    }
    let refused: [(&str, &[u8]); 18] = [
        ("hex upper case", b"AB"), ("hex odd length", b"abc"), ("hex non-digit", b"zz"), ("hex space", b"a "),
        ("base64 missing padding", b"Zg"), ("base64 one pad short", b"Zg="), ("base64 non-zero pad bits Zh==", b"Zh=="),
        ("base64 non-zero pad bits Zm9=", b"Zm9="), ("base64 url alphabet", b"-_-_"), ("base64 pad in middle", b"Zg==Zg=="),
        ("base64 too much padding", b"Z==="), ("base64 whitespace", b"Zm9v\n"),
        ("base64url padded", b"Zg=="), ("base64url std alphabet", b"+/+/"), ("base64url one char", b"Z"),
        ("base64url non-zero pad bits", b"Zh"), ("base64url five chars", b"Zm9vY"), ("base64url non-zero pad bits 3", b"Zm9"),
    ];
    for (what, text) in refused.iter() {
        let got = if what.starts_with("hex") { hex_decode(text) } else if what.starts_with("base64url") { base64url_decode(text) } else { base64_decode(text) };
        c.check("codec", got.is_none(), what);
    }
    // Every 2- and 3-character base64url string: accepted exactly when re-encoding gives it back.
    let alphabet = base64url_encode(&(0u8..=255).collect::<Vec<u8>>());
    let mut chars: Vec<u8> = alphabet.clone();
    chars.sort();
    chars.dedup();
    chars.push(b'=');
    chars.push(b'+');
    let mut canonical = true;
    for &a in chars.iter() {
        for &b in chars.iter() {
            for &d in chars.iter() {
                let t = [a, b, d];
                if let Some(v) = base64url_decode(&t) { if base64url_encode(&v) != t { canonical = false; } }
                let t2 = [a, b];
                if let Some(v) = base64url_decode(&t2) { if base64url_encode(&v) != t2 { canonical = false; } }
                let t4 = [a, b, d, b'='];
                if let Some(v) = base64_decode(&t4) { if base64_encode(&v) != t4 { canonical = false; } }
            }
        }
    }
    c.check("codec", canonical, "every accepted short text is the encoding of what it decodes to (68^3 cases)");
    c.check("codec", ct_eq(b"abc", b"abc") && !ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"ab") && ct_eq(b"", b""), "ct_eq");
}

fn password(c: &mut Checks) {
    let h = PasswordHash::new(b"correct horse", random::salt().ok().unwrap());
    c.check("password", h.as_text().len() == 106, "stored hash is 106 characters");
    c.check("password", h.verify(b"correct horse") && !h.verify(b"correct horsf") && !h.verify(b""), "verify");
    let parsed = PasswordHash::parse(h.as_text());
    c.check("password", parsed.as_ref().map(|p| p.verify(b"correct horse")).unwrap_or(false), "parse then verify");
    // Fewer iterations than the minimum: refused, not accepted.
    let weak = format!("01{:08x}{}", 1000u32, &String::from_utf8(h.as_text().to_vec()).unwrap_or_default()[10..]);
    c.check("password", matches!(PasswordHash::parse(weak.as_bytes()), Err(CryptoError::WeakHash)), "a weaker stored hash is WeakHash");
    let upper = String::from_utf8(h.as_text().to_vec()).unwrap_or_default().to_uppercase();
    c.check("password", PasswordHash::parse(upper.as_bytes()).is_err(), "upper-case hex refused");
    c.check("password", matches!(PasswordHash::parse(b"short"), Err(CryptoError::BadLength)), "short is BadLength");
    // Same format as cascabel_authz, both ways.
    let a = cascabel_authz::hash_password(b"pw", &[9u8; 16]);
    c.check("authz", PasswordHash::parse(&a).map(|p| p.verify(b"pw") && !p.verify(b"px")).unwrap_or(false), "authz hash verifies here");
    c.check("authz", cascabel_authz::verify_password(h.as_text(), b"correct horse"), "this hash verifies in authz");
    // Salt-length boundary checks: `PasswordHash::new` requires type-enforced 16-byte `Salt`,
    // while `PasswordHash::parse` rejects malformed outputs from non-16-byte salts (0, 1, 15, 17, 32).
    for &slen in &[0usize, 1, 15, 16, 17, 32] {
        let s = vec![0x42u8; slen];
        let ah = cascabel_authz::hash_password(b"pw", &s);
        let ok = PasswordHash::parse(&ah).map(|p| p.verify(b"pw")).unwrap_or(false);
        c.check("password", ok == (slen == 16), &format!("PasswordHash::parse salt len={slen}"));
        if slen != 16 {
            c.check("password", matches!(PasswordHash::parse(&ah), Err(CryptoError::BadLength)), &format!("PasswordHash::parse rejects salt len={slen} as BadLength"));
        }
    }
    c.check("authz", hex(&cascabel_authz::sha256(b"abc")) == hex(&sha256(b"abc"))
        && cascabel_authz::hmac_sha256(b"k", b"m") == hmac_sha256(b"k", b"m"), "sha256/hmac agree with authz");
}

fn declare(c: &mut Checks) {
    let cookies = KeyDecl::encrypt_cookies("session cookie", "COOKIE_KEY");
    let hooks = KeyDecl::verify_webhooks("stripe | webhooks", "STRIPE_WEBHOOK_SECRET");
    let master = KeyDecl::derive_keys("master", "MASTER_KEY");
    let eph = KeyDecl::encrypt_ephemeral("upload tickets");
    let rows = [cookies.row(), hooks.row(), master.row(), eph.row()];
    c.check("declare", check(&rows).is_ok(), "distinct declarations pass");
    let dup = [cookies.row(), KeyDecl::encrypt_at_rest("other", "COOKIE_KEY").row()];
    c.check("declare", matches!(check(&dup), Err((CryptoError::DuplicateDeclaration, "other"))), "a setting used twice is refused");
    let dup2 = [cookies.row(), KeyDecl::sign_tokens("session cookie", "X").row()];
    c.check("declare", check(&dup2).is_err(), "a name used twice is refused");
    let md = String::from_utf8(describe_markdown(&rows)).unwrap_or_default();
    c.check("declare", md.contains("| session cookie | encrypt cookies | XChaCha20-Poly1305 | setting `COOKIE_KEY` | 32 bytes, base64url |"), "describe row");
    c.check("declare", md.contains("stripe \\| webhooks"), "a | in a name is escaped");
    c.check("declare", md.lines().count() == 6, "header, rule, four rows");
    c.check("declare", matches!(hooks.load(b"short"), Err(CryptoError::KeyTooShort)), "webhook secret under 16 bytes refused");
    c.check("declare", hooks.load(b"whsec_0123456789abcdef").is_ok(), "webhook secret as given");
    c.check("declare", matches!(cookies.load(b"not base64!"), Err(CryptoError::NotCanonical)), "cookie key: not base64url");
    c.check("declare", matches!(cookies.load(b"AAAA"), Err(CryptoError::BadLength)), "cookie key: 3 bytes is BadLength");
    c.check("declare", matches!(random::load_xkey(&KeyDecl::encrypt_cookies("x", "CASCABEL_CRYPTO_UNSET_9")), Err(CryptoError::MissingSetting)), "unset setting");
    let prk = master.load(&random::random_key().ok().unwrap().to_base64url()).ok().unwrap();
    let k1 = XKey::new(prk.expand_key(b"cookies v1"));
    let k2 = XKey::new(prk.expand_key(b"uploads v1"));
    let s = k1.seal(random::nonce().ok().unwrap(), b"", b"x").ok().unwrap_or_default();
    c.check("declare", k1.open(b"", &s).is_ok() && k2.open(b"", &s).is_err(), "derived keys differ by info");
    c.check("declare", matches!(prk.expand(b"", 8161), Err(CryptoError::TooLong)) && prk.expand(b"", 8160).map(|v| v.len()).unwrap_or(0) == 8160, "expand limit");
    let hk = KeyDecl::sign_tokens("links", "LINK_KEY").load(&random::random_key().ok().unwrap().to_base64url()).ok().unwrap();
    let tag = hk.sign(b"reset:42");
    c.check("declare", hk.verify(b"reset:42", tag.as_bytes()) && !hk.verify(b"reset:43", tag.as_bytes()), "sign/verify");
    c.check("declare", hk.verify_hex(b"reset:42", &tag.to_hex()) && !hk.verify_hex(b"reset:42", &tag.to_hex().to_ascii_uppercase()), "verify_hex: canonical only");
    c.check("declare", tag.ct_eq(tag.as_bytes()) && tag.to_base64url().len() == 43, "Tag");
}

fn errors(c: &mut Checks) {
    let all = [
        CryptoError::BadLength, CryptoError::KeyTooShort, CryptoError::NotCanonical, CryptoError::Forged,
        CryptoError::NonceExhausted, CryptoError::TooLong, CryptoError::RandomUnavailable, CryptoError::WeakHash,
        CryptoError::MissingSetting, CryptoError::DuplicateDeclaration,
    ];
    let mut codes: Vec<&str> = all.iter().map(|e| e.code()).collect();
    c.check("errors", codes.iter().all(|s| s.starts_with("crypto.") && s.bytes().all(|b| b == b'.' || b == b'_' || b.is_ascii_lowercase())), "codes are crypto.snake_case");
    codes.sort();
    codes.dedup();
    c.check("errors", codes.len() == all.len(), "codes are distinct");
    c.check("errors", all.iter().all(|e| !e.message().is_empty()), "every error has a message");
}

fn randomness(c: &mut Checks) {
    let t1 = random::token(32).ok().unwrap_or_default();
    let t2 = random::token(32).ok().unwrap_or_default();
    c.check("random", t1.len() == 43 && t1 != t2, "tokens: 43 characters, distinct");
    c.check("random", matches!(random::token(8), Err(CryptoError::BadLength)), "a token under 16 bytes is refused");
    let mut b = [0u8; 4096];
    c.check("random", random::fill(&mut b).is_ok() && b.iter().filter(|&&x| x == 0).count() < 64, "4096 random bytes, few zeros");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut c = Checks { groups: Vec::new() };
    let mut names: Vec<String> = Vec::new();
    let (p, f) = cascabel_crypto::vectors::run(&mut |n: &str| names.push(n.to_string()));
    for n in names.iter() { println!("FAIL [vectors] {}", n); }
    c.groups.push(("vectors", p, f));
    differential(&mut c);
    aead(&mut c);
    codec(&mut c);
    password(&mut c);
    declare(&mut c);
    errors(&mut c);
    randomness(&mut c);
    let passed: u32 = c.groups.iter().map(|g| g.1).sum();
    let failed: u32 = c.groups.iter().map(|g| g.2).sum();
    if args.iter().any(|a| a == "--status") {
        let parts: Vec<String> = c.groups.iter().map(|g| format!("\"{}\": {}", g.0, g.1)).collect();
        println!("{{{}, \"failed\": {}}}", parts.join(", "), failed);
    } else {
        for g in c.groups.iter() { println!("  {:<13} {:>5} passed {:>3} failed", g.0, g.1, g.2); }
        println!("crypto_check: {} passed, {} failed", passed, failed);
    }
    if failed > 0 { std::process::exit(1); }
}
