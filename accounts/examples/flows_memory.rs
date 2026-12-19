//! `accounts_example_memory`: the same as `accounts_example`, on the in-memory backend (run
//! by tools/agent/check). See app.rs.

mod app;

fn main() {
    app::run(db_sqlite::MemBackend::new());
}
