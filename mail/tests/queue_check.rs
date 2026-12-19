//! Self-check of cascabel_mail_queue and of the mailer's logging seam (Rust dialect; run by
//! check-with-rattle.sh and tools/agent/check as `mail_queue_check`).
//!
//! The app's write and its email in one transaction (commit and rollback), the worker
//! sending through the in-memory SMTP sink, retries on a 451, a permanent 550, an already
//! delivered parcel never resent, the parcel's envelope re-parsed on decode, and every
//! `MailEvent` through `ToLog` with no address, subject or key in any field.
//! Last line: `N checks, M failed`.

mod sink;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cascabel_jobs_worker::{
    db_error, entities, outbox_entities, Delivery, JobEvent, Jobs, Key, ManualClock, MemoryLog as JobsLog, Parcel,
    Registry, OUTBOX,
};
use cascabel_mail_queue::{attempt, mail_outbox, send, Attempt, Rendered, SendsMail};
use cascabel_mailer::{
    Address, Body, Domain, MailError, MailEvent, Mailbox, Mailer, MemoryLog, Message, PlainBody, Stamp, Text, ToLog,
    Transport,
};
use cascabel_observe::{Level, Log, LogValue};
use db_query::{DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;
use sink::{Conf, Fake};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn addr(s: &str) -> Address {
    Address::parse(s.as_bytes()).unwrap()
}

fn dom(s: &str) -> Domain {
    Domain::parse(s.as_bytes()).unwrap()
}

fn invite(to: &str) -> Message {
    Message::new(
        Mailbox::new(addr("noreply@example.com")),
        Mailbox::new(addr(to)),
        Text::new(b"Join the team").unwrap(),
        Body::text(PlainBody::new(b"Ann invited you.").unwrap()),
    )
}

fn stamp(n: u8) -> Stamp {
    let mut random = [0u8; 16];
    random[15] = n;
    Stamp { unix: 1_700_000_000, random }
}

/// The sink in memory, keeping what it accepted where the test can see it.
struct Recording {
    fake: Fake,
    seen: usize,
    accepted: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Transport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        let r = self.fake.write_all(bytes);
        while self.seen < self.fake.state.messages.len() {
            self.accepted.lock().unwrap().push(self.fake.state.messages[self.seen].clone());
            self.seen += 1;
        }
        r
    }
    fn read_some(&mut self, buf: &mut [u8], timeout: u64) -> Result<usize, MailError> {
        self.fake.read_some(buf, timeout)
    }
    fn start_tls(&mut self, server: &Domain) -> Result<(), MailError> {
        self.fake.start_tls(server)
    }
    fn is_encrypted(&self) -> bool {
        self.fake.is_encrypted()
    }
}

