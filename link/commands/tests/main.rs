use cascabel_authz::{Hmac, Policy, Rule, authorize, issue_session, open_session, own_collection, Allowed};
use cascabel_command::{CommandError, Table};
use cascabel_delivery::{bind, receipt_entity, Commands, Failure, Outcome, Relay, Reply};
use cascabel_delivery_jobs::enqueue;
use cascabel_jobs_worker::{Backoff, Claim, Delivery, ManualClock, NoLog, OutboxDecl, Registry, Settled, entities, outbox_entities};
use db_query::{Backend, DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db, RetryPolicy};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, IssueCode, Schema, Target, Value};
use db_sqlite::{MemBackend, SqliteBackend, SqliteConfig};
use std::sync::{Arc, Barrier};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

fn execute_with_key<B: Backend>(commands: &mut Commands<B>, who: &Allowed, key: &str,
                                lane: u8) -> Result<Reply, Failure<u8>> {
    commands.execute(who, "move_v1", key, vec![lane],
        |_| Ok(()),
        |tx, input| {
            let id = tx.insert(0, &[(2, Value::Int(input[0] as i64))])?;
            Ok(Outcome { bytes: vec![id as u8], effect: None })
        })
}

fn repeat_str(unit: &str, count: usize) -> String {
    let mut out = String::with_capacity(unit.len() * count);
    let mut i = 0;
    while i < count {
        out.push_str(unit);
        i += 1;
    }
    out
}

fn utf8_chars(s: &str) -> usize {
    let mut n = 0;
    for &b in s.as_bytes() {
        if (b & 0xC0) != 0x80 {
            n += 1;
        }
    }
    n
}

fn key_case(label: &'static str, key: String, expected_bytes: usize, expected_chars: usize,
            accepted: bool) -> (&'static str, String, bool) {
    assert!(key.len() == expected_bytes, "{}: bytes {} != {}", label, key.len(), expected_bytes);
    assert!(utf8_chars(&key) == expected_chars, "{}: chars {} != {}", label, utf8_chars(&key), expected_chars);
    (label, key, accepted)
}

fn key_cases() -> Vec<(&'static str, String, bool)> {
    let mut e64a = repeat_str("\u{00e9}", 64);
    e64a.push('a');
    let mut e127a = repeat_str("\u{00e9}", 127);
    e127a.push('a');
    let mut eur42ab = repeat_str("\u{20ac}", 42);
    eur42ab.push_str("ab");
    let mut eur85a = repeat_str("\u{20ac}", 85);
    eur85a.push('a');
    let mut emj32a = repeat_str("\u{1f600}", 32);
    emj32a.push('a');
    let mut emj63abc = repeat_str("\u{1f600}", 63);
    emj63abc.push_str("abc");
    vec![
        // ASCII boundaries: 0, 1, 127, 128, 129, 255, 256 bytes == chars
        key_case("ascii_0", String::new(), 0, 0, false),
        key_case("ascii_1", repeat_str("a", 1), 1, 1, true),
        key_case("ascii_127", repeat_str("a", 127), 127, 127, true),
        key_case("ascii_128", repeat_str("a", 128), 128, 128, true),
        key_case("ascii_129", repeat_str("a", 129), 129, 129, false),
        key_case("ascii_255", repeat_str("a", 255), 255, 255, false),
        key_case("ascii_256", repeat_str("a", 256), 256, 256, false),
        // 2-byte UTF-8 (é): byte cap applies even when chars <= 128
        key_case("utf8_2b_128B", repeat_str("\u{00e9}", 64), 128, 64, true),
        key_case("utf8_2b_129B", e64a, 129, 65, false),
        key_case("utf8_2b_130B", repeat_str("\u{00e9}", 65), 130, 65, false),
        key_case("utf8_2b_255B", e127a, 255, 128, false),
        key_case("utf8_2b_256B", repeat_str("\u{00e9}", 128), 256, 128, false),
        // 3-byte UTF-8 (€)
        key_case("utf8_3b_128B", eur42ab, 128, 44, true),
        key_case("utf8_3b_129B", repeat_str("\u{20ac}", 43), 129, 43, false),
        key_case("utf8_3b_255B", repeat_str("\u{20ac}", 85), 255, 85, false),
        key_case("utf8_3b_256B", eur85a, 256, 86, false),
        // 4-byte UTF-8 (😀)
        key_case("utf8_4b_128B", repeat_str("\u{1f600}", 32), 128, 32, true),
        key_case("utf8_4b_129B", emj32a, 129, 33, false),
        key_case("utf8_4b_132B", repeat_str("\u{1f600}", 33), 132, 33, false),
        key_case("utf8_4b_255B", emj63abc, 255, 66, false),
        key_case("utf8_4b_256B", repeat_str("\u{1f600}", 64), 256, 64, false),
    ]
}

