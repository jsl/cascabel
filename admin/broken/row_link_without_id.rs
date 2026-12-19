// Must NOT compile: a row page's link takes the row's id; `AdminRoute1::href` cannot be
// called without one (check-with-rattle.sh greps for the error).
// expect: this call takes 1 argument, but has 0
// deps: core std cascabel cascabel_admin_web
// errors: 1
use cascabel::pure::Href;
use cascabel_admin_web::AdminRoute1;

fn detail(route: &AdminRoute1) -> Href {
    route.href()
}

fn main() {}
