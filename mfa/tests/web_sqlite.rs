//! `mfa_web_sqlite DIR`: two simultaneous submissions of the same valid code for one sign-in
//! challenge, on real SQLite (built against the system libsqlite3 by ../check-with-rattle.sh),
//! through the gated router of `web_app.rs`. Exactly one submission may consume the code and
//! get a session.
//!
//! 1. One router, one state: two threads POST `/mfa/code` at once (the router's state lock
//!    orders the two write handlers).
//! 2. Two routers, each with its own state and its own database pool on the same SQLite file
//!    (as two worker processes would be): two threads POST at once, one to each. Nothing in
//!    the process orders them; only SQLite's one writer per file and the challenge row do.
//!
//! In both: exactly one 303 with a Set-Cookie, the other refused without one, and exactly
//! one live session across the routers. Last line: `N checks, M failed`.

mod web_app;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use cascabel::{Method, Request, Response, Router};
use cascabel_mfa_shell::ManualClock;
use db_runtime::{default_config, Db};
use db_schema::Schema;
use db_sqlite::SqliteBackend;
use web_app::{code_now, creds, enc, enrol, open, router, s, user_of, App, Checks, T0};

type SqlApp = App<SqliteBackend>;

fn post(router: &Router<SqlApp>, state: &RwLock<SqlApp>, path: &str, body: &str) -> Response {
    let peer: std::net::IpAddr = "203.0.113.7".parse().expect("ip");
    let r = Request::new(Method::Post, path)
        .with_peer(peer)
        .with_header("Host", "localhost")
        .with_header("Content-Type", "application/x-www-form-urlencoded")
        .with_body(body.as_bytes());
    router.handle(r, state)
}

fn live(router: &Router<SqlApp>) -> usize {
    router.access().map(|a| a.live_sessions()).unwrap_or(usize::MAX)
}

fn fresh(path: &str) -> SqliteBackend {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", path, suffix));
    }
    SqliteBackend::file(path)
}

/// The challenge token of ann's password step (`/account/sign-in`).
fn challenge(router: &Router<SqlApp>, state: &RwLock<SqlApp>) -> String {
    let r = post(router, state, "/account/sign-in", &creds("ann@example.org"));
    s(&r.body).strip_prefix("challenge ").map(|t| t.to_string()).unwrap_or_default()
}

/// (status, has a session cookie) of each of two simultaneous posts of `body` to
/// `/mfa/code`, the first through `(r1, s1)`, the second through `(r2, s2)`.
fn race(r1: Arc<Router<SqlApp>>, s1: Arc<RwLock<SqlApp>>, r2: Arc<Router<SqlApp>>, s2: Arc<RwLock<SqlApp>>, body: String) -> Vec<(u16, bool)> {
    let ready = Arc::new(AtomicU64::new(0));
    let mut threads = Vec::new();
    for (router, state) in [(r1, s1), (r2, s2)] {
        let (ready, body) = (ready.clone(), body.clone());
        threads.push(std::thread::spawn(move || {
            ready.fetch_add(1, Ordering::AcqRel);
            while ready.load(Ordering::Acquire) < 2 {
                std::thread::yield_now();
            }
            let r = post(&router, &state, "/mfa/code", &body);
            (r.status, r.set_cookie().map(|c| !c.is_empty()).unwrap_or(false))
        }));
    }
    threads.into_iter().map(|t| t.join().unwrap()).collect()
}

