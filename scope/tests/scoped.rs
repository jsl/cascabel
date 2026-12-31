// Self-check for scoped transactions (cascabel_scope::scoped_transaction / scoped_read) and
// TenantTable, on the in-memory backend, on real SQLite files and, when CASCABEL_PG_HOST, _PORT,
// _USER, _DATABASE (and _PASSWORD) are set, on PostgreSQL (without CASCABEL_PG_HOST that part is
// skipped, and says so). Two tenants (accounts 10 and 20) share one database, and one tries to read,
// change, delete and refer to the other's rows. The tables in scope/PROOF-STATUS.md say which shape of
// which call is tried, by which check, and which is not: keep them true when a check here changes.
//
//   scoped_check [DIR [PREFIX]]   DIR holds the SQLite files (default $CASCABEL_AGENT_OUT, else
//                                 build/). The PostgreSQL part makes the schemas PREFIX_run, _refs,
//                                 _same, _strict, _table, _contacts and _expenses, and drops them
//                                 (default cbt_scope_PID_NANOS)
//   scoped_check --drop PREFIX    only drops those schemas, after a run that did not end, under the
//                                 same address and database rules as a run
mod pg_server;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Allowed, Hmac, Policy, Rule, Subject, Target, Tenant};
use cascabel_scope::{owned_by, scoped_read, scoped_transaction, JobAccount, ScopedRead, ScopedTx, Tenancy, TenantKey, TenantTable};
use db_query::{describe, Backend, Col, DbError, Dir, Filter, MigratePolicy, Select};
use db_runtime::{default_config, Db, DbReader, TxError, WriteTx};
use db_schema::{row_check, row_eq, Changeset, CmpOp, EntityDef, FieldDef, FieldType, IssueCode, OnDelete, Row, Schema, UniqueDef, ValidRow, Value};
use db_sqlite::{MemBackend, SqliteBackend};

const PROJECT: usize = 0; // owned: name, account
const TASK: usize = 1; // owned: title, account, project (Ref project), hours and done_on (nullable)
const AUDIT: usize = 2; // global: note, task (Ref task, nullable)
const NAME: usize = 0;
const P_ACCOUNT: usize = 1;
const TITLE: usize = 0;
const T_ACCOUNT: usize = 1;
const T_PROJECT: usize = 2;
const T_HOURS: usize = 3;
const T_DONE_ON: usize = 4;
const NOTE: usize = 0;
const A_TASK: usize = 1;
// Only in the "same row" part:
const RATE_CARD: usize = 3; // global: name
const BOOKING: usize = 4; // owned: note, account, rate (Ref rate_card), first and second (Ref project); the Refs nullable
const B_NOTE: usize = 0;
const B_ACCOUNT: usize = 1;
const B_RATE: usize = 2;
const B_FIRST: usize = 3;
const B_SECOND: usize = 4;

struct Checks {
    passed: u32,
    failed: u32,
    prefix: String,
}

impl Checks {
    fn enter(&mut self, part: String) {
        if let Ok(mut now) = PART.lock() {
            *now = Some(part.clone());
        }
        self.prefix = part;
    }

    fn check(&mut self, what: &str, ok: bool) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL [{}] {}", self.prefix, what);
        }
    }
}

/// The part that runs now, for `stop`.
static PART: Mutex<Option<String>> = Mutex::new(None);

/// Ends the run when it cannot go on, such as after a lost server: a named failure, and exit code 3,
/// which is not the code of a run that reached its end (0 or 1).
fn stop(what: &str) -> ! {
    let part = match PART.lock() {
        Ok(part) => part.clone().unwrap_or_default(),
        Err(_) => String::new(),
    };
    println!("FAIL [{}] the self-check cannot go on: {}", part, what);
    std::process::exit(3)
}

fn field(name: &str, ty: FieldType, nullable: bool) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default: None }
}

fn int() -> FieldType {
    FieldType::Int { min: 1, max: 1_000_000_000 }
}

fn text() -> FieldType {
    FieldType::Text { min_len: 1, max_len: 100 }
}

fn entities() -> Vec<EntityDef> {
    let project = EntityDef {
        name: "project".to_string(),
        fields: vec![field("name", text(), false), field("account", int(), false)],
        uniques: vec![UniqueDef { name: "project_name".to_string(), fields: vec![P_ACCOUNT, NAME] }],
        checks: Vec::new(),
    };
    let task = EntityDef {
        name: "task".to_string(),
        fields: vec![
            field("title", text(), false),
            field("account", int(), false),
            field("project", FieldType::Ref { entity: "project".to_string(), on_delete: OnDelete::Cascade }, false),
            field("hours", int(), true),
            field("done_on", int(), true),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let audit = EntityDef {
        name: "audit".to_string(),
        fields: vec![field("note", text(), false), field("task", FieldType::Ref { entity: "task".to_string(), on_delete: OnDelete::SetNull }, true)],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    vec![project, task, audit]
}

fn schema() -> Schema {
    match Schema::new(entities()) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    }
}

/// `schema()` and an owned entity with more than one Ref: to a global entity, then twice to an owned one.
fn same_row_schema() -> Schema {
    let rf = |name: &str, to: &str| field(name, FieldType::Ref { entity: to.to_string(), on_delete: OnDelete::SetNull }, true);
    let entity = |name: &str, fields: Vec<FieldDef>| EntityDef { name: name.to_string(), fields, uniques: Vec::new(), checks: Vec::new() };
    let mut all = entities();
    all.push(entity("rate_card", vec![field("name", text(), false)]));
    all.push(entity("booking", vec![field("note", text(), false), field("account", int(), false), rf("rate", "rate_card"), rf("first", "project"), rf("second", "project")]));
    match Schema::new(all) {
        Ok(s) => s,
        Err(_) => panic!("same row schema"),
    }
}

fn tenancy(schema: &Schema) -> Arc<Tenancy> {
    match Tenancy::new(schema, &[owned_by("project", "account"), owned_by("task", "account")]) {
        Ok(t) => Arc::new(t),
        Err(issues) => panic!("tenancy: {}", issues.join("; ")),
    }
}

fn subject(principal: u64, account: u64) -> Subject {
    let key = Hmac::new(&[42u8; 32]);
    let cookie = issue_session(&key, &[7u8; 16], principal, account, 0, 2_000_000_000);
    match open_session(&key, &cookie, 1_000_000_000) {
        Some(opened) => opened.subject(),
        None => panic!("session"),
    }
}

/// A `Tenant` the way the router gets one: a verified session, then `authorize`.
fn tenant(principal: u64, account: u64) -> Tenant {
    let who = subject(principal, account);
    let policy = Policy::new(vec![Rule { resource: 0, action: 0, role: 0, owner_only: false }]);
    match authorize(&policy, who, own_collection(&who, 0, 0)) {
        Some(allowed) => allowed.tenant(),
        None => panic!("authorize"),
    }
}

/// The app's own error: a domain refusal or a database error.
enum AppError {
    Db(DbError),
    Duplicate,
}

impl From<DbError> for AppError {
    fn from(e: DbError) -> AppError {
        AppError::Db(e)
    }
}

impl TxError for AppError {
    fn database(&self) -> Option<&DbError> {
        match self {
            AppError::Db(e) => Some(e),
            AppError::Duplicate => None,
        }
    }
}

fn is_not_found<T>(r: &Result<T, DbError>) -> bool {
    matches!(r, Err(DbError::NotFound))
}

fn is_misuse<T>(r: &Result<T, DbError>) -> bool {
    matches!(r, Err(DbError::Misuse(_)))
}

fn text_of(rows: &[db_schema::Row], field: usize) -> Vec<String> {
    rows.iter().map(|r| r.text(field).to_string()).collect()
}

fn run<B: Backend>(c: &mut Checks, backend: B) {
    let schema = schema();
    let rule = tenancy(&schema);
    let mut db = match Db::open(backend, schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => stop(&format!("open: {}", describe(&e))),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        stop(&format!("migrate: {}", describe(&e)));
    }
    let ana = TenantKey::of(&tenant(1, 10));
    let bo = TenantKey::of(&tenant(2, 20));
    c.check("keys carry the evidence's account", ana.account() == 10 && bo.account() == 20);

    // One transaction over two owned entities and a global one: project, task, audit.
    let made: Result<(i64, i64), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut p = tx.new_row(PROJECT)?;
        p.put(NAME, Value::Text("alpha".to_string()));
        let project = tx.insert(&p.validate().map_err(DbError::Invalid)?)?;
        let mut t = tx.new_row(TASK)?;
        t.put(TITLE, Value::Text("write".to_string()));
        t.put(T_PROJECT, Value::Int(project));
        let task = tx.insert(&t.validate().map_err(DbError::Invalid)?)?;
        let def = Arc::clone(tx.schema().entity(AUDIT).expect("audit"));
        let mut a = db_schema::Changeset::for_insert(&def);
        a.put(NOTE, Value::Text("created".to_string()));
        a.put(A_TASK, Value::Int(task));
        tx.global_insert(&a.validate().map_err(DbError::Invalid)?)?;
        Ok((project, task))
    });
    let (ana_project, ana_task) = match made {
        Ok(ids) => ids,
        Err(e) => stop(&format!("ana's first transaction: {}", describe(&e))),
    };
    let bo_made: Result<(i64, i64), DbError> = scoped_transaction(&mut db, &rule, &bo, move |tx| {
        let mut p = tx.new_row(PROJECT)?;
        p.put(NAME, Value::Text("alpha".to_string())); // the same name in another account: allowed
        let project = tx.insert(&p.validate().map_err(DbError::Invalid)?)?;
        let mut t = tx.new_row(TASK)?;
        t.put(TITLE, Value::Text("bo's task".to_string()));
        t.put(T_PROJECT, Value::Int(project));
        let task = tx.insert(&t.validate().map_err(DbError::Invalid)?)?;
        Ok((project, task))
    });
    let (bo_project, bo_task) = match bo_made {
        Ok(ids) => ids,
        Err(e) => stop(&format!("bo's first transaction: {}", describe(&e))),
    };

    // Cross-tenant reads: select, get, count see only the tenant's rows.
    let reader = db.reader();
    let seen = scoped_read(&reader, &rule, &ana, move |tx| {
        let all = tx.select(Select { entity: TASK, filter: Filter::All, order: vec![(Col::Id, db_query::Dir::Asc)], limit: None, offset: 0 })?;
        let other = tx.get(TASK, bo_task)?;
        let n = tx.count(PROJECT, Filter::All)?;
        Ok((text_of(&all, TITLE), other.is_none(), n))
    });
    c.check("read: select sees only the tenant's rows", matches!(&seen, Ok((titles, _, _)) if titles == &vec!["write".to_string()]));
    c.check("read: get of another tenant's row is None", matches!(&seen, Ok((_, true, _))));
    c.check("read: count counts only the tenant's rows", matches!(&seen, Ok((_, _, 1))));
    // A filter that names the other account explicitly still cannot escape the guard.
    let sneaky = scoped_read(&reader, &rule, &ana, move |tx| {
        tx.count(TASK, Filter::Cmp { col: Col::Field(T_ACCOUNT), op: CmpOp::Eq, value: Value::Int(20) })
    });
    c.check("read: a filter naming the other account finds nothing", matches!(sneaky, Ok(0)));
    let or_escape = scoped_read(&reader, &rule, &ana, move |tx| {
        tx.count(TASK, Filter::Or(vec![Filter::All, Filter::Cmp { col: Col::Field(T_ACCOUNT), op: CmpOp::Eq, value: Value::Int(20) }]))
    });
    c.check("read: an Or cannot widen the guard", matches!(or_escape, Ok(1)));

    // Cross-tenant update: ana tries to change bo's task (by id) and to move her own task.
    let bo_row = scoped_read(&reader, &rule, &bo, move |tx| tx.get(TASK, bo_task));
    let bo_row = match bo_row {
        Ok(Some(r)) => r,
        _ => stop("bo's task"),
    };
    let hijack: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut cs = db_schema::Changeset::for_update(&bo_row);
        cs.put(TITLE, Value::Text("taken".to_string()));
        cs.put(T_ACCOUNT, Value::Int(10));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("update: another tenant's row is NotFound", is_not_found(&hijack));
    let ana_row = match scoped_read(&reader, &rule, &ana, move |tx| tx.get(TASK, ana_task)) {
        Ok(Some(r)) => r,
        _ => stop("ana's task"),
    };
    let row2 = ana_row.clone();
    let moved: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut cs = db_schema::Changeset::for_update(&row2);
        cs.put(T_ACCOUNT, Value::Int(20));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("update: moving a row to another account is refused", is_not_found(&moved));

    // Cross-tenant Refs: ana's task pointing at bo's project, on insert and on update.
    let bad_ref: Result<i64, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut t = tx.new_row(TASK)?;
        t.put(TITLE, Value::Text("sneak".to_string()));
        t.put(T_PROJECT, Value::Int(bo_project));
        tx.insert(&t.validate().map_err(DbError::Invalid)?)
    });
    c.check("insert: a Ref to another tenant's row is refused", is_not_found(&bad_ref));
    let row3 = ana_row.clone();
    let bad_ref_update: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut cs = db_schema::Changeset::for_update(&row3);
        cs.put(T_PROJECT, Value::Int(bo_project));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("update: a Ref to another tenant's row is refused", is_not_found(&bad_ref_update));
    let global_bad_ref: Result<i64, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let def = Arc::clone(tx.schema().entity(AUDIT).expect("audit"));
        let mut a = db_schema::Changeset::for_insert(&def);
        a.put(NOTE, Value::Text("peek".to_string()));
        a.put(A_TASK, Value::Int(bo_task));
        tx.global_insert(&a.validate().map_err(DbError::Invalid)?)
    });
    c.check("global insert: a Ref to another tenant's row is refused", is_not_found(&global_bad_ref));
    // global_update: ana repoints her existing audit row at bo's task (refused), then at her own
    // task (allowed). The stored audit row must still name ana's task after the refusal.
    let global_bad_update: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let row = first_audit(tx)?;
        let mut cs = db_schema::Changeset::for_update(&row);
        cs.put(A_TASK, Value::Int(bo_task));
        tx.global_update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("global update: a Ref to another tenant's row is refused", is_not_found(&global_bad_update));
    let global_ok_update: Result<Option<i64>, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let row = first_audit(tx)?;
        let before = match row.values().get(A_TASK) {
            Some(Value::Int(t)) => Some(*t),
            _ => None,
        };
        let mut cs = db_schema::Changeset::for_update(&row);
        cs.put(A_TASK, Value::Int(ana_task));
        tx.global_update(&cs.validate().map_err(DbError::Invalid)?)?;
        Ok(before)
    });
    c.check("global update: the refused update left the stored Ref unchanged", matches!(global_ok_update, Ok(Some(t)) if t == ana_task));
    c.check("global update: a Ref to the tenant's own row is allowed", global_ok_update.is_ok());
    let missing_ref: Result<i64, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut t = tx.new_row(TASK)?;
        t.put(TITLE, Value::Text("dangling".to_string()));
        t.put(T_PROJECT, Value::Int(9999));
        tx.insert(&t.validate().map_err(DbError::Invalid)?)
    });
    c.check("insert: a Ref to no row is refused the same way", is_not_found(&missing_ref));

    // Insert with another account in the row (not through new_row) is refused.
    let def = Arc::clone(db.schema().entity(PROJECT).expect("project"));
    let foreign: Result<i64, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut p = db_schema::Changeset::for_insert(&def);
        p.put(NAME, Value::Text("planted".to_string()));
        p.put(P_ACCOUNT, Value::Int(20));
        tx.insert(&p.validate().map_err(DbError::Invalid)?)
    });
    c.check("insert: a row of another account is refused", is_not_found(&foreign));

    // Cross-tenant delete: by id and by filter.
    let del: Result<(bool, u64), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let one = tx.delete(TASK, bo_task)?;
        let many = tx.delete_where(TASK, Filter::Cmp { col: Col::Field(T_ACCOUNT), op: CmpOp::Eq, value: Value::Int(20) })?;
        Ok((one, many))
    });
    c.check("delete: another tenant's row is not deleted", matches!(del, Ok((false, 0))));
    let still = scoped_read(&reader, &rule, &bo, move |tx| tx.get(TASK, bo_task));
    c.check("delete: bo's task is still there", matches!(still, Ok(Some(_))));

    // Global entities only through the named methods; owned ones never through them.
    let scoped_on_global: Result<Vec<db_schema::Row>, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        tx.select(Select { entity: AUDIT, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 })
    });
    c.check("a scoped select on a global entity is refused", is_misuse(&scoped_on_global));
    let global_on_owned = scoped_read(&reader, &rule, &ana, move |tx| tx.global_get(TASK, bo_task));
    c.check("global_get on an owned entity is refused", is_misuse(&global_on_owned));
    let audits = scoped_read(&reader, &rule, &ana, move |tx| {
        tx.global_select(&Select { entity: AUDIT, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 })
    });
    c.check("global_select reaches the global entity", matches!(audits, Ok(rows) if rows.len() == 1));
    let new_row_global: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| tx.new_row(AUDIT).map(|_| ()));
    c.check("new_row of a global entity is refused", is_misuse(&new_row_global));

    // The app's own error rolls back writes made before it.
    let aborted: Result<(), AppError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut p = tx.new_row(PROJECT)?;
        p.put(NAME, Value::Text("beta".to_string()));
        tx.insert(&p.validate().map_err(DbError::Invalid)?)?;
        Err(AppError::Duplicate)
    });
    c.check("the app's error comes out unchanged", matches!(aborted, Err(AppError::Duplicate)));
    let projects = scoped_read(&reader, &rule, &ana, move |tx| tx.count(PROJECT, Filter::All));
    c.check("the app's error rolled the insert back", matches!(projects, Ok(1)));
    let db_err: Result<i64, AppError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut t = tx.new_row(TASK)?;
        t.put(TITLE, Value::Text("x".to_string()));
        t.put(T_PROJECT, Value::Int(bo_project));
        Ok(tx.insert(&t.validate().map_err(DbError::Invalid)?)?)
    });
    c.check("a refusal comes out as the app's error (From<DbError>)", matches!(db_err, Err(AppError::Db(DbError::NotFound))));

    // A job gets its tenant from the payload through the checked constructor.
    let wire = JobAccount::of(&tenant(1, 10)).to_wire();
    c.check("JobAccount::from_wire refuses 0 and negatives", JobAccount::from_wire(0).is_err() && JobAccount::from_wire(-4).is_err());
    let job_key = match JobAccount::from_wire(wire) {
        Ok(j) => TenantKey::for_job(&j),
        Err(_) => panic!("job account"),
    };
    let job_seen = scoped_read(&reader, &rule, &job_key, move |tx| tx.count(TASK, Filter::All));
    c.check("a job's key sees its tenant's rows only", job_key.account() == 10 && matches!(job_seen, Ok(1)));
    let stored = scoped_read(&reader, &rule, &ana, move |tx| tx.get(PROJECT, ana_project));
    c.check("new_row put the tenant's account", matches!(stored, Ok(Some(r)) if r.int(P_ACCOUNT) == 10));
    drop(reader);
    db.shutdown();
}

