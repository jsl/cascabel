//! Self-check of cascabel_fernet (Rust dialect; built as `fernet_check`). Prints one line per
//! failure and a summary with counts by group; exits 1 if anything failed.
//!
//! - `vectors`: FIPS-197, SP 800-38A, the Fernet spec's vectors and the strictness cases
//!   (src/vectors.rs).
//! - `differential`: AES, CBC and Fernet cases computed by pyca/cryptography
//!   (tests/differential.txt, from scripts/gen_vectors.py), matched exactly.
//! - `tamper`: every one-byte change and every truncation of a token is refused.
//! - `rotation`: FernetKeys tries keys in order; rotate keeps the timestamp.
//! - `declare`, `errors`, `random`: the rest of the public API.
//!
//! Other modes, for tests/cross_check.py:
//!   fernet_check --cross FILE     check every line of FILE as in `differential`
//!   fernet_check --emit N SEED    print N tokens made here (random keys and IVs from the OS),
//!                                 one per line: KEYTEXT NOW PT-HEX TOKEN

use cascabel_fernet::*;
use cascabel_crypto::codec::{hex_decode, hex_encode};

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
    if b.is_empty() { return "-".to_string(); }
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

/// One line of differential data: whether it matches. Unknown lines fail.
fn line_ok(line: &str) -> bool {
    let f: Vec<&str> = line.split(' ').collect();
    match (f[0], f.len()) {
        ("aes", 4) => vectors::aes_matches(&unhex(f[1]), &unhex(f[2]), &unhex(f[3])),
        ("cbc", 5) => vectors::cbc_matches(&unhex(f[1]), &unhex(f[2]), &unhex(f[3]), &unhex(f[4])),
        ("fernet", 6) => {
            let now: u64 = match f[3].parse() { Ok(n) => n, Err(_) => return false };
            vectors::token_matches(f[1].as_bytes(), &unhex(f[2]), now, &unhex(f[4]), f[5].as_bytes())
        }
        _ => false,
    }
}

fn differential(c: &mut Checks, text: &str) {
    for line in text.lines() {
        if line.is_empty() { continue; }
        let ok = line_ok(line);
        let kind = line.split(' ').next().unwrap_or("");
        let what = format!("{} case: {}", kind, &line[..line.len().min(80)]);
        c.check("differential", ok, &what);
    }
}

fn key(text: &str) -> FernetKey {
    match FernetKey::from_base64url(text.as_bytes()) {
        Ok(k) => k,
        Err(e) => panic!("test key refused: {}", e.code()),
    }
}

const K1: &str = "cw_0x689RpI-jtRR7oE8h_eQsKImvJapLeSbXpwF4e4=";
const K2: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const K3: &str = "_-79_Pv6-fj39vX08_Lx8O_u7ezr6uno5-bl5OPi4eA=";

fn iv() -> Iv {
    match random::iv() {
        Ok(v) => v,
        Err(e) => panic!("no randomness: {}", e.code()),
    }
}

fn tamper(c: &mut Checks) {
    let k = key(K1);
    let now = UnixTime::from_seconds(1700000000);
    let token = k.encrypt(b"a field another stack encrypted", iv(), now);
    let raw = match hex_decode(&hex_encode(&token)) { Some(v) => v, None => Vec::new() };
    c.check("tamper", k.decrypt(&raw, Freshness::unchecked()).is_ok(), "the untouched token reads");
    // Every character of the text changed to another alphabet character: refused (Forged,
    // Malformed, or UnknownVersion; never accepted).
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut refused_all = true;
    for i in 0..token.len() {
        if token[i] == b'=' { continue; }
        let mut t = token.clone();
        let pos = alphabet.iter().position(|&a| a == t[i]).unwrap_or(0);
        t[i] = alphabet[(pos + 17) % 64];
        if k.decrypt(&t, Freshness::unchecked()).is_ok() { refused_all = false; }
    }
    c.check("tamper", refused_all, "every one-character change refused");
    let mut truncs = true;
    for n in 0..token.len() {
        if k.decrypt(&token[..n], Freshness::unchecked()).is_ok() { truncs = false; }
    }
    c.check("tamper", truncs, "every truncation refused");
    // Random garbage of every length up to 200 never reads.
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut garbage_ok = true;
    for n in 0..200 {
        let bytes = rng.bytes(n);
        if k.decrypt(&bytes, Freshness::unchecked()).is_ok() { garbage_ok = false; }
    }
    c.check("tamper", garbage_ok, "random bytes never read");
    // Another key: Forged.
    let other = key(K2);
    c.check("tamper", matches!(other.decrypt(&token, Freshness::unchecked()), Err(FernetError::Forged)), "another key: Forged");
    // Round trips of every plaintext length 0..70 with random IVs.
    let mut round = true;
    for n in 0..70 {
        let p = rng.bytes(n);
        let t = k.encrypt(&p, iv(), now);
        round &= match k.decrypt(&t, Freshness::max_age(0, now)) {
            Ok(o) => o.plaintext() == p.as_slice() && o.issued_at().seconds() == 1700000000,
            Err(_) => false,
        };
    }
    c.check("tamper", round, "round trips of lengths 0..69");
    // Two encryptions of one plaintext differ (fresh IVs).
    let a = k.encrypt(b"same", iv(), now);
    let b = k.encrypt(b"same", iv(), now);
    c.check("tamper", a != b, "two tokens of one plaintext differ");
}

