//! A file that cannot grow, on real SQLite: `sqlite.rs` runs this as `jobs_sqlite full DIR`.
//!
//! ../../check-with-rattle.sh starts it under a file size limit of 1 MiB with SIGXFSZ ignored, so a
//! write past the limit fails (EFBIG) and SQLite reports SQLITE_IOERR in the middle of the
//! transaction, which it then rolls back by itself. Work that goes on after that error must not
//! store anything, and must not be reported as committed.

use crate::suite::Checks;
use cascabel_jobs_worker::*;
use db_query::{describe, Connection, DbError, Filter, MigratePolicy, StoreRule};
use db_runtime::{default_config, Db, TxFailure, WriteTx};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, UniqueDef, Value};
use db_sqlite::{SqliteBackend, SqliteConn};
use std::sync::{Arc, Mutex};

const MARK: usize = 0;
const CHUNK: usize = 1;

fn schema() -> Schema {
    schema_with(false)
}

/// With `ghost`, an entity whose table no migration has made.
fn schema_with(ghost: bool) -> Schema {
    let one = |name: &str, field: &str, ty: FieldType, uniques: Vec<UniqueDef>| EntityDef {
        name: String::from(name),
        fields: vec![FieldDef { name: String::from(field), ty, nullable: false, default: None }],
        uniques,
        checks: Vec::new(),
    };
    let mut all = vec![
        one("mark", "n", FieldType::Int { min: 0, max: 1000 }, vec![UniqueDef { name: String::from("n"), fields: vec![0] }]),
        one("chunk", "data", FieldType::Blob { max_len: 100_000 }, Vec::new()),
    ];
    all.extend(entities());
    if ghost {
        all.push(one("ghost", "n", FieldType::Int { min: 0, max: 1000 }, Vec::new()));
    }
    match Schema::new(all) {
        Ok(s) => s,
        Err(_) => Schema::empty(),
    }
}

fn open(dir: &str, case: &str) -> Db<SqliteBackend> {
    open_with(dir, case, Vec::new())
}

fn open_with(dir: &str, case: &str, rules: Vec<StoreRule<SqliteConn>>) -> Db<SqliteBackend> {
    let path = format!("{}/full_{}.sqlite3", dir, case);
    let mut db = match Db::open(SqliteBackend::file(&path), schema(), rules, default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        panic!("migrate: {}", describe(&e));
    }
    db
}

fn insert<C: Connection>(tx: &mut WriteTx<C>, entity: usize, value: Value) -> Result<i64, DbError> {
    let row = {
        let def = tx.schema().entity(entity).ok_or(DbError::NotFound)?;
        let mut cs = Changeset::for_insert(def);
        cs.put(0, value);
        cs.validate().map_err(DbError::Invalid)?
    };
    tx.insert(&row)
}

fn mark<C: Connection>(tx: &mut WriteTx<C>, n: i64) -> Result<i64, DbError> {
    insert(tx, MARK, Value::Int(n))
}

/// Writes until the file cannot grow: the error of the statement that failed.
fn fill<C: Connection>(tx: &mut WriteTx<C>) -> DbError {
    for _ in 0..200 {
        if let Err(e) = insert(tx, CHUNK, Value::Blob(vec![7; 100_000])) {
            return e;
        }
    }
    DbError::Misuse(String::from("20 MB were written: run this under a file size limit"))
}

/// What the work of a case saw, in order.
static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn see<T>(r: &Result<T, DbError>) {
    SEEN.lock().unwrap().push(match r {
        Ok(_) => String::from("ok"),
        Err(e) => describe(e),
    });
}

fn seen() -> Vec<String> {
    std::mem::take(&mut *SEEN.lock().unwrap())
}

const LOST: &str = "io: the transaction had failed and was rolled back";
const DISK: &str = "io: disk I/O error";

/// A row, the error, and then a row and a read as if nothing had happened.
fn goes_on<C: Connection>(tx: &mut WriteTx<C>) -> Result<(), DbError> {
    mark(tx, 1)?;
    see(&Err::<(), DbError>(fill(tx)));
    see(&mark(tx, 2));
    see(&tx.count(MARK, Filter::All));
    Ok(())
}

/// A store rule that always holds, once its query has an answer.
fn few_marks(conn: &mut SqliteConn, schema: &Schema) -> Result<bool, DbError> {
    Ok(db_query::store::count(conn, schema, MARK, Filter::All)? < 100)
}

fn stored(db: &Db<SqliteBackend>) -> u64 {
    db.read(|tx| Ok(tx.count(MARK, Filter::All)? + tx.count(CHUNK, Filter::All)?)).unwrap_or(999)
}

fn report(r: &Result<(), TxFailure<DbError>>) -> String {
    match r {
        Ok(()) => String::from("committed"),
        Err(f) => format!("{} (commit_tried {}, session_lost {})", describe(&f.error), f.commit_tried, f.session_lost),
    }
}

