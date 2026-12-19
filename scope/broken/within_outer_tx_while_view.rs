// Must NOT compile: using the unscoped transaction while a scoped view of it is alive. The view
// mutably borrows the `WriteTx` for its whole life, so the opener can run raw statements only
// before the view is made or after its last use, never interleaved through it.
// expect: this is borrowed while it is mutably borrowed
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope
use cascabel_scope::{ScopedTx, Tenancy, TenantKey};
use db_query::{Connection, DbError, Filter};
use db_runtime::WriteTx;

fn interleave<C: Connection>(tx: &mut WriteTx<C>, tenancy: &Tenancy, key: &TenantKey) -> Result<u64, DbError> {
    let mut view = ScopedTx::within(tx, tenancy, key);
    let raw = tx.delete_where(0, Filter::All)?;
    let scoped = view.count(0, Filter::All)?;
    Ok(raw + scoped)
}

fn main() {}
