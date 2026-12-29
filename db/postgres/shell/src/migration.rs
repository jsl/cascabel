//! Live-schema migrations on PostgreSQL (db/MIGRATIONS.md): the `db_query::evolve` planner,
//! unchanged, with a Postgres executor. Preview a plan without writing anything, then apply
//! exactly that plan, with a verified backup schema, in one transaction.
//!
//! ```text
//! let plan = migration::preview(&backend, &declared, &evolution)?;      // read-only
//! println!("{}", plan.table());                                        // or plan.json()
//! migration::apply(&backend, &plan, &ApplyOptions::backup_to_schema("app_before_42"))?;
//! ```
//!
//! The planner is the one the SQLite executor uses, so the steps, their classes, the refusals
//! (a destructive step without its acknowledgement, a type change across storage classes, an
//! ambiguous rename) and the probes are the same. `PgPlan` has private fields and only
//! `preview` builds one: the SQL `apply` runs is `plan.statements()`, the SQL `table()` showed
//! (db_postgres_wire::pgevolve renders it from the plan's ops). It refuses if the database no
//! longer holds the schema the plan was made from.
//!
//! Order of `apply`, each step refusing before the next:
//! 1. an empty plan (the database already has the declared schema) is a no-op: nothing is written;
//! 2. `BEGIN`, and the schema's write lock (`pg_advisory_xact_lock`, as every writer takes):
//!    from here to `COMMIT` no other Cascabel writer runs, and Postgres DDL is transactional;
//! 3. the stored schema text must equal the plan's;
//! 4. every stored table has exactly the columns of the stored schema, and its `"id"` is the
//!    identity column with sequence `_seq_<entity>` that `db_postgres_wire::pgddl` creates (no
//!    drift; a table this backend did not create is refused here, before anything is written);
//! 5. the backup: `backup_to_schema` names a schema that must not exist; every stored table, its
//!    identity sequence (its position) and the meta table are copied into it, and it must hold
//!    the same schema text and the same row count in every copy. It commits with the migration (a refused or
//!    failed migration changed nothing, and leaves no backup, unless the error came from `COMMIT`: `MigrationError::Db`);
//! 6. every probe of the plan counts 0 offending rows (refused with the count otherwise);
//! 7. every statement, in order; any failure rolls the whole transaction back. The foreign keys
//!    the plan re-adds validate every row: a violation is `Integrity`, rolled back;
//! 8. the new schema text and a history row (hashes, step count, the plan as JSON); `COMMIT`.
//!
//! Steps 4 and 5 are pure verdicts (`db_postgres_wire::pgevolve::drift_verdict` and
//! `verify_backup`) that hand back evidence values with private fields (`NoDrift`,
//! `BackupVerified`): the backup needs the first, and steps 6 and 7 run only through `run_plan`,
//! which needs the second. A refusing verdict yields no evidence, so no code path in this crate
//! reaches the plan's statements past a refused drift check or backup (enforced by types).

use db_query::evolve::{hash_text, plan, plan_json, plan_probe_text, plan_table, Evolution, Plan};
use db_query::{describe, Backend, Connection, DbError, OpenMode, Statement, TxMode};
use db_schema::{Schema, Value};
use db_postgres_wire::pgevolve::{
    backup_counts_text, backup_tables, backup_texts, drift_verdict, meta_text, pg_plan_sql, plan_stored, verify_backup, BackupVerified, NoDrift, PgPlanSql, PG_COLUMNS_SQL,
    PG_HISTORY_INIT_SQL, PG_HISTORY_PUT_SQL, PG_IDENTITY_SQL, PG_SCHEMA_EXISTS_SQL,
};
use db_postgres_wire::pgddl::seq_name;
use db_postgres_wire::errmap::is_fk_violation;
use db_postgres_wire::value::param_type;

use crate::conn::{PgBackend, PgConn};
use crate::wire::{PipeError, Step};

