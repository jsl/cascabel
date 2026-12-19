//! The second-factor flows end to end, generic over the database backend: run on the
//! in-memory backend by `mfa_shell_check` (tools/agent/check) and on real SQLite by
//! `mfa_sqlite` (../check-with-rattle.sh). Every check is counted.

use std::sync::Arc;

use cascabel_accounts::{Account, SignInPolicy, Verified};
use cascabel_crypto::{HmacKey, Key as CKey, XKey};
use cascabel_mfa::{totp, Algorithm};
use cascabel_mfa_shell::store::{F_GENERATION, F_RECOVERY_HASHES, F_SECRET};
use cascabel_mfa_shell::{
    entities, Authenticated, Limit, ManualClock, MemoryLog, Mfa, MfaDecl, MfaError, MfaEvent, Proof, Requester, Requirement, SeqRandom, Step, ROLES_UNAVAILABLE,
};
use db_query::{Backend, DbError, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};

pub struct Checks {
    pub passed: u64,
    pub failed: u64,
}

impl Checks {
    pub fn new() -> Checks {
        Checks { passed: 0, failed: 0 }
    }
    pub fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

pub const T0: u64 = 1_800_000_000;

/// A stand-in for accounts' user entity (the mfa row refers to it).
fn member() -> EntityDef {
    EntityDef {
        name: String::from("member"),
        fields: vec![FieldDef { name: String::from("name"), ty: FieldType::Text { min_len: 1, max_len: 40 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

pub fn schema() -> Schema {
    let mut all = vec![member()];
    all.extend(entities("member"));
    match Schema::new(all) {
        Ok(s) => s,
        Err(issues) => {
            for i in issues.iter() {
                println!("schema: {} {} {}", i.entity, i.item, i.message);
            }
            panic!("schema");
        }
    }
}

pub fn decl(requirement: Requirement, per_user: u32) -> MfaDecl {
    MfaDecl::new("member").issuer(b"Acme Co").require(requirement).limit(Limit::new(per_user, 100, 900))
}

pub struct World<B: Backend> {
    pub db: Db<B>,
    pub mfa: Mfa,
    pub clock: Arc<ManualClock>,
    pub log: Arc<MemoryLog>,
}

pub fn world<B: Backend>(backend: B, requirement: Requirement) -> World<B> {
    world_with(backend, requirement, 60)
}

pub fn world_with<B: Backend>(backend: B, requirement: Requirement, per_user: u32) -> World<B> {
    let mut db = Db::open(backend, schema(), Vec::new(), default_config()).ok().unwrap();
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    for name in ["ann", "bob", "cy", "dee"] {
        let n = String::from(name);
        let r = db.transaction(move |tx| {
            let def = tx.schema().entity(0).unwrap().clone();
            let mut cs = Changeset::for_insert(&def);
            cs.put(0, Value::Text(n.clone()));
            tx.insert(&cs.validate().map_err(DbError::Invalid)?)
        });
        if r.is_err() {
            panic!("seed");
        }
    }
    let clock = Arc::new(ManualClock::at(T0));
    let log = Arc::new(MemoryLog::new());
    let plan = match decl(requirement, per_user).build() {
        Ok(p) => p,
        Err(_) => panic!("declaration"),
    };
    let mfa = match plan.open(
        db.schema(),
        XKey::new(CKey::from_slice(&[7; 32]).ok().unwrap()),
        HmacKey::new(&[9; 32]).ok().unwrap(),
        clock.clone(),
        Arc::new(SeqRandom::new(1)),
        log.clone(),
    ) {
        Ok(m) => m,
        Err(e) => panic!("open: {}", e.code()),
    };
    World { db, mfa, clock, log }
}

pub fn verified(user: u64, epoch: u64) -> Verified {
    Account::restore(user, true, epoch, 0, 0).unwrap().sign_in(SignInPolicy::VerifiedOnly).unwrap()
}

/// RFC 4648 base32 (upper case, no padding) back to bytes: the test reads the manual key.
pub fn unbase32(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc: u64 = 0;
    let mut bits = 0;
    for c in text.iter() {
        let v = if *c >= b'A' && *c <= b'Z' { *c - b'A' } else { *c - b'2' + 26 } as u64;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

const WHO: Requester = Requester { ip: (0, 0xffff_0a00_0001) };

impl<B: Backend> World<B> {
    pub fn tx<T: Send + 'static>(&mut self, f: impl Fn(&Mfa, &mut db_runtime::WriteTx<B::Conn>) -> Result<T, MfaError> + Send + 'static) -> Result<T, MfaError> {
        let m = self.mfa.clone();
        match self.db.transaction(move |tx| match f(&m, tx) {
            Ok(v) => Ok(Ok(v)),
            Err(e) if e.rolls_back() => Err(e.into_db()),
            Err(e) => Ok(Err(e)),
        }) {
            Ok(r) => r,
            Err(e) => Err(MfaError::Store(e)),
        }
    }

    pub fn now(&self) -> u64 {
        use cascabel_mfa_shell::Clock;
        self.clock.now_seconds()
    }

    pub fn code(&self, secret: &[u8]) -> Vec<u8> {
        totp(Algorithm::Sha1, secret, 30, self.now(), 6)
    }

    /// Enrols and confirms `user`: (secret, recovery codes).
    pub fn enrol(&mut self, user: u64) -> (Vec<u8>, Vec<String>) {
        let p = self.tx(move |m, tx| m.enrol(tx, &WHO, user, b"ann@example.org", Proof::Nothing).map(|p| p.manual_key().to_vec()));
        let secret = unbase32(&p.ok().unwrap());
        let code = self.code(&secret);
        let codes = self.tx(move |m, tx| m.confirm(tx, &WHO, user, &code).map(|e| e.recovery.codes().to_vec())).ok().unwrap();
        (secret, codes)
    }

    pub fn sign_in(&mut self, user: u64, role: &'static str) -> Result<Step, MfaError> {
        self.tx(move |m, tx| m.sign_in(tx, &verified(user, 0), role))
    }

    pub fn complete(&mut self, user: u64, epoch: u64, token: &str, proof: &[u8], recovery: bool) -> Result<Authenticated, MfaError> {
        let (t, p) = (token.as_bytes().to_vec(), proof.to_vec());
        self.tx(move |m, tx| {
            let proof = if recovery { Proof::RecoveryCode(&p) } else { Proof::Code(&p) };
            m.complete_sign_in(tx, &WHO, &t, &verified(user, epoch), proof)
        })
    }

    pub fn row_blob(&mut self, user: u64, field: usize) -> Vec<u8> {
        self.db
            .read(move |tx| {
                let row = tx.get_by(1, 0, &[Value::Int(user as i64)])?;
                Ok(match row.and_then(|r| r.get(field).cloned()) {
                    Some(Value::Blob(b)) => b,
                    _ => Vec::new(),
                })
            })
            .unwrap_or_default()
    }
}

fn token(s: Result<Step, MfaError>) -> Option<String> {
    match s {
        Ok(Step::Challenge(t)) => Some(t),
        _ => None,
    }
}

fn is<T>(r: &Result<T, MfaError>, code: &str) -> bool {
    match r {
        Err(e) => e.code() == code,
        Ok(_) => false,
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.len() > 0 && hay.windows(needle.len()).any(|w| w == needle)
}

pub fn declarations(c: &mut Checks, tag: &str) {
    c.check(MfaDecl::new("member").build().is_err(), &format!("{} no issuer refused", tag));
    let bad = MfaDecl::new("member").issuer(b"A").totp(Algorithm::Sha1, 5, 30, 1).challenge_within(10).fresh_within(99999).build();
    match bad {
        Err(issues) => {
            let codes: Vec<&str> = issues.iter().map(|i| i.code).collect();
            c.check(codes == vec!["mfa.digits", "mfa.challenge_life", "mfa.freshness"], &format!("{} every issue at once: {:?}", tag, codes));
        }
        Ok(_) => c.check(false, &format!("{} bad declaration refused", tag)),
    }
    c.check(MfaDecl::new("member").issuer(b"A\nB").build().is_err(), &format!("{} control byte in the issuer refused", tag));
    // `Requirement::Roles` is not yet available (it returns when switching membership
    // rechecks the factor requirement): any role list, empty or not, stops `build`.
    let roles_refused = |r: Requirement| match decl(r, 6).build() {
        Err(issues) => issues.iter().any(|i| i.field == "require" && i.code == ROLES_UNAVAILABLE),
        Ok(_) => false,
    };
    c.check(roles_refused(Requirement::Roles(Vec::new())), &format!("{} empty role list refused (mfa.roles_unavailable)", tag));
    c.check(roles_refused(Requirement::Roles(vec!["admin"])), &format!("{} Requirement::Roles refused: not yet available (mfa.roles_unavailable)", tag));
    let plan = decl(Requirement::Always, 6).build().ok().unwrap();
    let enrolled = decl(Requirement::Enrolled, 6).build().ok().unwrap();
    c.check(plan.required_for("admin") && plan.required_for("member") && !enrolled.required_for("admin"), &format!("{} Always and Enrolled", tag));
    c.check(plan.describe_markdown().contains("| totp | SHA1, 6 digits, 30 s, skew 1 step(s) |"), &format!("{} describe", tag));
    c.check(plan.describe_json().starts_with("[{\"setting\":\"issuer\""), &format!("{} describe_json", tag));
}

pub fn enrolment<B: Backend>(c: &mut Checks, make: &dyn Fn(&str) -> B, tag: &str) {
    let mut w = world(make("enrolment"), Requirement::Enrolled);
    let p = w.tx(|m, tx| m.enrol(tx, &WHO, 1, b"ann@example.org", Proof::Nothing).map(|p| (p.uri().to_vec(), p.manual_key().to_vec())));
    let (uri, manual) = p.ok().unwrap();
    let secret = unbase32(&manual);
    c.check(secret.len() == 20, &format!("{} a 160-bit secret", tag));
    let want = format!("otpauth://totp/Acme%20Co:ann%40example.org?secret={}&issuer=Acme%20Co&algorithm=SHA1&digits=6&period=30", String::from_utf8_lossy(&manual));
    c.check(uri == want.as_bytes(), &format!("{} provisioning URI", tag));
    c.check(!w.tx(|m, tx| m.enabled(tx, 1)).ok().unwrap(), &format!("{} pending is not enabled", tag));
    let sealed = w.row_blob(1, cascabel_mfa_shell::store::F_PENDING_SECRET);
    c.check(sealed.len() == 20 + 40 && !contains(&sealed, &secret), &format!("{} the pending secret is sealed", tag));

    // Signing in before confirmation needs nothing: the factor is not active.
    c.check(matches!(w.sign_in(1, "member"), Ok(Step::Done(_))), &format!("{} pending: password only", tag));

    c.check(is(&w.tx(|m, tx| m.confirm(tx, &WHO, 1, b"000000").map(|_| ())), "mfa.invalid_code"), &format!("{} wrong confirming code", tag));
    c.check(is(&w.tx(|m, tx| m.confirm(tx, &WHO, 1, b"12a456").map(|_| ())), "mfa.invalid_code"), &format!("{} malformed confirming code", tag));
    c.check(is(&w.tx(|m, tx| m.confirm(tx, &WHO, 2, b"000000").map(|_| ())), "mfa.not_pending"), &format!("{} no enrolment to confirm", tag));
    let code = w.code(&secret);
    let codes = w.tx(move |m, tx| m.confirm(tx, &WHO, 1, &code).map(|e| e.recovery.codes().to_vec())).ok().unwrap();
    c.check(codes.len() == 10 && codes.iter().all(|k| k.len() == 19 && k.as_bytes()[4] == b'-'), &format!("{} ten recovery codes", tag));
    c.check(w.tx(|m, tx| m.enabled(tx, 1)).ok().unwrap(), &format!("{} confirmed is enabled", tag));
    let hashes = w.row_blob(1, F_RECOVERY_HASHES);
    c.check(hashes.len() == 320 && !codes.iter().any(|k| contains(&hashes, k.replace('-', "").as_bytes())), &format!("{} only hashes stored", tag));
    let active = w.row_blob(1, F_SECRET);
    c.check(active.len() == 60 && !contains(&active, &secret), &format!("{} the active secret is sealed", tag));
    c.check(w.row_blob(1, cascabel_mfa_shell::store::F_PENDING_SECRET).is_empty(), &format!("{} the pending column is cleared", tag));
    let again = w.code(&secret);
    c.check(is(&w.tx(move |m, tx| m.confirm(tx, &WHO, 1, &again).map(|_| ())), "mfa.not_pending"), &format!("{} confirm twice refused", tag));
}

pub fn sign_in<B: Backend>(c: &mut Checks, make: &dyn Fn(&str) -> B, tag: &str) {
    let mut w = world(make("sign_in"), Requirement::Enrolled);
    let (secret, codes) = w.enrol(1);
    w.clock.advance(30);

    let t = token(w.sign_in(1, "member")).unwrap();
    c.check(is(&w.complete(1, 0, &t, b"000000", false), "mfa.invalid_code"), &format!("{} wrong code", tag));
    let code = w.code(&secret);
    let auth = w.complete(1, 0, &t, &code, false);
    c.check(matches!(&auth, Ok(a) if a.second_factor() && a.user() == 1), &format!("{} code completes sign-in", tag));
    c.check(is(&w.complete(1, 0, &t, &code, false), "mfa.invalid_code"), &format!("{} replayed code refused", tag));

    // A new challenge; the same code (same step) is still refused: replay across challenges.
    let t2 = token(w.sign_in(1, "member")).unwrap();
    c.check(is(&w.complete(1, 0, &t2, &code, false), "mfa.invalid_code"), &format!("{} replay across challenges refused", tag));
    w.clock.advance(30);
    let next = w.code(&secret);
    c.check(w.complete(1, 0, &t2, &next, false).is_ok(), &format!("{} next step's code accepted", tag));
    c.check(is(&w.complete(1, 0, &t2, &next, false), "mfa.invalid_code"), &format!("{} spent challenge (code also spent)", tag));
    w.clock.advance(30);
    let fresh = w.code(&secret);
    c.check(is(&w.complete(1, 0, &t2, &fresh, false), "mfa.invalid_challenge"), &format!("{} spent challenge refused", tag));

    // Tampered, foreign, expired, older epoch.
    let t3 = token(w.sign_in(1, "member")).unwrap();
    let mut forged = t3.clone().into_bytes();
    let last = forged.len() - 1;
    forged[last] = if forged[last] == b'A' { b'B' } else { b'A' };
    let forged = String::from_utf8_lossy(&forged).to_string();
    w.clock.advance(30);
    let k = w.code(&secret);
    c.check(is(&w.complete(1, 0, &forged, &k, false), "mfa.invalid_challenge"), &format!("{} tampered token refused", tag));
    c.check(is(&w.complete(1, 0, "not.a-token", &k, false), "mfa.invalid_challenge"), &format!("{} garbage token refused", tag));
    c.check(w.mfa.challenge_user(t3.as_bytes()) == Some(1) && w.mfa.challenge_user(forged.as_bytes()).is_none(), &format!("{} challenge_user", tag));
    w.clock.advance(30);
    let k = w.code(&secret);
    c.check(is(&w.complete(1, 1, &t3, &k, false), "mfa.invalid_challenge"), &format!("{} older password epoch refused", tag));
    let t4 = token(w.sign_in(1, "member")).unwrap();
    w.clock.advance(301);
    let k = w.code(&secret);
    c.check(is(&w.complete(1, 0, &t4, &k, false), "mfa.invalid_challenge"), &format!("{} expired challenge refused", tag));

    // Recovery codes: once each, in any case and spacing; the others keep working.
    w.clock.advance(30);
    let t5 = token(w.sign_in(1, "member")).unwrap();
    let typed = codes[2].to_lowercase().replace('-', " ");
    c.check(w.complete(1, 0, &t5, typed.as_bytes(), true).is_ok(), &format!("{} recovery code signs in", tag));
    let t6 = token(w.sign_in(1, "member")).unwrap();
    c.check(is(&w.complete(1, 0, &t6, codes[2].as_bytes(), true), "mfa.invalid_code"), &format!("{} spent recovery code refused", tag));
    c.check(w.complete(1, 0, &t6, codes[3].as_bytes(), true).is_ok(), &format!("{} another recovery code works", tag));
    let t7 = token(w.sign_in(1, "member")).unwrap();
    c.check(is(&w.complete(1, 0, &t7, b"AAAA-AAAA-AAAA-AAAA", true), "mfa.invalid_code"), &format!("{} unknown recovery code refused", tag));

    // A user with no factor: the code endpoints give the same answer as a wrong code.
    let none = w.tx(|m, tx| m.disable(tx, &WHO, 2, Proof::Code(b"123456")));
    let some = w.tx(|m, tx| m.disable(tx, &WHO, 1, Proof::Code(b"123456")));
    c.check(none.is_err() && some.is_err(), &format!("{} disable refused for both", tag));
    if let (Err(a), Err(b)) = (none, some) {
        c.check(a.reply() == b.reply() && a.code() == "mfa.invalid_code", &format!("{} no enumeration: same reply", tag));
    }
    c.check(matches!(w.sign_in(2, "member"), Ok(Step::Done(a)) if !a.second_factor()), &format!("{} no factor: password only", tag));

    // The log never carries a code: every field is a number or a literal.
    let events = w.log.events();
    c.check(events.iter().any(|e| matches!(e, MfaEvent::SignIn { outcome: "completed", user: 1 })), &format!("{} completions logged", tag));
    c.check(events.iter().any(|e| matches!(e, MfaEvent::Checked { method: "recovery_code", outcome: "accepted", .. })), &format!("{} recovery logged", tag));
}

pub fn manage<B: Backend>(c: &mut Checks, make: &dyn Fn(&str) -> B, tag: &str) {
    let mut w = world(make("manage"), Requirement::Enrolled);
    let (secret, codes) = w.enrol(1);
    w.clock.advance(30);

    // Re-enrolment needs a fresh factor; the old one works until the new one is confirmed.
    c.check(is(&w.tx(|m, tx| m.enrol(tx, &WHO, 1, b"x", Proof::Nothing).map(|_| ())), "mfa.needs_second_factor"), &format!("{} re-enrol without proof refused", tag));
    let k = w.code(&secret);
    let manual = w.tx(move |m, tx| m.enrol(tx, &WHO, 1, b"x", Proof::Code(&k)).map(|p| p.manual_key().to_vec())).ok().unwrap();
    let secret2 = unbase32(&manual);
    c.check(secret2 != secret, &format!("{} a new secret", tag));
    w.clock.advance(30);
    let t = token(w.sign_in(1, "member")).unwrap();
    let old = w.code(&secret);
    c.check(w.complete(1, 0, &t, &old, false).is_ok(), &format!("{} old factor works while the new one is pending", tag));
    w.clock.advance(30);
    let k2 = w.code(&secret2);
    let codes2 = w.tx(move |m, tx| m.confirm(tx, &WHO, 1, &k2).map(|e| e.recovery.codes().to_vec())).ok().unwrap();
    w.clock.advance(30);
    let t = token(w.sign_in(1, "member")).unwrap();
    let old = w.code(&secret);
    c.check(is(&w.complete(1, 0, &t, &old, false), "mfa.invalid_code"), &format!("{} re-enrolment supersedes the old secret", tag));
    c.check(is(&w.complete(1, 0, &t, codes[0].as_bytes(), true), "mfa.invalid_code"), &format!("{} re-enrolment retires the old recovery set", tag));
    let k = w.code(&secret2);
    c.check(w.complete(1, 0, &t, &k, false).is_ok(), &format!("{} the new secret signs in", tag));

    // A new recovery set with a recovery code: the old set stops working.
    let fresh = w.tx(move |m, tx| m.regenerate_recovery(tx, &WHO, 1, Proof::Nothing).map(|r| r.codes().to_vec()));
    c.check(is(&fresh, "mfa.needs_second_factor"), &format!("{} regeneration without proof refused", tag));
    let k = codes2[0].clone();
    let codes3 = w.tx(move |m, tx| m.regenerate_recovery(tx, &WHO, 1, Proof::RecoveryCode(k.as_bytes())).map(|r| r.codes().to_vec())).ok().unwrap();
    let t = token(w.sign_in(1, "member")).unwrap();
    c.check(is(&w.complete(1, 0, &t, codes2[1].as_bytes(), true), "mfa.invalid_code"), &format!("{} regeneration retires the old set", tag));
    c.check(w.complete(1, 0, &t, codes3[1].as_bytes(), true).is_ok(), &format!("{} the new set works", tag));

    // Disable with a recovery code, then the password suffices again.
    c.check(is(&w.tx(|m, tx| m.disable(tx, &WHO, 1, Proof::Nothing)), "mfa.needs_second_factor"), &format!("{} disable without proof refused", tag));
    let k = codes3[5].clone();
    c.check(w.tx(move |m, tx| m.disable(tx, &WHO, 1, Proof::RecoveryCode(k.as_bytes()))).is_ok(), &format!("{} disable with a recovery code", tag));
    c.check(!w.tx(|m, tx| m.enabled(tx, 1)).ok().unwrap(), &format!("{} disabled", tag));
    c.check(w.row_blob(1, F_SECRET).is_empty(), &format!("{} the secret is erased", tag));
    c.check(matches!(w.sign_in(1, "member"), Ok(Step::Done(a)) if !a.second_factor()), &format!("{} password only after disabling", tag));

    // A row that breaks the model is refused, not guessed.
    let r = w.db.transaction(|tx| {
        let row = tx.get_by(1, 0, &[Value::Int(1)])?.unwrap();
        let mut cs = Changeset::for_update(&row);
        cs.put(F_GENERATION, Value::Int(999));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check(r.is_ok(), &format!("{} corrupt the row", tag));
    c.check(is(&w.sign_in(1, "member"), "mfa.corrupt_row") || matches!(w.sign_in(1, "member"), Err(MfaError::Store(_))), &format!("{} corrupt row refused", tag));
}

pub fn required<B: Backend>(c: &mut Checks, make: &dyn Fn(&str) -> B, tag: &str) {
    let mut w = world(make("required"), Requirement::Always);
    let mut e = world(make("required_enrolled"), Requirement::Enrolled);
    c.check(matches!(e.sign_in(1, "admin"), Ok(Step::Done(_))), &format!("{} sign_in answers Step::Done for a user with no factor (Enrolled)", tag));
    let t = match w.sign_in(1, "member") {
        Ok(Step::Enrol(t)) => t,
        _ => String::new(),
    };
    c.check(!t.is_empty(), &format!("{} sign_in answers Step::Enrol for a user without a factor (Always)", tag));
    let tb = t.clone().into_bytes();
    c.check(is(&w.tx(move |m, tx| m.enrol_at_sign_in(tx, &WHO, &tb, &verified(2, 0), b"x").map(|_| ())), "mfa.invalid_challenge"), &format!("{} enrol token is user-bound", tag));
    let tb = t.clone().into_bytes();
    let manual = w.tx(move |m, tx| m.enrol_at_sign_in(tx, &WHO, &tb, &verified(1, 0), b"ann").map(|p| p.manual_key().to_vec())).ok().unwrap();
    let secret = unbase32(&manual);
    let k = w.code(&secret);
    let tb = t.clone().into_bytes();
    let r = w.tx(move |m, tx| m.confirm_at_sign_in(tx, &WHO, &tb, &verified(1, 0), &k).map(|(e, a)| (e.recovery.codes().len(), a.second_factor())));
    c.check(matches!(r, Ok((10, true))), &format!("{} enrolment at sign-in completes it with both factors", tag));
    c.check(matches!(w.sign_in(1, "member"), Ok(Step::Challenge(_))), &format!("{} enrolled: a member is challenged too", tag));

    let mut a = world(make("always"), Requirement::Always);
    c.check(matches!(a.sign_in(3, "member"), Ok(Step::Enrol(_))), &format!("{} sign_in answers Step::Enrol for any user with no factor (Always)", tag));
}

pub fn throttled<B: Backend>(c: &mut Checks, make: &dyn Fn(&str) -> B, tag: &str) {
    let mut w = world_with(make("throttle"), Requirement::Enrolled, 6);
    let (_secret, _codes) = w.enrol(1);
    let t = token(w.sign_in(1, "member")).unwrap();
    let mut refused = 0;
    for _ in 0..8 {
        if is(&w.complete(1, 0, &t, b"000000", false), "mfa.rate_limited") {
            refused += 1;
        }
    }
    // The confirmation counted once; 6 per user in the window.
    c.check(refused == 3, &format!("{} the per-user limit refuses ({} refused)", tag, refused));
    let r = w.complete(1, 0, &t, b"000000", false);
    if let Err(e) = r {
        let (status, body) = e.reply();
        c.check(status == 429 && body.starts_with("{\"err\":\"rate_limited\",\"retry_after\":"), &format!("{} 429 reply", tag));
    }
    c.check(w.log.events().iter().any(|e| matches!(e, MfaEvent::Throttled { by: "user", .. })), &format!("{} throttle logged", tag));
    w.clock.advance(901);
    let t = token(w.sign_in(1, "member")).unwrap();
    c.check(is(&w.complete(1, 0, &t, b"000000", false), "mfa.invalid_code"), &format!("{} the window passes", tag));
}

pub fn run_all<B: Backend>(c: &mut Checks, make: &dyn Fn(&str) -> B, tag: &str) {
    declarations(c, tag);
    enrolment(c, make, tag);
    sign_in(c, make, tag);
    manage(c, make, tag);
    required(c, make, tag);
    throttled(c, make, tag);
}