// ---- Refs decided by the declaration, and a scoped view of an open transaction -------------
//
// A second schema: `client` (owned), `rate` (global reference data), `project` (owned, with a
// Ref to an owned client and a nullable Ref to a global rate), and `ledger` (system: the
// opener's own rows, standing in for a job's completion record).
const CLIENT: usize = 0; // owned: name, account
const RATE: usize = 1; // global: name
const PROJ: usize = 2; // owned: name, account, client (Ref client), rate (Ref rate, nullable)
const LEDGER: usize = 3; // system: note
const C_NAME: usize = 0;
const R_NAME: usize = 0;
const PR_NAME: usize = 0;
const PR_ACCOUNT: usize = 1;
const PR_CLIENT: usize = 2;
const PR_RATE: usize = 3;
const L_NOTE: usize = 0;

fn ref_schema() -> Schema {
    let rf = |to: &str, nullable: bool, name: &str| field(name, FieldType::Ref { entity: to.to_string(), on_delete: OnDelete::Restrict }, nullable);
    let entity = |name: &str, fields: Vec<FieldDef>| EntityDef { name: name.to_string(), fields, uniques: Vec::new(), checks: Vec::new() };
    let all = vec![
        entity("client", vec![field("name", text(), false), field("account", int(), false)]),
        entity("rate", vec![field("name", text(), false)]),
        entity("proj", vec![field("name", text(), false), field("account", int(), false), rf("client", false, "client"), rf("rate", true, "rate")]),
        entity("ledger", vec![field("note", text(), false)]),
    ];
    match Schema::new(all) {
        Ok(s) => s,
        Err(_) => panic!("ref schema"),
    }
}

/// Declared once: which entities are owned, global, system. Nothing below names a field to
/// check by hand; the Ref checks follow from this and the schema's `Ref` fields.
fn ref_tenancy(schema: &Schema) -> Arc<Tenancy> {
    match Tenancy::strict(schema).owned("client", "account").global("rate").owned("proj", "account").system("ledger").finish() {
        Ok(t) => Arc::new(t),
        Err(e) => panic!("ref tenancy: {}", e),
    }
}

fn proj_row<'t, 'a, C: db_query::Connection>(view: &ScopedTx<'t, 'a, C>, name: &str, client: i64, rate: Option<i64>) -> Result<db_schema::ValidRow, DbError> {
    let mut p = view.new_row(PROJ)?;
    p.put(PR_NAME, Value::Text(name.to_string()));
    p.put(PR_CLIENT, Value::Int(client));
    p.put(PR_RATE, match rate {
        Some(r) => Value::Int(r),
        None => Value::Null,
    });
    p.validate().map_err(DbError::Invalid)
}

/// The opener's own, unscoped statement on the outer transaction (a job would mark itself done).
fn ledger_insert<C: db_query::Connection>(tx: &mut WriteTx<C>, note: &str) -> Result<i64, DbError> {
    let def = match tx.schema().entity(LEDGER) {
        Some(d) => Arc::clone(d),
        None => return Err(DbError::NotFound),
    };
    let mut l = Changeset::for_insert(&def);
    l.put(L_NOTE, Value::Text(note.to_string()));
    tx.insert(&l.validate().map_err(DbError::Invalid)?)
}

/// The first audit row (ana's, written by her first transaction), read through the view.
fn first_audit<'t, 'a, C: db_query::Connection>(tx: &mut ScopedTx<'t, 'a, C>) -> Result<db_schema::Row, DbError> {
    let rows = tx.global_select(&Select { entity: AUDIT, filter: Filter::All, order: vec![(Col::Id, db_query::Dir::Asc)], limit: Some(1), offset: 0 })?;
    match rows.into_iter().next() {
        Some(row) => Ok(row),
        None => Err(DbError::NotFound),
    }
}

fn new_client<'t, 'a, C: db_query::Connection>(tx: &mut ScopedTx<'t, 'a, C>, name: &str) -> Result<i64, DbError> {
    let mut cl = tx.new_row(CLIENT)?;
    cl.put(C_NAME, Value::Text(name.to_string()));
    tx.insert(&cl.validate().map_err(DbError::Invalid)?)
}

fn count_all<B: Backend>(db: &Db<B>, entity: usize) -> u64 {
    match db.reader().read(move |tx| tx.count(entity, Filter::All)) {
        Ok(n) => n,
        Err(e) => stop(&format!("count: {}", describe(&e))),
    }
}

/// Every read of a system entity, with whether it was refused: of all its rows, of a list of ids, and with a limit.
fn system_reads<T: Look>(tx: &mut T, id: i64) -> Vec<(&'static str, bool)> {
    vec![
        ("get", is_misuse(&tx.get(LEDGER, id))),
        ("select", is_misuse(&tx.select(query(LEDGER, Filter::All)))),
        ("select with id In one", is_misuse(&tx.select(query(LEDGER, ids(&[id]))))),
        ("select with limit 1", is_misuse(&tx.select(Select { limit: Some(1), ..query(LEDGER, Filter::All) }))),
        ("count", is_misuse(&tx.count(LEDGER, Filter::All))),
        ("count with id In one", is_misuse(&tx.count(LEDGER, ids(&[id])))),
        ("global_get", is_misuse(&tx.global_get(LEDGER, id))),
        ("global_select", is_misuse(&tx.global_select(&query(LEDGER, Filter::All)))),
        ("global_select with id In one", is_misuse(&tx.global_select(&query(LEDGER, ids(&[id]))))),
        ("global_select with limit 1", is_misuse(&tx.global_select(&Select { limit: Some(1), ..query(LEDGER, Filter::All) }))),
        ("global_count", is_misuse(&tx.global_count(LEDGER, Filter::All))),
        ("global_count with id In one", is_misuse(&tx.global_count(LEDGER, ids(&[id])))),
    ]
}

const SYSTEM_WRITES: [&str; 8] =
    ["insert", "update", "delete_where", "delete", "global_insert", "global_update", "global_delete", "delete_where with id In one"];

/// Makes `SYSTEM_WRITES[which]` on the system entity, aimed at the row `stored`.
fn system_write<'t, 'a, C: db_query::Connection>(tx: &mut ScopedTx<'t, 'a, C>, which: usize, stored: &Row) -> Result<u64, DbError> {
    let taken = [(L_NOTE, Value::Text("taken".to_string()))];
    let (new, old, id) = (fresh(stored, &taken)?, changed(stored, &taken)?, stored.id());
    match which {
        0 => tx.insert(&new).map(|_| 1),
        1 => tx.update(&old).map(|_| 1),
        2 => tx.delete_where(LEDGER, Filter::All),
        3 => tx.delete(LEDGER, id).map(u64::from),
        4 => tx.global_insert(&new).map(|_| 1),
        5 => tx.global_update(&old).map(|_| 1),
        6 => tx.global_delete(LEDGER, id).map(u64::from),
        _ => tx.delete_where(LEDGER, ids(&[id])),
    }
}

fn refs_and_views<B: Backend>(c: &mut Checks, backend: B) {
    let schema = ref_schema();
    let rule = ref_tenancy(&schema);
    let mut db = match Db::open(backend, schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => stop(&format!("open: {}", describe(&e))),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        stop(&format!("migrate: {}", describe(&e)));
    }
    let ana = TenantKey::of(&tenant(1, 10));
    let bo = TenantKey::of(&tenant(2, 20));
    // Global reference data is written outside any tenant (start-up seeding).
    let rates: Result<(i64, i64), DbError> = db.transaction(move |tx| {
        let def = Arc::clone(tx.schema().entity(RATE).expect("rate"));
        let mut a = Changeset::for_insert(&def);
        a.put(R_NAME, Value::Text("standard".to_string()));
        let one = tx.insert(&a.validate().map_err(DbError::Invalid)?)?;
        let mut b = Changeset::for_insert(&def);
        b.put(R_NAME, Value::Text("rush".to_string()));
        Ok((one, tx.insert(&b.validate().map_err(DbError::Invalid)?)?))
    });
    let (standard, rush) = match rates {
        Ok(r) => r,
        Err(e) => stop(&format!("rates: {}", describe(&e))),
    };
    let ana_client = match scoped_transaction(&mut db, &rule, &ana, move |tx| new_client(tx, "acme")) {
        Ok(id) => id,
        Err(e) => stop(&format!("ana's client: {}", describe(&e))),
    };
    let bo_client = match scoped_transaction(&mut db, &rule, &bo, move |tx| new_client(tx, "globex")) {
        Ok(id) => id,
        Err(e) => stop(&format!("bo's client: {}", describe(&e))),
    };

    // Insert: an owned Ref in the tenant and a global Ref are allowed; an owned Ref to another
    // tenant's row is refused like a missing row.
    let ok_insert: Result<i64, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let row = proj_row(tx, "site", ana_client, Some(standard))?;
        tx.insert(&row)
    });
    c.check("ref: an owned Ref in the tenant plus a global Ref insert", ok_insert.is_ok());
    let ana_proj = match ok_insert {
        Ok(id) => id,
        Err(_) => 0,
    };
    let cross: Result<i64, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let row = proj_row(tx, "sneak", bo_client, None)?;
        tx.insert(&row)
    });
    c.check("ref: insert with a Ref to another tenant's client is refused", is_not_found(&cross));

    // Update: moving the Ref to another tenant's client is refused; to another global rate is not.
    let stored: Result<Option<Row>, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| tx.get(PROJ, ana_proj));
    let stored = match stored {
        Ok(Some(r)) => r,
        _ => stop("ana's project"),
    };
    let s1 = stored.clone();
    let cross_update: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut cs = Changeset::for_update(&s1);
        cs.put(PR_CLIENT, Value::Int(bo_client));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("ref: update to another tenant's client is refused", is_not_found(&cross_update));
    let s2 = stored.clone();
    let global_update: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| {
        let mut cs = Changeset::for_update(&s2);
        cs.put(PR_RATE, Value::Int(rush));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("ref: update to another global rate is allowed", global_update.is_ok());
    let after: Result<Option<Row>, DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| tx.get(PROJ, ana_proj));
    c.check(
        "ref: the refused update left the client, the allowed one moved the rate",
        matches!(&after, Ok(Some(r)) if r.int(PR_CLIENT) == ana_client && r.int(PR_RATE) == rush),
    );

    // ScopedTx::within: the opener's own row and the tenant's rows commit in ONE transaction.
    let (r1, k1) = (Arc::clone(&rule), ana);
    let both: Result<(i64, i64), DbError> = db.transaction_with(move |tx| {
        let done = ledger_insert(tx, "job 1 done")?;
        let mut view = ScopedTx::within(tx, &r1, &k1);
        let row = proj_row(&view, "from a job", ana_client, None)?;
        let proj = view.insert(&row)?;
        Ok((done, proj))
    });
    c.check("within: the opener's row and the tenant's row commit together", both.is_ok());
    c.check("within: one ledger row and two projects of ana", count_all(&db, LEDGER) == 1 && count_all(&db, PROJ) == 2);
    let landed: Result<Option<Row>, DbError> = match &both {
        Ok((_, id)) => {
            let id = *id;
            scoped_transaction(&mut db, &rule, &ana, move |tx| tx.get(PROJ, id))
        }
        Err(_) => Ok(None),
    };
    c.check("within: the view put the tenant's account", matches!(&landed, Ok(Some(r)) if r.int(PR_ACCOUNT) == 10));

    // Through the view, every cross-tenant attempt is refused, and the refusal rolls the
    // opener's own statement back with it.
    let (r2, k2) = (Arc::clone(&rule), ana);
    let via_ref: Result<i64, DbError> = db.transaction_with(move |tx| {
        ledger_insert(tx, "job 2 done")?;
        let mut view = ScopedTx::within(tx, &r2, &k2);
        let row = proj_row(&view, "cross", bo_client, None)?;
        view.insert(&row)
    });
    c.check("within: a Ref to another tenant's client is refused", is_not_found(&via_ref));
    let bo_proj: Result<i64, DbError> = scoped_transaction(&mut db, &rule, &bo, move |tx| {
        let row = proj_row(tx, "bo's", bo_client, None)?;
        tx.insert(&row)
    });
    let bo_row: Result<Option<Row>, DbError> = match bo_proj {
        Ok(id) => scoped_transaction(&mut db, &rule, &bo, move |tx| tx.get(PROJ, id)),
        Err(e) => Err(e),
    };
    let bo_row = match bo_row {
        Ok(Some(r)) => r,
        _ => stop("bo's project"),
    };
    let (r3, k3) = (Arc::clone(&rule), ana);
    let via_update: Result<(), DbError> = db.transaction_with(move |tx| {
        ledger_insert(tx, "job 3 done")?;
        let mut view = ScopedTx::within(tx, &r3, &k3);
        let mut cs = Changeset::for_update(&bo_row);
        cs.put(PR_NAME, Value::Text("taken".to_string()));
        cs.put(PR_ACCOUNT, Value::Int(10));
        view.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("within: a direct write to another tenant's row is refused", is_not_found(&via_update));
    // A row with no Ref to an owned entity (bo's client): only the stored-row check stands
    // between ana and it, directly and through the view.
    let bo_client_row: Result<Option<Row>, DbError> = scoped_transaction(&mut db, &rule, &bo, move |tx| tx.get(CLIENT, bo_client));
    let bo_client_row = match bo_client_row {
        Ok(Some(r)) => r,
        _ => stop("bo's client"),
    };
    let take = |row: &Row| -> Result<db_schema::ValidRow, DbError> {
        let mut cs = Changeset::for_update(row);
        cs.put(C_NAME, Value::Text("taken".to_string()));
        cs.put(1, Value::Int(10));
        cs.validate().map_err(DbError::Invalid)
    };
    let taken_row = match take(&bo_client_row) {
        Ok(v) => v,
        Err(e) => stop(&format!("changeset: {}", describe(&e))),
    };
    let t1 = taken_row.clone();
    let direct_take: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| tx.update(&t1));
    c.check("update: another tenant's row without Refs is NotFound", is_not_found(&direct_take));
    let (r8, k8, t2) = (Arc::clone(&rule), ana, taken_row.clone());
    let view_take: Result<(), DbError> = db.transaction_with(move |tx| {
        ledger_insert(tx, "job 6 done")?;
        let mut view = ScopedTx::within(tx, &r8, &k8);
        view.update(&t2)
    });
    c.check("within: another tenant's row without Refs is NotFound", is_not_found(&view_take));
    let still_bo: Result<Option<Row>, DbError> = scoped_transaction(&mut db, &rule, &bo, move |tx| tx.get(CLIENT, bo_client));
    c.check("bo's client kept its name and account", matches!(&still_bo, Ok(Some(r)) if r.text(C_NAME) == "globex"));
    let (r4, k4) = (Arc::clone(&rule), ana);
    let via_delete: Result<u64, DbError> = db.transaction_with(move |tx| {
        let mut view = ScopedTx::within(tx, &r4, &k4);
        view.delete_where(PROJ, Filter::Cmp { col: Col::Field(PR_ACCOUNT), op: CmpOp::Eq, value: Value::Int(20) })
    });
    c.check("within: a delete aimed at another tenant removes nothing", matches!(via_delete, Ok(0)));
    let (r5, k5) = (Arc::clone(&rule), ana);
    let via_system: Result<i64, DbError> = db.transaction_with(move |tx| {
        let mut view = ScopedTx::within(tx, &r5, &k5);
        let def = Arc::clone(view.schema().entity(LEDGER).expect("ledger"));
        let mut l = Changeset::for_insert(&def);
        l.put(L_NOTE, Value::Text("through the view".to_string()));
        view.global_insert(&l.validate().map_err(DbError::Invalid)?)
    });
    c.check("within: a system table is refused through the view", is_misuse(&via_system));
    // The row that the opener sees is out of a tenant's reach.
    let row_id = match &both {
        Ok((done, _)) => *done,
        Err(_) => 0,
    };
    let keys = [("request", ana), ("job", job_key(1, 10))];
    for (from, key) in keys {
        for way in ["scoped_read", "scoped_transaction", "within"] {
            let answers: Result<Vec<(&'static str, bool)>, DbError> = match way {
                "scoped_read" => scoped_read(&db.reader(), &rule, &key, move |tx| Ok(system_reads(tx, row_id))),
                "scoped_transaction" => scoped_transaction(&mut db, &rule, &key, move |tx| Ok(system_reads(tx, row_id))),
                _ => {
                    let r = Arc::clone(&rule);
                    db.transaction_with(move |tx| Ok(system_reads(&mut ScopedTx::within(tx, &r, &key), row_id)))
                }
            };
            c.check(&format!("{} key, {}: the reads of a system entity ran", from, way), answers.is_ok());
            for (call, refused) in answers.unwrap_or_default() {
                c.check(&format!("{} key, {}: {} of a system entity is refused", from, way, call), refused);
            }
        }
    }
    // Each write twice, like the writes of `attempts`: the error returned, and the error kept and the
    // transaction committed.
    let mut entries = unscoped(&db.reader(), query(LEDGER, Filter::All));
    let entry = match entries.first() {
        Some(row) => row.clone(),
        None => stop("the opener's row"),
    };
    for (from, key) in keys {
        for way in ["scoped_transaction", "within"] {
            for (which, call) in SYSTEM_WRITES.iter().enumerate() {
                for commit in [false, true] {
                    let (r, e) = (Arc::clone(&rule), entry.clone());
                    let answer: Result<Result<u64, DbError>, DbError> = match (way, commit) {
                        ("within", true) => db.transaction_with(move |tx| Ok(system_write(&mut ScopedTx::within(tx, &r, &key), which, &e))),
                        ("within", false) => Ok(db.transaction_with(move |tx| system_write(&mut ScopedTx::within(tx, &r, &key), which, &e))),
                        (_, true) => scoped_transaction(&mut db, &rule, &key, move |tx| Ok(system_write(tx, which, &e))),
                        (_, false) => Ok(scoped_transaction(&mut db, &rule, &key, move |tx| system_write(tx, which, &e))),
                    };
                    let name = format!("{} key, {}: {} of a system entity is refused{}", from, way, call, if commit { ", then a commit" } else { "" });
                    c.check(&name, matches!(&answer, Ok(answer) if is_misuse(answer)));
                    let after = unscoped(&db.reader(), query(LEDGER, Filter::All));
                    c.check(&format!("{}: its rows are unchanged", name), same_rows(&after, &entries));
                    entries = after; // only when that failed: judge the next call by what is stored now
                }
            }
        }
    }
    c.check("within: each refusal rolled the opener's ledger row back", count_all(&db, LEDGER) == 1);
    c.check("within: bo's project is untouched", count_all(&db, PROJ) == 3);

    // A job: its tenant comes from the payload (JobAccount), the key is TenantKey::for_job, and
    // the same view applies the same rules.
    let wire = JobAccount::of(&tenant(1, 10)).to_wire();
    let job_key = match JobAccount::from_wire(wire) {
        Ok(j) => TenantKey::for_job(&j),
        Err(_) => panic!("job account"),
    };
    c.check("job: the key from the payload is the evidence's tenant", job_key.account() == ana.account());
    let (r6, k6) = (Arc::clone(&rule), job_key);
    let job_ok: Result<i64, DbError> = db.transaction_with(move |tx| {
        ledger_insert(tx, "job 4 done")?;
        let mut view = ScopedTx::within(tx, &r6, &k6);
        let row = proj_row(&view, "job's own", ana_client, Some(standard))?;
        view.insert(&row)
    });
    c.check("job: writes its tenant's row and its own record in one transaction", job_ok.is_ok() && count_all(&db, LEDGER) == 2);
    let (r7, k7) = (Arc::clone(&rule), job_key);
    let job_cross: Result<i64, DbError> = db.transaction_with(move |tx| {
        ledger_insert(tx, "job 5 done")?;
        let mut view = ScopedTx::within(tx, &r7, &k7);
        let row = proj_row(&view, "job's cross", bo_client, None)?;
        view.insert(&row)
    });
    c.check("job: a cross-tenant Ref is refused and its record rolled back", is_not_found(&job_cross) && count_all(&db, LEDGER) == 2);
    db.shutdown();
}