/// Why `apply` (or `preview`) did not succeed. The database is as it was before `apply`, except perhaps after an
/// error from the final `COMMIT`, which is a `Db`: the migration may have been applied, with its backup.
pub enum MigrationError {
    /// The planner refused (a destructive step without its acknowledgement, an unsupported or
    /// ambiguous change); the text says which.
    Planning(DbError),
    /// The database no longer holds the schema the plan was made from, or a table drifted from
    /// it. Preview again.
    Changed(String),
    /// The backup could not be taken or did not verify; nothing was changed.
    Backup(String),
    /// A probe found rows that the declared schema would refuse.
    Refused { probe: String, offending: i64 },
    /// Statement `index` of the plan failed; the transaction was rolled back.
    Failed { index: usize, sql: String, error: DbError },
    /// A foreign key the plan re-adds does not hold for the rows; rolled back.
    Integrity(String),
    /// Any other database error. It does not say if it came from the `COMMIT`. If that `COMMIT` lost its reply, or
    /// the server answered it with SQLSTATE 40003, 08*, 57P* or XX*, the outcome is unknown. So call `preview` again
    /// before a second `apply`: an empty plan says that the database has the declared schema.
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

/// A plan and its Postgres texts. Built only by `preview`.
pub struct PgPlan {
    plan: Plan,
    sql: PgPlanSql,
}

impl PgPlan {
    /// The backend-neutral plan (steps, probes, ops, hashes).
    pub fn plan(&self) -> &Plan {
        &self.plan
    }
    /// What apply runs, in order, after the probes.
    pub fn statements(&self) -> &[(String, Vec<Value>)] {
        &self.sql.statements
    }
    /// One `SELECT` per probe, in `plan().probes()` order; each must count 0.
    pub fn probe_sql(&self) -> &[(String, Vec<Value>)] {
        &self.sql.probes
    }
    /// True when the database already has the declared schema: apply does nothing.
    pub fn is_empty(&self) -> bool {
        self.plan.is_empty()
    }
    /// The plan for people: steps with their class and probes (as `db_query::plan_table`
    /// shows them), then the Postgres probe texts and statements.
    pub fn table(&self) -> String {
        let mut out = String::new();
        for line in plan_table(&self.plan).lines() {
            if !line.starts_with("  sql: ") {
                out.push_str(line);
                out.push('\n');
            }
        }
        for (sql, _) in self.sql.probes.iter() {
            out.push_str("  probe sql: ");
            out.push_str(sql);
            out.push('\n');
        }
        for (sql, _) in self.sql.statements.iter() {
            out.push_str("  sql: ");
            out.push_str(sql);
            out.push('\n');
        }
        out
    }
    /// The plan as JSON, in `db_query::plan_json`'s shape, with the Postgres texts:
    /// `{"from","to","steps":[..],"probes":[{"probe","sql"}],"sql":[{"sql","params"}]}`.
    pub fn json(&self) -> String {
        let neutral = plan_json(&self.plan);
        let cut = match neutral.find("],\"probes\":[") {
            Some(at) => at,
            None => return neutral,
        };
        let mut out = neutral[..cut].to_string();
        out.push_str("],\"probes\":[");
        for (i, (sql, _)) in self.sql.probes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"probe\":");
            push_json_text(&mut out, &plan_probe_text(&self.plan, i));
            out.push_str(",\"sql\":");
            push_json_text(&mut out, sql);
            out.push('}');
        }
        out.push_str("],\"sql\":[");
        for (i, (sql, params)) in self.sql.statements.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"sql\":");
            push_json_text(&mut out, sql);
            out.push_str(",\"params\":[");
            for (k, v) in params.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                match v {
                    Value::Int(n) => out.push_str(&n.to_string()),
                    Value::Text(t) => push_json_text(&mut out, t),
                    _ => out.push_str("null"),
                }
            }
            out.push_str("]}");
        }
        out.push_str("]}");
        out
    }
}

fn push_json_text(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"');
}

/// Called after statement `index` ran (inside the transaction); an error aborts and rolls back.
/// For failure tests.
pub type AfterStatement = fn(usize) -> Result<(), DbError>;

#[derive(Clone)]
pub struct ApplyOptions {
    /// The schema the backup goes to. Required; must not exist yet; an identifier, not `pg_*`,
    /// and not the backend's own schema.
    pub backup_schema: String,
    pub after_statement: Option<AfterStatement>,
}

impl ApplyOptions {
    pub fn backup_to_schema(name: &str) -> ApplyOptions {
        ApplyOptions { backup_schema: name.to_string(), after_statement: None }
    }
}

/// What `apply` did.
#[derive(Clone)]
pub struct Applied {
    /// Plan steps applied (0 for an empty plan).
    pub steps: usize,
    /// SQL statements run.
    pub statements: usize,
    /// The verified backup schema, or None when the plan was empty.
    pub backup: Option<String>,
    pub from_hash: String,
    pub to_hash: String,
}

