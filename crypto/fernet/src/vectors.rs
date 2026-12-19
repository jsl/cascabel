// Test vectors, run by the self-check binary (tests/self_check.rs calls `run`). Rust
// dialect, inside the crate so it can reach the crate-private AES and CBC functions
// without making them public. It exposes checks (`aes_matches`, `cbc_matches`,
// `token_matches`) that compare against an expected value and return a bool, never a
// function that hands out a token made with a chosen IV: the only IVs that encrypt are
// `random::iv()`'s.
//
// Sources:
//   FIPS-197 Appendix A.1 (key expansion: last round key), Appendix B (cipher example),
//   Appendix C.1 (AES-128 example vector), both directions.
//   NIST SP 800-38A F.2.1 / F.2.2 (CBC-AES128 encrypt and decrypt, four blocks).
//   Fernet spec generate.json and verify.json (one case each: secret
//   cw_0x689RpI-jtRR7oE8h_eQsKImvJapLeSbXpwF4e4=, IV 00..0f, 1985-10-26T01:20:00-07:00,
//   "hello"). Written from memory of the published files (no network here) and confirmed
//   byte for byte by recomputing the token with pyca/cryptography.
//   Fernet spec invalid.json: the eight case NAMES of the published file, with tokens
//   re-derived by scripts/gen_vectors.py from the same inputs (they are not the published
//   strings, which could not be fetched); pyca/cryptography refuses every one.
//   Strictness cases of this crate's own (not in the spec): spellings the reference
//   implementation's lenient base64 decoder may accept and this one refuses.

use crate::{aes, b64, cbc};
use crate::token::{FernetError, FernetKey, Freshness, Iv, UnixTime};

fn unhex(s: &str) -> Vec<u8> {
    match cascabel_crypto::codec::hex_decode(s.as_bytes()) {
        Some(v) => v,
        None => panic!("bad hex in a vector"),
    }
}

fn block(b: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    if b.len() == 16 {
        out.copy_from_slice(b);
    }
    out
}

/// Whether AES-128 under `key` maps `pt` to `ct` and back.
pub fn aes_matches(key: &[u8], pt: &[u8], ct: &[u8]) -> bool {
    if key.len() != 16 || pt.len() != 16 || ct.len() != 16 {
        return false;
    }
    let ks = aes::expand(key);
    aes::encrypt_block(&ks, block(pt)) == block(ct) && aes::decrypt_block(&ks, block(ct)) == block(pt)
}

/// Whether CBC (no padding) under `key` and `iv` maps whole blocks `pt` to `ct` and back.
pub fn cbc_matches(key: &[u8], iv: &[u8], pt: &[u8], ct: &[u8]) -> bool {
    if key.len() != 16 || iv.len() != 16 || pt.len() % 16 != 0 || pt.len() != ct.len() {
        return false;
    }
    let ks = aes::expand(key);
    cbc::encrypt_blocks(&ks, block(iv), pt) == ct && cbc::decrypt_blocks(&ks, block(iv), ct) == pt
}

/// Whether encrypting `plaintext` under `key_text` with `iv` at `now` gives exactly
/// `token`, and whether `token` reads back as `plaintext` and `now`.
pub fn token_matches(key_text: &[u8], iv: &[u8], now: u64, plaintext: &[u8], token: &[u8]) -> bool {
    let key = match FernetKey::from_base64url(key_text) {
        Ok(k) => k,
        Err(_) => return false,
    };
    if iv.len() != 16 {
        return false;
    }
    let made = key.encrypt(plaintext, Iv::new(block(iv)), UnixTime::from_seconds(now));
    if made.as_slice() != token {
        return false;
    }
    match key.decrypt(token, Freshness::unchecked()) {
        Ok(o) => o.plaintext() == plaintext && o.issued_at().seconds() == now,
        Err(_) => false,
    }
}

const SECRET: &str = "cw_0x689RpI-jtRR7oE8h_eQsKImvJapLeSbXpwF4e4=";
const SPEC_TOKEN: &str = "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0ODy021cpGVWKZ_eEwCGM4BLLF_5CV9dOPmrhuVUPgJobwOz7JcbmrR64jVmpU4IwqDA==";
/// 1985-10-26T01:20:00-07:00.
const SPEC_NOW: u64 = 499162800;