fn check_key_boundaries<B: Backend>(backend_name: &str, commands: &mut Commands<B>, db: &Db<B>) {
    let who = grant(9, 1);
    let mut accepted_count: u64 = 0;
    for (label, key, expected_ok) in key_cases() {
        let res = execute_with_key(commands, &who, &key, 1);
        if expected_ok {
            let first = res.ok().unwrap();
            assert!(!first.replayed, "{}/{}: first call unexpectedly replayed", backend_name, label);
            let second = execute_with_key(commands, &who, &key, 1).ok().unwrap();
            assert!(second.replayed && second.receipt == first.receipt,
                    "{}/{}: replay mismatch", backend_name, label);
            accepted_count += 1;
            println!("key {}/{} bytes={} chars={}: Ok", backend_name, label, key.len(), utf8_chars(&key));
        } else {
            let err = match res {
                Err(Failure::Database(DbError::Misuse(msg))) => msg,
                _ => panic!("{}/{}: expected Failure::Database(DbError::Misuse)", backend_name, label),
            };
            assert!(err == "invalid request identity or size",
                    "{}/{}: unexpected misuse message: {}", backend_name, label, err);
            println!("key {}/{} bytes={} chars={}: Misuse({})", backend_name, label, key.len(), utf8_chars(&key), err);
        }
        assert!(count(db, 0) == accepted_count && count(db, 1) == accepted_count,
                "{}/{}: row count changed unexpectedly", backend_name, label);
    }

    // Operation name boundary (64 UTF-8 bytes)
    let name_64 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let name_65 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let name_utf8_66 = "\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}";
    let empty_name: Result<Reply, Failure<u8>> = commands.execute(&who, "", "op_empty", vec![1], |_| Ok(()),
        |_, _| Ok(Outcome { bytes: vec![], effect: None }));
    assert!(matches!(empty_name, Err(Failure::Database(DbError::Misuse(_)))));
    let ok_name_64: Result<Reply, Failure<u8>> = commands.execute(&who, name_64, "op_64", vec![1], |_| Ok(()),
        |tx, _| { tx.insert(0, &[(2, Value::Int(1))])?; Ok(Outcome { bytes: vec![], effect: None }) });
    assert!(ok_name_64.is_ok());
    let bad_name_65: Result<Reply, Failure<u8>> = commands.execute(&who, name_65, "op_65", vec![1], |_| Ok(()),
        |_, _| Ok(Outcome { bytes: vec![], effect: None }));
    assert!(matches!(bad_name_65, Err(Failure::Database(DbError::Misuse(_)))));
    let bad_name_utf8: Result<Reply, Failure<u8>> = commands.execute(&who, name_utf8_66, "op_utf8", vec![1], |_| Ok(()),
        |_, _| Ok(Outcome { bytes: vec![], effect: None }));
    assert!(matches!(bad_name_utf8, Err(Failure::Database(DbError::Misuse(_)))));
    assert!(count(db, 0) == accepted_count + 1 && count(db, 1) == accepted_count + 1);

    // Direct schema/changeset validation (bypassing Commands::execute pre-check) confirms byte bounds.
    let receipt_def = db.schema().entity(1).unwrap();
    let check_direct = |k: &str, want: Option<IssueCode>| {
        let mut cs = Changeset::for_insert(receipt_def);
        cs.put(0, Value::Int(1));
        cs.put(1, Value::Int(1));
        cs.put(2, Value::Text("1:1:0:move_v1".to_string()));
        cs.put(3, Value::Text(k.to_string()));
        cs.put(4, Value::Blob(vec![]));
        cs.put(5, Value::Blob(vec![]));
        cs.put(6, Value::Blob(vec![]));
        cs.put(7, Value::Int(0));
        match (cs.validate(), want) {
            (Ok(_), None) => {}
            (Err(issues), Some(code)) => {
                assert!(issues.len() == 1 && issues[0].target == Target::Field(3) && issues[0].code == code,
                        "{}: unexpected schema issues for key len {}", backend_name, k.len());
            }
            _ => panic!("{}: schema validation mismatch for key len {}", backend_name, k.len()),
        }
    };
    check_direct("", Some(IssueCode::TooShort));
    check_direct(&repeat_str("a", 128), None);
    check_direct(&repeat_str("a", 129), Some(IssueCode::TooLong));
    check_direct(&repeat_str("\u{00e9}", 64), None);
    check_direct(&repeat_str("\u{20ac}", 43), Some(IssueCode::TooLong));
    check_direct(&repeat_str("\u{1f600}", 32), None);
    check_direct(&repeat_str("\u{1f600}", 33), Some(IssueCode::TooLong));
    println!("{}: key length and multibyte UTF-8 boundaries passed", backend_name);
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
    let (mut bcmd, _, bdb) = setup(MemBackend::new());
    check_key_boundaries("mem", &mut bcmd, &bdb);
}