/// The stored schema text (empty when nothing was ever migrated) and its decoding.
fn read_stored(conn: &mut PgConn) -> Result<(Schema, String), DbError> {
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

/// The stored schema of the backend's database schema, on a read-only connection.
pub fn stored(backend: &PgBackend) -> Result<(Schema, String), DbError> {
    let mut conn = backend.connect(OpenMode::ReadOnly)?;
    read_stored(&mut conn)
}

/// The plan from what the database holds to `declared`, with its Postgres texts. Reads on a
/// read-only connection: nothing is written.
pub fn preview(backend: &PgBackend, declared: &Schema, evolution: &Evolution) -> Result<PgPlan, MigrationError> {
    let (schema, body) = stored(backend)?;
    let plan = plan(&schema, &body, declared, evolution).map_err(MigrationError::Planning)?;
    let sql = pg_plan_sql(&plan).map_err(MigrationError::Planning)?;
    Ok(PgPlan { plan, sql })
}

fn step(sql: &str, params: &[Value]) -> Step {
    let types: Vec<u32> = params.iter().map(|v| param_type(v, 0)).collect();
    Step::with(sql, params.to_vec(), types)
}

fn server_text(e: &PipeError) -> (String, String) {
    match e {
        PipeError::Server { fields, .. } => (fields.code.clone(), format!("postgres {}: {}", fields.code, fields.message)),
        PipeError::Db(d) => (String::new(), describe(d)),
    }
}

/// Runs one text; its rows.
fn run(conn: &mut PgConn, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>, DbError> {
    match conn.pipeline(&[step(sql, params)]) {
        Ok(mut outs) => match outs.pop() {
            Some(o) => Ok(o.rows),
            None => Err(DbError::Io("no result".to_string())),
        },
        Err(e) => Err(DbError::Io(server_text(&e).1)),
    }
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

/// Every stored table has exactly the columns the stored schema says (`id` and one per field),
/// and its `id` is backed by the identity sequence `_seq_<entity>` (the rebuild reads it). The
/// verdict is pure (`db_postgres_wire::pgevolve::drift_verdict`, tested offline); its evidence
/// is what the backup needs.
fn drift_check(conn: &mut PgConn, stored_schema: &Schema) -> Result<NoDrift, MigrationError> {
    let schema_name = conn.schema_name().to_string();
    let mut columns: Vec<Vec<String>> = Vec::new();
    let mut identities: Vec<i64> = Vec::new();
    for e in 0..stored_schema.len() {
        let def = match stored_schema.entity(e) {
            Some(d) => d,
            None => {
                columns.push(Vec::new());
                identities.push(0);
                continue;
            }
        };
        let rows = run(conn, PG_COLUMNS_SQL, &[Value::Text(schema_name.clone()), Value::Text(def.name.clone())])?;
        let mut have: Vec<String> = Vec::new();
        for row in rows.iter() {
            if let [Value::Text(n)] = row.as_slice() {
                have.push(n.clone());
            }
        }
        columns.push(have);
        identities.push(one_int(
            &run(conn, PG_IDENTITY_SQL, &[Value::Text(schema_name.clone()), Value::Text(def.name.clone()), Value::Text(seq_name(def))])?,
            "identity",
        )?);
    }
    drift_verdict(stored_schema, &columns, &identities).map_err(MigrationError::Changed)
}

/// Copies every stored table, its identity sequence and the meta table into the backup schema
/// and checks the copy, inside the migrating transaction. Needs the drift check's evidence; its
/// own evidence (`BackupVerified`) is what `run_plan` needs.
fn backup(conn: &mut PgConn, drift: NoDrift, stored_schema: &Schema, stored_body: &str, to: &str) -> Result<BackupVerified, MigrationError> {
    let schema_name = conn.schema_name().to_string();
    if to.is_empty() {
        return Err(MigrationError::Backup("no backup schema given".to_string()));
    }
    let with_meta = !stored_body.is_empty();
    let texts = match backup_texts(&schema_name, to, stored_schema, with_meta) {
        Some(t) => t,
        None => return Err(MigrationError::Backup(format!("backup schema {:?} is not an identifier [a-z][a-z0-9_]* of at most 48 bytes other than the database schema", to))),
    };
    let exists = one_int(&run(conn, PG_SCHEMA_EXISTS_SQL, &[Value::Text(to.to_string())])?, "schema exists")?;
    if exists != 0 {
        return Err(MigrationError::Backup(format!("backup schema {} already exists", to)));
    }
    for sql in texts.iter() {
        run(conn, sql, &[]).map_err(|e| MigrationError::Backup(format!("copy failed: {}", describe(&e))))?;
    }
    let tables = backup_tables(stored_schema);
    let mut counts: Vec<i64> = Vec::new();
    if let Some(sql) = backup_counts_text(&schema_name, to, &tables) {
        let rows = run(conn, &sql, &[]).map_err(|e| MigrationError::Backup(describe(&e)))?;
        match rows.as_slice() {
            [row] => {
                for v in row.iter() {
                    match v {
                        Value::Int(n) => counts.push(*n),
                        _ => return Err(MigrationError::Backup("backup row count is not an integer".to_string())),
                    }
                }
            }
            _ => return Err(MigrationError::Backup("backup row counts are not one row".to_string())),
        }
    }
    let mut copied_body: Option<String> = None;
    if with_meta {
        let rows = run(conn, &meta_text(to), &[]).map_err(|e| MigrationError::Backup(describe(&e)))?;
        if let [row] = rows.as_slice() {
            if let [Value::Text(b)] = row.as_slice() {
                copied_body = Some(b.clone());
            }
        }
    }
    // The verdict is pure (db_postgres_wire::pgevolve::verify_backup, tested offline).
    verify_backup(drift, &tables, &counts, stored_body, &copied_body).map_err(MigrationError::Backup)
}

/// How plan statement `index` (`sql`), refused by the server with SQLSTATE `code` and `text`,
/// is reported: a foreign-key violation (re-adding a key validates every row;
/// `db_postgres_wire::errmap::is_fk_violation`) is `Integrity`, anything else `Failed`. Pure;
/// `apply` reports every failed statement through it.
pub fn statement_failure(index: usize, sql: &str, code: &str, text: String) -> MigrationError {
    if is_fk_violation(code.as_bytes()) {
        return MigrationError::Integrity(format!("{} ({})", text, sql));
    }
    MigrationError::Failed { index, sql: sql.to_string(), error: DbError::Io(text) }
}

/// Applies `plan` (from `preview`) to the backend's database schema. See the module comment for
/// the order.
pub fn apply(backend: &PgBackend, plan: &PgPlan, options: &ApplyOptions) -> Result<Applied, MigrationError> {
    let from_hash = hash_text(plan.plan.from_body());
    let to_hash = hash_text(plan.plan.to_body());
    let mut conn = backend.connect(OpenMode::ReadWrite)?;
    if plan.is_empty() {
        let (_, body) = read_stored(&mut conn)?;
        if body != plan.plan.from_body() {
            return Err(MigrationError::Changed("the database holds another schema than the plan's".to_string()));
        }
        return Ok(Applied { steps: 0, statements: 0, backup: None, from_hash, to_hash });
    }
    conn.begin(TxMode::Write)?;
    let result = apply_on(&mut conn, plan, options, &from_hash, &to_hash);
    if conn.in_transaction() {
        let _ = conn.rollback();
    }
    result
}

fn apply_on(conn: &mut PgConn, plan: &PgPlan, options: &ApplyOptions, from_hash: &str, to_hash: &str) -> Result<Applied, MigrationError> {
    let (_, body) = read_stored(conn)?;
    if body != plan.plan.from_body() {
        return Err(MigrationError::Changed("the database holds another schema than the plan's".to_string()));
    }
    let stored_schema = plan_stored(&plan.plan)?;
    let drift = drift_check(conn, &stored_schema)?;
    let verified = backup(conn, drift, &stored_schema, &body, &options.backup_schema)?;
    run_plan(conn, plan, options, &verified)?;
    let empty = Schema::empty();
    conn.execute(&empty, &Statement::MetaInit)?;
    conn.execute(&empty, &Statement::MetaPut { body: plan.plan.to_body().to_string() })?;
    run(conn, PG_HISTORY_INIT_SQL, &[])?;
    let steps = plan.plan.steps().len();
    run(
        conn,
        PG_HISTORY_PUT_SQL,
        &[
            Value::Text(from_hash.to_string()),
            Value::Text(to_hash.to_string()),
            Value::Int(steps as i64),
            Value::Text(plan.json()),
        ],
    )?;
    conn.commit()?;
    Ok(Applied {
        steps,
        statements: plan.sql.statements.len(),
        backup: Some(options.backup_schema.clone()),
        from_hash: from_hash.to_string(),
        to_hash: to_hash.to_string(),
    })
}

/// The plan's probes, then its statements, in order. Only with the backup's evidence: a refused
/// drift check or backup verification yields none, so nothing of the plan runs (enforced by
/// types). Every failed statement is reported through `statement_failure`.
fn run_plan(conn: &mut PgConn, plan: &PgPlan, options: &ApplyOptions, verified: &BackupVerified) -> Result<(), MigrationError> {
    let _ = verified.tables();
    for (i, (sql, params)) in plan.sql.probes.iter().enumerate() {
        let n = one_int(&run(conn, sql, params)?, "probe")?;
        if n != 0 {
            return Err(MigrationError::Refused { probe: plan_probe_text(&plan.plan, i), offending: n });
        }
    }
    for (i, (sql, params)) in plan.sql.statements.iter().enumerate() {
        if let Err(e) = conn.pipeline(&[step(sql, params)]) {
            let (code, text) = server_text(&e);
            return Err(statement_failure(i, sql, &code, text));
        }
        if let Some(hook) = options.after_statement {
            if let Err(error) = hook(i) {
                return Err(MigrationError::Failed { index: i, sql: sql.clone(), error });
            }
        }
    }
    Ok(())
}