fn exactly_one(results: &[(u16, bool)]) -> bool {
    let won = results.iter().filter(|(status, cookie)| *status == 303 && *cookie).count();
    let lost = results.iter().filter(|(status, cookie)| *status == 401 && !*cookie).count();
    results.len() == 2 && won == 1 && lost == 1
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| String::from("."));
    let path = format!("{}/web_race.sqlite3", dir);
    let mut c = Checks { run: 0, failed: 0 };
    c.ok("sqlite: a server error is not an expected refusal", !exactly_one(&[(303, true), (500, false)]));
    c.ok("sqlite: a missing response is not an expected refusal", !exactly_one(&[(303, true), (0, false)]));
    let clock = Arc::new(ManualClock::at(T0));
    let (db, accounts, mfa) = open(fresh(&path), clock.clone());
    let (r1, gate) = router::<SqliteBackend>();
    let s1 = RwLock::new(App { accounts: accounts.clone(), db, mfa: mfa.clone(), gate });
    for who in ["ann@example.org", "bob@example.org"] {
        let r = post(&r1, &s1, "/account/sign-up", &creds(who));
        c.ok(&format!("sqlite: sign-up {}: 202", who), r.status == 202);
    }
    let secret = {
        let mut app = s1.write().expect("state");
        let ann = user_of(&app, b"ann@example.org");
        let (secret, codes) = enrol(&mut app, &clock, ann, b"ann@example.org");
        c.ok("sqlite: ann's factor is confirmed (ten recovery codes)", codes == 10);
        secret
    };

    // A second worker: its own router (own key, own live sessions, the same session key)
    // and its own pool on the same file.
    let db2: Db<SqliteBackend> = Db::open(SqliteBackend::file(&path), Schema::new(web_app::entities()).ok().expect("schema"), Vec::new(), default_config()).ok().expect("second pool");
    let (r2, gate2) = router::<SqliteBackend>();
    let s2 = RwLock::new(App { accounts, db: db2, mfa, gate: gate2 });

    let (r1, s1, r2, s2) = (Arc::new(r1), Arc::new(s1), Arc::new(r2), Arc::new(s2));

    // 1. One router, one state.
    clock.advance(30);
    let token = challenge(&r1, &s1);
    c.ok("sqlite: ann's password gives a challenge (no session)", !token.is_empty() && live(&r1) == 0);
    let body = format!("t={}&code={}", enc(&token), code_now(&secret, &clock));
    let results = race(r1.clone(), s1.clone(), r1.clone(), s1.clone(), body);
    c.ok(&format!("sqlite, one router: of two simultaneous submissions of the same code exactly one gets a session {:?}", results), exactly_one(&results));
    c.ok("sqlite, one router: exactly one live session", live(&r1) == 1);

    // 2. Two routers, two pools on one file.
    clock.advance(30);
    let token = challenge(&r1, &s1);
    c.ok("sqlite: a new challenge", !token.is_empty());
    let body = format!("t={}&code={}", enc(&token), code_now(&secret, &clock));
    let results = race(r1.clone(), s1.clone(), r2.clone(), s2.clone(), body);
    c.ok(&format!("sqlite, two pools on one file: exactly one of the two simultaneous submissions gets a session {:?}", results), exactly_one(&results));
    c.ok("sqlite, two pools on one file: exactly one new live session across both routers", live(&r1) + live(&r2) == 2);

    // Repeated: eight more rounds on two pools, each a new challenge and a new code.
    let mut rounds_ok = 0;
    for _ in 0..8 {
        clock.advance(30);
        let token = challenge(&r1, &s1);
        let body = format!("t={}&code={}", enc(&token), code_now(&secret, &clock));
        let before = live(&r1) + live(&r2);
        let results = race(r1.clone(), s1.clone(), r2.clone(), s2.clone(), body);
        if !token.is_empty() && exactly_one(&results) && live(&r1) + live(&r2) == before + 1 {
            rounds_ok += 1;
        }
    }
    c.ok(&format!("sqlite, two pools on one file: eight more rounds, each exactly one session ({} of 8)", rounds_ok), rounds_ok == 8);

    // The spent challenge stays spent on both workers, with the next code too.
    clock.advance(30);
    let body = format!("t={}&code={}", enc(&token), code_now(&secret, &clock));
    let a = post(&r1, &s1, "/mfa/code", &body);
    let b = post(&r2, &s2, "/mfa/code", &body);
    c.ok("sqlite: the consumed challenge is refused afterwards on both workers, no Set-Cookie", a.status == 401 && b.status == 401 && a.set_cookie().is_none() && b.set_cookie().is_none() && live(&r1) + live(&r2) == 10);

    println!("mfa web sqlite (sqlite {}): {} checks, {} failed", db_sqlite::sqlite_version(), c.run, c.failed);
    println!("{} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
