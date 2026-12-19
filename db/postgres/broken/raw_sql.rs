// Must NOT compile: a PostgreSQL connection takes `Statement` values only; there is no method
// that accepts SQL text.
// expect: has no method `execute_sql`
// errors: 1
// deps: core std db_schema db_query db_postgres
use db_postgres::PgConn;

fn drop_everything(conn: &mut PgConn) {
    let _ = conn.execute_sql("DROP SCHEMA public CASCADE");
}

fn main() {}