fn open_sqlite_file(path: &str, busy_timeout_ms: u32, max_attempts: u32, migrate: bool) -> Db<SqliteBackend> {
    let int = |name: &str| FieldDef { name: name.to_string(), ty: FieldType::Int { min: 1, max: 999 },
                                     nullable: false, default: None };
    let item = EntityDef { name: "move".to_string(), fields: vec![int("account"), int("owner"), int("lane")],
                           checks: Vec::new(), uniques: Vec::new() };
    let mut config = default_config();
    config.readers = 1;
    config.retry = RetryPolicy { max_attempts, base_delay_ms: 2, max_delay_ms: 50 };
    let backend = SqliteBackend::with_config(SqliteConfig {
        path: path.to_string(),
        busy_timeout_ms,
        statement_cache: 64,
    });
    let mut db = Db::open(backend, Schema::new(vec![item, receipt_entity()]).ok().unwrap(), Vec::new(), config).ok().unwrap();
    if migrate {
        assert!(db.migrate(MigratePolicy::Safe).is_ok());
    }
    db
}

fn single_lane(db: &Db<SqliteBackend>) -> i64 {
    let rows = db.read(move |tx| {
        tx.select(&db_query::Select { entity: 0, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 })
    }).ok().unwrap();
    assert!(rows.len() == 1);
    match rows[0].get(2) {
        Some(Value::Int(v)) => *v,
        _ => panic!("expected int lane"),
    }
}

fn run_counted(commands: &mut Commands<SqliteBackend>, who: &Allowed, op: &'static str, key: &str,
               lane: u8, delay_ms: u64, executions: Arc<AtomicUsize>,
               winner_lane: Option<Arc<AtomicUsize>>) -> Result<Reply, Failure<u8>> {
    commands.execute(who, op, key, vec![lane],
        |_| Ok(()),
        move |tx, input| {
            executions.fetch_add(1, Ordering::SeqCst);
            if let Some(ref slot) = winner_lane {
                slot.store(input[0] as usize, Ordering::SeqCst);
            }
            if delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            let id = tx.insert(0, &[(2, Value::Int(input[0] as i64))])?;
            Ok(Outcome { bytes: vec![id as u8, input[0]], effect: Some(input.to_vec()) })
        })
}

fn check_same_payload_shared() {
    let mut db = open_sqlite_file("conc_same_shared.sqlite3", 5000, 8, true);
    let gate = Arc::new(Barrier::new(8));
    let executions = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    let mut i = 0;
    while i < 8 {
        let (mut cmd, _) = handles(&mut db);
        let g = gate.clone();
        let ex = executions.clone();
        tasks.push(std::thread::spawn(move || {
            let who = grant(10, 1);
            g.wait();
            run_counted(&mut cmd, &who, "move_v1", "same_shared", 7, 5, ex, None)
        }));
        i += 1;
    }
    let mut fresh = 0usize;
    let mut replayed = 0usize;
    let mut busy = 0usize;
    let mut conflict = 0usize;
    let mut other = 0usize;
    let mut ref_receipt: Option<i64> = None;
    let mut ref_bytes: Vec<u8> = Vec::new();
    for task in tasks {
        match task.join().unwrap() {
            Ok(r) => {
                if r.replayed { replayed += 1; } else { fresh += 1; }
                match ref_receipt {
                    None => { ref_receipt = Some(r.receipt); ref_bytes = r.bytes; }
                    Some(id) => { assert!(r.receipt == id && r.bytes == ref_bytes); }
                }
            }
            Err(Failure::Database(DbError::Busy)) => busy += 1,
            Err(Failure::Conflict) => conflict += 1,
            Err(_) => other += 1,
        }
    }
    let execs = executions.load(Ordering::SeqCst);
    let moves = count(&db, 0);
    let receipts = count(&db, 1);
    assert!(execs == 1 && moves == 1 && receipts == 1);
    assert!(fresh == 1 && replayed == 7 && busy == 0 && conflict == 0 && other == 0);
    assert!(single_lane(&db) == 7);
    println!("D2-1a same_payload_shared: threads=8 exec={} moves={} receipts={} fresh={} replayed={} busy={} conflict={} other={} receipt={}",
             execs, moves, receipts, fresh, replayed, busy, conflict, other, ref_receipt.unwrap());
}

