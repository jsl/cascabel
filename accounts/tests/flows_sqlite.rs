//! The account flows end to end on real SQLite (`accounts_sqlite DIR`, built against the
//! system libsqlite3 by ../check-with-rattle.sh): the suite of suite.rs, one database file per
//! case under DIR. Last line: `N checks, M failed`.

mod suite;

use db_sqlite::SqliteBackend;

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| String::from("."));
    let make = |case: &str| {
        let path = format!("{}/{}.sqlite3", dir, case);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", path, suffix));
        }
        SqliteBackend::file(&path)
    };
    let mut c = suite::Checks::new();
    suite::run_all(&mut c, &make, "sqlite:");
    println!("accounts flows (sqlite {}): {} passed, {} failed", db_sqlite::sqlite_version(), c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
