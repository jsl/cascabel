// Must NOT compile: the TLS seam (`PgTls`, `PgStream`) is crate-private, so an application
// cannot configure a TLS layer of its own, one that might skip certificate or host-name
// verification. The plain build of db_postgres has no TLS layer; the TLS build has only the
// verifying `PgTlsRoots`.
// expect: nothing named `PgTls` is in scope
// errors: 1
// deps: core std db_schema db_query db_postgres
use db_postgres::PgTls;

fn main() {}