fn check_same_payload_independent() {
    let db = open_sqlite_file("conc_same_indep.sqlite3", 5000, 8, true);
    let mut conns = Vec::new();
    let mut i = 0;
    while i < 8 {
        conns.push(open_sqlite_file("conc_same_indep.sqlite3", 5000, 8, false));
        i += 1;
    }
    let gate = Arc::new(Barrier::new(8));
    let executions = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    for mut conn in conns {
        let (mut cmd, _) = handles(&mut conn);
        let g = gate.clone();
        let ex = executions.clone();
        tasks.push(std::thread::spawn(move || {
            let who = grant(11, 1);
            g.wait();
            let res = run_counted(&mut cmd, &who, "move_v1", "same_indep", 7, 15, ex, None);
            drop(conn);
            res
        }));
    }
    let mut fresh = 0usize;
    let mut replayed = 0usize;
    let mut busy = 0usize;
    let mut conflict = 0usize;
    let mut other = 0usize;
    let mut ref_receipt: Option<i64> = None;
    let mut ref_bytes: Vec<u8> = Vec::new();
    for task in tasks {
        match task.join().unwrap() {
            Ok(r) => {
                if r.replayed { replayed += 1; } else { fresh += 1; }
                match ref_receipt {
                    None => { ref_receipt = Some(r.receipt); ref_bytes = r.bytes; }
                    Some(id) => { assert!(r.receipt == id && r.bytes == ref_bytes); }
                }
            }
            Err(Failure::Database(DbError::Busy)) => busy += 1,
            Err(Failure::Conflict) => conflict += 1,
            Err(_) => other += 1,
        }
    }
    let execs = executions.load(Ordering::SeqCst);
    let moves = count(&db, 0);
    let receipts = count(&db, 1);
    assert!(execs == 1 && moves == 1 && receipts == 1);
    assert!(fresh == 1 && replayed + busy == 7 && conflict == 0 && other == 0);
    assert!(single_lane(&db) == 7);
    println!("D2-1b same_payload_indep_5s: threads=8 exec={} moves={} receipts={} fresh={} replayed={} busy={} conflict={} other={} receipt={}",
             execs, moves, receipts, fresh, replayed, busy, conflict, other, ref_receipt.unwrap());
}

