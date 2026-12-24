//! Shared multi-tenant scoped outbox regression suite.
//!
//! Runs identical assertions on BOTH disposable SQLite (`tests/main.rs`) and
//! disposable PostgreSQL 16 (`tests/pg16_scoped_outbox.rs`):
//!   1. Raw `Jobs::post` preserved behavior (unprefixed keys still collide across tenants).
//!   2. Scoped `scoped_jobs::post` two-tenant isolation (different AND identical payloads).
//!   3. Same-tenant duplicate & same-key different-body dedupe semantics (no body comparison).
//!   4. Envelope mismatch rejections (`AccountMismatch`, `PrincipalMismatch`) with 0 DB writes.
//!   5. Invalid & excess-length key rejections (empty, bad bytes, `< 8`, `== 8`, `== 64`, `== 65`,
//!      `u64::MAX` boundary, separator disambiguation `t1_0_order42` vs `t10_order42`) with 0 DB writes.
//!   6. Raw-key coexistence: disjoint `OutboxDecl` kinds isolate; shared `OutboxDecl` kind collides
//!      when a raw caller deliberately posts `t101_order-000042`.

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Allowed, Hmac, Policy, Rule};
use cascabel_jobs_worker::{
    db_error, entities, outbox_entities, Backoff, Jobs, Key, ManualClock, NoLog, OutboxDecl, Registry,
};
use cascabel_scoped_jobs::{deliver, post, scoped_key, Envelope, Kind, Outcome, ScopedPostError, Worker};
use db_query::{Backend, DbError, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::Schema;
use std::sync::{Arc, Mutex};

fn grant(account: u64, principal: u64) -> Allowed {
    let key = Hmac::new(b"scoped-outbox-test");
    let token = issue_session(&key, &[5; 16], principal, account, 1, 100);
    let who = open_session(&key, &token, 1).unwrap().subject();
    let policy = Policy::new(vec![Rule { resource: 1, action: 1, role: 1, owner_only: false }]);
    authorize(&policy, who, own_collection(&who, 1, 1)).unwrap()
}

struct CaptureWorker {
    delivered: Mutex<Vec<(String, u64, u64, Vec<u8>)>>,
}

impl Worker for CaptureWorker {
    fn kind(&self) -> Kind {
        Kind::Delegated
    }

    fn resolve(&self, item: &Envelope) -> Result<Allowed, Outcome> {
        Ok(grant(item.account(), item.principal()))
    }

    fn apply(&self, key: &Key, grant: &Allowed, payload: &[u8]) -> Outcome {
        self.delivered.lock().unwrap().push((
            String::from(key.as_str()),
            grant.tenant().account(),
            grant.subject().principal(),
            payload.to_vec(),
        ));
        Outcome::Accepted
    }
}

fn open_outbox_db<B: Backend>(backend: B) -> Db<B> {
    let mut defs = entities();
    defs.extend(outbox_entities());
    let mut cfg = default_config();
    cfg.readers = 1;
    let schema = Schema::new(defs).ok().unwrap();
    let mut db = Db::open(backend, schema, Vec::new(), cfg).ok().unwrap();
    assert!(db.migrate(MigratePolicy::Safe).is_ok());
    db
}

fn parcel_count<B: Backend>(jobs: &Jobs, db: &Db<B>) -> usize {
    jobs.parcels(db).ok().unwrap().len()
}

fn job_count<B: Backend>(jobs: &Jobs, db: &Db<B>) -> usize {
    jobs.all(db).ok().unwrap().len()
}

/// Posts and COMMITS, also when the post was refused: a refused post must itself have written
/// nothing, not depend on its caller to roll back.
fn post_scoped<B: Backend>(
    db: &mut Db<B>,
    jobs: &Jobs,
    kind: &OutboxDecl<Envelope>,
    who: &Allowed,
    local_key: Vec<u8>,
    env: &Envelope,
) -> Result<(i64, i64, bool), ScopedPostError> {
    let j = jobs.clone();
    let k = kind.clone();
    let g = who.clone();
    let e = env.clone();
    let outcome: Arc<Mutex<Option<Result<(i64, i64, bool), ScopedPostError>>>> =
        Arc::new(Mutex::new(None));
    let out_slot = outcome.clone();
    let committed = db.transaction(move |tx| {
        let res = post(tx, &j, &k, &g, &local_key, &e).map(|p| (p.parcel(), p.job(), p.deduped()));
        *out_slot.lock().unwrap() = Some(res);
        Ok(())
    });
    assert!(committed.is_ok(), "the transaction of a post must commit");
    outcome.lock().unwrap().take().unwrap()
}

fn post_raw<B: Backend>(
    db: &mut Db<B>,
    jobs: &Jobs,
    kind: &OutboxDecl<Envelope>,
    key: &[u8],
    env: &Envelope,
) -> (i64, i64, bool) {
    let j = jobs.clone();
    let k = kind.clone();
    let rk = Key::new(key).unwrap();
    let e = env.clone();
    db.transaction(move |tx| {
        let p = j.post(tx, &k, &rk, &e).map_err(db_error)?;
        Ok((p.parcel(), p.job(), p.deduped()))
    })
    .ok()
    .unwrap()
}

fn drain<B: Backend>(registry: &Registry<CaptureWorker>, db: &mut Db<B>, jobs: &Jobs) -> Vec<(String, u64, u64, Vec<u8>)> {
    let worker = CaptureWorker { delivered: Mutex::new(Vec::new()) };
    while registry.work_one(db, jobs, &worker).ok().unwrap().is_some() {}
    worker.delivered.lock().unwrap().clone()
}

pub fn run_all<B: Backend>(label: &str, make_backend: &dyn Fn(&str) -> B) {
    let backoff = Backoff::fixed(10).ok().unwrap();
    let k_raw = OutboxDecl::<Envelope>::new("raw_notify", 3, backoff, 30_000).ok().unwrap();
    let k_scoped = OutboxDecl::<Envelope>::new("scoped_notify", 3, backoff, 30_000).ok().unwrap();

    // 1. Raw Jobs::post preserved behavior: unprefixed keys still collide across tenants.
    {
        let mut db = open_outbox_db(make_backend("raw_baseline"));
        let reg = Registry::new().deliver(&k_raw, deliver::<CaptureWorker>);
        let jobs = reg.open(db.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();
        let e101 = Envelope::new(Kind::Delegated, &grant(101, 1), b"p101".to_vec());
        let e202 = Envelope::new(Kind::Delegated, &grant(202, 1), b"p202".to_vec());
        let (p1, j1, d1) = post_raw(&mut db, &jobs, &k_raw, b"order-000042", &e101);
        let (p2, j2, d2) = post_raw(&mut db, &jobs, &k_raw, b"order-000042", &e202);
        assert!(!d1 && d2 && p1 == p2 && j1 == j2);
        assert!(parcel_count(&jobs, &db) == 1);
        let sent = drain(&reg, &mut db, &jobs);
        assert!(sent.len() == 1 && sent[0].1 == 101 && sent[0].3 == b"p101");
        println!("[{}] 1_raw_baseline_preserved: ok", label);
        db.shutdown();
    }

    // 2. Scoped post two-tenant isolation (different AND identical payloads).
    {
        let mut db = open_outbox_db(make_backend("isolation"));
        let reg = Registry::new().deliver(&k_scoped, deliver::<CaptureWorker>);
        let jobs = reg.open(db.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();
        let g101 = grant(101, 1);
        let g202 = grant(202, 1);
        let e101_diff = Envelope::new(Kind::Delegated, &g101, b"p101".to_vec());
        let e202_diff = Envelope::new(Kind::Delegated, &g202, b"p202".to_vec());
        let (p1, j1, d1) = post_scoped(&mut db, &jobs, &k_scoped, &g101, b"order-000042".to_vec(), &e101_diff).ok().unwrap();
        let (p2, j2, d2) = post_scoped(&mut db, &jobs, &k_scoped, &g202, b"order-000042".to_vec(), &e202_diff).ok().unwrap();
        assert!(!d1 && !d2 && p1 != p2 && j1 != j2);

        let e101_same = Envelope::new(Kind::Delegated, &g101, b"same".to_vec());
        let e202_same = Envelope::new(Kind::Delegated, &g202, b"same".to_vec());
        let (p3, _, d3) = post_scoped(&mut db, &jobs, &k_scoped, &g101, b"order-000043".to_vec(), &e101_same).ok().unwrap();
        let (p4, _, d4) = post_scoped(&mut db, &jobs, &k_scoped, &g202, b"order-000043".to_vec(), &e202_same).ok().unwrap();
        assert!(!d3 && !d4 && p3 != p4);
        assert!(parcel_count(&jobs, &db) == 4);

        let parcels = jobs.parcels(&db).ok().unwrap();
        let keys: Vec<String> = parcels.iter().map(|p| p.key.clone()).collect();
        assert!(keys.contains(&String::from("t101_order-000042")));
        assert!(keys.contains(&String::from("t202_order-000042")));
        assert!(keys.contains(&String::from("t101_order-000043")));
        assert!(keys.contains(&String::from("t202_order-000043")));

        let sent = drain(&reg, &mut db, &jobs);
        assert!(sent.len() == 4);
        assert!(sent.contains(&(String::from("t101_order-000042"), 101, 1, b"p101".to_vec())));
        assert!(sent.contains(&(String::from("t202_order-000042"), 202, 1, b"p202".to_vec())));
        assert!(sent.contains(&(String::from("t101_order-000043"), 101, 1, b"same".to_vec())));
        assert!(sent.contains(&(String::from("t202_order-000043"), 202, 1, b"same".to_vec())));

        // 3. Same-tenant duplicate & same-key different-body semantics (no body comparison).
        let (p1_dup, j1_dup, d1_dup) =
            post_scoped(&mut db, &jobs, &k_scoped, &g101, b"order-000042".to_vec(), &e101_diff).ok().unwrap();
        assert!(d1_dup && p1_dup == p1 && j1_dup == j1);
        let e101_body2 = Envelope::new(Kind::Delegated, &g101, b"different-body".to_vec());
        let (p1_diff, j1_diff, d1_diff) =
            post_scoped(&mut db, &jobs, &k_scoped, &g101, b"order-000042".to_vec(), &e101_body2).ok().unwrap();
        assert!(d1_diff && p1_diff == p1 && j1_diff == j1);
        assert!(parcel_count(&jobs, &db) == 4);
        println!("[{}] 2_isolation_and_3_same_tenant_dedupe: ok", label);
        db.shutdown();
    }

    // 4. Envelope mismatch rejections (zero DB writes).
    {
        let mut db = open_outbox_db(make_backend("mismatch"));
        let reg = Registry::new().deliver(&k_scoped, deliver::<CaptureWorker>);
        let jobs = reg.open(db.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();
        let g101_p1 = grant(101, 1);
        let g202_p1 = grant(202, 1);
        let g101_p2 = grant(101, 2);
        let e202 = Envelope::new(Kind::Delegated, &g202_p1, b"x".to_vec());
        let e101_p2 = Envelope::new(Kind::Delegated, &g101_p2, b"x".to_vec());

        let r_acct = post_scoped(&mut db, &jobs, &k_scoped, &g101_p1, b"order-000042".to_vec(), &e202);
        assert!(matches!(r_acct, Err(ScopedPostError::AccountMismatch { grant_account: 101, envelope_account: 202 })));
        let r_prin = post_scoped(&mut db, &jobs, &k_scoped, &g101_p1, b"order-000042".to_vec(), &e101_p2);
        assert!(matches!(r_prin, Err(ScopedPostError::PrincipalMismatch { grant_principal: 1, envelope_principal: 2 })));
        assert!(parcel_count(&jobs, &db) == 0 && job_count(&jobs, &db) == 0);
        println!("[{}] 4_envelope_mismatches_zero_writes: ok", label);
        db.shutdown();
    }

    // 5. Invalid & excess-length key rejections, exact boundaries, u64::MAX, separator witness.
    {
        let mut db = open_outbox_db(make_backend("keys"));
        let reg = Registry::new().deliver(&k_scoped, deliver::<CaptureWorker>);
        let jobs = reg.open(db.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();
        let g1 = grant(1, 1);
        let e1 = Envelope::new(Kind::Delegated, &g1, b"x".to_vec());
        let g10 = grant(10, 1);
        let e10 = Envelope::new(Kind::Delegated, &g10, b"x".to_vec());
        let g101 = grant(101, 1);
        let e101 = Envelope::new(Kind::Delegated, &g101, b"x".to_vec());
        let gmax = grant(u64::MAX, 1);
        let emax = Envelope::new(Kind::Delegated, &gmax, b"x".to_vec());

        // Empty and invalid local_key bytes.
        assert!(matches!(
            post_scoped(&mut db, &jobs, &k_scoped, &g101, b"".to_vec(), &e101),
            Err(ScopedPostError::InvalidLocalKey)
        ));
        for bad in [b"ord 42".as_slice(), b"ord/42", b"ord\n42", b"ord:42", b"ord\042"] {
            assert!(matches!(
                post_scoped(&mut db, &jobs, &k_scoped, &g101, bad.to_vec(), &e101),
                Err(ScopedPostError::InvalidLocalKey)
            ));
        }

        // Too short: t1_ab (5 < 8).
        assert!(matches!(
            post_scoped(&mut db, &jobs, &k_scoped, &g1, b"ab".to_vec(), &e1),
            Err(ScopedPostError::KeyTooShort)
        ));
        // Too long: t101_ (5) + 60 = 65 > 64.
        let k60 = vec![b'a'; 60];
        assert!(matches!(
            post_scoped(&mut db, &jobs, &k_scoped, &g101, k60, &e101),
            Err(ScopedPostError::KeyTooLong)
        ));
        // u64::MAX: t18446744073709551615_ (22) + 43 = 65 > 64.
        let k43 = vec![b'z'; 43];
        assert!(matches!(
            post_scoped(&mut db, &jobs, &k_scoped, &gmax, k43, &emax),
            Err(ScopedPostError::KeyTooLong)
        ));
        assert!(parcel_count(&jobs, &db) == 0 && job_count(&jobs, &db) == 0);

        // Exact lower boundary: t1_abcde (8 bytes).
        assert!(scoped_key(&g1, b"abcde").ok().unwrap().as_bytes() == b"t1_abcde");
        let (_, _, d_lo) = post_scoped(&mut db, &jobs, &k_scoped, &g1, b"abcde".to_vec(), &e1).ok().unwrap();
        assert!(!d_lo);

        // Exact upper boundary: t101_ (5) + 59 = 64 bytes.
        let k59 = vec![b'b'; 59];
        assert!(scoped_key(&g101, &k59).ok().unwrap().as_bytes().len() == 64);
        let (_, _, d_hi) = post_scoped(&mut db, &jobs, &k_scoped, &g101, k59, &e101).ok().unwrap();
        assert!(!d_hi);

        // u64::MAX exact upper boundary: t18446744073709551615_ (22) + 42 = 64 bytes.
        let k42 = vec![b'c'; 42];
        let sk_max = scoped_key(&gmax, &k42).ok().unwrap();
        assert!(sk_max.as_bytes().len() == 64 && sk_max.as_str().starts_with("t18446744073709551615_"));
        let (_, _, d_max) = post_scoped(&mut db, &jobs, &k_scoped, &gmax, k42, &emax).ok().unwrap();
        assert!(!d_max);

        // Separator disambiguation witness: t1_0_order42 vs t10_order42.
        assert!(scoped_key(&g1, b"0_order42").ok().unwrap().as_bytes() == b"t1_0_order42");
        assert!(scoped_key(&g10, b"order42").ok().unwrap().as_bytes() == b"t10_order42");
        let (pw1, _, dw1) = post_scoped(&mut db, &jobs, &k_scoped, &g1, b"0_order42".to_vec(), &e1).ok().unwrap();
        let (pw2, _, dw2) = post_scoped(&mut db, &jobs, &k_scoped, &g10, b"order42".to_vec(), &e10).ok().unwrap();
        assert!(!dw1 && !dw2 && pw1 != pw2);
        assert!(parcel_count(&jobs, &db) == 5);
        println!("[{}] 5_key_validation_boundaries_and_witness: ok", label);
        db.shutdown();
    }

    // 6. Explicit raw-key coexistence test (disjoint kind isolates; shared kind collides).
    {
        let mut db = open_outbox_db(make_backend("coexist"));
        let reg = Registry::new()
            .deliver(&k_raw, deliver::<CaptureWorker>)
            .deliver(&k_scoped, deliver::<CaptureWorker>);
        let jobs = reg.open(db.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();
        let g101 = grant(101, 1);
        let e_raw = Envelope::new(Kind::Delegated, &g101, b"raw-body".to_vec());
        let e_scoped = Envelope::new(Kind::Delegated, &g101, b"scoped-body".to_vec());

        // Disjoint OutboxDecl kinds: raw_notify vs scoped_notify with identical key string -> isolated.
        let (pr, _, dr) = post_raw(&mut db, &jobs, &k_raw, b"t101_order-000042", &e_raw);
        let (ps, js, ds) = post_scoped(&mut db, &jobs, &k_scoped, &g101, b"order-000042".to_vec(), &e_scoped).ok().unwrap();
        assert!(!dr && !ds && pr != ps);
        assert!(parcel_count(&jobs, &db) == 2);

        // Shared OutboxDecl kind: raw caller deliberately posting "t101_order-000042" on k_scoped DOES collide!
        let (pc, jc, dc) = post_raw(&mut db, &jobs, &k_scoped, b"t101_order-000042", &e_raw);
        assert!(dc && pc == ps && jc == js);
        assert!(parcel_count(&jobs, &db) == 2);
        println!("[{}] 6_raw_coexistence_disjoint_ok_shared_collides: ok", label);
        db.shutdown();
    }
}