/// The app's state: its mailer (logging to `log`) and the sink's script.
struct App {
    mailer: Mailer,
    log: Arc<MemoryLog>,
    code: AtomicU64, // the sink's reply to the end of DATA
    accepted: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl SendsMail for App {
    type Conn = Recording;
    fn mailer(&self) -> &Mailer {
        &self.mailer
    }
    fn connect(&self) -> Result<Recording, MailError> {
        let mut conf = Conf::plain();
        conf.message_code = self.code.load(Ordering::SeqCst) as u16;
        Ok(Recording { fake: Fake::new(conf, false), seen: 0, accepted: self.accepted.clone() })
    }
}

fn app() -> App {
    let log = Arc::new(MemoryLog::new());
    let mailer = Mailer::local_relay_plaintext(2525, dom("app.example.com"), Mailbox::new(addr("noreply@example.com")))
        .logging(log.clone());
    App { mailer, log, code: AtomicU64::new(250), accepted: Arc::new(Mutex::new(Vec::new())) }
}

fn open() -> Db<MemBackend> {
    let mut all = vec![EntityDef {
        name: String::from("invitation"),
        fields: vec![FieldDef { name: String::from("team"), ty: FieldType::Int { min: 0, max: 1000 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    }];
    all.extend(entities());
    all.extend(outbox_entities());
    let mut db = Db::open(MemBackend::new(), Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    db
}

fn registry() -> Registry<App> {
    Registry::new().deliver(&mail_outbox("send_mail").ok().unwrap(), send::<App>)
}

/// Writes an invitation and posts its email in one transaction.
fn invite_tx(db: &mut Db<MemBackend>, jobs: &Jobs, team: i64, key: &str, to: &str, fail_after: bool) -> Result<(i64, bool), DbError> {
    let jobs = jobs.clone();
    let key = Key::new(key.as_bytes()).unwrap();
    let rendered = Rendered::new(&invite(to), &stamp(team as u8)).ok().unwrap();
    db.transaction(move |tx| {
        let def = tx.schema().entity(0).unwrap().clone();
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Int(team));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
        let posted = jobs.post(tx, &mail_outbox("send_mail").ok().unwrap(), &key, &rendered).map_err(db_error)?;
        if fail_after {
            return Err(DbError::Rule(String::from("app.refused")));
        }
        Ok((posted.parcel(), posted.deduped()))
    })
}

fn rows(db: &Db<MemBackend>) -> u64 {
    db.read(|tx| tx.count(0, Filter::All)).unwrap_or(999)
}

/// An observe `Log` that keeps (level, event, rendered fields).
struct Recorder {
    entries: Mutex<Vec<(Level, &'static str, Vec<String>)>>,
}

impl Log for Recorder {
    fn log(&self, level: Level, event: &'static str, fields: &[(&'static str, LogValue)]) {
        let mut shown = Vec::new();
        for (name, value) in fields.iter() {
            let v = match value {
                LogValue::Int(v) => format!("{}", v),
                LogValue::Uint(v) => format!("{}", v),
                LogValue::Flag(v) => format!("{}", v),
                LogValue::Code(v) => format!("{}", v),
            };
            shown.push(format!("{}={}", name, v));
        }
        self.entries.lock().unwrap().push((level, event, shown));
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let t0: u64 = 1_700_000_000_000;

    // ---- the parcel: encode and decode, addresses parsed again
    let r = Rendered::new(&invite("ann@example.org"), &stamp(1)).ok().unwrap();
    let mut bytes = Vec::new();
    r.encode(&mut bytes);
    let back = Rendered::decode(&bytes);
    c.check(back.as_ref().map(|b| b.message() == r.message() && b.envelope().recipients().len() == 1
        && b.envelope().recipients()[0].to_bytes() == b"ann@example.org".to_vec()).unwrap_or(false), "parcel: round trip");
    let mut forged = bytes.clone();
    let at = 2 + 2 + b"noreply@example.com".len() + 2; // the recipient's first byte
    forged[at] = b'\r';
    c.check(Rendered::decode(&forged).is_none(), "parcel: a CR in a stored recipient is refused on decode");
    c.check(Rendered::decode(&bytes[..10]).is_none() && Rendered::decode(&[0, 0]).is_none(), "parcel: truncated or empty refused");

    // ---- the write and the email: one transaction
    let mut db = open();
    let clock = ManualClock::at(t0);
    let jobs_log = Arc::new(JobsLog::new());
    let reg = registry();
    let jobs = reg.open(db.schema(), Arc::new(clock.clone()), jobs_log.clone()).ok().unwrap();
    let state = app();
    let first = invite_tx(&mut db, &jobs, 1, "invite-1-ann", "ann@example.org", false);
    c.check(matches!(first, Ok((_, false))) && rows(&db) == 1 && jobs.parcels(&db).map(|p| p.len()).unwrap_or(0) == 1, "commit: the invitation and its email");
    let rolled = invite_tx(&mut db, &jobs, 2, "invite-2-bob", "bob@example.org", true);
    c.check(rolled.is_err() && rows(&db) == 1 && jobs.parcels(&db).map(|p| p.len()).unwrap_or(0) == 1, "rollback: neither");
    c.check(state.accepted.lock().unwrap().is_empty(), "nothing is sent from inside the transaction");

    // ---- the worker sends it, exactly the posted bytes
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(2))), "worker: sent and done");
    let sent = state.accepted.lock().unwrap().clone();
    c.check(sent.len() == 1 && sent[0] == r.message().to_vec(), "worker: the server received the rendered message as posted");
    c.check(jobs.parcels(&db).map(|p| p[0].delivered).unwrap_or(false), "worker: the parcel is delivered");
    c.check(matches!(invite_tx(&mut db, &jobs, 3, "invite-1-ann", "ann@example.org", false), Ok((_, true))), "the same key again: deduplicated");
    c.check(matches!(reg.work_one(&mut db, &jobs, &state), Ok(None)) && state.accepted.lock().unwrap().len() == 1, "and never sent twice");

    // ---- 451: retried on the backoff; then accepted
    state.code.store(451, Ordering::SeqCst);
    let _ = invite_tx(&mut db, &jobs, 4, "invite-4-cy", "cy@example.org", false);
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(0))), "451: the job is ready again (retry)");
    c.check(matches!(reg.work_one(&mut db, &jobs, &state), Ok(None)), "451: not before the backoff");
    clock.advance(30_000);
    state.code.store(250, Ordering::SeqCst);
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if x.attempt == 2 && matches!(x.stored, Ok(2))), "451 then 250: sent on attempt 2");

    // ---- 550: permanent, dead at once, not delivered
    state.code.store(550, Ordering::SeqCst);
    let (p5, _) = invite_tx(&mut db, &jobs, 5, "invite-5-di", "di@example.org", false).ok().unwrap();
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(3))), "550: dead after one attempt");
    c.check(jobs.parcels(&db).map(|ps| ps.iter().any(|p| p.id == p5 && !p.delivered)).unwrap_or(false), "550: not delivered");

    // ---- a stored envelope edited by hand is never sent
    state.code.store(250, Ordering::SeqCst);
    let (p6, _) = invite_tx(&mut db, &jobs, 6, "invite-6-ed", "ed@example.org", false).ok().unwrap();
    let outbox = db.schema().find(OUTBOX).unwrap();
    let _ = db.transaction(move |tx| {
        let row = tx.get(outbox, p6)?.unwrap();
        let mut body = match row.get(2) {
            Some(Value::Blob(b)) => b.clone(),
            _ => Vec::new(),
        };
        body[at] = b'\n';
        let mut cs = Changeset::for_update(&row);
        cs.put(2, Value::Blob(body));
        tx.update(&cs.validate().map_err(DbError::Invalid)?)
    });
    let before = state.accepted.lock().unwrap().len();
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(3))) && state.accepted.lock().unwrap().len() == before, "an injected envelope: bad_payload, nothing sent");

    // ---- the mailer's log: codes and numbers only
    let events = state.log.events();
    c.check(events.iter().filter(|e| matches!(e, MailEvent::Sent { code: 250, recipients: 1, .. })).count() == 2, "log: two sent (ann; cy on attempt 2)");
    c.check(events.iter().any(|e| matches!(e, MailEvent::Failed { transient: true, reply: 451, .. })), "log: the 451, transient");
    c.check(events.iter().any(|e| matches!(e, MailEvent::Failed { transient: false, reply: 550, .. })), "log: the 550, permanent");
    c.check(jobs_log.events().iter().any(|e| matches!(e, JobEvent::Posted { kind: "send_mail", deduped: true, .. })), "jobs log: posted again, deduplicated");

    // ---- ToLog: every MailEvent through observe's Log
    let rec = ToLog(Recorder { entries: Mutex::new(Vec::new()) });
    use cascabel_mailer::MailLog;
    rec.record(MailEvent::Sent { code: 250, recipients: 2, bytes: 812 });
    rec.record(MailEvent::AlreadySent);
    rec.record(MailEvent::Failed { code: "mail.io.timeout", transient: true, reply: 0 });
    rec.record(MailEvent::Failed { code: "mail.smtp.recipient_rejected", transient: false, reply: 550 });
    let entries = rec.0.entries.lock().unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.1).collect();
    c.check(names == vec!["mail_sent", "mail_already_sent", "mail_failed", "mail_failed"], "ToLog: one entry per event");
    c.check(entries[0].2 == vec!["code=250", "recipients=2", "bytes=812"], "ToLog: sent fields");
    c.check(entries[2].0 == Level::Warn && entries[3].0 == Level::Error, "ToLog: transient warns, permanent is an error");
    c.check(entries[3].2 == vec!["code=mail.smtp.recipient_rejected", "transient=false", "reply=550"], "ToLog: failed fields");
    let all: String = entries.iter().map(|e| e.2.join(" ")).collect::<Vec<_>>().join(" ");
    c.check(!all.contains('@'), "ToLog: no address in any field");

    // ---- a send through `attempt` without jobs, for custom senders
    let r7 = Rendered::new(&invite("fay@example.org"), &stamp(7)).ok().unwrap();
    c.check(matches!(attempt(&state, &r7), Attempt::Accepted(250)), "attempt: accepted");
    let _: fn(&App, Delivery<Rendered>, cascabel_jobs_worker::Claim) -> cascabel_jobs_worker::Settled = send::<App>;

    db.shutdown();
    println!("mail queue self-check: {} passed, {} failed", c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
