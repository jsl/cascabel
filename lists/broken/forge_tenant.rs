// Must NOT compile: listing another account's rows by making up a tenant. A `Tenant` comes
// only from `cascabel_authz::authorize` (through `Allowed::tenant`), and its field is private.
// expect: `Tenant` has no visible field
// deps: core std cascabel_authz cascabel_lists
fn rows(decl: &cascabel_lists::ListDecl, q: &cascabel_lists::ListQuery, key: &cascabel_authz::Hmac) {
    let forged = cascabel_authz::Tenant { account: 2 };
    let _ = cascabel_lists::statement(decl, q, Some(&forged), key);
}
fn main() {}
