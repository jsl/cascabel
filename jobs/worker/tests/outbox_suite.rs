//! The outbox's test suite, generic over the backend: run on `MemBackend` by `self_check.rs`
//! and on real SQLite by `sqlite.rs`, like `suite.rs` (whose `Checks` it uses).

use crate::suite::Checks;
use cascabel_jobs_worker::*;
use db_query::{Backend, DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const ORDER: usize = 0;

/// What one delivery carries in these tests: a recipient number and a text.
#[derive(Clone, PartialEq)]
pub struct Note {
    pub to: u64,
    pub text: Vec<u8>,
}

impl Parcel for Note {
    fn encode(&self, out: &mut Vec<u8>) {
        self.to.encode(out);
        out.extend_from_slice(&self.text);
    }

    fn decode(bytes: &[u8]) -> Option<Note> {
        if bytes.len() < 8 {
            return None;
        }
        let to = <u64 as Payload>::decode(&bytes[..8])?;
        let text = bytes[8..].to_vec();
        if std::str::from_utf8(&text).is_err() {
            return None;
        }
        Some(Note { to, text })
    }
}

/// The app's state as senders see it: what was sent (key, attempt, item), and a script.
pub struct Outbound {
    pub sent: Mutex<Vec<(String, u32, Note)>>,
    pub mode: AtomicU64, // 0 accept, 1 transient failure (retry), 2 permanent (fail)
}

impl Outbound {
    fn new() -> Outbound {
        Outbound { sent: Mutex::new(Vec::new()), mode: AtomicU64::new(0) }
    }

    fn sends(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
}

fn send_note(app: &Outbound, d: Delivery<Note>, claim: Claim) -> Settled {
    app.sent.lock().unwrap().push((String::from(d.key().as_str()), d.attempt(), d.item().clone()));
    match app.mode.load(Ordering::SeqCst) {
        0 => claim.complete(),
        1 => claim.retry(),
        _ => claim.fail(FailReason::Permanent),
    }
}

pub fn notes() -> OutboxDecl<Note> {
    OutboxDecl::new("send_note", 3, Backoff::exponential(1000, 60000).ok().unwrap(), 30000).ok().unwrap()
}

fn registry() -> Registry<Outbound> {
    Registry::new().deliver(&notes(), send_note)
}

fn schema(with_outbox: bool) -> Schema {
    let mut all = vec![EntityDef {
        name: String::from("order"),
        fields: vec![FieldDef { name: String::from("number"), ty: FieldType::Int { min: 0, max: 1000000 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    }];
    all.extend(entities());
    if with_outbox {
        all.extend(outbox_entities());
    }
    Schema::new(all).ok().unwrap()
}

fn open<B: Backend>(backend: B, with_outbox: bool) -> Db<B> {
    let mut db = match Db::open(backend, schema(with_outbox), Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("open"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    db
}

fn key(text: &str) -> Key {
    Key::new(text.as_bytes()).unwrap()
}

/// Writes an order and posts its note in one transaction; `fail_after` makes the transaction
/// fail after both writes.
fn place<B: Backend>(db: &mut Db<B>, jobs: &Jobs, number: u64, k: &str, note: &Note, fail_after: bool) -> Result<(i64, i64, bool), DbError> {
    let jobs = jobs.clone();
    let k = key(k);
    let note = note.clone();
    db.transaction(move |tx| {
        let def = tx.schema().entity(ORDER).unwrap().clone();
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Int(number as i64));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
        let posted = jobs.post(tx, &notes(), &k, &note).map_err(db_error)?;
        if fail_after {
            return Err(DbError::Rule(String::from("app.refused")));
        }
        Ok((posted.parcel(), posted.job(), posted.deduped()))
    })
}

fn orders<B: Backend>(db: &Db<B>) -> u64 {
    db.read(|tx| tx.count(ORDER, Filter::All)).unwrap_or(9999)
}

fn job_state<B: Backend>(jobs: &Jobs, db: &Db<B>, id: i64) -> (u8, u32, String) {
    for j in jobs.all(db).unwrap_or_default() {
        if j.id == id {
            return (j.state, j.attempts, j.last_code);
        }
    }
    (255, 0, String::new())
}

fn parcel<B: Backend>(jobs: &Jobs, db: &Db<B>, id: i64) -> Option<StoredParcel> {
    jobs.parcels(db).unwrap_or_default().into_iter().find(|p| p.id == id)
}

/// Sets field `field` of row `id` of entity `name` to `value` (a test's hand edit).
fn poke<B: Backend>(db: &mut Db<B>, name: &str, id: i64, field: usize, value: Value) {
    let entity = db.schema().find(name).unwrap();
    let r = db.transaction(move |tx| {
        let row = tx.get(entity, id)?.unwrap();
        let mut cs = Changeset::for_update(&row);
        cs.put(field, value.clone());
        let v = cs.validate().map_err(DbError::Invalid)?;
        tx.update(&v)
    });
    if r.is_err() {
        panic!("poke");
    }
}

pub fn run_all<B: Backend>(c: &mut Checks, fresh: &dyn Fn(&str) -> B) {
    let t0: u64 = 1_700_000_000_000;
    let hello = Note { to: 7, text: b"hello".to_vec() };

    // ---- keys
    c.check(Key::new(b"abcdefgh").is_some() && Key::new(&[b'a'; 64]).is_some(), "keys: 8 and 64 bytes accepted");
    c.check(Key::new(b"abcdefg").is_none() && Key::new(&[b'a'; 65]).is_none(), "keys: 7 and 65 bytes refused");
    c.check(Key::new(b"order-42 x").is_none() && Key::new(b"order:42xy").is_none() && Key::new(b"order\r\n42").is_none(), "keys: space, colon, CRLF refused");
    c.check(Key::new(b"Order_42-AZaz09").map(|k| k.as_str() == "Order_42-AZaz09").unwrap_or(false), "keys: letters, digits, - and _");

    // ---- opening: an outbox kind needs the outbox entity
    {
        let mut db = open(fresh("outbox_open"), false);
        let r = registry().open(db.schema(), Arc::new(ManualClock::at(t0)), Arc::new(NoLog));
        c.check(matches!(r.as_ref().err().map(|v| v[0].code()), Some("jobs.tables_missing")), "outbox kind without cascabel_outbox refused");
        db.shutdown();
    }

    // ---- posting rides the business transaction; a key is posted once
    {
        let mut db = open(fresh("outbox_post"), true);
        let clock = ManualClock::at(t0);
        let log = Arc::new(MemoryLog::new());
        let reg = registry();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), log.clone()).ok().unwrap();
        let first = place(&mut db, &jobs, 1, "order-0001", &hello, false);
        let ok = match &first {
            Ok((p, j, false)) => parcel(&jobs, &db, *p).map(|x| x.job == *j && !x.delivered && x.key == "order-0001" && x.posted_at == t0).unwrap_or(false),
            _ => false,
        };
        c.check(ok && orders(&db) == 1 && jobs.all(&db).unwrap_or_default().len() == 1, "commit: the order, its parcel and its job");
        let rolled = place(&mut db, &jobs, 2, "order-0002", &hello, true);
        c.check(rolled.is_err() && orders(&db) == 1 && jobs.parcels(&db).unwrap_or_default().len() == 1 && jobs.all(&db).unwrap_or_default().len() == 1, "rollback: no order, no parcel, no job");
        let again = place(&mut db, &jobs, 3, "order-0001", &Note { to: 8, text: b"other".to_vec() }, false);
        c.check(matches!((&first, &again), (Ok((p, j, false)), Ok((q, k, true))) if p == q && j == k), "the same key again: the first parcel and job");
        c.check(jobs.parcels(&db).unwrap_or_default().len() == 1 && jobs.all(&db).unwrap_or_default().len() == 1, "the same key again: nothing new written");
        // A plain job declaration with the outbox kind's name cannot enqueue into it.
        let plain: JobDecl<u64> = JobDecl::new("send_note", 3, Backoff::exponential(1000, 60000).ok().unwrap(), 30000, Unique::ByPayload).ok().unwrap();
        let j = jobs.clone();
        let r = db.transaction(move |tx| j.enqueue(tx, &plain, &1u64).map_err(db_error).map(|e| e.id()));
        c.check(matches!(&r, Err(DbError::Rule(code)) if code == "jobs.kind_mismatch"), "a plain job of an outbox kind refused");
        // Another outbox declaration of the same name (different attempts) is refused.
        let other: OutboxDecl<Note> = OutboxDecl::new("send_note", 9, Backoff::fixed(10).ok().unwrap(), 30000).ok().unwrap();
        let (j, k) = (jobs.clone(), key("order-0009"));
        let note = hello.clone();
        let r = db.transaction(move |tx| j.post(tx, &other, &k, &note).map_err(db_error).map(|p| p.parcel()));
        c.check(matches!(&r, Err(DbError::Rule(code)) if code == "jobs.kind_mismatch"), "a different declaration of an outbox kind refused");
        // Too large: refused, nothing written.
        let big = Note { to: 1, text: vec![b'a'; MAX_PARCEL_BYTES] };
        let r = place(&mut db, &jobs, 4, "order-0004", &big, false);
        c.check(matches!(&r, Err(DbError::Rule(code)) if code == "jobs.payload_too_large") && orders(&db) == 2, "a parcel over 1 MiB rolls back the write");
        let ev = log.events();
        c.check(ev.iter().filter(|e| matches!(e, JobEvent::Posted { kind: "send_note", deduped: false, .. })).count() == 2
            && ev.iter().any(|e| matches!(e, JobEvent::Posted { deduped: true, .. })), "log: posted, and posted again deduplicated");
        db.shutdown();
    }

    // ---- delivery: the sender gets the key and the item; delivered is stored with the decision
    {
        let mut db = open(fresh("outbox_deliver"), true);
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Outbound::new();
        let (p, j, _) = place(&mut db, &jobs, 1, "order-0001", &hello, false).ok().unwrap();
        clock.advance(5);
        let ran = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran, Ok(Some(r)) if r.attempt == 1 && matches!(r.stored, Ok(2))), "delivery: the job completes");
        let sent = app.sent.lock().unwrap().clone();
        c.check(sent.len() == 1 && sent[0].0 == "order-0001" && sent[0].1 == 1 && sent[0].2 == hello, "delivery: the sender got the key, attempt 1 and the item");
        c.check(parcel(&jobs, &db, p).map(|x| x.delivered && x.delivered_at == t0 + 5).unwrap_or(false) && job_state(&jobs, &db, j).0 == 2, "delivery: parcel delivered at the decision's time");
        c.check(matches!(place(&mut db, &jobs, 2, "order-0001", &hello, false), Ok((q, _, true)) if q == p), "after delivery, the same key is the delivered parcel");
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)) && app.sends() == 1, "after delivery, nothing is sent again");
        db.shutdown();
    }

    // ---- retries: the declared backoff, then the dead set; never delivered by a failure
    {
        let mut db = open(fresh("outbox_retry"), true);
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Outbound::new();
        app.mode.store(1, Ordering::SeqCst);
        let (p, j, _) = place(&mut db, &jobs, 1, "order-0001", &hello, false).ok().unwrap();
        let backoff = notes().backoff();
        let mut ok = true;
        for attempt in 1..=3u32 {
            let ran = reg.work_one(&mut db, &jobs, &app);
            ok = ok && matches!(&ran, Ok(Some(r)) if r.attempt == attempt);
            if attempt < 3 {
                clock.advance(backoff.delay(attempt) - 1);
                ok = ok && matches!(reg.work_one(&mut db, &jobs, &app), Ok(None));
                clock.advance(1);
            }
        }
        let (st, at, _) = job_state(&jobs, &db, j);
        c.check(ok && st == 3 && at == 3 && app.sends() == 3, "retries: backoff respected, dead after 3 attempts");
        c.check(parcel(&jobs, &db, p).map(|x| !x.delivered && x.delivered_at == 0).unwrap_or(false), "retries: a parcel whose job died is not delivered");
        let keys: Vec<String> = app.sent.lock().unwrap().iter().map(|s| s.0.clone()).collect();
        c.check(keys.iter().all(|k| k == "order-0001"), "retries: every attempt carries the same key");
        // A permanent failure: dead at once.
        app.mode.store(2, Ordering::SeqCst);
        let (p2, j2, _) = place(&mut db, &jobs, 2, "order-0002", &hello, false).ok().unwrap();
        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(job_state(&jobs, &db, j2).0 == 3 && !parcel(&jobs, &db, p2).map(|x| x.delivered).unwrap_or(true), "fail: dead after one attempt, not delivered");
        db.shutdown();
    }

    // ---- at least once: a worker that died after the remote side accepted sends again, same key
    {
        let mut db = open(fresh("outbox_crash"), true);
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Outbound::new();
        let (p, j, _) = place(&mut db, &jobs, 1, "order-0001", &hello, false).ok().unwrap();
        // The dead worker's claim: attempt 1 under a lease nobody will settle.
        crate::suite::crash_holding(&mut db, j, t0, 30000);
        c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)) && app.sends() == 0, "crash: not sent again under the dead worker's lease");
        clock.set(t0 + 30000);
        let ran = reg.work_one(&mut db, &jobs, &app);
        let sent = app.sent.lock().unwrap().clone();
        c.check(matches!(&ran, Ok(Some(r)) if r.attempt == 2 && matches!(r.stored, Ok(2))) && sent.len() == 1 && sent[0].0 == "order-0001" && sent[0].1 == 2,
            "crash: after the lease, sent again as attempt 2 with the same key");
        c.check(parcel(&jobs, &db, p).map(|x| x.delivered).unwrap_or(false), "crash: then delivered");
        db.shutdown();
    }

    // ---- a delivered parcel is never handed to a sender again, even if its job runs again
    {
        let mut db = open(fresh("outbox_skip"), true);
        let clock = ManualClock::at(t0);
        let log = Arc::new(MemoryLog::new());
        let reg = registry();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), log.clone()).ok().unwrap();
        let app = Outbound::new();
        let (_p, j, _) = place(&mut db, &jobs, 1, "order-0001", &hello, false).ok().unwrap();
        let _ = reg.work_one(&mut db, &jobs, &app);
        // A hand edit makes the done job ready again (as a restored backup might).
        poke(&mut db, JOB, j, 2, Value::Text(String::from("ready")));
        let ran = reg.work_one(&mut db, &jobs, &app);
        c.check(matches!(&ran, Ok(Some(r)) if matches!(r.stored, Ok(2))) && app.sends() == 1, "skip: the job completes without sending");
        c.check(log.events().iter().any(|e| matches!(e, JobEvent::AlreadyDelivered { kind: "send_note", .. })), "skip: logged as already delivered");
        db.shutdown();
    }

    // ---- a body that does not decode, or a parcel row that breaks its rule, is never sent
    {
        let mut db = open(fresh("outbox_bad"), true);
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Outbound::new();
        let (p, j, _) = place(&mut db, &jobs, 1, "order-0001", &hello, false).ok().unwrap();
        poke(&mut db, OUTBOX, p, 2, Value::Blob(vec![0, 0, 0, 0, 0, 0, 0, 1, 0xff]));
        let _ = reg.work_one(&mut db, &jobs, &app);
        let (st, _, code) = job_state(&jobs, &db, j);
        c.check(st == 3 && code == "bad_payload" && app.sends() == 0, "a body that does not decode: dead, not sent");
        let (p2, j2, _) = place(&mut db, &jobs, 2, "order-0002", &hello, false).ok().unwrap();
        poke(&mut db, OUTBOX, p2, 5, Value::Int(5)); // not delivered, yet a delivery time
        let _ = reg.work_one(&mut db, &jobs, &app);
        c.check(job_state(&jobs, &db, j2).0 == 3 && app.sends() == 0, "a parcel row that breaks its rule: dead, not sent");
        db.shutdown();
    }

    // ---- a large parcel round-trips through the store
    {
        let mut db = open(fresh("outbox_large"), true);
        let clock = ManualClock::at(t0);
        let reg = registry();
        let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(NoLog)).ok().unwrap();
        let app = Outbound::new();
        let text: Vec<u8> = (0..200_000u32).map(|i| b'a' + (i % 26) as u8).collect();
        let big = Note { to: 99, text };
        let (p, _, _) = place(&mut db, &jobs, 1, "order-large", &big, false).ok().unwrap();
        let _ = reg.work_one(&mut db, &jobs, &app);
        let sent = app.sent.lock().unwrap().clone();
        c.check(sent.len() == 1 && sent[0].2 == big && parcel(&jobs, &db, p).map(|x| x.bytes == 200_008 && x.delivered).unwrap_or(false), "a 200 kB parcel is stored and sent byte for byte");
        db.shutdown();
    }

    // ---- describe shows outbox kinds
    {
        let md = describe_markdown(&registry());
        c.check(md.contains("| `send_note` |") && md.contains("| 3 | exponential 1 s to 1 min | 30 s | outbox: by key |"), "describe: outbox row");
        let json = String::from_utf8(describe_json(&registry())).unwrap_or_default();
        c.check(json.contains("\"unique\":\"by_key\"") && json.contains("\"outbox\":true"), "describe: outbox JSON");
    }
}