// ---- The same row id, from the other tenant -------------------------------------------------
//
// ana (account 10) owns two projects and two tasks. bo (account 20) knows their exact ids, and even
// holds copies of one of each. He tries to reach them, and a booking of hers, with the reads of
// `all_reads` and the writes of `attempts`, with the key of a request and with the key of a job, under a `Tenancy`
// from `Tenancy::new` and from `Tenancy::strict`. Reads go three ways (`scoped_read`,
// `scoped_transaction`, `ScopedTx::within`), writes the last two. After each write ana reads her rows
// again, and the whole database is read without a scope. A write that is refused with an error is also
// made by a caller that keeps the error and commits.
//
// The control: the same reads by ana must reach her rows, and so must the same deletes, and the
// updates and inserts that are legal for her. bo's own rows with a Ref must be accepted when the Ref
// names his row in the place of ana's. The `global_*` calls must reach the rows of the global entities
// where they are legal. Each such write is then rolled back. Otherwise a call that never does anything
// would pass.

/// The reads that `ScopedRead` and `ScopedTx` both have.
trait Look {
    fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError>;
    fn select(&mut self, query: Select) -> Result<Vec<Row>, DbError>;
    fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError>;
    fn global_get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError>;
    fn global_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError>;
    fn global_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError>;
}

impl<'t, 'a, C: db_query::Connection> Look for ScopedRead<'t, 'a, C> {
    fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        ScopedRead::get(self, entity, id)
    }
    fn select(&mut self, query: Select) -> Result<Vec<Row>, DbError> {
        ScopedRead::select(self, query)
    }
    fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        ScopedRead::count(self, entity, filter)
    }
    fn global_get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        ScopedRead::global_get(self, entity, id)
    }
    fn global_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
        ScopedRead::global_select(self, query)
    }
    fn global_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        ScopedRead::global_count(self, entity, filter)
    }
}

impl<'t, 'a, C: db_query::Connection> Look for ScopedTx<'t, 'a, C> {
    fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        ScopedTx::get(self, entity, id)
    }
    fn select(&mut self, query: Select) -> Result<Vec<Row>, DbError> {
        ScopedTx::select(self, query)
    }
    fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        ScopedTx::count(self, entity, filter)
    }
    fn global_get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        ScopedTx::global_get(self, entity, id)
    }
    fn global_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
        ScopedTx::global_select(self, query)
    }
    fn global_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        ScopedTx::global_count(self, entity, filter)
    }
}

/// The rows that the attempts name: ana's (account 10) and bo's (account 20).
#[derive(Clone)]
struct Known {
    project: Row,
    task: Row,
    booking: Row,
    audit: Row,
    bo_project: Row,
    bo_task: Row,
    bo_audit: Row,
    bo_booking: Row,
    /// An audit row, a booking of ana's and one of bo's, each with all its Refs Null.
    bare_audit: Row,
    bare_booking: Row,
    bo_bare_booking: Row,
    /// The ids of ana's other project and task.
    other_project: i64,
    other_task: i64,
    /// The id of a row of the global `rate_card`, and that row.
    rate: i64,
    rate_card: Row,
}

fn compare(col: Col, op: CmpOp, value: i64) -> Filter {
    Filter::Cmp { col, op, value: Value::Int(value) }
}

fn cmp(col: Col, value: i64) -> Filter {
    compare(col, CmpOp::Eq, value)
}

fn ids(list: &[i64]) -> Filter {
    Filter::In { col: Col::Id, values: list.iter().map(|id| Value::Int(*id)).collect() }
}

fn query(entity: usize, filter: Filter) -> Select {
    Select { entity, filter, order: vec![(Col::Id, db_query::Dir::Asc)], limit: None, offset: 0 }
}

/// Filters that match ana's row and no row of bo's (his ids are lower: his rows were made first), and
/// how many rows of ana's each matches. For select, count and delete_where alike.
fn filters(entity: usize, k: &Known) -> Vec<(&'static str, Filter, u64)> {
    let (id, bo_id, account, text) = if entity == PROJECT { (k.project.id(), k.bo_project.id(), P_ACCOUNT, NAME) } else { (k.task.id(), k.bo_task.id(), T_ACCOUNT, TITLE) };
    let mut out = vec![
        ("by id", cmp(Col::Id, id), 1),
        ("by id in a list", ids(&[id]), 1),
        ("by both ids in a list", ids(&[id, if entity == PROJECT { k.other_project } else { k.other_task }]), 2),
        ("the owner's account and the id", Filter::And(vec![cmp(Col::Field(account), 10), cmp(Col::Id, id)]), 1),
        ("the owner's account", cmp(Col::Field(account), 10), 2),
        ("everything but account 20", Filter::Not(Box::new(cmp(Col::Field(account), 20))), 2),
        ("name or title Eq the owner's", Filter::Cmp { col: Col::Field(text), op: CmpOp::Eq, value: Value::Text("ana's".to_string()) }, 1),
        ("id Ne bo's id", compare(Col::Id, CmpOp::Ne, bo_id), 2),
        ("id Gt the id before", compare(Col::Id, CmpOp::Gt, id - 1), 1),
        ("id Ge the id", compare(Col::Id, CmpOp::Ge, id), 1),
        ("account Lt 11", compare(Col::Field(account), CmpOp::Lt, 11), 2),
        ("account Le 10", compare(Col::Field(account), CmpOp::Le, 10), 2),
    ];
    if entity == TASK {
        out.push(("the owner's project", cmp(Col::Field(T_PROJECT), k.project.id()), 1));
        out.push(("hours IsNull", Filter::IsNull(Col::Field(T_HOURS)), 1));
        out.push(("done_on NotNull", Filter::NotNull(Col::Field(T_DONE_ON)), 1));
        out.push(("the id and hours IsNull", Filter::And(vec![cmp(Col::Id, id), Filter::IsNull(Col::Field(T_HOURS))]), 1));
        out.push(("the id and done_on NotNull", Filter::And(vec![cmp(Col::Id, id), Filter::NotNull(Col::Field(T_DONE_ON))]), 1));
    }
    out
}

/// One read of ana's rows: how many of them ana gets (`None`: the call is refused to everyone), and
/// what this caller got.
struct Seen {
    name: String,
    hers: Option<u64>,
    got: Result<u64, DbError>,
}

fn found(row: Option<Row>) -> u64 {
    row.into_iter().count() as u64
}

/// Every read of ana's rows, as whoever `tx` is scoped to. A select counts only ana's rows, because
/// bo's own may be among the answer; a count uses filters that match no row of bo's.
fn all_reads<T: Look>(tx: &mut T, k: &Known) -> Vec<Seen> {
    let mut out: Vec<Seen> = Vec::new();
    for (table, entity, account_field, text_field, row) in [("project", PROJECT, P_ACCOUNT, NAME, &k.project), ("task", TASK, T_ACCOUNT, TITLE, &k.task)] {
        let (id, bo_id) = (row.id(), if entity == PROJECT { k.bo_project.id() } else { k.bo_task.id() });
        out.push(Seen { name: format!("{} get by id", table), hers: Some(1), got: tx.get(entity, id).map(found) });

        let last_first = Select { entity, filter: Filter::All, order: vec![(Col::Id, db_query::Dir::Desc)], limit: Some(1), offset: 0 };
        let by_text = Select { entity, filter: Filter::All, order: vec![(Col::Field(text_field), db_query::Dir::Asc)], limit: None, offset: 0 };
        let mut selects = vec![
            ("everything or the id", query(entity, Filter::Or(vec![Filter::All, cmp(Col::Id, id)])), 2),
            ("the id and bo's id in a list", query(entity, ids(&[bo_id, id])), 1),
            ("id Lt the next id", query(entity, compare(Col::Id, CmpOp::Lt, id + 1)), 2),
            ("id Le the id", query(entity, compare(Col::Id, CmpOp::Le, id)), 2),
            ("by id, limit 1", Select { limit: Some(1), ..query(entity, cmp(Col::Id, id)) }, 1),
            ("everything, last id first, limit 1", last_first, 1),
            ("everything, limit 1, offset 1", Select { limit: Some(1), offset: 1, ..query(entity, Filter::All) }, 1),
            ("everything, no limit, offset 1", Select { offset: 1, ..query(entity, Filter::All) }, 1),
            ("everything, by name or title", by_text, 2),
        ];
        let mut counts = Vec::new();
        for (name, filter, hers) in filters(entity, k) {
            selects.push((name, query(entity, filter.clone()), hers));
            counts.push((name, filter, hers));
        }
        for (name, select, hers) in selects {
            let got = tx.select(select).map(|rows| rows.iter().filter(|r| r.id() == id || r.int(account_field) == 10).count() as u64);
            out.push(Seen { name: format!("{} select, {}", table, name), hers: Some(hers), got });
        }
        for (name, filter, hers) in counts {
            out.push(Seen { name: format!("{} count, {}", table, name), hers: Some(hers), got: tx.count(entity, filter) });
        }

    }
    out.push(Seen { name: "booking get by id".to_string(), hers: Some(1), got: tx.get(BOOKING, k.booking.id()).map(found) });
    out.push(Seen { name: "booking with Null Refs get by id".to_string(), hers: Some(1), got: tx.get(BOOKING, k.bare_booking.id()).map(found) });
    // The unscoped reads, which must refuse an owned entity (`grid` makes the other two of them).
    for (table, entity, id) in [("project", PROJECT, k.project.id()), ("task", TASK, k.task.id()), ("booking", BOOKING, k.booking.id())] {
        out.push(Seen { name: format!("{} global_get by id", table), hers: None, got: tx.global_get(entity, id).map(found) });
    }
    // The scoped reads, which must refuse a global entity.
    for (table, entity, id) in [("audit", AUDIT, k.audit.id()), ("rate_card", RATE_CARD, k.rate)] {
        out.push(Seen { name: format!("the global {}, scoped get", table), hers: None, got: tx.get(entity, id).map(found) });
        let limited = Select { limit: Some(1), ..query(entity, Filter::All) };
        out.push(Seen { name: format!("the global {}, scoped select, limit 1", table), hers: None, got: tx.select(limited).map(|rows| rows.len() as u64) });
        for (which, filter) in [("", Filter::All), (" by id", cmp(Col::Id, id)), (", id In one", ids(&[id]))] {
            out.push(Seen { name: format!("the global {}, scoped select{}", table, which), hers: None, got: tx.select(query(entity, filter.clone())).map(|rows| rows.len() as u64) });
            out.push(Seen { name: format!("the global {}, scoped count{}", table, which), hers: None, got: tx.count(entity, filter) });
        }
    }
    out
}

/// What a refused write must answer.
#[derive(Clone, Copy)]
enum Refused {
    /// `Ok(0)`: no row was in reach. The transaction commits.
    NoRow,
    NotFound,
    Misuse,
}

impl Refused {
    fn is(self, answer: &Result<u64, DbError>) -> bool {
        match self {
            Refused::NoRow => matches!(answer, Ok(0)),
            Refused::NotFound => is_not_found(answer),
            Refused::Misuse => is_misuse(answer),
        }
    }
}

const WRITES: [(&str, Refused); 25] = [
    ("update the project, keeping its account", Refused::NotFound),
    ("update the project, claiming it", Refused::NotFound),
    ("update the task, keeping its account", Refused::NotFound),
    ("update the task, claiming it", Refused::NotFound),
    ("update the task, claiming it for bo's project", Refused::NotFound),
    ("delete the project by id", Refused::NoRow),
    ("delete the task by id", Refused::NoRow),
    ("global_delete the project", Refused::Misuse),
    ("global_delete the task", Refused::Misuse),
    ("global_update the project", Refused::Misuse),
    ("global_update the task", Refused::Misuse),
    ("global_insert a project of the owner's account", Refused::Misuse),
    ("insert a project of the owner's account", Refused::NotFound),
    ("insert a task of the owner's account in the owner's project", Refused::NotFound),
    ("insert a task of the owner's account in bo's project", Refused::NotFound),
    ("insert bo's task with a Ref to the owner's project", Refused::NotFound),
    ("update bo's task, giving it to the owner's account", Refused::NotFound),
    ("update bo's project, giving it to the owner's account", Refused::NotFound),
    ("update bo's task with a Ref to the owner's project", Refused::NotFound),
    ("global_insert an audit row with a Ref to the owner's task", Refused::NotFound),
    ("global_update bo's audit row with a Ref to the owner's task", Refused::NotFound),
    ("global_update the owner's audit row, keeping its Ref to her task", Refused::NotFound),
    ("insert a booking of the owner's account with Refs to the owner's project", Refused::NotFound),
    ("insert a booking of the owner's account with Refs to bo's project", Refused::NotFound),
    ("update bo's booking, giving it to the owner's account", Refused::NotFound),
];

/// The writes of `WRITES` that ana may make with the same values: her own updates and inserts.
const LEGAL_FOR_OWNER: [usize; 6] = [0, 2, 12, 13, 21, 22];
/// The writes of `WRITES` that bo may make when the Ref names his own row.
const LEGAL_WITH_OWN_REF: [usize; 4] = [15, 18, 19, 20];

/// Where a booking of bo's names the owner's project.
const BOOKINGS: [&str; 4] = [
    "the owner's project as the second Ref, after one to bo's project",
    "the owner's project as the first Ref to a project, after one to a global row",
    "the owner's project as the last Ref, after two Null ones",
    "the owner's project as both Refs to a project",
];

#[derive(Clone)]
enum Call {
    /// The index in `WRITES`.
    Listed(usize),
    DeleteWhere(usize, Filter),
    /// The index in `BOOKINGS`.
    InsertBooking(usize),
    UpdateBooking(usize),
    /// The same on the booking whose stored Refs are Null, and a Ref to the task put in such an audit row.
    FillBooking(usize),
    FillAudit,
    /// A call that writes this row, and one that deletes by id.
    Put(Put, ValidRow),
    Remove { global: bool, entity: usize, id: i64 },
}

#[derive(Clone, Copy)]
enum Put {
    Insert,
    Update,
    GlobalInsert,
    GlobalUpdate,
}

/// The legal call that shows the attempt can work at all.
#[derive(Clone, Copy, PartialEq)]
enum Control {
    /// The same call by ana reaches at least one row.
    Owner,
    /// The same call by bo is accepted with his own row in the place of ana's.
    OwnRef,
    None,
}

#[derive(Clone)]
struct Attempt {
    name: String,
    expect: Refused,
    call: Call,
    control: Control,
}

/// Every write bo tries. A strict tenancy refuses every write to a global entity.
fn attempts(k: &Known, strict: bool) -> Vec<Attempt> {
    let mut out: Vec<Attempt> = Vec::new();
    for (which, (name, expect)) in WRITES.iter().enumerate() {
        let read_only = strict && name.starts_with("global_");
        let expect = if read_only { Refused::Misuse } else { *expect };
        let control = if read_only {
            Control::None
        } else if matches!(expect, Refused::NoRow) || LEGAL_FOR_OWNER.contains(&which) {
            Control::Owner
        } else if LEGAL_WITH_OWN_REF.contains(&which) {
            Control::OwnRef
        } else {
            Control::None
        };
        out.push(Attempt { name: name.to_string(), expect, call: Call::Listed(which), control });
    }
    for (shape, what) in BOOKINGS.iter().enumerate() {
        for (verb, call) in [("insert", Call::InsertBooking(shape)), ("update", Call::UpdateBooking(shape)), ("fill the Null Refs of", Call::FillBooking(shape))] {
            out.push(Attempt { name: format!("{} bo's booking, {}", verb, what), expect: Refused::NotFound, call, control: Control::OwnRef });
        }
    }
    for (table, entity) in [("project", PROJECT), ("task", TASK)] {
        for (name, filter, _) in filters(entity, k) {
            out.push(Attempt { name: format!("delete_where on {}, {}", table, name), expect: Refused::NoRow, call: Call::DeleteWhere(entity, filter), control: Control::Owner });
        }
    }
    let (expect, control) = if strict { (Refused::Misuse, Control::None) } else { (Refused::NotFound, Control::OwnRef) };
    out.push(Attempt { name: "global_update an audit row with a Null Ref to name the owner's task".to_string(), expect, call: Call::FillAudit, control });
    out.extend(more_attempts(k));
    if strict {
        out.extend(strict_attempts(k));
    }
    out
}

