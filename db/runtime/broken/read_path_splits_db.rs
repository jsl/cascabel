// Must NOT compile: a read path minting another write handle with `split`. `split` needs
// `&mut Db`, which a read path (holding `&S`) does not have.
// expect: this place can't be borrowed as mutable
// errors: 1
// deps: core std db_schema db_query db_sqlite db_runtime
use db_runtime::Db;
use db_sqlite::MemBackend;

struct App {
    db: Db<MemBackend>,
}

fn read_only(app: &App) -> Db<MemBackend> {
    app.db.split()
}

fn main() {}
