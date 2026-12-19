// Must NOT compile: calling `.finish()` twice (or mutating a consumed `StrictTenancy` builder).
// expect: this value may have been moved
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope
use cascabel_scope::Tenancy;
use db_schema::Schema;

fn main() {
    let schema = Schema::empty();
    let builder = Tenancy::strict(&schema);
    let _ = builder.finish();
    let _ = builder.global("late");
}
