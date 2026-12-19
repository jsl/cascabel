//! End-to-end example of cascabel-db (Rust dialect): the notes-with-tags schema of DESIGN.md
//! section 3, driven through db_runtime's pool over any `Backend`.
//!
//! For each backend it: opens two pools on the same database (so two writer threads really
//! contend for the one write lock and `Busy` retries happen), migrates, seeds, then runs
//! WRITERS writer threads and READERS reader threads at once, and finally checks the
//! invariants:
//! - counts: every committed note has exactly one note_tag link, inserted in the same
//!   transaction, and readers never see a note without its link (no torn transactions);
//! - no lost updates: a shared counter, incremented read-modify-write by every writer, ends
//!   at exactly the number of increments;
//! - uniqueness: concurrent inserts of the same tag name succeed exactly once per name and
//!   the others come back as `Invalid([NotUnique])`, never as a duplicate row;
//! - the store rule `at_most_three_pinned` holds in every snapshot and ends at exactly 3;
//! - every row read back decodes through the typed `Note` accessor and satisfies the
//!   entity check `due_after_created`;
//! - ON DELETE CASCADE and RESTRICT behave as declared.
//!
//! Usage: notes [mem|sqlite|both] [SQLITE_DIR]   (default both; SQLITE_DIR defaults to
//! $CASCABEL_DB_SCRATCH or build/scratch/db/examples). Prints one result line per
//! backend and exits 1 on any failure.

use db_query::store::count;
use db_query::{describe, Backend, Col, Connection, DbError, Dir, Filter, MigratePolicy, Select, StoreRule};
use db_runtime::{Db, PoolConfig, RetryPolicy};
use db_schema::example::{
    self, Note, NOTE, NOTE_CREATED_DAY, NOTE_DUE_DAY, NOTE_PINNED, NOTE_PRIORITY, NOTE_TAG, NOTE_TAG_NOTE,
    NOTE_TAG_TAG, NOTE_TITLE, TAG, TAG_NAME,
};
use db_schema::{Changeset, CmpOp, IssueCode, Schema, ValidRow, Value};
use db_sqlite::{sqlite_version, MemBackend, SqliteBackend};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

const WRITERS: usize = 8;
const PER_WRITER: usize = 60;
const READERS: usize = 4;
const BASE_TAGS: usize = 8;
const SHARED_NAMES: usize = 6;
const PIN_LIMIT: u64 = 3;

// ---------------------------------------------------------------- the application's code

/// The store-level rule of DESIGN.md section 3, generic over the connection type.
fn at_most_three_pinned<C: Connection>(conn: &mut C, schema: &Schema) -> Result<bool, DbError> {
    let pinned = Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: Value::Int(1) };
    Ok(count(conn, schema, NOTE, pinned)? <= PIN_LIMIT)
}

fn rules<C: Connection>() -> Vec<StoreRule<C>> {
    vec![StoreRule { name: "at_most_three_pinned".to_string(), holds: at_most_three_pinned::<C> }]
}

fn invalid(issues: Vec<db_schema::Issue>) -> DbError {
    DbError::Invalid(issues)
}

fn new_tag(schema: &Schema, name: &str) -> Result<ValidRow, DbError> {
    let def = schema.entity(TAG).ok_or_else(|| DbError::Misuse("no tag entity".to_string()))?;
    let mut cs = Changeset::for_insert(def);
    cs.put(TAG_NAME, Value::Text(name.to_string()));
    cs.validate().map_err(invalid)
}

/// A note due ten days after it was created, or never (`due_day` null) when `dated` is false.
fn new_note(schema: &Schema, title: &str, created_day: i64, priority: i64, dated: bool) -> Result<ValidRow, DbError> {
    let def = schema.entity(NOTE).ok_or_else(|| DbError::Misuse("no note entity".to_string()))?;
    let mut cs = Changeset::for_insert(def);
    cs.put(NOTE_TITLE, Value::Text(title.to_string()));
    cs.put(NOTE_CREATED_DAY, Value::Int(created_day));
    if dated {
        cs.put(NOTE_DUE_DAY, Value::Int(created_day + 10));
    }
    cs.put(NOTE_PRIORITY, Value::Int(priority));
    cs.validate().map_err(invalid)
}