fn pool(c: &mut Checks, dir: &str) {
    let mut db = open(dir, "goes_on");
    let r = report(&db.transaction_reported(|tx| goes_on(tx)));
    let s = seen();
    c.check(s.first().map(|e| e.as_str()) == Some(DISK), &format!("full disk: the statement fails: {:?}", s));
    c.check(s.len() == 3 && s[1] == LOST && s[2] == LOST, &format!("full disk: a later write and a later read are refused: {:?}", s));
    c.check(r == format!("{} (commit_tried true, session_lost false)", LOST), &format!("full disk: commit is refused and reported: {}", r));
    c.check(stored(&db) == 0, &format!("full disk: nothing is stored after the commit was refused ({} rows)", stored(&db)));
    let r = report(&db.transaction_reported(|tx| mark(tx, 3).map(|_| ())));
    c.check(r == "committed" && stored(&db) == 1, &format!("full disk: the next transaction commits: {}", r));
    db.shutdown();

    // A store rule runs before COMMIT, so its query is what is refused, and COMMIT is not tried.
    let mut db = open_with(dir, "rule", vec![StoreRule { name: String::from("few_marks"), holds: few_marks }]);
    let r = report(&db.transaction_reported(|tx| goes_on(tx)));
    let _ = seen();
    c.check(r == format!("{} (commit_tried false, session_lost false)", LOST), &format!("full disk, a store rule: refused and reported: {}", r));
    c.check(stored(&db) == 0, &format!("full disk, a store rule: nothing is stored ({} rows)", stored(&db)));
    db.shutdown();

    let mut db = open(dir, "gives_up");
    let r = report(&db.transaction_reported(|tx| {
        goes_on(tx)?;
        Err(DbError::Rule(String::from("app.gave_up")))
    }));
    let _ = seen();
    c.check(r == "rule failed: app.gave_up (commit_tried false, session_lost false)", &format!("full disk: the work gives up later: {}", r));
    c.check(stored(&db) == 0, &format!("full disk: nothing is stored when commit was not tried ({} rows)", stored(&db)));
    db.shutdown();

    let mut db = open(dir, "at_once");
    let r = report(&db.transaction_reported(|tx| {
        mark(tx, 1)?;
        Err(fill(tx))
    }));
    c.check(r == format!("{} (commit_tried false, session_lost false)", DISK), &format!("full disk: work that returns the error at once: {}", r));
    c.check(stored(&db) == 0, "full disk: work that returns the error at once stores nothing");
    db.shutdown();

    let mut db = open(dir, "duplicate");
    let r = report(&db.transaction_reported(|tx| {
        mark(tx, 1)?;
        see(&mark(tx, 1));
        mark(tx, 2).map(|_| ())
    }));
    let s = seen();
    c.check(s == vec!["invalid: field#0:not-unique(n)"], &format!("a duplicate in a transaction: {:?}", s));
    c.check(r == "committed" && stored(&db) == 2, &format!("a duplicate leaves the transaction open: {}, {} rows", r, stored(&db)));
    db.shutdown();

    // An error that is not about the disk: the table is missing. The rest of the work commits.
    let path = format!("{}/full_duplicate.sqlite3", dir);
    let mut db = match Db::open(SqliteBackend::file(&path), schema_with(true), Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    let r = report(&db.transaction_reported(|tx| {
        mark(tx, 3)?;
        let ghost = tx.schema().len() - 1;
        see(&insert(tx, ghost, Value::Int(1)));
        mark(tx, 4).map(|_| ())
    }));
    let s = seen();
    c.check(s == vec!["io: no such table: ghost"], &format!("a missing table in a transaction: {:?}", s));
    c.check(r == "committed" && stored(&db) == 4, &format!("a missing table leaves the transaction open: {}, {} rows", r, stored(&db)));
    db.shutdown();
}

fn decl(name: &'static str) -> JobDecl<u64> {
    JobDecl::new(name, 3, Backoff::fixed(1000).ok().unwrap(), 30000, Unique::No).ok().unwrap()
}

fn delegated(p: &u64) -> JobAuthority {
    JobAuthority::DelegatedUser { account: 1, principal: *p }
}

/// The worker adds the job's completion to this body's transaction.
fn body<C: Connection>(_p: u64, tx: &mut WriteTx<C>) -> Result<(), DbError> {
    goes_on(tx)
}

fn handler(_app: &(), _p: u64, cx: &mut WriteJobCx<SqliteBackend>, claim: Claim) -> Settled {
    match cx.complete_in(claim, |tx| goes_on(tx)) {
        Ok((settled, ())) => settled,
        Err((claim, e)) => {
            see(&Err::<(), DbError>(db_error(e)));
            claim.retry()
        }
    }
}

fn job(c: &mut Checks, dir: &str, name: &'static str, reg: WriteRegistry<(), SqliteBackend>, last: Option<&str>, after: u8) {
    let mut db = open(dir, name);
    let clock = ManualClock::at(1_700_000_000_000);
    let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
    let j = jobs.clone();
    let queued = db.transaction(move |tx| j.enqueue(tx, &decl(name), &5).map_err(db_error).map(|e| e.id()));
    c.check(queued.is_ok(), &format!("full disk, {}: enqueued", name));
    let _ = reg.work_one(&mut db, &jobs, &());
    let s = seen();
    c.check(s.first().map(|e| e.as_str()) == Some(DISK) && s.get(1).map(|e| e.as_str()) == Some(LOST) && s.get(3).map(|e| e.as_str()) == last,
        &format!("full disk, {}: what the work saw: {:?}", name, s));
    let states: Vec<u8> = jobs.all(&db).unwrap_or_default().iter().map(|j| j.state).collect();
    c.check(states == vec![after], &format!("full disk, {}: the job is not done, its state is {} (is {:?})", name, after, states));
    c.check(stored(&db) == 0, &format!("full disk, {}: no row of the job is stored ({} rows)", name, stored(&db)));
    db.shutdown();
}

pub fn run_all(c: &mut Checks, dir: &str) {
    pool(c, dir);
    // The completion is refused with the rest. The body's own error decides: dead, as for any
    // store error on a session that works.
    job(c, dir, "disk_tx", WriteRegistry::new().register_tx(&decl("disk_tx"), delegated, body), None, 3);
    // The handler gets its claim back and asks for a retry.
    job(c, dir, "disk_complete", WriteRegistry::new().register_write(&decl("disk_complete"), delegated, handler), Some("rule failed: jobs.store_failed"), 0);
}
