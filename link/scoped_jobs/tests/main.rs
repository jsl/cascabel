mod scoped_outbox_suite;

use cascabel_authz::{Hmac, Policy, Rule, authorize, issue_session, open_session, own_collection, Allowed};
use cascabel_jobs_worker::{
    Backoff, Claim, Delivery, JobAuthority, Key, ManualClock, NoLog, OutboxDecl, Parcel, Registry, Settled,
    WriteJobCx, WriteRegistry, db_error, entities, outbox_entities,
};
use cascabel_scoped_jobs::{
    authority_of, deliver, deliver_write, execute, execute_write, Envelope, Kind, Outcome, Worker, WriteWorker,
};
use db_query::{Backend, DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::SqliteBackend;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

fn grant(account: u64, principal: u64) -> Allowed {
    let key = Hmac::new(b"fixture");
    let token = issue_session(&key, &[1; 16], principal, account, 1, 10);
    let who = open_session(&key, &token, 1).unwrap().subject();
    let policy = Policy::new(vec![Rule { resource: 1, action: 1, role: 1, owner_only: false }]);
    authorize(&policy, who, own_collection(&who, 1, 1)).unwrap()
}

struct State { kind: Kind, hits: AtomicUsize }
impl Worker for State {
    fn kind(&self) -> Kind { self.kind }
    fn service_principal(&self, _: u64) -> Option<u64> { Some(9) }
    fn resolve(&self, item: &Envelope) -> Result<Allowed, Outcome> {
        // Principal 3 lost membership after posting. Account 2 resolves to the wrong account.
        if item.principal() == 3 { return Err(Outcome::Refused); }
        Ok(grant(1, item.principal()))
    }
    fn apply(&self, _: &Key, grant: &Allowed, bytes: &[u8]) -> Outcome {
        assert!(grant.tenant().account() == 1 && bytes == b"ok");
        self.hits.fetch_add(1, Ordering::SeqCst);
        Outcome::Accepted
    }
    fn notify(&self, key: &Key, item: &Envelope) -> Outcome {
        assert!(key.as_bytes() == b"account1_notice" && item.account() == 1);
        Outcome::Accepted
    }
}

fn main() {
    let phase = std::env::args().nth(1).unwrap();
    let mut state = State { kind: Kind::Scheduled, hits: AtomicUsize::new(0) };
    let key = Key::new(b"account1_notice").unwrap();
    let job = |p| Envelope::new(Kind::Scheduled, &grant(1,p), b"ok".to_vec());
    assert!(matches!(execute(&state, &key, &job(8)), Outcome::Refused));
    assert!(matches!(execute(&state, &key, &job(9)), Outcome::Accepted));
    assert!(state.hits.swap(0, Ordering::SeqCst) == 1);
    let notice = Envelope::new(Kind::Notification, &grant(1,3), vec![]);
    assert!(matches!(execute(&state, &key, &notice), Outcome::Refused));
    state.kind = Kind::Notification;
    assert!(matches!(execute(&state, &key, &notice), Outcome::Accepted));
    state.kind = Kind::Delegated;
    let mut bytes = Vec::new();
    notice.encode(&mut bytes);
    assert!(Envelope::decode(&bytes[..27]).is_none());
    bytes[0] = 2;
    assert!(Envelope::decode(&bytes).is_none());
    let mut defs = entities();
    defs.extend(outbox_entities());
    let mut db = Db::open(SqliteBackend::file("queue.sqlite3"), Schema::new(defs).ok().unwrap(),
        vec![], default_config()).ok().unwrap();
    assert!(db.migrate(MigratePolicy::Safe).is_ok());
    let kind = OutboxDecl::new("scoped", 3, Backoff::exponential(10, 100).ok().unwrap(), 30000).ok().unwrap();
    let registry = Registry::new().deliver(&kind, deliver::<State>);
    let jobs = registry.open(db.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();
    for (account, principal) in [(1,1), (2,1), (1,3)] {
        let item = Envelope::new(Kind::Delegated, &grant(account,principal), b"ok".to_vec());
        let key = Key::new(format!("account_{}_principal_{}", account, principal).as_bytes()).unwrap();
        let j = jobs.clone();
        let k = kind.clone();
        let deduped = db.transaction(move |tx| Ok(j.post(tx, &k, &key, &item).map_err(db_error)?.deduped())).ok().unwrap();
        assert!(deduped == (phase != "post"));
    }
    if phase == "post" { std::process::exit(41); }
    let mut count = 0;
    while registry.work_one(&mut db, &jobs, &state).ok().unwrap().is_some() { count += 1; }
    if phase == "resume" {
        assert!(count == 3 && state.hits.load(Ordering::SeqCst) == 1);
        test_write_workers();
        scoped_outbox_suite::run_all("sqlite", &|name| {
            let path = format!("scoped_outbox_{}.sqlite3", name);
            let _ = std::fs::remove_file(&path);
            SqliteBackend::file(&path)
        });
    } else { assert!(count == 0 && state.hits.load(Ordering::SeqCst) == 0); }
    println!("{} passed", phase);
}

struct WriteState {
    kind: Kind,
    revoked_principal: u64,
    writes: AtomicUsize,
    notifies: AtomicUsize,
}

impl<B: Backend> WriteWorker<B> for WriteState {
    fn kind(&self) -> Kind { self.kind }
    fn service_principal(&self, _: u64) -> Option<u64> { Some(9) }
    fn resolve(&self, item: &Envelope) -> Result<Allowed, Outcome> {
        if item.principal() == self.revoked_principal {
            return Err(Outcome::Refused);
        }
        Ok(grant(item.account(), item.principal()))
    }
    fn apply_write(&self, cx: &mut WriteJobCx<B>, _: &Key, grant: &Allowed, payload: &[u8]) -> Outcome {
        let acct = grant.tenant().account() as i64;
        let val = payload.len() as i64;
        match cx.transaction(move |tx| {
            let def = tx.schema().entity(0).unwrap().clone();
            let mut cs = Changeset::for_insert(&def);
            cs.put(0, Value::Int(acct));
            cs.put(1, Value::Int(val));
            tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
            Ok(())
        }) {
            Ok(()) => {
                self.writes.fetch_add(1, Ordering::SeqCst);
                Outcome::Accepted
            }
            Err(_) => Outcome::Retry,
        }
    }
    fn notify(&self, key: &Key, item: &Envelope) -> Outcome {
        assert!(key.as_bytes() == b"notice_key_1" && item.account() == 1);
        self.notifies.fetch_add(1, Ordering::SeqCst);
        Outcome::Accepted
    }
}

fn deliver_write_state(
    worker: &WriteState,
    delivery: Delivery<Envelope>,
    cx: &mut WriteJobCx<SqliteBackend>,
    claim: Claim,
) -> Settled {
    deliver_write(worker, delivery, cx, claim)
}

fn test_write_workers() {
    let mut defs = vec![EntityDef {
        name: "ledger".to_string(),
        fields: vec![
            FieldDef { name: "account".to_string(), ty: FieldType::Int { min: 1, max: 999 }, nullable: false, default: None },
            FieldDef { name: "amount".to_string(), ty: FieldType::Int { min: 0, max: 999 }, nullable: false, default: None },
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }];
    defs.extend(entities());
    defs.extend(outbox_entities());
    let _ = std::fs::remove_file("write_jobs.sqlite3");
    let mut db = Db::open(SqliteBackend::file("write_jobs.sqlite3"), Schema::new(defs).ok().unwrap(), vec![], default_config()).ok().unwrap();
    assert!(db.migrate(MigratePolicy::Safe).is_ok());

    let kind_delegated = OutboxDecl::new("delegated_w", 2, Backoff::fixed(10).ok().unwrap(), 30000).ok().unwrap();
    let kind_sched = OutboxDecl::new("sched_w", 2, Backoff::fixed(10).ok().unwrap(), 30000).ok().unwrap();
    let kind_notify = OutboxDecl::new("notify_w", 2, Backoff::fixed(10).ok().unwrap(), 30000).ok().unwrap();

    let reg = WriteRegistry::<WriteState, SqliteBackend>::new()
        .deliver_write(&kind_delegated, authority_of, deliver_write_state)
        .deliver_write(&kind_sched, authority_of, deliver_write_state)
        .deliver_write(&kind_notify, authority_of, deliver_write_state);
    let jobs = reg.open(db.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();

    // Case 4: Delegated user with active membership succeeds, revoked principal 3 is refused cleanly.
    let active = Envelope::new(Kind::Delegated, &grant(1, 1), b"hello".to_vec());
    let revoked = Envelope::new(Kind::Delegated, &grant(1, 3), b"hello".to_vec());
    assert!(matches!(authority_of(&active), JobAuthority::DelegatedUser { account: 1, principal: 1 }));
    let k1 = Key::new(b"delegated_1").unwrap();
    let k2 = Key::new(b"delegated_3").unwrap();
    let (j1, kd) = (jobs.clone(), kind_delegated.clone());
    db.transaction(move |tx| {
        j1.post(tx, &kd, &k1, &active).map_err(db_error)?;
        j1.post(tx, &kd, &k2, &revoked).map_err(db_error)?;
        Ok(())
    }).ok().unwrap();

    let mut st = WriteState { kind: Kind::Delegated, revoked_principal: 3, writes: AtomicUsize::new(0), notifies: AtomicUsize::new(0) };
    while reg.work_one(&mut db, &jobs, &st).ok().unwrap().is_some() {}
    assert!(st.writes.load(Ordering::SeqCst) == 1);
    assert!(db.read(|tx| tx.count(0, Filter::All)).ok() == Some(1));

    // ScheduledService: wrong principal 8 refused, service principal 9 writes.
    st.kind = Kind::Scheduled;
    let bad_svc = Envelope::new(Kind::Scheduled, &grant(1, 8), b"tick".to_vec());
    let ok_svc = Envelope::new(Kind::Scheduled, &grant(1, 9), b"tick".to_vec());
    assert!(matches!(authority_of(&ok_svc), JobAuthority::ScheduledService { account: 1, service_principal: 9 }));
    let ks1 = Key::new(b"sched_bad").unwrap();
    let ks2 = Key::new(b"sched_ok1").unwrap();
    let (j2, ks) = (jobs.clone(), kind_sched.clone());
    db.transaction(move |tx| {
        j2.post(tx, &ks, &ks1, &bad_svc).map_err(db_error)?;
        j2.post(tx, &ks, &ks2, &ok_svc).map_err(db_error)?;
        Ok(())
    }).ok().unwrap();
    while reg.work_one(&mut db, &jobs, &st).ok().unwrap().is_some() {}
    assert!(st.writes.load(Ordering::SeqCst) == 2);

    // CommittedNotification: calls notify(), never calls apply_write(), authority_of maps to CommittedNotification.
    st.kind = Kind::Notification;
    let notice = Envelope::new(Kind::Notification, &grant(1, 3), vec![]);
    assert!(authority_of(&notice) == JobAuthority::CommittedNotification);
    let kn = Key::new(b"notice_key_1").unwrap();
    let (j3, kno) = (jobs.clone(), kind_notify.clone());
    db.transaction(move |tx| {
        j3.post(tx, &kno, &kn, &notice).map_err(db_error)?;
        Ok(())
    }).ok().unwrap();
    while reg.work_one(&mut db, &jobs, &st).ok().unwrap().is_some() {}
    assert!(st.notifies.load(Ordering::SeqCst) == 1 && st.writes.load(Ordering::SeqCst) == 2);
    let _ = execute_write::<SqliteBackend, WriteState>;
}
