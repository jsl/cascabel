// Must NOT compile: keeping a scoped view after the transaction it borrows is gone. The view's
// lifetime is tied to the borrow of the `WriteTx` (only valid inside the opener's closure), so it
// cannot be returned out of the transaction, stored, or used after the commit.
// expect: a lifetime may not live long enough
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope
use cascabel_scope::{ScopedTx, Tenancy, TenantKey};
use db_query::Connection;
use db_runtime::WriteTx;

struct Keep<'t, 'a, C: Connection> {
    view: Option<ScopedTx<'t, 'a, C>>,
}

fn escape<'t, 'a, C: Connection>(keep: &mut Keep<'t, 'a, C>, tx: &mut WriteTx<'a, C>, tenancy: &'t Tenancy, key: &TenantKey) {
    keep.view = Some(ScopedTx::within(tx, tenancy, key));
}

fn main() {}
