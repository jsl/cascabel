// Must NOT compile: a read path cloning the write capability to get an owned `Db` it could
// write through. `Db` is not `Clone` (only the read-only `DbReader` is), so `&Db` cannot be
// turned into a `Db`.
// expect: has no method `clone`
// errors: 1
// deps: core std db_schema db_query db_sqlite db_runtime
use db_runtime::Db;
use db_sqlite::MemBackend;

struct App {
    db: Db<MemBackend>,
}

fn read_only(app: &App) {
    let mut mine = app.db.clone();
    let _ = mine.transaction(|tx| tx.delete(0, 1));
}

fn main() {}