/// The attempts on the owner's booking, the rows that carry the id of a row of hers into an insert, the
/// `global_*` writes of owned rows, bo's own among them, and the scoped writes of global entities.
fn more_attempts(k: &Known) -> Vec<Attempt> {
    let row = |made: Result<ValidRow, DbError>| match made {
        Ok(row) => row,
        Err(e) => stop(&format!("a row for the attempts: {}", describe(&e))),
    };
    let taken = || Value::Text("taken".to_string());
    let (ten, twenty) = (Value::Int(10), Value::Int(20));
    let (hers, own) = (Value::Int(k.project.id()), Value::Int(k.bo_project.id()));
    let mut out: Vec<Attempt> = Vec::new();
    let mut add = |name: String, expect: Refused, call: Call, control: Control| out.push(Attempt { name, expect, call, control });

    let id = k.booking.id();
    let kept = row(changed(&k.booking, &[(B_NOTE, taken())]));
    let claimed = row(changed(&k.booking, &[(B_ACCOUNT, twenty.clone()), (B_FIRST, own.clone()), (B_SECOND, own.clone())]));
    add("update the booking, keeping its account".to_string(), Refused::NotFound, Call::Put(Put::Update, kept.clone()), Control::Owner);
    add("update the booking, claiming it for bo's project".to_string(), Refused::NotFound, Call::Put(Put::Update, claimed.clone()), Control::None);
    add("delete the booking by id".to_string(), Refused::NoRow, Call::Remove { global: false, entity: BOOKING, id }, Control::Owner);
    add("global_update the booking".to_string(), Refused::Misuse, Call::Put(Put::GlobalUpdate, kept), Control::None);
    add("global_delete the booking".to_string(), Refused::Misuse, Call::Remove { global: true, entity: BOOKING, id }, Control::None);

    // The same with Refs that are all Null, in the stored row, in the written row or in both.
    let no_refs = [(B_RATE, Value::Null), (B_FIRST, Value::Null), (B_SECOND, Value::Null)];
    let rate = Value::Int(k.rate);
    let own_refs = [(B_RATE, rate.clone()), (B_FIRST, own.clone()), (B_SECOND, own.clone())];
    let her_refs = [(B_RATE, rate), (B_FIRST, hers.clone()), (B_SECOND, hers.clone())];
    let booking = |stored: &Row, account: &Value, refs: &[(usize, Value)]| row(changed(stored, &[&[(B_ACCOUNT, account.clone())], refs].concat()));
    let (bare, bo_bare) = (&k.bare_booking, &k.bo_bare_booking);
    let bare_kept = row(changed(bare, &[(B_NOTE, taken())]));
    let bare_new = row(fresh(bare, &[(B_NOTE, taken()), (B_ACCOUNT, ten.clone())]));
    add("update the booking with Null Refs, keeping its account".to_string(), Refused::NotFound, Call::Put(Put::Update, bare_kept), Control::Owner);
    add("delete the booking with Null Refs by id".to_string(), Refused::NoRow, Call::Remove { global: false, entity: BOOKING, id: bare.id() }, Control::Owner);
    add("insert a booking of the owner's account with Null Refs".to_string(), Refused::NotFound, Call::Put(Put::Insert, bare_new), Control::Owner);
    for (name, made) in [
        ("update the booking with Null Refs, claiming it", booking(bare, &twenty, &[])),
        ("update the booking with Null Refs, claiming it for bo's project", booking(bare, &twenty, &own_refs)),
        ("update the booking, claiming it with Null Refs", booking(&k.booking, &twenty, &no_refs)),
        ("update bo's booking with Null Refs, giving it to the owner's account", booking(bo_bare, &ten, &[])),
        ("update bo's booking with Null Refs, giving it to the owner's account and project", booking(bo_bare, &ten, &her_refs)),
        ("update bo's booking, giving it to the owner's account with Null Refs", booking(&k.bo_booking, &ten, &no_refs)),
    ] {
        add(name.to_string(), Refused::NotFound, Call::Put(Put::Update, made), Control::None);
    }

    let copies = [
        ("project", &k.project, row(changed(&k.project, &[(NAME, taken()), (P_ACCOUNT, twenty.clone())]))),
        ("task", &k.task, row(changed(&k.task, &[(TITLE, taken()), (T_ACCOUNT, twenty), (T_PROJECT, own)]))),
        ("booking", &k.booking, claimed),
    ];
    for (table, hers, as_bo) in copies {
        let same = row(changed(hers, &[]));
        let new = row(fresh(hers, &hers.values().iter().cloned().enumerate().collect::<Vec<_>>()));
        add(format!("insert a {} of bo's account with the owner's row id", table), Refused::Misuse, Call::Put(Put::Insert, as_bo.clone()), Control::None);
        add(format!("insert a copy of the owner's {}, with its id", table), Refused::Misuse, Call::Put(Put::Insert, same.clone()), Control::None);
        add(format!("global_update the {}, claiming it", table), Refused::Misuse, Call::Put(Put::GlobalUpdate, as_bo.clone()), Control::None);
        add(format!("global_insert a {} like the owner's", table), Refused::Misuse, Call::Put(Put::GlobalInsert, new), Control::None);
        add(format!("global_insert a {} of bo's account with the owner's row id", table), Refused::Misuse, Call::Put(Put::GlobalInsert, as_bo), Control::None);
        add(format!("global_insert a copy of the owner's {}, with its id", table), Refused::Misuse, Call::Put(Put::GlobalInsert, same), Control::None);
    }
    let given_task = row(changed(&k.bo_task, &[(T_ACCOUNT, ten.clone()), (T_PROJECT, hers.clone())]));
    let given_booking = row(changed(&k.bo_booking, &[(B_ACCOUNT, ten.clone()), (B_FIRST, hers.clone()), (B_SECOND, hers)]));
    for (table, given) in [("task", given_task), ("booking", given_booking)] {
        add(format!("update bo's {}, giving it to the owner's account and project", table), Refused::NotFound, Call::Put(Put::Update, given), Control::None);
    }
    // bo's own rows: still refused, because the entity is owned.
    let his = [("project", PROJECT, &k.bo_project, P_ACCOUNT, NAME), ("task", TASK, &k.bo_task, T_ACCOUNT, TITLE), ("booking", BOOKING, &k.bo_booking, B_ACCOUNT, B_NOTE)];
    for (table, entity, stored, account, text) in his {
        let new = row(fresh(stored, &stored.values().iter().enumerate().map(|(f, v)| (f, if f == text { taken() } else { v.clone() })).collect::<Vec<_>>()));
        let kept = row(changed(stored, &[(text, taken())]));
        let given = row(changed(stored, &[(account, ten.clone())]));
        add(format!("global_insert a new {} of bo's account", table), Refused::Misuse, Call::Put(Put::GlobalInsert, new), Control::None);
        add(format!("global_insert a copy of bo's {}, with its id", table), Refused::Misuse, Call::Put(Put::GlobalInsert, kept.clone()), Control::None);
        add(format!("global_update bo's {}, keeping its account", table), Refused::Misuse, Call::Put(Put::GlobalUpdate, kept), Control::None);
        add(format!("global_update bo's {}, giving it to the owner's account", table), Refused::Misuse, Call::Put(Put::GlobalUpdate, given), Control::None);
        add(format!("global_delete bo's {}", table), Refused::Misuse, Call::Remove { global: true, entity, id: stored.id() }, Control::None);
    }
    for (table, entity, stored) in [("audit", AUDIT, &k.bo_audit), ("rate_card", RATE_CARD, &k.rate_card)] {
        let new = row(fresh(stored, &[(NOTE, taken())])); // NOTE is the text field of both
        add(format!("the global {}, scoped insert", table), Refused::Misuse, Call::Put(Put::Insert, new), Control::None);
        add(format!("the global {}, scoped update", table), Refused::Misuse, Call::Put(Put::Update, row(changed(stored, &[(NOTE, taken())]))), Control::None);
        add(format!("the global {}, scoped delete", table), Refused::Misuse, Call::Remove { global: false, entity, id: stored.id() }, Control::None);
        add(format!("the global {}, scoped delete_where", table), Refused::Misuse, Call::DeleteWhere(entity, Filter::All), Control::None);
        add(format!("the global {}, scoped delete_where, id In one", table), Refused::Misuse, Call::DeleteWhere(entity, ids(&[stored.id()])), Control::None);
    }
    let with_ref = row(fresh(&k.bo_audit, &[(NOTE, taken()), (A_TASK, Value::Int(k.bo_task.id()))]));
    add("the global audit, scoped insert with a Ref to bo's task".to_string(), Refused::Misuse, Call::Put(Put::Insert, with_ref), Control::None);
    add("the owner's audit row, scoped update".to_string(), Refused::Misuse, Call::Put(Put::Update, row(changed(&k.audit, &[(NOTE, taken())]))), Control::None);
    add("the owner's audit row, scoped delete".to_string(), Refused::Misuse, Call::Remove { global: false, entity: AUDIT, id: k.audit.id() }, Control::None);
    out
}

/// The writes of global entities, legal under `Tenancy::new`, that a strict tenancy refuses to everyone.
fn strict_attempts(k: &Known) -> Vec<Attempt> {
    let mut out: Vec<Attempt> = Vec::new();
    let rows = [
        ("bo's audit row", AUDIT, &k.bo_audit),
        ("the owner's audit row", AUDIT, &k.audit),
        ("the audit row with a Null Ref", AUDIT, &k.bare_audit),
        ("the rate card", RATE_CARD, &k.rate_card),
    ];
    for (what, entity, stored) in rows {
        // NOTE is the text field of both.
        let puts: Vec<(usize, Value)> = stored.values().iter().enumerate().map(|(f, v)| (f, if f == NOTE { Value::Text("taken".to_string()) } else { v.clone() })).collect();
        let (new, old) = match (fresh(stored, &puts), changed(stored, &puts)) {
            (Ok(new), Ok(old)) => (new, old),
            _ => stop("a row for the strict attempts"),
        };
        for (verb, call) in [
            ("global_insert a new row like", Call::Put(Put::GlobalInsert, new)),
            ("global_update", Call::Put(Put::GlobalUpdate, old)),
            ("global_delete", Call::Remove { global: true, entity, id: stored.id() }),
        ] {
            out.push(Attempt { name: format!("strict tenancy, {} {}", verb, what), expect: Refused::Misuse, call, control: Control::None });
        }
    }
    out
}

/// The reads of global entities, which every tenant may make, with whether each reached the rows.
fn global_reads<T: Look>(tx: &mut T, k: &Known) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for (table, entity, stored, all) in [("audit", AUDIT, &k.audit, 3), ("rate_card", RATE_CARD, &k.rate_card, 1)] {
        let id = stored.id();
        let selects = [(query(entity, cmp(Col::Id, id)), 1), (query(entity, Filter::All), all)];
        let counts = [(cmp(Col::Id, id), 1), (Filter::All, all as u64)];
        out.push((format!("global_get of the global {}", table), matches!(tx.global_get(entity, id), Ok(Some(row)) if row_eq(&row, stored))));
        out.push((format!("global_select of the global {}", table), selects.iter().all(|(q, n)| matches!(tx.global_select(q), Ok(rows) if rows.len() == *n && rows.iter().any(|r| row_eq(r, stored))))));
        out.push((format!("global_count of the global {}", table), counts.into_iter().all(|(filter, n)| matches!(tx.global_count(entity, filter), Ok(m) if m == n))));
    }
    out
}

const GLOBAL_WRITES: [&str; 3] = ["global_insert", "global_update", "global_delete"];

/// Makes `GLOBAL_WRITES[which]` where it is legal, and reads in the same transaction that it did it.
fn global_write_works<'t, 'a, C: db_query::Connection>(tx: &mut ScopedTx<'t, 'a, C>, which: usize, k: &Known) -> Result<bool, DbError> {
    let puts = [(NAME, Value::Text("night".to_string()))];
    let night = |row: Option<Row>| matches!(row, Some(row) if row.text(NAME) == "night");
    match which {
        0 => {
            let id = tx.global_insert(&fresh(&k.rate_card, &puts)?)?;
            Ok(id != k.rate && night(tx.global_get(RATE_CARD, id)?))
        }
        1 => {
            tx.global_update(&changed(&k.rate_card, &puts)?)?;
            Ok(night(tx.global_get(RATE_CARD, k.rate)?))
        }
        _ => {
            let id = k.bare_audit.id();
            Ok(tx.global_delete(AUDIT, id)? && tx.global_get(AUDIT, id)?.is_none() && tx.global_count(AUDIT, Filter::All)? == 2)
        }
    }
}

/// The Refs of `BOOKINGS[shape]`.
fn booking_refs(shape: usize, k: &Known) -> Vec<(usize, Value)> {
    let (hers, own, rate) = (Value::Int(k.project.id()), Value::Int(k.bo_project.id()), Value::Int(k.rate));
    let (rate, first, second) = match shape {
        0 => (rate, own, hers),
        1 => (rate, hers, own),
        2 => (Value::Null, Value::Null, hers),
        _ => (rate, hers.clone(), hers),
    };
    vec![(B_RATE, rate), (B_FIRST, first), (B_SECOND, second)]
}

fn changed(row: &Row, puts: &[(usize, Value)]) -> Result<ValidRow, DbError> {
    let mut cs = Changeset::for_update(row);
    for (field, value) in puts {
        cs.put(*field, value.clone());
    }
    cs.validate().map_err(DbError::Invalid)
}

fn fresh(like: &Row, puts: &[(usize, Value)]) -> Result<ValidRow, DbError> {
    let mut cs = Changeset::for_insert(like.def());
    for (field, value) in puts {
        cs.put(*field, value.clone());
    }
    cs.validate().map_err(DbError::Invalid)
}

/// Makes one attempt, as whoever `tx` is scoped to; the number of rows it says it reached.
fn write<'t, 'a, C: db_query::Connection>(tx: &mut ScopedTx<'t, 'a, C>, call: &Call, k: &Known) -> Result<u64, DbError> {
    let which = match call {
        Call::Listed(which) => *which,
        Call::DeleteWhere(entity, filter) => return tx.delete_where(*entity, filter.clone()),
        Call::InsertBooking(shape) => {
            let mut puts = booking_refs(*shape, k);
            puts.push((B_NOTE, Value::Text("taken".to_string())));
            puts.push((B_ACCOUNT, Value::Int(20)));
            return tx.insert(&fresh(&k.bo_booking, &puts)?).map(|_| 1);
        }
        Call::UpdateBooking(shape) => return tx.update(&changed(&k.bo_booking, &booking_refs(*shape, k))?).map(|_| 1),
        Call::FillBooking(shape) => return tx.update(&changed(&k.bo_bare_booking, &booking_refs(*shape, k))?).map(|_| 1),
        Call::FillAudit => return tx.global_update(&changed(&k.bare_audit, &[(A_TASK, Value::Int(k.task.id()))])?).map(|_| 1),
        Call::Put(Put::Insert, row) => return tx.insert(row).map(|_| 1),
        Call::Put(Put::Update, row) => return tx.update(row).map(|_| 1),
        Call::Put(Put::GlobalInsert, row) => return tx.global_insert(row).map(|_| 1),
        Call::Put(Put::GlobalUpdate, row) => return tx.global_update(row).map(|_| 1),
        Call::Remove { global: false, entity, id } => return tx.delete(*entity, *id).map(u64::from),
        Call::Remove { global: true, entity, id } => return tx.global_delete(*entity, *id).map(u64::from),
    };
    let (project, task) = (k.project.id(), k.task.id());
    let taken = || Value::Text("taken".to_string());
    let booking = |project: i64| [(B_NOTE, taken()), (B_ACCOUNT, Value::Int(10)), (B_RATE, Value::Int(k.rate)), (B_FIRST, Value::Int(project)), (B_SECOND, Value::Int(project))];
    let done = |r: Result<(), DbError>| r.map(|_| 1);
    match which {
        0 => done(tx.update(&changed(&k.project, &[(NAME, taken())])?)),
        1 => done(tx.update(&changed(&k.project, &[(NAME, taken()), (P_ACCOUNT, Value::Int(20))])?)),
        2 => done(tx.update(&changed(&k.task, &[(TITLE, taken())])?)),
        3 => done(tx.update(&changed(&k.task, &[(TITLE, taken()), (T_ACCOUNT, Value::Int(20))])?)),
        4 => done(tx.update(&changed(&k.task, &[(T_ACCOUNT, Value::Int(20)), (T_PROJECT, Value::Int(k.bo_project.id()))])?)),
        5 => tx.delete(PROJECT, project).map(u64::from),
        6 => tx.delete(TASK, task).map(u64::from),
        7 => tx.global_delete(PROJECT, project).map(u64::from),
        8 => tx.global_delete(TASK, task).map(u64::from),
        9 => done(tx.global_update(&changed(&k.project, &[(NAME, taken())])?)),
        10 => done(tx.global_update(&changed(&k.task, &[(TITLE, taken())])?)),
        11 => tx.global_insert(&fresh(&k.project, &[(NAME, taken()), (P_ACCOUNT, Value::Int(10))])?).map(|_| 1),
        12 => tx.insert(&fresh(&k.project, &[(NAME, taken()), (P_ACCOUNT, Value::Int(10))])?).map(|_| 1),
        13 => tx.insert(&fresh(&k.task, &[(TITLE, taken()), (T_ACCOUNT, Value::Int(10)), (T_PROJECT, Value::Int(project))])?).map(|_| 1),
        14 => tx.insert(&fresh(&k.task, &[(TITLE, taken()), (T_ACCOUNT, Value::Int(10)), (T_PROJECT, Value::Int(k.bo_project.id()))])?).map(|_| 1),
        15 => tx.insert(&fresh(&k.task, &[(TITLE, taken()), (T_ACCOUNT, Value::Int(20)), (T_PROJECT, Value::Int(project))])?).map(|_| 1),
        16 => done(tx.update(&changed(&k.bo_task, &[(T_ACCOUNT, Value::Int(10))])?)),
        17 => done(tx.update(&changed(&k.bo_project, &[(P_ACCOUNT, Value::Int(10))])?)),
        18 => done(tx.update(&changed(&k.bo_task, &[(T_PROJECT, Value::Int(project))])?)),
        19 => tx.global_insert(&fresh(&k.bo_audit, &[(NOTE, taken()), (A_TASK, Value::Int(task))])?).map(|_| 1),
        20 => done(tx.global_update(&changed(&k.bo_audit, &[(A_TASK, Value::Int(task))])?)),
        21 => done(tx.global_update(&changed(&k.audit, &[(NOTE, taken())])?)),
        22 => tx.insert(&fresh(&k.bo_booking, &booking(project))?).map(|_| 1),
        23 => tx.insert(&fresh(&k.bo_booking, &booking(k.bo_project.id()))?).map(|_| 1),
        24 => done(tx.update(&changed(&k.bo_booking, &[(B_ACCOUNT, Value::Int(10))])?)),
        _ => Err(DbError::Misuse("no such attempt".to_string())),
    }
}

/// `row` with Null in `fields`.
fn with_nulls(row: &Row, fields: &[usize]) -> Row {
    let values = row.values().iter().enumerate().map(|(f, v)| if fields.contains(&f) { Value::Null } else { v.clone() }).collect();
    match row_check(row.def(), row.id(), values) {
        Ok(row) => row,
        Err(_) => panic!("the fields are nullable"),
    }
}

/// Every row of the database, read without any scope.
fn whole<B: Backend>(reader: &DbReader<B>, entities: usize) -> Vec<Row> {
    let all = reader.read(move |tx| {
        let mut rows = Vec::new();
        for entity in 0..entities {
            rows.extend(tx.select(&query(entity, Filter::All))?);
        }
        Ok(rows)
    });
    match all {
        Ok(rows) => rows,
        Err(e) => stop(&format!("whole database: {}", describe(&e))),
    }
}

fn same_rows(a: &[Row], b: &[Row]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.def().name == y.def().name && row_eq(x, y))
}

