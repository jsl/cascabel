// Must NOT compile: a GET handler writing to the database. A read handler receives `&S`, so
// the `Db` in the app state is reachable only as `&Db`, and every method that changes a row
// (`transaction`, `submit_transaction`, `try_submit_transaction`, `migrate`) takes `&mut self`.
// expect: this place can't be borrowed as mutable
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime
use cascabel::{Cx, Error, Response, Router};
use db_runtime::Db;
use db_sqlite::MemBackend;

struct App {
    db: Db<MemBackend>,
}

fn visit(_cx: &Cx, app: &App) -> Result<Response, Error> {
    let _ = app.db.transaction(|tx| tx.delete(0, 1));
    Ok(Response::new(204))
}

fn main() {
    let _ = Router::<App>::public().public_get("/visit", visit).build();
}
