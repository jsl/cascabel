// Must NOT compile: a read path running a scoped transaction. `scoped_transaction` needs
// `&mut Db` (the write capability), and a read handler holds the state only as `&S`.
// expect: this place can't be borrowed as mutable
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope
use std::sync::Arc;

use cascabel_scope::{scoped_transaction, Tenancy, TenantKey};
use db_query::{DbError, Filter};
use db_runtime::Db;
use db_sqlite::MemBackend;

struct App {
    db: Db<MemBackend>,
    tenancy: Arc<Tenancy>,
}

fn read_path(app: &App, key: &TenantKey) -> Result<u64, DbError> {
    scoped_transaction(&mut app.db, &app.tenancy, key, move |tx| tx.delete_where(0, Filter::All))
}

fn main() {}
