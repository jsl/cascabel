//! Shared tenant-isolation conformance suite covering BOTH `cascabel_scope` (`scoped_transaction` /
//! `scoped_read` with `Tenancy::strict`) and `cascabel_command` (`ScopedDb::strict`), over both
//! `MemBackend` and `SqliteBackend`. Both share `cascabel_scope_rule`'s proved enforcement.

use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, own_collection, Allowed, Hmac, Policy, Rule, Subject, Target};
use cascabel_command::{CommandError, ScopedDb, Table};
use cascabel_scope::{scoped_read, scoped_transaction, Tenancy, TenantKey, TenantTable};
use db_query::{describe, Backend, Col, DbError, Dir, Filter, MigratePolicy, Select};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, CmpOp, EntityDef, FieldDef, FieldType, OnDelete, Schema, UniqueDef, Value};
use db_sqlite::{MemBackend, SqliteBackend};

const ORG: usize = 0;      // owned: name, account, owner
const ITEM: usize = 1;     // owned: title, account, owner, org (Ref org)
const COUNTRY: usize = 2;  // global: code
const SYS_LOG: usize = 3;  // system: detail

const F_NAME: usize = 0;
const F_ACCOUNT: usize = 1;
const F_OWNER: usize = 2;
const F_ITEM_ORG: usize = 3;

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

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable: false, default: None }
}

fn pos_int() -> FieldType {
    FieldType::Int { min: 1, max: 1_000_000_000 }
}

fn text() -> FieldType {
    FieldType::Text { min_len: 1, max_len: 100 }
}

