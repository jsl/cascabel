//! The app that `web_check.rs` (in memory, and over a socket) and `web_sqlite.rs` (real
//! SQLite, concurrent submissions) drive: main's account flows on a secure router with the
//! server's second-factor gate, generic over the database backend.
//!
//! - `/account/sign-in` is main's route from `.account_flows()`; the app hands the password
//!   step over (`HasAccounts::hands_over_sign_in`), and its `after_password` asks mfa
//!   (`Mfa::sign_in`): a session through `cascabel_mfa_web::Gate` when no factor is needed,
//!   else a challenge (`challenge TOKEN`, no cookie).
//! - `/mfa/code` completes the challenge (`Mfa::complete_sign_in`) and starts the session
//!   through the gate.
//! - `/app/password-only` is a handler that skips mfa and calls `Cx::start_session_verified`:
//!   the gated router refuses it.

use std::sync::{Arc, Mutex};

use cascabel::cascabel_authz::Hmac;
use cascabel::content::Field;
use cascabel::pure::Href;
use cascabel::view::{href, text};
use cascabel::{Access, Allowed, Cx, Error, Guard, PolicyDecl, Response, Router, SessionConfig, Who};
use cascabel_accounts::{SignInPolicy, Verified};
use cascabel_accounts_shell::flows::MAIL_KIND;
use cascabel_accounts_shell::{deliver, entities as account_entities, mail_outbox, Accounts, AccountsDecl, NoLog, SendsAccountMail, SystemClock, SystemRandom};
use cascabel_accounts_web::{HasAccounts, MountAccounts, EMAIL, PASSWORD};
use cascabel_crypto::{HmacKey, Key, XKey};
use cascabel_jobs_worker::{entities as job_entities, outbox_entities, NoLog as NoJobLog, Registry, SystemClock as JobClock};
use cascabel_mail_queue::{Attempt, Rendered};
use cascabel_mfa::{totp, Algorithm};
use cascabel_mfa_shell::{entities as mfa_entities, Clock, Limit, ManualClock, Mfa, MfaDecl, MfaError, NoLog as NoMfaLog, Proof, Requester, Requirement, SeqRandom, Step};
use cascabel_mfa_web::Gate;
use db_query::{Backend, MigratePolicy};
use db_runtime::{default_config, Db, WriteTx};
use db_schema::{EntityDef, Schema};

pub const SESSION_KEY: &[u8] = b"mfa web check session key, at least 32 bytes";
pub const MAIL_KEY: [u8; 32] = [7u8; 32];
pub const T0: u64 = 1_800_000_000;
pub const TOKEN: Field = Field::new("t", "Token");
pub const CODE: Field = Field::new("code", "Code");
pub const PASSWORD_TEXT: &str = "correct horse battery";

pub struct App<B: Backend> {
    pub accounts: Accounts,
    pub db: Db<B>,
    pub mfa: Mfa,
    pub gate: Gate,
}

impl<B: Backend> HasAccounts for App<B> {
    type Store = B;
    fn accounts(&self) -> &Accounts {
        &self.accounts
    }
    fn accounts_db(&self) -> &Db<B> {
        &self.db
    }
    fn accounts_db_mut(&mut self) -> &mut Db<B> {
        &mut self.db
    }
    fn session_for(&self, user: u64) -> (u64, &'static str) {
        (user, "member")
    }
    fn after_sign_in(&self) -> Href {
        href("/me")
    }
    fn hands_over_sign_in() -> bool {
        true
    }
    /// The password was right: mfa decides. A session starts only through the gate.
    fn after_password(&mut self, cx: &Cx, verified: Verified) -> Result<Response, Error> {
        let mfa = self.mfa.clone();
        match mfa_tx(&mut self.db, &mfa, move |m, tx| m.sign_in(tx, &verified, "member")) {
            Ok(Step::Done(auth)) => {
                let cookie = self.gate.start_session(cx, auth, verified.user(), "member")?;
                Ok(Response::see_other(&href("/me")).with_session(cookie))
            }
            Ok(Step::Challenge(token)) => Ok(Response::plain_text(&format!("challenge {}", token))),
            Ok(Step::Enrol(_)) => Ok(Response::plain_text("enrol")),
            Err(e) => refused(e),
        }
    }
}

/// The mail sink (sign-up enqueues a verification mail; nothing here reads it).
pub struct Mail {
    pub key: XKey,
    pub inbox: Mutex<Vec<Vec<u8>>>,
}

impl SendsAccountMail for Mail {
    fn mail_key(&self) -> &XKey {
        &self.key
    }
    fn send(&self, rendered: &Rendered) -> Attempt {
        if let Ok(mut inbox) = self.inbox.lock() {
            inbox.push(rendered.message().to_vec());
        }
        Attempt::Accepted(250)
    }
}