// Derived from invalid.json's case names by scripts/gen_vectors.py (pyca/cryptography refuses each).
const INVALID: [(&str, &str, u64, u64, &str); 8] = [
    ("incorrect mac", "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0ODy021cpGVWKZ_eEwCGM4BLLF_5CV9dOPmrhuVUPgJobwOz7JcbmrR64jVmpU4IwqDQ==", 499162801, 60, "Forged"),
    ("too short", "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0OD8X_kJX104-auG5VQ-AmhvA7PslxuatHriNWalTgjCoM", 499162801, 60, "Malformed"),
    ("invalid base64", "%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%", 499162801, 60, "Malformed"),
    ("payload size not multiple of block size", "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0ODy021cpGVWKZ_eEwCGM4BLIt1lhhsbDIpRDhNjRD8ATtk9Fh5YVXxh0HvrIXcWKYa5c=", 499162801, 60, "Malformed"),
    ("payload padding error", "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0OD2F9vXhtlSApygZSE6tCiEr9O1HNXyJ6R2JN-YOFda154vQK8EU_SjbCdv3dSKrwzw==", 499162801, 60, "BadPadding"),
    ("far-future TS (unacceptable clock skew)", "gAAAAAAdwStQAAECAwQFBgcICQoLDA0ODy021cpGVWKZ_eEwCGM4BLKiG-1mSIn0LDsMXMczXIf2bkhWMxHsgWe0FRQVBWSk3A==", 499162801, 60, "NotYetValid"),
    ("expired TTL", "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0ODy021cpGVWKZ_eEwCGM4BLLF_5CV9dOPmrhuVUPgJobwOz7JcbmrR64jVmpU4IwqDA==", 499162890, 60, "Expired"),
    ("incorrect IV (causes padding error)", "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0ODi021cpGVWKZ_eEwCGM4BLLCsNvF1c6KkonyVwZ8t6Tkda1WmB-pEVkLlsNHrdK52Q==", 499162801, 60, "BadPadding"),
];

fn reason(e: FernetError) -> &'static str {
    match e {
        FernetError::Malformed => "Malformed",
        FernetError::UnknownVersion => "UnknownVersion",
        FernetError::Forged => "Forged",
        FernetError::Expired => "Expired",
        FernetError::NotYetValid => "NotYetValid",
        FernetError::BadPadding => "BadPadding",
        _ => "other",
    }
}

/// The reason `token` is refused at `now` with `ttl`, or "accepted".
fn refusal(key: &FernetKey, token: &[u8], now: u64, ttl: u64) -> &'static str {
    match key.decrypt(token, Freshness::max_age(ttl, UnixTime::from_seconds(now))) {
        Ok(_) => "accepted",
        Err(e) => reason(e),
    }
}

