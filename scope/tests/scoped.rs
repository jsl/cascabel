// Self-check for scoped transactions (cascabel_scope::scoped_transaction / scoped_read), on the
// in-memory backend and on real SQLite files. Two tenants (accounts 10 and 20) share one
// database; every cross-tenant read, update, delete and Ref is attempted and must fail.
//
//   scoped_check [DIR]     DIR holds the SQLite files (default $CASCABEL_AGENT_OUT, else build/)
use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Hmac, Policy, Rule, Subject, Tenant};
use cascabel_scope::{owned_by, scoped_read, scoped_transaction, JobAccount, ScopedTx, Tenancy, TenantKey};
use db_query::{describe, Backend, Col, DbError, Filter, MigratePolicy, Select};
use db_runtime::{default_config, Db, TxError, WriteTx};
use db_schema::{Changeset, CmpOp, EntityDef, FieldDef, FieldType, OnDelete, Row, Schema, UniqueDef, Value};
use db_sqlite::{MemBackend, SqliteBackend};

const PROJECT: usize = 0; // owned: name, account
const TASK: usize = 1; // owned: title, account, project (Ref project)
const AUDIT: usize = 2; // global: note, task (Ref task, nullable)
const NAME: usize = 0;
const P_ACCOUNT: usize = 1;
const TITLE: usize = 0;
const T_ACCOUNT: usize = 1;
const T_PROJECT: usize = 2;
const NOTE: usize = 0;
const A_TASK: usize = 1;

struct Checks {
    passed: u32,
    failed: u32,
    prefix: String,
}

impl Checks {
    fn check(&mut self, what: &str, ok: bool) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL [{}] {}", self.prefix, what);
        }
    }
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

fn schema() -> Schema {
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
    match Schema::new(vec![project, task, audit]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    }
}

fn tenancy(schema: &Schema) -> Arc<Tenancy> {
    match Tenancy::new(schema, &[owned_by("project", "account"), owned_by("task", "account")]) {
        Ok(t) => Arc::new(t),
        Err(issues) => panic!("tenancy: {}", issues.join("; ")),
    }
}

/// A `Tenant` the way the router gets one: a verified session, then `authorize`.
fn tenant(principal: u64, account: u64) -> Tenant {
    let key = Hmac::new(&[42u8; 32]);
    let cookie = issue_session(&key, &[7u8; 16], principal, account, 0, 2_000_000_000);
    let who: Subject = match open_session(&key, &cookie, 1_000_000_000) {
        Some(opened) => opened.subject(),
        None => panic!("session"),
    };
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
        Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        panic!("migrate: {}", describe(&e));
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
        Err(e) => panic!("ana's first transaction: {}", describe(&e)),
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
        Err(e) => panic!("bo's first transaction: {}", describe(&e)),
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
        _ => panic!("bo's task"),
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
        _ => panic!("ana's task"),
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
        Err(e) => panic!("count: {}", describe(&e)),
    }
}

fn refs_and_views<B: Backend>(c: &mut Checks, backend: B) {
    let schema = ref_schema();
    let rule = ref_tenancy(&schema);
    let mut db = match Db::open(backend, schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        panic!("migrate: {}", describe(&e));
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
        Err(e) => panic!("rates: {}", describe(&e)),
    };
    let ana_client = match scoped_transaction(&mut db, &rule, &ana, move |tx| new_client(tx, "acme")) {
        Ok(id) => id,
        Err(e) => panic!("ana's client: {}", describe(&e)),
    };
    let bo_client = match scoped_transaction(&mut db, &rule, &bo, move |tx| new_client(tx, "globex")) {
        Ok(id) => id,
        Err(e) => panic!("bo's client: {}", describe(&e)),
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
        _ => panic!("ana's project"),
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
        _ => panic!("bo's project"),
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
        _ => panic!("bo's client"),
    };
    let take = |row: &Row| -> Result<db_schema::ValidRow, DbError> {
        let mut cs = Changeset::for_update(row);
        cs.put(C_NAME, Value::Text("taken".to_string()));
        cs.put(1, Value::Int(10));
        cs.validate().map_err(DbError::Invalid)
    };
    let taken_row = match take(&bo_client_row) {
        Ok(v) => v,
        Err(e) => panic!("changeset: {}", describe(&e)),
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

fn main() {
    let dir = match std::env::args().nth(1) {
        Some(d) => d,
        None => std::env::var("CASCABEL_AGENT_OUT").unwrap_or_else(|_| String::from("build")),
    };
    let mut c = Checks { passed: 0, failed: 0, prefix: String::from("tenancy") };
    tenancy_refusals(&mut c);
    c.prefix = String::from("memory");
    run(&mut c, MemBackend::new());
    c.prefix = String::from("refs+within memory");
    refs_and_views(&mut c, MemBackend::new());
    c.prefix = String::from("sqlite");
    let path = format!("{}/scoped_check.sqlite3", dir);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path, suffix));
    }
    run(&mut c, SqliteBackend::file(&path));
    c.prefix = String::from("refs+within sqlite");
    let path2 = format!("{}/scoped_refs.sqlite3", dir);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path2, suffix));
    }
    refs_and_views(&mut c, SqliteBackend::file(&path2));
    let verdict = if c.failed == 0 { "all passed" } else { "FAILED" };
    println!("scoped transactions (memory and sqlite {}): {} ({} checks, {} failed)", db_sqlite::sqlite_version(), verdict, c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
