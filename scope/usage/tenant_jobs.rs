// Tenant scoping on three paths, in one program: a direct write, a `Ref`, and a writing job.
// Built and run by scope/check-with-rattle.sh (which checks its output); USAGE.md shows it.
//
// What is declared once: the schema, and `Tenancy::strict` saying which entities are owned by
// an account, which are global reference data and which are system tables. Nothing below
// filters by account or compares accounts by hand.
//
// - Direct write: `scoped_transaction` with a `TenantKey` from authz evidence.
// - Ref: an invoice's `client` (owned) must be a client of the same tenant; its `rate`
//   (global) may be any rate.
// - Job: the request enqueues the job and writes its tenant rows in ONE transaction
//   (`ScopedTx::within` on the transaction the enqueue needs); the job carries its tenant as a
//   `JobAccount`, builds `TenantKey::for_job`, and writes its tenant rows and its own record in
//   ONE lease-checked transaction, again through `ScopedTx::within`.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Hmac, Policy, Rule, Subject, Tenant};
use cascabel_jobs::State;
use cascabel_jobs_worker::{
    db_error, entities, state_of, Backoff, Claim, FailReason, JobAuthority, JobDecl, JobError, ManualClock, NoLog, Settled, Unique,
    WriteJobCx, WriteRegistry, JOB, JOB_TICK, JOB_UNIQUE,
};
use cascabel_scope::{scoped_transaction, JobAccount, ScopedTx, Tenancy, TenantKey};
use db_query::{describe, Connection, DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, OnDelete, Row, Schema, ValidRow, Value};
use db_sqlite::MemBackend;

const CLIENT: usize = 0; // owned: name, account
const RATE: usize = 1; // global: name
const INVOICE: usize = 2; // owned: account, client (Ref client), rate (Ref rate, nullable), cents
const JOB_LOG: usize = 3; // system: job (the job's own record)
const NAME: usize = 0;
const I_ACCOUNT: usize = 0;
const I_CLIENT: usize = 1;
const I_RATE: usize = 2;
const I_CENTS: usize = 3;

fn field(name: &str, ty: FieldType, nullable: bool) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default: None }
}

fn schema() -> Schema {
    let id = FieldType::Int { min: 1, max: 1_000_000_000 };
    let text = FieldType::Text { min_len: 1, max_len: 100 };
    let rf = |to: &str| FieldType::Ref { entity: to.to_string(), on_delete: OnDelete::Restrict };
    let entity = |name: &str, fields: Vec<FieldDef>| EntityDef { name: name.to_string(), fields, uniques: Vec::new(), checks: Vec::new() };
    let mut all = vec![
        entity("client", vec![field("name", text.clone(), false), field("account", id.clone(), false)]),
        entity("rate", vec![field("name", text, false)]),
        entity(
            "invoice",
            vec![
                field("account", id.clone(), false),
                field("client", rf("client"), false),
                field("rate", rf("rate"), true),
                field("cents", id.clone(), false),
            ],
        ),
        entity("job_log", vec![field("job", id, false)]),
    ];
    all.extend(entities());
    match Schema::new(all) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    }
}

/// The one tenancy declaration. `strict` refuses to start if any entity is left unclassified.
fn tenancy(schema: &Schema) -> Arc<Tenancy> {
    let declared = Tenancy::strict(schema)
        .owned("client", "account")
        .global("rate")
        .owned("invoice", "account")
        .system("job_log")
        .system(JOB)
        .system(JOB_UNIQUE)
        .system(JOB_TICK)
        .finish();
    match declared {
        Ok(t) => Arc::new(t),
        Err(e) => panic!("tenancy: {}", e),
    }
}

/// A `Tenant` the way the router gets one: a verified session, then `authorize`.
fn tenant(principal: u64, account: u64) -> Tenant {
    let key = Hmac::new(&[42u8; 32]);
    let cookie = issue_session(&key, &[7u8; 16], principal, account, 0, 2_000_000_000);
    let who: Subject = match open_session(&key, &cookie, 1_000_000_000) {
        Some(opened) => opened.subject(),
        None => panic!("session"),
    };
    let policy = Policy::new(vec![Rule { resource: 0, action: 0, role: 0, owner_only: false }]);
    match authorize(&policy, who, own_collection(&who, 0, 0)) {
        Some(allowed) => allowed.tenant(),
        None => panic!("authorize"),
    }
}

