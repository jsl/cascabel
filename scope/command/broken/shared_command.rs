// A read handler receives shared state.
use cascabel_authz::Allowed;
use cascabel_command::{CommandError, ScopedDb};
use db_query::Backend;

fn wrong<B: Backend>(db: &ScopedDb<B>, allowed: &Allowed) {
    let _: Result<(), CommandError<()>> = db.command(allowed, |_| Ok(()));
}

fn main() {}
