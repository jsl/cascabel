//! Live-schema migrations on an SQLite file (db/MIGRATIONS.md): preview a plan without touching
//! the database, then apply exactly that plan, after a verified backup, in one transaction.
//!
//! ```text
//! let plan = migration::preview("app.db", &declared, &evolution)?;   // read-only
//! println!("{}", db_query::plan_table(&plan));                        // or plan_json
//! migration::apply("app.db", &plan, &ApplyOptions::backup_to("app.db.before-42"))?;
//! ```
//!
//! `apply` takes the `Plan` value that preview returned; the plan's fields are private to
//! db_query, so the SQL it runs is `plan.statements()`, the SQL that preview showed. It refuses
//! if the database no longer holds the schema the plan was made from.
//!
//! Order of `apply`, each step refusing before the next:
//! 1. an empty plan (the database already has the declared schema) is a no-op: nothing is written;
//! 2. foreign keys off on this connection (a no-op inside a transaction, so it comes first);
//! 3. the stored schema text must equal `plan.from_body()`;
//! 4. `VACUUM INTO ?1` to `backup_to` (which must not exist), then the backup is opened read-only
//!    and checked: `quick_check` is ok, it holds the same schema text and the same row count in
//!    every stored table;
//! 5. `BEGIN IMMEDIATE`; `data_version` unchanged since step 3 (no other connection committed
//!    since the backup) and the stored text re-read inside the transaction;
//! 6. every stored table has exactly the columns of the stored schema (no drift), and every probe
//!    of the plan counts 0 offending rows (refused with the count otherwise);
//! 7. every statement of the plan, in order; any failure rolls the whole transaction back;
//! 8. `PRAGMA foreign_key_check` must return no row;
//! 9. the new schema text and a history row (hashes, step count, the plan as JSON); `COMMIT`.

use db_query::evolve::{hash_text, plan, plan_json, plan_probe_text, Evolution, Plan, HISTORY_INIT_SQL, HISTORY_PUT_SQL};
use db_query::{describe, Connection, DbError, OpenMode, Statement, TxMode};
use db_schema::{Schema, Value};

use crate::conn::SqliteConn;

/// Why a migration was not applied. In every case the database is as it was before `apply`.
pub enum MigrationError {
    /// The planner refused (a destructive step without its acknowledgement, an unsupported or
    /// ambiguous change); the text says which.
    Planning(DbError),
    /// The database no longer holds the schema the plan was made from, or another connection
    /// committed between the backup and the migration. Preview again.
    Changed(String),
    /// The backup could not be taken or did not verify; nothing was changed.
    Backup(String),
    /// A probe found rows that the declared schema would refuse.
    Refused { probe: String, offending: i64 },
    /// Statement `index` of the plan failed; the transaction was rolled back.
    Failed { index: usize, sql: String, error: DbError },
    /// `foreign_key_check` found rows after the statements; rolled back.
    Integrity(String),
    Db(DbError),
}

impl MigrationError {
    /// One line for people.
    pub fn text(&self) -> String {
        match self {
            MigrationError::Planning(e) => format!("planning refused: {}", describe(e)),
            MigrationError::Changed(t) => format!("database changed: {}", t),
            MigrationError::Backup(t) => format!("backup failed: {}", t),
            MigrationError::Refused { probe, offending } => format!("refused: {} {} (must be 0)", offending, probe),
            MigrationError::Failed { index, sql, error } => format!("statement {} failed, rolled back: {} ({})", index, describe(error), sql),
            MigrationError::Integrity(t) => format!("foreign key check failed, rolled back: {}", t),
            MigrationError::Db(e) => describe(e),
        }
    }
}

impl From<DbError> for MigrationError {
    fn from(e: DbError) -> MigrationError {
        MigrationError::Db(e)
    }
}

/// Called after statement `index` ran (inside the transaction) with the database path; an error
/// aborts and rolls back. For crash and failure tests.
pub type AfterStatement = fn(usize, &str) -> Result<(), DbError>;

#[derive(Clone)]
pub struct ApplyOptions {
    /// Where the backup goes. Required; must not exist yet.
    pub backup_to: String,
    pub after_statement: Option<AfterStatement>,
}

impl ApplyOptions {
    pub fn backup_to(path: &str) -> ApplyOptions {
        ApplyOptions { backup_to: path.to_string(), after_statement: None }
    }
}

/// What `apply` did.
#[derive(Clone)]
pub struct Applied {
    /// Plan steps applied (0 for an empty plan).
    pub steps: usize,
    /// SQL statements run.
    pub statements: usize,
    /// The verified backup, or None when the plan was empty.
    pub backup: Option<String>,
    pub from_hash: String,
    pub to_hash: String,
}