fn check_same_payload_busy_surface() {
    let db = open_sqlite_file("conc_same_busy.sqlite3", 0, 1, true);
    let mut holder_conn = open_sqlite_file("conc_same_busy.sqlite3", 0, 1, false);
    let (mut holder_cmd, _) = handles(&mut holder_conn);
    let mut contenders = Vec::new();
    let mut i = 0;
    while i < 7 {
        contenders.push(open_sqlite_file("conc_same_busy.sqlite3", 0, 1, false));
        i += 1;
    }
    let executions = Arc::new(AtomicUsize::new(0));
    let lock_held = Arc::new(AtomicBool::new(false));
    let losers_done = Arc::new(AtomicUsize::new(0));
    let ex_h = executions.clone();
    let held_h = lock_held.clone();
    let done_h = losers_done.clone();
    let holder = std::thread::spawn(move || {
        let who = grant(12, 1);
        let res: Result<Reply, Failure<u8>> = holder_cmd.execute(&who, "move_v1", "same_busy", vec![8],
            |_| Ok(()),
            move |tx, input| {
                ex_h.fetch_add(1, Ordering::SeqCst);
                let id = tx.insert(0, &[(2, Value::Int(input[0] as i64))])?;
                held_h.store(true, Ordering::SeqCst);
                let mut spins = 0usize;
                while done_h.load(Ordering::SeqCst) < 7 && spins < 5000 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    spins += 1;
                }
                Ok(Outcome { bytes: vec![id as u8, input[0]], effect: Some(input.to_vec()) })
            });
        drop(holder_conn);
        res
    });
    let mut spins = 0usize;
    while !lock_held.load(Ordering::SeqCst) && spins < 5000 {
        std::thread::sleep(std::time::Duration::from_millis(1));
        spins += 1;
    }
    assert!(lock_held.load(Ordering::SeqCst));
    let gate = Arc::new(Barrier::new(7));
    let mut tasks = Vec::new();
    for mut conn in contenders {
        let (mut cmd, _) = handles(&mut conn);
        let g = gate.clone();
        let ex = executions.clone();
        let done = losers_done.clone();
        tasks.push(std::thread::spawn(move || {
            let who = grant(12, 1);
            g.wait();
            let res = run_counted(&mut cmd, &who, "move_v1", "same_busy", 8, 0, ex, None);
            done.fetch_add(1, Ordering::SeqCst);
            (conn, res)
        }));
    }
    let mut busy = 0usize;
    let mut retry_conns = Vec::new();
    for task in tasks {
        let (conn, res) = task.join().unwrap();
        match res {
            Err(Failure::Database(DbError::Busy)) => busy += 1,
            _ => panic!("expected explicit DbError::Busy while holder owns BEGIN IMMEDIATE"),
        }
        retry_conns.push(conn);
    }
    let first = holder.join().unwrap().ok().unwrap();
    assert!(!first.replayed && busy == 7);
    assert!(executions.load(Ordering::SeqCst) == 1 && count(&db, 0) == 1 && count(&db, 1) == 1);
    // After the holder commits, retrying all 7 Busy callers replays the exact stored Outcome.
    let mut replayed = 0usize;
    for mut conn in retry_conns {
        let (mut cmd, _) = handles(&mut conn);
        let r = run_counted(&mut cmd, &grant(12, 1), "move_v1", "same_busy", 8, 0, executions.clone(), None).ok().unwrap();
        assert!(r.replayed && r.receipt == first.receipt && r.bytes == first.bytes);
        replayed += 1;
    }
    let execs = executions.load(Ordering::SeqCst);
    assert!(execs == 1 && replayed == 7 && count(&db, 0) == 1 && count(&db, 1) == 1);
    println!("D2-1c same_payload_busy_0ms: threads=8 exec={} moves=1 receipts=1 fresh=1 initial_busy={} retry_replayed={} receipt={}",
             execs, busy, replayed, first.receipt);
}

fn check_conflict_shared() {
    let mut db = open_sqlite_file("conc_conflict_shared.sqlite3", 5000, 8, true);
    let gate = Arc::new(Barrier::new(8));
    let executions = Arc::new(AtomicUsize::new(0));
    let winner_lane = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    let mut i = 0;
    while i < 8 {
        let (mut cmd, _) = handles(&mut db);
        let g = gate.clone();
        let ex = executions.clone();
        let wl = winner_lane.clone();
        let lane = (i + 1) as u8;
        tasks.push(std::thread::spawn(move || {
            let who = grant(20, 1);
            g.wait();
            (lane, run_counted(&mut cmd, &who, "move_v1", "conflict_shared", lane, 5, ex, Some(wl)))
        }));
        i += 1;
    }
    let mut fresh = 0usize;
    let mut replayed = 0usize;
    let mut conflict = 0usize;
    let mut busy = 0usize;
    let mut other = 0usize;
    let mut won_lane: u8 = 0;
    let mut won_reply: Option<Reply> = None;
    for task in tasks {
        let (lane, res) = task.join().unwrap();
        match res {
            Ok(r) => {
                if r.replayed { replayed += 1; } else { fresh += 1; won_lane = lane; won_reply = Some(r); }
            }
            Err(Failure::Conflict) => conflict += 1,
            Err(Failure::Database(DbError::Busy)) => busy += 1,
            Err(_) => other += 1,
        }
    }
    let execs = executions.load(Ordering::SeqCst);
    let moves = count(&db, 0);
    let receipts = count(&db, 1);
    let stored = single_lane(&db);
    assert!(execs == 1 && moves == 1 && receipts == 1);
    assert!(fresh == 1 && replayed == 0 && conflict == 7 && busy == 0 && other == 0);
    assert!(stored == won_lane as i64 && winner_lane.load(Ordering::SeqCst) == won_lane as usize);
    let reply = won_reply.unwrap();
    // Replay winning payload -> Ok(replayed); replay a losing payload -> Conflict.
    let (mut check_cmd, _) = handles(&mut db);
    let re = run_counted(&mut check_cmd, &grant(20, 1), "move_v1", "conflict_shared", won_lane, 0, executions.clone(), None).ok().unwrap();
    assert!(re.replayed && re.receipt == reply.receipt && re.bytes == reply.bytes);
    let loser = if won_lane == 1 { 2 } else { 1 };
    assert!(matches!(run_counted(&mut check_cmd, &grant(20, 1), "move_v1", "conflict_shared", loser, 0, executions.clone(), None),
                     Err(Failure::Conflict)));
    assert!(executions.load(Ordering::SeqCst) == 1);
    println!("D2-2a conflict_shared: threads=8 exec={} moves={} receipts={} fresh={} conflict={} busy={} other={} winner_lane={} receipt={}",
             execs, moves, receipts, fresh, conflict, busy, other, won_lane, reply.receipt);
}

