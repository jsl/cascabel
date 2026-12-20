//! Self-check of cascabel_authz (Rust dialect; run by check-with-rattle.sh as `authz_check`).
//!
//! What the proofs do not cover is checked here: that `sha256` is SHA-256 (FIPS 180-4
//! vectors and padding boundaries), that `hmac_sha256` is HMAC-SHA-256 (RFC 4231), that
//! `pbkdf2_sha256` is PBKDF2 (RFC 7914 §11 and hashlib), that `unseal` accepts what `seal`
//! made under the same key and refuses every changed byte, and the same for session cookies.
//! The decision function is compared with an independent reference over a grid. Expected
//! digests were computed with Python's hashlib, an independent implementation.

use cascabel_authz::{
    authorize, ct_eq, decide, hash_password, hex_decode, hex_encode, hmac_sha256, issue_session, open_session,
    own_collection, pbkdf2_sha256, seal, sha256, unseal, verify_password, Hmac, Policy, Rule, Secret, Subject, Target,
    ANY_ROLE, PBKDF2_ITERATIONS,
};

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

fn hex(bytes: &[u8]) -> String {
    String::from_utf8(hex_encode(bytes)).unwrap_or_default()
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
    fn byte(&mut self) -> u8 {
        (self.next() >> 56) as u8
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * 7 + 3) % 256) as u8).collect()
}

/// The reference decision, written independently of the crate's: a direct reading of
/// docs/access-control.md §2.
fn reference(rules: &[Rule], s: &Subject, t: &Target) -> bool {
    if s.account() != t.account {
        return false;
    }
    rules.iter().any(|r| {
        let role_ok = r.role == ANY_ROLE || r.role == s.role();
        let owner_ok = !r.owner_only || (t.owner != 0 && t.owner == s.principal());
        r.resource == t.resource && r.action == t.action && role_ok && owner_ok
    })
}