/// The state the router and the workers share: the tenancy and counters, no database handle.
struct App {
    tenancy: Arc<Tenancy>,
    billed: AtomicU64,
    refused: AtomicU64,
}

/// The job's payload: (the tenant as `JobAccount::to_wire`, the client to bill).
fn bill_decl() -> JobDecl<(u64, u64)> {
    let backoff = match Backoff::fixed(1000) {
        Ok(b) => b,
        Err(_) => panic!("backoff"),
    };
    match JobDecl::new("bill_client", 1, backoff, 30000, Unique::No) {
        Ok(d) => d,
        Err(_) => panic!("job declaration"),
    }
}

fn bill_authority(p: &(u64, u64)) -> JobAuthority {
    JobAuthority::ScheduledService { account: p.0, service_principal: 1 }
}

fn invoice<'t, 'a, C: Connection>(view: &ScopedTx<'t, 'a, C>, client: i64, rate: Option<i64>, cents: i64) -> Result<ValidRow, DbError> {
    let mut row = view.new_row(INVOICE)?; // the tenant's account is already put
    row.put(I_CLIENT, Value::Int(client));
    row.put(I_RATE, match rate {
        Some(r) => Value::Int(r),
        None => Value::Null,
    });
    row.put(I_CENTS, Value::Int(cents));
    row.validate().map_err(DbError::Invalid)
}

/// The writing job: tenant from the payload, rows and its own record in one transaction.
fn bill(app: &App, p: (u64, u64), cx: &mut WriteJobCx<MemBackend>, claim: Claim) -> Settled {
    let job = match JobAccount::from_wire(p.0 as i64) {
        Ok(j) => j,
        Err(_) => return claim.fail(FailReason::BadPayload),
    };
    let key = TenantKey::for_job(&job);
    let tenancy = Arc::clone(&app.tenancy);
    let (client, job_id) = (p.1 as i64, cx.job_id());
    // `transaction` checks this job's lease inside the same transaction.
    let done = cx.transaction(move |tx| {
        let def = Arc::clone(tx.schema().entity(JOB_LOG).expect("job_log"));
        let mut log = Changeset::for_insert(&def);
        log.put(0, Value::Int(job_id));
        tx.insert(&log.validate().map_err(DbError::Invalid)?)?; // the job's own, unscoped row
        let mut view = ScopedTx::within(tx, &tenancy, &key);
        let row = invoice(&view, client, None, 2500)?;
        view.insert(&row) // a Ref to another tenant's client: NotFound, everything rolls back
    });
    match done {
        Ok(_) => {
            app.billed.fetch_add(1, Ordering::SeqCst);
            claim.complete()
        }
        Err(JobError::StoreBusy) | Err(JobError::LeaseLost) => claim.retry(),
        Err(_) => {
            app.refused.fetch_add(1, Ordering::SeqCst);
            claim.fail(FailReason::Permanent)
        }
    }
}

fn verdict<T>(r: &Result<T, DbError>) -> String {
    match r {
        Ok(_) => String::from("written"),
        Err(DbError::NotFound) => String::from("refused (NotFound)"),
        Err(e) => format!("refused ({})", describe(e)),
    }
}

fn count(db: &Db<MemBackend>, entity: usize) -> u64 {
    match db.reader().read(move |tx| tx.count(entity, Filter::All)) {
        Ok(n) => n,
        Err(e) => panic!("count: {}", describe(&e)),
    }
}

