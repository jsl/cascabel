// Must NOT compile: a read handler receives shared state, and `command` needs `&mut ScopedDb`.
// expect: this place can't be borrowed as mutable
// expect: let _: Result<(), CommandError<()>> = db.command(allowed, |_| Ok(()));
// errors: 1
// deps: core std cascabel_authz cascabel_command db_query
use cascabel_authz::Allowed;
use cascabel_command::{CommandError, ScopedDb};
use db_query::Backend;

fn wrong<B: Backend>(db: &ScopedDb<B>, allowed: &Allowed) {
    let _: Result<(), CommandError<()>> = db.command(allowed, |_| Ok(()));
}

fn main() {}