fn new_link(schema: &Schema, note: i64, tag: i64) -> Result<ValidRow, DbError> {
    let def = schema.entity(NOTE_TAG).ok_or_else(|| DbError::Misuse("no note_tag entity".to_string()))?;
    let mut cs = Changeset::for_insert(def);
    cs.put(NOTE_TAG_NOTE, Value::Int(note));
    cs.put(NOTE_TAG_TAG, Value::Int(tag));
    cs.validate().map_err(invalid)
}

fn has_issue(r: &Result<i64, DbError>, code: IssueCode) -> bool {
    matches!(r, Err(DbError::Invalid(issues)) if issues.iter().any(|i| i.code == code))
}

// ---------------------------------------------------------------- the harness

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

fn config() -> PoolConfig {
    PoolConfig {
        readers: 3,
        queue_bound: 32,
        stack_bytes: 2 * 1024 * 1024,
        retry: RetryPolicy { max_attempts: 2000, base_delay_ms: 1, max_delay_ms: 8 },
    }
}

/// What the writer threads saw.
#[derive(Default)]
struct Tally {
    notes: u64,
    increments: u64,
    shared_ok: u64,
    shared_dup: u64,
    pin_ok: u64,
    pin_refused: u64,
    errors: Vec<String>,
}

/// What the reader threads saw.
#[derive(Default)]
struct Seen {
    snapshots: u64,
    violations: Vec<String>,
}