fn rotation(c: &mut Checks) {
    let now = UnixTime::from_seconds(1700000000);
    let old_token = key(K2).encrypt(b"stored with the old key", iv(), UnixTime::from_seconds(1600000000));
    let keys = FernetKeys::new(key(K1)).then(key(K2));
    c.check("rotation", keys.len() == 2, "two keys");
    let read = keys.decrypt(&old_token, Freshness::unchecked());
    c.check("rotation", match &read { Ok(o) => o.plaintext() == b"stored with the old key", Err(_) => false }, "an older key reads");
    let new_token = match keys.rotate(&old_token, Freshness::unchecked(), iv()) { Ok(t) => t, Err(_) => Vec::new() };
    c.check("rotation", match key(K1).decrypt(&new_token, Freshness::unchecked()) {
        Ok(o) => o.plaintext() == b"stored with the old key" && o.issued_at().seconds() == 1600000000,
        Err(_) => false,
    }, "rotate re-encrypts under the newest key, keeping the timestamp");
    c.check("rotation", key(K2).decrypt(&new_token, Freshness::unchecked()).is_err(), "the rotated token no longer reads under the old key");
    let fresh = keys.encrypt(b"new", iv(), now);
    c.check("rotation", key(K1).decrypt(&fresh, Freshness::unchecked()).is_ok(), "encrypt uses the newest key");
    let stranger = key(K3).encrypt(b"x", iv(), now);
    c.check("rotation", matches!(keys.decrypt(&stranger, Freshness::unchecked()), Err(FernetError::Forged)), "a key not in the rotation: Forged");
    c.check("rotation", matches!(keys.decrypt(&old_token, Freshness::max_age(60, now)), Err(FernetError::Expired)), "age is checked under every key");
    c.check("rotation", matches!(keys.decrypt(b"not a token", Freshness::unchecked()), Err(FernetError::Malformed)), "malformed before any key");
}

fn declare(c: &mut Checks) {
    let d = FernetKeyDecl::read_legacy("legacy fields", "LEGACY_FERNET_KEYS");
    let list = format!("{},{},{}", K1, K2, K3);
    c.check("declare", match d.load(list.as_bytes()) { Ok(k) => k.len() == 3, Err(_) => false }, "three keys load");
    c.check("declare", match d.load(K1.as_bytes()) { Ok(k) => k.len() == 1, Err(_) => false }, "one key loads");
    c.check("declare", matches!(d.load(b""), Err(FernetError::NoKeys)), "empty value: NoKeys");
    c.check("declare", matches!(d.load(format!("{},", K1).as_bytes()), Err(FernetError::NoKeys)), "trailing comma: NoKeys");
    c.check("declare", matches!(d.load(format!("{},,{}", K1, K2).as_bytes()), Err(FernetError::NoKeys)), "empty entry: NoKeys");
    c.check("declare", matches!(d.load(format!("{}, {}", K1, K2).as_bytes()), Err(FernetError::BadKey)), "a space: BadKey");
    c.check("declare", matches!(d.load(b"not-a-key"), Err(FernetError::BadKey)), "not a key: BadKey");
    let crypto_rows = [cascabel_crypto::KeyDecl::encrypt_at_rest("new field encryption", "FIELD_KEY").row()];
    c.check("declare", check(&crypto_rows, &[d.row()]).is_ok(), "distinct declarations pass check");
    let clash = FernetKeyDecl::read_legacy("legacy again", "FIELD_KEY");
    c.check("declare", check(&crypto_rows, &[clash.row()]).is_err(), "a setting shared with a crypto key is refused");
    let twin = FernetKeyDecl::read_legacy("legacy fields", "OTHER");
    c.check("declare", check(&[], &[d.row(), twin.row()]).is_err(), "a repeated name is refused");
    let same_setting = FernetKeyDecl::read_legacy("other legacy fields", "LEGACY_FERNET_KEYS");
    c.check("declare", matches!(check(&[], &[d.row(), same_setting.row()]), Err((FernetError::DuplicateDeclaration, "other legacy fields"))),
        "two Fernet declarations sharing a setting are refused");
    let no_name = FernetKeyDecl::read_legacy("", "SOME_SETTING");
    c.check("declare", matches!(check(&[], &[no_name.row()]), Err((FernetError::EmptyDeclaration, ""))), "an empty name: EmptyDeclaration");
    let no_setting = FernetKeyDecl::read_legacy("unnamed setting", "");
    c.check("declare", matches!(check(&[], &[no_setting.row()]), Err((FernetError::EmptyDeclaration, "unnamed setting"))), "an empty setting: EmptyDeclaration");
    let table = String::from_utf8(describe_rows(&[d.row()])).unwrap_or_default();
    c.check("declare", table == "| legacy fields | read legacy Fernet data | Fernet (AES-128-CBC + HMAC-SHA-256) | setting `LEGACY_FERNET_KEYS` | one or more 32-byte keys as padded base64url, comma-separated, newest first |\n", "review row");
    let pipe = FernetKeyDecl::read_legacy("a|b\nc", "S");
    let t2 = String::from_utf8(describe_rows(&[pipe.row()])).unwrap_or_default();
    c.check("declare", t2.starts_with("| a\\|b c |"), "a name cannot add a column or a row");
}

