//! The smallest app that uses cascabel_mfa_shell: declare, open, enrol, confirm, sign in.
use std::sync::Arc;

use cascabel_accounts::{Account, SignInPolicy};
use cascabel_crypto::{random, HmacKey, XKey};
use cascabel_mfa::{totp, Algorithm};
use cascabel_mfa_shell::{entities, Clock, MfaDecl, NoLog, Proof, Requester, Requirement, Step, SystemClock, SystemRandom};
use db_query::{DbError, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;

fn main() {
    // The app's schema: its user entity (accounts' `entities("member")` in a real app) and mfa's.
    let member = EntityDef {
        name: String::from("member"),
        fields: vec![FieldDef { name: String::from("name"), ty: FieldType::Text { min_len: 1, max_len: 40 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let mut all = vec![member];
    all.extend(entities("member"));
    let mut db = Db::open(MemBackend::new(), Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    db.migrate(MigratePolicy::Safe).ok().unwrap();
    db.transaction(|tx| {
        let mut cs = Changeset::for_insert(tx.schema().entity(0).unwrap());
        cs.put(0, Value::Text(String::from("ann")));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)
    })
    .ok()
    .unwrap();

    // The declaration: who needs a second factor, and the name authenticators show.
    let plan = MfaDecl::new("member").issuer(b"Acme").require(Requirement::Enrolled).build().ok().unwrap();
    let secret_key = XKey::new(random::random_key().ok().unwrap()); // KeyDecl::encrypt_at_rest in an app
    let challenge_key = HmacKey::from_key(&random::random_key().ok().unwrap());
    let mfa = plan.open(db.schema(), secret_key, challenge_key, Arc::new(SystemClock), Arc::new(SystemRandom), Arc::new(NoLog)).ok().unwrap();
    let who = Requester::ipv4(203, 0, 113, 7);

    // Enrol user 1, then confirm with the first code from the authenticator.
    let m = mfa.clone();
    let key = db.transaction(move |tx| Ok(m.enrol(tx, &who, 1, b"ann@example.org", Proof::Nothing).ok().unwrap().manual_key().to_vec())).ok().unwrap();
    let secret = base32_decode(&key);
    let m = mfa.clone();
    let code = totp(Algorithm::Sha1, &secret, 30, SystemClock.now_seconds(), 6);
    db.transaction(move |tx| Ok(m.confirm(tx, &who, 1, &code).ok().unwrap().recovery.codes().len())).ok().unwrap();

    // Sign in: after the password (`Accounts::sign_in` gives the `Verified`), ask for a code.
    let m = mfa.clone();
    let step = db.transaction(move |tx| {
        let verified = Account::restore(1, true, 0, 0, 0).unwrap().sign_in(SignInPolicy::VerifiedOnly).unwrap();
        Ok(m.sign_in(tx, &verified, "member").ok().unwrap())
    });
    match step.ok().unwrap() {
        Step::Done(_) => println!("signed in with the password alone"),
        Step::Challenge(_) => println!("asks for a code"),
        Step::Enrol(_) => println!("must enrol"),
    }
}

/// What the authenticator app does with the manual key (RFC 4648 base32).
fn base32_decode(text: &[u8]) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u64, 0);
    for c in text.iter() {
        acc = (acc << 5) | if *c >= b'A' { *c - b'A' } else { *c - b'2' + 26 } as u64;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}
