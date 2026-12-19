// Must NOT compile: a `Password` cannot be formatted, so it cannot reach a log line.
// expect: `Password` doesn't implement `Debug`
// errors: 1
// deps: core std db_schema db_query db_postgres
use db_postgres::Password;

fn main() {
    let p = Password::new("secret".to_string());
    println!("{:?}", p);
}
