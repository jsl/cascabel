//! The account flows end to end, generic over the database backend: run on the in-memory
//! backend by `accounts_flows_check` (tools/agent/check) and on real SQLite by
//! `accounts_sqlite` (../check-with-rattle.sh). Every check is counted.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cascabel_accounts_shell::{
    deliver, entities, mail_outbox, AccountError, AccountEvent, Accounts, AccountsDecl, Limit, ManualClock, MemoryLog,
    Outcome, Requester, SendsAccountMail, SeqRandom, SessionRevoker, SignInPolicy, TokenState,
};
use cascabel_accounts_shell::flows::MAIL_KIND;
use cascabel_accounts_shell::store::{T_STATE, T_USER};
use cascabel_crypto::{Key as CKey, XKey};
use cascabel_jobs_worker::{entities as job_entities, outbox_entities, Jobs, ManualClock as JobClock, NoLog as JobNoLog, Registry, OUTBOX};
use cascabel_mail_queue::{Attempt, Rendered};
use db_query::{Backend, Col, DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{CmpOp, Schema, Value};

pub struct Checks {
    pub passed: u64,
    pub failed: u64,
}

impl Checks {
    pub fn new() -> Checks {
        Checks { passed: 0, failed: 0 }
    }
    pub fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

/// The app's state for the jobs worker: the mail key and an in-memory mail sink.
pub struct App {
    pub key: XKey,
    pub sent: Mutex<Vec<Vec<u8>>>,
    pub fail_next: AtomicUsize,
}

impl SendsAccountMail for App {
    fn mail_key(&self) -> &XKey {
        &self.key
    }
    fn send(&self, rendered: &Rendered) -> Attempt {
        if self.fail_next.load(Ordering::SeqCst) > 0 {
            self.fail_next.fetch_sub(1, Ordering::SeqCst);
            return Attempt::Transient(cascabel_mailer::MailError::Invalid);
        }
        self.sent.lock().unwrap().push(rendered.message().to_vec());
        Attempt::Accepted(250)
    }
}

pub fn key(byte: u8) -> XKey {
    XKey::new(CKey::from_slice(&[byte; 32]).ok().unwrap())
}

/// Records which users had their sessions revoked.
pub struct Revoked(pub Mutex<Vec<(u64, u64)>>);

impl SessionRevoker for Revoked {
    fn revoke_user(&self, user: u64, epoch: u64) {
        self.0.lock().unwrap().push((user, epoch));
    }
}

pub fn decl() -> AccountsDecl {
    AccountsDecl::new("member")
        .sender(b"noreply@example.com")
        .app_name(b"Example")
        .links(b"https://app.example.com")
        .verify_within(86400)
        .reset_within(1800)
        .passwords(12, 64)
        .limit("sign_up", Limit::new(50, 3, 900))
}

pub struct World<B: Backend> {
    pub db: Db<B>,
    pub jobs: Jobs,
    pub registry: Registry<App>,
    pub accounts: Accounts,
    pub app: App,
    pub clock: Arc<ManualClock>,
    pub job_clock: JobClock,
    pub log: Arc<MemoryLog>,
}

pub const T0: u64 = 1_800_000_000;

pub fn schema() -> Schema {
    let mut all = entities("member");
    all.extend(job_entities());
    all.extend(outbox_entities());
    Schema::new(all).ok().unwrap()
}

pub fn world<B: Backend>(backend: B) -> World<B> {
    let mut db = Db::open(backend, schema(), Vec::new(), default_config()).ok().unwrap();
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    let registry: Registry<App> = Registry::new().deliver(&mail_outbox(MAIL_KIND).ok().unwrap(), deliver::<App>);
    let job_clock = JobClock::at(T0 * 1000);
    let jobs = registry.open(db.schema(), Arc::new(job_clock.clone()), Arc::new(JobNoLog)).ok().unwrap();
    let clock = Arc::new(ManualClock::at(T0));
    let log = Arc::new(MemoryLog::new());
    let accounts = match decl().build() {
        Ok(p) => p.open(db.schema(), jobs.clone(), key(7), clock.clone(), Arc::new(SeqRandom::new(1)), log.clone()),
        Err(_) => panic!("declaration"),
    };
    let accounts = match accounts {
        Ok(a) => a,
        Err(e) => panic!("open: {}", e.code()),
    };
    World { db, jobs, registry, accounts, app: App { key: key(7), sent: Mutex::new(Vec::new()), fail_next: AtomicUsize::new(0) }, clock, job_clock, log }
}

impl<B: Backend> World<B> {
    pub fn tx<T: Send + 'static>(&mut self, f: impl Fn(&Accounts, &mut db_runtime::WriteTx<B::Conn>) -> Result<T, AccountError> + Send + 'static) -> Result<T, AccountError> {
        let a = self.accounts.clone();
        match self.db.transaction(move |tx| match f(&a, tx) {
            Ok(v) => Ok(Ok(v)),
            Err(e) if e.rolls_back() => Err(e.into_db()),
            Err(e) => Ok(Err(e)),
        }) {
            Ok(r) => r,
            Err(e) => Err(AccountError::Store(e)),
        }
    }

    pub fn sign_up(&mut self, address: &str, password: &str) -> Result<(), AccountError> {
        let (a, p) = (address.as_bytes().to_vec(), password.as_bytes().to_vec());
        self.tx(move |acc, tx| acc.sign_up(tx, &a, &p)).map(|_| ())
    }
    pub fn resend(&mut self, address: &str) -> Result<(), AccountError> {
        let a = address.as_bytes().to_vec();
        self.tx(move |acc, tx| acc.resend_verification(tx, &a)).map(|_| ())
    }
    pub fn forgot(&mut self, address: &str) -> Result<(), AccountError> {
        let a = address.as_bytes().to_vec();
        self.tx(move |acc, tx| acc.forgot_password(tx, &a)).map(|_| ())
    }
    pub fn verify(&mut self, token: &str) -> Result<u64, AccountError> {
        let t = token.as_bytes().to_vec();
        self.tx(move |acc, tx| acc.verify_email(tx, &t)).map(|c| c.user)
    }
    pub fn reset(&mut self, token: &str, password: &str) -> Result<(u64, u64, u64), AccountError> {
        let (t, p) = (token.as_bytes().to_vec(), password.as_bytes().to_vec());
        self.tx(move |acc, tx| acc.reset_password(tx, &t, &p)).map(|d| (d.user, d.epoch, d.superseded))
    }
    pub fn sign_in(&self, address: &str, password: &str) -> Result<(u64, u64, bool), AccountError> {
        let a = self.accounts.clone();
        let (ad, p) = (address.as_bytes().to_vec(), password.as_bytes().to_vec());
        match self.db.read(move |tx| Ok(a.sign_in(tx, &ad, &p))) {
            Ok(r) => r.map(|v| (v.user(), v.epoch(), v.address_confirmed())),
            Err(e) => Err(AccountError::Store(e)),
        }
    }
    pub fn session_current(&self, user: u64, epoch: u64) -> bool {
        let a = self.accounts.clone();
        matches!(self.db.read(move |tx| Ok(a.session_current(tx, user, epoch))), Ok(Ok(true)))
    }
    pub fn user_id(&self, address: &str) -> Option<u64> {
        let a = self.accounts.clone();
        let ad = address.as_bytes().to_vec();
        match self.db.read(move |tx| Ok(a.lookup(tx, &ad))) {
            Ok(Ok(v)) => v,
            _ => None,
        }
    }
    /// Delivers every due mail; returns how many jobs ran.
    pub fn drain(&mut self) -> usize {
        let mut n = 0;
        while let Ok(Some(_)) = self.registry.work_one(&mut self.db, &self.jobs, &self.app) {
            n += 1;
            if n > 100 {
                break;
            }
        }
        n
    }
    pub fn parcels(&self) -> usize {
        self.jobs.parcels(&self.db).map(|p| p.len()).unwrap_or(999)
    }
    /// The token rows of `user`: (state code).
    pub fn token_states(&self, user: u64) -> Vec<i64> {
        let te = self.db.schema().find("member_token").unwrap();
        let rows = self.db.read(move |tx| {
            tx.select(&db_query::Select {
                entity: te,
                filter: Filter::Cmp { col: Col::Field(T_USER), op: CmpOp::Eq, value: Value::Int(user as i64) },
                order: vec![(Col::Id, db_query::Dir::Asc)],
                limit: None,
                offset: 0,
            })
        });
        rows.unwrap_or_default().iter().map(|r| match r.get(T_STATE) { Some(Value::Int(v)) => *v, _ => -1 }).collect()
    }
    pub fn users(&self) -> u64 {
        let ue = self.db.schema().find("member").unwrap();
        self.db.read(move |tx| tx.count(ue, Filter::All)).unwrap_or(999)
    }
    pub fn outbox_bodies(&self) -> Vec<Vec<u8>> {
        let ob = self.db.schema().find(OUTBOX).unwrap();
        let rows = self.db.read(move |tx| tx.select(&db_query::Select { entity: ob, filter: Filter::All, order: Vec::new(), limit: None, offset: 0 }));
        rows.unwrap_or_default().iter().map(|r| match r.get(2) { Some(Value::Blob(b)) => b.clone(), _ => Vec::new() }).collect()
    }
    /// The last mail delivered to the sink, as text.
    pub fn last_mail(&self) -> String {
        self.app.sent.lock().unwrap().last().map(|m| decoded(m)).unwrap_or_default()
    }
    pub fn mails(&self) -> usize {
        self.app.sent.lock().unwrap().len()
    }
}

/// A sent message as text: its raw header and body, then its decoded plain text (the body
/// is base64 on the wire).
pub fn decoded(m: &[u8]) -> String {
    let raw = String::from_utf8_lossy(m).to_string();
    match cascabel_mailer::read(m) {
        Some(r) => format!("{}\n{}", raw, String::from_utf8_lossy(&r.text)),
        None => raw,
    }
}

/// The token in a mail's link (`?t=` then 96 hex characters).
pub fn token_in(mail: &str) -> Option<String> {
    let at = mail.find("?t=")? + 3;
    let t: String = mail[at..].chars().take(96).collect();
    if t.len() == 96 && t.chars().all(|c| c.is_ascii_hexdigit()) { Some(t) } else { None }
}

fn header(mail: &str, name: &str) -> String {
    for line in mail.lines() {
        if let Some(v) = line.strip_prefix(name) {
            return v.trim().to_string();
        }
    }
    String::new()
}

fn is_invalid_token(r: &Result<impl Sized, AccountError>) -> bool {
    matches!(r, Err(AccountError::InvalidToken))
}

pub fn run_all<B: Backend>(c: &mut Checks, make: &dyn Fn(&str) -> B, label: &str) {
    declarations(c);
    flows(c, world(make("flows")), label);
    enumeration(c, world(make("enumeration")), label);
    reset(c, world(make("reset")), label);
    rollback_and_seal(c, world(make("rollback")), label);
    throttles(c, world(make("throttle")), label);
}

fn declarations(c: &mut Checks) {
    let bad = AccountsDecl::new("Member")
        .sender(b"not an address")
        .links(b"http://example.com/")
        .verify_within(10)
        .reset_within(99_999_999)
        .passwords(4, 2000)
        .limit("sign-up", Limit::new(1, 1, 60))
        .limit("redeem", Limit::new(0, 1, 60))
        .build();
    let codes: Vec<&str> = match &bad {
        Err(issues) => issues.iter().map(|i| i.code).collect(),
        Ok(_) => Vec::new(),
    };
    for want in [
        "accounts.bad_entity_name",
        "accounts.lifetime_too_short",
        "accounts.lifetime_too_long",
        "accounts.password_floor",
        "accounts.unknown_limit_kind",
        "accounts.bad_sender",
        "accounts.bad_link_base",
        "limit_zero",
    ] {
        c.check(codes.contains(&want), &format!("declaration: {} reported", want));
    }
    let no_verify = decl().flows(cascabel_accounts_shell::Flows { sign_up: true, verification: false, reset: true }).build();
    c.check(matches!(&no_verify, Err(i) if i.iter().any(|x| x.code == "accounts.sign_up_needs_verification")), "declaration: sign-up without verification refused");
    match decl().build() {
        Ok(plan) => {
            let md = plan.describe_markdown();
            c.check(md.starts_with("| setting | value | guarantee |") && md.contains("| passwords | 12 to 64 bytes"), "describe: markdown table");
            c.check(md.contains("links work 1 d") && md.contains("links work 30 min") && md.contains("`account_reset`"), "describe: lifetimes and mails");
            let js = plan.describe_json();
            c.check(js.starts_with("[{\"setting\":\"user entity\"") && js.ends_with("}]"), "describe: JSON");
        }
        Err(_) => c.check(false, "declaration: the good one builds"),
    }
    // the schema must hold exactly entities()
    let wrong = Schema::new(job_entities()).ok().unwrap();
    let opened = decl().build().ok().unwrap().open(&wrong, Registry::<App>::new().open(&wrong, Arc::new(JobClock::at(0)), Arc::new(JobNoLog)).ok().unwrap(), key(1), Arc::new(ManualClock::at(0)), Arc::new(SeqRandom::new(0)), Arc::new(MemoryLog::new()));
    c.check(matches!(opened, Err(AccountError::Store(_))), "open: refused without the entities");
}

fn flows<B: Backend>(c: &mut Checks, mut w: World<B>, label: &str) {
    let l = |s: &str| format!("{} {}", label, s);
    // sign-up: account, token row, one parcel; nothing sent yet
    c.check(w.sign_up(" Ann@Example.ORG ", "correct horse battery").is_ok(), &l("sign-up: Ack"));
    let ann = w.user_id("ann@example.org");
    c.check(ann.is_some() && w.users() == 1, &l("sign-up: the account, address normalized"));
    let ann = ann.unwrap_or(0);
    c.check(w.token_states(ann) == vec![0] && w.parcels() == 1 && w.mails() == 0, &l("sign-up: one issued token and one parcel, nothing sent inside the transaction"));
    c.check(matches!(w.sign_in("ann@example.org", "correct horse battery"), Err(AccountError::Unverified)), &l("sign-in: unverified refused (right password)"));
    c.check(matches!(w.sign_in("ann@example.org", "wrong password!!"), Err(AccountError::InvalidCredentials)), &l("sign-in: wrong password"));
    c.check(matches!(w.sign_in("nobody@example.org", "correct horse battery"), Err(AccountError::InvalidCredentials)), &l("sign-in: unknown address, same error"));
    c.check(w.drain() == 1 && w.mails() == 1, &l("worker: the mail is delivered"));
    let first = w.last_mail();
    c.check(header(&first, "To:").contains("ann@example.org") && header(&first, "X-Cascabel-Mail:") == "account_verify", &l("mail: verification to the address"));
    let t1 = token_in(&first);
    c.check(t1.is_some() && first.contains("https://app.example.com/account/verify?t="), &l("mail: carries the link"));
    let t1 = t1.unwrap_or_default();

    // sign-up again while unverified: a new link, the old one superseded, the password unchanged
    c.check(w.sign_up("ann@example.org", "another password 2").is_ok(), &l("sign-up again: Ack"));
    w.drain();
    let t2 = token_in(&w.last_mail()).unwrap_or_default();
    c.check(t2 != t1 && w.token_states(ann) == vec![3, 0], &l("sign-up again: new token, old row superseded"));
    c.check(is_invalid_token(&w.verify(&t1)), &l("verify: the superseded link refused"));
    c.check(w.token_states(ann) == vec![3, 0], &l("verify: a refused link changes nothing else"));
    let mut tampered = t2.clone().into_bytes();
    tampered[95] = if tampered[95] == b'0' { b'1' } else { b'0' };
    c.check(is_invalid_token(&w.verify(&String::from_utf8(tampered).unwrap())), &l("verify: one changed secret digit refused"));
    c.check(is_invalid_token(&w.verify(&t2.to_uppercase())), &l("verify: uppercase hex refused (one spelling)"));
    c.check(is_invalid_token(&w.verify(&t2[..95])) && is_invalid_token(&w.verify("")), &l("verify: short or empty refused"));
    c.check(is_invalid_token(&w.reset(&t2, "a new password 1")), &l("reset: a verify token does not reset"));
    c.check(w.token_states(ann) == vec![3, 0], &l("the token is still issued after mismatches"));
    c.check(matches!(w.verify(&t2), Ok(u) if u == ann), &l("verify: accepted"));
    c.check(w.token_states(ann) == vec![3, 1], &l("verify: row used"));
    c.check(is_invalid_token(&w.verify(&t2)), &l("verify: used once, refused after"));
    c.check(matches!(w.sign_in("ANN@example.org", "correct horse battery"), Ok((u, 0, true)) if u == ann), &l("sign-in: verified, epoch 0, original password"));
    c.check(matches!(w.sign_in("ann@example.org", "another password 2"), Err(AccountError::InvalidCredentials)), &l("sign-in: sign-up again did not change the password"));

    // expiry
    c.check(w.sign_up("bo@example.org", "bo's long password").is_ok(), &l("sign-up bo"));
    w.drain();
    let tb = token_in(&w.last_mail()).unwrap_or_default();
    let bo = w.user_id("bo@example.org").unwrap_or(0);
    w.clock.advance(86400);
    c.check(is_invalid_token(&w.verify(&tb)) && w.token_states(bo) == vec![2], &l("verify: expired link refused and marked expired"));
    c.check(w.resend("bo@example.org").is_ok(), &l("resend: Ack"));
    w.drain();
    let tb2 = token_in(&w.last_mail()).unwrap_or_default();
    c.check(matches!(w.verify(&tb2), Ok(u) if u == bo), &l("resend: the new link verifies"));
    c.check(w.resend("bo@example.org").is_ok() && w.drain() == 1 && header(&w.last_mail(), "X-Cascabel-Mail:") == "account_already_verified", &l("resend for a verified account: 'already confirmed' mail"));
    c.check(w.token_states(bo) == vec![2, 1], &l("resend for a verified account: no new token"));

    // the log: no address, no token
    let events = w.log.events();
    let mut text = String::new();
    for e in events.iter() {
        for (k, v) in e.fields() {
            let v = match v {
                cascabel_observe::LogValue::Int(i) => format!("{}", i),
                cascabel_observe::LogValue::Uint(i) => format!("{}", i),
                cascabel_observe::LogValue::Flag(b) => format!("{}", b),
                cascabel_observe::LogValue::Code(s) => String::from(s),
            };
            text.push_str(&format!("{} {}={} ", e.name(), k, v));
        }
    }
    c.check(!text.contains('@') && !text.contains(&t1[..16]) && !text.contains(&t2[..16]), &l("log: no address and no token in any field"));
    c.check(events.iter().any(|e| matches!(e, AccountEvent::Redeemed { outcome: "superseded", .. })) && events.iter().any(|e| matches!(e, AccountEvent::Redeemed { outcome: "mismatch", .. })) && events.iter().any(|e| matches!(e, AccountEvent::Redeemed { outcome: "expired", .. })), &l("log: refused outcomes recorded by code"));
    let _ = Outcome::Spent;
    w.db.shutdown();
}

fn enumeration<B: Backend>(c: &mut Checks, mut w: World<B>, label: &str) {
    let l = |s: &str| format!("{} {}", label, s);
    let who = Requester::ipv4(203, 0, 113, 5);
    let a = w.accounts.clone();
    let first = a.sign_up_request(&mut w.db, &who, b"cy@example.org", b"cy's long password");
    w.drain();
    let tc = token_in(&w.last_mail()).unwrap_or_default();
    let _ = w.verify(&tc);
    let p0 = w.parcels();
    // the same request for a verified address, an unverified one, and a free one
    let existing = a.sign_up_request(&mut w.db, &who, b"cy@example.org", b"some other password");
    let _ = a.sign_up_request(&mut w.db, &who, b"di@example.org", b"di's long password");
    let pending = a.sign_up_request(&mut w.db, &who, b"di@example.org", b"di's long password");
    let fresh = a.sign_up_request(&mut w.db, &who, b"ed@example.org", b"ed's long password");
    c.check(first == existing && existing == pending && pending == fresh && fresh.status == 202, &l("sign-up: one reply for a free, a pending and a taken address"));
    c.check(w.parcels() == p0 + 4, &l("sign-up: one mail posted per request, account or not"));
    let r1 = a.resend_request(&mut w.db, &who, b"nobody@example.org");
    let r2 = a.resend_request(&mut w.db, &who, b"di@example.org");
    let r3 = a.resend_request(&mut w.db, &who, b"cy@example.org");
    c.check(r1 == r2 && r2 == r3 && r1.status == 202 && w.parcels() == p0 + 7, &l("resend: one reply and one mail for unknown, pending and verified"));
    let f1 = a.forgot_request(&mut w.db, &who, b"nobody@example.org");
    let f2 = a.forgot_request(&mut w.db, &who, b"cy@example.org");
    c.check(f1 == f2 && f1.status == 202 && w.parcels() == p0 + 9, &l("forgot: one reply and one mail for unknown and known"));
    // the bad-password answer does not depend on the address either
    let short_new = a.sign_up_request(&mut w.db, &who, b"zed@example.org", b"short");
    let short_taken = a.sign_up_request(&mut w.db, &who, b"cy@example.org", b"short");
    c.check(short_new == short_taken && short_new.status == 400 && w.parcels() == p0 + 9, &l("sign-up: password rules checked before any lookup"));
    w.drain();
    let sent = w.app.sent.lock().unwrap().clone();
    let names: Vec<String> = sent.iter().map(|m| header(&String::from_utf8_lossy(m), "X-Cascabel-Mail:")).collect();
    for want in ["account_exists", "account_none", "account_already_verified", "account_reset"] {
        c.check(names.iter().any(|n| n == want), &l(&format!("mail {} sent", want)));
    }
    c.check(sent.iter().all(|m| !String::from_utf8_lossy(m).contains("example.org.example")), &l("mails: sane"));
    w.db.shutdown();
}

fn reset<B: Backend>(c: &mut Checks, mut w: World<B>, label: &str) {
    let l = |s: &str| format!("{} {}", label, s);
    let _ = w.sign_up("fay@example.org", "fay's first password");
    w.drain();
    let verify_token = token_in(&w.last_mail()).unwrap_or_default();
    let fay = w.user_id("fay@example.org").unwrap_or(0);
    // forgot twice: the second link supersedes the first
    c.check(w.forgot("fay@example.org").is_ok(), &l("forgot: Ack"));
    w.drain();
    let r1 = token_in(&w.last_mail()).unwrap_or_default();
    c.check(w.forgot("fay@example.org").is_ok(), &l("forgot again: Ack"));
    w.drain();
    let r2 = token_in(&w.last_mail()).unwrap_or_default();
    c.check(w.token_states(fay) == vec![0, 3, 0], &l("forgot twice: first reset row superseded, verify row untouched"));
    c.check(is_invalid_token(&w.reset(&r1, "fay's new password")), &l("reset: the superseded link refused"));
    c.check(matches!(w.reset(&r2, "short"), Err(AccountError::Password(_))) && w.token_states(fay) == vec![0, 3, 0], &l("reset: a password that breaks the rules changes nothing"));
    let revoked = Revoked(Mutex::new(Vec::new()));
    let reply = w.accounts.reset_request(&mut w.db, &Requester::ipv4(198, 51, 100, 1), r2.as_bytes(), b"fay's new password", &revoked);
    c.check(reply.status == 200, &l("reset: accepted"));
    c.check(revoked.0.lock().unwrap().clone() == vec![(fay, 1)], &l("reset: the session store was told to revoke the user's sessions (epoch 1)"));
    c.check(!w.session_current(fay, 0) && w.session_current(fay, 1), &l("reset: a session of epoch 0 is no longer current"));
    c.check(w.token_states(fay) == vec![3, 3, 1], &l("reset: the outstanding verify token is superseded, the reset token used"));
    c.check(is_invalid_token(&w.verify(&verify_token)), &l("reset: the outstanding verify link no longer works"));
    c.check(matches!(w.sign_in("fay@example.org", "fay's new password"), Ok((u, 1, true)) if u == fay), &l("sign-in: new password, epoch 1, verified by the reset"));
    c.check(matches!(w.sign_in("fay@example.org", "fay's first password"), Err(AccountError::InvalidCredentials)), &l("sign-in: the old password no longer works"));
    c.check(is_invalid_token(&w.reset(&r2, "fay's third password")), &l("reset: the link is single-use"));
    // expiry of a reset link
    let _ = w.forgot("fay@example.org");
    w.drain();
    let r3 = token_in(&w.last_mail()).unwrap_or_default();
    w.clock.advance(1800);
    c.check(is_invalid_token(&w.reset(&r3, "fay's third password")) && w.token_states(fay).last() == Some(&2), &l("reset: an expired link is refused and marked expired"));
    w.db.shutdown();
}

fn rollback_and_seal<B: Backend>(c: &mut Checks, mut w: World<B>, label: &str) {
    let l = |s: &str| format!("{} {}", label, s);
    // the caller's transaction fails after sign-up: no account, no token, no mail
    let a = w.accounts.clone();
    let r = w.db.transaction(move |tx| {
        a.sign_up(tx, b"gil@example.org", b"gil's long password").map_err(|e| e.into_db())?;
        Err::<(), DbError>(DbError::Rule(String::from("app.refused")))
    });
    c.check(r.is_err() && w.users() == 0 && w.parcels() == 0, &l("rollback: neither the account, its token, nor its mail"));
    c.check(w.sign_up("gil@example.org", "gil's long password").is_ok() && w.users() == 1 && w.parcels() == 1, &l("commit: the account, its token and its mail together"));
    // the stored parcel is sealed: neither the address nor the token is readable
    let bodies = w.outbox_bodies();
    let stored = bodies.first().cloned().unwrap_or_default();
    let stored_text = String::from_utf8_lossy(&stored).to_string();
    c.check(!stored_text.contains("gil@example.org") && !stored_text.contains("?t=") && !stored_text.contains("Subject"), &l("outbox: the parcel is ciphertext"));
    // a transient failure retries, then sends the same bytes
    w.app.fail_next.store(1, Ordering::SeqCst);
    c.check(w.drain() == 1 && w.mails() == 0, &l("worker: a transient failure retries later"));
    w.job_clock.advance(30_000);
    c.check(w.drain() == 1 && w.mails() == 1 && token_in(&w.last_mail()).is_some(), &l("worker: then delivers"));
    // a parcel sealed under another key never sends
    let other = App { key: key(9), sent: Mutex::new(Vec::new()), fail_next: AtomicUsize::new(0) };
    let _ = w.forgot("gil@example.org");
    let ran = w.registry.work_one(&mut w.db, &w.jobs, &other);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(3))) && other.sent.lock().unwrap().is_empty(), &l("worker: a parcel that does not open under the key fails, nothing sent"));
    let _ = AtomicU64::new(0);
    w.db.shutdown();
}

