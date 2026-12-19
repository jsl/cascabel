// Must NOT compile: `PgConfig`'s fields are private, so the plaintext-to-a-remote-host switch can
// only be turned on through the method that names the danger, `dangerously_plaintext()`.
// expect: `PgConfig` has no visible field `dangerously_plaintext`
// errors: 1
// deps: core std db_schema db_query db_postgres
use db_postgres::PgConfig;

fn main() {
    let mut c = PgConfig::new("192.0.2.1", 5432, "u", "d", "app");
    c.dangerously_plaintext = true;
}
