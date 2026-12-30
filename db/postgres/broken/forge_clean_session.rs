// Must NOT compile: `CleanSession`'s fields are private, so nothing outside db_postgres_wire can
// make the evidence that `PgPool` needs before a used session waits for its next use; the only way
// to one is `clean_session`, which refuses a report of a reset that was not confirmed.
// expect: `CleanSession` has no visible field `commands_confirmed`
// errors: 1
// deps: core std db_postgres_wire
use db_postgres_wire::pool_policy::CleanSession;

fn main() {
    let _forged = CleanSession { commands_confirmed: true, settings_confirmed: true, wire_status: 73, broken: false };
}