/// Runs every vector; returns (passed, failed) and calls `fail` with the name of each failure.
pub fn run(fail: &mut dyn FnMut(&str)) -> (u32, u32) {
    let mut passed: u32 = 0;
    let mut failed: u32 = 0;
    let mut check = |name: &str, ok: bool| {
        if ok { passed += 1; } else { failed += 1; fail(name); }
    };

    // FIPS-197
    let ks = aes::expand(&unhex("2b7e151628aed2a6abf7158809cf4f3c"));
    check("FIPS-197 A.1 last round key", aes::last_round_key(&ks).to_vec() == unhex("d014f9a8c9ee2589e13f0cc8b6630ca6"));
    check("FIPS-197 B cipher example", aes_matches(&unhex("2b7e151628aed2a6abf7158809cf4f3c"),
        &unhex("3243f6a8885a308d313198a2e0370734"), &unhex("3925841d02dc09fbdc118597196a0b32")));
    check("FIPS-197 C.1 AES-128", aes_matches(&unhex("000102030405060708090a0b0c0d0e0f"),
        &unhex("00112233445566778899aabbccddeeff"), &unhex("69c4e0d86a7b0430d8cdb78070b4c55a")));

    // SP 800-38A F.2.1 (encrypt) and F.2.2 (decrypt): the same four blocks.
    let pt = unhex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710");
    let ct = unhex("7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b273bed6b8e3c1743b7116e69e222295163ff1caa1681fac09120eca307586e1a7");
    check("SP 800-38A F.2.1/F.2.2 CBC-AES128", cbc_matches(&unhex("2b7e151628aed2a6abf7158809cf4f3c"),
        &unhex("000102030405060708090a0b0c0d0e0f"), &pt, &ct));

    // PKCS #7: every length 0..48 pads to a whole number of blocks and back.
    let mut pad_ok = true;
    for n in 0..48usize {
        let data: Vec<u8> = (0..n).map(|i| i as u8).collect();
        let p = cbc::pad(&data);
        pad_ok &= p.len() % 16 == 0 && p.len() > n && p.len() - n <= 16 && cbc::unpad(&p) == Some(data);
    }
    check("PKCS #7 pad/unpad lengths 0..47", pad_ok);
    let mut wrong = [16u8; 16];
    wrong[0] = 15;
    check("PKCS #7 refuses one wrong byte in a full pad block", cbc::unpad(&wrong).is_none());
    check("PKCS #7 refuses pad byte 0", cbc::unpad(&[0u8; 16]).is_none());
    check("PKCS #7 refuses pad byte 17", cbc::unpad(&[17u8; 16]).is_none());

    // generate.json
    check("fernet generate.json", token_matches(SECRET.as_bytes(), &unhex("000102030405060708090a0b0c0d0e0f"),
        SPEC_NOW, b"hello", SPEC_TOKEN.as_bytes()));

    // verify.json: read one second later with a 60 s TTL.
    let key = match FernetKey::from_base64url(SECRET.as_bytes()) {
        Ok(k) => k,
        Err(_) => { check("spec secret loads", false); return (passed, failed); }
    };
    let verified = match key.decrypt(SPEC_TOKEN.as_bytes(), Freshness::max_age(60, UnixTime::from_seconds(SPEC_NOW + 1))) {
        Ok(o) => o.plaintext() == b"hello" && o.issued_at().seconds() == SPEC_NOW,
        Err(_) => false,
    };
    check("fernet verify.json", verified);

    // invalid.json (derived)
    for (name, token, now, ttl, why) in INVALID.iter() {
        let got = refusal(&key, token.as_bytes(), *now, *ttl);
        check(&format!("fernet invalid: {} (expected {}, got {})", name, why, got), got == *why);
    }

    // This crate's strictness cases.
    let t = SPEC_TOKEN;
    let unpadded = &t[..t.len() - 2];
    check("strict: unpadded token refused", refusal(&key, unpadded.as_bytes(), SPEC_NOW, 60) == "Malformed");
    check("strict: extra = refused", refusal(&key, format!("{}====", t).as_bytes(), SPEC_NOW, 60) == "Malformed");
    check("strict: trailing newline refused", refusal(&key, format!("{}\n", t).as_bytes(), SPEC_NOW, 60) == "Malformed");
    check("strict: standard alphabet refused", refusal(&key, t.replace('_', "/").as_bytes(), SPEC_NOW, 60) == "Malformed");
    check("strict: empty token refused", refusal(&key, b"", SPEC_NOW, 60) == "Malformed");
    let mut raw = match b64::decode(t.as_bytes()) { Some(v) => v, None => Vec::new() };
    if !raw.is_empty() {
        raw[0] = 0x81;
    }
    check("strict: version 0x81 refused", refusal(&key, &b64::encode(&raw), SPEC_NOW, 60) == "UnknownVersion");
    check("ttl: exactly ttl old is accepted", refusal(&key, t.as_bytes(), SPEC_NOW + 60, 60) == "accepted");
    check("ttl: ttl + 1 old is refused", refusal(&key, t.as_bytes(), SPEC_NOW + 61, 60) == "Expired");
    check("skew: 60 s ahead is accepted", refusal(&key, t.as_bytes(), SPEC_NOW - 60, 3600) == "accepted");
    check("skew: 61 s ahead is refused", refusal(&key, t.as_bytes(), SPEC_NOW - 61, 3600) == "NotYetValid");
    check("unchecked: any age is accepted", match key.decrypt(t.as_bytes(), Freshness::unchecked()) { Ok(_) => true, Err(_) => false });
    check("forged before expired: a bad MAC on an old token is Forged",
        refusal(&key, INVALID[0].1.as_bytes(), SPEC_NOW + 100000, 60) == "Forged");

    // Keys: only the canonical 44-character spelling.
    check("key: canonical text loads", FernetKey::from_base64url(SECRET.as_bytes()).is_ok());
    check("key: unpadded refused", FernetKey::from_base64url(&SECRET.as_bytes()[..43]).is_err());
    check("key: standard alphabet refused", FernetKey::from_base64url(SECRET.replace('-', "+").as_bytes()).is_err());
    check("key: 16 bytes refused", FernetKey::from_base64url(b"AAAAAAAAAAAAAAAAAAAAAA==").is_err());
    check("key: raw 31 bytes refused", FernetKey::from_bytes(&[0u8; 31]).is_err());

    (passed, failed)
}
