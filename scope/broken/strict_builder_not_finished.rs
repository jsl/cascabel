// Must NOT compile: passing an unfinished `StrictTenancy` builder to `scoped_transaction`
// without calling `.finish()`. Startup classification cannot be bypassed by type.
// expect: expected `&Arc<Tenancy>`, found `&StrictTenancy`
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope
use cascabel_scope::{scoped_read, Tenancy, TenantKey};
use db_query::{DbError, Filter};
use db_runtime::DbReader;
use db_schema::Schema;
use db_sqlite::MemBackend;

fn bypass(reader: &DbReader<MemBackend>, schema: &Schema, key: &TenantKey) -> Result<u64, DbError> {
    let builder = Tenancy::strict(schema);
    scoped_read(reader, &builder, key, move |tx| tx.count(0, Filter::All))
}

fn main() {
    let _ = bypass;
}
