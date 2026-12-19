//! `mfa_web_check`: the second-factor gate end to end on main's secure router, beside main's
//! account flows (`.account_flows()`, which declares the session check), with the server's
//! `SecureBuilder::second_factor_gate` and the adapter `cascabel_mfa_web::Gate` (the app is
//! `web_app.rs`). Driven in memory through `Router::handle`, then over a real socket
//! (`127.0.0.1:$MFA_WEB_PORT`, else the low end of `CASCABEL_TEST_PORTS`, else 4818).
//!
//! What it shows, for ann (an active factor, `Requirement::Enrolled`) and bob (no factor):
//! - main's `/account/sign-in` with ann's password answers a challenge: no Set-Cookie and no
//!   session registered (the router's live sessions do not change);
//! - a handler calling `Cx::start_session_verified` for ann is refused: 500, no Set-Cookie,
//!   no session registered (these two were the `BYPASS OPEN` checks before the gate);
//! - a wrong code gets no session; the right code gets one that the router serves; the same
//!   challenge does not work a second time, even with a new code;
//! - bob gets a session from the password (through the gate: `Factor::password_only`).
//!
//! Last line: `mfa web check: N checks, M failed`.

mod web_app;

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::{Arc, RwLock};

use cascabel::{Method, Request, Response, Router};
use cascabel_mfa_shell::ManualClock;
use db_sqlite::MemBackend;
use web_app::{code_now, creds, enc, enrol, open, router, s, user_of, App, Checks, T0};

type MemApp = App<MemBackend>;

fn peer(text: &str) -> IpAddr {
    text.parse().expect("ip")
}

fn post(router: &Router<MemApp>, state: &RwLock<MemApp>, path: &str, body: &str) -> Response {
    let r = Request::new(Method::Post, path)
        .with_peer(peer("203.0.113.7"))
        .with_header("Host", "localhost")
        .with_header("Content-Type", "application/x-www-form-urlencoded")
        .with_body(body.as_bytes());
    router.handle(r, state)
}

fn get(router: &Router<MemApp>, state: &RwLock<MemApp>, target: &str, cookie: &str) -> Response {
    let mut r = Request::new(Method::Get, target).with_peer(peer("192.0.2.1")).with_header("Host", "localhost");
    if !cookie.is_empty() {
        r = r.with_header("Cookie", cookie);
    }
    router.handle(r, state)
}

fn session_of(r: &Response) -> String {
    r.set_cookie().and_then(|v| v.split(';').next().map(|x| x.to_string())).unwrap_or_default()
}

/// Whether `cookie` is a session the router serves as `user N` (N > 0).
fn served(router: &Router<MemApp>, state: &RwLock<MemApp>, cookie: &str) -> bool {
    if cookie.is_empty() {
        return false;
    }
    let body = s(&get(router, state, "/me", cookie).body);
    body.starts_with("user ") && body != "user 0"
}

fn challenge_token(body: &str) -> String {
    body.strip_prefix("challenge ").map(|t| t.to_string()).unwrap_or_default()
}

fn live(router: &Router<MemApp>) -> usize {
    router.access().map(|a| a.live_sessions()).unwrap_or(usize::MAX)
}

/// A fresh app: the gated router, ann and bob signed up through main's route, ann enrolled.
fn setup(c: &mut Checks, clock: &Arc<ManualClock>, tag: &str) -> (Router<MemApp>, RwLock<MemApp>, Vec<u8>) {
    let (db, accounts, mfa) = open(MemBackend::new(), clock.clone());
    let (router, gate) = router::<MemBackend>();
    let state = RwLock::new(App { accounts, db, mfa, gate });
    for who in ["ann@example.org", "bob@example.org"] {
        let r = post(&router, &state, "/account/sign-up", &creds(who));
        c.ok(&format!("{}: sign-up {}: 202", tag, who), r.status == 202);
    }
    let secret = {
        let mut app = state.write().expect("state");
        let ann = user_of(&app, b"ann@example.org");
        let (secret, codes) = enrol(&mut app, clock, ann, b"ann@example.org");
        c.ok(&format!("{}: ann's factor is confirmed (ten recovery codes)", tag), codes == 10);
        secret
    };
    (router, state, secret)
}

