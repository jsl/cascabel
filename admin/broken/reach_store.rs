// Must NOT compile: the back office's store (rows and audit log) is private to the shell;
// app code reaches admin rows only through the registered, guarded pages
// (check-with-rattle.sh greps for the error).
// expect: has no visible field `store`
// deps: core std db_sqlite cascabel_admin_web
// errors: 1
use cascabel_admin_web::Admin;
use db_sqlite::MemBackend;

fn sneak(admin: &Admin<MemBackend>) {
    let _store = &admin.store;
}

fn main() {}
