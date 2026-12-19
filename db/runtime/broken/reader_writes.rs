// Must NOT compile: writing through a read-only handle. `DbReader` (from `Db::reader`) has
// `read`, `submit_read`, `try_submit_read`, `schema` and `stats`, and nothing else.
// expect: has no method `transaction`
// errors: 1
// deps: core std db_schema db_query db_sqlite db_runtime
use db_runtime::DbReader;
use db_sqlite::MemBackend;

fn report(mut reader: DbReader<MemBackend>) {
    let _ = reader.transaction(|tx| tx.delete(0, 1));
}

fn main() {}
