// Must NOT compile: a guarded GET handler deleting a tenant row. It receives the evidence, but
// the state only as `&S`, and `TenantTable::insert`, `edit` and `delete` take `&mut self`.
// expect: this place can't be borrowed as mutable
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope
use cascabel::{Cx, Error, Response};
use cascabel_authz::Allowed;
use cascabel_scope::TenantTable;
use db_sqlite::MemBackend;

struct App {
    cards: TenantTable<MemBackend>,
}

fn show(_cx: &Cx, app: &App, allowed: &Allowed) -> Result<Response, Error> {
    let _ = app.cards.delete(allowed);
    Ok(Response::new(204))
}

fn main() {
    let _ = show;
}
