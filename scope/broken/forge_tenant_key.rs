// Must NOT compile: forging the tenant of a scoped transaction. `TenantKey`'s field is
// private; it is made only from a `Tenant` (authz evidence) or a job's checked `JobAccount`.
// expect: has no visible field `account`
// errors: 1
// deps: core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope
use cascabel_scope::TenantKey;
use cascabel_scope_rule::Account;

fn main() {
    let account = match Account::new(20) {
        Ok(a) => a,
        Err(_) => return,
    };
    let key = TenantKey { account };
    println!("{}", key.account());
}
