//! Self-check of the in-memory test sink (`cascabel_mailer::testing`), through the real
//! session code: `send_job`, `Mailer::connect`, and the jobs-backed `cascabel_mail_queue`
//! (Rust dialect; run by check-with-rattle.sh as `mail_test_sink_check`).
//!
//! What is checked: the captured envelope and decoded parts; every injected failure (each
//! verb, 4xx and 5xx, unreachable, a refused recipient) and its transient / permanent
//! class; scripts consumed in order; `send_job` retrying and then skipping an acknowledged
//! key; the TLS rule unchanged (a `Mailer::smtp` session over the sink fails closed, never
//! sends AUTH; the test-sink mailer refuses TCP; other mailers refuse the sink); `describe`
//! shows the opt-in; and the jobs worker retrying a temporary failure, failing a permanent
//! one, and never resending a delivered parcel.
//! Last line: `N checks, M failed`.

use std::sync::{Arc, Mutex};

use cascabel_jobs_worker::{entities, outbox_entities, Jobs, Key, ManualClock, MemoryLog as JobsLog, Registry};
use cascabel_mail_queue::{attempt, mail_outbox, send, Attempt, Rendered, SendsMail};
use cascabel_mailer::{
    deliver, describe, send_job, text, Address, DeliveryLog, Attachment, Body, Connection, Credentials, Domain, Failure, MailArgs,
    MailDecl, MailError, MailJob, MailKey, Mailbox, Mailer, Media, MemDeliveryLog, MemSink, Message, Outcome, Param,
    ParamKind, PlainBody, ReplyCode, Stamp, Text, Transport, Verb,
};
use db_query::{DbError, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::Schema;
use db_sqlite::MemBackend;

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

fn t(s: &str) -> Text {
    Text::new(s.as_bytes()).unwrap()
}

fn stamp(n: u8) -> Stamp {
    let mut random = [0u8; 16];
    random[15] = n;
    Stamp { unix: 1_700_000_000, random }
}

struct Welcome {
    name: Text,
}

impl MailArgs for Welcome {
    fn params() -> Vec<Param> {
        vec![Param { name: "name", kind: ParamKind::Text, note: "the person's name" }]
    }
    fn example() -> Welcome {
        Welcome { name: t("Ann") }
    }
}

const WELCOME: MailDecl<Welcome> = MailDecl {
    name: "welcome",
    purpose: "Greets a person who just signed up.",
    subject: |a| text(&[b"Welcome, ", a.name.as_bytes()]),
    body: |a| {
        let words = [b"Hello ".as_slice(), a.name.as_bytes(), b".\r\n.\r\nA line that is only a dot, above."].concat();
        Some(Body::alternative(PlainBody::new(&words)?, cascabel_core::Html::text(b"<b>hi</b>")))
    },
};

fn from() -> Mailbox {
    Mailbox::new(addr("noreply@example.com"))
}

fn welcome(to: &str) -> Message {
    WELCOME.compose(&Welcome { name: t("Zoë") }, from(), Mailbox::new(addr(to))).ok().unwrap()
}

fn job(key: &str, message: &Message, n: u8) -> MailJob {
    MailJob::new(MailKey::new(key.as_bytes()).unwrap(), message, &stamp(n)).ok().unwrap()
}

fn test_mailer(sink: &MemSink) -> Mailer {
    Mailer::in_memory_test_sink(sink, dom("app.example.com"), from())
}

/// One delivery through the test-sink mailer, as a worker does it.
fn send_once(mailer: &Mailer, job: &MailJob) -> Result<u16, MailError> {
    let mut log = MemDeliveryLog::new();
    match send_job(job, &mut log, mailer, &mut |m: &Mailer| m.connect_test_sink()) {
        Ok(Outcome::Sent(code)) => Ok(code),
        Ok(Outcome::AlreadySent) => Ok(0),
        Err(e) => Err(e),
    }
}

/// The app's state for the jobs worker: its mailer, whatever route it declares.
struct App {
    mailer: Mailer,
}

impl SendsMail for App {
    type Conn = Connection;
    fn mailer(&self) -> &Mailer {
        &self.mailer
    }
    fn connect(&self) -> Result<Connection, MailError> {
        self.mailer.connect()
    }
}

/// A stand-in for a real server's socket: records what is written, answers 220 then 250.
/// A test-sink mailer must never write a byte to it.
struct Wire {
    written: Arc<Mutex<Vec<u8>>>,
    pending: Vec<u8>,
}

impl Wire {
    fn new(written: &Arc<Mutex<Vec<u8>>>) -> Wire {
        Wire { written: written.clone(), pending: b"220 relay.example.net ESMTP\r\n".to_vec() }
    }
}

impl Transport for Wire {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        self.written.lock().unwrap().extend_from_slice(bytes);
        self.pending.extend_from_slice(b"250 ok\r\n");
        Ok(())
    }
    fn read_some(&mut self, buf: &mut [u8], _timeout_secs: u64) -> Result<usize, MailError> {
        if self.pending.is_empty() {
            return Err(MailError::Io(cascabel_mailer::Io::Closed));
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
    fn start_tls(&mut self, _server: &Domain) -> Result<(), MailError> {
        Err(MailError::TlsUnavailable)
    }
    fn is_encrypted(&self) -> bool {
        false
    }
}

/// An app state that pairs its mailer with a transport of its own choosing.
struct WiredApp {
    mailer: Mailer,
    written: Arc<Mutex<Vec<u8>>>,
}

impl SendsMail for WiredApp {
    type Conn = Wire;
    fn mailer(&self) -> &Mailer {
        &self.mailer
    }
    fn connect(&self) -> Result<Wire, MailError> {
        Ok(Wire::new(&self.written))
    }
}

fn open() -> Db<MemBackend> {
    let mut all = entities();
    all.extend(outbox_entities());
    let mut db = Db::open(MemBackend::new(), Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    db
}

fn post(db: &mut Db<MemBackend>, jobs: &Jobs, key: &str, to: &str, n: u8) -> Result<i64, DbError> {
    let jobs = jobs.clone();
    let key = Key::new(key.as_bytes()).unwrap();
    let rendered = Rendered::new(&welcome(to), &stamp(n)).ok().unwrap();
    db.transaction(move |tx| {
        let posted = jobs.post(tx, &mail_outbox("send_mail").ok().unwrap(), &key, &rendered).map_err(cascabel_jobs_worker::db_error)?;
        Ok(posted.parcel())
    })
}

fn code(r: &Result<u16, MailError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn transient(r: &Result<u16, MailError>) -> bool {
    match r {
        Ok(_) => false,
        Err(e) => e.transient(),
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    // ---- capture: the envelope, the stored bytes, the decoded parts
    let sink = MemSink::new();
    let mailer = test_mailer(&sink);
    let m = welcome("ann@example.org")
        .cc(Mailbox::new(addr("bo@example.org")))
        .unwrap()
        .bcc(addr("audit@example.net"))
        .unwrap()
        .attach(Attachment::new(t("terms.txt"), Media::PlainText, b"Be kind.".to_vec()).unwrap())
        .unwrap();
    let j = job("welcome:1", &m, 1);
    let r = send_once(&mailer, &j);
    c.check(r.as_ref().map(|x| *x == 250).unwrap_or(false), "capture: accepted with 250");
    c.check(sink.count() == 1 && sink.attempts() == 1, "capture: one message, one attempt");
    let got = sink.last().unwrap();
    c.check(got.bytes() == j.message.as_slice(), "capture: stored bytes are the rendered message (dot-stuffing undone)");
    c.check(got.sender() == "noreply@example.com", "capture: envelope sender");
    c.check(got.recipients() == vec!["ann@example.org", "bo@example.org", "audit@example.net"], "capture: envelope recipients, Bcc included");
    c.check(got.sent_to("audit@example.net") && !got.sent_to("eve@example.org"), "capture: sent_to");
    c.check(got.subject() == "Welcome, Zoë", "capture: subject decoded (UTF-8 encoded word)");
    c.check(got.text().starts_with("Hello Zoë.\r\n.\r\nA line that is only a dot"), "capture: text decoded from base64, a lone-dot line intact");
    c.check(got.html() == Some(String::from("&lt;b&gt;hi&lt;/b&gt;")), "capture: html decoded");
    let att = got.attachments();
    c.check(att.len() == 1 && att[0].0 == "terms.txt" && att[0].2 == b"Be kind.".to_vec(), "capture: attachment");
    c.check(got.mail_name() == Some(String::from("welcome")), "capture: the declared mail's name");
    c.check(got.read().map(|r| r.to.len() == 1 && r.cc.len() == 1).unwrap_or(false), "capture: To and Cc headers (Bcc not in the headers)");
    c.check(!String::from_utf8_lossy(got.bytes()).contains("audit@"), "capture: the Bcc address is in no header");
    c.check(sink.sent_to("bo@example.org").len() == 1 && sink.sent_to("zed@example.org").is_empty(), "sink: sent_to filter");
    // Raw bytes with lines that start with a dot: stuffed on the wire, stored unstuffed.
    let raw = b"Subject: x\r\n\r\n.hello\r\n.\r\n..two\r\nbye".to_vec();
    let mut tr = mailer.connect_test_sink().ok().unwrap();
    let r = deliver(&mut tr, mailer.session(j.envelope.clone(), raw), mailer.tls_name(), &mut |_| {});
    c.check(code(&r) == "ok", "raw: accepted");
    c.check(sink.last().map(|m| m.bytes() == b"Subject: x\r\n\r\n.hello\r\n.\r\n..two\r\nbye\r\n").unwrap_or(false), "raw: leading dots unstuffed as a server stores them");
    c.check(sink.last().map(|m| { let _ = (m.subject(), m.text(), m.html(), m.attachments()); m.mail_name().is_none() }).unwrap_or(false), "raw: the accessors on bytes the writer did not make: no panic, no mail name");
    let taken = sink.take();
    c.check(taken.len() == 2, "sink: take returns everything");
    let taken = vec![taken[0].clone()];
    c.check(taken.len() == 1 && sink.count() == 0 && sink.last().is_none(), "sink: take empties it");

    // ---- injected failures: the default verdict
    let sink = MemSink::new();
    let mailer = test_mailer(&sink);
    let j = job("welcome:2", &welcome("cy@example.org"), 2);
    sink.fail_next(Failure::Temporary);
    let r = send_once(&mailer, &j);
    c.check(code(&r) == "mail.smtp.message_rejected" && transient(&r), "Temporary: 451 after the message, transient");
    c.check(matches!(r, Err(e) if e.reply_code() == 451), "Temporary: reply code 451");
    c.check(sink.count() == 0 && sink.attempts() == 1, "Temporary: nothing captured");
    sink.fail_next(Failure::Permanent);
    let r = send_once(&mailer, &j);
    c.check(code(&r) == "mail.smtp.message_rejected" && !transient(&r), "Permanent: 550, permanent");
    c.check(matches!(r, Err(e) if e.reply_code() == 550), "Permanent: reply code 550");
    let r = send_once(&mailer, &j);
    c.check(code(&r) == "ok" && sink.count() == 1 && sink.attempts() == 3, "after the script runs out: accepted");

    // ---- every verb, 4xx and 5xx
    let verbs = [
        (Verb::Greeting, "mail.smtp.greeting_rejected"),
        (Verb::Ehlo, "mail.smtp.ehlo_rejected"),
        (Verb::Mail, "mail.smtp.sender_rejected"),
        (Verb::Rcpt, "mail.smtp.recipient_rejected"),
        (Verb::Data, "mail.smtp.data_rejected"),
        (Verb::Message, "mail.smtp.message_rejected"),
    ];
    for (verb, expect) in verbs.iter() {
        for n in [421u16, 452, 550, 554].iter() {
            let sink = MemSink::new();
            let mailer = test_mailer(&sink);
            sink.fail_next(Failure::Reply(*verb, ReplyCode::new(*n).unwrap()));
            let r = send_once(&mailer, &j);
            let what = format!("{} {}", verb.name(), n);
            c.check(code(&r) == *expect, &format!("{}: {} (got {})", what, expect, code(&r)));
            c.check(transient(&r) == (*n < 500), &format!("{}: transient iff 4xx", what));
            c.check(matches!(r, Err(e) if e.reply_code() == *n), &format!("{}: the reply code", what));
            c.check(sink.count() == 0, &format!("{}: nothing captured", what));
        }
    }

    // ---- unreachable, scripts in order, refused recipients
    let sink = MemSink::new();
    let mailer = test_mailer(&sink);
    sink.fail_next(Failure::Unreachable);
    sink.fail_next(Failure::Temporary);
    sink.fail_next(Failure::Permanent);
    let r1 = send_once(&mailer, &j);
    let r2 = send_once(&mailer, &j);
    let r3 = send_once(&mailer, &j);
    let r4 = send_once(&mailer, &j);
    c.check(code(&r1) == "mail.io.connect" && transient(&r1), "Unreachable: mail.io.connect, transient");
    c.check(transient(&r2) && !transient(&r3) && code(&r4) == "ok", "the script is consumed in order, one per connection");
    c.check(sink.attempts() == 4 && sink.count() == 1, "four attempts, one capture");
    sink.fail_next(Failure::Temporary);
    sink.clear_refusals();
    c.check(code(&send_once(&mailer, &j)) == "ok", "clear_refusals drops queued failures");

    let sink = MemSink::new();
    let mailer = test_mailer(&sink);
    sink.refuse_recipient(&addr("gone@example.org"), ReplyCode::new(550).unwrap());
    let r = send_once(&mailer, &job("w:3", &welcome("gone@example.org"), 3));
    c.check(code(&r) == "mail.smtp.recipient_rejected" && !transient(&r), "refuse_recipient: 550 at RCPT");
    let r = send_once(&mailer, &job("w:4", &welcome("gone@example.org"), 4));
    c.check(code(&r) == "mail.smtp.recipient_rejected", "refuse_recipient: on every attempt");
    let r = send_once(&mailer, &job("w:5", &welcome("here@example.org").cc(Mailbox::new(addr("gone@example.org"))).unwrap(), 5));
    c.check(code(&r) == "mail.smtp.recipient_rejected" && sink.count() == 0, "a refused Cc: nothing is sent to anyone");
    c.check(code(&send_once(&mailer, &job("w:6", &welcome("here@example.org"), 6))) == "ok", "another recipient: delivered");
    sink.refuse_recipient(&addr("busy@example.org"), ReplyCode::new(452).unwrap());
    let r = send_once(&mailer, &job("w:7", &welcome("busy@example.org"), 7));
    c.check(code(&r) == "mail.smtp.recipient_rejected" && transient(&r), "refuse_recipient 452: transient");
    sink.clear_refusals();
    c.check(code(&send_once(&mailer, &job("w:8", &welcome("gone@example.org"), 8))) == "ok", "clear_refusals: delivered");

    // ---- ReplyCode: only refusals
    c.check(ReplyCode::new(399).is_none() && ReplyCode::new(250).is_none() && ReplyCode::new(600).is_none() && ReplyCode::new(0).is_none(), "ReplyCode: no success or out-of-range code");
    c.check(ReplyCode::new(400).map(|r| r.temporary()).unwrap_or(false) && ReplyCode::new(599).map(|r| !r.temporary()).unwrap_or(false), "ReplyCode: 400..=599, temporary iff 4xx");

    // ---- send_job: a retry after a temporary failure, then never twice
    let sink = MemSink::new();
    let mailer = test_mailer(&sink);
    let mut log = MemDeliveryLog::new();
    let j = job("welcome:9", &welcome("di@example.org"), 9);
    sink.fail_next(Failure::Temporary);
    let a = send_job(&j, &mut log, &mailer, &mut |m: &Mailer| m.connect_test_sink());
    c.check(matches!(a, Err(e) if e.transient()), "send_job: temporary failure is an error, transient");
    let b = send_job(&j, &mut log, &mailer, &mut |m: &Mailer| m.connect_test_sink());
    c.check(matches!(b, Ok(Outcome::Sent(250))), "send_job: the retry is sent");
    let d = send_job(&j, &mut log, &mailer, &mut |m: &Mailer| m.connect_test_sink());
    c.check(matches!(d, Ok(Outcome::AlreadySent)) && sink.count() == 1 && sink.attempts() == 2, "send_job: acknowledged, not sent again, no connection opened");

    // ---- the TLS rule is unchanged: the sink never encrypts
    let sink = MemSink::new();
    let smtp = Mailer::smtp(dom("smtp.example.com"), 587, Some(Credentials::new(b"user", b"s3cret").unwrap()), dom("app.example.com"), from());
    let tm = test_mailer(&sink);
    let mut tr = tm.connect_test_sink().ok().unwrap();
    c.check(!tr.is_encrypted(), "MemTransport: never encrypted");
    c.check(matches!(tr.start_tls(&dom("smtp.example.com")), Err(MailError::TlsUnavailable)), "MemTransport: start_tls refused");
    // A sink connection driven by a TLS-requiring session (as if wired by hand to an smtp mailer).
    let mut tr = tm.connect_test_sink().ok().unwrap();
    let j = job("welcome:10", &welcome("ed@example.org"), 10);
    let r = deliver(&mut tr, smtp.session(j.envelope.clone(), j.message.clone()), smtp.tls_name(), &mut |_| {});
    c.check(code(&r) == "mail.tls.unavailable" && !transient(&r), "a Mailer::smtp session over the sink fails closed: mail.tls.unavailable");
    c.check(sink.count() == 0, "and nothing is captured (no MAIL, no AUTH in plain text)");
    let mut log = MemDeliveryLog::new();
    let r = send_job(&j, &mut log, &smtp, &mut |_m: &Mailer| tm.connect_test_sink());
    c.check(matches!(r, Err(MailError::TlsUnavailable)) && sink.count() == 0, "send_job with an smtp mailer and the sink: refused");
    c.check(smtp.connect_test_sink().is_err(), "an smtp mailer refuses connect_test_sink");
    let relay = Mailer::local_relay_plaintext(2525, dom("app.example.com"), from());
    c.check(relay.connect_test_sink().is_err() && !relay.is_test_sink() && !smtp.is_test_sink(), "a local-relay mailer refuses connect_test_sink");
    c.check(matches!(tm.connect_tcp(), Err(MailError::Io(_))), "the test-sink mailer refuses connect_tcp");
    c.check(tm.is_test_sink(), "is_test_sink");
    c.check(matches!(tm.connect(), Ok(Connection::TestSink(_))), "Mailer::connect follows the declared route: the sink");

    // ---- the test-sink mailer's plain-text session runs only over its own sink
    let written = Arc::new(Mutex::new(Vec::new()));
    let j = job("welcome:15", &welcome("jo@example.org"), 15);
    let mut log = MemDeliveryLog::new();
    let r = send_job(&j, &mut log, &tm, &mut |_m: &Mailer| Ok(Wire::new(&written)));
    c.check(matches!(r, Err(MailError::TlsUnavailable)), "send_job: test-sink mailer with another transport is refused (mail.tls.unavailable)");
    c.check(written.lock().unwrap().is_empty(), "and not one byte reaches that transport (no plain-text EHLO, MAIL, DATA)");
    c.check(!log.acknowledged(&j.key), "and nothing is recorded as sent");
    let other = MemSink::new();
    let om = test_mailer(&other);
    let r = send_job(&j, &mut log, &tm, &mut |_m: &Mailer| om.connect_test_sink());
    c.check(matches!(r, Err(MailError::TlsUnavailable)) && other.count() == 0 && sink.count() == 0, "send_job: test-sink mailer with a different sink's connection is refused");
    let r = send_job(&j, &mut log, &tm, &mut |m: &Mailer| m.connect());
    c.check(matches!(r, Ok(Outcome::Sent(250))) && sink.count() == 1, "send_job: test-sink mailer over its own sink (via Mailer::connect) is sent");
    let mut wire = Wire::new(&written);
    let r = tm.deliver(&mut wire, j.envelope.clone(), j.message.clone(), &mut |_| {});
    c.check(code(&r) == "mail.tls.unavailable" && !transient(&r) && written.lock().unwrap().is_empty(), "Mailer::deliver: test-sink mailer over a wire refused, permanent, nothing written");
    c.check(tm.admits(&Wire::new(&written)).is_err() && smtp.admits(&Wire::new(&written)).is_ok() && relay.admits(&Wire::new(&written)).is_ok(), "admits: only the test-sink mailer is restricted");
    let wired = WiredApp { mailer: test_mailer(&sink), written: written.clone() };
    let r = Rendered::new(&welcome("jo@example.org"), &stamp(16)).ok().unwrap();
    c.check(matches!(attempt(&wired, &r), Attempt::Permanent(MailError::TlsUnavailable)) && written.lock().unwrap().is_empty(), "queue attempt: test-sink mailer with an app-chosen transport is Permanent, nothing written");
    let wired = WiredApp { mailer: Mailer::local_relay_plaintext(2525, dom("app.example.com"), from()), written: written.clone() };
    c.check(matches!(attempt(&wired, &r), Attempt::Transient(_) | Attempt::Permanent(_) | Attempt::Accepted(_)) && !written.lock().unwrap().is_empty(), "queue attempt: a local-relay mailer still talks to its transport (not over-restricted)");

    // ---- Mailer::connect: no TLS transport here, so an smtp route is refused, not opened
    c.check(matches!(smtp.connect(), Err(MailError::TlsUnavailable)), "Mailer::connect: smtp route refused with mail.tls.unavailable (needs the tls/ transport)");

    // ---- addresses compare with ASCII case ignored
    let sink = MemSink::new();
    let cm = test_mailer(&sink);
    sink.refuse_recipient(&addr("Ann@Example.ORG"), ReplyCode::new(550).unwrap());
    let r = send_once(&cm, &job("welcome:17", &welcome("ann@example.org"), 17));
    c.check(code(&r) == "mail.smtp.recipient_rejected" && sink.count() == 0, "refuse_recipient: case-different address refused");
    sink.clear_refusals();
    let r = send_once(&cm, &job("welcome:18", &welcome("ann@example.org"), 18));
    c.check(matches!(r, Ok(250)) && sink.count() == 1, "after clear_refusals: sent");
    c.check(sink.sent_to("ANN@EXAMPLE.ORG").len() == 1 && sink.last().map(|m| m.sent_to("Ann@Example.Org") && !m.sent_to("ann@example.or")).unwrap_or(false), "sent_to: ASCII case ignored, still exact otherwise");

    // ---- describe: the opt-in is shown
    let cat = describe(&[&WELCOME], Some(&tm));
    let md = cat.markdown();
    let json = String::from_utf8_lossy(&cat.json()).to_string();
    c.check(cat.test_sink && cat.ok(), "describe: test_sink, declarations sound");
    c.check(md.contains("**TEST SINK: this mailer delivers to an in-memory sink; no mail leaves the process.**"), "describe: markdown banner");
    c.check(md.contains("IN-MEMORY TEST SINK: NOTHING IS DELIVERED") && md.contains("opt-in: Mailer::in_memory_test_sink"), "describe: transport rows");
    c.check(json.contains("\"test_sink\":true"), "describe: json test_sink true");
    let cat = describe(&[&WELCOME], Some(&smtp));
    c.check(!cat.test_sink && !cat.markdown().contains("TEST SINK") && String::from_utf8_lossy(&cat.json()).contains("\"test_sink\":false"), "describe: a real mailer is not a test sink");
    c.check(!cat.markdown().contains("s3cret"), "describe: never a password");

    // ---- the jobs worker, through cascabel_mail_queue, with the sink
    let mut db = open();
    let clock = ManualClock::at(1_700_000_000_000);
    let jobs_log = Arc::new(JobsLog::new());
    let reg: Registry<App> = Registry::new().deliver(&mail_outbox("send_mail").ok().unwrap(), send::<App>);
    let jobs = reg.open(db.schema(), Arc::new(clock.clone()), jobs_log.clone()).ok().unwrap();
    let sink = MemSink::new();
    let state = App { mailer: test_mailer(&sink) };

    sink.fail_next(Failure::Temporary);
    let _ = post(&mut db, &jobs, "welcome-11", "fay@example.org", 11);
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(0))), "jobs: Temporary -> the job is ready again (retry)");
    c.check(sink.count() == 0 && matches!(reg.work_one(&mut db, &jobs, &state), Ok(None)), "jobs: nothing sent, not before the backoff");
    clock.advance(30_000);
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if x.attempt == 2 && matches!(x.stored, Ok(2))), "jobs: sent on attempt 2");
    c.check(sink.count() == 1 && sink.last().map(|m| m.sent_to("fay@example.org") && m.subject() == "Welcome, Zoë").unwrap_or(false), "jobs: the sink has it");
    c.check(matches!(reg.work_one(&mut db, &jobs, &state), Ok(None)) && sink.count() == 1, "jobs: never sent twice");

    sink.fail_next(Failure::Permanent);
    let p = post(&mut db, &jobs, "welcome-12", "gus@example.org", 12).ok().unwrap();
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(3))), "jobs: Permanent -> dead after one attempt");
    c.check(jobs.parcels(&db).map(|ps| ps.iter().any(|q| q.id == p && !q.delivered)).unwrap_or(false), "jobs: Permanent -> not delivered");

    sink.fail_next(Failure::Unreachable);
    let _ = post(&mut db, &jobs, "welcome-13", "hal@example.org", 13);
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(0))), "jobs: Unreachable -> retry");
    clock.advance(3_600_000);
    let ran = reg.work_one(&mut db, &jobs, &state);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(2))) && sink.sent_to("hal@example.org").len() == 1, "jobs: Unreachable then delivered");

    let r = Rendered::new(&welcome("ivy@example.org"), &stamp(14)).ok().unwrap();
    sink.fail_next(Failure::Reply(Verb::Rcpt, ReplyCode::new(450).unwrap()));
    c.check(matches!(attempt(&state, &r), Attempt::Transient(_)), "attempt: 450 at RCPT is Transient");
    sink.fail_next(Failure::Reply(Verb::Mail, ReplyCode::new(553).unwrap()));
    c.check(matches!(attempt(&state, &r), Attempt::Permanent(_)), "attempt: 553 at MAIL is Permanent");
    c.check(matches!(attempt(&state, &r), Attempt::Accepted(250)), "attempt: accepted");

    db.shutdown();
    println!("mail test-sink self-check: {} passed, {} failed", c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
