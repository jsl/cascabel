use cascabel_authz::{Hmac, Policy, Rule, authorize, issue_session, open_session, own_collection, Allowed};
use cascabel_command::{CommandError, Table};
use cascabel_delivery::{bind, receipt_entity, Commands, Failure, Outcome, Relay, Reply};
use cascabel_delivery_jobs::enqueue;
use cascabel_jobs_worker::{Backoff, Claim, Delivery, ManualClock, NoLog, OutboxDecl, Registry, Settled, entities, outbox_entities};
use db_query::{Backend, DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::{MemBackend, SqliteBackend};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn grant(account: u64, principal: u64) -> Allowed {
    let key = Hmac::new(b"fixture");
    let token = issue_session(&key, &[1; 16], principal, account, 1, 10);
    let who = open_session(&key, &token, 1).unwrap().subject();
    let policy = Policy::new(vec![Rule { resource: 1, action: 1, role: 1, owner_only: false }]);
    authorize(&policy, who, own_collection(&who, 1, 1)).unwrap()
}

fn open<B: Backend>(backend: B, defs: Vec<EntityDef>) -> Db<B> {
    let mut config = default_config();
    config.readers = 1;
    let mut db = Db::open(backend, Schema::new(defs).ok().unwrap(), Vec::new(), config).ok().unwrap();
    assert!(db.migrate(MigratePolicy::Safe).is_ok());
    db
}

fn setup<B: Backend>(backend: B) -> (Commands<B>, Relay<B>, Db<B>) {
    let int = |name: &str| FieldDef { name: name.to_string(), ty: FieldType::Int { min: 1, max: 999 },
                                     nullable: false, default: None };
    let item = EntityDef { name: "move".to_string(), fields: vec![int("account"), int("owner"), int("lane")],
                           checks: Vec::new(), uniques: Vec::new() };
    let mut db = open(backend, vec![item, receipt_entity()]);
    let (commands, relay) = handles(&mut db);
    (commands, relay, db)
}

fn handles<B: Backend>(db: &mut Db<B>) -> (Commands<B>, Relay<B>) {
    let table = Table { entity: "move", account: "account", owner: Some("owner"), resource: 1,
                        read: 1, create: 1, update: 1, delete: 1 };
    let policy = Policy::new(vec![Rule { resource: 1, action: 1, role: 1, owner_only: false }]);
    bind(db.split(), policy, vec![table]).unwrap()
}

fn count<B: Backend>(db: &Db<B>, entity: usize) -> u64 {
    db.read(move |tx| tx.count(entity, Filter::All)).ok().unwrap()
}

fn execute<B: Backend>(commands: &mut Commands<B>, who: &Allowed, lane: u8,
                       permitted: bool, attempts: Arc<AtomicUsize>) -> Result<Reply, Failure<u8>> {
    commands.execute(who, "move_v1", "request_1", vec![lane],
        move |_| if permitted { Ok(()) } else { Err(CommandError::Refused(1)) },
        move |tx, input| {
            let id = tx.insert(0, &[(2, Value::Int(input[0] as i64))])?;
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(CommandError::Database(DbError::Busy));
            }
            Ok(Outcome { bytes: vec![id as u8], effect: Some(input.to_vec()) })
        })
}