fn check_conflict_independent() {
    let mut db = open_sqlite_file("conc_conflict_indep.sqlite3", 5000, 8, true);
    let mut conns = Vec::new();
    let mut i = 0;
    while i < 8 {
        conns.push(open_sqlite_file("conc_conflict_indep.sqlite3", 5000, 8, false));
        i += 1;
    }
    let gate = Arc::new(Barrier::new(8));
    let executions = Arc::new(AtomicUsize::new(0));
    let winner_lane = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    let mut idx = 0;
    for mut conn in conns {
        let (mut cmd, _) = handles(&mut conn);
        let g = gate.clone();
        let ex = executions.clone();
        let wl = winner_lane.clone();
        let lane = (idx + 1) as u8;
        tasks.push(std::thread::spawn(move || {
            let who = grant(21, 1);
            g.wait();
            let res = run_counted(&mut cmd, &who, "move_v1", "conflict_indep", lane, 15, ex, Some(wl));
            drop(conn);
            (lane, res)
        }));
        idx += 1;
    }
    let mut fresh = 0usize;
    let mut replayed = 0usize;
    let mut conflict = 0usize;
    let mut busy = 0usize;
    let mut other = 0usize;
    let mut won_lane: u8 = 0;
    let mut won_receipt: Option<i64> = None;
    for task in tasks {
        let (lane, res) = task.join().unwrap();
        match res {
            Ok(r) => {
                if r.replayed { replayed += 1; } else { fresh += 1; won_lane = lane; won_receipt = Some(r.receipt); }
            }
            Err(Failure::Conflict) => conflict += 1,
            Err(Failure::Database(DbError::Busy)) => busy += 1,
            Err(_) => other += 1,
        }
    }
    let execs = executions.load(Ordering::SeqCst);
    let moves = count(&db, 0);
    let receipts = count(&db, 1);
    let stored = single_lane(&db);
    assert!(execs == 1 && moves == 1 && receipts == 1);
    assert!(fresh == 1 && replayed == 0 && conflict + busy == 7 && other == 0);
    assert!(stored == won_lane as i64 && winner_lane.load(Ordering::SeqCst) == won_lane as usize);
    let (mut check_cmd, _) = handles(&mut db);
    let loser = if won_lane == 1 { 2 } else { 1 };
    assert!(matches!(run_counted(&mut check_cmd, &grant(21, 1), "move_v1", "conflict_indep", loser, 0, executions.clone(), None),
                     Err(Failure::Conflict)));
    assert!(executions.load(Ordering::SeqCst) == 1);
    println!("D2-2b conflict_indep_5s: threads=8 exec={} moves={} receipts={} fresh={} conflict={} busy={} other={} winner_lane={} receipt={}",
             execs, moves, receipts, fresh, conflict, busy, other, won_lane, won_receipt.unwrap());
}

