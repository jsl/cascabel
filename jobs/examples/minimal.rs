//! The minimal app of jobs/USAGE.md, compiled and run by jobs/check-with-rattle.sh
//! (`jobs_example`; `--describe` prints the review tables, `--json` the same as JSON).
use cascabel_jobs_worker::{
    db_error, describe_json, describe_markdown, entities, Backoff, Claim, Cron, Field, JobDecl, JobError, NoLog,
    Registry, Schedule, ScheduleEntry, Settled, SystemClock, Unique, WorkerConfig, Workers,
};
use db_query::{DbError, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

struct App { sent: AtomicU64 }

// 1. Declare each job kind: name, payload type, attempts, backoff, timeout, uniqueness.
fn send_invoice() -> Result<JobDecl<u64>, JobError> {
    JobDecl::new("send_invoice", 5, Backoff::exponential(30_000, 3_600_000)?, 60_000, Unique::ByPayload)
}

// 2. A handler ends its claim in exactly one of complete, retry, retry_after or fail.
fn send(app: &App, _invoice: u64, claim: Claim) -> Settled {
    app.sent.fetch_add(1, Ordering::SeqCst);
    claim.complete()
}

fn run() -> Result<(), JobError> {
    let nightly = Schedule::cron(Cron::new(Field::at(0), Field::at(2), Field::any(), Field::any(), Field::any())?);
    let registry = Registry::new()
        .handle(&send_invoice()?, send)
        .schedule(ScheduleEntry::new("resend_unpaid", &send_invoice()?, &0u64, nightly)?);
    if std::env::args().any(|a| a == "--describe") {
        print!("{}", describe_markdown(&registry));
        return Ok(());
    }
    if std::env::args().any(|a| a == "--json") {
        println!("{}", String::from_utf8(describe_json(&registry)).unwrap_or_default());
        return Ok(());
    }
    // 3. The job tables join the app's own entities, so a job commits with its business row.
    let invoice = EntityDef { name: String::from("invoice"), uniques: Vec::new(), checks: Vec::new(),
        fields: vec![FieldDef { name: String::from("total"), ty: FieldType::Int { min: 0, max: 1_000_000 }, nullable: false, default: None }] };
    let mut all = vec![invoice];
    all.extend(entities());
    let schema = Schema::new(all).map_err(|_| JobError::TablesMissing)?;
    let mut db = Db::open(MemBackend::new(), schema, Vec::new(), default_config()).map_err(|_| JobError::StoreFailed)?;
    db.migrate(MigratePolicy::Safe).map_err(|_| JobError::StoreFailed)?;
    let jobs = registry.open(db.schema(), Arc::new(SystemClock), Arc::new(NoLog)).map_err(|e| e[0])?;
    // 4. Enqueue inside the transaction that writes the row: both commit or neither does.
    let (j, decl) = (jobs.clone(), send_invoice()?);
    db.transaction(move |tx| {
        let def = tx.schema().entity(0).cloned().ok_or(DbError::NotFound)?;
        let mut row = Changeset::for_insert(&def);
        row.put(0, Value::Int(120));
        let id = tx.insert(&row.validate().map_err(DbError::Invalid)?)?;
        j.enqueue(tx, &decl, &(id as u64)).map_err(db_error)
    }).map_err(|_| JobError::StoreFailed)?;
    // 5. Run workers; shutdown lets running handlers finish and stores their decisions.
    let app = Arc::new(App { sent: AtomicU64::new(0) });
    let workers = Workers::start(db.split(), jobs, registry, app.clone(), WorkerConfig::new(2, 10)?);
    while app.sent.load(Ordering::SeqCst) < 1 { std::thread::sleep(std::time::Duration::from_millis(5)); }
    workers.shutdown();
    println!("jobs example: sent {} invoice", app.sent.load(Ordering::SeqCst));
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        println!("error: {}", e.code()); // every error has a stable code
        std::process::exit(1);
    }
}
