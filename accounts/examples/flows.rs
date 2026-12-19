//! `accounts_example FILE.sqlite3`: the three account flows end to end on a real SQLite file
//! (built against the system libsqlite3 by ../check-with-rattle.sh). See app.rs.

mod app;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| String::from("accounts-example.sqlite3"));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path, suffix));
    }
    app::run(db_sqlite::SqliteBackend::file(&path));
}