fn in_memory(c: &mut Checks) {
    let clock = Arc::new(ManualClock::at(T0));
    let (router, state, secret) = setup(c, &clock, "memory");
    let (ann, bob) = ("ann@example.org", "bob@example.org");

    // The two former bypasses, now closed by the gate.
    let before = live(&router);
    let r = post(&router, &state, "/account/sign-in", &creds(ann));
    let token = challenge_token(&s(&r.body));
    c.ok(
        "GATE CLOSED: main's /account/sign-in with ann's password (an active factor) answers a challenge, no Set-Cookie",
        r.status == 200 && !token.is_empty() && r.set_cookie().is_none(),
    );
    c.ok("GATE CLOSED: ...and registers no session (live sessions unchanged)", live(&router) == before && before == 0);
    let r = post(&router, &state, "/app/password-only", &creds(ann));
    c.ok(
        "GATE CLOSED: a handler calling Cx::start_session_verified for ann is refused (500), no Set-Cookie",
        r.status == 500 && r.set_cookie().is_none(),
    );
    c.ok("GATE CLOSED: ...and registers no session (live sessions unchanged)", live(&router) == 0);

    // The code step.
    let r = post(&router, &state, "/mfa/code", &format!("t={}&code=000000", token));
    c.ok("a wrong code is 401 invalid_code, no Set-Cookie, no session", r.status == 401 && s(&r.body).contains("invalid_code") && r.set_cookie().is_none() && live(&router) == 0);
    clock.advance(30);
    let r = post(&router, &state, "/account/sign-in", &creds(ann));
    let token = challenge_token(&s(&r.body));
    let r = post(&router, &state, "/mfa/code", &format!("t={}&code={}", enc(&token), code_now(&secret, &clock)));
    let with_code = session_of(&r);
    c.ok(
        "the right code completes the challenge: 303 to /me with a session (the adapter saw a second factor), one live session",
        r.status == 303 && r.header_named("Location").as_deref() == Some("/me") && !with_code.is_empty() && live(&router) == 1,
    );
    c.ok("the router serves the session the gate started (session check on)", served(&router, &state, &with_code));
    clock.advance(30);
    let r = post(&router, &state, "/mfa/code", &format!("t={}&code={}", enc(&token), code_now(&secret, &clock)));
    c.ok("the completed challenge does not work twice, even with a new code: no Set-Cookie, no new session", r.status != 303 && r.set_cookie().is_none() && live(&router) == 1);

    // No factor, `Requirement::Enrolled`: the password is enough, still through the gate.
    let r = post(&router, &state, "/account/sign-in", &creds(bob));
    let bob_session = session_of(&r);
    c.ok("bob (no factor) gets a session from main's /account/sign-in, through the gate", r.status == 303 && served(&router, &state, &bob_session) && live(&router) == 2);
    let r = post(&router, &state, "/app/password-only", &creds(bob));
    c.ok("even for bob, Cx::start_session_verified is refused on the gated router", r.status == 500 && r.set_cookie().is_none() && live(&router) == 2);
}

/// A raw HTTP/1.1 exchange: (status, Set-Cookie pair or "", body).
fn http(port: u16, method: &str, path: &str, body: &str, cookie: &str) -> (u16, String, String) {
    let mut stream = match TcpStream::connect(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(_) => return (0, String::new(), String::new()),
    };
    let mut request = format!("{} {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n", method, path);
    if !cookie.is_empty() {
        request.push_str(&format!("Cookie: {}\r\n", cookie));
    }
    if method == "POST" {
        request.push_str(&format!("Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    request.push_str(body);
    if stream.write_all(request.as_bytes()).is_err() {
        return (0, String::new(), String::new());
    }
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let text = s(&raw);
    let (head, rest) = match text.find("\r\n\r\n") {
        Some(i) => (text[..i].to_string(), text[i + 4..].to_string()),
        None => (text.clone(), String::new()),
    };
    let status = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let mut set_cookie = String::new();
    for line in head.split("\r\n") {
        if line.len() > 11 && line[..11].eq_ignore_ascii_case("set-cookie:") {
            set_cookie = line[11..].trim().split(';').next().unwrap_or("").to_string();
        }
    }
    (status, set_cookie, rest)
}

/// The same flow over a real socket: the router and state move into `cascabel::serve` on a
/// thread; the live-session count is read through the router's `Access`, kept beforehand.
fn over_socket(c: &mut Checks, port: u16) {
    let clock = Arc::new(ManualClock::at(T0));
    let (router, state, secret) = setup(c, &clock, "socket");
    let access = match router.access() {
        Some(a) => a.clone(),
        None => panic!("access"),
    };
    let app = match state.into_inner() {
        Ok(a) => a,
        Err(_) => panic!("state"),
    };
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            c.ok(&format!("socket: bind 127.0.0.1:{} ({})", port, e), false);
            return;
        }
    };
    std::thread::spawn(move || {
        let _ = cascabel::serve(listener, router, app);
    });
    let ann = "ann@example.org";
    let (status, cookie, body) = http(port, "POST", "/account/sign-in", &creds(ann), "");
    let token = challenge_token(&body);
    c.ok(&format!("socket {}: main's /account/sign-in for ann answers a challenge, no Set-Cookie", port), status == 200 && !token.is_empty() && cookie.is_empty());
    c.ok("socket: ...and no session is registered", access.live_sessions() == 0);
    let (status, cookie, _) = http(port, "POST", "/app/password-only", &creds(ann), "");
    c.ok("socket: Cx::start_session_verified for ann is 500, no Set-Cookie, no session", status == 500 && cookie.is_empty() && access.live_sessions() == 0);
    clock.advance(30);
    let (status, cookie, _) = http(port, "POST", "/mfa/code", &format!("t={}&code={}", enc(&token), code_now(&secret, &clock)), "");
    c.ok("socket: the right code gives 303 with a session, one live session", status == 303 && !cookie.is_empty() && access.live_sessions() == 1);
    let (_, _, me) = http(port, "GET", "/me", "", &cookie);
    c.ok("socket: the server serves that session", me.starts_with("user ") && me != "user 0");
    clock.advance(30);
    let (status, again, _) = http(port, "POST", "/mfa/code", &format!("t={}&code={}", enc(&token), code_now(&secret, &clock)), "");
    c.ok("socket: the same challenge a second time is refused, no Set-Cookie, no new session", status != 303 && again.is_empty() && access.live_sessions() == 1);
}

fn main() {
    let mut c = Checks { run: 0, failed: 0 };
    in_memory(&mut c);
    // MFA_WEB_PORT, else the low end of CASCABEL_TEST_PORTS (LO-HI, the shared-host range the
    // other live checks take), else 4818.
    let from_range = std::env::var("CASCABEL_TEST_PORTS").ok().and_then(|r| r.split('-').next().and_then(|p| p.trim().parse::<u16>().ok()));
    let port: u16 = std::env::var("MFA_WEB_PORT").ok().and_then(|p| p.parse().ok()).or(from_range).unwrap_or(4818);
    over_socket(&mut c, port);
    println!("mfa web check: {} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
