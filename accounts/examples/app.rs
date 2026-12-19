//! The three account flows end to end, as an app would wire them: sign-up and email
//! verification, sign-in, forgot-password and reset, with the mail worker delivering into an
//! in-memory sink. `run` is generic over the database backend; `flows.rs` runs it on a real
//! SQLite file, `flows_memory.rs` on the in-memory backend.
//!
//! Prints the declaration's review table, then one line per step; exits 1 if a step does
//! not do what it says.

use std::sync::{Arc, Mutex};

use cascabel_accounts_shell::flows::MAIL_KIND;
use cascabel_accounts_shell::{
    deliver, entities, mail_outbox, Accounts, AccountsDecl, Limit, MemoryLog, Requester, SendsAccountMail,
    SessionRevoker, SystemClock, SystemRandom,
};
use cascabel_crypto::{random, Key, XKey};
use cascabel_jobs_worker::{entities as job_entities, outbox_entities, NoLog, Registry, SystemClock as JobClock};
use cascabel_mail_queue::{Attempt, Rendered};
use db_query::{Backend, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::Schema;

// ---- 1. The declaration: what a reviewer reads (`describe_markdown`).
fn declaration() -> AccountsDecl {
    AccountsDecl::new("member")
        .sender(b"noreply@example.com")
        .app_name(b"Example")
        .links(b"https://app.example.com")
        .verify_within(24 * 3600)
        .reset_within(30 * 60)
        .passwords(12, 128)
        .limit("forgot", Limit::new(10, 3, 15 * 60))
}

// ---- 2. The app's state for the mail worker: the sealing key and where mail goes. A real
// app returns `cascabel_mail_queue::attempt(self, rendered)` from `send` (its SMTP mailer).
struct App {
    key: XKey,
    inbox: Mutex<Vec<Vec<u8>>>,
}

impl SendsAccountMail for App {
    fn mail_key(&self) -> &XKey {
        &self.key
    }
    fn send(&self, rendered: &Rendered) -> Attempt {
        self.inbox.lock().unwrap().push(rendered.message().to_vec());
        Attempt::Accepted(250)
    }
}

/// The server's session store would implement this (see USAGE.md, "Mounting").
struct Sessions(Mutex<Vec<u64>>);

impl SessionRevoker for Sessions {
    fn revoke_user(&self, user: u64, _epoch: u64) {
        self.0.lock().unwrap().push(user);
    }
}

fn fail(what: &str) -> ! {
    println!("FAILED: {}", what);
    std::process::exit(1)
}

fn link_in(mail: &[u8]) -> String {
    let text = match cascabel_mailer::read(mail) {
        Some(m) => String::from_utf8_lossy(&m.text).to_string(),
        None => fail("a mail that does not parse"),
    };
    match text.find("?t=") {
        Some(at) => text[at + 3..].chars().take(96).collect(),
        None => fail("a mail without a link"),
    }
}

pub fn run<B: Backend>(backend: B) {
    let plan = match declaration().build() {
        Ok(p) => p,
        Err(issues) => {
            for i in issues {
                println!("{}: {}", i.field, i.code);
            }
            std::process::exit(1)
        }
    };
    print!("{}", plan.describe_markdown());

    // ---- 3. The schema: the app's entities (none here), the accounts', the jobs'.
    let mut all = entities("member");
    all.extend(job_entities());
    all.extend(outbox_entities());
    let mut db = match Db::open(backend, Schema::new(all).ok().unwrap(), Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => fail("open the database"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        fail("migrate");
    }

    // ---- 4. Open: the mail kind registered with the worker, a sealing key (a real app loads
    // it with `random::load_xkey(&KeyDecl::encrypt_at_rest("account mail", "ACCOUNTS_MAIL_KEY"))`).
    let registry: Registry<App> = Registry::new().deliver(&mail_outbox(MAIL_KIND).ok().unwrap(), deliver::<App>);
    let jobs = match registry.open(db.schema(), Arc::new(JobClock), Arc::new(NoLog)) {
        Ok(j) => j,
        Err(_) => fail("open jobs"),
    };
    let mut key_bytes = [0u8; 32];
    if random::fill(&mut key_bytes).is_err() {
        fail("no randomness");
    }
    let key = XKey::new(Key::from_slice(&key_bytes).ok().unwrap());
    let log = Arc::new(MemoryLog::new());
    let accounts: Accounts = match plan.open(db.schema(), jobs.clone(), key, Arc::new(SystemClock), Arc::new(SystemRandom), log.clone()) {
        Ok(a) => a,
        Err(e) => fail(e.code()),
    };
    let app = App { key: XKey::new(Key::from_slice(&key_bytes).ok().unwrap()), inbox: Mutex::new(Vec::new()) };
    let work = |db: &mut Db<B>| while let Ok(Some(_)) = registry.work_one(db, &jobs, &app) {};
    let who = Requester::ipv4(203, 0, 113, 7);

    // ---- 5. The flows, through the handler-shaped adapters.
    let r = accounts.sign_up_request(&mut db, &who, b"ann@example.org", b"correct horse battery");
    println!("sign-up ann@example.org: {} {}", r.status, r.body);
    let again = accounts.sign_up_request(&mut db, &who, b"ann@example.org", b"another password!");
    println!("sign-up again (same address): {} {}", again.status, again.body);
    if r != again {
        fail("the two sign-up replies differ");
    }
    work(&mut db);
    let inbox = app.inbox.lock().unwrap().clone();
    println!("mails delivered: {}", inbox.len());
    let token = link_in(&inbox[inbox.len() - 1]);
    let refused = accounts.sign_in_request(&db, &who, b"ann@example.org", b"correct horse battery");
    println!("sign-in before verifying: {}", refused.err().map(|r| r.body).unwrap_or_default());
    let old = link_in(&inbox[0]);
    println!("verify with the first (superseded) link: {}", accounts.verify_request(&mut db, &who, old.as_bytes()).body);
    println!("verify with the second link: {}", accounts.verify_request(&mut db, &who, token.as_bytes()).body);
    println!("verify with it again: {}", accounts.verify_request(&mut db, &who, token.as_bytes()).body);
    let signed = match accounts.sign_in_request(&db, &who, b"ann@example.org", b"correct horse battery") {
        Ok(v) => v,
        Err(r) => fail(&r.body),
    };
    println!("sign-in: user {} epoch {} (start_session with these)", signed.user(), signed.epoch());

    let f = accounts.forgot_request(&mut db, &who, b"ann@example.org");
    let g = accounts.forgot_request(&mut db, &who, b"nobody@example.org");
    println!("forgot ann / nobody: {} {} / {} {}", f.status, f.body, g.status, g.body);
    if f != g {
        fail("the two forgot replies differ");
    }
    work(&mut db);
    let inbox = app.inbox.lock().unwrap().clone();
    let reset = link_in(&inbox[inbox.len() - 2]);
    let sessions = Sessions(Mutex::new(Vec::new()));
    println!("reset with a short password: {}", accounts.reset_request(&mut db, &who, reset.as_bytes(), b"short", &sessions).body);
    println!("reset: {}", accounts.reset_request(&mut db, &who, reset.as_bytes(), b"a brand new password", &sessions).body);
    println!("sessions revoked for users: {:?}", sessions.0.lock().unwrap().clone());
    let a2 = accounts.clone();
    let (user, epoch) = (signed.user(), signed.epoch());
    let still = db.read(move |tx| Ok(a2.session_current(tx, user, epoch))).ok().and_then(|r| r.ok()).unwrap_or(true);
    println!("the session from before the reset is current: {}", still);
    if still {
        fail("a session survived the reset");
    }
    let old_pw = accounts.sign_in_request(&db, &who, b"ann@example.org", b"correct horse battery");
    let new_pw = accounts.sign_in_request(&db, &who, b"ann@example.org", b"a brand new password");
    println!("sign-in with the old password: {}", old_pw.err().map(|r| r.body).unwrap_or_default());
    match new_pw {
        Ok(v) => println!("sign-in with the new password: user {} epoch {}", v.user(), v.epoch()),
        Err(r) => fail(&r.body),
    }
    let names: Vec<&str> = log.events().iter().map(|e| e.name()).collect();
    println!("log events: {}", names.len());
    db.shutdown();
    println!("accounts example: all three flows end to end");
}

