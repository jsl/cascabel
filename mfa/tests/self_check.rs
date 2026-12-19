//! Self-check of cascabel_mfa, the pure crate (Rust dialect; built as `mfa_check`). What the
//! proofs cover is in ../PROOF-STATUS.md; this runs the published test vectors (RFC 2202
//! HMAC-SHA-1, RFC 4226 Appendix D, RFC 6238 Appendix B, RFC 4648 §10 base32) and the state
//! machine at run time, with counted checks. Last line: `N checks, M failed`.

use cascabel_accounts::{Account, SignInPolicy, Verified};
use cascabel_crypto::{hex_encode, sha256};
use cascabel_mfa::{
    base32, find_slot, hmac_sha1, hotp, percent_encode, provisioning_uri, totp, truncate, Algorithm, Challenge,
    ChallengeLife, Error, Factor, Freshness, Method, Moment, Recovery, Refusal, Secret, Totp, MAX_TIME,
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

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

fn at(s: u64) -> Moment {
    Moment::at(s).unwrap()
}

fn verified(user: u64) -> Verified {
    let account = Account::restore(user, true, 0, 0, 0).unwrap();
    account.sign_in(SignInPolicy::VerifiedOnly).unwrap()
}

const SEED20: &[u8] = b"12345678901234567890";
const SEED32: &[u8] = b"12345678901234567890123456789012";
const SEED64: &[u8] = b"1234567890123456789012345678901234567890123456789012345678901234";

fn vectors(c: &mut Checks) {
    // RFC 2202 §3: HMAC-SHA-1 test cases 1, 2, 6 (key longer than a block) and 7.
    c.check(text(&hex_encode(&hmac_sha1(&[0x0b; 20], b"Hi There"))) == "b617318655057264e28bc0b6fb378c8ef146be00", "RFC 2202 case 1");
    c.check(text(&hex_encode(&hmac_sha1(b"Jefe", b"what do ya want for nothing?"))) == "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79", "RFC 2202 case 2");
    c.check(
        text(&hex_encode(&hmac_sha1(&[0xaa; 80], b"Test Using Larger Than Block-Size Key - Hash Key First"))) == "aa4ae5e15272d00e95705637ce8a3b55ed402112",
        "RFC 2202 case 6",
    );
    c.check(
        text(&hex_encode(&hmac_sha1(&[0xaa; 80], b"Test Using Larger Than Block-Size Key and Larger Than One Block-Size Data")))
            == "e8e99d0f45237d786d6bbaa7965c7808bbff1a91",
        "RFC 2202 case 7",
    );

    // RFC 4226 Appendix D: HMAC values, truncations and 6-digit HOTP for counters 0..9.
    let hmacs = [
        "cc93cf18508d94934c64b65d8ba7667fb7cde4b0",
        "75a48a19d4cbe100644e8ac1397eea747a2d33ab",
        "0bacb7fa082fef30782211938bc1c5e70416ff44",
        "66c28227d03a2d5529262ff016a1e6ef76557ece",
        "a904c900a64b35909874b33e61c5938a8e15ed1c",
        "a37e783d7b7233c083d4f62926c7a25f238d0316",
        "bc9cd28561042c83f219324d3c607256c03272ae",
        "a4fb960c0bc06e1eabb804e5b397cdc4b45596fa",
        "1b3c89f65e6c9e883012052823443f048b4332db",
        "1637409809a679dc698207310c8c7fc07290d9e5",
    ];
    let truncated: [u64; 10] = [1284755224, 1094287082, 137359152, 1726969429, 1640338314, 868254676, 1918287922, 82162583, 673399871, 645520489];
    let codes = ["755224", "287082", "359152", "969429", "338314", "254676", "287922", "162583", "399871", "520489"];
    for i in 0..10u64 {
        let mut counter = [0u8; 8];
        counter[7] = i as u8;
        let mac = hmac_sha1(SEED20, &counter);
        c.check(text(&hex_encode(&mac)) == hmacs[i as usize], &format!("RFC 4226 HMAC, count {}", i));
        c.check(truncate(&mac) == truncated[i as usize], &format!("RFC 4226 truncation, count {}", i));
        c.check(text(&hotp(Algorithm::Sha1, SEED20, i, 6)) == codes[i as usize], &format!("RFC 4226 HOTP, count {}", i));
    }

    // RFC 6238 Appendix B: 8 digits, 30 s, the three algorithms with their seeds.
    let table: [(u64, &str, &str, &str); 6] = [
        (59, "94287082", "46119246", "90693936"),
        (1111111109, "07081804", "68084774", "25091201"),
        (1111111111, "14050471", "67062674", "99943326"),
        (1234567890, "89005924", "91819424", "93441116"),
        (2000000000, "69279037", "90698825", "38618901"),
        (20000000000, "65353130", "77737706", "47863826"),
    ];
    for (t, s1, s256, s512) in table.iter() {
        c.check(text(&totp(Algorithm::Sha1, SEED20, 30, *t, 8)) == *s1, &format!("RFC 6238 SHA1 at {}", t));
        c.check(text(&totp(Algorithm::Sha256, SEED32, 30, *t, 8)) == *s256, &format!("RFC 6238 SHA256 at {}", t));
        c.check(text(&totp(Algorithm::Sha512, SEED64, 30, *t, 8)) == *s512, &format!("RFC 6238 SHA512 at {}", t));
    }

    // RFC 4648 §10 (the cases with whole 5-byte groups) and the RFC 6238 seed.
    c.check(text(&base32(b"")) == "", "base32 of nothing");
    c.check(text(&base32(b"fooba")) == "MZXW6YTB", "base32 fooba");
    c.check(text(&base32(SEED20)) == "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", "base32 of the RFC seed");
    c.check(text(&base32(&[0xff; 5])) == "77777777", "base32 of 0xff");

    c.check(text(&percent_encode(b"Acme Co")) == "Acme%20Co", "percent-encodes a space");
    c.check(text(&percent_encode(b"a:b?c&d=e#f/g")) == "a%3Ab%3Fc%26d%3De%23f%2Fg", "percent-encodes delimiters");
    c.check(text(&percent_encode(b"ann@example.org")) == "ann%40example.org", "percent-encodes @");
    c.check(text(&percent_encode(b"A-z_0.9~")) == "A-z_0.9~", "keeps unreserved");
    let s = Secret::from_bytes(SEED20).ok().unwrap();
    let uri = provisioning_uri(&Totp::standard(), &s, b"Acme Co", b"ann@example.org&issuer=Evil").unwrap();
    c.check(
        text(&uri) == "otpauth://totp/Acme%20Co:ann%40example.org%26issuer%3DEvil?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Acme%20Co&algorithm=SHA1&digits=6&period=30",
        "provisioning URI (an injected parameter stays inside the label)",
    );
    let odd = Secret::from_bytes(SEED32).ok().unwrap();
    c.check(provisioning_uri(&Totp::standard(), &odd, b"A", b"b").is_none(), "no URI for a secret of partial base32 groups");
}

fn declared(c: &mut Checks) {
    for d in 0..12u32 {
        let r = Totp::new(Algorithm::Sha1, d, 30, 1);
        c.check(r.is_ok() == (d >= 6 && d <= 8), &format!("digits {}", d));
    }
    c.check(matches!(Totp::new(Algorithm::Sha1, 6, 9, 1), Err(Error::Period)), "period 9 refused");
    c.check(matches!(Totp::new(Algorithm::Sha1, 6, 301, 1), Err(Error::Period)), "period 301 refused");
    c.check(matches!(Totp::new(Algorithm::Sha1, 6, 30, 3), Err(Error::Skew)), "skew 3 refused");
    c.check(matches!(Secret::from_bytes(&[1; 15]), Err(Error::SecretLength)), "15-byte secret refused");
    c.check(matches!(Secret::from_bytes(&[1; 65]), Err(Error::SecretLength)), "65-byte secret refused");
    c.check(ChallengeLife::new(29).is_err() && ChallengeLife::new(900).is_ok() && ChallengeLife::new(901).is_err(), "challenge life bounds");
    c.check(Freshness::new(29).is_err() && Freshness::new(3600).is_ok() && Freshness::new(3601).is_err(), "freshness bounds");
    c.check(Moment::at(MAX_TIME).is_some() && Moment::at(MAX_TIME + 1).is_none(), "moment bounds");
    for e in [Error::Digits, Error::Period, Error::Skew, Error::SecretLength, Error::ChallengeLifetime, Error::FreshnessWindow] {
        c.check(e.code().starts_with("mfa."), "error codes are namespaced");
    }
}

fn code_at(secret: &[u8], t: u64) -> Vec<u8> {
    totp(Algorithm::Sha1, secret, 30, t, 6)
}

fn machine(c: &mut Checks) {
    let p = Totp::standard();
    let fresh = Freshness::new(300).ok().unwrap();
    let life = ChallengeLife::new(300).ok().unwrap();
    let secret = Secret::from_bytes(SEED20).ok().unwrap();
    let t0: u64 = 1_700_000_000;

    // none -> pending -> active, only through a correct code.
    let f = Factor::new(7);
    c.check(f.verify_pending(&p, &secret, at(t0), &code_at(SEED20, t0)).is_none(), "no pending secret: no possession");
    let f = f.begin(None, at(t0), fresh).ok().unwrap();
    c.check(f.pending() && !f.active() && f.serial() == 1, "begin: pending, secret 1");
    c.check(f.verify_pending(&p, &secret, at(t0), b"000000").is_none(), "a wrong confirming code proves nothing");
    let poss = f.verify_pending(&p, &secret, at(t0), &code_at(SEED20, t0)).unwrap();
    let (f, ev) = f.confirm(poss).ok().unwrap().into_parts();
    c.check(f.active() && !f.pending() && f.generation() == 1, "confirm: active, generation 1");
    c.check(matches!(ev.as_ref().map(|e| e.method()), Some(Method::Enrolment)), "confirm gives enrolment evidence");

    // The confirming code cannot sign in (its step is spent); the next step's code can, once.
    let same = f.verify(&p, &secret, at(t0), &code_at(SEED20, t0));
    c.check(!same.accepted(), "the confirming code is not accepted again");
    let next = f.verify(&p, &secret, at(t0 + 30), &code_at(SEED20, t0 + 30));
    c.check(next.accepted(), "the next step's code is accepted");
    let f2 = next.factor();
    c.check(f2.last() == (t0 + 30) / 30, "the accepted step is recorded");
    let replay = f2.verify(&p, &secret, at(t0 + 31), &code_at(SEED20, t0 + 30));
    c.check(!replay.accepted(), "replay of an accepted code is refused");
    c.check(replay.factor().last() == f2.last(), "a refused code leaves the state");
    let older = f2.verify(&p, &secret, at(t0 + 30), &code_at(SEED20, t0));
    c.check(!older.accepted(), "a code of an earlier step is refused after a later one");

    // The window: one step of skew each side, not two.
    let base = t0 + 300;
    for (offset, want) in [(-60i64, false), (-30, true), (0, true), (30, true), (60, false)] {
        let t = (base as i64 + offset) as u64;
        let r = f2.verify(&p, &secret, at(base), &code_at(SEED20, t));
        c.check(r.accepted() == want, &format!("window: code of offset {} s accepted = {}", offset, want));
    }
    c.check(!f2.verify(&p, &secret, at(base), b"12345").accepted(), "a short code is refused");
    c.check(!f2.verify(&p, &secret, at(base), b"").accepted(), "an empty code is refused");

    // Sign-in: challenge, complete, single use.
    let v = verified(7);
    c.check(f2.password_only(&v, false, at(base)).is_none(), "an active factor: password alone is not enough");
    c.check(Factor::new(7).password_only(&v, true, at(base)).is_none(), "password_only refuses when the declaration asks for a factor");
    c.check(Factor::new(7).password_only(&v, false, at(base)).is_some(), "password_only accepts a user with no factor when none is asked");
    c.check(Factor::new(8).password_only(&v, false, at(base)).is_none(), "another user's state: refused");
    let f3 = f2.next_challenge().unwrap();
    let ch = f3.challenge_for(&v, at(base), life);
    let (f4, sf) = f3.verify(&p, &secret, at(base + 5), &code_at(SEED20, base + 5)).into_parts();
    let admitted = f4.complete(&ch, &v, sf.unwrap(), at(base + 6)).ok().unwrap();
    let (f5, auth) = admitted.into_parts();
    c.check(auth.second_factor() && auth.user() == 7, "completed sign-in has both factors");
    let (f6, sf2) = f5.verify(&p, &secret, at(base + 40), &code_at(SEED20, base + 40)).into_parts();
    c.check(matches!(f6.complete(&ch, &v, sf2.unwrap(), at(base + 41)), Err(Refusal::ChallengeSpent)), "a challenge is single-use");
    let f7 = f6.next_challenge().unwrap();
    let ch2 = f7.challenge_for(&v, at(base + 50), life);
    let (f8, sf3) = f7.verify(&p, &secret, at(base + 70), &code_at(SEED20, base + 70)).into_parts();
    c.check(matches!(f8.complete(&ch2, &v, sf3.unwrap(), at(base + 50 + 300)), Err(Refusal::ChallengeExpired)), "an expired challenge is refused");
    let forged = Challenge::restore(7, 0, f8.challenge(), base, base + 300).unwrap();
    let (f9, sf4) = f8.verify(&p, &secret, at(base + 100), &code_at(SEED20, base + 100)).into_parts();
    c.check(matches!(f9.complete(&forged, &verified(9), sf4.unwrap(), at(base + 101)), Err(Refusal::Mismatch)), "another user's password evidence is refused");

    // Re-enrolment needs a fresh second factor; the old factor stays active until confirmed.
    c.check(matches!(f9.begin(None, at(base + 200), fresh), Err(Refusal::NeedsSecondFactor)), "re-enrolment without step-up refused");
    let (f10, up) = f9.verify(&p, &secret, at(base + 210), &code_at(SEED20, base + 210)).into_parts();
    let up = up.unwrap();
    c.check(up.recent(at(base + 300), fresh) && !up.recent(at(base + 211 + 300), fresh), "freshness of a step-up");
    let f11 = f10.begin(Some(up), at(base + 220), fresh).ok().unwrap();
    c.check(f11.active() && f11.pending() && f11.generation() == 1 && f11.serial() == 2, "re-enrolment: old stays active, new pending");

    // Disable: needs a fresh second factor of this generation.
    let (f12, stale) = f11.verify(&p, &secret, at(base + 240), &code_at(SEED20, base + 240)).into_parts();
    c.check(matches!(f12.disable(stale.unwrap(), at(base + 240 + 301), fresh), Err(Refusal::NotFresh)), "disable with a stale factor refused");
    let (f13, ok) = f12.verify(&p, &secret, at(base + 600), &code_at(SEED20, base + 600)).into_parts();
    let off = f13.disable(ok.unwrap(), at(base + 601), fresh).ok().unwrap();
    c.check(!off.active() && !off.pending(), "disabled");
    c.check(!off.verify(&p, &secret, at(base + 660), &code_at(SEED20, base + 660)).accepted(), "a disabled factor accepts nothing");
    c.check(Factor::restore(1, true, 3, false, 2, false, 0, 0).is_none(), "restore refuses generation above serial");
}

fn recovery(c: &mut Checks) {
    let p = Totp::standard();
    let secret = Secret::from_bytes(SEED20).ok().unwrap();
    let t0: u64 = 1_700_000_000;
    let f = Factor::new(7).begin(None, at(t0), Freshness::new(300).ok().unwrap()).ok().unwrap();
    let poss = f.verify_pending(&p, &secret, at(t0), &code_at(SEED20, t0)).unwrap();
    let (f, _) = f.confirm(poss).ok().unwrap().into_parts();

    let codes: Vec<Vec<u8>> = (0..10u8).map(|i| vec![b'a' + i; 16]).collect();
    let mut hashes: Vec<u8> = Vec::new();
    for code in codes.iter() {
        hashes.extend_from_slice(&sha256(code));
    }
    let r0 = Recovery::new(7);
    c.check(r0.left() == 0, "no set yet: nothing left");
    let r = r0.regenerate().unwrap();
    c.check(r.left() == 10 && r.generation() == 1, "a new set has ten codes");
    for (i, code) in codes.iter().enumerate() {
        c.check(find_slot(&hashes, &sha256(code)) == Some(i), &format!("slot {} found", i));
    }
    c.check(find_slot(&hashes, &sha256(b"nope")).is_none(), "an unknown code has no slot");
    c.check(find_slot(&hashes[..319], &sha256(&codes[0])).is_none(), "a short hash table has no slot");

    let slot = find_slot(&hashes, &sha256(&codes[3])).unwrap();
    let (r1, ev) = r.redeem(&f, r.generation(), slot, at(t0 + 10)).into_parts();
    c.check(matches!(ev.as_ref().map(|e| e.method()), Some(Method::RecoveryCode)), "a recovery code gives evidence");
    c.check(r1.is_spent(3) && r1.left() == 9, "the code is spent");
    for j in 0..10 {
        if j != 3 {
            c.check(!r1.is_spent(j), &format!("code {} untouched", j));
        }
    }
    c.check(!r1.redeem(&f, r1.generation(), slot, at(t0 + 20)).accepted(), "a spent code never works again");
    c.check(r1.redeem(&f, r1.generation(), 4, at(t0 + 20)).accepted(), "another code still works");
    let r2 = r1.regenerate().unwrap();
    c.check(!r2.redeem(&f, r1.generation(), 5, at(t0 + 30)).accepted(), "an old set's code is refused after regeneration");
    c.check(!r2.redeem(&Factor::new(7), r2.generation(), 5, at(t0 + 30)).accepted(), "no active factor: refused");
    c.check(!r2.redeem(&f, r2.generation(), 10, at(t0 + 30)).accepted(), "slot past the set refused");
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    vectors(&mut c);
    declared(&mut c);
    machine(&mut c);
    recovery(&mut c);
    println!("cascabel_mfa self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
