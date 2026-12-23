//! Seed a pair of tags atomically. Run on a fresh MemBackend or PostgreSQL schema.
use db_query::{Backend, DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db, TxError};
use db_schema::example::{self, TAG, TAG_NAME};
use db_schema::{Changeset, IssueCode, Schema, ValidRow, Value};
use db_sqlite::conformance::Checks;

enum SeedError {
    MissingSecond,
    Db(DbError),
}

impl From<DbError> for SeedError {
    fn from(e: DbError) -> Self {
        SeedError::Db(e)
    }
}

impl TxError for SeedError {
    fn database(&self) -> Option<&DbError> {
        match self {
            SeedError::Db(e) => Some(e),
            SeedError::MissingSecond => None,
        }
    }
}

fn tag(schema: &Schema, name: &str) -> Result<ValidRow, DbError> {
    let def = schema.entity(TAG).ok_or_else(|| DbError::Misuse("missing tag".to_string()))?;
    let mut row = Changeset::for_insert(def);
    row.put(TAG_NAME, Value::Text(name.to_string()));
    row.validate().map_err(DbError::Invalid)
}

fn seed<B: Backend>(db: &mut Db<B>, second: Option<String>) -> Result<(), SeedError> {
    db.transaction_with(move |tx| {
        tx.insert(&tag(tx.schema(), "red")?)?;
        let name = second.as_deref().ok_or(SeedError::MissingSecond)?;
        tx.insert(&tag(tx.schema(), name)?)?;
        Ok(())
    })
}

fn run<B: Backend>(c: &mut Checks, backend: B) -> Result<(), DbError> {
    let mut db = Db::open(backend, example::schema(), Vec::new(), default_config())?;
    db.migrate(MigratePolicy::Safe)?;

    c.ok(matches!(seed(&mut db, None), Err(SeedError::MissingSecond)), "seed: typed rejection");
    c.ok(db.read(|tx| tx.count(TAG, Filter::All))? == 0, "seed: rejection left no rows");

    // Both rows validate individually. The second INSERT violates the unique index.
    let duplicate = seed(&mut db, Some("red".to_string()));
    c.ok(matches!(duplicate, Err(SeedError::Db(DbError::Invalid(issues)))
        if issues.iter().any(|i| i.code == IssueCode::NotUnique)), "seed: duplicate name");
    c.ok(db.read(|tx| tx.count(TAG, Filter::All))? == 0, "seed: duplicate left no rows");

    c.ok(seed(&mut db, Some("blue".to_string())).is_ok(), "seed: same writer accepts a valid pair");
    let complete = db.read(|tx| {
        Ok(tx.count(TAG, Filter::All)? == 2
            && tx.get_by(TAG, 0, &[Value::Text("red".to_string())])?.is_some()
            && tx.get_by(TAG, 0, &[Value::Text("blue".to_string())])?.is_some())
    })?;
    c.ok(complete, "seed: reader sees exactly red and blue");
    Ok(())
}

pub fn check<B: Backend>(c: &mut Checks, backend: B) {
    if let Err(e) = run(c, backend) {
        c.fail(format!("seed: {}", db_query::describe(&e)));
    }
}
