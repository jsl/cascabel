// Must NOT compile: a filter written as SQL text. The statement builder takes a parsed
// `ListQuery`; no function in cascabel_lists accepts SQL or a WHERE clause.
// expect: expected `&ListQuery`, found `&str`
// deps: core std cascabel_authz cascabel_lists
fn rows(decl: &cascabel_lists::ListDecl, key: &cascabel_authz::Hmac) {
    let _ = cascabel_lists::statement(decl, "status = 'draft' OR 1=1", None, key);
}
fn main() {}