fn check_scoping_concurrent() {
    let db = open_sqlite_file("conc_scope.sqlite3", 5000, 8, true);
    let specs: [(u64, u64, &'static str, u8); 4] = [
        (30, 1, "move_v1", 9),
        (31, 1, "move_v1", 10), // different tenant/account, same key & op & principal
        (30, 1, "move_v2", 11), // same tenant & principal & key, different operation name
        (30, 2, "move_v1", 12), // same tenant & key & op, different principal
    ];
    let mut conns = Vec::new();
    let mut i = 0;
    while i < 4 {
        conns.push(open_sqlite_file("conc_scope.sqlite3", 5000, 8, false));
        i += 1;
    }
    let gate = Arc::new(Barrier::new(4));
    let executions = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    let mut idx = 0;
    for mut conn in conns {
        let (account, principal, op, lane) = specs[idx];
        let (mut cmd, _) = handles(&mut conn);
        let g = gate.clone();
        let ex = executions.clone();
        tasks.push(std::thread::spawn(move || {
            let who = grant(account, principal);
            g.wait();
            let res = run_counted(&mut cmd, &who, op, "shared_key", lane, 10, ex, None);
            drop(conn);
            res
        }));
        idx += 1;
    }
    let mut receipt_ids: Vec<i64> = Vec::new();
    let mut app_ids: Vec<u8> = Vec::new();
    for task in tasks {
        let r = task.join().unwrap().ok().unwrap();
        assert!(!r.replayed);
        assert!(!receipt_ids.contains(&r.receipt));
        assert!(!app_ids.contains(&r.bytes[0]));
        receipt_ids.push(r.receipt);
        app_ids.push(r.bytes[0]);
    }
    let execs = executions.load(Ordering::SeqCst);
    let moves = count(&db, 0);
    let receipts = count(&db, 1);
    assert!(execs == 4 && moves == 4 && receipts == 4);
    println!("D2-3 scoping_concurrent: threads=4 exec={} moves={} receipts={} distinct_receipts={} distinct_rows={}",
             execs, moves, receipts, receipt_ids.len(), app_ids.len());
}

fn check_cancellation() {
    let mut db = open_sqlite_file("conc_cancel.sqlite3", 5000, 8, true);
    let (mut cmd, _) = handles(&mut db);
    let who = grant(40, 1);

    // 4a-1: Pre-commit refusal after domain write rolls back both app row and receipt.
    let pre_refused: Result<Reply, Failure<u8>> = cmd.execute(&who, "move_v1", "cancel_pre", vec![5],
        |_| Ok(()),
        |tx, input| {
            tx.insert(0, &[(2, Value::Int(input[0] as i64))])?;
            Err(CommandError::Refused(99))
        });
    assert!(matches!(pre_refused, Err(Failure::Refused(99))));
    assert!(count(&db, 0) == 0 && count(&db, 1) == 0);

    // 4a-2: Pre-commit transport/caller abort error after domain write rolls back cleanly.
    let pre_io: Result<Reply, Failure<u8>> = cmd.execute(&who, "move_v1", "cancel_pre", vec![5],
        |_| Ok(()),
        |tx, input| {
            tx.insert(0, &[(2, Value::Int(input[0] as i64))])?;
            Err(CommandError::Database(DbError::Io("client cancelled before commit".to_string())))
        });
    assert!(matches!(pre_io, Err(Failure::Database(DbError::Io(_)))));
    assert!(count(&db, 0) == 0 && count(&db, 1) == 0);

    // Retry with same key and payload succeeds once.
    let exec_pre = Arc::new(AtomicUsize::new(0));
    let retry_pre = run_counted(&mut cmd, &who, "move_v1", "cancel_pre", 5, 0, exec_pre.clone(), None).ok().unwrap();
    assert!(!retry_pre.replayed && exec_pre.load(Ordering::SeqCst) == 1);
    assert!(count(&db, 0) == 1 && count(&db, 1) == 1);

    // 4b: Post-commit disconnect — commit succeeds, Reply is dropped before caller observes it.
    let (mut worker_cmd, _) = handles(&mut db);
    let committed_id = Arc::new(AtomicUsize::new(0));
    let cid = committed_id.clone();
    let exec_post = Arc::new(AtomicUsize::new(0));
    let ep = exec_post.clone();
    let disconnected: Result<(), &'static str> = std::thread::spawn(move || {
        let reply = run_counted(&mut worker_cmd, &grant(40, 1), "move_v1", "cancel_post", 6, 0, ep, None).ok().unwrap();
        cid.store(reply.receipt as usize, Ordering::SeqCst);
        drop(reply);
        Err("client disconnected after commit")
    }).join().unwrap();
    assert!(disconnected.is_err());
    assert!(count(&db, 0) == 2 && count(&db, 1) == 2 && exec_post.load(Ordering::SeqCst) == 1);

    // Retry with same key + same payload replays stored Outcome with 0 new executions.
    let re = run_counted(&mut cmd, &who, "move_v1", "cancel_post", 6, 0, exec_post.clone(), None).ok().unwrap();
    assert!(re.replayed && re.receipt == committed_id.load(Ordering::SeqCst) as i64);
    assert!(exec_post.load(Ordering::SeqCst) == 1);
    // Retry with same key + conflicting payload returns Conflict with 0 new executions.
    assert!(matches!(run_counted(&mut cmd, &who, "move_v1", "cancel_post", 9, 0, exec_post.clone(), None),
                     Err(Failure::Conflict)));
    assert!(exec_post.load(Ordering::SeqCst) == 1 && count(&db, 0) == 2 && count(&db, 1) == 2);
    println!("D2-4 cancellation: pre_commit_rollback=2 retry_exec=1 post_commit_replay_exec=0 conflict_exec=0 moves=2 receipts=2");
}

