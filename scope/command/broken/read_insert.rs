// Must NOT compile: a query callback has no operation for inserting a row.
// expect: `&mut ScopedRead<C>` has no method `insert` in scope
// expect: let _ = tx.insert(0, &[]);
// errors: 1
// deps: core std cascabel_command db_query
use cascabel_command::ScopedRead;
use db_query::Connection;

fn wrong<C: Connection>(tx: &mut ScopedRead<C>) {
    let _ = tx.insert(0, &[]);
}

fn main() {}