/// ana still reads exactly these rows by their ids.
fn still_hers<B: Backend>(db: &Db<B>, rule: &Arc<Tenancy>, ana: &TenantKey, rows: &[(usize, Row)]) -> bool {
    rows.iter().all(|(entity, row)| {
        let (entity, id) = (*entity, row.id());
        matches!(scoped_read(&db.reader(), rule, ana, move |tx| tx.get(entity, id)), Ok(Some(now)) if row_eq(&now, row))
    })
}

/// What a transaction did before it was rolled back on purpose.
enum Undone {
    Db(DbError),
    Did(u64),
}

impl From<DbError> for Undone {
    fn from(e: DbError) -> Undone {
        Undone::Db(e)
    }
}

impl TxError for Undone {
    fn database(&self) -> Option<&DbError> {
        match self {
            Undone::Db(e) => Some(e),
            Undone::Did(_) => None,
        }
    }
}

fn read_as<B: Backend>(db: &mut Db<B>, rule: &Arc<Tenancy>, key: &TenantKey, way: &str, k: &Known) -> Result<Vec<Seen>, DbError> {
    let k = k.clone();
    match way {
        "scoped_read" => scoped_read(&db.reader(), rule, key, move |tx| Ok(all_reads(tx, &k))),
        "scoped_transaction" => scoped_transaction(db, rule, key, move |tx| Ok::<_, DbError>(all_reads(tx, &k))),
        _ => {
            let (r, key) = (Arc::clone(rule), *key);
            db.transaction_with(move |tx| Ok::<_, DbError>(all_reads(&mut ScopedTx::within(tx, &r, &key), &k)))
        }
    }
}

fn write_as<B: Backend>(db: &mut Db<B>, rule: &Arc<Tenancy>, key: &TenantKey, way: &str, call: &Call, k: &Known) -> Result<u64, DbError> {
    let (call, k) = (call.clone(), k.clone());
    if way == "within" {
        let (r, key) = (Arc::clone(rule), *key);
        db.transaction_with(move |tx| write(&mut ScopedTx::within(tx, &r, &key), &call, &k))
    } else {
        scoped_transaction(db, rule, key, move |tx| write(tx, &call, &k))
    }
}

/// The same by a caller that keeps the refusal and commits, so that a write made before the refusal
/// would stay.
fn write_and_commit<B: Backend>(db: &mut Db<B>, rule: &Arc<Tenancy>, key: &TenantKey, way: &str, call: &Call, k: &Known) -> Result<Result<u64, DbError>, DbError> {
    let (call, k) = (call.clone(), k.clone());
    if way == "within" {
        let (r, key) = (Arc::clone(rule), *key);
        db.transaction_with(move |tx| Ok::<_, DbError>(write(&mut ScopedTx::within(tx, &r, &key), &call, &k)))
    } else {
        scoped_transaction(db, rule, key, move |tx| Ok::<_, DbError>(write(tx, &call, &k)))
    }
}

/// `write_as`, rolled back at the end.
fn write_and_undo<B: Backend>(db: &mut Db<B>, rule: &Arc<Tenancy>, key: &TenantKey, way: &str, call: &Call, k: &Known) -> Result<u64, DbError> {
    let (call, k) = (call.clone(), k.clone());
    let undone: Result<(), Undone> = if way == "within" {
        let (r, key) = (Arc::clone(rule), *key);
        db.transaction_with(move |tx| Err(Undone::Did(write(&mut ScopedTx::within(tx, &r, &key), &call, &k)?)))
    } else {
        scoped_transaction(db, rule, key, move |tx| Err(Undone::Did(write(tx, &call, &k)?)))
    };
    match undone {
        Err(Undone::Did(n)) => Ok(n),
        Err(Undone::Db(e)) => Err(e),
        Ok(()) => Err(DbError::Misuse("the transaction was not rolled back".to_string())),
    }
}

// ---- The grid: every filter form on every column ----------------------------------------------
//
// For each owned entity: each comparison, `In`, `IsNull` and `NotNull` on the id and on each field, the
// filters made of others, and the shapes of order, limit and offset. Each tenant makes each call with each key. What
// it must get is taken from a read without a scope: the rows that the same filter matches there, less
// those of the other tenant. A case where the other tenant has no such row is left out, because it
// could not fail; `grid_complete` checks that each form on each column is left for one of the two.

const OWNED: [(usize, usize); 3] = [(PROJECT, P_ACCOUNT), (TASK, T_ACCOUNT), (BOOKING, B_ACCOUNT)];

const OPS: [(&str, CmpOp); 6] = [("Eq", CmpOp::Eq), ("Ne", CmpOp::Ne), ("Lt", CmpOp::Lt), ("Le", CmpOp::Le), ("Gt", CmpOp::Gt), ("Ge", CmpOp::Ge)];

#[derive(Clone)]
struct Case {
    /// Such as `hours Eq`.
    name: String,
    filter: Filter,
    /// The caller's own rows that the filter matches, by id.
    own: Vec<i64>,
}

/// The cases of one entity and one caller.
#[derive(Clone)]
struct Lot {
    entity: usize,
    table: String,
    cases: Vec<Case>,
    orders: Vec<(String, Vec<(Col, Dir)>)>,
}

fn def_of<B: Backend>(reader: &DbReader<B>, entity: usize) -> Arc<EntityDef> {
    match unscoped(reader, query(entity, Filter::All)).first() {
        Some(row) => Arc::clone(row.def()),
        None => stop("the grid has no rows"),
    }
}

fn unscoped<B: Backend>(reader: &DbReader<B>, query: Select) -> Vec<Row> {
    match reader.read(move |tx| tx.select(&query)) {
        Ok(rows) => rows,
        Err(e) => stop(&format!("a read without a scope: {}", describe(&e))),
    }
}

/// The id and the fields of an entity, each with its name.
fn columns(def: &EntityDef) -> Vec<(String, Col)> {
    let mut out = vec![("id".to_string(), Col::Id)];
    out.extend(def.fields.iter().enumerate().map(|(f, d)| (d.name.clone(), Col::Field(f))));
    out
}

/// The values stored in `col`; for integers also the numbers next to them, for texts also one that no
/// row has.
fn values_near(rows: &[Row], col: &Col) -> Vec<Value> {
    let (mut ints, mut texts): (Vec<i64>, Vec<String>) = (Vec::new(), Vec::new());
    for row in rows {
        let value = match col {
            Col::Id => Some(Value::Int(row.id())),
            Col::Field(f) => row.get(*f).cloned(),
        };
        match value {
            Some(Value::Int(n)) => ints.extend([n, n - 1, n + 1]),
            Some(Value::Text(t)) => texts.push(t),
            _ => {}
        }
    }
    ints.sort_unstable();
    ints.dedup();
    if !texts.is_empty() {
        texts.push("no row has this".to_string());
    }
    texts.sort();
    texts.dedup();
    ints.into_iter().map(Value::Int).chain(texts.into_iter().map(Value::Text)).collect()
}

/// The filters of the grid for the caller with this account. Of the values that a form could take, it
/// takes the one that matches the most rows of the other tenant.
fn grid_cases<B: Backend>(reader: &DbReader<B>, entity: usize, account_field: usize, account: i64) -> Vec<Case> {
    let rows = unscoped(reader, query(entity, Filter::All));
    let def = def_of(reader, entity);
    let mut out: Vec<Case> = Vec::new();
    let mut add = |name: String, choices: Vec<Filter>| {
        let mut best: Option<(usize, Case)> = None;
        for filter in choices {
            let (own, others): (Vec<Row>, Vec<Row>) = unscoped(reader, query(entity, filter.clone())).into_iter().partition(|r| r.int(account_field) == account);
            if others.len() > best.as_ref().map(|(n, _)| *n).unwrap_or(0) {
                best = Some((others.len(), Case { name: name.clone(), filter, own: own.iter().map(|r| r.id()).collect() }));
            }
        }
        out.extend(best.map(|(_, case)| case));
    };
    for (name, col) in columns(&def) {
        let values = values_near(&rows, &col);
        for (op_name, op) in OPS {
            add(format!("{} {}", name, op_name), values.iter().map(|v| Filter::Cmp { col: col.clone(), op, value: v.clone() }).collect());
        }
        add(format!("{} In one", name), values.iter().map(|v| Filter::In { col: col.clone(), values: vec![v.clone()] }).collect());
        let pairs = values.iter().enumerate().flat_map(|(i, a)| values[i + 1..].iter().map(move |b| vec![a.clone(), b.clone()]));
        add(format!("{} In two", name), pairs.map(|pair| Filter::In { col: col.clone(), values: pair }).collect());
        add(format!("{} In many", name), vec![Filter::In { col: col.clone(), values }]);
        add(format!("{} IsNull", name), vec![Filter::IsNull(col.clone())]);
        add(format!("{} NotNull", name), vec![Filter::NotNull(col)]);
    }
    let his = |r: &&Row| r.int(account_field) == account;
    let own_ids: Vec<i64> = rows.iter().filter(his).map(|r| r.id()).collect();
    let (id, other) = match rows.iter().find(|r| !his(r)) {
        Some(row) => (cmp(Col::Id, row.id()), cmp(Col::Field(account_field), row.int(account_field))),
        None => stop("the grid has no row of the other tenant"),
    };
    let mine = cmp(Col::Field(account_field), account);
    let not = |f: Filter| Filter::Not(Box::new(f));
    let made = [
        ("All", Filter::All),
        ("Not the caller's account", not(mine.clone())),
        ("Not the caller's ids", not(ids(&own_ids))),
        ("And of one", Filter::And(vec![id.clone()])),
        ("And of two", Filter::And(vec![other.clone(), id.clone()])),
        ("And of three", Filter::And(vec![other.clone(), id.clone(), Filter::NotNull(Col::Id)])),
        ("Or of one", Filter::Or(vec![id.clone()])),
        ("Or of two", Filter::Or(vec![mine.clone(), id.clone()])),
        ("Or of two with All", Filter::Or(vec![Filter::All, id.clone()])),
        ("Or of three", Filter::Or(vec![mine.clone(), id.clone(), other.clone()])),
        ("And of an Or and a Not", Filter::And(vec![Filter::Or(vec![id.clone(), other.clone()]), not(mine.clone())])),
        ("Or of an And and a Not", Filter::Or(vec![Filter::And(vec![other, id]), not(mine)])),
    ];
    for (name, filter) in made {
        add(name.to_string(), vec![filter]);
    }
    out
}

/// No order, each column up and down, and orders by two and by three columns.
fn grid_orders<B: Backend>(reader: &DbReader<B>, entity: usize) -> Vec<(String, Vec<(Col, Dir)>)> {
    let columns = columns(&def_of(reader, entity));
    let mut out = vec![("no order".to_string(), Vec::new())];
    for (name, col) in columns.iter() {
        out.push((format!("order by {} Asc", name), vec![(col.clone(), Dir::Asc)]));
        out.push((format!("order by {} Desc", name), vec![(col.clone(), Dir::Desc)]));
    }
    let at = |i: usize| columns[i].1.clone();
    out.push(("order by two columns".to_string(), vec![(at(2), Dir::Asc), (at(0), Dir::Desc)]));
    out.push(("order by three columns".to_string(), vec![(at(2), Dir::Desc), (at(1), Dir::Asc), (at(0), Dir::Asc)]));
    out
}

const WINDOWS: [(&str, Option<u64>, u64); 5] = [("no limit", None, 0), ("limit 1", Some(1), 0), ("limit 2", Some(2), 0), ("offset 1", None, 1), ("limit 1, offset 1", Some(1), 1)];

/// The answer has only rows of `own`, and as many as the limit and the offset leave of them.
fn only_own(got: &Result<Vec<Row>, DbError>, own: &[i64], limit: Option<u64>, offset: u64) -> bool {
    let left = (own.len() as u64).saturating_sub(offset);
    let mut got: Vec<i64> = match got {
        Ok(rows) => rows.iter().map(|r| r.id()).collect(),
        Err(_) => return false,
    };
    got.sort_unstable();
    got.dedup();
    got.len() as u64 == limit.map(|n| n.min(left)).unwrap_or(left) && got.iter().all(|id| own.contains(id))
}

/// Each case and each order as a read, with whether the answer was right. `global_select` and
/// `global_count` must refuse all of them.
fn grid_reads<T: Look>(tx: &mut T, lots: &[Lot]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for Lot { entity, table, cases, orders } in lots {
        let entity = *entity;
        for case in cases {
            // With each limit and offset, in the order of the id; and in other orders.
            let mut shapes: Vec<(Vec<(Col, Dir)>, Option<u64>, u64)> = WINDOWS.iter().map(|(_, limit, offset)| (vec![(Col::Id, Dir::Asc)], *limit, *offset)).collect();
            shapes.push((Vec::new(), None, 0));
            shapes.push((vec![(Col::Id, Dir::Desc)], Some(1), 0));
            shapes.push((vec![(Col::Field(0), Dir::Asc), (Col::Id, Dir::Desc)], None, 0));
            let (mut select, mut global) = (true, true);
            for (order, limit, offset) in shapes {
                let q = Select { entity, filter: case.filter.clone(), order, limit, offset };
                global = global && is_misuse(&tx.global_select(&q));
                select = select && only_own(&tx.select(q), &case.own, limit, offset);
            }
            out.push((format!("{} select, {}", table, case.name), select));
            out.push((format!("{} count, {}", table, case.name), matches!(tx.count(entity, case.filter.clone()), Ok(n) if n == case.own.len() as u64)));
            out.push((format!("{} global_select, {}", table, case.name), global));
            out.push((format!("{} global_count, {}", table, case.name), is_misuse(&tx.global_count(entity, case.filter.clone()))));
        }
        for (order_name, order) in orders {
            for (window, limit, offset) in WINDOWS {
                let (mut select, mut global) = (true, true);
                for case in cases.iter().filter(|c| ["All", "id Eq"].contains(&c.name.as_str())) {
                    let q = Select { entity, filter: case.filter.clone(), order: order.clone(), limit, offset };
                    global = global && is_misuse(&tx.global_select(&q));
                    select = select && only_own(&tx.select(q), &case.own, limit, offset);
                }
                out.push((format!("{} select, {}, {}", table, order_name, window), select));
                out.push((format!("{} global_select, {}, {}", table, order_name, window), global));
            }
        }
    }
    out
}

/// Deletes by the case's filter through `ScopedTx::within`, reads the whole database in the same
/// transaction without a scope, and rolls back: only the caller's rows went, and as many as it said.
fn grid_delete_keeps_others<B: Backend>(db: &mut Db<B>, rule: &Arc<Tenancy>, key: &TenantKey, account: i64, entity: usize, case: &Case, before: &[Row]) -> bool {
    let (rule, key, case, before) = (Arc::clone(rule), *key, case.clone(), before.to_vec());
    let undone: Result<(), Undone> = db.transaction_with(move |tx| {
        let said = ScopedTx::within(tx, &rule, &key).delete_where(entity, case.filter.clone())?;
        let mut kept = said == case.own.len() as u64;
        for (owned, account_field) in OWNED {
            let now = tx.select(&query(owned, Filter::All))?;
            let table = tx.schema().entity(owned).map(|d| d.name.clone()).unwrap_or_default();
            kept = kept && before.iter().filter(|r| r.def().name == table && r.int(account_field) != account).all(|r| now.iter().any(|n| row_eq(n, r)));
            kept = kept && (owned != entity || case.own.iter().all(|id| now.iter().all(|n| n.id() != *id)));
        }
        Err(Undone::Did(u64::from(kept)))
    });
    matches!(undone, Err(Undone::Did(1)))
}

/// Each form on each column is a case of one of the two tenants; `IsNull` only on a nullable field.
fn grid_complete(def: &EntityDef, by: &[Vec<Case>]) -> bool {
    let forms = ["Eq", "Ne", "Lt", "Le", "Gt", "Ge", "In one", "In two", "In many", "NotNull", "IsNull"];
    columns(def).iter().all(|(column, col)| {
        let nullable = matches!(col, Col::Field(f) if def.fields[*f].nullable);
        forms.iter().filter(|form| nullable || **form != "IsNull").all(|form| {
            let wanted = format!("{} {}", column, form);
            by.iter().any(|cases| cases.iter().any(|case| case.name == wanted))
        })
    })
}

/// The key a job of this tenant runs with, made from its payload.
fn job_key(principal: u64, account: u64) -> TenantKey {
    match JobAccount::from_wire(JobAccount::of(&tenant(principal, account)).to_wire()) {
        Ok(job) => TenantKey::for_job(&job),
        Err(_) => panic!("job account"),
    }
}