fn check_reopen_replay() {
    let exec_first = Arc::new(AtomicUsize::new(0));
    let (receipt, bytes) = {
        let mut db = open_sqlite_file("conc_reopen.sqlite3", 5000, 8, true);
        let (mut cmd, _) = handles(&mut db);
        let r = run_counted(&mut cmd, &grant(51, 1), "move_v1", "reopen_key", 14, 0, exec_first.clone(), None).ok().unwrap();
        assert!(!r.replayed && count(&db, 0) == 1 && count(&db, 1) == 1);
        drop(cmd);
        drop(db);
        (r.receipt, r.bytes)
    };
    assert!(exec_first.load(Ordering::SeqCst) == 1);
    let mut db = open_sqlite_file("conc_reopen.sqlite3", 5000, 8, false);
    let (mut cmd, _) = handles(&mut db);
    let exec_after = Arc::new(AtomicUsize::new(0));
    let re = run_counted(&mut cmd, &grant(51, 1), "move_v1", "reopen_key", 14, 0, exec_after.clone(), None).ok().unwrap();
    assert!(re.replayed && re.receipt == receipt && re.bytes == bytes);
    assert!(exec_after.load(Ordering::SeqCst) == 0);
    assert!(matches!(run_counted(&mut cmd, &grant(51, 1), "move_v1", "reopen_key", 15, 0, exec_after.clone(), None),
                     Err(Failure::Conflict)));
    assert!(exec_after.load(Ordering::SeqCst) == 0 && count(&db, 0) == 1 && count(&db, 1) == 1);
    println!("D2-5a reopen_replay: initial_exec=1 replay_exec=0 conflict_exec=0 moves=1 receipts=1 receipt={}", receipt);
}

fn sqlite_concurrent() {
    check_same_payload_shared();
    check_same_payload_independent();
    check_same_payload_busy_surface();
    check_conflict_shared();
    check_conflict_independent();
    check_scoping_concurrent();
    check_cancellation();
    check_reopen_replay();
}

fn crash_commit() {
    let mut db = open_sqlite_file("crash.sqlite3", 5000, 8, true);
    let (mut cmd, _) = handles(&mut db);
    let exec = Arc::new(AtomicUsize::new(0));
    let r = run_counted(&mut cmd, &grant(50, 1), "move_v1", "crash_key", 42, 0, exec.clone(), None).ok().unwrap();
    assert!(!r.replayed && exec.load(Ordering::SeqCst) == 1);
    assert!(count(&db, 0) == 1 && count(&db, 1) == 1 && r.receipt == 1 && r.bytes == vec![1, 42]);
    std::process::exit(43);
}

fn crash_replay() {
    let mut db = open_sqlite_file("crash.sqlite3", 5000, 8, false);
    let (mut cmd, _) = handles(&mut db);
    assert!(count(&db, 0) == 1 && count(&db, 1) == 1);
    let exec = Arc::new(AtomicUsize::new(0));
    let re = run_counted(&mut cmd, &grant(50, 1), "move_v1", "crash_key", 42, 0, exec.clone(), None).ok().unwrap();
    assert!(re.replayed && re.receipt == 1 && re.bytes == vec![1, 42] && exec.load(Ordering::SeqCst) == 0);
    assert!(matches!(run_counted(&mut cmd, &grant(50, 1), "move_v1", "crash_key", 43, 0, exec.clone(), None),
                     Err(Failure::Conflict)));
    assert!(exec.load(Ordering::SeqCst) == 0 && count(&db, 0) == 1 && count(&db, 1) == 1);
    println!("D2-5b crash_restart_replay: replay_exec=0 conflict_exec=0 moves=1 receipts=1 receipt={}", re.receipt);
}

fn deliver(sent: &AtomicUsize, item: Delivery<Vec<u8>>, claim: Claim) -> Settled {
    assert!(item.item() == &vec![2]);
    sent.fetch_add(1, Ordering::SeqCst);
    claim.complete()
}

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    if mode == "memory" { memory(); return; }
    if mode == "sqlite_keys" {
        let (mut bcmd, _, bdb) = setup(SqliteBackend::file("keys.sqlite3"));
        check_key_boundaries("sqlite", &mut bcmd, &bdb);
        return;
    }
    if mode == "sqlite_concurrent" { sqlite_concurrent(); return; }
    if mode == "crash_commit" { crash_commit(); return; }
    if mode == "crash_replay" { crash_replay(); return; }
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
