// Must NOT compile: `BackupVerified`'s field is private, so nothing outside db_postgres_wire can
// make the evidence the evolve executor needs before it runs a plan's statements; the only way
// to one is `verify_backup`, which refuses a copy that does not match.
// expect: `BackupVerified` has no visible field `tables`
// errors: 1
// deps: core std db_postgres_wire
use db_postgres_wire::pgevolve::BackupVerified;

fn main() {
    let forged = BackupVerified { tables: 0 };
    let _ = forged.tables();
}
