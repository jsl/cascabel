//! Self-check of cascabel_accounts, the pure crate (Rust dialect; built as `accounts_check`).
//! What the proofs cover is in ../PROOF-STATUS.md; this checks the same functions at run time,
//! over every combination of small inputs, with counted checks. Last line: `N checks, M failed`.

use cascabel_accounts::{
    acknowledge, hash_verifier, plan_forgot, plan_resend, plan_sign_up, verifier_matches, Account, Error, Known,
    Lifetime, Moment, Outcome, PasswordProblem, PasswordRules, Plan, Purpose, SignInPolicy, Token, TokenState,
    MAX_COUNTER, MAX_LIFETIME, MAX_TIME, MIN_LIFETIME, PASSWORD_CEILING, PASSWORD_FLOOR,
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

fn at(s: u64) -> Moment {
    Moment::at(s).unwrap()
}

fn life(s: u64) -> Lifetime {
    Lifetime::new(s).ok().unwrap()
}

const PURPOSES: [Purpose; 2] = [Purpose::Verify, Purpose::Reset];
const STATES: [TokenState; 4] = [TokenState::Issued, TokenState::Used, TokenState::Expired, TokenState::Superseded];

/// The reference: what `usable` must say.
fn usable_ref(a: &Account, t: &Token, now: u64) -> bool {
    t.state() == TokenState::Issued
        && t.user() == a.user()
        && t.epoch() == a.epoch()
        && t.serial() == a.serial(t.purpose())
        && now < t.expires_at()
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    // ---- declared values
    for s in [0, 1, MIN_LIFETIME - 1, MIN_LIFETIME, 3600, MAX_LIFETIME, MAX_LIFETIME + 1, u64::MAX] {
        match Lifetime::new(s) {
            Ok(l) => c.check(s >= MIN_LIFETIME && s <= MAX_LIFETIME && l.seconds() == s, &format!("lifetime {} kept", s)),
            Err(Error::LifetimeTooShort) => c.check(s < MIN_LIFETIME, &format!("lifetime {} too short", s)),
            Err(Error::LifetimeTooLong) => c.check(s > MAX_LIFETIME, &format!("lifetime {} too long", s)),
            Err(_) => c.check(false, "lifetime: another error"),
        }
    }
    c.check(Moment::at(MAX_TIME).is_some() && Moment::at(MAX_TIME + 1).is_none(), "moment bounds");
    for (min, max, want) in [
        (8usize, 64usize, None),
        (7, 64, Some(Error::PasswordFloor)),
        (8, 1025, Some(Error::PasswordCeiling)),
        (20, 10, Some(Error::PasswordOrder)),
        (PASSWORD_FLOOR, PASSWORD_CEILING, None),
    ] {
        let got = PasswordRules::new(min, max);
        let ok = match (&got, want) {
            (Ok(r), None) => r.min() == min && r.max() == max,
            (Err(e), Some(w)) => *e == w,
            _ => false,
        };
        c.check(ok, &format!("PasswordRules::new({}, {})", min, max));
    }
    c.check(Error::PasswordOrder.code() == "accounts.password_order", "error code");
    let rules = PasswordRules::new(10, 20).ok().unwrap();
    for n in 0..30usize {
        let pw = vec![b'x'; n];
        let got = rules.check(&pw);
        let want = if n < 10 { Err(PasswordProblem::TooShort) } else if n > 20 { Err(PasswordProblem::TooLong) } else { Ok(()) };
        c.check(got == want, &format!("password of {} bytes", n));
    }
    c.check(PasswordProblem::TooShort.code() == "accounts.password_too_short", "password code");

    // ---- verifier hashing and the constant-time comparison
    let v = [7u8; 32];
    let h = hash_verifier(&v);
    let hex: String = h.iter().map(|b| format!("{:02x}", b)).collect();
    c.check(hex == "4bb06f8e4e3a7715d201d573d0aa423762e55dabd61a2c02278fa56cc6d294e0", "hash is SHA-256 (Python hashlib)");
    c.check(verifier_matches(&h, &hash_verifier(&v)), "same verifier matches");
    let mut w = v;
    w[31] ^= 1;
    c.check(!verifier_matches(&h, &hash_verifier(&w)), "one bit off: no match");
    c.check(!verifier_matches(&h, &h[..31]), "short hash: no match");

    // ---- issue, supersede, redeem: a story
    let fresh = Account::new(42);
    c.check(!fresh.verified() && fresh.epoch() == 0 && fresh.serial(Purpose::Verify) == 0, "new account");
    let t0 = 1_800_000_000u64;
    let one = fresh.issue(Purpose::Verify, at(t0), life(3600)).unwrap();
    let a1 = one.account();
    let tok1 = one.token();
    c.check(a1.usable(&tok1, at(t0)) && tok1.expires_at() == t0 + 3600 && tok1.serial() == 1, "issued token is usable");
    c.check(!a1.usable(&tok1, at(t0 + 3600)), "not usable at its expiry");
    let r = a1.redeem(&tok1, Purpose::Verify, true, at(t0 + 3600));
    c.check(r.outcome() == Outcome::Expired && r.token().state() == TokenState::Expired, "redeemed at expiry: expired");
    let two = a1.issue(Purpose::Verify, at(t0 + 10), life(3600)).unwrap();
    let a2 = two.account();
    c.check(!a2.usable(&tok1, at(t0 + 10)) && a2.usable(&two.token(), at(t0 + 10)), "a second token supersedes the first");
    let r = a2.redeem(&tok1, Purpose::Verify, true, at(t0 + 11));
    c.check(r.outcome() == Outcome::Superseded && r.token().state() == TokenState::Superseded && !r.account().verified(), "the superseded token is refused and marked");
    c.check(tok1.superseded().state() == TokenState::Superseded, "superseded(): issued becomes superseded");
    let reset_tok = a2.issue(Purpose::Reset, at(t0 + 12), life(600)).unwrap();
    c.check(reset_tok.account().usable(&two.token(), at(t0 + 12)), "a reset token does not supersede the verify token");
    let r = a2.redeem(&two.token(), Purpose::Reset, true, at(t0 + 12));
    c.check(r.outcome() == Outcome::WrongPurpose, "a verify token does not redeem as reset");
    let r = a2.redeem(&two.token(), Purpose::Verify, false, at(t0 + 12));
    c.check(r.outcome() == Outcome::Mismatch && r.token().state() == TokenState::Issued, "a wrong secret changes nothing");
    let r = a2.redeem(&two.token(), Purpose::Verify, true, at(t0 + 12));
    c.check(r.outcome() == Outcome::Accepted && r.token().state() == TokenState::Used && r.account().verified(), "accepted: used and verified");
    let again = r.account().redeem(&r.token(), Purpose::Verify, true, at(t0 + 13));
    c.check(again.outcome() == Outcome::Spent && again.token().state() == TokenState::Used, "used once: spent forever");
    c.check(r.token().superseded().state() == TokenState::Used, "superseded(): used stays used");

    // reset: epoch moves, every session and outstanding token is revoked
    let a3 = r.account();
    let v3 = a3.issue(Purpose::Verify, at(t0 + 20), life(3600)).unwrap();
    let a4 = v3.account();
    let rs = a4.issue(Purpose::Reset, at(t0 + 21), life(600)).unwrap();
    let a5 = rs.account();
    let session = a5.sign_in(SignInPolicy::VerifiedOnly).unwrap();
    c.check(a5.session_current(session.epoch()), "a session of the current epoch is current");
    let done = a5.redeem(&rs.token(), Purpose::Reset, true, at(t0 + 22));
    c.check(done.outcome() == Outcome::Accepted && done.account().epoch() == a5.epoch() + 1, "reset accepted: epoch + 1");
    c.check(!done.account().session_current(session.epoch()), "reset: the old session is revoked");
    c.check(a5.usable(&v3.token(), at(t0 + 22)) && !done.account().usable(&v3.token(), at(t0 + 22)), "reset: the outstanding verify token is revoked");

    // ---- exhaustive over small models: redeem against the reference
    let mut visited = 0u64;
    let mut wrong = 0u64;
    for epoch in 0..3u64 {
        for vs in 0..3u64 {
            for rsr in 0..3u64 {
                for verified in [false, true] {
                    let a = Account::restore(7, verified, epoch, vs, rsr).unwrap();
                    for tp in PURPOSES {
                        for st in STATES {
                            for te in 0..3u64 {
                                for ts in 0..3u64 {
                                    for user in [7u64, 8] {
                                        let t = Token::restore(tp, user, te, ts, st, 100).unwrap();
                                        for ask in PURPOSES {
                                            for matched in [false, true] {
                                                for now in [99u64, 100] {
                                                    let r = a.redeem(&t, ask, matched, at(now));
                                                    let should = usable_ref(&a, &t, now) && tp == ask && matched;
                                                    let ok_accept = (r.outcome() == Outcome::Accepted) == should;
                                                    let ok_state = if r.outcome() == Outcome::Accepted {
                                                        r.token().state() == TokenState::Used
                                                            && r.account().verified()
                                                            && ((ask == Purpose::Verify && r.account().epoch() == epoch)
                                                                || (ask == Purpose::Reset && r.account().epoch() == epoch + 1))
                                                    } else {
                                                        r.account().epoch() == epoch && r.account().verified() == verified
                                                    };
                                                    let ok_final = st == TokenState::Issued || r.token().state() == st;
                                                    let ok_reuse = r.outcome() != Outcome::Accepted || !r.account().usable(&r.token(), at(0));
                                                    visited += 1;
                                                    if !(ok_accept && ok_state && ok_final && ok_reuse) {
                                                        wrong += 1;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    c.check(wrong == 0, &format!("redeem: {} of {} combinations disagree with the reference", wrong, visited));
    c.check(visited == 3 * 3 * 3 * 2 * 2 * 4 * 3 * 3 * 2 * 2 * 2 * 2, "redeem: every combination visited");
    c.check(Account::restore(1, false, MAX_COUNTER + 1, 0, 0).is_none(), "restore refuses an epoch past MAX_COUNTER");
    c.check(Token::restore(Purpose::Verify, 1, 0, 0, TokenState::Issued, MAX_TIME + MAX_LIFETIME + 1).is_none(), "restore refuses an expiry past the range");
    let top = Account::restore(1, false, 0, MAX_COUNTER, 0).unwrap();
    c.check(top.issue(Purpose::Verify, at(1), life(60)).is_none() && top.issue(Purpose::Reset, at(1), life(60)).is_some(), "a serial at MAX_COUNTER refuses to issue");

    // ---- sign-in evidence
    for verified in [false, true] {
        let a = Account::restore(9, verified, 3, 0, 0).unwrap();
        c.check(a.sign_in(SignInPolicy::VerifiedOnly).is_some() == verified, "verified-only policy");
        let v = a.sign_in(SignInPolicy::AllowUnverified).unwrap();
        c.check(v.user() == 9 && v.epoch() == 3 && v.address_confirmed() == verified, "allow-unverified policy carries the flag");
    }

    // ---- plans: one mail each; and the one answer
    let knowns = [Known::Absent, Known::Unverified, Known::Confirmed];
    c.check(knowns.map(plan_sign_up) == [Plan::CreateAndVerify, Plan::SendVerification, Plan::AlreadyRegistered], "sign-up plans");
    c.check(knowns.map(plan_resend) == [Plan::NoAccount, Plan::SendVerification, Plan::AlreadyVerified], "resend plans");
    c.check(knowns.map(plan_forgot) == [Plan::NoAccount, Plan::SendReset, Plan::SendReset], "forgot plans");
    let _answers = [acknowledge(Plan::CreateAndVerify), acknowledge(Plan::NoAccount)];
    c.check(std::mem::size_of::<cascabel_accounts::Ack>() == 1, "Ack is one byte (proved always 0)");
    c.check(Plan::NoAccount.code() == "no_account" && Outcome::Spent.code() == "spent", "codes");

    println!("cascabel_accounts self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