fn memory() {
    let (mut commands, mut relay, mut db) = setup(MemBackend::new());
    let who = grant(1, 1);
    let refused: Result<Reply, Failure<u8>> = commands.execute(&who, "move_v1", "request_1", vec![1],
        |_| Ok(()), |tx, _| {
            tx.insert(0, &[(2, Value::Int(2))])?;
            Err(CommandError::Refused(2))
        });
    assert!(matches!(refused, Err(Failure::Refused(2))));
    let invalid: Result<Reply, Failure<u8>> = commands.execute(&who, "move_v1", "request_1", vec![1],
        |_| Ok(()), |tx, _| {
            assert!(tx.delete(1, 1).is_err());
            assert!(tx.read().get(1, 1).is_err());
            tx.insert(0, &[(2, Value::Int(3))])?;
            Ok(Outcome { bytes: vec![], effect: Some(vec![0; 65537]) })
        });
    assert!(matches!(invalid, Err(Failure::Database(DbError::Invalid(_)))));
    assert!(count(&db, 0) == 0 && count(&db, 1) == 0);
    let tries = Arc::new(AtomicUsize::new(0));
    let one = execute(&mut commands, &who, 2, true, tries.clone()).ok().unwrap();
    let two = execute(&mut commands, &who, 2, true, tries.clone()).ok().unwrap();
    assert!(!one.replayed && two.replayed && one.receipt == two.receipt && one.bytes == two.bytes);
    assert!(matches!(execute(&mut commands, &who, 2, false, tries.clone()), Err(Failure::Refused(1))));
    assert!(matches!(execute(&mut commands, &who, 3, true, tries.clone()), Err(Failure::Conflict)));
    assert!(tries.load(Ordering::SeqCst) == 2 && count(&db, 0) == 1 && count(&db, 1) == 1);
    assert!(relay.forward_one(|_| Err(DbError::Closed)).is_err());
    assert!(relay.forward_one(|e| { assert!(e.body == vec![2]); Ok(()) }).ok() == Some(Some(one.receipt)));
    assert!(relay.forward_one(|_| panic!("duplicate")).ok() == Some(None));
    for other in [grant(1, 2), grant(2, 1)] {
        assert!(!execute(&mut commands, &other, 2, true, tries.clone()).ok().unwrap().replayed);
    }
    assert!(count(&db, 0) == 3 && count(&db, 1) == 3);
    // Two different entry points race on the same pool. Both must observe one commit.
    let (mut other, _) = handles(&mut db);
    let once = Arc::new(AtomicUsize::new(1));
    let worker = once.clone();
    let task = std::thread::spawn(move || {
        execute(&mut other, &grant(3, 1), 4, true, worker).ok().unwrap()
    });
    let a = execute(&mut commands, &grant(3, 1), 4, true, once.clone()).ok().unwrap();
    let b = task.join().unwrap();
    assert!(a.receipt == b.receipt && a.replayed != b.replayed);
    assert!(once.load(Ordering::SeqCst) == 2 && count(&db, 0) == 4);
    println!("memory: rollback, retry, conflict, authorization, scope and concurrent replay passed");
}

fn deliver(sent: &AtomicUsize, item: Delivery<Vec<u8>>, claim: Claim) -> Settled {
    assert!(item.item() == &vec![2]);
    sent.fetch_add(1, Ordering::SeqCst);
    claim.complete()
}

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    if mode == "memory" { memory(); return; }
    let (mut commands, mut relay, db) = setup(SqliteBackend::file("app.sqlite3"));
    let tries = Arc::new(AtomicUsize::new(0));
    let reply = execute(&mut commands, &grant(1, 1), 2, true, tries.clone()).ok().unwrap();
    assert!(count(&db, 0) == 1 && count(&db, 1) == 1 && reply.bytes == vec![1]);
    if mode == "committed" {
        assert!(!reply.replayed);
        std::process::exit(41);
    }
    assert!(reply.replayed && tries.load(Ordering::SeqCst) == 0);
    let mut defs = entities();
    defs.extend(outbox_entities());
    let mut queue = open(SqliteBackend::file("jobs.sqlite3"), defs);
    let kind = OutboxDecl::new("move_notice", 3, Backoff::exponential(10, 100).ok().unwrap(), 30000).ok().unwrap();
    let registry = Registry::new().deliver(&kind, deliver);
    let jobs = registry.open(queue.schema(), Arc::new(ManualClock::at(1000)), Arc::new(NoLog)).ok().unwrap();
    let posted = relay.forward_one(|intent| {
        enqueue(&mut queue, &jobs, 42, kind, intent, |event| event.body)?;
        if mode == "forwarded" { std::process::exit(42); }
        Ok(())
    });
    assert!(posted.ok() == Some(Some(reply.receipt)));
    assert!(jobs.parcels(&queue).ok().unwrap().len() == 1);
    let sent = AtomicUsize::new(0);
    assert!(matches!(registry.work_one(&mut queue, &jobs, &sent), Ok(Some(_))));
    assert!(matches!(registry.work_one(&mut queue, &jobs, &sent), Ok(None)));
    assert!(sent.load(Ordering::SeqCst) == 1);
    assert!(relay.forward_one(|_| panic!("duplicate")).ok() == Some(None));
    println!("SQLite: committed reply recovered and duplicate job handoff deduplicated");
}
