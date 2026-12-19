// Must NOT compile: a write handler stashing a write handle in the app state for a later read
// handler to use. Stashing compiles (it is still just a field of `S`), but the read handler
// sees the stash through `&S`, and a write needs `&mut Db`, so it cannot be used there.
// expect: this place can't be borrowed as mutable
// errors: 1
// deps: core std db_schema db_query db_sqlite db_runtime
use db_runtime::Db;
use db_sqlite::MemBackend;

struct App {
    db: Db<MemBackend>,
    stash: Option<Db<MemBackend>>,
}

fn write_handler(app: &mut App) {
    app.stash = Some(app.db.split());
}

fn read_handler(app: &App) {
    if let Some(db) = &app.stash {
        let _ = db.transaction(|tx| tx.delete(0, 1));
    }
}

fn main() {}
