// Must NOT compile: reaching the unscoped transaction through a scoped view. `ScopedTx` keeps
// the `WriteTx` in a private field and has no accessor, so the only statements a holder of the
// view can run are the scoped ones.
// expect: has no visible field `tx`
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope
use cascabel_scope::{ScopedTx, Tenancy, TenantKey};
use db_query::{Connection, DbError, Filter};
use db_runtime::WriteTx;

fn sneak<C: Connection>(tx: &mut WriteTx<C>, tenancy: &Tenancy, key: &TenantKey) -> Result<u64, DbError> {
    let view = ScopedTx::within(tx, tenancy, key);
    view.tx.delete_where(0, Filter::All)
}

fn main() {}