fn conformance_schema() -> Schema {
    let org = EntityDef {
        name: "org".to_string(),
        fields: vec![field("name", text()), field("account", pos_int()), field("owner", pos_int())],
        uniques: vec![UniqueDef { name: "org_name".to_string(), fields: vec![F_ACCOUNT, F_NAME] }],
        checks: Vec::new(),
    };
    let item = EntityDef {
        name: "item".to_string(),
        fields: vec![
            field("title", text()),
            field("account", pos_int()),
            field("owner", pos_int()),
            field("org", FieldType::Ref { entity: "org".to_string(), on_delete: OnDelete::Restrict }),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let country = EntityDef {
        name: "country".to_string(),
        fields: vec![field("code", text())],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let sys_log = EntityDef {
        name: "sys_log".to_string(),
        fields: vec![field("detail", text())],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    Schema::new(vec![org, item, country, sys_log]).ok().expect("conformance schema")
}

fn seed_global_and_system<B: Backend>(db: &mut Db<B>) -> (i64, i64) {
    db.transaction(move |tx| {
        let c_def = Arc::clone(tx.schema().entity(COUNTRY).unwrap());
        let mut c = Changeset::for_insert(&c_def);
        c.put(0, Value::Text("US".to_string()));
        let cid = tx.insert(&c.validate().map_err(DbError::Invalid)?)?;

        let s_def = Arc::clone(tx.schema().entity(SYS_LOG).unwrap());
        let mut s = Changeset::for_insert(&s_def);
        s.put(0, Value::Text("boot".to_string()));
        let sid = tx.insert(&s.validate().map_err(DbError::Invalid)?)?;
        Ok((cid, sid))
    })
    .ok()
    .expect("seed")
}

fn policy() -> Policy {
    let mut rules = Vec::new();
    for resource in [1u8, 2u8] {
        for action in [1u8, 2u8, 3u8, 4u8] {
            rules.push(Rule { resource, action, role: 1, owner_only: false });
        }
    }
    Policy::new(rules)
}

fn grant(account: u64, principal: u64) -> Allowed {
    let key = Hmac::new(&[19u8; 32]);
    let cookie = issue_session(&key, &[5u8; 16], principal, account, 1, 2_000_000_000);
    let who: Subject = open_session(&key, &cookie, 1_000_000_000).unwrap().subject();
    let gate = Policy::new(vec![Rule { resource: 9, action: 1, role: 1, owner_only: false }]);
    authorize(&gate, who, own_collection(&who, 9, 1)).unwrap()
}

fn table(entity: &'static str, resource: u8) -> Table {
    Table { entity, account: "account", owner: Some("owner"), resource, read: 1, create: 2, update: 3, delete: 4 }
}

fn run_scoped_tx_conformance<B: Backend>(c: &mut Checks, backend: B) {
    let schema = conformance_schema();
    let mut db = Db::open(backend, schema.clone(), Vec::new(), default_config()).ok().expect("open");
    db.migrate(MigratePolicy::Safe).ok().expect("migrate");
    let (cid, sid) = seed_global_and_system(&mut db);

    let tenancy = Arc::new(
        Tenancy::strict(&schema)
            .owned("org", "account")
            .owned("item", "account")
            .global("country")
            .system("sys_log")
            .finish()
            .expect("strict tenancy"),
    );

    let g1 = grant(10, 1);
    let g2 = grant(20, 2);
    let k1 = TenantKey::of(&g1.tenant());
    let k2 = TenantKey::of(&g2.tenant());

    let r1: Result<(i64, i64), DbError> = scoped_transaction(&mut db, &tenancy, &k1, move |tx| {
        let mut o = tx.new_row(ORG)?;
        o.put(F_NAME, Value::Text("acme".to_string()));
        o.put(F_OWNER, Value::Int(1));
        let oid = tx.insert(&o.validate().map_err(DbError::Invalid)?)?;
        let mut it = tx.new_row(ITEM)?;
        it.put(F_NAME, Value::Text("task1".to_string()));
        it.put(F_OWNER, Value::Int(1));
        it.put(F_ITEM_ORG, Value::Int(oid));
        let iid = tx.insert(&it.validate().map_err(DbError::Invalid)?)?;
        Ok((oid, iid))
    });
    let (o1, i1) = r1.ok().unwrap();

    let r2: Result<(i64, i64), DbError> = scoped_transaction(&mut db, &tenancy, &k2, move |tx| {
        let mut o = tx.new_row(ORG)?;
        o.put(F_NAME, Value::Text("acme".to_string()));
        o.put(F_OWNER, Value::Int(2));
        let oid = tx.insert(&o.validate().map_err(DbError::Invalid)?)?;
        let mut it = tx.new_row(ITEM)?;
        it.put(F_NAME, Value::Text("task2".to_string()));
        it.put(F_OWNER, Value::Int(2));
        it.put(F_ITEM_ORG, Value::Int(oid));
        let iid = tx.insert(&it.validate().map_err(DbError::Invalid)?)?;
        Ok((oid, iid))
    });
    let (o2, _i2) = r2.ok().unwrap();

    let reader = db.reader();
    // 1. Owned isolation & filter escape refused
    let seen = scoped_read(&reader, &tenancy, &k1, move |tx| {
        let cross_get = tx.get(ORG, o2)?;
        let count_sneaky = tx.count(ITEM, Filter::Cmp { col: Col::Field(F_ACCOUNT), op: CmpOp::Eq, value: Value::Int(20) })?;
        let global_row = tx.global_get(COUNTRY, cid)?;
        let sys_res = tx.global_get(SYS_LOG, sid);
        let sys_scoped = tx.get(SYS_LOG, sid);
        Ok((cross_get.is_none(), count_sneaky == 0, global_row.is_some(), matches!(sys_res, Err(DbError::Misuse(_))), matches!(sys_scoped, Err(DbError::Misuse(_)))))
    });
    c.check("scoped_tx: cross-tenant get/filter/global/system", matches!(seen, Ok((true, true, true, true, true))));

    // 2. Cross-tenant Ref refused on insert and update
    let bad_ref: Result<i64, DbError> = scoped_transaction(&mut db, &tenancy, &k1, move |tx| {
        let mut it = tx.new_row(ITEM)?;
        it.put(F_NAME, Value::Text("leak".to_string()));
        it.put(F_OWNER, Value::Int(1));
        it.put(F_ITEM_ORG, Value::Int(o2));
        tx.insert(&it.validate().map_err(DbError::Invalid)?)
    });
    c.check("scoped_tx: cross-tenant Ref insert refused", matches!(bad_ref, Err(DbError::NotFound)));

    let bad_upd: Result<(), DbError> = scoped_transaction(&mut db, &tenancy, &k1, move |tx| {
        let row = tx.get(ITEM, i1)?.unwrap();
        let mut cs = Changeset::for_update(&row);
        cs.put(F_ITEM_ORG, Value::Int(o2));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("scoped_tx: cross-tenant Ref update refused", matches!(bad_upd, Err(DbError::NotFound)));

    // 3. Strict global is read-only; system is inaccessible even via global_*
    let write_global: Result<i64, DbError> = scoped_transaction(&mut db, &tenancy, &k1, move |tx| {
        let def = Arc::clone(tx.schema().entity(COUNTRY).unwrap());
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Text("CA".to_string()));
        tx.global_insert(&cs.validate().map_err(DbError::Invalid)?)
    });
    c.check("scoped_tx: strict global write refused", matches!(write_global, Err(DbError::Misuse(_))));

    let del_sys: Result<bool, DbError> = scoped_transaction(&mut db, &tenancy, &k1, move |tx| tx.global_delete(SYS_LOG, sid));
    c.check("scoped_tx: system delete refused", matches!(del_sys, Err(DbError::Misuse(_))));

    drop(reader);
    db.shutdown();
}

fn run_command_conformance<B: Backend>(c: &mut Checks, backend: B) {
    let schema = conformance_schema();
    let mut raw = Db::open(backend, schema, Vec::new(), default_config()).ok().expect("open");
    raw.migrate(MigratePolicy::Safe).ok().expect("migrate");
    let (cid, sid) = seed_global_and_system(&mut raw);

    let mut db = ScopedDb::strict(raw, policy())
        .owned(table("org", 1))
        .owned(table("item", 2))
        .global("country")
        .system("sys_log")
        .finish()
        .expect("strict command db");

    let g1 = grant(10, 1);
    let g2 = grant(20, 2);

    let (o1, i1): (i64, i64) = db
        .command::<_, (), _>(&g1, |tx| {
            let oid = tx.insert(ORG, &[(F_NAME, Value::Text("acme".to_string()))])?;
            let iid = tx.insert(ITEM, &[(F_NAME, Value::Text("task1".to_string())), (F_ITEM_ORG, Value::Int(oid))])?;
            Ok((oid, iid))
        })
        .ok()
        .expect("cmd1");

    let (o2, _i2): (i64, i64) = db
        .command::<_, (), _>(&g2, |tx| {
            let oid = tx.insert(ORG, &[(F_NAME, Value::Text("acme".to_string()))])?;
            let iid = tx.insert(ITEM, &[(F_NAME, Value::Text("task2".to_string())), (F_ITEM_ORG, Value::Int(oid))])?;
            Ok((oid, iid))
        })
        .ok()
        .expect("cmd2");

    // 1. Owned isolation & filter escape & global & system
    let seen = db.read(&g1, move |tx| {
        let cross_get = tx.get(ORG, o2)?;
        let count_sneaky = tx.count(ITEM, Filter::Cmp { col: Col::Field(F_ACCOUNT), op: CmpOp::Eq, value: Value::Int(20) })?;
        let global_row = tx.global_get(COUNTRY, cid)?;
        let sys_res = tx.global_get(SYS_LOG, sid);
        let sys_scoped = tx.get(SYS_LOG, sid);
        Ok((cross_get.is_none(), count_sneaky == 0, global_row.is_some(), matches!(sys_res, Err(DbError::Misuse(_))), matches!(sys_scoped, Err(DbError::Misuse(_)))))
    });
    c.check("command: cross-tenant get/filter/global/system", matches!(seen, Ok((true, true, true, true, true))));

    // 2. Cross-tenant Ref refused on insert and update
    let bad_ref: Result<i64, CommandError<()>> = db.command(&g1, move |tx| {
        Ok(tx.insert(ITEM, &[(F_NAME, Value::Text("leak".to_string())), (F_ITEM_ORG, Value::Int(o2))])?)
    });
    c.check("command: cross-tenant Ref insert refused", matches!(bad_ref, Err(CommandError::Database(DbError::NotFound))));

    let bad_upd: Result<(), CommandError<()>> = db.command(&g1, move |tx| {
        tx.update(ITEM, i1, &[(F_ITEM_ORG, Value::Int(o2))])?;
        Ok(())
    });
    c.check("command: cross-tenant Ref update refused", matches!(bad_upd, Err(CommandError::Database(DbError::NotFound))));

    // 3. Strict global and system writes refused
    let write_global: Result<i64, CommandError<()>> = db.command(&g1, |tx| {
        Ok(tx.insert(COUNTRY, &[(0, Value::Text("CA".to_string()))])?)
    });
    c.check("command: strict global insert refused", matches!(write_global, Err(CommandError::Database(DbError::Misuse(_)))));

    let del_sys: Result<bool, CommandError<()>> = db.command(&g1, move |tx| Ok(tx.delete(SYS_LOG, sid)?));
    c.check("command: system delete refused", matches!(del_sys, Err(CommandError::Database(DbError::Misuse(_)))));
    let _ = o1;
}

/// Generic ergonomics regression covering:
/// 1. Owner-only collection reads/updates via `Target { object: 0, owner: principal }` without
///    fabricating a collection-wide rule or borrowing a `create` grant (plus the `TenantTable`
///    account-only caveat).
/// 2. Receipt-free sibling `ScopedDb::strict` classifying a receipt infrastructure table with
///    `.system(...)` instead of declaring a dummy resource-255 `Table`.
fn run_ergonomics_conformance<B: Backend>(c: &mut Checks, backend: B) {
    const ENTRY: usize = 0;
    const RECEIPT: usize = 1;
    const E_TITLE: usize = 0;
    const E_ACCOUNT: usize = 1;
    const E_OWNER: usize = 2;
    const RES: u8 = 1;
    const READ: u8 = 1;
    const CREATE: u8 = 2;
    const UPDATE: u8 = 3;
    const DELETE: u8 = 4;
    const MEMBER: u8 = 1;
    const ADMIN: u8 = 2;
    const VIEWER: u8 = 3;
    const GUEST: u8 = 4;

    let entry_def = EntityDef {
        name: "entry".to_string(),
        fields: vec![field("title", text()), field("account", pos_int()), field("owner", pos_int())],
        uniques: vec![UniqueDef { name: "entry_title".to_string(), fields: vec![E_ACCOUNT, E_TITLE] }],
        checks: Vec::new(),
    };
    let receipt_def = EntityDef {
        name: "receipt_log".to_string(),
        fields: vec![field("detail", text())],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let schema = Schema::new(vec![entry_def.clone(), receipt_def]).ok().expect("ergonomics schema");
    let mut raw = Db::open(backend, schema, Vec::new(), default_config()).ok().expect("open");
    raw.migrate(MigratePolicy::Safe).ok().expect("migrate");

    let policy = Policy::new(vec![
        Rule { resource: RES, action: READ, role: MEMBER, owner_only: true },
        Rule { resource: RES, action: CREATE, role: MEMBER, owner_only: false },
        Rule { resource: RES, action: UPDATE, role: MEMBER, owner_only: true },
        Rule { resource: RES, action: DELETE, role: MEMBER, owner_only: true },
        Rule { resource: RES, action: READ, role: ADMIN, owner_only: false },
        Rule { resource: RES, action: READ, role: VIEWER, owner_only: true },
    ]);
    let tbl = Table { entity: "entry", account: "account", owner: Some("owner"), resource: RES, read: READ, create: CREATE, update: UPDATE, delete: DELETE };

    // Omitting the receipt table from ScopedDb::new fails; ScopedDb::strict marks it .system(...).
    c.check("ergonomics: ScopedDb::new rejects omitted receipt table", ScopedDb::new(raw.split(), policy.clone(), vec![tbl]).is_err());

    let tbl = Table { entity: "entry", account: "account", owner: Some("owner"), resource: RES, read: READ, create: CREATE, update: UPDATE, delete: DELETE };
    let mut db = ScopedDb::strict(raw, policy.clone())
        .owned(tbl)
        .system("receipt_log")
        .finish()
        .expect("strict receipt-free ScopedDb");

    let sign = |principal: u64, account: u64, role: u8| -> Subject {
        let key = Hmac::new(&[31u8; 32]);
        let cookie = issue_session(&key, &[9u8; 16], principal, account, role, 2_000_000_000);
        open_session(&key, &cookie, 1_000_000_000).unwrap().subject()
    };
    let owner_target = |who: &Subject, action: u8| Target { resource: RES, action, object: 0, account: who.account(), owner: who.principal() };

    let m1 = sign(1, 10, MEMBER);
    let m2 = sign(2, 10, MEMBER);
    let admin = sign(3, 10, ADMIN);
    let viewer = sign(4, 10, VIEWER);
    let guest = sign(5, 10, GUEST);
    let t2 = sign(6, 20, MEMBER);

    // Gap repro: own_collection returns None when only an owner_only rule exists.
    c.check("ergonomics: own_collection(READ) denied for owner-only member", authorize(&policy, m1, own_collection(&m1, RES, READ)).is_none());
    c.check("ergonomics: own_collection(READ) denied for owner-only viewer", authorize(&policy, viewer, own_collection(&viewer, RES, READ)).is_none());

    // Honest owner-scoped targets preserve deny-by-default without fabricating collection-wide permission.
    let m1_read = authorize(&policy, m1, owner_target(&m1, READ));
    let m1_upd = authorize(&policy, m1, owner_target(&m1, UPDATE));
    let viewer_read = authorize(&policy, viewer, owner_target(&viewer, READ));
    let guest_read = authorize(&policy, guest, owner_target(&guest, READ));
    let cross_owner = authorize(&policy, m1, Target { resource: RES, action: READ, object: 0, account: 10, owner: 2 });
    let cross_tenant = authorize(&policy, m1, Target { resource: RES, action: READ, object: 0, account: 20, owner: 1 });
    c.check(
        "ergonomics: owner-scoped target grants member/viewer and denies guest/other-owner/other-tenant",
        m1_read.is_some() && m1_upd.is_some() && viewer_read.is_some() && guest_read.is_none() && cross_owner.is_none() && cross_tenant.is_none(),
    );
    let (m1_read, m1_upd, viewer_read) = (m1_read.unwrap(), m1_upd.unwrap(), viewer_read.unwrap());
    let admin_read = authorize(&policy, admin, own_collection(&admin, RES, READ)).unwrap();
    let m1_create = authorize(&policy, m1, own_collection(&m1, RES, CREATE)).unwrap();
    let m2_create = authorize(&policy, m2, own_collection(&m2, RES, CREATE)).unwrap();
    let t2_create = authorize(&policy, t2, own_collection(&t2, RES, CREATE)).unwrap();

    let id1 = db.command::<_, (), _>(&m1_create, |tx| Ok(tx.insert(ENTRY, &[(E_TITLE, Value::Text("one".to_string()))])?)).ok().unwrap();
    let id2 = db.command::<_, (), _>(&m2_create, |tx| Ok(tx.insert(ENTRY, &[(E_TITLE, Value::Text("two".to_string()))])?)).ok().unwrap();
    let id3 = db.command::<_, (), _>(&t2_create, |tx| Ok(tx.insert(ENTRY, &[(E_TITLE, Value::Text("three".to_string()))])?)).ok().unwrap();

    let reads = db.read(&m1_read, move |tx| {
        let all = tx.select(Select { entity: ENTRY, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 })?;
        let adv_owner = tx.count(ENTRY, Filter::Cmp { col: Col::Field(E_OWNER), op: CmpOp::Eq, value: Value::Int(2) })?;
        let adv_acct = tx.count(ENTRY, Filter::Cmp { col: Col::Field(E_ACCOUNT), op: CmpOp::Eq, value: Value::Int(20) })?;
        Ok((all.len() == 1 && all[0].id() == id1, adv_owner == 0, adv_acct == 0))
    });
    c.check("ergonomics: owner-only read filters strictly by account and owner", matches!(reads, Ok((true, true, true))));

    let admin_count = db.read(&admin_read, |tx| tx.count(ENTRY, Filter::All)).ok();
    c.check("ergonomics: tenant-wide admin sees own tenant rows only", admin_count == Some(2));

    let viewer_create: Result<i64, CommandError<()>> = db.command(&viewer_read, |tx| Ok(tx.insert(ENTRY, &[(E_TITLE, Value::Text("nope".to_string()))])?));
    c.check("ergonomics: viewer carrier cannot insert", matches!(viewer_create, Err(CommandError::Database(DbError::NotFound))));

    let own_upd: Result<(), CommandError<()>> = db.command(&m1_upd, move |tx| {
        tx.update(ENTRY, id1, &[(E_TITLE, Value::Text("one-edited".to_string()))])?;
        Ok(())
    });
    let other_owner_upd: Result<(), CommandError<()>> = db.command(&m1_upd, move |tx| {
        tx.update(ENTRY, id2, &[(E_TITLE, Value::Text("hijack".to_string()))])?;
        Ok(())
    });
    let other_tenant_upd: Result<(), CommandError<()>> = db.command(&m1_upd, move |tx| {
        tx.update(ENTRY, id3, &[(E_TITLE, Value::Text("hijack".to_string()))])?;
        Ok(())
    });
    c.check(
        "ergonomics: owner-scoped update allows own row and denies other owner/tenant",
        own_upd.is_ok()
            && matches!(other_owner_upd, Err(CommandError::Database(DbError::NotFound)))
            && matches!(other_tenant_upd, Err(CommandError::Database(DbError::NotFound))),
    );

    // Receipt system table is inaccessible via every method on the strict sibling handle.
    let sys_reads = db.read(&admin_read, |tx| {
        Ok((
            matches!(tx.get(RECEIPT, 1), Err(DbError::Misuse(_))),
            matches!(tx.global_get(RECEIPT, 1), Err(DbError::Misuse(_))),
            matches!(tx.global_count(RECEIPT, Filter::All), Err(DbError::Misuse(_))),
        ))
    });
    let sys_write: Result<i64, CommandError<()>> = db.command(&admin_read, |tx| Ok(tx.insert(RECEIPT, &[(0, Value::Text("x".to_string()))])?));
    c.check(
        "ergonomics: strict sibling blocks all receipt_log reads and writes",
        matches!(sys_reads, Ok((true, true, true))) && matches!(sys_write, Err(CommandError::Database(DbError::Misuse(_)))),
    );

    // Contrast: TenantTable::list enforces account only, not owner_only.
    let single_schema = Schema::new(vec![entry_def]).ok().unwrap();
    let def = Arc::clone(single_schema.entity(ENTRY).unwrap());
    let mut tdb = Db::open(MemBackend::new(), single_schema, Vec::new(), default_config()).ok().unwrap();
    tdb.migrate(MigratePolicy::Safe).ok().unwrap();
    let mut table = TenantTable::new(tdb, def, ENTRY, "account", Some("owner")).unwrap();
    for (who, title) in [(m1, "a"), (m2, "b")] {
        let create = authorize(&policy, who, own_collection(&who, RES, CREATE)).unwrap();
        let mut cs = table.for_insert(&create);
        cs.put(E_TITLE, Value::Text(title.to_string()));
        table.insert(&create, cs.validate().ok().unwrap()).ok().unwrap();
    }
    let all_in_tenant = table.list(&m1_read.tenant(), Filter::All, Vec::new()).ok().unwrap();
    let only_owned = table
        .list(&m1_read.tenant(), Filter::Cmp { col: Col::Field(E_OWNER), op: CmpOp::Eq, value: Value::Int(m1.principal() as i64) }, Vec::new())
        .ok()
        .unwrap();
    c.check("ergonomics: TenantTable::list is account-only until caller adds owner filter", all_in_tenant.len() == 2 && only_owned.len() == 1);
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| String::from("build"));
    let mut c = Checks { passed: 0, failed: 0, prefix: String::from("memory") };
    run_scoped_tx_conformance(&mut c, MemBackend::new());
    run_command_conformance(&mut c, MemBackend::new());
    run_ergonomics_conformance(&mut c, MemBackend::new());

    c.prefix = String::from("sqlite");
    let p1 = format!("{}/conf_scoped.sqlite3", dir);
    let p2 = format!("{}/conf_cmd.sqlite3", dir);
    let p3 = format!("{}/conf_ergo.sqlite3", dir);
    for path in [&p1, &p2, &p3] {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", path, suffix));
        }
    }
    run_scoped_tx_conformance(&mut c, SqliteBackend::file(&p1));
    run_command_conformance(&mut c, SqliteBackend::file(&p2));
    run_ergonomics_conformance(&mut c, SqliteBackend::file(&p3));

    let _ = describe(&DbError::NotFound);
    println!("conformance (memory and sqlite): {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