fn run<B: Backend>(label: &str, make_backend: &dyn Fn() -> B) -> Checks {
    let mut c = Checks { total: 0, failures: Vec::new() };
    let open = |which: &str| match Db::open(make_backend(), example::schema(), rules::<B::Conn>(), config()) {
        Ok(db) => Some(db),
        Err(e) => {
            println!("{label}: open {which} failed: {}", describe(&e));
            None
        }
    };
    let (Some(mut db_a), Some(mut db_b)) = (open("pool a"), open("pool b")) else {
        c.check("open two pools", false, "see above".to_string());
        return c;
    };

    // Migrate: the first pool creates everything; the second finds it already in place.
    let steps = db_a.migrate(MigratePolicy::Safe);
    c.check("migrate creates the schema", matches!(&steps, Ok(s) if !s.is_empty()), text(&steps.as_ref().map(|s| s.len()).map_err(|e| e.clone())));
    let again = db_b.migrate(MigratePolicy::Safe);
    c.check("migrate from the second pool is a no-op", matches!(&again, Ok(s) if s.is_empty()), text(&again.as_ref().map(|s| s.len()).map_err(|e| e.clone())));

    // Seed: base tags and the shared counter note, in one transaction.
    let seeded = db_a.transaction(|tx| {
        let mut tags = Vec::new();
        for i in 0..BASE_TAGS {
            tags.push(tx.insert(&new_tag(tx.schema(), &format!("t{i}"))?)?);
        }
        let counter = tx.insert(&new_note(tx.schema(), "counter", 0, 3, false)?)?;
        Ok((tags, counter))
    });
    let (tag_ids, counter_id) = match seeded {
        Ok(v) => v,
        Err(e) => {
            c.check("seed", false, describe(&e));
            return c;
        }
    };
    let tag_ids = Arc::new(tag_ids);

    // Readers: every snapshot must satisfy the invariants, and the counter never goes back.
    // Readers need only read handles (`DbReader` is `Clone` and has no write method).
    let pools = Arc::new([db_a.reader(), db_b.reader()]);
    let done = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Seen::default()));
    let readers: Vec<_> = (0..READERS)
        .map(|r| {
            let (pools, done, seen) = (pools.clone(), done.clone(), seen.clone());
            thread::spawn(move || {
                let mut last_counter = 0i64;
                let mut snapshots = 0u64;
                let mut violations = Vec::new();
                while !done.load(Ordering::Acquire) {
                    let db = &pools[(r + snapshots as usize) % 2];
                    let snap = db.read(move |tx| {
                        let notes = tx.count(NOTE, Filter::All)?;
                        let links = tx.count(NOTE_TAG, Filter::All)?;
                        let pinned = tx.count(NOTE, Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: Value::Int(1) })?;
                        let counter = tx.get(NOTE, counter_id)?.and_then(Note::from_row).map(|n| n.created_day());
                        Ok((notes, links, pinned, counter))
                    });
                    snapshots += 1;
                    match snap {
                        Ok((notes, links, pinned, Some(counter))) => {
                            if notes != links + 1 {
                                violations.push(format!("torn snapshot: {notes} notes, {links} links"));
                            }
                            if pinned > PIN_LIMIT {
                                violations.push(format!("{pinned} pinned notes in a snapshot"));
                            }
                            if counter < last_counter {
                                violations.push(format!("counter went back from {last_counter} to {counter}"));
                            }
                            last_counter = counter;
                        }
                        Ok((_, _, _, None)) => violations.push("counter note missing or not a Note".to_string()),
                        Err(e) => violations.push(format!("read failed: {}", describe(&e))),
                    }
                }
                let mut s = seen.lock().unwrap();
                s.snapshots += snapshots;
                s.violations.extend(violations.into_iter().take(5));
            })
        })
        .collect();

    // Writers: each iteration is a few independent transactions through alternating pools.
    let tally = Arc::new(Mutex::new(Tally::default()));
    // Each writer thread gets its own write handles on both pools (`split` needs `&mut`).
    let mut writers = Vec::new();
    for t in 0..WRITERS {
            let (mut pools, tag_ids, tally) = ([db_a.split(), db_b.split()], tag_ids.clone(), tally.clone());
            writers.push(thread::spawn(move || {
                let mut mine = Tally::default();
                for i in 0..PER_WRITER {
                    let db = &mut pools[(t + i) % 2];
                    // (a) a note and its tag link, atomically.
                    let tag = tag_ids[(t + i) % BASE_TAGS];
                    let title = format!("w{t}-{i}");
                    let created = db.transaction(move |tx| {
                        let id = tx.insert(&new_note(tx.schema(), &title, i as i64, 1 + (i as i64 % 5), true)?)?;
                        tx.insert(&new_link(tx.schema(), id, tag)?)?;
                        Ok(id)
                    });
                    match &created {
                        Ok(_) => mine.notes += 1,
                        Err(e) => mine.errors.push(format!("insert note: {}", describe(e))),
                    }
                    // (b) read-modify-write of the shared counter.
                    let bumped = db.transaction(move |tx| {
                        let row = tx.get(NOTE, counter_id)?.ok_or(DbError::NotFound)?;
                        let next = Note::from_row(row.clone()).map(|n| n.created_day() + 1).unwrap_or(-1);
                        let mut cs = Changeset::for_update(&row);
                        cs.put(NOTE_CREATED_DAY, Value::Int(next));
                        tx.update(&cs.validate().map_err(invalid)?)
                    });
                    match &bumped {
                        Ok(()) => mine.increments += 1,
                        Err(e) => mine.errors.push(format!("increment: {}", describe(e))),
                    }
                    // (c) a race on a shared unique name.
                    if i % 5 == 0 {
                        let name = format!("shared-{}", (i / 5) % SHARED_NAMES);
                        let r = db.transaction(move |tx| tx.insert(&new_tag(tx.schema(), &name)?));
                        if r.is_ok() {
                            mine.shared_ok += 1;
                        } else if has_issue(&r, IssueCode::NotUnique) {
                            mine.shared_dup += 1;
                        } else {
                            mine.errors.push(format!("shared tag: {}", text(&r)));
                        }
                    }
                    // (d) try to pin the new note; the store rule allows three in total.
                    if let (0, Ok(id)) = (i % 7, created) {
                        let r = db.transaction(move |tx| {
                            let row = tx.get(NOTE, id)?.ok_or(DbError::NotFound)?;
                            let mut cs = Changeset::for_update(&row);
                            cs.put(NOTE_PINNED, Value::Int(1));
                            tx.update(&cs.validate().map_err(invalid)?)?;
                            Ok(id)
                        });
                        match &r {
                            Ok(_) => mine.pin_ok += 1,
                            Err(DbError::Rule(n)) if n == "at_most_three_pinned" => mine.pin_refused += 1,
                            Err(e) => mine.errors.push(format!("pin: {}", describe(e))),
                        }
                    }
                }
                let mut all = tally.lock().unwrap();
                all.notes += mine.notes;
                all.increments += mine.increments;
                all.shared_ok += mine.shared_ok;
                all.shared_dup += mine.shared_dup;
                all.pin_ok += mine.pin_ok;
                all.pin_refused += mine.pin_refused;
                all.errors.extend(mine.errors.into_iter().take(5));
            }));
    }
    let mut panicked = 0;
    for w in writers {
        if w.join().is_err() {
            panicked += 1;
        }
    }
    done.store(true, Ordering::Release);
    for r in readers {
        if r.join().is_err() {
            panicked += 1;
        }
    }
    c.check("no thread panicked", panicked == 0, panicked.to_string());

    let tally = tally.lock().unwrap();
    let seen = seen.lock().unwrap();
    let ops = (WRITERS * PER_WRITER) as u64;
    c.check("no unexpected write errors", tally.errors.is_empty(), tally.errors.join("; "));
    c.check("every note transaction committed", tally.notes == ops, format!("{} of {ops}", tally.notes));
    c.check("readers took snapshots", seen.snapshots > 0, seen.snapshots.to_string());
    c.check("every snapshot satisfied the invariants", seen.violations.is_empty(), seen.violations.join("; "));

    // Final state, read through one snapshot.
    let shared_attempts: HashSet<usize> = (0..PER_WRITER).filter(|i| i % 5 == 0).map(|i| (i / 5) % SHARED_NAMES).collect();
    let fin = db_b.read(move |tx| {
        let notes = tx.count(NOTE, Filter::All)?;
        let links = tx.count(NOTE_TAG, Filter::All)?;
        let tags = tx.select(&Select { entity: TAG, filter: Filter::All, order: vec![(Col::Field(TAG_NAME), Dir::Asc)], limit: None, offset: 0 })?;
        let names: Vec<String> = tags.iter().map(|r| r.text(TAG_NAME).to_string()).collect();
        let all = tx.select(&Select { entity: NOTE, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 })?;
        let mut typed = 0u64;
        let mut bad = Vec::new();
        let mut pinned = 0u64;
        let mut counter = -1i64;
        for row in all {
            match Note::from_row(row) {
                Some(n) => {
                    typed += 1;
                    if n.pinned() {
                        pinned += 1;
                    }
                    if n.id() == counter_id {
                        counter = n.created_day();
                    }
                    if let Some(due) = n.due_day() {
                        if due < n.created_day() {
                            bad.push(n.title().to_string());
                        }
                    }
                }
                None => bad.push("row is not a Note".to_string()),
            }
        }
        Ok((notes, links, names, typed, bad, pinned, counter))
    });
    match fin {
        Ok((notes, links, names, typed, bad, pinned, counter)) => {
            c.check("final note count", notes == ops + 1, format!("{notes}, expected {}", ops + 1));
            c.check("final link count", links == ops, format!("{links}, expected {ops}"));
            c.check("no lost updates on the counter", counter == ops as i64, format!("{counter}, expected {ops}"));
            let distinct: HashSet<&String> = names.iter().collect();
            c.check("tag names are unique", distinct.len() == names.len(), format!("{} names, {} distinct", names.len(), distinct.len()));
            let expected_tags = BASE_TAGS + shared_attempts.len();
            c.check("tag count", names.len() == expected_tags, format!("{}, expected {expected_tags}", names.len()));
            c.check("each shared name won exactly once", tally.shared_ok == shared_attempts.len() as u64, format!("{} wins for {} names", tally.shared_ok, shared_attempts.len()));
            let shared_total = (WRITERS * (0..PER_WRITER).filter(|i| i % 5 == 0).count()) as u64;
            c.check("every other shared insert was NotUnique", tally.shared_ok + tally.shared_dup == shared_total, format!("{} + {} of {shared_total}", tally.shared_ok, tally.shared_dup));
            c.check("every note decodes through Note", typed == notes, format!("{typed} of {notes}"));
            c.check("entity check holds on every note", bad.is_empty(), bad.join(", "));
            c.check("exactly three notes pinned", pinned == PIN_LIMIT && tally.pin_ok == PIN_LIMIT, format!("{pinned} pinned, {} pins committed, {} refused", tally.pin_ok, tally.pin_refused));
        }
        Err(e) => c.check("final read", false, describe(&e)),
    }

    // CASCADE: deleting a note removes its links. RESTRICT: a referenced tag cannot go.
    // The victim is an unpinned writer note, so the pin count stays at three for the check after.
    let unpinned_writer_note = Filter::And(vec![
        Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: Value::Int(0) },
        Filter::Cmp { col: Col::Field(NOTE_TITLE), op: CmpOp::Ne, value: Value::Text("counter".to_string()) },
    ]);
    let victim = db_a.read(move |tx| {
        let q = Select { entity: NOTE, filter: unpinned_writer_note.clone(), order: vec![(Col::Id, Dir::Desc)], limit: Some(1), offset: 0 };
        Ok(tx.select(&q)?.first().map(|r| r.id()))
    });
    match victim {
        Ok(Some(id)) => {
            let r = db_a.transaction(move |tx| {
                let before = tx.referencing(NOTE_TAG, NOTE_TAG_NOTE, id)?.len();
                let gone = tx.delete(NOTE, id)?;
                let after = tx.referencing(NOTE_TAG, NOTE_TAG_NOTE, id)?.len();
                Ok((before, gone, after))
            });
            c.check("delete cascades to note_tag", matches!(r, Ok((1, true, 0))), text(&r));
        }
        other => c.check("find an unpinned note", false, text(&other)),
    }
    let t0 = tag_ids[0];
    let restrict = db_b.transaction(move |tx| tx.delete(TAG, t0).map(|b| b as i64));
    c.check("referenced tag is StillReferenced", has_issue(&restrict, IssueCode::StillReferenced), text(&restrict));
    let unpinned = db_b.transaction(|tx| {
        let t = tx.insert(&new_note(tx.schema(), "late", 5, 2, true)?)?;
        let row = tx.get(NOTE, t)?.ok_or(DbError::NotFound)?;
        let mut cs = Changeset::for_update(&row);
        cs.put(NOTE_PINNED, Value::Int(1));
        tx.update(&cs.validate().map_err(invalid)?)?;
        Ok(t)
    });
    c.check("a fourth pin rolls back the whole transaction", matches!(&unpinned, Err(DbError::Rule(_))), text(&unpinned));
    let late = db_b.read(|tx| tx.count(NOTE, Filter::Cmp { col: Col::Field(NOTE_TITLE), op: CmpOp::Eq, value: Value::Text("late".to_string()) }));
    c.check("nothing of the rolled-back transaction remains", matches!(late, Ok(0)), text(&late));

    let (sa, sb) = (db_a.stats(), db_b.stats());
    println!(
        "{label}: {} write transactions, {} reads, {} Busy retries, {} reader snapshots checked (informational)",
        sa.transactions + sb.transactions,
        sa.reads + sb.reads,
        sa.retries + sb.retries,
        seen.snapshots
    );
    drop(tally);
    drop(seen);
    db_a.shutdown();
    db_b.shutdown();
    let after = db_a.transaction(|tx| tx.count(TAG, Filter::All));
    c.check("closed after shutdown", matches!(after, Err(DbError::Closed)), text(&after));
    c
}