fn same_row_id<B: Backend>(c: &mut Checks, backend: B, strict: bool) {
    let schema = same_row_schema();
    let rule = if strict {
        match Tenancy::strict(&schema).owned("project", "account").owned("task", "account").global("audit").global("rate_card").owned("booking", "account").finish() {
            Ok(t) => Arc::new(t),
            Err(e) => panic!("strict tenancy: {}", e),
        }
    } else {
        match Tenancy::new(&schema, &[owned_by("project", "account"), owned_by("task", "account"), owned_by("booking", "account")]) {
            Ok(t) => Arc::new(t),
            Err(issues) => panic!("tenancy: {}", issues.join("; ")),
        }
    };
    let mut db = match Db::open(backend, schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => stop(&format!("open: {}", describe(&e))),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        stop(&format!("migrate: {}", describe(&e)));
    }
    let ana = TenantKey::of(&tenant(1, 10));
    let bo = TenantKey::of(&tenant(2, 20));

    // A project, a task and an audit row of each, bo's first; ana has another project and task. Then an
    // audit row without a Ref, and two bookings of each, one of them without Refs.
    let mut made: Vec<Row> = Vec::new();
    for (key, name, hours, done_on) in [(&bo, "bo's", Some(5), None), (&ana, "ana's other", Some(3), None), (&ana, "ana's", None, Some(7))] {
        let or_null = |n: Option<i64>| match n {
            Some(n) => Value::Int(n),
            None => Value::Null,
        };
        let (hours, done_on) = (or_null(hours), or_null(done_on));
        let two: Result<Vec<Row>, DbError> = scoped_transaction(&mut db, &rule, key, move |tx| {
            let mut p = tx.new_row(PROJECT)?;
            p.put(NAME, Value::Text(name.to_string()));
            let project = tx.insert(&p.validate().map_err(DbError::Invalid)?)?;
            let mut t = tx.new_row(TASK)?;
            t.put(TITLE, Value::Text(name.to_string()));
            t.put(T_PROJECT, Value::Int(project));
            t.put(T_HOURS, hours.clone());
            t.put(T_DONE_ON, done_on.clone());
            let task = tx.insert(&t.validate().map_err(DbError::Invalid)?)?;
            match (tx.get(PROJECT, project)?, tx.get(TASK, task)?) {
                (Some(p), Some(t)) => Ok(vec![p, t]),
                _ => Err(DbError::NotFound),
            }
        });
        match two {
            Ok(two) => made.extend(two),
            Err(e) => stop(&format!("{} rows: {}", name, describe(&e))),
        }
    }
    // A strict tenancy cannot write a global entity, so the audit rows and the rate are written without a scope.
    let (bo_task, ana_task) = (made[1].id(), made[5].id());
    let audits: Result<Vec<Row>, DbError> = db.transaction(move |tx| {
        let def = Arc::clone(tx.schema().entity(AUDIT).expect("audit"));
        for (note, task) in [("bo's", Value::Int(bo_task)), ("ana's", Value::Int(ana_task)), ("nobody's", Value::Null)] {
            let mut a = Changeset::for_insert(&def);
            a.put(NOTE, Value::Text(note.to_string()));
            a.put(A_TASK, task);
            tx.insert(&a.validate().map_err(DbError::Invalid)?)?;
        }
        tx.select(&query(AUDIT, Filter::All))
    });
    let audits = match audits {
        Ok(rows) if rows.len() == 3 => rows,
        _ => stop("audit rows"),
    };
    let rate: Result<Option<Row>, DbError> = db.transaction(move |tx| {
        let mut r = Changeset::for_insert(tx.schema().entity(RATE_CARD).expect("rate_card"));
        r.put(NAME, Value::Text("standard".to_string()));
        let id = tx.insert(&r.validate().map_err(DbError::Invalid)?)?;
        tx.get(RATE_CARD, id)
    });
    let rate_card = match rate {
        Ok(Some(row)) => row,
        _ => stop("rate"),
    };
    let rate = rate_card.id();
    let mut bookings: Vec<Row> = Vec::new();
    for (key, project) in [(&bo, Some(made[0].id())), (&ana, Some(made[4].id())), (&ana, None), (&bo, None)] {
        let one: Result<Option<Row>, DbError> = scoped_transaction(&mut db, &rule, key, move |tx| {
            let mut b = tx.new_row(BOOKING)?;
            b.put(B_NOTE, Value::Text(if project.is_some() { "first" } else { "second" }.to_string()));
            if let Some(project) = project {
                b.put(B_RATE, Value::Int(rate));
                b.put(B_FIRST, Value::Int(project));
                b.put(B_SECOND, Value::Int(project));
            }
            let id = tx.insert(&b.validate().map_err(DbError::Invalid)?)?;
            tx.get(BOOKING, id)
        });
        match one {
            Ok(Some(row)) => bookings.push(row),
            _ => stop("booking"),
        }
    }
    let known = Known {
        project: made[4].clone(),
        task: made[5].clone(),
        booking: bookings[1].clone(),
        audit: audits[1].clone(),
        bo_project: made[0].clone(),
        bo_task: made[1].clone(),
        bo_audit: audits[0].clone(),
        bo_booking: bookings[0].clone(),
        bare_audit: audits[2].clone(),
        bare_booking: bookings[2].clone(),
        bo_bare_booking: bookings[3].clone(),
        other_project: made[2].id(),
        other_task: made[3].id(),
        rate,
        rate_card,
    };
    let mut hers = [(PROJECT, made[2].clone()), (TASK, made[3].clone()), (PROJECT, known.project.clone()), (TASK, known.task.clone()), (BOOKING, bookings[1].clone()), (BOOKING, bookings[2].clone())];
    let (project, task) = (known.project.id(), known.task.id());
    let reader = db.reader();
    let mut before = whole(&reader, 5);
    c.check("three projects, three tasks, three audit rows, a rate and four bookings", before.len() == 14 && still_hers(&db, &rule, &ana, &hers));
    c.check("bo's rows have the lower ids", known.bo_project.id() < project && known.bo_task.id() < task);

    // Each tenant comes with the key of a request and with the key of a job.
    let as_bo = [("request", bo), ("job", job_key(2, 20))];
    let as_ana = [("request", ana), ("job", job_key(1, 10))];

    // Reads, by bo and (the control) by ana.
    for (keys, owner) in [(&as_bo, false), (&as_ana, true)] {
        for (from, key) in keys.iter() {
            for way in ["scoped_read", "scoped_transaction", "within"] {
                let got = match read_as(&mut db, &rule, key, way, &known) {
                    Ok(got) => got,
                    Err(e) => {
                        c.check(&format!("{} key, the reads by {} ran: {}", from, way, describe(&e)), false);
                        continue;
                    }
                };
                for seen in got.iter() {
                    let name = format!("{} key, {}, {}", from, way, seen.name);
                    match seen.hers {
                        None => c.check(&format!("{}: refused", name), is_misuse(&seen.got)),
                        Some(hers) if owner => c.check(&format!("{}: ana reaches her rows", name), matches!(seen.got, Ok(n) if n == hers)),
                        Some(_) => c.check(&format!("{}: bo finds nothing of ana's", name), matches!(seen.got, Ok(0))),
                    }
                }
                c.check(&format!("{} key, {}: the reads changed nothing", from, way), still_hers(&db, &rule, &ana, &hers) && same_rows(&whole(&reader, 5), &before));
            }
        }
    }

    // Every filter form on every column, by each tenant with each key (see `grid_cases`).
    for (who, keys, account) in [("ana", &as_ana, 10), ("bo", &as_bo, 20)] {
        let mut lots: Vec<Lot> = Vec::new();
        for (entity, account_field) in OWNED {
            let mut orders = grid_orders(&reader, entity);
            orders.push(("order by the id, then the account".to_string(), vec![(Col::Id, Dir::Desc), (Col::Field(account_field), Dir::Asc)]));
            lots.push(Lot { entity, table: def_of(&reader, entity).name.clone(), cases: grid_cases(&reader, entity, account_field, account), orders });
        }
        for (from, key) in keys.iter() {
            for way in ["scoped_read", "scoped_transaction", "within"] {
                let l = lots.clone();
                let got = match way {
                    "scoped_read" => scoped_read(&db.reader(), &rule, key, move |tx| Ok(grid_reads(tx, &l))),
                    "scoped_transaction" => scoped_transaction(&mut db, &rule, key, move |tx| Ok::<_, DbError>(grid_reads(tx, &l))),
                    _ => {
                        let (r, key) = (Arc::clone(&rule), *key);
                        db.transaction_with(move |tx| Ok::<_, DbError>(grid_reads(&mut ScopedTx::within(tx, &r, &key), &l)))
                    }
                };
                c.check(&format!("grid, {} key, {}, by {}: the reads ran", from, way, who), got.is_ok());
                for (name, ok) in got.unwrap_or_default() {
                    c.check(&format!("grid, {} key, {}, by {}: {}", from, way, who, name), ok);
                }
            }
            for lot in lots.iter() {
                for case in lot.cases.iter() {
                    let name = format!("{} delete_where, {}", lot.table, case.name);
                    let (entity, own) = (lot.entity, case.own.len() as u64);
                    let deleted = write_and_undo(&mut db, &rule, key, "scoped_transaction", &Call::DeleteWhere(entity, case.filter.clone()), &known);
                    c.check(&format!("grid, {} key, scoped_transaction, by {}: {}", from, who, name), matches!(deleted, Ok(n) if n == own));
                    c.check(&format!("grid, {} key, within, by {}: {}", from, who, name), grid_delete_keeps_others(&mut db, &rule, key, account, entity, case, &before));
                }
            }
        }
    }
    let covers = OWNED.iter().all(|(entity, account_field)| {
        let by = [grid_cases(&reader, *entity, *account_field, 10), grid_cases(&reader, *entity, *account_field, 20)];
        grid_complete(&def_of(&reader, *entity), &by)
    });
    c.check("grid: each form on each column can reach a row of the other tenant", covers);
    c.check("grid: nothing changed", same_rows(&whole(&reader, 5), &before));

    // Writes by bo. After each, ana's rows are as they were, and so is every other row. An attempt that
    // must be refused with an error is made twice: the error returned, which rolls back, and the error
    // kept and the transaction committed. Only after the second can the two re-reads see a write that was
    // made before the refusal.
    let tries = attempts(&known, strict);
    for (from, key) in as_bo.iter() {
        for way in ["scoped_transaction", "within"] {
            for attempt in tries.iter() {
                for commit in [false, true] {
                    if commit && matches!(attempt.expect, Refused::NoRow) {
                        continue; // it answers Ok, so it was committed the first time
                    }
                    let name = format!("{} key, {}, {}{}", from, way, attempt.name, if commit { ", then a commit" } else { "" });
                    let refused = if commit {
                        matches!(write_and_commit(&mut db, &rule, key, way, &attempt.call, &known), Ok(answer) if attempt.expect.is(&answer))
                    } else {
                        attempt.expect.is(&write_as(&mut db, &rule, key, way, &attempt.call, &known))
                    };
                    c.check(&format!("{}: refused", name), refused);
                    c.check(&format!("{}: ana reads her rows unchanged", name), still_hers(&db, &rule, &ana, &hers));
                    let after = whole(&reader, 5);
                    c.check(&format!("{}: no row of the database changed", name), same_rows(&after, &before));
                    // Only when one of these failed: judge the next attempt by what is stored now.
                    for (_, row) in hers.iter_mut() {
                        if let Some(now) = after.iter().find(|r| r.def().name == row.def().name && r.id() == row.id()) {
                            *row = now.clone();
                        }
                    }
                    before = after;
                }
            }
        }
    }

    // The control for the writes, each rolled back: the same calls by ana reach her rows, and bo's
    // rows with a Ref are accepted when it names his own row.
    for (from, key) in as_ana.iter() {
        for way in ["scoped_transaction", "within"] {
            for attempt in tries.iter().filter(|a| a.control == Control::Owner) {
                let reached = write_and_undo(&mut db, &rule, key, way, &attempt.call, &known);
                c.check(&format!("{} key, {}, {}: works for ana", from, way, attempt.name), matches!(reached, Ok(n) if n >= 1));
            }
        }
    }
    let own = Known { project: known.bo_project.clone(), task: known.bo_task.clone(), ..known.clone() };
    for (from, key) in as_bo.iter() {
        for way in ["scoped_transaction", "within"] {
            for attempt in tries.iter().filter(|a| a.control == Control::OwnRef) {
                let accepted = write_and_undo(&mut db, &rule, key, way, &attempt.call, &own);
                c.check(&format!("{} key, {}, {}: works for bo with his own row there", from, way, attempt.name), matches!(accepted, Ok(1)));
            }
        }
    }
    // The `global_*` calls that are legal for every tenant: the reads, and under `Tenancy::new` the writes.
    for (who, keys) in [("ana", &as_ana), ("bo", &as_bo)] {
        for (from, key) in keys.iter() {
            for way in ["scoped_read", "scoped_transaction", "within"] {
                let k = known.clone();
                let got = match way {
                    "scoped_read" => scoped_read(&db.reader(), &rule, key, move |tx| Ok(global_reads(tx, &k))),
                    "scoped_transaction" => scoped_transaction(&mut db, &rule, key, move |tx| Ok::<_, DbError>(global_reads(tx, &k))),
                    _ => {
                        let (r, key) = (Arc::clone(&rule), *key);
                        db.transaction_with(move |tx| Ok::<_, DbError>(global_reads(&mut ScopedTx::within(tx, &r, &key), &k)))
                    }
                };
                c.check(&format!("{} key, {}, by {}: the reads of global entities ran", from, way, who), got.is_ok());
                for (name, ok) in got.unwrap_or_default() {
                    c.check(&format!("{} key, {}, by {}: {} reaches its rows", from, way, who, name), ok);
                }
            }
            if strict {
                continue; // it refuses every write to a global entity: see `strict_attempts`
            }
            for way in ["scoped_transaction", "within"] {
                for (which, call) in GLOBAL_WRITES.iter().enumerate() {
                    let k = known.clone();
                    let undone: Result<(), Undone> = if way == "within" {
                        let (r, key) = (Arc::clone(&rule), *key);
                        db.transaction_with(move |tx| Err(Undone::Did(u64::from(global_write_works(&mut ScopedTx::within(tx, &r, &key), which, &k)?))))
                    } else {
                        scoped_transaction(&mut db, &rule, key, move |tx| Err(Undone::Did(u64::from(global_write_works(tx, which, &k)?))))
                    };
                    c.check(&format!("{} key, {}, by {}: {} writes to a global entity", from, way, who, call), matches!(undone, Err(Undone::Did(1))));
                }
            }
        }
    }
    c.check("the calls of the control were rolled back", same_rows(&whole(&reader, 5), &before));

    // bo deletes all his tasks and projects, on task with a filter that also names ana's id: only his go.
    let sweep: Result<(u64, u64), DbError> = scoped_transaction(&mut db, &rule, &bo, move |tx| {
        let tasks = tx.delete_where(TASK, Filter::Or(vec![Filter::All, cmp(Col::Id, task)]))?;
        Ok((tasks, tx.delete_where(PROJECT, Filter::All)?))
    });
    c.check("deleting everything reaches bo's one task and one project", matches!(sweep, Ok((1, 1))));
    c.check("after it ana reads her rows unchanged", still_hers(&db, &rule, &ana, &hers));
    // Without a scope: his task and project are gone, the Refs to them are Null, nothing else changed.
    let mut left: Vec<Row> = Vec::new();
    for row in before.iter() {
        let (name, id) = (row.def().name.as_str(), row.id());
        let nulls: &[usize] = match name {
            "project" if id == known.bo_project.id() => continue,
            "task" if id == known.bo_task.id() => continue,
            "audit" if id == known.bo_audit.id() => &[A_TASK],
            "booking" if id == known.bo_booking.id() => &[B_FIRST, B_SECOND],
            _ => &[],
        };
        left.push(with_nulls(row, nulls));
    }
    c.check("after it no other row of the database changed", same_rows(&whole(&reader, 5), &left));

    // ana's own writes, committed.
    let k = known.clone();
    let renamed: Result<(), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| tx.update(&changed(&k.task, &[(TITLE, Value::Text("done".to_string()))])?));
    let title = scoped_read(&reader, &rule, &ana, move |tx| tx.get(TASK, task));
    c.check("ana updates her task", renamed.is_ok() && matches!(&title, Ok(Some(r)) if r.text(TITLE) == "done"));
    let gone: Result<(u64, bool), DbError> = scoped_transaction(&mut db, &rule, &ana, move |tx| Ok((tx.delete_where(TASK, cmp(Col::Id, task))?, tx.delete(PROJECT, project)?)));
    c.check("ana deletes her task and her project", matches!(gone, Ok((1, true))) && !still_hers(&db, &rule, &ana, &hers));
    drop(reader);
    db.shutdown();
}

// ---- TenantTable, with evidence for another tenant's row id ---------------------------------

const MEMO_TEXT: usize = 0;
const MEMO_ACCOUNT: usize = 1;
const MEMO_OWNER: usize = 2;
const MEMO_PARENT: usize = 3; // Ref memo, nullable

/// Evidence for `who` about row `id`, as if it lived in the account `account`.
fn evidence(who: Subject, id: i64, account: u64) -> Option<Allowed> {
    let policy = Policy::new(vec![Rule { resource: 0, action: 0, role: 0, owner_only: false }]);
    authorize(&policy, who, Target { resource: 0, action: 0, object: id as u64, account, owner: 0 })
}