fn errors(c: &mut Checks) {
    let all = [FernetError::Malformed, FernetError::UnknownVersion, FernetError::Forged, FernetError::Expired,
        FernetError::NotYetValid, FernetError::BadPadding, FernetError::BadKey, FernetError::NoKeys,
        FernetError::MissingSetting, FernetError::DuplicateDeclaration, FernetError::EmptyDeclaration,
        FernetError::RandomUnavailable];
    let mut codes: Vec<&str> = all.iter().map(|e| e.code()).collect();
    codes.sort();
    codes.dedup();
    c.check("errors", codes.len() == all.len(), "codes are distinct");
    c.check("errors", all.iter().all(|e| e.code().starts_with("fernet.")), "codes are namespaced");
    let token_errors = [FernetError::Malformed, FernetError::UnknownVersion, FernetError::Forged, FernetError::Expired,
        FernetError::NotYetValid, FernetError::BadPadding];
    c.check("errors", token_errors.iter().all(|e| e.public_message() == "the token is not valid"),
        "every token failure has the same public message");
    c.check("errors", all.iter().all(|e| !e.log_message().is_empty()), "every error has a log message");
}

fn randomness(c: &mut Checks) {
    let a = random::generate_key_text();
    let b = random::generate_key_text();
    let ok = match (&a, &b) {
        (Ok(x), Ok(y)) => x.len() == 44 && x != y && FernetKey::from_base64url(x).is_ok(),
        _ => false,
    };
    c.check("random", ok, "generated keys are 44 characters, distinct, and load");
}

fn emit(n: usize, seed: u64) {
    let mut rng = Rng(seed | 1);
    for i in 0..n {
        let text = match random::generate_key_text() { Ok(t) => t, Err(_) => std::process::exit(2) };
        let k = match FernetKey::from_base64url(&text) { Ok(k) => k, Err(_) => std::process::exit(2) };
        let now = match i % 3 { 0 => rng.next() >> 1, 1 => rng.next() >> 32, _ => 1700000000 };
        let len = (rng.next() % 100) as usize;
        let p = rng.bytes(len);
        let t = k.encrypt(&p, iv(), UnixTime::from_seconds(now));
        println!("{} {} {} {}", String::from_utf8_lossy(&text), now, hex(&p), String::from_utf8_lossy(&t));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 4 && args[1] == "--emit" {
        emit(args[2].parse().unwrap_or(0), args[3].parse().unwrap_or(1));
        return;
    }
    let mut c = Checks { groups: Vec::new() };
    if args.len() >= 3 && args[1] == "--cross" {
        match std::fs::read_to_string(&args[2]) {
            Ok(text) => differential(&mut c, &text),
            Err(_) => { eprintln!("cannot read {}", args[2]); std::process::exit(2); }
        }
    } else {
        let mut names: Vec<String> = Vec::new();
        let (p, f) = vectors::run(&mut |n: &str| names.push(n.to_string()));
        for n in names.iter() { println!("FAIL [vectors] {}", n); }
        c.groups.push(("vectors", p, f));
        differential(&mut c, include_str!("differential.txt"));
        tamper(&mut c);
        rotation(&mut c);
        declare(&mut c);
        errors(&mut c);
        randomness(&mut c);
    }
    let passed: u32 = c.groups.iter().map(|g| g.1).sum();
    let failed: u32 = c.groups.iter().map(|g| g.2).sum();
    if args.iter().any(|a| a == "--status") {
        let parts: Vec<String> = c.groups.iter().map(|g| format!("\"{}\": {}", g.0, g.1)).collect();
        println!("{{{}, \"failed\": {}}}", parts.join(", "), failed);
    } else {
        for g in c.groups.iter() { println!("  {:<13} {:>5} passed {:>3} failed", g.0, g.1, g.2); }
        println!("fernet_check: {} passed, {} failed", passed, failed);
    }
    if failed > 0 { std::process::exit(1); }
}