fn throttles<B: Backend>(c: &mut Checks, mut w: World<B>, label: &str) {
    let l = |s: &str| format!("{} {}", label, s);
    let a = w.accounts.clone();
    let ip1 = Requester::ipv4(192, 0, 2, 1);
    let ip2 = Requester::ipv4(192, 0, 2, 2);
    let mut statuses = Vec::new();
    for _ in 0..4 {
        statuses.push(a.forgot_request(&mut w.db, &ip1, b"hal@example.org").status);
    }
    c.check(statuses == vec![202, 202, 202, 429], &l("forgot: the 4th request for one address in 15 min is refused"));
    let other_ip = a.forgot_request(&mut w.db, &ip2, b" HAL@example.org");
    c.check(other_ip.status == 429 && other_ip.retry_after.unwrap_or(0) >= 1 && other_ip.body.starts_with("{\"err\":\"rate_limited\",\"retry_after\":"), &l("forgot: counted per address across IPs (normalized), with Retry-After"));
    c.check(w.parcels() == 3, &l("forgot: a refused request posts nothing"));
    w.clock.advance(901);
    c.check(a.forgot_request(&mut w.db, &ip2, b"hal@example.org").status == 202, &l("forgot: allowed again after the window"));
    // redeem: per IP
    let mut last = 0;
    for _ in 0..31 {
        last = a.verify_request(&mut w.db, &ip1, b"00").status;
    }
    c.check(last == 429, &l("redeem: the 31st token attempt from one IP in 15 min is refused"));
    c.check(a.verify_request(&mut w.db, &ip2, b"00").status == 400, &l("redeem: another IP is not affected"));
    c.check(w.log.events().iter().any(|e| matches!(e, AccountEvent::Throttled { flow: "forgot", by: "address", .. })), &l("log: throttled by address"));
    let _ = (SignInPolicy::VerifiedOnly, TokenState::Used);
    w.db.shutdown();
}
