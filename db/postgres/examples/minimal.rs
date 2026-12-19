// cascabel-db on PostgreSQL: the worked schema through the db_runtime pool, exactly as with
// SqliteBackend; only the backend value differs. Built as `pg_example` by
// db/postgres/scripts/build-unproved.sh; USAGE.md shows this file verbatim.
//
// With CASCABEL_PG_HOST/PORT/USER/DATABASE (and PASSWORD) set it migrates, inserts a tag once
// (looked up by its unique first) and counts; without them it only validates a configuration.
use db_postgres::{PgBackend, PgConfig, PgConn};
use db_query::{describe, DbError, Filter, MigratePolicy, StoreRule};
use db_runtime::{default_config, Db};
use db_schema::example::{self, TAG, TAG_NAME};
use db_schema::{Changeset, Value};

fn run(config: PgConfig) -> Result<u64, DbError> {
    // Validated once, before any connection: schema name, loopback-or-explicit host, timeouts.
    let backend = PgBackend::new(config)?;
    let rules: Vec<StoreRule<PgConn>> = Vec::new();
    let mut db = Db::open(backend, example::schema(), rules, default_config())?;
    db.migrate(MigratePolicy::Safe)?; // creates the tables in the configured schema
    db.transaction(|tx| {
        let name = Value::Text("hello".to_string());
        if tx.get_by(TAG, 0, &[name.clone()])?.is_none() {
            let def = tx.schema().entity(TAG).ok_or_else(|| DbError::Misuse("no tag".to_string()))?.clone();
            let mut cs = Changeset::for_insert(&def);
            cs.put(TAG_NAME, name);
            let row = cs.validate().map_err(DbError::Invalid)?;
            tx.insert(&row)?;
        }
        Ok(())
    })?;
    db.read(|tx| tx.count(TAG, Filter::All))
}

fn main() {
    let schema = std::env::var("CASCABEL_PG_SCHEMA").unwrap_or_else(|_| "cascabel_example".to_string());
    let config = match PgConfig::from_env(&schema) {
        Some(c) => c,
        None => {
            // No server configured: the configuration policy still runs.
            let local = PgBackend::new(PgConfig::new("127.0.0.1", 5432, "app", "app", &schema)).is_ok();
            let remote = PgBackend::new(PgConfig::new("192.0.2.1", 5432, "app", "app", &schema)).is_err();
            if local && remote {
                println!("example: ok (no server configured; loopback accepted, plaintext remote refused)");
                return;
            }
            println!("example: FAILED configuration policy");
            std::process::exit(1);
        }
    };
    match run(config) {
        Ok(n) => println!("example: ok ({} tag rows in schema {})", n, schema),
        Err(e) => {
            println!("example: FAILED {}", describe(&e));
            std::process::exit(1);
        }
    }
    // For test runs only: remove the schema again (destroys its data).
    if std::env::args().any(|a| a == "--drop-schema-after") {
        if let Some(c) = PgConfig::from_env(&schema) {
            if let Ok(b) = PgBackend::new(c) {
                if let Err(e) = b.drop_schema_dangerously() {
                    println!("example: drop schema failed: {}", describe(&e));
                    std::process::exit(1);
                }
            }
        }
    }
}