fn subject(key: &Hmac, principal: u64, account: u64, role: u8) -> Subject {
    let cookie = issue_session(key, &[7u8; 16], principal, account, role, 2000);
    match open_session(key, &cookie, 1000) {
        Some(o) => o.subject(),
        None => panic!("test subject: the cookie does not open"),
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    // SHA-256: FIPS 180-4 examples, and every padding boundary against hashlib.
    let fips: [(&[u8], &str); 3] = [
        (b"abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
        (b"", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
        (b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq", "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"),
    ];
    for (m, want) in fips.iter() {
        c.check(hex(&sha256(m)) == *want, &format!("sha256 FIPS vector of {} bytes", m.len()));
    }
    let million = vec![b'a'; 1000000];
    c.check(hex(&sha256(&million)) == "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0", "sha256 of a million a");
    let bounds: [(usize, &str); 15] = [
        (1, "084fed08b978af4d7d196a7446a86b58009e636b611db16211b65a9aadff29c5"),
        (55, "e7313d333c272e639f790978283f9eb392e843d0f29b7016828bb1daa4aac70b"),
        (56, "4324d65f3c103567f5589c710bc08f8523f929a9272e3af36fc968e52abc6c27"),
        (57, "35df609437dcfea3279283ab79fd554e2bf78f8f7ae2de532d8ee300b09e8f73"),
        (63, "81c80242132f230c3bd41b3e63bbcff16107339549214a99614ff26664625055"),
        (64, "39e3d7b6b5d075d37d053ad89b24b41bef4f3c29760c84447cab3f3be1882241"),
        (65, "aacca6ff74fdbb296d165a45cecfa04e5127bc008770fbbdd48006f2d2fae95e"),
        (111, "67d9492e628fd376e0b2efec8ca2b99b123e202cf620deb270728df979b2f73e"),
        (119, "9ce7368e4daf32341631b492e80359dc9f594b48453cd0dd5bf0b19279cc177e"),
        (120, "7836b787757e95e58b3ca5aec90b1b004e8deba1e50e9675af9cabf1a13a04b5"),
        (127, "a8d23e75d936f303d248888d9b165ee543f4cbafcad3c9dd2a79bd84faa11d07"),
        (128, "d2742f1f4ac6bb7ca2b239ee18402ba8b3f9f8e652d2a72973c2b9ba11c08cf6"),
        (129, "307f8fc2c1622b92762e818d39a185d4d667ad49a4b07ceae1f4afa008a93ec4"),
        (200, "2c7e18c942ef065b526a2d4e5546283749cd3ddfb51d8fc71f42717363685f46"),
        (1000, "1e9bc38cbf860b9ec31918b065f9b52476c549a782e0e7990bed8ce3868d2371"),
    ];
    for (n, want) in bounds.iter() {
        c.check(hex(&sha256(&pattern(*n))) == *want, &format!("sha256 of the {}-byte pattern", n));
    }

    // HMAC-SHA-256: RFC 4231 test cases 1, 2, 3, 4, 6, 7 (5 is truncated output).
    let k4: Vec<u8> = (1..26).collect();
    let rfc4231: [(Vec<u8>, Vec<u8>, &str); 6] = [
        (vec![0x0b; 20], b"Hi There".to_vec(), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"),
        (b"Jefe".to_vec(), b"what do ya want for nothing?".to_vec(), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
        (vec![0xaa; 20], vec![0xdd; 50], "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"),
        (k4, vec![0xcd; 50], "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b"),
        (vec![0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First".to_vec(), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"),
        (vec![0xaa; 131], b"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.".to_vec(), "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2"),
    ];
    let case_numbers = [1, 2, 3, 4, 6, 7];
    for (i, (k, m, want)) in rfc4231.iter().enumerate() {
        c.check(hex(&hmac_sha256(k, m)) == *want, &format!("HMAC-SHA-256 RFC 4231 case {}", case_numbers[i]));
        c.check(hex(&Hmac::new(k).tag(m)) == *want, "Hmac::new(..).tag agrees with hmac_sha256");
    }
    let from_secret = Hmac::from_secret(Secret::new(b"Jefe".to_vec()));
    c.check(hex(&from_secret.tag(b"what do ya want for nothing?")) == "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843", "Hmac::from_secret");
    c.check(Secret::new(vec![1, 2, 3]).len() == 3, "Secret::len");

    // PBKDF2-HMAC-SHA-256: RFC 7914 §11 (first 32 bytes) and hashlib.
    c.check(hex(&pbkdf2_sha256(b"passwd", b"salt", 1)) == "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc", "PBKDF2 RFC 7914 c=1");
    c.check(hex(&pbkdf2_sha256(b"password", b"salt", 2)) == "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43", "PBKDF2 c=2 (hashlib)");
    c.check(hex(&pbkdf2_sha256(b"Password", b"NaCl", 80000)) == "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56", "PBKDF2 RFC 7914 c=80000");
    let salt: Vec<u8> = (0..16).collect();
    let started = std::time::Instant::now();
    let stored = hash_password(b"correct horse", &salt);
    let elapsed = started.elapsed().as_millis();
    c.check(String::from_utf8_lossy(&stored).ends_with("96a5904c2e08c8da42305dbcc5d7cf18ead2636d49f59526b606f26696281473"), "hash_password = hashlib PBKDF2 at 600,000");
    c.check(stored.len() == 106 && String::from_utf8_lossy(&stored).starts_with("01000927c0"), "stored hash: version 1, 600000 iterations");
    c.check(verify_password(&stored, b"correct horse"), "verify_password: the right password");
    c.check(!verify_password(&stored, b"correct horsf"), "verify_password: a wrong password");
    c.check(!verify_password(&stored, b""), "verify_password: empty");
    // A stored hash lowered to 1,000 iterations (recomputed honestly) is refused, not accepted.
    let weak_key = pbkdf2_sha256(b"correct horse", &salt, 1000);
    let mut weak = vec![1u8, 0, 0, 0x03, 0xe8];
    weak.extend_from_slice(&salt);
    weak.extend_from_slice(&weak_key);
    c.check(!verify_password(&hex_encode(&weak), b"correct horse"), "verify_password refuses a stored hash below 600,000 iterations");
    let mut upper = stored.clone();
    upper[10] = b'A';
    c.check(!verify_password(&upper, b"correct horse"), "verify_password refuses non-canonical hex");
    c.check(PBKDF2_ITERATIONS == 600000, "PBKDF2_ITERATIONS is 600,000");
    // Salt-length boundary checks (0, 1, 15, 16, 17, 32 bytes):
    // In proved builds, `requires { length salt.now == 16 }` rejects non-16-byte salts statically.
    // In unproved builds today, `hash_password` and `Secret::password_hash` do not panic at runtime;
    // they return `74 + 2 * salt.len()` hex bytes, and `verify_password` rejects every non-16-byte
    // output (only 16-byte salts produce 106 bytes and verify).
    for &slen in &[0usize, 1, 15, 16, 17, 32] {
        let s = vec![0x42u8; slen];
        let h = hash_password(b"pw", &s);
        let hs = Secret::new(b"pw".to_vec()).password_hash(&s);
        let want_len = 74 + 2 * slen;
        c.check(h.len() == want_len && hs == h, &format!("hash_password salt len={slen} output len={want_len}"));
        c.check(verify_password(&h, b"pw") == (slen == 16), &format!("verify_password salt len={slen} accepted only for 16"));
    }
    println!("authz: hash_password at 600,000 iterations took {} ms", elapsed);

    // Hex: round trips, and every other spelling refused.
    let mut rng = Rng(0x9e3779b97f4a7c15);
    for n in 0..200 {
        let b = rng.bytes(n % 50);
        let h = hex_encode(&b);
        c.check(h.len() == 2 * b.len() && hex_decode(&h) == Some(b.clone()), "hex round trip");
    }
    c.check(hex_decode(b"0").is_none() && hex_decode(b"0g").is_none() && hex_decode(b"0A").is_none() && hex_decode(b"").is_some(), "hex: odd, bad digit, upper case refused; empty accepted");
    let mut canonical = true;
    for x in 0..256u32 {
        for y in [b'0', b'9', b'a', b'f', b'F', b'g', b' '] {
            let t = [x as u8, y];
            if let Some(v) = hex_decode(&t) {
                canonical = canonical && hex_encode(&v) == t.to_vec();
            }
        }
    }
    c.check(canonical, "hex_decode accepts only hex_encode's spelling (two-byte grid)");

    // Constant-time comparison.
    c.check(ct_eq(b"", b"") && ct_eq(b"abc", b"abc"), "ct_eq: equal");
    c.check(!ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"ab") && !ct_eq(b"\x00", b"\xff"), "ct_eq: unequal");
    let mut all_pairs = true;
    for x in 0..256u32 {
        for y in 0..256u32 {
            all_pairs = all_pairs && (ct_eq(&[x as u8], &[y as u8]) == (x == y));
        }
    }
    c.check(all_pairs, "ct_eq on every pair of bytes");

    // Signed tokens.
    let key = Hmac::new(b"0123456789abcdef0123456789abcdef");
    let other = Hmac::new(b"0123456789abcdef0123456789abcdeg");
    let mut flips = 0u64;
    let mut refused = 0u64;
    for n in [0usize, 1, 5, 42] {
        let payload = rng.bytes(n);
        let token = seal(&key, &payload);
        c.check(unseal(&key, &token) == Some(payload.clone()), "unseal(seal(p)) = p");
        c.check(unseal(&other, &token).is_none(), "unseal under another key refused");
        c.check(unseal(&key, &token[..token.len() - 2]).is_none(), "truncated token refused");
        for i in 0..token.len() {
            for v in [b'0', b'7', b'a', b'f', b'F', b'x'] {
                if token[i] == v {
                    continue;
                }
                let mut t = token.clone();
                t[i] = v;
                flips += 1;
                if unseal(&key, &t).is_none() {
                    refused += 1;
                }
            }
        }
    }
    c.check(flips == refused, &format!("every changed byte of a token refused ({} of {})", refused, flips));
    println!("authz: {} tampered tokens, {} refused", flips, refused);

    // Session cookies.
    let nonce: Vec<u8> = (100..116).collect();
    let cookie = issue_session(&key, &nonce, 42, 7, 1, 5000);
    c.check(cookie.len() == 148, "session cookie: 148 bytes");
    match open_session(&key, &cookie, 4999) {
        Some(o) => {
            let s = o.subject();
            c.check(s.principal() == 42 && s.account() == 7 && s.role() == 1, "open_session: the subject");
            c.check(o.nonce() == nonce.as_slice() && o.expires() == 5000, "open_session: nonce and expiry");
        }
        None => c.check(false, "open_session: a fresh cookie"),
    }
    c.check(open_session(&key, &cookie, 5000).is_none(), "open_session: expired at its expiry");
    c.check(open_session(&other, &cookie, 1).is_none(), "open_session: another key");
    c.check(open_session(&key, &issue_session(&key, &nonce, 0, 7, 1, 5000), 1).is_none(), "open_session: principal 0 refused");
    c.check(open_session(&key, &seal(&key, b"short"), 1).is_none(), "open_session: a sealed non-session refused");
    let mut cookie_flips = 0u64;
    let mut cookie_refused = 0u64;
    for i in 0..cookie.len() {
        for v in [b'0', b'1', b'8', b'e', b'f', b'Z'] {
            if cookie[i] == v {
                continue;
            }
            let mut t = cookie.clone();
            t[i] = v;
            cookie_flips += 1;
            if open_session(&key, &t, 1).is_none() {
                cookie_refused += 1;
            }
        }
    }
    c.check(cookie_flips == cookie_refused, "every changed byte of a session cookie refused");
    println!("authz: {} tampered session cookies, {} refused", cookie_flips, cookie_refused);

    // The decision against the reference, on a grid of rules, subjects and targets.
    let policy_rules = vec![
        Rule { resource: 0, action: 0, role: ANY_ROLE, owner_only: false },
        Rule { resource: 0, action: 1, role: ANY_ROLE, owner_only: false },
        Rule { resource: 0, action: 2, role: ANY_ROLE, owner_only: true },
        Rule { resource: 0, action: 2, role: 1, owner_only: false },
        Rule { resource: 0, action: 3, role: 1, owner_only: false },
        Rule { resource: 1, action: 0, role: 0, owner_only: true },
    ];
    let policy = Policy::new(policy_rules.clone());
    let empty = Policy::new(Vec::new());
    let mut cases = 0u64;
    let mut agree = true;
    let mut evidence_ok = true;
    for principal in 1..4u64 {
        for account in 1..3u64 {
            for role in 0..3u8 {
                let s = subject(&key, principal, account, role);
                for resource in 0..2u8 {
                    for action in 0..5u8 {
                        for t_account in 1..3u64 {
                            for owner in 0..4u64 {
                                let t = Target { resource, action, object: 9, account: t_account, owner };
                                let want = reference(&policy_rules, &s, &t);
                                cases += 1;
                                agree = agree && decide(&policy, &s, &t) == want && !decide(&empty, &s, &t);
                                match authorize(&policy, s, t) {
                                    Some(a) => {
                                        evidence_ok = evidence_ok && want && a.object() == 9
                                            && a.subject().principal() == principal
                                            && a.tenant().account() == account && a.target().account == t_account;
                                    }
                                    None => evidence_ok = evidence_ok && !want,
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    c.check(agree, &format!("decide = the reference and the empty policy allows nothing ({} cases)", cases));
    c.check(evidence_ok, "authorize: Some exactly when allowed, holding the subject and the target");
    let s = subject(&key, 1, 1, 0);
    let mut cross = true;
    for action in 0..4u8 {
        let t = Target { resource: 0, action, object: 1, account: 2, owner: 1 };
        cross = cross && authorize(&policy, s, t).is_none();
    }
    c.check(cross, "no rule grants across accounts, even to the owner");
    let own = own_collection(&s, 0, 1);
    c.check(own.account == 1 && own.object == 0 && own.owner == 0 && decide(&policy, &s, &own), "own_collection: create in the own account");
    println!("authz: {} decisions compared with the reference", cases);

    if c.failed == 0 {
        println!("cascabel_authz self-check: {} checks, 0 failed", c.passed);
    } else {
        println!("cascabel_authz self-check: {} checks, {} FAILED", c.passed + c.failed, c.failed);
        std::process::exit(1);
    }
}
