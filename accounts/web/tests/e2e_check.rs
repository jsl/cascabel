//! `accounts_web_check`: the account flows mounted with one declaration
//! (`Router::secure(access).account_flows()`), driven through the router in memory with an
//! in-memory mail sink. Sign up, verify by the mailed link (its GET page POSTs the token),
//! sign in twice, reset the password: both earlier sessions are refused on their next
//! request; also on a second worker process that never saw the reset (its own session
//! registry), and after a restart (a new process over the same database). The throttles
//! answer 429 with `Retry-After`, and a forged `X-Forwarded-For` does not get around them.
//! Last line: `accounts web check: N checks, M failed`.

use std::net::IpAddr;
use std::sync::{Arc, Mutex, RwLock};

use cascabel::cascabel_authz::Hmac;
use cascabel::view::{href, text};
use cascabel::{Access, Allowed, Cx, Error, Guard, Method, PolicyDecl, Request, Response, Router, SessionConfig, Who};
use cascabel::pure::Href;
use cascabel_accounts_shell::flows::MAIL_KIND;
use cascabel_accounts_shell::{deliver, entities, mail_outbox, Accounts, AccountsDecl, NoLog, SendsAccountMail, SystemClock, SystemRandom};
use cascabel_accounts_web::{HasAccounts, MountAccounts};
use cascabel_crypto::{Key, XKey};
use cascabel_jobs_worker::{entities as job_entities, outbox_entities, Jobs, NoLog as NoJobLog, Registry, SystemClock as JobClock};
use cascabel_mail_queue::{Attempt, Rendered};
use db_query::MigratePolicy;
use db_runtime::{default_config, Db};
use db_schema::Schema;
use db_sqlite::MemBackend;

const SESSION_KEY: &[u8] = b"accounts web check session key, 32+ bytes long";
const MAIL_KEY: [u8; 32] = [7u8; 32];

struct App {
    accounts: Accounts,
    db: Db<MemBackend>,
}

impl HasAccounts for App {
    type Store = MemBackend;
    fn accounts(&self) -> &Accounts {
        &self.accounts
    }
    fn accounts_db(&self) -> &Db<MemBackend> {
        &self.db
    }
    fn accounts_db_mut(&mut self) -> &mut Db<MemBackend> {
        &mut self.db
    }
    fn session_for(&self, user: u64) -> (u64, &'static str) {
        (user, "member")
    }
    fn after_sign_in(&self) -> Href {
        href("/me")
    }
}

/// The mail sink: the worker delivers here.
struct Mail {
    key: XKey,
    inbox: Mutex<Vec<Vec<u8>>>,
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

fn me(cx: &Cx, _s: &App, _a: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text(&format!("user {}", cx.subject().map(|s| s.principal()).unwrap_or(0))))
}

fn home(_cx: &Cx, _s: &App) -> Result<cascabel::Html, Error> {
    Ok(text("home"))
}

fn access() -> Access {
    let policy = PolicyDecl::new().roles(&["member"]).resource("profile", &["view"]).allow("profile", "view", Who::Member);
    match Access::new(policy, SessionConfig::new(Hmac::new(SESSION_KEY), 3600)) {
        Ok(a) => a,
        Err(_) => panic!("access"),
    }
}

/// One server process: its own session registry (`Access`), router and accounts handle,
/// over the shared database (`backend`).
fn process(backend: &MemBackend, registry: &Registry<Mail>) -> (Router<App>, RwLock<App>, Jobs) {
    let plan = AccountsDecl::new("member")
        .sender(b"noreply@example.com")
        .links(b"https://app.example.com")
        .build()
        .unwrap_or_else(|issues| panic!("{}", issues[0].code));
    let mut all = entities("member");
    all.extend(job_entities());
    all.extend(outbox_entities());
    let mut db = Db::open(backend.clone(), Schema::new(all).ok().expect("schema"), Vec::new(), default_config()).ok().expect("db");
    db.migrate(MigratePolicy::Safe).ok().expect("migrate");
    let jobs = registry.open(db.schema(), Arc::new(JobClock), Arc::new(NoJobLog)).ok().expect("jobs");
    let key = XKey::new(Key::from_slice(&MAIL_KEY).ok().expect("key"));
    let accounts = plan
        .open(db.schema(), jobs.clone(), key, Arc::new(SystemClock), Arc::new(SystemRandom), Arc::new(NoLog))
        .unwrap_or_else(|e| panic!("{}", e.code()));
    let router = Router::<App>::secure(access())
        .account_flows()
        .public_page("/", home)
        .get_for("/me", Guard::new("profile", "view"), me)
        .build()
        .unwrap_or_else(|issues| panic!("{:?}", issues));
    (router, RwLock::new(App { accounts, db }), jobs)
}

struct Checks {
    run: u32,
    failed: u32,
}