fn main() {
    let schema = schema();
    let app = App { tenancy: tenancy(&schema), billed: AtomicU64::new(0), refused: AtomicU64::new(0) };
    let decl = bill_decl();
    let registry = WriteRegistry::<App, MemBackend>::new().register_write(&decl, bill_authority, bill);
    let jobs = match registry.open(&schema, Arc::new(ManualClock::at(1_000_000)), Arc::new(NoLog)) {
        Ok(j) => j,
        Err(_) => panic!("jobs"),
    };
    let mut db = match Db::open(MemBackend::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        panic!("migrate: {}", describe(&e));
    }
    print!("{}", app.tenancy.describe(db.schema()));

    // Start-up: global reference data, outside any tenant.
    let rate: Result<i64, DbError> = db.transaction(move |tx| {
        let def = Arc::clone(tx.schema().entity(RATE).expect("rate"));
        let mut r = Changeset::for_insert(&def);
        r.put(NAME, Value::Text("standard".to_string()));
        tx.insert(&r.validate().map_err(DbError::Invalid)?)
    });
    let rate = match rate {
        Ok(id) => id,
        Err(e) => panic!("rate: {}", describe(&e)),
    };

    // 1. Direct writes: each tenant creates a client; ana then tries to rename bo's.
    let ana = TenantKey::of(&tenant(1, 10));
    let bo = TenantKey::of(&tenant(2, 20));
    let new_client = |db: &mut Db<MemBackend>, key: &TenantKey, name: &'static str| -> i64 {
        let made: Result<i64, DbError> = scoped_transaction(db, &app.tenancy, key, move |tx| {
            let mut c = tx.new_row(CLIENT)?;
            c.put(NAME, Value::Text(name.to_string()));
            tx.insert(&c.validate().map_err(DbError::Invalid)?)
        });
        match made {
            Ok(id) => id,
            Err(e) => panic!("client: {}", describe(&e)),
        }
    };
    let ana_client = new_client(&mut db, &ana, "acme");
    let bo_client = new_client(&mut db, &bo, "globex");
    let bo_row: Result<Option<Row>, DbError> = scoped_transaction(&mut db, &app.tenancy, &bo, move |tx| tx.get(CLIENT, bo_client));
    let bo_row = match bo_row {
        Ok(Some(r)) => r,
        _ => panic!("bo's client"),
    };
    let rename: Result<(), DbError> = scoped_transaction(&mut db, &app.tenancy, &ana, move |tx| {
        let mut cs = Changeset::for_update(&bo_row);
        cs.put(NAME, Value::Text("mine now".to_string()));
        cs.put(1, Value::Int(10));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    println!("direct: ana renames bo's client: {}", verdict(&rename));

    // 2. Refs: ana's invoice for her own client at the global rate, then for bo's client.
    let own: Result<i64, DbError> = scoped_transaction(&mut db, &app.tenancy, &ana, move |tx| {
        let row = invoice(tx, ana_client, Some(rate), 1000)?;
        tx.insert(&row)
    });
    println!("ref: ana invoices her client at the global rate: {}", verdict(&own));
    let cross: Result<i64, DbError> = scoped_transaction(&mut db, &app.tenancy, &ana, move |tx| {
        let row = invoice(tx, bo_client, Some(rate), 1000)?;
        tx.insert(&row)
    });
    println!("ref: ana invoices bo's client: {}", verdict(&cross));

    // 3. Jobs: the request enqueues two jobs and writes a tenant row in ONE transaction.
    let wire = JobAccount::of(&tenant(1, 10)).to_wire() as u64;
    let (j, d, t) = (jobs.clone(), decl.clone(), Arc::clone(&app.tenancy));
    let enqueued: Result<i64, DbError> = db.transaction_with(move |tx| {
        j.enqueue(tx, &d, &(wire, ana_client as u64)).map_err(db_error)?;
        j.enqueue(tx, &d, &(wire, bo_client as u64)).map_err(db_error)?; // a planted cross-tenant id
        let mut view = ScopedTx::within(tx, &t, &ana);
        let row = invoice(&view, ana_client, None, 500)?;
        view.insert(&row)
    });
    println!("job: request enqueues two jobs with its own invoice: {}", verdict(&enqueued));
    while let Ok(Some(ran)) = registry.work_one(&mut db, &jobs, &app) {
        let state = match ran.stored.map(state_of) {
            Ok(State::Done) => "done",
            Ok(State::Dead) => "dead (failed, nothing of it written)",
            Ok(_) => "not settled",
            Err(_) => "error",
        };
        println!("job {}: {}", ran.id, state);
    }
    println!(
        "job: billed {}, refused {}; job_log rows {}; invoices {}",
        app.billed.load(Ordering::SeqCst),
        app.refused.load(Ordering::SeqCst),
        count(&db, JOB_LOG),
        count(&db, INVOICE)
    );
    let bo_sees: Result<u64, DbError> = scoped_transaction(&mut db, &app.tenancy, &bo, move |tx| tx.count(INVOICE, Filter::All));
    println!("bo sees {} invoice(s)", match bo_sees {
        Ok(n) => n,
        Err(_) => 99,
    });
    db.shutdown();
}
