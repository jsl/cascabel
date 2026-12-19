// Must NOT compile: an `AdminRoute0` is made only by `Admin::route` / `Admin::audit_route`,
// which answer only for a page the back office mounts; a link to an undeclared entity's page
// cannot be written as a struct literal (check-with-rattle.sh greps for the error).
// expect: `AdminRoute0` has no visible field `route`
// deps: core std cascabel cascabel_admin_web
// errors: 1
use cascabel_admin_web::AdminRoute0;

fn forged() -> AdminRoute0 {
    AdminRoute0 { route: cascabel::root().lit("admin").lit("invoice"), rule: ("invoice", "admin_view") }
}

fn main() {
    let _ = forged();
}
