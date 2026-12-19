//! OPTIONAL integration check (not part of rustc-check.sh): db_runtime over db_sqlite's
//! in-memory reference backend with the worked example of DESIGN.md section 3. Run through
//! scripts/integration-mem.sh, which skips cleanly when db_sqlite does not build yet.
//! Prints `integration: all passed (N checks)` and exits 0, or the failures and exits 1.

use db_query::store::count;
use db_query::{describe, Col, DbError, Filter, MigratePolicy, StoreRule};
use db_runtime::{Db, PoolConfig, RetryPolicy};
use db_schema::example::{self, Note, NOTE, NOTE_CREATED_DAY, NOTE_PINNED, NOTE_TITLE, TAG, TAG_NAME};
use db_schema::{Changeset, CmpOp, IssueCode, Schema, ValidRow, Value};
use db_sqlite::{MemBackend, MemConn};

use std::thread;

struct Checks {
    total: usize,
    failures: Vec<String>,
}

impl Checks {
    fn check(&mut self, name: &str, ok: bool, detail: String) {
        self.total += 1;
        if !ok {
            self.failures.push(format!("{name}: {detail}"));
        }
    }
}

fn text<R: std::fmt::Debug>(r: &Result<R, DbError>) -> String {
    match r {
        Ok(v) => format!("Ok({v:?})"),
        Err(e) => describe(e),
    }
}

fn at_most_three_pinned(conn: &mut MemConn, schema: &Schema) -> Result<bool, DbError> {
    let pinned = Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: Value::Int(1) };
    Ok(count(conn, schema, NOTE, pinned)? <= 3)
}

fn tag(schema: &Schema, name: &str) -> Option<ValidRow> {
    let mut cs = Changeset::for_insert(schema.entity(TAG)?);
    cs.put(TAG_NAME, Value::Text(name.to_string()));
    cs.validate().ok()
}

fn note(schema: &Schema, title: &str, pinned: bool) -> Option<ValidRow> {
    let mut cs = Changeset::for_insert(schema.entity(NOTE)?);
    cs.put(NOTE_TITLE, Value::Text(title.to_string()));
    cs.put(NOTE_CREATED_DAY, Value::Int(100));
    cs.put(NOTE_PINNED, Value::Int(if pinned { 1 } else { 0 }));
    cs.validate().ok()
}

fn insert(db: &mut Db<MemBackend>, row: Option<ValidRow>) -> Result<i64, DbError> {
    match row {
        Some(row) => db.transaction(move |tx| tx.insert(&row)),
        None => Err(DbError::Misuse("row did not validate".to_string())),
    }
}

fn config() -> PoolConfig {
    PoolConfig {
        readers: 3,
        queue_bound: 16,
        stack_bytes: 1024 * 1024,
        retry: RetryPolicy { max_attempts: 200, base_delay_ms: 1, max_delay_ms: 4 },
    }
}

fn rules() -> Vec<StoreRule<MemConn>> {
    vec![StoreRule { name: "at_most_three_pinned".to_string(), holds: at_most_three_pinned }]
}

fn main() {
    let mut c = Checks { total: 0, failures: Vec::new() };
    let backend = MemBackend::new();
    let mut db = match Db::open(backend.clone(), example::schema(), rules(), config()) {
        Ok(db) => db,
        Err(e) => {
            println!("integration: open failed: {}", describe(&e));
            std::process::exit(1);
        }
    };
    let steps = db.migrate(MigratePolicy::Safe);
    c.check("migrate creates the example", matches!(&steps, Ok(s) if !s.is_empty()), text(&steps.as_ref().map(|s| s.len()).map_err(|e| e.clone())));
    let again = db.migrate(MigratePolicy::Safe);
    c.check("second migrate is empty", matches!(&again, Ok(s) if s.is_empty()), text(&again.as_ref().map(|s| s.len()).map_err(|e| e.clone())));

    let row = tag(db.schema(), "rust");
    let first = insert(&mut db, row);
    c.check("insert tag", matches!(first, Ok(1)), text(&first));
    let row = tag(db.schema(), "rust");
    let dup = insert(&mut db, row);
    let not_unique = matches!(&dup, Err(DbError::Invalid(issues)) if issues.iter().any(|i| i.code == IssueCode::NotUnique));
    c.check("duplicate tag is Invalid(NotUnique)", not_unique, text(&dup));

    for i in 0..3 {
        let row = note(db.schema(), &format!("pinned {i}"), true);
        let r = insert(&mut db, row);
        c.check("three pinned notes", r.is_ok(), text(&r));
    }
    let row = note(db.schema(), "pinned 3", true);
    let fourth = insert(&mut db, row);
    c.check("fourth pinned note breaks the store rule", matches!(&fourth, Err(DbError::Rule(n)) if n == "at_most_three_pinned"), text(&fourth));
    let row = note(db.schema(), "plain", false);
    let unpinned = insert(&mut db, row);
    c.check("unpinned note passes", unpinned.is_ok(), text(&unpinned));
    let got = db.read(|tx| Ok(tx.get(NOTE, 1)?.and_then(Note::from_row).map(|n| (n.title().to_string(), n.pinned(), n.priority()))));
    c.check("typed read through Note", matches!(&got, Ok(Some((t, true, 3))) if t == "pinned 0"), text(&got));

    // Two pools over one backend: two writer threads contend for MemBackend's single writer,
    // so begin(Write) returns Busy and the runtime retries.
    let mut db2 = match Db::open(backend.clone(), example::schema(), rules(), config()) {
        Ok(db) => db,
        Err(e) => {
            println!("integration: open 2 failed: {}", describe(&e));
            std::process::exit(1);
        }
    };
    // Each thread gets its own write handles on both pools (`split` needs `&mut`).
    let mut workers = Vec::new();
    for t in 0..8 {
        let mut pools = [db.split(), db2.split()];
        workers.push(thread::spawn(move || {
            let mut failed = 0;
            for i in 0..40 {
                let db = &mut pools[(t + i) % 2];
                let row = tag(db.schema(), &format!("c{t}_{i}"));
                if insert(db, row).is_err() {
                    failed += 1;
                }
                if i % 4 == 0 && db.read(|tx| tx.count(TAG, Filter::All)).is_err() {
                    failed += 1;
                }
            }
            failed
        }));
    }
    let failed: usize = workers.into_iter().map(|w| w.join().unwrap_or(1000)).sum();
    c.check("concurrent writers through two pools", failed == 0, failed.to_string());
    let tags = db2.read(|tx| tx.count(TAG, Filter::All));
    c.check("final tag count", matches!(tags, Ok(321)), text(&tags));
    let retries = db.stats().retries + db2.stats().retries;
    println!("integration: {retries} Busy retries across the two pools (informational)");
    db.shutdown();
    db2.shutdown();
    let late = tag(db.schema(), "late");
    let after = insert(&mut db, late);
    c.check("closed after shutdown", matches!(after, Err(DbError::Closed)), text(&after));

    if c.failures.is_empty() {
        println!("integration: all passed ({} checks)", c.total);
        return;
    }
    for f in &c.failures {
        println!("FAILED {f}");
    }
    println!("integration: {} of {} failed", c.failures.len(), c.total);
    std::process::exit(1);
}
