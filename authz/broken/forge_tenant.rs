// Must NOT compile: a handler that reaches tenant-scoped rows without evidence. A `Tenant`
// comes only from `Allowed::tenant()`, and an `Allowed` only from `authorize`; both have
// private fields, so this forgery is refused (check-with-rattle.sh greps for the error).
// expect: `Tenant` has no visible field `account`
// errors: 1
// deps: core std cascabel_authz cascabel_scope db_query db_sqlite
use cascabel_scope::TenantTable;
use db_sqlite::MemBackend;

fn peek(cards: &TenantTable<MemBackend>) -> usize {
    let forged = cascabel_authz::Tenant { account: 2 };
    match cards.list(&forged, db_query::Filter::All, Vec::new()) {
        Ok(rows) => rows.len(),
        Err(_) => 0,
    }
}

fn main() {}
