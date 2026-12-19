//! sqlite_verdict: the minimal SQLite application whose Bazel build gives a CONDITIONAL verdict.
//!
//! It opens (or creates) one SQLite file, migrates it to the notes-with-tags example schema,
//! inserts a tag, reads it back by id and prints one line. Everything below `main` is db_sqlite's
//! `SqliteBackend`, db_query's store and migration, and db_schema, all of it proved (db_schema's
//! older selfcheck exclusion is not reached, or there would be no verdict), and the
//! foreign functions of db_sqlite/src/ffi.rt, whose contracts this program's verdict takes as
//! axioms (../axioms.bzl lists each one; docs/sqlite-verification.md reviews them).
//!
//! Usage: sqlite_verdict [PATH]   (default ./sqlite_verdict.sqlite3). Prints
//! `sqlite_verdict: SQLite X.Y.Z, tag N = "verdict-N"` and exits 0, or one error line and exits 1.

use db_query::{describe, store, Backend, DbError, MigratePolicy, OpenMode};
use db_schema::example::{self, TAG, TAG_NAME};
use db_schema::{Changeset, Value};
use db_sqlite::{sqlite_version, SqliteBackend};

fn run(path: &str) -> Result<String, DbError> {
    let schema = example::schema();
    let backend = SqliteBackend::file(path);
    let mut conn = backend.connect(OpenMode::ReadWrite)?;
    store::migrate(&mut conn, &schema, MigratePolicy::Safe)?;

    let count = store::count(&mut conn, &schema, TAG, db_query::Filter::All)?;
    let name = format!("verdict-{}", count + 1);
    let def = match schema.entity(TAG) {
        Some(def) => def,
        None => return Err(DbError::Misuse("the example schema has no tag entity".to_string())),
    };
    let mut changes = Changeset::for_insert(def);
    changes.put(TAG_NAME, Value::Text(name.clone()));
    let row = match changes.validate() {
        Ok(row) => row,
        Err(issues) => return Err(DbError::Invalid(issues)),
    };
    let id = store::insert(&mut conn, &schema, &row)?;

    let got = match store::get(&mut conn, &schema, TAG, id)? {
        Some(row) => row,
        None => return Err(DbError::NotFound),
    };
    match got.get(TAG_NAME) {
        Some(Value::Text(stored)) if *stored == name => {
            Ok(format!("sqlite_verdict: SQLite {}, tag {} = \"{}\"", sqlite_version(), id, stored))
        }
        _ => Err(DbError::Corrupt(format!("tag {} did not read back as written", id))),
    }
}

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => "sqlite_verdict.sqlite3".to_string(),
    };
    match run(&path) {
        Ok(line) => println!("{}", line),
        Err(e) => {
            println!("sqlite_verdict: {}", describe(&e));
            std::process::exit(1);
        }
    }
}