/// The client address as mfa's limits key it.
pub fn requester(cx: &Cx) -> Requester {
    let (high, low) = cx.client_ip_halves();
    Requester::ipv6(high, low)
}

/// The same address as accounts' limits key it (the two shells each define a `Requester`).
pub fn account_requester(cx: &Cx) -> cascabel_accounts_shell::Requester {
    let (high, low) = cx.client_ip_halves();
    cascabel_accounts_shell::Requester::ipv6(high, low)
}

pub fn field(form: &cascabel::content::Form, f: Field) -> Vec<u8> {
    form.get(f).map(|v| v.as_bytes().to_vec()).unwrap_or_default()
}

pub fn refused(e: MfaError) -> Result<Response, Error> {
    let (status, body) = e.reply();
    Response::json_text(status, &body, None)
}

/// One second-factor flow in its own write transaction (the shell's rule: an error that
/// `rolls_back()` ends the transaction with `Err`).
pub fn mfa_tx<B: Backend, T: Send + 'static>(
    db: &mut Db<B>,
    mfa: &Mfa,
    f: impl Fn(&Mfa, &mut WriteTx<B::Conn>) -> Result<T, MfaError> + Send + 'static,
) -> Result<T, MfaError> {
    let m = mfa.clone();
    match db.transaction(move |tx| match f(&m, tx) {
        Ok(v) => Ok(Ok(v)),
        Err(e) if e.rolls_back() => Err(e.into_db()),
        Err(e) => Ok(Err(e)),
    }) {
        Ok(r) => r,
        Err(e) => Err(MfaError::Store(e)),
    }
}

/// The app's code step: the token names the user; their `Verified` is taken again from the
/// stored account; the code completes the challenge; the gate starts the session.
pub fn mfa_code<B: Backend>(cx: &Cx, s: &mut App<B>) -> Result<Response, Error> {
    let f = cx.form()?;
    let (token, code) = (field(&f, TOKEN), field(&f, CODE));
    let user = match s.mfa.challenge_user(&token) {
        Some(u) => u,
        None => return refused(MfaError::InvalidChallenge),
    };
    let accounts = s.accounts.clone();
    let verified = match s.db.read(move |tx| Ok(accounts.account(tx, user))) {
        Ok(Ok(Some(account))) => match account.sign_in(SignInPolicy::AllowUnverified) {
            Some(v) => v,
            None => return refused(MfaError::InvalidChallenge),
        },
        _ => return refused(MfaError::InvalidChallenge),
    };
    let who = requester(cx);
    let mfa = s.mfa.clone();
    match mfa_tx(&mut s.db, &mfa, move |m, tx| m.complete_sign_in(tx, &who, &token, &verified, Proof::Code(&code))) {
        Ok(auth) => {
            let second = cascabel_mfa_web::has_second_factor(&auth);
            let cookie = s.gate.start_session(cx, auth, user, "member")?;
            let to = if second { href("/me") } else { href("/no-second-factor") };
            Ok(Response::see_other(&to).with_session(cookie))
        }
        Err(e) => refused(e),
    }
}

/// An app handler that skips mfa and mints from the password evidence directly: the gated
/// router refuses it (500, no cookie, no session).
pub fn password_only<B: Backend>(cx: &Cx, s: &App<B>) -> Result<Response, Error> {
    let f = cx.form()?;
    match s.accounts.sign_in_request(&s.db, &account_requester(cx), &field(&f, EMAIL), &field(&f, PASSWORD)) {
        Ok(verified) => {
            let cookie = cx.start_session_verified(&verified, verified.user(), "member")?;
            Ok(Response::see_other(&href("/me")).with_session(cookie))
        }
        Err(r) => Response::json_text(r.status, &r.body, r.retry_after),
    }
}

pub fn me<B: Backend>(cx: &Cx, _s: &App<B>, _a: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text(&format!("user {}", cx.subject().map(|s| s.principal()).unwrap_or(0))))
}

pub fn home<B: Backend>(_cx: &Cx, _s: &App<B>) -> Result<cascabel::Html, Error> {
    Ok(text("home"))
}

pub fn access() -> Access {
    let policy = PolicyDecl::new().roles(&["member"]).resource("profile", &["view"]).allow("profile", "view", Who::Member);
    match Access::new(policy, SessionConfig::new(Hmac::new(SESSION_KEY), 3600)) {
        Ok(a) => a,
        Err(_) => panic!("access"),
    }
}

/// The gated router and the `Gate` holding its key.
pub fn router<B: Backend>() -> (Router<App<B>>, Gate) {
    let (b, key) = Router::<App<B>>::secure(access()).account_flows().second_factor_gate();
    let router = b
        .public_page("/", home::<B>)
        .public_post("/mfa/code", mfa_code::<B>)
        .public_post_read("/app/password-only", password_only::<B>)
        .get_for("/me", Guard::new("profile", "view"), me::<B>)
        .build()
        .unwrap_or_else(|issues| panic!("{:?}", issues));
    (router, Gate::new(key))
}