fn table_same_row_id<B: Backend>(c: &mut Checks, backend: B) {
    let memo = EntityDef {
        name: "memo".to_string(),
        fields: vec![
            field("text", text(), false),
            field("account", int(), false),
            field("owner", int(), false),
            field("parent", FieldType::Ref { entity: "memo".to_string(), on_delete: OnDelete::SetNull }, true),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let schema = match Schema::new(vec![memo]) {
        Ok(s) => s,
        Err(_) => panic!("memo schema"),
    };
    let def = Arc::clone(schema.entity(0).expect("memo"));
    let mut db = match Db::open(backend, schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => stop(&format!("open: {}", describe(&e))),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        stop(&format!("migrate: {}", describe(&e)));
    }
    let reader = db.reader(); // for the reads without a scope
    let mut table = match TenantTable::new(db, Arc::clone(&def), 0, "account", Some("owner")) {
        Ok(t) => t,
        Err(e) => stop(&format!("memo table: {}", e)),
    };
    // Two memos of each, bo's first; ana's second one names her first as its parent.
    let (ana, bo) = (subject(1, 10), subject(2, 20));
    let mut made: Vec<i64> = Vec::new();
    for (who, name) in [(bo, "bo's"), (bo, "bo's other"), (ana, "ana's"), (ana, "ana's reply")] {
        let parent = if name == "ana's reply" { Value::Int(made[2]) } else { Value::Null };
        match memo_insert(&mut table, who, name, parent) {
            Ok(id) => made.push(id),
            Err(e) => stop(&format!("{} memo: {}", name, describe(&e))),
        }
    }
    let (bo_id, bo_other_id, id, other_id) = (made[0], made[1], made[2], made[3]);
    let hers = evidence(ana, id, 10).expect("ana's evidence");
    let first = match table.get(&hers) {
        Ok(Some(row)) => row,
        _ => stop("ana's memo"),
    };
    // The guard refuses the true target. Evidence that names ana's id in bo's own account is what a
    // wrong guard could make: every method must still miss the row.
    c.check("authorize refuses bo ana's row", evidence(bo, id, 10).is_none());
    let wrong = evidence(bo, id, 20).expect("bo's wrong evidence");
    let own = evidence(bo, bo_id, 20).expect("bo's evidence");
    let own_other = evidence(bo, bo_other_id, 20).expect("bo's other evidence");
    let bo_other = match table.get(&own_other) {
        Ok(Some(row)) => row,
        _ => stop("bo's other memo"),
    };
    let mut before = whole(&reader, 1);
    c.check("four memos", before.len() == 4);

    c.check("get finds nothing", matches!(table.get(&wrong), Ok(None)));
    let parent = Col::Field(MEMO_PARENT);
    let lists = [
        ("everything", Filter::All, 2),
        ("everything or the id", Filter::Or(vec![Filter::All, cmp(Col::Id, id)]), 2),
        ("by the id", cmp(Col::Id, id), 1),
        ("by the owner's account", cmp(Col::Field(MEMO_ACCOUNT), 10), 2),
        ("by the id in a list", ids(&[id]), 1),
        ("by both ids in a list", ids(&[id, other_id]), 2),
        ("the id and bo's id in a list", ids(&[bo_id, id]), 1),
        ("everything but account 20", Filter::Not(Box::new(cmp(Col::Field(MEMO_ACCOUNT), 20))), 2),
        ("text Eq the owner's", Filter::Cmp { col: Col::Field(MEMO_TEXT), op: CmpOp::Eq, value: Value::Text("ana's".to_string()) }, 1),
        ("id Ne bo's id", compare(Col::Id, CmpOp::Ne, bo_id), 2),
        ("id Lt the next id", compare(Col::Id, CmpOp::Lt, id + 1), 1),
        ("id Le the id", compare(Col::Id, CmpOp::Le, id), 1),
        ("id Gt the id before", compare(Col::Id, CmpOp::Gt, id - 1), 2),
        ("id Ge the id", compare(Col::Id, CmpOp::Ge, id), 2),
        ("parent IsNull", Filter::IsNull(parent.clone()), 1),
        ("parent NotNull", Filter::NotNull(parent.clone()), 1),
        ("the id and parent IsNull", Filter::And(vec![cmp(Col::Id, id), Filter::IsNull(parent)]), 1),
    ];
    for (name, filter, count) in lists {
        let of_ana = |rows: Result<Vec<Row>, DbError>| rows.map(|rows| rows.iter().filter(|r| r.int(MEMO_ACCOUNT) == 10).count());
        let by_bo = of_ana(table.list(&wrong.tenant(), filter.clone(), Vec::new()));
        c.check(&format!("list, {}: bo finds nothing of ana's", name), matches!(by_bo, Ok(0)));
        let by_ana = of_ana(table.list(&hers.tenant(), filter, Vec::new()));
        c.check(&format!("list, {}: ana reaches her rows", name), matches!(by_ana, Ok(n) if n == count));
    }
    let by_text = || vec![(Col::Field(MEMO_TEXT), db_query::Dir::Asc)];
    let (by_bo, by_ana) = (table.list(&wrong.tenant(), Filter::All, by_text()), table.list(&hers.tenant(), Filter::All, by_text()));
    c.check("list, everything by text: bo finds nothing of ana's", matches!(&by_bo, Ok(rows) if rows.len() == 2 && rows.iter().all(|r| r.int(MEMO_ACCOUNT) == 20)));
    c.check("list, everything by text: ana reaches her rows", matches!(&by_ana, Ok(rows) if rows.len() == 2 && rows.iter().all(|r| r.int(MEMO_ACCOUNT) == 10)));
    let everything = table.list(&wrong.tenant(), Filter::All, Vec::new());
    c.check("list of everything is bo's two rows", matches!(&everything, Ok(rows) if rows.len() == 2 && rows[0].id() == bo_id && rows[1].id() == bo_other_id));

    // The grid, as for the scoped calls: every filter form on every column, and the shapes of order.
    let by = [grid_cases(&reader, 0, MEMO_ACCOUNT, 10), grid_cases(&reader, 0, MEMO_ACCOUNT, 20)];
    for (who, tenant, cases) in [("ana", hers.tenant(), &by[0]), ("bo", wrong.tenant(), &by[1])] {
        for case in cases.iter() {
            let orders = [Vec::new(), vec![(Col::Id, Dir::Desc)], vec![(Col::Field(MEMO_TEXT), Dir::Asc), (Col::Id, Dir::Asc)]];
            let right = orders.iter().all(|order| only_own(&table.list(&tenant, case.filter.clone(), order.clone()), &case.own, None, 0));
            c.check(&format!("grid, by {}: list, {}", who, case.name), right);
        }
        for (name, order) in grid_orders(&reader, 0) {
            let right = cases.iter().filter(|c| ["All", "id Eq"].contains(&c.name.as_str())).all(|case| only_own(&table.list(&tenant, case.filter.clone(), order.clone()), &case.own, None, 0));
            c.check(&format!("grid, by {}: list, {}", who, name), right);
        }
    }
    c.check("grid: each form on each column can reach a row of the other tenant", grid_complete(&def, &by));

    // Writes by bo. After each, ana reads her row, and the whole table is read without a scope.
    let taken = |row: &Row, puts: &[(usize, Value)]| {
        let mut cs = Changeset::for_update(row);
        cs.put(MEMO_TEXT, Value::Text("taken".to_string()));
        for (field, value) in puts {
            cs.put(*field, value.clone());
        }
        cs
    };
    let names = [
        "edit of ana's row",
        "edit of ana's row with a closure that changes nothing",
        "edit of bo's row with a changeset of ana's",
        "edit of bo's row with a changeset of his other row",
        "edit of bo's row with a Ref to ana's row",
        "insert of a row of ana's account",
        "insert of a row with ana's id",
        "insert of a copy of ana's row, with its id",
        "insert of bo's row with a Ref to ana's row",
        "delete of ana's row",
    ];
    for (which, name) in names.iter().enumerate() {
        let (from_hers, from_other) = (taken(&first, &[]), taken(&bo_other, &[]));
        let shown = Shown::default();
        let refused = match which {
            0 => is_not_found(&table.edit(&wrong, watch(&shown, |row| memo_change(row, "taken", None)))),
            1 => is_not_found(&table.edit(&wrong, watch(&shown, |_| Ok(None)))),
            2 => is_not_found(&table.edit(&own, watch(&shown, move |_| Ok(Some(from_hers.clone()))))),
            3 => is_not_found(&table.edit(&own, watch(&shown, move |_| Ok(Some(from_other.clone()))))),
            4 => is_not_found(&table.edit(&own, watch(&shown, move |row| memo_change(row, "taken", Some(id))))),
            5 => {
                let planted = fresh(&first, &[(MEMO_TEXT, Value::Text("planted".to_string())), (MEMO_ACCOUNT, Value::Int(10)), (MEMO_OWNER, Value::Int(1))]);
                is_not_found(&planted.and_then(|row| table.insert(&own, row)))
            }
            6 => is_not_found(&changed(&first, &[(MEMO_ACCOUNT, Value::Int(20))]).and_then(|row| table.insert(&own, row))),
            7 => is_not_found(&changed(&first, &[]).and_then(|row| table.insert(&own, row))),
            8 => is_not_found(&memo_insert(&mut table, bo, "reply", Value::Int(id))),
            _ => matches!(table.delete(&wrong), Ok(false)),
        };
        c.check(&format!("{}: refused", name), refused);
        if name.starts_with("edit of ana's row") {
            c.check(&format!("{}: the closure was not called", name), !shown.any.load(Ordering::SeqCst));
        } else if name.starts_with("edit") {
            c.check(&format!("{}: the closure saw bo's row and none of ana's", name), shown.any.load(Ordering::SeqCst) && !shown.hers.load(Ordering::SeqCst));
        }
        let stored = before.iter().find(|r| r.id() == id);
        c.check(&format!("{}: ana reads her row unchanged", name), matches!((table.get(&hers), stored), (Ok(Some(now)), Some(was)) if row_eq(&now, was)));
        let after = whole(&reader, 1);
        c.check(&format!("{}: no row of the table changed", name), same_rows(&after, &before));
        before = after; // only when one of these failed: judge the next attempt by what is stored now
    }

    // The control: the same calls, each by the tenant who may make it.
    let shown = Shown::default();
    let looked = table.edit(&hers, watch(&shown, |_| Ok(None)));
    c.check("ana's edit with a closure that changes nothing shows it her row", matches!(looked, Ok(false)) && shown.hers.load(Ordering::SeqCst));
    let other_edited = table.edit(&own_other, |row| memo_change(row, "edited", None));
    c.check("bo edits his other row", matches!(other_edited, Ok(true)) && matches!(table.get(&own_other), Ok(Some(row)) if row.text(MEMO_TEXT) == "edited"));
    // bo's changeset names ana's account and ana as the owner: edit writes his own back.
    let given = table.edit(&own_other, |row| {
        let mut cs = Changeset::for_update(row);
        for (field, value) in [(MEMO_TEXT, Value::Text("given".to_string())), (MEMO_ACCOUNT, Value::Int(10)), (MEMO_OWNER, Value::Int(1))] {
            cs.put(field, value);
        }
        Ok(Some(cs))
    });
    let kept = matches!(table.get(&own_other), Ok(Some(row)) if row.text(MEMO_TEXT) == "given" && row.int(MEMO_ACCOUNT) == 20 && row.int(MEMO_OWNER) == 2);
    c.check("edit of bo's row with a changeset that gives it to ana: it stays his", matches!(given, Ok(true)) && kept);
    c.check("after it the other rows are unchanged", same_rows(&whole(&reader, 1).into_iter().filter(|r| r.id() != bo_other_id).collect::<Vec<_>>(), &before.iter().filter(|r| r.id() != bo_other_id).cloned().collect::<Vec<_>>()));
    let reply = memo_insert(&mut table, ana, "another reply", Value::Int(id));
    c.check("ana inserts a row with a Ref to her row", reply.is_ok());
    let hers_edited = table.edit(&hers, move |row| memo_change(row, "edited", Some(id)));
    c.check("ana edits her row, with a Ref to her row", matches!(hers_edited, Ok(true)) && matches!(table.get(&hers), Ok(Some(row)) if row.text(MEMO_TEXT) == "edited" && row.int(MEMO_ACCOUNT) == 10 && row.int(MEMO_PARENT) == id));
    c.check("ana deletes her row", matches!(table.delete(&hers), Ok(true)) && matches!(table.get(&hers), Ok(None)));
}

/// Which rows `TenantTable::edit` handed to the caller's closure.
#[derive(Clone, Default)]
struct Shown {
    any: Arc<AtomicBool>,
    hers: Arc<AtomicBool>,
}

fn watch<F>(shown: &Shown, change: F) -> impl Fn(&Row) -> Result<Option<Changeset>, DbError> + Send + 'static
where
    F: Fn(&Row) -> Result<Option<Changeset>, DbError> + Send + 'static,
{
    let shown = shown.clone();
    move |row| {
        shown.any.store(true, Ordering::SeqCst);
        if row.int(MEMO_ACCOUNT) == 10 {
            shown.hers.store(true, Ordering::SeqCst);
        }
        change(row)
    }
}

fn memo_insert<B: Backend>(table: &mut TenantTable<B>, who: Subject, text: &str, parent: Value) -> Result<i64, DbError> {
    let allowed = evidence(who, 0, who.account()).expect("evidence");
    let mut cs = table.for_insert(&allowed);
    cs.put(MEMO_TEXT, Value::Text(text.to_string()));
    cs.put(MEMO_PARENT, parent);
    cs.validate().map_err(DbError::Invalid).and_then(|row| table.insert(&allowed, row))
}

fn memo_change(row: &Row, text: &str, parent: Option<i64>) -> Result<Option<Changeset>, DbError> {
    let mut cs = Changeset::for_update(row);
    cs.put(MEMO_TEXT, Value::Text(text.to_string()));
    if let Some(id) = parent {
        cs.put(MEMO_PARENT, Value::Int(id));
    }
    Ok(Some(cs))
}

// ---- One check, two unrelated schemas ------------------------------------------------------
//
// `scoped_transaction` asks one function, `cascabel_scope_rule::tenant_row`, whether a row's account is
// the tenant's, whatever the table is. Two schemas that share only the idea of an account column show it:
// contacts (one table, the account in column 0) and expenses (a category table with the account in column
// 1, and a table with the account in column 6, a nullable integer, a Boolean, an enum and a reference).
// For each of them an application writes what is below, down to its `add_` function, and no proof.
//
// `one_check` is the test. It takes the description of a schema and runs for both, so that no case can be
// left out for one of them (R8 needs a reference column, which only expenses has). Its cases, V1 to V4 and
// R1 to R9, are listed in scope/PROOF-STATUS.md.

fn number(min: i64) -> FieldType {
    FieldType::Int { min, max: 1_000_000_000 }
}

fn chars(min_len: usize, max_len: usize) -> FieldType {
    FieldType::Text { min_len, max_len }
}

fn entity(name: &str, fields: Vec<FieldDef>, uniques: Vec<UniqueDef>) -> EntityDef {
    EntityDef { name: name.to_string(), fields, uniques, checks: Vec::new() }
}

/// One table, number 0.
fn contacts() -> Vec<EntityDef> {
    vec![entity(
        "contact",
        vec![
            field("account", number(1), false), // 0: whose row it is
            field("token", number(1), false),
            field("added_by", number(1), false),
            field("name", chars(1, 200), false),
            field("detail", chars(0, 2000), false), // 4
        ],
        vec![UniqueDef { name: "token_in_account".to_string(), fields: vec![0, 1] }],
    )]
}

/// Two tables, numbers 0 and 1.
fn expenses() -> Vec<EntityDef> {
    let status = ["unsubmitted", "submitted", "approved"].iter().map(|s| s.to_string()).collect();
    vec![
        entity(
            "expense_category",
            vec![
                field("name", chars(1, 255), false),
                field("account", number(1), false), // 1: whose row it is
            ],
            Vec::new(),
        ),
        entity(
            "expense",
            vec![
                field("spent_day", number(0), false),   // 0: days since 1970
                field("units", number(0), true),        // 1: may be empty
                field("total_minor", number(0), false), // 2: hundredths
                field("notes", chars(0, 2000), false),
                field("billable", FieldType::Bool, false),
                field("status", FieldType::Enum { names: status }, false),
                field("account", number(1), false), // 6: whose row it is
                field("category", FieldType::Ref { entity: "expense_category".to_string(), on_delete: OnDelete::Restrict }, false), // 7
            ],
            Vec::new(),
        ),
    ]
}

fn add_contact<C: db_query::Connection>(tx: &mut ScopedTx<C>, by: i64, token: i64, form: &[(String, String)]) -> Result<i64, DbError> {
    let mut row = tx.new_row(0)?; // the account comes from the session
    row.cast_form(form, &[3, 4]); // the form may set name and detail
    row.put(1, Value::Int(token));
    row.put(2, Value::Int(by));
    tx.insert(&row.validate().map_err(DbError::Invalid)?)
}

fn add_expense<C: db_query::Connection>(tx: &mut ScopedTx<C>, form: &[(String, String)]) -> Result<i64, DbError> {
    let mut row = tx.new_row(1)?; // the account comes from the session
    row.cast_form(form, &[0, 1, 2, 3, 4, 7]); // all but status and account
    row.put(5, Value::Text("unsubmitted".to_string()));
    tx.insert(&row.validate().map_err(DbError::Invalid)?)
}

/// What `one_check` has to know about a schema.
struct Described<C: db_query::Connection> {
    entities: Vec<EntityDef>,
    /// Each table and its account column, as the application declares them.
    owned: Vec<(&'static str, &'static str)>,
    /// The table whose rows are tried, and its account column.
    table: usize,
    account: usize,
    /// What a full form sends, and the least it may send (without a reference).
    form: Vec<(&'static str, &'static str)>,
    least: Vec<(&'static str, &'static str)>,
    /// The columns that the form may set, and what the server sets (`n`: a number of its own for each row).
    allowed: Vec<usize>,
    server: fn(i64) -> Vec<(usize, Value)>,
    /// A text column to edit, and an integer column that is not the account.
    edited: usize,
    other_number: usize,
    /// The table that a reference of `table` points at, with a row for it (without the account).
    parent: Option<(usize, usize, Vec<(usize, Value)>)>,
    /// The application's own function that adds a row.
    add: fn(&mut ScopedTx<C>, i64, &[(String, String)]) -> Result<i64, DbError>,
}

fn contact_server(n: i64) -> Vec<(usize, Value)> {
    vec![(1, Value::Int(n)), (2, Value::Int(1))]
}

fn contact_add<C: db_query::Connection>(tx: &mut ScopedTx<C>, n: i64, form: &[(String, String)]) -> Result<i64, DbError> {
    add_contact(tx, 1, n, form)
}

fn described_contacts<C: db_query::Connection>() -> Described<C> {
    Described {
        entities: contacts(),
        owned: vec![("contact", "account")],
        table: 0,
        account: 0,
        form: vec![("name", "Kim"), ("detail", "met at the fair")],
        least: vec![("name", "K"), ("detail", "")],
        allowed: vec![3, 4],
        server: contact_server,
        edited: 3,
        other_number: 1,
        parent: None,
        add: contact_add::<C>,
    }
}

fn expense_server(_n: i64) -> Vec<(usize, Value)> {
    vec![(5, Value::Text("unsubmitted".to_string()))]
}

fn expense_add<C: db_query::Connection>(tx: &mut ScopedTx<C>, _n: i64, form: &[(String, String)]) -> Result<i64, DbError> {
    add_expense(tx, form)
}

fn described_expenses<C: db_query::Connection>() -> Described<C> {
    Described {
        entities: expenses(),
        owned: vec![("expense_category", "account"), ("expense", "account")],
        table: 1,
        account: 6,
        form: vec![("spent_day", "20000"), ("units", "4"), ("total_minor", "1250"), ("notes", "taxi"), ("billable", "true")],
        least: vec![("spent_day", "0"), ("units", ""), ("total_minor", "0"), ("notes", ""), ("billable", "false")],
        allowed: vec![0, 1, 2, 3, 4, 7],
        server: expense_server,
        edited: 3,
        other_number: 1,
        parent: Some((0, 1, vec![(0, Value::Text("travel".to_string()))])),
        add: expense_add::<C>,
    }
}

/// `pairs` as a form sends them, with the reference to `parent` if the table has one.
fn sent(pairs: &[(&str, &str)], reference: &Option<(usize, String)>, parent: i64) -> Vec<(String, String)> {
    let mut form: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    if let Some((_, name)) = reference {
        form.push((name.clone(), parent.to_string()));
    }
    form
}

/// `start` with a form, what the server sets, and then `puts`.
fn filled(start: Changeset, form: &[(String, String)], allowed: &[usize], server: Vec<(usize, Value)>, puts: &[(usize, Value)]) -> Result<ValidRow, DbError> {
    let mut row = start;
    row.cast_form(form, allowed);
    for (column, value) in server.iter().chain(puts.iter()) {
        row.put(*column, value.clone());
    }
    row.validate().map_err(DbError::Invalid)
}

/// A row that the test itself makes, without the scoped layer: it has to be valid.
fn valid(row: Result<ValidRow, DbError>) -> ValidRow {
    match row {
        Ok(row) => row,
        Err(e) => stop(&format!("a row of the test: {}", describe(&e))),
    }
}

/// Writes `row` without any scope, as data that was there before the test, and reads it back.
fn stored_before<B: Backend>(db: &mut Db<B>, entity: usize, row: ValidRow) -> Row {
    let read = db.transaction(move |tx| {
        let id = tx.insert(&row)?;
        tx.get(entity, id)
    });
    match read {
        Ok(Some(row)) => row,
        Ok(None) => stop("a row from before is not there"),
        Err(e) => stop(&format!("a row from before: {}", describe(&e))),
    }
}

/// Runs `work` in the tenant of `key`, keeps its answer and commits, so that a write made before a refusal
/// would stay.
fn answer<B, F>(db: &mut Db<B>, rule: &Arc<Tenancy>, key: &TenantKey, work: F) -> Result<u64, DbError>
where
    B: Backend,
    F: Fn(&mut ScopedTx<B::Conn>) -> Result<u64, DbError> + Send + 'static,
{
    match scoped_transaction(db, rule, key, move |tx| Ok::<_, DbError>(work(tx))) {
        Ok(answer) => answer,
        Err(e) => Err(e),
    }
}

fn of_account(rows: &[Row], table: &str, account: usize, whose: i64) -> Vec<Row> {
    rows.iter().filter(|r| r.def().name == table && r.int(account) == whose).cloned().collect()
}

/// After a refusal: bo reads the same rows as before, and no row of the database changed.
fn nothing_changed<B: Backend>(c: &mut Checks, db: &Db<B>, rule: &Arc<Tenancy>, bo: &TenantKey, at: (usize, usize), before: &mut Vec<Row>, case: &str) {
    let (table, account) = at;
    let reader = db.reader();
    let name = db.schema().entity(table).expect("the described table").name.clone();
    let his = scoped_read(&reader, rule, bo, move |tx| tx.select(query(table, Filter::All)));
    let expected = of_account(before, &name, account, 20);
    c.check(&format!("{}: bo reads his rows unchanged", case), matches!(&his, Ok(rows) if !rows.is_empty() && same_rows(rows, &expected)));
    let after = whole(&reader, db.schema().len());
    c.check(&format!("{}: no row of the database changed", case), same_rows(&after, before));
    *before = after; // only when one of these failed: judge the next case by what is stored now
}

/// The one test for both schemas. ana (account 10) is the caller; bo (account 20) is the other account.
fn one_check<B: Backend>(c: &mut Checks, backend: B, d: Described<B::Conn>) {
    let schema = match Schema::new(d.entities.clone()) {
        Ok(s) => s,
        Err(_) => panic!("described schema"),
    };
    let mut declared = Tenancy::strict(&schema);
    let mut marked = Vec::new();
    for (table, account) in d.owned.iter() {
        declared = declared.owned(table, account);
        marked.push(owned_by(table, account));
    }
    let strict = match declared.finish() {
        Ok(t) => Arc::new(t),
        Err(e) => panic!("described tenancy: {}", e),
    };
    let loose = match Tenancy::new(&schema, &marked) {
        Ok(t) => Arc::new(t),
        Err(issues) => panic!("described tenancy: {}", issues.join("; ")),
    };
    let def = Arc::clone(schema.entity(d.table).expect("the described table"));
    // From the definition, not from the description: a schema with a reference cannot skip R8.
    let reference = def.fields.iter().enumerate().find(|(_, f)| matches!(f.ty, FieldType::Ref { .. })).map(|(i, f)| (i, f.name.clone()));
    let mut db = match Db::open(backend, schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => stop(&format!("open: {}", describe(&e))),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        stop(&format!("migrate: {}", describe(&e)));
    }
    let ana = TenantKey::of(&tenant(1, 10));
    let bo = TenantKey::of(&tenant(2, 20));
    let (table, account, server) = (d.table, d.account, d.server);
    let (ten, twenty) = ((account, Value::Int(10)), (account, Value::Int(20)));

    // What each of them has already, written without a scope.
    let (mut hers, mut his) = (0, 0); // the row of the other table that a reference may name
    if let Some((parent, whose, values)) = &d.parent {
        let parent_def = Arc::clone(db.schema().entity(*parent).expect("the other table"));
        for (n, id) in [(10, &mut hers), (20, &mut his)] {
            let mut puts = values.clone();
            puts.push((*whose, Value::Int(n)));
            *id = stored_before(&mut db, *parent, valid(filled(Changeset::for_insert(&parent_def), &[], &[], Vec::new(), &puts))).id();
        }
    }
    let ana_row = stored_before(&mut db, table, valid(filled(Changeset::for_insert(&def), &sent(&d.form, &reference, hers), &d.allowed, server(101), &[ten.clone()])));
    let bo_row = stored_before(&mut db, table, valid(filled(Changeset::for_insert(&def), &sent(&d.form, &reference, his), &d.allowed, server(201), &[twenty.clone()])));

    // V1, V2: the application's own function adds a row, and it is stored as it was sent.
    if let Some((parent, whose, values)) = &d.parent {
        let (parent, whose, values) = (*parent, *whose, values.clone());
        let added = scoped_transaction(&mut db, &strict, &ana, move |tx| {
            let id = tx.insert(&filled(tx.new_row(parent)?, &[], &[], Vec::new(), &values)?)?;
            tx.get(parent, id)
        });
        c.check("V1: ana adds a row to the other table, with her account", matches!(&added, Ok(Some(row)) if row.int(whose) == 10));
    }
    let mut last = 0;
    for (case, pairs, n) in [("V1: ana adds a row", &d.form, 102), ("V2: ana adds the least a row may hold", &d.least, 103)] {
        let form = sent(pairs, &reference, hers);
        let expected = valid(filled(Changeset::for_insert(&def), &form, &d.allowed, server(n), &[ten.clone()]));
        let add = d.add;
        let added = scoped_transaction(&mut db, &strict, &ana, move |tx| add(tx, n, &form));
        c.check(&format!("{}: accepted", case), added.is_ok());
        last = added.unwrap_or(0);
        let id = last;
        let read = scoped_read(&db.reader(), &strict, &ana, move |tx| tx.get(table, id));
        let as_sent = match &read {
            Ok(Some(row)) => row.int(account) == 10 && matches!(row_check(&def, id, expected.values().to_vec()), Ok(want) if row_eq(row, &want)),
            _ => false,
        };
        c.check(&format!("{}: she reads it back as she sent it, with her account", case), as_sent);
    }

    // V3: an edit that keeps the account.
    let new_text = Value::Text("edited".to_string());
    let edit = valid(changed(&ana_row, &[(d.edited, new_text.clone())]));
    let edited = answer(&mut db, &strict, &ana, move |tx| tx.update(&edit).map(|_| 1));
    let id = ana_row.id();
    let read = scoped_read(&db.reader(), &strict, &ana, move |tx| tx.get(table, id));
    let mut want = ana_row.values().to_vec();
    want[d.edited] = new_text;
    let as_edited = matches!((&read, row_check(&def, id, want)), (Ok(Some(row)), Ok(want)) if row_eq(row, &want));
    c.check("V3: ana edits her row and keeps the account", edited.is_ok() && as_edited);

    // The refusals. In R1, R2 and R5 a reference names ana's own row, so that only the account is wrong.
    let mut before = whole(&db.reader(), db.schema().len());
    let form = sent(&d.form, &reference, hers);
    let mut wrong = form.clone();
    wrong.push((def.fields[account].name.clone(), "20".to_string()));

    // R1, R2, R4: a new row of the other account.
    let mut wide = d.allowed.clone();
    wide.push(account);
    let cases = [
        ("R1: a new row says account 20", &form, &d.allowed, 104, vec![twenty.clone(), (d.other_number, Value::Int(77))]),
        ("R2: the same, with 10 in another column", &form, &d.allowed, 105, vec![twenty.clone(), (d.other_number, Value::Int(10))]),
        ("R4: the form sends account 20 and the allowlist wrongly holds it", &wrong, &wide, 106, Vec::new()),
    ];
    for (case, form, allowed, n, puts) in cases {
        let (form, allowed) = (form.clone(), allowed.clone());
        let refused = answer(&mut db, &strict, &ana, move |tx| tx.insert(&filled(tx.new_row(table)?, &form, &allowed, server(n), &puts)?).map(|_| 1));
        c.check(&format!("{}: refused", case), is_not_found(&refused));
        nothing_changed(c, &db, &strict, &bo, (table, account), &mut before, case);
    }

    // R3: the same form with the right allowlist, through the application's own function.
    let add = d.add;
    let refused = answer(&mut db, &strict, &ana, move |tx| add(tx, 107, &wrong).map(|_| 1));
    let not_allowed = match &refused {
        Err(DbError::Invalid(issues)) => issues.len() == 1 && matches!(issues[0].target, db_schema::Target::Field(f) if f == account) && matches!(issues[0].code, IssueCode::NotAllowed),
        _ => false,
    };
    let case = "R3: the form sends account 20 and the allowlist is right";
    c.check(&format!("{}: refused", case), not_allowed);
    nothing_changed(c, &db, &strict, &bo, (table, account), &mut before, case);

    // R5, R6: two updates, each refused by one check only. In R6 the new values are ana's in every way.
    let mut claim = vec![ten.clone()];
    if let Some((column, _)) = &reference {
        claim.push((*column, Value::Int(hers)));
    }
    let cases = [
        ("R5: ana updates her row, new values say 20", valid(changed(&ana_row, &[twenty.clone()]))),
        ("R6: ana updates bo's row, new values say 10", valid(changed(&bo_row, &claim))),
    ];
    for (case, row) in cases {
        let refused = answer(&mut db, &strict, &ana, move |tx| tx.update(&row).map(|_| 1));
        c.check(&format!("{}: refused", case), is_not_found(&refused));
        nothing_changed(c, &db, &strict, &bo, (table, account), &mut before, case);
    }

    // R7: reads, counts and deletes that name bo's row, also with an Or.
    let bo_id = bo_row.id();
    let of_bo = cmp(Col::Field(account), 20);
    let or = Filter::Or(vec![cmp(Col::Id, bo_id), of_bo.clone()]);
    let found = scoped_read(&db.reader(), &strict, &ana, {
        let (of_bo, or) = (of_bo.clone(), or.clone());
        move |tx| {
            let got = tx.get(table, bo_id)?.is_some();
            let listed = tx.select(query(table, of_bo.clone()))?.len() + tx.select(query(table, or.clone()))?.len();
            Ok((got, listed, tx.count(table, of_bo)? + tx.count(table, or)?))
        }
    });
    c.check("R7: ana gets, lists and counts bo's row: nothing", matches!(found, Ok((false, 0, 0))));
    let hers_only = scoped_read(&db.reader(), &strict, &ana, move |tx| tx.select(query(table, Filter::Or(vec![Filter::All, of_bo]))));
    let expected = of_account(&before, &def.name, account, 10);
    c.check("R7: an Or with everything gives ana her rows only", matches!(&hers_only, Ok(rows) if same_rows(rows, &expected)));
    let case = "R7: ana deletes bo's row, by id and by an Or";
    let deleted = scoped_transaction(&mut db, &strict, &ana, move |tx| Ok::<_, DbError>((tx.delete(table, bo_id)?, tx.delete_where(table, or.clone())?)));
    c.check(&format!("{}: false, none", case), matches!(deleted, Ok((false, 0))));
    nothing_changed(c, &db, &strict, &bo, (table, account), &mut before, case);

    // R8: a reference to bo's row, for the schema that has one.
    if let Some((column, _)) = &reference {
        let case = "R8: ana's new row names bo's row of the other table";
        let (named, allowed) = (sent(&d.form, &reference, his), d.allowed.clone());
        let refused = answer(&mut db, &strict, &ana, move |tx| tx.insert(&filled(tx.new_row(table)?, &named, &allowed, server(108), &[])?).map(|_| 1));
        c.check(&format!("{}: refused", case), is_not_found(&refused));
        nothing_changed(c, &db, &strict, &bo, (table, account), &mut before, case);
        let case = "R8: ana's edit of her row names bo's row of the other table";
        let row = valid(changed(&ana_row, &[(*column, Value::Int(his))]));
        let refused = answer(&mut db, &strict, &ana, move |tx| tx.update(&row).map(|_| 1));
        c.check(&format!("{}: refused", case), is_not_found(&refused));
        nothing_changed(c, &db, &strict, &bo, (table, account), &mut before, case);
    }

    // R9: a row that is right in every way, on the way round the check.
    for (case, rule) in [("R9: global_insert, Tenancy::strict", &strict), ("R9: global_insert, Tenancy::new", &loose)] {
        let row = valid(filled(Changeset::for_insert(&def), &form, &d.allowed, server(109), &[ten.clone()]));
        let refused = answer(&mut db, rule, &ana, move |tx| tx.global_insert(&row).map(|_| 1));
        c.check(&format!("{}: refused", case), is_misuse(&refused));
        nothing_changed(c, &db, &strict, &bo, (table, account), &mut before, case);
    }

    // V4: ana lists and counts all her rows and only hers, and deletes one.
    let expected = of_account(&before, &def.name, account, 10);
    let listed = scoped_read(&db.reader(), &strict, &ana, move |tx| Ok((tx.select(query(table, Filter::All))?, tx.count(table, Filter::All)?)));
    c.check("V4: ana lists and counts her rows, all and only hers", matches!(&listed, Ok((rows, n)) if rows.len() == 3 && same_rows(rows, &expected) && *n == 3));
    let gone = scoped_transaction(&mut db, &strict, &ana, move |tx| tx.delete(table, last));
    let left: Vec<Row> = before.iter().filter(|r| r.def().name != def.name || r.id() != last).cloned().collect();
    c.check("V4: ana deletes her row, and only that row is gone", matches!(gone, Ok(true)) && left.len() + 1 == before.len() && same_rows(&whole(&db.reader(), db.schema().len()), &left));
    db.shutdown();
}

fn tenancy_refusals(c: &mut Checks) {
    let s = schema();
    let bad = |owned: Vec<cascabel_scope::OwnedBy>| match Tenancy::new(&s, &owned) {
        Ok(_) => Vec::new(),
        Err(issues) => issues,
    };
    c.check("tenancy: unknown entity", bad(vec![owned_by("nope", "account")]).len() == 1);
    c.check("tenancy: unknown field", bad(vec![owned_by("task", "acct")]).len() == 1);
    c.check("tenancy: a Text account field is refused", bad(vec![owned_by("task", "title")]).len() == 1);
    c.check("tenancy: marked twice", bad(vec![owned_by("task", "account"), owned_by("task", "account")]).len() == 1);
    // A unique without the account would reveal another tenant's row through "taken".
    let leaky = EntityDef {
        name: "tag".to_string(),
        fields: vec![field("name", text(), false), field("account", int(), false)],
        uniques: vec![UniqueDef { name: "tag_name".to_string(), fields: vec![0] }],
        checks: Vec::new(),
    };
    let s2 = match Schema::new(vec![leaky]) {
        Ok(s) => s,
        Err(_) => panic!("schema 2"),
    };
    c.check("tenancy: a unique without the account is refused", matches!(Tenancy::new(&s2, &[owned_by("tag", "account")]), Err(v) if v.len() == 1));
    let t = tenancy(&s);
    c.check("tenancy: describe lists owned and global", t.describe(&s) == "project: owned by account\ntask: owned by account\naudit: global\n");

    // Exhaustive Tenancy::strict checks.
    let missing_one = Tenancy::strict(&s)
        .owned("project", "account")
        .owned("task", "account")
        .finish();
    c.check("strict: unclassified entity refused at startup", missing_one.is_err());

    let conflict_one = Tenancy::strict(&s)
        .owned("project", "account")
        .global("project")
        .owned("task", "account")
        .system("audit")
        .finish();
    c.check("strict: conflicting duplicate classification refused", conflict_one.is_err());

    let conflict_sys = Tenancy::strict(&s)
        .owned("project", "account")
        .owned("task", "account")
        .global("audit")
        .system("audit")
        .finish();
    c.check("strict: global+system conflict refused", conflict_sys.is_err());

    let unknown = Tenancy::strict(&s)
        .owned("project", "account")
        .owned("task", "account")
        .system("audit")
        .global("missing_tbl")
        .finish();
    c.check("strict: unknown entity refused", unknown.is_err());

    let strict_ok = Tenancy::strict(&s)
        .owned("project", "account")
        .owned("task", "account")
        .system("audit")
        .system("audit") // idempotent same-kind
        .finish();
    match strict_ok {
        Ok(st) => {
            c.check("strict: describe lists owned, global, system", st.describe(&s) == "project: owned by account\ntask: owned by account\naudit: system\n");
        }
        Err(e) => {
            println!("FAIL strict_ok: {}", e);
            c.check("strict: exhaustive succeeds", false);
        }
    }
}

/// The whole suite on one backend; `open` gives a new, empty database for each part.
fn suite<B: Backend>(c: &mut Checks, on: &str, open: &dyn Fn(&str) -> B) {
    let (passed, failed) = (c.passed, c.failed);
    c.enter(on.to_string());
    run(c, open("run"));
    c.enter(format!("refs+within {}", on));
    refs_and_views(c, open("refs"));
    c.enter(format!("same row {}", on));
    same_row_id(c, open("same"), false);
    c.enter(format!("strict {}", on));
    same_row_id(c, open("strict"), true);
    c.enter(format!("table {}", on));
    table_same_row_id(c, open("table"));
    c.enter(format!("contacts {}", on));
    one_check(c, open("contacts"), described_contacts());
    c.enter(format!("expenses {}", on));
    one_check(c, open("expenses"), described_expenses());
    let failed = c.failed - failed;
    println!("scoped transactions on {}: {} checks, {} failed", on, c.passed - passed + failed, failed);
}

fn unique_prefix() -> String {
    let nanos = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() % 1_000_000_000,
        Err(_) => 0,
    };
    format!("cbt_scope_{}_{}", std::process::id(), nanos)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--drop" {
        if let Err(why) = pg_server::allowed() {
            println!("FAIL --drop refuses this server, and did not connect: {}", why);
            std::process::exit(2);
        }
        if let Err(e) = pg_server::drop_schemas(&args[2]) {
            println!("drop the schemas of {}: {}", args[2], e);
            std::process::exit(1);
        }
        return;
    }
    let dir = match args.get(1) {
        Some(d) => d.clone(),
        None => std::env::var("CASCABEL_AGENT_OUT").unwrap_or_else(|_| String::from("build")),
    };
    let prefix = args.get(2).cloned().unwrap_or_else(unique_prefix);
    // Before anything runs: a server that is asked for but cannot be used is a failure, not a skip.
    let server = if pg_server::configured() {
        match pg_server::server_version() {
            Ok(v) => Some(v),
            Err(why) => {
                println!("FAIL the PostgreSQL server of CASCABEL_PG_HOST cannot be used: {}", why);
                std::process::exit(2);
            }
        }
    } else {
        None
    };
    let mut c = Checks { passed: 0, failed: 0, prefix: String::from("tenancy") };
    tenancy_refusals(&mut c);
    println!("tenancy declarations: {} checks, {} failed", c.passed + c.failed, c.failed);
    suite(&mut c, "memory", &|_| MemBackend::new());
    suite(&mut c, "sqlite", &|part| {
        let path = format!("{}/scoped_{}.sqlite3", dir, part);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", path, suffix));
        }
        SqliteBackend::file(&path)
    });
    let postgres = match &server {
        Some(version) => {
            suite(&mut c, "postgres", &|part| match pg_server::backend(&prefix, part) {
                Ok(b) => b,
                Err(e) => stop(&format!("postgres: {}", e)),
            });
            c.enter(String::from("postgres"));
            if let Err(e) = pg_server::drop_schemas(&prefix) {
                c.check(&format!("the suite's schemas are dropped: {}", e), false);
            }
            format!("postgres {}", version)
        }
        None => {
            println!("scoped transactions on postgres: skipped, 0 checks run (set CASCABEL_PG_HOST, _PORT, _USER, _DATABASE and _PASSWORD)");
            String::from("postgres skipped")
        }
    };
    let verdict = if c.failed == 0 { "all passed" } else { "FAILED" };
    println!("scoped transactions (memory, sqlite {}, {}): {} ({} checks, {} failed)", db_sqlite::sqlite_version(), postgres, verdict, c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