fn exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

/// The stored schema text (empty when nothing was ever migrated) and its decoding.
fn read_stored(conn: &mut SqliteConn) -> Result<(Schema, String), DbError> {
    let rows = conn.query(&Schema::empty(), &Statement::MetaGet)?;
    match rows.as_slice() {
        [] => Ok((Schema::empty(), String::new())),
        [row] => match row.as_slice() {
            [Value::Text(body)] => match Schema::decode(body) {
                Ok(s) => Ok((s, body.clone())),
                Err(_) => Err(DbError::Corrupt("stored schema does not decode".to_string())),
            },
            _ => Err(DbError::Corrupt("meta row is not one text".to_string())),
        },
        _ => Err(DbError::Corrupt("more than one meta row".to_string())),
    }
}

/// The stored schema of the database at `path` (empty if the file does not exist), read-only.
pub fn stored(path: &str) -> Result<(Schema, String), DbError> {
    if !exists(path) {
        return Ok((Schema::empty(), String::new()));
    }
    let mut conn = SqliteConn::open_path(path, OpenMode::ReadOnly)?;
    read_stored(&mut conn)
}

/// The plan from what `path` holds to `declared`. Opens the file read-only (`query_only`), or not
/// at all if it does not exist: nothing is written.
pub fn preview(path: &str, declared: &Schema, evolution: &Evolution) -> Result<Plan, MigrationError> {
    let (schema, body) = stored(path)?;
    plan(&schema, &body, declared, evolution).map_err(MigrationError::Planning)
}

fn one_int(rows: &[Vec<Value>], what: &str) -> Result<i64, DbError> {
    match rows {
        [row] => match row.as_slice() {
            [Value::Int(n)] => Ok(*n),
            _ => Err(DbError::Corrupt(format!("{}: not one integer", what))),
        },
        _ => Err(DbError::Corrupt(format!("{}: not one row", what))),
    }
}

fn data_version(conn: &mut SqliteConn) -> Result<i64, DbError> {
    let rows = conn.raw_query("PRAGMA data_version", &[])?;
    one_int(&rows, "data_version")
}

/// Row count of every table of `schema`, in entity order.
fn row_counts(conn: &mut SqliteConn, schema: &Schema) -> Result<Vec<u64>, DbError> {
    let mut out = Vec::new();
    for e in 0..schema.len() {
        out.push(db_query::store::count(conn, schema, e, db_query::Filter::All)?);
    }
    Ok(out)
}

/// Takes the backup and checks it. Nothing is written to `path`.
fn backup(conn: &mut SqliteConn, stored_schema: &Schema, stored_body: &str, to: &str) -> Result<(), MigrationError> {
    if to.is_empty() {
        return Err(MigrationError::Backup("no backup path given".to_string()));
    }
    if exists(to) {
        return Err(MigrationError::Backup(format!("backup path {} already exists", to)));
    }
    conn.raw_execute("VACUUM INTO ?1", &[Value::Text(to.to_string())])
        .map_err(|e| MigrationError::Backup(format!("VACUUM INTO failed: {}", describe(&e))))?;
    let source_counts = row_counts(conn, stored_schema)?;
    let mut copy = SqliteConn::open_path(to, OpenMode::ReadOnly)
        .map_err(|e| MigrationError::Backup(format!("backup does not open: {}", describe(&e))))?;
    let check = copy.raw_query("PRAGMA quick_check", &[]).map_err(|e| MigrationError::Backup(format!("quick_check: {}", describe(&e))))?;
    let ok = matches!(check.as_slice(), [row] if matches!(row.as_slice(), [Value::Text(t)] if t == "ok"));
    if !ok {
        return Err(MigrationError::Backup("backup fails quick_check".to_string()));
    }
    let (_, body) = read_stored(&mut copy).map_err(|e| MigrationError::Backup(format!("backup meta: {}", describe(&e))))?;
    if body != stored_body {
        return Err(MigrationError::Backup("backup holds another schema text".to_string()));
    }
    let copy_counts = row_counts(&mut copy, stored_schema).map_err(|e| MigrationError::Backup(format!("backup counts: {}", describe(&e))))?;
    if copy_counts != source_counts {
        return Err(MigrationError::Backup(format!("backup row counts {:?} differ from {:?}", copy_counts, source_counts)));
    }
    Ok(())
}

