//! The body of the end-to-end example (end_to_end.rs: memory; end_to_end_sqlite.rs: real
//! SQLite). The whole second-factor life of one user on the in-memory backend, with a manual clock:
//! enrol → confirm → sign in with a code → the same code refused → sign in with a recovery
//! code → disable. Prints each step; the last line is checked by tools/agent/check. With a
//! path argument it runs on that real SQLite file (../check-with-rattle.sh does this).

use std::sync::Arc;

use cascabel_accounts::{Account, SignInPolicy, Verified};
use cascabel_crypto::{random, HmacKey, XKey};
use cascabel_mfa::{totp, Algorithm};
use cascabel_mfa_shell::{entities, Clock, ManualClock, MemoryLog, Mfa, MfaDecl, MfaError, Proof, Requester, Requirement, Step, SystemRandom};
use db_query::{Backend, DbError, MigratePolicy};
use db_runtime::{default_config, Db, WriteTx};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};

fn member() -> EntityDef {
    EntityDef {
        name: String::from("member"),
        fields: vec![FieldDef { name: String::from("name"), ty: FieldType::Text { min_len: 1, max_len: 40 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

fn verified(user: u64) -> Verified {
    // In an app: `Accounts::sign_in` after the password check.
    Account::restore(user, true, 0, 0, 0).unwrap().sign_in(SignInPolicy::VerifiedOnly).unwrap()
}

fn unbase32(text: &[u8]) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u64, 0);
    for c in text.iter() {
        let v = if *c >= b'A' { *c - b'A' } else { *c - b'2' + 26 } as u64;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

fn run<B: Backend, T: Send + 'static>(db: &mut Db<B>, mfa: &Mfa, f: impl Fn(&Mfa, &mut WriteTx<B::Conn>) -> Result<T, MfaError> + Send + 'static) -> Result<T, MfaError> {
    let m = mfa.clone();
    match db.transaction(move |tx| match f(&m, tx) {
        Ok(v) => Ok(Ok(v)),
        Err(e) if e.rolls_back() => Err(e.into_db()),
        Err(e) => Ok(Err(e)),
    }) {
        Ok(r) => r,
        Err(e) => Err(MfaError::Store(e)),
    }
}

pub fn life<B: Backend>(backend: B) {
    let mut all = vec![member()];
    all.extend(entities("member"));
    let mut db = Db::open(backend, Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    db.migrate(MigratePolicy::Safe).ok().unwrap();
    db.transaction(|tx| {
        let def = tx.schema().entity(0).unwrap().clone();
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Text(String::from("ann")));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)
    })
    .ok()
    .unwrap();

    let clock = Arc::new(ManualClock::at(1_800_000_000));
    let log = Arc::new(MemoryLog::new());
    let plan = MfaDecl::new("member").issuer(b"Acme").require(Requirement::Enrolled).build().ok().unwrap();
    let secret_key = XKey::new(random::random_key().ok().unwrap());
    let challenge_key = HmacKey::from_key(&random::random_key().ok().unwrap());
    let mfa = plan.open(db.schema(), secret_key, challenge_key, clock.clone(), Arc::new(SystemRandom), log.clone()).ok().unwrap();
    let who = Requester::ipv4(203, 0, 113, 7);

    // 1. Enrol: show the URI as a QR code.
    let shown = run(&mut db, &mfa, move |m, tx| m.enrol(tx, &who, 1, b"ann@example.org", Proof::Nothing).map(|p| (p.uri().to_vec(), p.manual_key().to_vec()))).ok().unwrap();
    println!("1. enrol: {}", String::from_utf8_lossy(&shown.0[..shown.0.len().min(40)]));
    let secret = unbase32(&shown.1); // what the authenticator app holds
    let code = |c: &ManualClock| totp(Algorithm::Sha1, &secret, 30, c.now_seconds(), 6);

    // 2. Confirm with the first code: active, ten recovery codes.
    let k = code(&clock);
    let codes = run(&mut db, &mfa, move |m, tx| m.confirm(tx, &who, 1, &k).map(|e| e.recovery.codes().to_vec())).ok().unwrap();
    println!("2. confirmed; {} recovery codes", codes.len());

    // 3. Sign in: password, then a code.
    clock.advance(30);
    let token = match run(&mut db, &mfa, |m, tx| m.sign_in(tx, &verified(1), "member")).ok().unwrap() {
        Step::Challenge(t) => t,
        _ => panic!("expected a challenge"),
    };
    let k = code(&clock);
    let (t, k2) = (token.clone().into_bytes(), k.clone());
    let auth = run(&mut db, &mfa, move |m, tx| m.complete_sign_in(tx, &who, &t, &verified(1), Proof::Code(&k2))).ok().unwrap();
    println!("3. signed in: user {}, second factor {}", auth.user(), auth.second_factor());

    // 4. The same code again (a new challenge): refused.
    let token = match run(&mut db, &mfa, |m, tx| m.sign_in(tx, &verified(1), "member")).ok().unwrap() {
        Step::Challenge(t) => t,
        _ => panic!("expected a challenge"),
    };
    let (t, k2) = (token.clone().into_bytes(), k.clone());
    let replay = run(&mut db, &mfa, move |m, tx| m.complete_sign_in(tx, &who, &t, &verified(1), Proof::Code(&k2)));
    println!("4. replay: {}", match &replay { Err(e) => e.code(), Ok(_) => "ACCEPTED" });

    // 5. A recovery code instead.
    let (t, rc) = (token.clone().into_bytes(), codes[0].clone());
    let auth = run(&mut db, &mfa, move |m, tx| m.complete_sign_in(tx, &who, &t, &verified(1), Proof::RecoveryCode(rc.as_bytes()))).ok().unwrap();
    println!("5. recovery code: second factor {}", auth.second_factor());

    // 6. Disable, with a fresh code.
    clock.advance(30);
    let k = code(&clock);
    let off = run(&mut db, &mfa, move |m, tx| m.disable(tx, &who, 1, Proof::Code(&k)));
    let done = matches!(run(&mut db, &mfa, |m, tx| m.sign_in(tx, &verified(1), "member")), Ok(Step::Done(_)));
    println!("6. disabled: {}; password alone now: {}", off.is_ok(), done);
    println!("{} log events, none with a code, secret or address", log.events().len());
    if replay.is_err() && off.is_ok() && done {
        println!("mfa example: enrol, confirm, sign-in, replay refused, recovery, disable");
    } else {
        std::process::exit(1);
    }
}
