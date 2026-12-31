//! A Board command run against both database backends.
use cascabel_authz::{authorize, issue_session, open_session, own_collection, Allowed, Hmac, Policy, Rule};
use cascabel_command::{CommandError, ScopedDb, ScopedWrite, Table};
use db_query::{describe, Backend, Col, Connection, DbError, Dir, Filter, MigratePolicy, OpenMode, Select, Statement, TxMode};
use db_runtime::{default_config, Db};
use db_schema::{EntityDef, FieldDef, FieldType, OnDelete, Schema, UniqueDef, Value};
use db_sqlite::{MemBackend, MemConn, SqliteBackend};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};

const CARD: usize = 0;
const HISTORY: usize = 1;
const ACCOUNT: usize = 0;
const OWNER: usize = 1;
const LANE: usize = 2;
const LINK: usize = 3;

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable: false, default: None }
}

fn number(name: &str) -> FieldDef {
    field(name, FieldType::Int { min: 1, max: 10000 })
}

fn schema(on_delete: OnDelete, unique: Vec<usize>) -> Schema {
    let card = EntityDef {
        name: "card".to_string(),
        fields: vec![number("account"), number("owner"), number("lane"), number("serial")],
        uniques: vec![UniqueDef { name: "by_serial".to_string(), fields: unique }],
        checks: Vec::new(),
    };
    let history = EntityDef {
        name: "history".to_string(),
        fields: vec![number("account"), number("owner"), number("lane"),
                     field("card", FieldType::Ref { entity: "card".to_string(), on_delete })],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    match Schema::new(vec![card, history]) {
        Ok(schema) => schema,
        Err(_) => panic!("invalid fixture schema"),
    }
}

fn table(entity: &'static str, resource: u8) -> Table {
    Table { entity, account: "account", owner: Some("owner"), resource,
            read: 1, create: 2, update: 3, delete: 4 }
}

fn policy() -> Policy {
    let mut rules = Vec::new();
    for resource in [1, 2] {
        for action in [1, 2, 3, 4] {
            rules.push(Rule { resource, action, role: 1, owner_only: action >= 3 });
        }
        rules.push(Rule { resource, action: 1, role: 2, owner_only: true });
    }
    Policy::new(rules)
}

fn grant(account: u64, principal: u64, role: u8) -> Allowed {
    let key = Hmac::new(b"fixture only");
    let cookie = issue_session(&key, &[0; 16], principal, account, role, 100);
    let who = open_session(&key, &cookie, 1).unwrap().subject();
    let entry = Policy::new(vec![Rule { resource: 9, action: 1, role, owner_only: false }]);
    authorize(&entry, who, own_collection(&who, 9, 1)).unwrap()
}

enum Refusal { Locked }
type Outcome<T> = Result<T, CommandError<Refusal>>;

fn success<T>(result: Outcome<T>) -> T {
    match result {
        Ok(value) => value,
        Err(CommandError::Database(e)) => panic!("database: {}", describe(&e)),
        Err(CommandError::Refused(_)) => panic!("unexpected refusal"),
    }
}

fn create<B: Backend>(db: &mut ScopedDb<B>, who: &Allowed) -> i64 {
    success(db.command(who, |tx| Ok(tx.insert(CARD, &[(LANE, Value::Int(1)), (3, Value::Int(7))])?)))
}

fn move_card<C: Connection>(tx: &mut ScopedWrite<C>, card: i64, lane: i64) -> Outcome<i64> {
    tx.update(CARD, card, &[(LANE, Value::Int(lane))])?;
    let id = tx.insert(HISTORY, &[(LINK, Value::Int(card)), (LANE, Value::Int(lane))])?;
    assert!(tx.read().get(HISTORY, id)?.is_some());
    Ok(id)
}

fn check_state<B: Backend>(db: &ScopedDb<B>, who: &Allowed, card: i64, lane: i64, count: u64) {
    let result = db.read(who, move |tx| {
        let row = tx.get(CARD, card)?.unwrap();
        assert!(row.int(LANE) == lane);
        assert!(tx.count(HISTORY, Filter::All)? == count);
        assert!(tx.referencing(HISTORY, LINK, card)?.len() as u64 == count);
        Ok(())
    });
    if let Err(e) = result {
        panic!("read: {}", describe(&e));
    }
}

fn invalid_schema(on_delete: OnDelete, unique: Vec<usize>) {
    let schema = schema(on_delete, unique);
    let raw = match Db::open(MemBackend::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    assert!(ScopedDb::new(raw, policy(), vec![table("card", 1), table("history", 2)]).is_err());
}

fn suite<B: Backend>(backend: B) {
    let mut raw = match Db::open(backend, schema(OnDelete::Restrict, vec![ACCOUNT, 3]), Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = raw.migrate(MigratePolicy::Safe) {
        panic!("migrate: {}", describe(&e));
    }
    assert!(ScopedDb::new(raw.split(), policy(), vec![table("card", 1)]).is_err());
    let mut bad = table("card", 1);
    bad.owner = Some("account");
    assert!(ScopedDb::new(raw.split(), policy(), vec![bad, table("history", 2)]).is_err());
    let mut db = ScopedDb::new(raw, policy(), vec![table("card", 1), table("history", 2)]).unwrap();
    let alice = grant(1, 10, 1);
    let bob = grant(2, 20, 1);
    let colleague = grant(1, 30, 1);
    let reader = grant(1, 30, 2);
    let invalid = grant(0, 10, 1);
    assert!(matches!(db.read(&invalid, |_| Ok(())), Err(DbError::Misuse(_))));
    let first = create(&mut db, &alice);
    let second = create(&mut db, &bob);
    assert!(first != second);
    let denied: Outcome<()> = db.command(&alice, move |tx| {
        move_card(tx, first, 2)?;
        Err(CommandError::Refused(Refusal::Locked))
    });
    assert!(matches!(denied, Err(CommandError::Refused(Refusal::Locked))));
    check_state(&db, &alice, first, 1, 0);

    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    let history = success(db.command(&alice, move |tx| {
        let id = move_card(tx, first, 3)?;
        if counter.fetch_add(1, Ordering::Relaxed) == 0 {
            return Err(CommandError::Database(DbError::Busy));
        }
        Ok(id)
    }));
    assert!(attempts.load(Ordering::Relaxed) == 2);
    check_state(&db, &alice, first, 3, 1);
    check_state(&db, &bob, second, 1, 0);
    assert!(db.read(&bob, move |tx| {
        assert!(tx.get(CARD, first)?.is_none());
        assert!(tx.get_by(CARD, 0, &[Value::Int(1), Value::Int(7)])?.is_none());
        assert!(tx.get_by(CARD, 0, &[Value::Int(2), Value::Int(7)])?.is_some());
        assert!(tx.referencing(HISTORY, LINK, first)?.is_empty());
        let rows = tx.select(Select { entity: CARD, filter: Filter::Or(vec![Filter::All, Filter::All]),
                                      order: vec![(Col::Id, Dir::Asc)], limit: Some(1), offset: 0 })?;
        assert!(rows.len() == 1 && rows[0].id() == second);
        assert!(rows[0].int(ACCOUNT) == 2 && rows[0].int(OWNER) == 20);
        Ok(())
    }).is_ok());
    assert!(db.read(&reader, |tx| tx.count(CARD, Filter::All)).ok() == Some(0));
    assert!(db.read(&colleague, |tx| tx.count(CARD, Filter::All)).ok() == Some(1));
    let denied_create: Outcome<i64> = db.command(&reader, |tx| Ok(tx.insert(CARD, &[])?));
    assert!(matches!(denied_create, Err(CommandError::Database(DbError::NotFound))));
    let refused: Outcome<()> = db.command(&colleague, move |tx| Ok(tx.update(CARD, first, &[])?));
    assert!(matches!(refused, Err(CommandError::Database(DbError::NotFound))));
    let result: Outcome<()> = db.command(&bob, move |tx| {
        assert!(matches!(tx.update(CARD, first, &[]), Err(DbError::NotFound)));
        assert!(matches!(tx.delete(HISTORY, history), Err(DbError::NotFound)));
        assert!(matches!(tx.insert(HISTORY, &[(LINK, Value::Int(first)), (LANE, Value::Int(1))]), Err(DbError::NotFound)));
        assert!(matches!(tx.update(CARD, second, &[(OWNER, Value::Int(22))]), Err(DbError::Misuse(_))));
        assert!(matches!(tx.insert(CARD, &[(ACCOUNT, Value::Int(1))]), Err(DbError::Misuse(_))));
        assert!(matches!(tx.update(CARD, second, &[(ACCOUNT, Value::Int(1))]), Err(DbError::Misuse(_))));
        Ok(())
    });
    success(result);
    let failed: Outcome<()> = db.command(&alice, move |tx| {
        tx.update(CARD, first, &[(LANE, Value::Int(4))])?;
        tx.update(HISTORY, history, &[(LINK, Value::Int(second))])?;
        Ok(())
    });
    assert!(matches!(failed, Err(CommandError::Database(DbError::NotFound))));
    check_state(&db, &alice, first, 3, 1);
    success(db.command(&alice, move |tx| {
        assert!(tx.delete(HISTORY, history)?);
        assert!(tx.delete(CARD, first)?);
        Ok(())
    }));
    check_state(&db, &bob, second, 1, 0);
}

fn repeated_owned<B: Backend>(raw: &mut Db<B>) {
    let card = || table("card", 1);
    let ownerless = || Table { owner: None, ..card() };
    let mut repeat = |first, second| ScopedDb::strict(raw.split(), policy())
        .owned(first)
        .owned(second)
        .global("country")
        .system("sys")
        .finish();
    let alice = grant(1, 10, 1);
    for db in [repeat(card(), card()).unwrap(), repeat(ownerless(), ownerless()).unwrap()] {
        assert!(matches!(db.read(&alice, |tx| tx.count(CARD, Filter::All)), Ok(0)),
                "an identical repeat must keep the card readable");
    }

    let binding = "strict command: card declared twice with different owner, resource or actions";
    let class = "strict command: card classified twice with conflicting kinds";
    for changed_first in [false, true] {
        let changed = Table { delete: 1, ..ownerless() };
        let result = if changed_first { repeat(changed, ownerless()) } else { repeat(ownerless(), changed) };
        assert!(matches!(result, Err(e) if e == binding),
                "expected ownerless delete conflict, changed first = {}", changed_first);

        for (field, changed, expected) in [
            ("account", Table { account: "lane", ..card() }, class),
            ("owner presence", ownerless(), binding),
            ("owner column", Table { owner: Some("lane"), ..card() }, binding),
            ("resource", table("card", 2), binding),
            ("read", Table { read: 2, ..card() }, binding),
            ("create", Table { create: 3, ..card() }, binding),
            ("update", Table { update: 4, ..card() }, binding),
            ("delete", Table { delete: 1, ..card() }, binding),
        ] {
            let result = if changed_first { repeat(changed, card()) } else { repeat(card(), changed) };
            assert!(matches!(result, Err(e) if e == expected),
                    "expected {} conflict, changed first = {}", field, changed_first);
        }
    }
}

fn strict_suite<B: Backend>(backend: B) {
    let country = EntityDef {
        name: "country".to_string(),
        fields: vec![field("code", text())],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let sys = EntityDef {
        name: "sys".to_string(),
        fields: vec![field("note", text())],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let card = EntityDef {
        name: "card".to_string(),
        fields: vec![number("account"), number("owner"), number("lane")],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let schema = Schema::new(vec![card, country, sys]).ok().unwrap();
    let mut raw = Db::open(backend, schema, Vec::new(), default_config()).ok().unwrap();
    assert!(raw.migrate(MigratePolicy::Safe).is_ok());

    repeated_owned(&mut raw);

    // Unclassified refused
    assert!(ScopedDb::strict(raw.split(), policy())
        .owned(table("card", 1))
        .global("country")
        .finish()
        .is_err());
    // Conflicting refused
    assert!(ScopedDb::strict(raw.split(), policy())
        .owned(table("card", 1))
        .global("country")
        .system("country")
        .system("sys")
        .finish()
        .is_err());

    let (cid, sid) = raw
        .transaction(|tx| {
            let cd = Arc::clone(tx.schema().entity(1).unwrap());
            let mut cs = db_schema::Changeset::for_insert(&cd);
            cs.put(0, Value::Text("DE".to_string()));
            let cid = tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
            let sd = Arc::clone(tx.schema().entity(2).unwrap());
            let mut ss = db_schema::Changeset::for_insert(&sd);
            ss.put(0, Value::Text("internal".to_string()));
            let sid = tx.insert(&ss.validate().map_err(DbError::Invalid)?)?;
            Ok((cid, sid))
        })
        .ok()
        .unwrap();

    let mut db = ScopedDb::strict(raw, policy())
        .owned(table("card", 1))
        .global("country")
        .system("sys")
        .finish()
        .unwrap();
    let alice = grant(1, 10, 1);
    let r = db.read(&alice, move |tx| {
        assert!(tx.global_get(1, cid)?.is_some());
        assert!(tx.global_count(1, Filter::All)? == 1);
        assert!(matches!(tx.global_get(0, 1), Err(DbError::NotFound)));
        assert!(matches!(tx.global_get(2, sid), Err(DbError::Misuse(_))));
        assert!(matches!(tx.get(1, cid), Err(DbError::Misuse(_))));
        assert!(matches!(tx.get(2, sid), Err(DbError::Misuse(_))));
        Ok(())
    });
    assert!(r.is_ok());
    let w: Outcome<i64> = db.command(&alice, |tx| Ok(tx.insert(1, &[(0, Value::Text("FR".to_string()))])?));
    assert!(matches!(w, Err(CommandError::Database(DbError::Misuse(_)))));
}

/// Two tables that hold the account in different columns. A row is right only when the check looks at the
/// account column of the row's own table, so another table's number refuses it.
fn moved_account<B: Backend>(backend: B) {
    let (near, far) = (0, 1);
    let def = |name: &str, columns: [&str; 2]| EntityDef {
        name: name.to_string(),
        fields: columns.iter().map(|c| number(c)).collect(),
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let schema = Schema::new(vec![def("near", ["account", "lane"]), def("far", ["lane", "account"])]).ok().unwrap();
    let mut raw = Db::open(backend, schema, Vec::new(), default_config()).ok().unwrap();
    assert!(raw.migrate(MigratePolicy::Safe).is_ok());
    let table = |entity, resource| Table { entity, account: "account", owner: None, resource,
                                           read: 1, create: 2, update: 3, delete: 4 };
    let mut rules = Vec::new();
    for resource in [1, 2] {
        for action in [1, 2, 3] {
            rules.push(Rule { resource, action, role: 1, owner_only: false });
        }
    }
    let mut db = ScopedDb::new(raw, Policy::new(rules), vec![table("near", 1), table("far", 2)]).unwrap();
    let alice = grant(1, 10, 1);
    for (entity, account, lane) in [(near, 0, 1), (far, 1, 0)] {
        let id = success(db.command(&alice, move |tx| Ok(tx.insert(entity, &[(lane, Value::Int(5))])?)));
        success(db.command(&alice, move |tx| Ok(tx.update(entity, id, &[(lane, Value::Int(6))])?)));
        let kept = db.read(&alice, move |tx| {
            Ok(matches!(tx.get(entity, id)?, Some(row) if row.int(account) == 1 && row.int(lane) == 6))
        });
        assert!(matches!(kept, Ok(true)));
    }
}

/// No rule here is owner-only and the table names no owner, so only the account keeps bob from alice's row.
fn other_account<B: Backend>(backend: B) {
    let def = EntityDef {
        name: "note".to_string(),
        fields: vec![number("account"), number("lane")],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let schema = Schema::new(vec![def]).ok().unwrap();
    let mut raw = Db::open(backend, schema, Vec::new(), default_config()).ok().unwrap();
    assert!(raw.migrate(MigratePolicy::Safe).is_ok());
    let mut rules = Vec::new();
    for action in [1, 2, 3, 4] {
        rules.push(Rule { resource: 1, action, role: 1, owner_only: false });
    }
    let table = Table { entity: "note", account: "account", owner: None, resource: 1,
                        read: 1, create: 2, update: 3, delete: 4 };
    let mut db = ScopedDb::new(raw, Policy::new(rules), vec![table]).unwrap();
    let alice = grant(1, 10, 1);
    let colleague = grant(1, 30, 1);
    let bob = grant(2, 20, 1);
    let id = success(db.command(&alice, |tx| Ok(tx.insert(0, &[(1, Value::Int(5))])?)));

    let updated: Outcome<()> = db.command(&bob, move |tx| Ok(tx.update(0, id, &[(1, Value::Int(6))])?));
    assert!(matches!(updated, Err(CommandError::Database(DbError::NotFound))), "bob's update of alice's row");
    // 0 is no valid lane. The answer must still be "not found": the stored row is looked up first.
    let invalid: Outcome<()> = db.command(&bob, move |tx| Ok(tx.update(0, id, &[(1, Value::Int(0))])?));
    assert!(matches!(invalid, Err(CommandError::Database(DbError::NotFound))), "bob's invalid update of alice's row");
    let deleted: Outcome<bool> = db.command(&bob, move |tx| Ok(tx.delete(0, id)?));
    assert!(matches!(deleted, Err(CommandError::Database(DbError::NotFound))), "bob's delete of alice's row");
    let kept = db.read(&alice, move |tx| {
        Ok(matches!(tx.get(0, id)?, Some(row) if row.int(0) == 1 && row.int(1) == 5))
    });
    assert!(matches!(kept, Ok(true)), "alice's row is unchanged");

    // The same calls work for another principal of alice's account.
    let own: Outcome<()> = db.command(&colleague, move |tx| Ok(tx.update(0, id, &[(1, Value::Int(0))])?));
    assert!(matches!(own, Err(CommandError::Database(DbError::Invalid(_)))), "a colleague's invalid update");
    success(db.command(&colleague, move |tx| Ok(tx.update(0, id, &[(1, Value::Int(6))])?)));
    assert!(success(db.command(&colleague, move |tx| Ok(tx.delete(0, id)?))), "a colleague's delete");
}

/// Simulate one faulty lookup. The scoped query finds no card, but the backend
/// returns the stored card with the requested id from another account.
struct WrongReply(MemBackend, Arc<Mutex<Option<i64>>>);
struct WrongReplyConn(MemConn, Arc<Mutex<Option<i64>>>);

impl Backend for WrongReply {
    type Conn = WrongReplyConn;
    fn connect(&self, mode: OpenMode) -> Result<WrongReplyConn, DbError> {
        Ok(WrongReplyConn(self.0.connect(mode)?, self.1.clone()))
    }
}

impl Connection for WrongReplyConn {
    fn query(&mut self, schema: &Schema, stmt: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
        let rows = self.0.query(schema, stmt)?;
        if let Statement::Select(query) = stmt {
            if query.entity == CARD {
                if let Some(id) = self.1.lock().unwrap().take() {
                    assert!(rows.is_empty());
                    let card = self.0.query(schema, &Statement::Select(db_query::by_id(CARD, id)))?;
                    assert!(card.len() == 1);
                    return Ok(card);
                }
            }
        }
        Ok(rows)
    }
    fn execute(&mut self, schema: &Schema, stmt: &Statement) -> Result<db_query::Outcome, DbError> {
        self.0.execute(schema, stmt)
    }
    fn begin(&mut self, mode: TxMode) -> Result<(), DbError> { self.0.begin(mode) }
    fn commit(&mut self) -> Result<(), DbError> { self.0.commit() }
    fn rollback(&mut self) -> Result<(), DbError> { self.0.rollback() }
    fn in_transaction(&self) -> bool { self.0.in_transaction() }
    fn is_broken(&self) -> bool { self.0.is_broken() }
    fn reset_session(&mut self) -> Result<(), DbError> { self.0.reset_session() }
}

fn update_rechecks_account() {
    let reply = Arc::new(Mutex::new(None));
    let backend = WrongReply(MemBackend::new(), reply.clone());
    let mut raw = Db::open(backend, schema(OnDelete::Restrict, vec![ACCOUNT, 3]), Vec::new(), default_config()).ok().unwrap();
    assert!(raw.migrate(MigratePolicy::Safe).is_ok());
    let mut db = ScopedDb::new(raw, policy(), vec![table("card", 1), table("history", 2)]).unwrap();
    // Same principal in both accounts, so the owner check succeeds in both.
    let alice = grant(1, 10, 1);
    let other = grant(2, 10, 1);
    let id = create(&mut db, &alice);
    *reply.lock().unwrap() = Some(id);
    // Commit even on refusal so a premature write would be visible.
    let result = success(db.command(&other, move |tx| Ok(tx.update(CARD, id, &[(LANE, Value::Int(2))]))));
    assert!(reply.lock().unwrap().is_none(), "the lookup must receive the wrong card");
    assert!(matches!(result, Err(DbError::NotFound)), "update must refuse a stored card from another account");
    check_state(&db, &alice, id, 1, 0);
    success(db.command(&alice, move |tx| Ok(tx.update(CARD, id, &[(LANE, Value::Int(2))])?)));
    check_state(&db, &alice, id, 2, 0);
}

fn text() -> FieldType {
    FieldType::Text { min_len: 1, max_len: 100 }
}

fn main() {
    invalid_schema(OnDelete::Cascade, vec![ACCOUNT, 3]);
    invalid_schema(OnDelete::Restrict, vec![3]);
    suite(MemBackend::new());
    strict_suite(MemBackend::new());
    moved_account(MemBackend::new());
    other_account(MemBackend::new());
    update_rechecks_account();
    println!("scoped command: memory passed");
    suite(SqliteBackend::file("board.sqlite3"));
    strict_suite(SqliteBackend::file("strict.sqlite3"));
    moved_account(SqliteBackend::file("moved.sqlite3"));
    other_account(SqliteBackend::file("other.sqlite3"));
    println!("scoped command: SQLite passed");
}
