//! A tenant-scoped write-capable job (`jobs_scoped_check`, built by ../../check-with-rattle.sh).
//! Ported from lane/writing-jobs onto `WriteRegistry::register_write` / `WriteJobCx`.
//!
//! The enqueuing handler stores the tenant as `JobAccount::of(&tenant).to_wire()` in the
//! payload; the writing job decodes it (`JobAccount::from_wire`, the checked constructor), opens
//! `scoped_transaction` on its context's write handle (`cx.db_mut()`) with
//! `TenantKey::for_job`, and writes without filtering by account by hand: the scoped
//! transaction puts the account on new rows, sees only the tenant's rows, and refuses another
//! tenant's row. The app state holds the tenancy and a counter, no database handle.
//!
//! Also the shared-state pattern of GAP-28: the router's `App` keeps an `Arc<Shared>`, and the
//! workers are started with a clone of that same `Arc`.

use cascabel_jobs_worker::*;
use cascabel_scope::{owned_by, scoped_read, scoped_transaction, JobAccount, Tenancy, TenantKey};
use db_query::{Backend, Col, DbError, Dir, Filter, MigratePolicy, Select};
use db_runtime::{default_config, Db};
use db_schema::{CmpOp, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

const REMINDER: usize = 0;
const R_ACCOUNT: usize = 0;
const R_TEXT: usize = 1;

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

fn schema() -> Schema {
    let mut all = vec![EntityDef {
        name: String::from("reminder"),
        fields: vec![
            FieldDef { name: String::from("account"), ty: FieldType::Int { min: 1, max: i64::MAX }, nullable: false, default: None },
            FieldDef { name: String::from("text"), ty: FieldType::Text { min_len: 1, max_len: 200 }, nullable: false, default: None },
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }];
    all.extend(entities());
    match Schema::new(all) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    }
}

/// What the router and the workers share (GAP-28): read state only. No `Db` in it: a route
/// writes with `&mut App`'s `db`, a writing job with the worker's handle.
struct Shared {
    tenancy: Arc<Tenancy>,
    ran: AtomicU64,
    refused: AtomicU64,
}

/// The router's state (it would sit in `RwLock<App>` behind `Router::handle`).
struct App<B: Backend> {
    db: Db<B>,
    shared: Arc<Shared>,
}

/// The payload: the tenant (`JobAccount::to_wire`) and a row of another tenant to try to
/// touch (0 for none).
fn remind_decl() -> JobDecl<(u64, u64)> {
    JobDecl::new("remind", 2, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

fn service(p: &(u64, u64)) -> JobAuthority {
    JobAuthority::ScheduledService { account: p.0, service_principal: 0 }
}

fn remind<B: Backend>(shared: &Shared, p: (u64, u64), cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    shared.ran.fetch_add(1, Ordering::SeqCst);
    let account = match JobAccount::from_wire(p.0 as i64) {
        Ok(a) => a,
        // Not a positive account id: the payload can never be right.
        Err(_) => return claim.fail(FailReason::Permanent),
    };
    let key = TenantKey::for_job(&account);
    let other = p.1 as i64;
    let db = match cx.db_mut() {
        Ok(db) => db,
        Err(_) => return claim.fail(FailReason::Permanent),
    };
    let written: Result<u64, DbError> = scoped_transaction(db, &shared.tenancy, &key, move |tx| {
        // The account is put by the scope; the count sees only this tenant's rows.
        let mut row = tx.new_row(REMINDER)?;
        row.put(R_TEXT, Value::Text(String::from("submit your timesheet")));
        tx.insert(&row.validate().map_err(DbError::Invalid)?)?;
        if other > 0 && tx.delete(REMINDER, other)? {
            return Err(DbError::Rule(String::from("deleted another tenant's row")));
        }
        tx.count(REMINDER, Filter::All)
    });
    match written {
        Ok(_) => claim.complete(),
        Err(_) => {
            shared.refused.fetch_add(1, Ordering::SeqCst);
            claim.retry()
        }
    }
}

fn accounts_of<B: Backend>(db: &Db<B>) -> Vec<i64> {
    db.read(|tx| {
        tx.select(&Select { entity: REMINDER, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 })
    })
    .unwrap_or_default()
    .iter()
    .map(|r| match r.get(R_ACCOUNT) {
        Some(Value::Int(v)) => *v,
        _ => -1,
    })
    .collect()
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let schema = schema();
    let tenancy = match Tenancy::new(&schema, &[owned_by("reminder", "account")]) {
        Ok(t) => Arc::new(t),
        Err(e) => panic!("tenancy: {}", e.join("; ")),
    };
    let mut db = match Db::open(MemBackend::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("db"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    let registry: WriteRegistry<Shared, MemBackend> = WriteRegistry::new().register_write(&remind_decl(), service, remind::<MemBackend>);
    let clock = ManualClock::at(1_700_000_000_000);
    let jobs = match registry.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)) {
        Ok(j) => j,
        Err(_) => panic!("jobs"),
    };
    let shared = Arc::new(Shared { tenancy: tenancy.clone(), ran: AtomicU64::new(0), refused: AtomicU64::new(0) });
    let worker_db = db.split();
    let app = RwLock::new(App { db, shared: shared.clone() });

    // A row of account 2, written by a "route" (write handler: `&mut App`).
    let seed = {
        let mut a = app.write().unwrap();
        let key = TenantKey::for_job(&JobAccount::from_wire(2).ok().unwrap());
        let t = a.shared.tenancy.clone();
        let r: Result<i64, DbError> = scoped_transaction(&mut a.db, &t, &key, move |tx| {
            let mut row = tx.new_row(REMINDER)?;
            row.put(R_TEXT, Value::Text(String::from("account two")));
            tx.insert(&row.validate().map_err(DbError::Invalid)?)
        });
        r.unwrap_or(0)
    };
    // Enqueue (as a route would, in its transaction): a reminder for account 1, one for account 1
    // that also tries to delete account 2's row, and one with a malformed account.
    {
        let mut a = app.write().unwrap();
        let j = jobs.clone();
        let one = JobAccount::from_wire(1).ok().unwrap().to_wire() as u64;
        let r = a.db.transaction(move |tx| {
            j.enqueue(tx, &remind_decl(), &(one, 0)).map_err(db_error)?;
            j.enqueue(tx, &remind_decl(), &(one, seed as u64)).map_err(db_error)?;
            j.enqueue(tx, &remind_decl(), &(0, 0)).map_err(db_error)?;
            Ok(())
        });
        c.check(r.is_ok(), "enqueue three jobs");
    }

    // The workers share the router's `Arc<Shared>` (GAP-28): the same values, not a copy.
    let workers = registry.start_workers(worker_db, jobs.clone(), app.read().unwrap().shared.clone(), WorkerConfig::new(2, 2).ok().unwrap());
    let mut waited = 0;
    while shared.ran.load(Ordering::SeqCst) < 3 && waited < 5000 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        waited += 5;
    }
    workers.shutdown();
    c.check(Arc::ptr_eq(&shared, &app.read().unwrap().shared), "the router's state and the workers' state are one Arc");

    let a = app.read().unwrap();
    let mut accounts = accounts_of(&a.db);
    accounts.sort();
    c.check(accounts == vec![1, 1, 2], "each scoped job put its tenant's account on its row, once; account 2's row is untouched");
    c.check(shared.refused.load(Ordering::SeqCst) == 0, "the delete of another tenant's row found nothing (no error, no delete)");
    let all = jobs.all(&a.db).unwrap_or_default();
    c.check(all.len() == 3 && all.iter().filter(|j| j.state == 2).count() == 2, "two reminders done");
    c.check(all.iter().any(|j| j.state == 3 && j.last_code == "failed"), "the malformed account failed permanently");
    // A read path with the same key sees only its tenant.
    let key = TenantKey::for_job(&JobAccount::from_wire(1).ok().unwrap());
    let seen = scoped_read(&a.db.reader(), &tenancy, &key, |tx| {
        tx.count(REMINDER, Filter::Cmp { col: Col::Field(R_TEXT), op: CmpOp::Ne, value: Value::Text(String::new()) })
    });
    c.check(matches!(seen, Ok(2)), "scoped_read for account 1 sees its two rows only");
    println!("jobs_scoped_check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
