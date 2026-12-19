// Must NOT compile: an `EntityDecl` is made only by `EntityDecl::tenant_scoped`, which names
// the account column; a declaration without tenancy cannot be written as a struct literal
// (check-with-rattle.sh greps for the error).
// expect: `EntityDecl` has no visible field `account`
// deps: core std cascabel_admin_web
// errors: 1
use cascabel_admin_web::EntityDecl;

fn untenanted() -> EntityDecl {
    let d = EntityDecl::tenant_scoped("project", "account");
    let _ = d.account;
    d
}

fn main() {}
