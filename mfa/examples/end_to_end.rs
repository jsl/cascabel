//! The end-to-end example on the in-memory backend with a manual clock: enrol → confirm →
//! sign in with a code → the same code refused → a recovery code → disable (life.rs).

mod life;

fn main() {
    life::life(db_sqlite::MemBackend::new());
}
