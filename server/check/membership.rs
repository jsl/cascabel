//! Live loopback server for the membership-aware channel lifecycle check
//! (`server/scripts/membership_live.py`), exercising the exact pattern
//! documented in `server/USAGE.md`:
//! - `public_channel` with a live `state.is_member(...)` `allow` hook
//! - removing write calling `Outbox::end_streams(EndStreams::of(StreamSubject::member(...)))`
//!   without logging out the removed member's cookie session.

use std::io::{BufRead, Write};
use std::net::TcpListener;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use cascabel::cascabel_authz::Hmac;
use cascabel::push::{EndStreams, StreamSubject};
use cascabel::{codec, Access, Allowed, Channel, Cx, Error, Guard, Outbox, PolicyDecl, ProcError, Response, Router, SessionConfig, Who};

struct TeamApp {
    version: i64,
    members: Vec<(u64, u64)>,
}

impl TeamApp {
    fn is_member(&self, account: u64, principal: u64) -> bool {
        self.members.iter().any(|&(a, p)| a == account && p == principal)
    }

    fn remove_member(&mut self, account: u64, principal: u64) {
        self.members.retain(|&(a, p)| !(a == account && p == principal));
    }

    fn add_member(&mut self, account: u64, principal: u64) {
        if !self.is_member(account, principal) {
            self.members.push((account, principal));
        }
    }
}

fn team_events() -> Channel<i64> {
    Channel::new("team_events", codec::int("v", 0, 1_000_000))
}

fn query_u64(cx: &Cx, name: &str) -> Result<u64, Error> {
    let q = cx.query()?;
    match q.get_named(name) {
        Some(text) => text.parse::<u64>().map_err(|_| Error::bad_request("number")),
        None => Err(Error::bad_request("missing parameter")),
    }
}

fn allow_member(cx: &Cx, state: &TeamApp) -> Result<(), ProcError> {
    match cx.subject() {
        Some(subj) if state.is_member(subj.account(), subj.principal()) => Ok(()),
        _ => Err(ProcError::Forbidden),
    }
}

fn login(cx: &Cx, _state: &TeamApp) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    let a = query_u64(cx, "a").unwrap_or(1);
    let cookie = cx.start_session(p, a, "member")?;
    Ok(Response::plain_text("ok").with_session(cookie))
}

fn whoami(_cx: &Cx, _state: &TeamApp, allowed: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text(&format!("p={}", allowed.subject().principal())))
}

fn publish(cx: &Cx, state: &mut TeamApp, out: &mut Outbox) -> Result<Response, Error> {
    let v = query_u64(cx, "v")? as i64;
    state.version = v;
    if out.publish(&team_events(), &v).is_err() {
        return Err(Error::internal("publish"));
    }
    Ok(Response::plain_text(&format!("v={}", v)))
}

fn remove_member(cx: &Cx, state: &mut TeamApp, allowed: &Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    let v = query_u64(cx, "v")? as i64;
    state.remove_member(allowed.tenant().account(), p);
    state.version = v;
    if out.publish(&team_events(), &v).is_err() {
        return Err(Error::internal("publish"));
    }
    let target = EndStreams::of(StreamSubject::member(&allowed.tenant(), p));
    if out.end_streams(target).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text("removed"))
}

fn add_member(cx: &Cx, state: &mut TeamApp, allowed: &Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    let v = query_u64(cx, "v")? as i64;
    state.add_member(allowed.tenant().account(), p);
    state.version = v;
    if out.publish(&team_events(), &v).is_err() {
        return Err(Error::internal("publish"));
    }
    Ok(Response::plain_text("added"))
}

pub fn run() {
    let policy = PolicyDecl::new()
        .roles(&["member"])
        .resource("team", &["view", "manage"])
        .allow("team", "view", Who::Member)
        .allow("team", "manage", Who::Member);
    let key = Hmac::new(b"membership-live-synthetic-key!!!");
    let access = Access::new(policy, SessionConfig::new(key, 600).dangerously_insecure_cookies())
        .expect("membership access");
    let mut push = cascabel::default_push_config();
    push.heartbeat_ms = 300;
    push.ws_idle_ms = 4000;
    push.replay_events = 8;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind membership");
    let port = listener.local_addr().expect("local_addr").port();
    let host = format!("127.0.0.1:{}", port);
    let router = Router::<TeamApp>::secure(access)
        .allowed_hosts(&[host.as_str()])
        .push_config(push)
        .public_post_read("/login", login)
        .get_for("/whoami", Guard::new("team", "view"), whoami)
        .public_post_pub("/pub", publish)
        .post_for("/members/remove", Guard::new("team", "manage"), remove_member)
        .post_for("/members/add", Guard::new("team", "manage"), add_member)
        .dangerously_skip_csrf("/members/remove")
        .dangerously_skip_csrf("/members/add")
        .public_channel(&team_events(), allow_member)
        .build()
        .expect("membership router");

    let ch_key = String::from_utf8_lossy(&team_events().sig().key()).to_string();
    let state = TeamApp { version: 0, members: vec![(1, 1), (1, 2), (1, 3)] };
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let handle = std::thread::spawn(move || {
        let _ = cascabel::reactor::serve_until_report(listener, router, state, &stop_srv);
    });

    println!("{} {}", port, ch_key);
    let _ = std::io::stdout().flush();

    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    stop.store(true, Ordering::Release);
    let _ = handle.join();
}
