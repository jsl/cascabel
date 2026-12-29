//! The worker on real SQLite (`jobs_sqlite`, built by ../../check-with-rattle.sh with the
//! system libsqlite3).
//!
//!   jobs_sqlite suite DIR          the whole suite of suite.rs, one database file per case
//!   jobs_sqlite crash FILE T       enqueue one job at time T and run it with a handler that
//!                                  kills the process while it holds the claim
//!   jobs_sqlite resume FILE T      a restarted process at time T: one step of work; prints
//!                                  what it did, and the job's row
//!   jobs_sqlite full DIR           full_disk.rs; needs a file size limit (see there)

mod full_disk;
mod outbox_suite;
mod suite;
mod writing_suite;

use cascabel_jobs_worker::*;
use db_runtime::Db;
use db_sqlite::SqliteBackend;
use std::sync::Arc;

fn dies(_app: &suite::App, _invoice: u64, _claim: Claim) -> Settled {
    // The process ends here, holding the claim: no decision is ever stored.
    std::process::exit(9)
}

fn crash_registry() -> Registry<suite::App> {
    Registry::new().handle(&suite::send_decl(), dies)
}

fn arg(i: usize) -> String {
    std::env::args().nth(i).unwrap_or_default()
}

fn main() {
    let mode = arg(1);
    if mode == "suite" {
        let dir = arg(2);
        let fresh = |case: &str| {
            let path = format!("{}/{}.sqlite3", dir, case);
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{}", path, suffix));
            }
            SqliteBackend::file(&path)
        };
        let mut c = suite::Checks::new();
        suite::run_all(&mut c, &fresh, 1);
        outbox_suite::run_all(&mut c, &fresh);
        writing_suite::run_all(&mut c, &fresh);
        println!("jobs worker self-check (sqlite {}): {} passed, {} failed", db_sqlite::sqlite_version(), c.passed, c.failed);
        if c.failed > 0 {
            std::process::exit(1);
        }
        return;
    }
    if mode == "full" {
        let mut c = suite::Checks::new();
        full_disk::run_all(&mut c, &arg(2));
        println!("jobs worker full disk (sqlite {}): {} passed, {} failed", db_sqlite::sqlite_version(), c.passed, c.failed);
        std::process::exit(if c.failed > 0 { 1 } else { 0 });
    }
    let file = arg(2);
    let t: u64 = arg(3).parse().unwrap_or(0);
    let clock = ManualClock::at(t);
    let mut db: Db<SqliteBackend> = suite::open(SqliteBackend::file(&file));
    let app = suite::App::new(clock.clone());
    if mode == "crash" {
        let reg = crash_registry();
        let jobs = suite::jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        let id = suite::create_invoice(&mut db, &jobs, 41, false);
        println!("enqueued {}", id.unwrap_or(0));
        let _ = reg.work_one(&mut db, &jobs, &app);
        println!("unreachable: the handler returned");
        std::process::exit(1);
    }
    if mode == "resume" {
        let reg = suite::registry();
        let jobs = suite::jobs_of(&db, &reg, &clock, Arc::new(MemoryLog::new()));
        match reg.work_one(&mut db, &jobs, &app) {
            Ok(Some(r)) => println!("ran id={} attempt={} stored={}", r.id, r.attempt, match r.stored {
                Ok(s) => format!("{}", s),
                Err(e) => String::from(e.code()),
            }),
            Ok(None) => println!("nothing due"),
            Err(e) => println!("error {}", e.code()),
        }
        for j in jobs.all(&db).unwrap_or_default() {
            println!("row id={} state={} attempts={} lease_until={} code={}", j.id, j.state, j.attempts, j.lease_until, j.last_code);
        }
        db.shutdown();
        return;
    }
    println!("usage: jobs_sqlite suite DIR | full DIR | crash FILE T | resume FILE T");
    std::process::exit(2);
}
