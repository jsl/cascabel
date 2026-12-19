//! The end-to-end example on a real SQLite file (`mfa_example_sqlite PATH`, built against the
//! system libsqlite3 by ../check-with-rattle.sh): the same life as end_to_end.rs (life.rs).

mod life;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| String::from("mfa-example.sqlite3"));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path, suffix));
    }
    life::life(db_sqlite::SqliteBackend::file(&path));
}
