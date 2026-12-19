// A query callback has no operation for inserting a row.
use cascabel_command::ScopedRead;
use db_query::Connection;

fn wrong<C: Connection>(tx: &mut ScopedRead<C>) {
    let _ = tx.insert(0, &[]);
}

fn main() {}