/// Every stored table has exactly the columns the stored schema says (`id` and one per field).
/// The plan's SQL names old columns; a table that drifted from the recorded schema is refused
/// rather than copied (an unknown double-quoted name may even read as a string literal where
/// SQLite is built with double-quoted strings enabled).
fn drift_check(conn: &mut SqliteConn, stored_schema: &Schema) -> Result<(), MigrationError> {
    for e in 0..stored_schema.len() {
        let def = match stored_schema.entity(e) {
            Some(d) => d,
            None => continue,
        };
        let rows = conn.raw_query("SELECT \"name\" FROM pragma_table_info(?1) ORDER BY \"name\"", &[Value::Text(def.name.clone())])?;
        let mut have: Vec<String> = Vec::new();
        for row in rows.iter() {
            if let [Value::Text(n)] = row.as_slice() {
                have.push(n.clone());
            }
        }
        let mut want: Vec<String> = vec!["id".to_string()];
        for f in def.fields.iter() {
            want.push(f.name.clone());
        }
        want.sort();
        if have != want {
            return Err(MigrationError::Changed(format!(
                "table {} has columns {:?}, the stored schema says {:?}",
                def.name, have, want
            )));
        }
    }
    Ok(())
}

/// Applies `plan` (from `preview`) to the database at `path`. See the module comment for the order.
pub fn apply(path: &str, plan: &Plan, options: &ApplyOptions) -> Result<Applied, MigrationError> {
    let from_hash = hash_text(plan.from_body());
    let to_hash = hash_text(plan.to_body());
    let mut conn = SqliteConn::open_path(path, OpenMode::ReadWrite)?;
    if plan.is_empty() {
        let (_, body) = read_stored(&mut conn)?;
        if body != plan.from_body() {
            return Err(MigrationError::Changed("the database holds another schema than the plan's".to_string()));
        }
        return Ok(Applied { steps: 0, statements: 0, backup: None, from_hash, to_hash });
    }
    conn.raw_execute("PRAGMA foreign_keys=OFF", &[])?;
    conn.raw_execute("PRAGMA legacy_alter_table=OFF", &[])?;
    let result = apply_on(&mut conn, path, plan, options, &from_hash, &to_hash);
    if conn.in_transaction() {
        let _ = conn.rollback();
    }
    let _ = conn.raw_execute("PRAGMA foreign_keys=ON", &[]);
    result
}

fn apply_on(conn: &mut SqliteConn, path: &str, plan: &Plan, options: &ApplyOptions, from_hash: &str, to_hash: &str) -> Result<Applied, MigrationError> {
    let version = data_version(conn)?;
    let (stored_schema, body) = read_stored(conn)?;
    if body != plan.from_body() {
        return Err(MigrationError::Changed("the database holds another schema than the plan's".to_string()));
    }
    backup(conn, &stored_schema, &body, &options.backup_to)?;
    conn.begin(TxMode::Write)?;
    if data_version(conn)? != version {
        return Err(MigrationError::Changed("another connection committed after the backup".to_string()));
    }
    let (_, body) = read_stored(conn)?;
    if body != plan.from_body() {
        return Err(MigrationError::Changed("the stored schema changed".to_string()));
    }
    drift_check(conn, &stored_schema)?;
    for (i, probe) in plan.probe_sql().iter().enumerate() {
        let rows = conn.raw_query(&probe.sql, &probe.params)?;
        let n = one_int(&rows, "probe")?;
        if n != 0 {
            return Err(MigrationError::Refused { probe: plan_probe_text(plan, i), offending: n });
        }
    }
    for (i, st) in plan.statements().iter().enumerate() {
        if let Err(error) = conn.raw_execute(&st.sql, &st.params) {
            return Err(MigrationError::Failed { index: i, sql: st.sql.clone(), error });
        }
        if let Some(hook) = options.after_statement {
            if let Err(error) = hook(i, path) {
                return Err(MigrationError::Failed { index: i, sql: st.sql.clone(), error });
            }
        }
    }
    let violations = conn.raw_query("PRAGMA foreign_key_check", &[])?;
    if !violations.is_empty() {
        return Err(MigrationError::Integrity(format!("{} foreign key violations", violations.len())));
    }
    let empty = Schema::empty();
    conn.execute(&empty, &Statement::MetaInit)?;
    conn.execute(&empty, &Statement::MetaPut { body: plan.to_body().to_string() })?;
    conn.raw_execute(HISTORY_INIT_SQL, &[])?;
    let steps = plan.steps().len();
    conn.raw_execute(
        HISTORY_PUT_SQL,
        &[
            Value::Text(from_hash.to_string()),
            Value::Text(to_hash.to_string()),
            Value::Int(steps as i64),
            Value::Text(plan_json(plan)),
        ],
    )?;
    conn.commit()?;
    Ok(Applied {
        steps,
        statements: plan.statements().len(),
        backup: Some(options.backup_to.clone()),
        from_hash: from_hash.to_string(),
        to_hash: to_hash.to_string(),
    })
}