impl Checks {
    fn ok(&mut self, what: &str, ok: bool) {
        self.run += 1;
        if ok {
            println!("ok   {}", what);
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

fn enc(v: &str) -> String {
    s(&cascabel::pure::percent_encode(v.as_bytes()))
}

fn peer(text: &str) -> IpAddr {
    text.parse().expect("ip")
}

fn post(router: &Router<App>, state: &RwLock<App>, path: &str, body: &str, from: IpAddr, cookie: Option<&str>) -> Response {
    let mut r = Request::new(Method::Post, path)
        .with_peer(from)
        .with_header("Host", "localhost")
        .with_header("Content-Type", "application/x-www-form-urlencoded")
        .with_body(body.as_bytes());
    if let Some(c) = cookie {
        // A session's writes carry its CSRF token, as the page's forms send it.
        r = router.with_csrf(r.with_header("Cookie", c));
    }
    router.handle(r, state)
}

fn get(router: &Router<App>, state: &RwLock<App>, target: &str, cookie: Option<&str>) -> Response {
    let mut r = Request::new(Method::Get, target).with_peer(peer("192.0.2.1")).with_header("Host", "localhost");
    if let Some(c) = cookie {
        r = r.with_header("Cookie", c);
    }
    router.handle(r, state)
}

fn session_of(r: &Response) -> String {
    r.set_cookie().and_then(|v| v.split(';').next().map(|x| x.to_string())).unwrap_or_default()
}

fn work(registry: &Registry<Mail>, state: &RwLock<App>, jobs: &Jobs, mail: &Mail) {
    if let Ok(mut app) = state.write() {
        while let Ok(Some(_)) = registry.work_one(&mut app.db, jobs, mail) {}
    }
}

/// The token of the newest mail whose link goes to `path`.
fn mailed_token(mail: &Mail, path: &str) -> String {
    let inbox = mail.inbox.lock().map(|i| i.clone()).unwrap_or_default();
    for m in inbox.iter().rev() {
        let body = match cascabel_mailer::read(m) {
            Some(parsed) => s(&parsed.text),
            None => continue,
        };
        let marker = format!("{}?t=", path);
        if let Some(at) = body.find(&marker) {
            return body[at + marker.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.').collect();
        }
    }
    String::new()
}

fn main() {
    let mut c = Checks { run: 0, failed: 0 };
    let backend = MemBackend::new();
    let mail = Mail { key: XKey::new(Key::from_slice(&MAIL_KEY).ok().expect("key")), inbox: Mutex::new(Vec::new()) };
    let registry: Registry<Mail> = Registry::new().deliver(&mail_outbox(MAIL_KIND).ok().expect("outbox"), deliver::<Mail>);
    let (router, state, jobs) = process(&backend, &registry);
    let ann = peer("203.0.113.7");
    let email = "ann@example.org";
    let password = "correct horse battery";

    // Sign up; the verification link arrives in the sink.
    let r = post(&router, &state, "/account/sign-up", &format!("email={}&password={}", enc(email), enc(password)), ann, None);
    c.ok("sign-up: 202 JSON", r.status == 202 && s(&r.body).contains("check_mail"));
    work(&registry, &state, &jobs, &mail);
    let token = mailed_token(&mail, "/account/verify");
    c.ok("the verification mail carries a link to /account/verify?t=", token.len() >= 16);

    // The link's GET serves a page whose form POSTs the token; it changes nothing.
    let page = get(&router, &state, &format!("/account/verify?t={}", token), None);
    let html = s(&page.body);
    c.ok("GET /account/verify: a page with a POST form to /account/verify", page.status == 200 && html.contains("<form") && html.contains("method=\"post\"") && html.contains("action=\"/account/verify\""));
    c.ok("the page's form carries the token as a hidden field", html.contains(&format!("name=\"t\" value=\"{}\"", token)));
    let early = post(&router, &state, "/account/sign-in", &format!("email={}&password={}", enc(email), enc(password)), ann, None);
    c.ok("the GET did not verify: sign-in still refused", early.status != 303);
    let poisoned = get(&router, &state, "/account/verify?t=%22%3E%3Cscript%3E", None);
    c.ok("a link token that is not token-shaped is not echoed", !s(&poisoned.body).contains("<script>") && !s(&poisoned.body).contains("&lt;script"));

    let r = post(&router, &state, "/account/verify", &format!("t={}", token), ann, None);
    c.ok("POST /account/verify: 200", r.status == 200);

    // Two sessions.
    let a = post(&router, &state, "/account/sign-in", &format!("email={}&password={}", enc(email), enc(password)), ann, None);
    let b = post(&router, &state, "/account/sign-in", &format!("email={}&password={}", enc(email), enc(password)), peer("198.51.100.20"), None);
    let (sa, sb) = (session_of(&a), session_of(&b));
    c.ok("sign-in: 303 to /me with a session (twice)", a.status == 303 && b.status == 303 && !sa.is_empty() && !sb.is_empty() && sa != sb);
    let user_line = s(&get(&router, &state, "/me", Some(&sa)).body);
    c.ok("session A is served", user_line.starts_with("user ") && user_line != "user 0");
    c.ok("session B is served", s(&get(&router, &state, "/me", Some(&sb)).body) == user_line);

    // A second worker process: its own registry, the same database and session key.
    let (worker, worker_state, worker_jobs) = process(&backend, &registry);
    let cw = post(&worker, &worker_state, "/account/sign-in", &format!("email={}&password={}", enc(email), enc(password)), ann, None);
    let sc = session_of(&cw);
    c.ok("worker 2: session C is served there", s(&get(&worker, &worker_state, "/me", Some(&sc)).body) == user_line);

    // Reset the password through the first process.
    let r = post(&router, &state, "/account/forgot", &format!("email={}", enc(email)), ann, None);
    c.ok("forgot: 202", r.status == 202);
    work(&registry, &state, &jobs, &mail);
    let reset = mailed_token(&mail, "/account/reset");
    let page = get(&router, &state, &format!("/account/reset?t={}", reset), None);
    let html = s(&page.body);
    c.ok("GET /account/reset: a POST form with the token and a password field", html.contains("action=\"/account/reset\"") && html.contains(&format!("value=\"{}\"", reset)) && html.contains("type=\"password\""));
    let new_password = "a brand new password";
    let r = post(&router, &state, "/account/reset", &format!("t={}&password={}", reset, enc(new_password)), ann, None);
    c.ok("POST /account/reset: 200", r.status == 200);

    let ra = get(&router, &state, "/me", Some(&sa));
    let rb = get(&router, &state, "/me", Some(&sb));
    c.ok("after the reset, session A is refused", !s(&ra.body).starts_with("user "));
    c.ok("after the reset, session B is refused", !s(&rb.body).starts_with("user "));
    let rc = get(&worker, &worker_state, "/me", Some(&sc));
    c.ok("worker 2 never saw the reset: its session C is refused too (epoch check)", !s(&rc.body).starts_with("user "));
    let old = post(&router, &state, "/account/sign-in", &format!("email={}&password={}", enc(email), enc(password)), ann, None);
    c.ok("the old password no longer signs in", old.status != 303);
    let fresh = post(&router, &state, "/account/sign-in", &format!("email={}&password={}", enc(email), enc(new_password)), ann, None);
    let sd = session_of(&fresh);
    c.ok("the new password signs in; that session is served", fresh.status == 303 && s(&get(&router, &state, "/me", Some(&sd)).body) == user_line);
    drop(worker);
    drop(worker_state);
    drop(worker_jobs);

    // Restart: a new process over the same database.
    drop(router);
    drop(state);
    drop(jobs);
    let (router, state, _jobs) = process(&backend, &registry);
    c.ok("after a restart, session A is refused", !s(&get(&router, &state, "/me", Some(&sa)).body).starts_with("user "));
    c.ok("after a restart, session B is refused", !s(&get(&router, &state, "/me", Some(&sb)).body).starts_with("user "));
    let after = post(&router, &state, "/account/sign-in", &format!("email={}&password={}", enc(email), enc(new_password)), ann, None);
    c.ok("after a restart, the new password signs in", after.status == 303 && s(&get(&router, &state, "/me", Some(&session_of(&after))).body) == user_line);

    // Sign-out ends the session.
    let se = session_of(&after);
    let forged = router.handle(
        Request::new(Method::Post, "/account/sign-out").with_peer(ann).with_header("Host", "localhost").with_header("Cookie", &se),
        &state,
    );
    c.ok("sign-out without the session's CSRF token: 403, the session stays", forged.status == 403 && s(&get(&router, &state, "/me", Some(&se)).body) == user_line);
    let out = post(&router, &state, "/account/sign-out", "", ann, Some(&se));
    c.ok("sign-out: 303 and the session is refused afterwards", out.status == 303 && !s(&get(&router, &state, "/me", Some(&se)).body).starts_with("user "));

    // Throttles: sign-in failures from one address end in 429 with Retry-After; a forged
    // X-Forwarded-For (no trusted proxy declared) does not change the address.
    let attacker = peer("198.51.100.66");
    let mut limited: Option<Response> = None;
    for i in 0..60 {
        let r = router.handle(
            Request::new(Method::Post, "/account/sign-in")
                .with_peer(attacker)
                .with_header("Host", "localhost")
                .with_header("Content-Type", "application/x-www-form-urlencoded")
                .with_header("X-Forwarded-For", &format!("10.9.{}.{}", i / 250, i % 250))
                .with_body(format!("email=victim{}%40example.org&password=wrong-password-guess", i).as_bytes()),
            &state,
        );
        if r.status == 429 {
            limited = Some(r);
            break;
        }
    }
    match limited {
        Some(r) => {
            c.ok("repeated sign-ins from one address: 429 JSON", s(&r.body).starts_with("{"));
            c.ok("the 429 has Retry-After (seconds)", r.header_named("Retry-After").map(|v| v.parse::<u64>().is_ok()).unwrap_or(false));
        }
        None => {
            c.ok("repeated sign-ins from one address: 429", false);
            c.ok("the 429 has Retry-After", false);
        }
    }

    println!("accounts web check: {} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