fn report(label: &str, c: &Checks) -> bool {
    if c.failures.is_empty() {
        println!("{label}: all passed ({} checks)", c.total);
        return true;
    }
    for f in &c.failures {
        println!("{label}: FAILED {f}");
    }
    println!("{label}: {} of {} failed", c.failures.len(), c.total);
    false
}

fn remove_db(path: &str) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{path}{suffix}"));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let which = args.get(1).map(|s| s.as_str()).unwrap_or("both");
    let dir = args
        .get(2)
        .cloned()
        .or_else(|| std::env::var("CASCABEL_DB_SCRATCH").ok())
        .unwrap_or_else(|| "build/scratch/db/examples".to_string());
    let mut ok = true;
    if which == "mem" || which == "both" {
        let backend = MemBackend::new();
        let c = run("example[mem]", &move || backend.clone());
        ok &= report("example[mem]", &c);
    }
    if which == "sqlite" || which == "both" {
        if std::fs::create_dir_all(&dir).is_err() {
            println!("example[sqlite]: cannot create {dir}");
            std::process::exit(1);
        }
        let path = format!("{dir}/notes-{}.db", std::process::id());
        remove_db(&path);
        println!("example[sqlite]: SQLite {} at {path}", sqlite_version());
        let p = path.clone();
        let c = run("example[sqlite]", &move || SqliteBackend::file(&p));
        remove_db(&path);
        ok &= report("example[sqlite]", &c);
    }
    if !ok {
        std::process::exit(1);
    }
}