/// Every entity the app stores: accounts', jobs' and mfa's.
pub fn entities() -> Vec<EntityDef> {
    let mut all = account_entities("member");
    all.extend(job_entities());
    all.extend(outbox_entities());
    all.extend(mfa_entities("member"));
    all
}

/// Opens the database on `backend` (migrated), accounts (unverified addresses may sign in,
/// so no mail round trip) and mfa (`Requirement::Enrolled`, 100 code attempts per user in
/// 15 minutes, a manual clock at `T0`).
pub fn open<B: Backend>(backend: B, clock: Arc<ManualClock>) -> (Db<B>, Accounts, Mfa) {
    let registry: Registry<Mail> = Registry::new().deliver(&mail_outbox(MAIL_KIND).ok().expect("outbox"), deliver::<Mail>);
    let plan = AccountsDecl::new("member")
        .sender(b"noreply@example.com")
        .links(b"https://app.example.com")
        .sign_in(SignInPolicy::AllowUnverified)
        .build()
        .unwrap_or_else(|issues| panic!("{}", issues[0].code));
    let mut db = Db::open(backend, Schema::new(entities()).ok().expect("schema"), Vec::new(), default_config()).ok().expect("db");
    db.migrate(MigratePolicy::Safe).ok().expect("migrate");
    let jobs = registry.open(db.schema(), Arc::new(JobClock), Arc::new(NoJobLog)).ok().expect("jobs");
    let accounts = plan
        .open(db.schema(), jobs.clone(), XKey::new(Key::from_slice(&MAIL_KEY).ok().expect("key")), Arc::new(SystemClock), Arc::new(SystemRandom), Arc::new(NoLog))
        .unwrap_or_else(|e| panic!("{}", e.code()));
    let mfa_plan = MfaDecl::new("member").issuer(b"Example").require(Requirement::Enrolled).limit(Limit::new(100, 200, 900)).build().ok().expect("mfa declaration");
    let mfa = mfa_plan
        .open(
            db.schema(),
            XKey::new(Key::from_slice(&[3; 32]).ok().expect("key")),
            HmacKey::new(&[9; 32]).ok().expect("key"),
            clock,
            Arc::new(SeqRandom::new(1)),
            Arc::new(NoMfaLog),
        )
        .unwrap_or_else(|e| panic!("open: {}", e.code()));
    (db, accounts, mfa)
}

/// The user id of an address.
pub fn user_of<B: Backend>(app: &App<B>, email: &'static [u8]) -> u64 {
    let accounts = app.accounts.clone();
    match app.db.read(move |tx| Ok(accounts.lookup(tx, email))) {
        Ok(Ok(Some(u))) => u,
        _ => panic!("user"),
    }
}

/// Enrols and confirms a factor for `user` directly (as a settings page would after
/// sign-in); returns the secret (what the authenticator app holds) and the number of
/// recovery codes shown.
pub fn enrol<B: Backend>(app: &mut App<B>, clock: &ManualClock, user: u64, email: &'static [u8]) -> (Vec<u8>, usize) {
    let mfa = app.mfa.clone();
    let key = mfa_tx(&mut app.db, &mfa, move |m, tx| m.enrol(tx, &Requester::ipv4(10, 0, 0, 1), user, email, Proof::Nothing).map(|p| p.manual_key().to_vec()))
        .ok()
        .expect("enrol");
    let secret = unbase32(&key);
    let code = totp(Algorithm::Sha1, &secret, 30, clock.now_seconds(), 6);
    let n = mfa_tx(&mut app.db, &mfa, move |m, tx| m.confirm(tx, &Requester::ipv4(10, 0, 0, 1), user, &code).map(|e| e.recovery.codes().len()));
    (secret, n.ok().unwrap_or(0))
}

/// The current code of `secret` at the clock.
pub fn code_now(secret: &[u8], clock: &ManualClock) -> String {
    String::from_utf8_lossy(&totp(Algorithm::Sha1, secret, 30, clock.now_seconds(), 6)).to_string()
}

pub fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

pub fn enc(v: &str) -> String {
    s(&cascabel::pure::percent_encode(v.as_bytes()))
}

pub fn creds(who: &str) -> String {
    format!("email={}&password={}", enc(who), enc(PASSWORD_TEXT))
}

/// RFC 4648 base32 back to bytes: what an authenticator app does with the manual key.
pub fn unbase32(text: &[u8]) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u64, 0);
    for c in text.iter() {
        let v = if *c >= b'A' { *c - b'A' } else { *c - b'2' + 26 } as u64;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

pub struct Checks {
    pub run: u32,
    pub failed: u32,
}

impl Checks {
    pub fn ok(&mut self, what: &str, ok: bool) {
        self.run += 1;
        if ok {
            println!("ok   {}", what);
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}
