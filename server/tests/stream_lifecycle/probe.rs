//! Stream lifecycle conformance probe (server/tests/stream_lifecycle/README.md).
//!
//! Synthetic data only. Two modes:
//!
//!   stream_lifecycle_probe --hub-check
//!       In-process checks on `Hub` / `Subscription` (no sockets). Prints one
//!       `RESULT <case> holds|absent <detail>` line per case; `run.sh` grades them
//!       against cases.json.
//!
//!   stream_lifecycle_probe --serve PORT
//!       The real `cascabel::serve` reactor on 127.0.0.1:PORT with a secure router.
//!       PORT must be in 39210..=39219. The control routes below are test-only: they take
//!       no cookie (so no CSRF token applies) and identity is a synthetic principal number.
//!
//! Control routes (all synthetic):
//!   POST /login?p=N[&a=A]  start a session for principal N in account A (default 1), role member
//!   POST /act          bump the version and publish {"v":N} on both channels
//!   POST /kick?p=N     (session cookie; guarded, CSRF skipped for the harness) remove N's
//!                      seat (membership), publish, and end N's open streams in the caller's
//!                      account: Outbox::end_streams(EndStreams::of(StreamSubject::member(..)))
//!   POST /kick_seat?p=N  as /kick, but `.on(&seat)`: ends only N's `seat` streams
//!   POST /seat?p=N     give N a seat, publish
//!   POST /revoke?p=N   (session cookie; guarded) Cx::revoke_sessions_of(N, u64::MAX) and
//!                      end N's open streams in the caller's account (no publish)
//!   POST /unsub?id=N   Hub::unsubscribe(N)   -- HARNESS ONLY: the id is inferred by the
//!                      client (hub ids start at 1 and the client opens every stream); no
//!                      framework API returns a stream's id, which is itself a finding
//!   GET  /stats        "epoch head subscribers"
//!   GET  /chans        "tbl.HASH seat.HASH"
//!   GET  /snapshot     guarded read (session + table/view) that also checks the seat
//!
//! Channels: `tbl` registered with `channel_for(Guard(table, view), Audience::All)`
//! (collection-level rule only) and `seat` with `public_channel(allow_seated)` (object-level
//! membership check in `allow`). Both carry version-only events.

use std::sync::Arc;

use cascabel::{
    codec, Access, Allowed, Audience, Channel, Cx, Delivery, Error, Guard, Hub, Outbox, PolicyDecl, ProcError,
    PushConfig, Response, Router, SessionConfig, Who,
};
use cascabel::push::{EndStreams, StreamSubject};
use cascabel::cascabel_authz::Hmac;

const PORT_MIN: u64 = 39210;
const PORT_MAX: u64 = 39299;

// ---------------------------------------------------------------- shared

fn tbl_channel() -> Channel<i64> {
    Channel::new("tbl", codec::int("v", 0, 1000000))
}

fn seat_channel() -> Channel<i64> {
    Channel::new("seat", codec::int("v", 0, 1000000))
}

fn result(case: &str, holds: bool, detail: &str) {
    println!("RESULT {} {} {}", case, if holds { "holds" } else { "absent" }, detail);
}

// ---------------------------------------------------------------- hub check (no sockets)

fn hub_config() -> PushConfig {
    let mut c = cascabel::default_push_config();
    c.replay_events = 4;
    c.queue_events = 16;
    c.heartbeat_ms = 50;
    c
}

fn event(v: i64) -> (usize, Vec<u8>, Vec<u8>) {
    (0, format!("{{\"v\":{}}}", v).into_bytes(), b"00".to_vec())
}

/// What one `next` returned, as text: `frame:<seq>`, `resync:<seq>` or `idle:<seq>`.
fn describe(d: &Delivery) -> String {
    match d {
        Delivery::Frame(bytes) => {
            let text = String::from_utf8_lossy(bytes.as_slice()).to_string();
            let mut seq = String::from("?");
            if let Some(line) = text.lines().next() {
                if let Some(id) = line.strip_prefix("id: ") {
                    if let Some(dot) = id.find('.') {
                        seq = id[dot + 1..].to_string();
                    }
                }
            }
            format!("frame:{}", seq)
        }
        Delivery::Resync(c) => format!("resync:{}", c.seq),
        Delivery::Idle(c) => format!("idle:{}", c.seq),
    }
}

/// Drains everything queued right now (Idle ends the drain).
fn drain(sub: &cascabel::Subscription) -> Vec<String> {
    let mut out = Vec::new();
    let mut n = 0;
    while n < 64 {
        let d = sub.next(5);
        let text = describe(&d);
        let idle = text.starts_with("idle:");
        out.push(text);
        if idle {
            break;
        }
        n += 1;
    }
    out
}

fn hub_check() {
    let epoch: u64 = 1700000000000;
    let sigs = vec![tbl_channel().sig().clone()];
    let hub = Hub::new(sigs, hub_config(), epoch);

    // H-U1: unsubscribe by id stops delivery and leaves the hub.
    let a = match hub.subscribe(&[0], Some(cascabel::Cursor { epoch, seq: 0 })) {
        Some(s) => s,
        None => {
            result("H-U1", false, "subscribe refused");
            return;
        }
    };
    let b = match hub.subscribe(&[0], Some(cascabel::Cursor { epoch, seq: 0 })) {
        Some(s) => s,
        None => {
            result("H-U1", false, "subscribe refused");
            return;
        }
    };
    hub.publish_all(vec![event(1)]);
    let before = hub.stats().subscribers;
    let a_first = drain(&a);
    hub.unsubscribe(a.id());
    let after = hub.stats().subscribers;
    hub.publish_all(vec![event(2), event(3)]);
    let a_after = drain(&a);
    let b_all = drain(&b);
    let a_got_frames_after = a_after.iter().any(|d| d.starts_with("frame:"));
    result(
        "H-U1",
        before == 2 && after == 1 && !a_got_frames_after && a_first.iter().any(|d| d == "frame:1"),
        &format!("subscribers {}->{}; a before {:?}; a after unsubscribe {:?}; b {:?}", before, after, a_first, a_after, b_all),
    );

    // H-U2: an unsubscribed Subscription reports that it ended. Its last delivery (drained
    // above) was the final Idle at its safe cursor; after that it is finished, so a
    // transport closes it instead of heartbeating at a frozen cursor.
    let last = a_after.last().cloned().unwrap_or_default();
    result(
        "H-U2",
        a.is_ended() && a.is_finished() && last == "idle:1" && hub.ended_streams() == 1,
        &format!(
            "after unsubscribe: deliveries {:?} (last must be idle:1, the safe cursor), is_ended={}, is_finished={}, ended_streams={}",
            a_after, a.is_ended(), a.is_finished(), hub.ended_streams()
        ),
    );

    // H-U3: resuming from the frozen heartbeat cursor replays exactly the missed events
    // (they are still in the ring).
    let resumed = match hub.subscribe(&[0], Some(cascabel::Cursor { epoch, seq: 1 })) {
        Some(s) => drain(&s),
        None => vec!["refused".to_string()],
    };
    result(
        "H-U3",
        resumed == vec!["frame:2".to_string(), "frame:3".to_string(), "idle:3".to_string()],
        &format!("resume from {}.1 got {:?}", epoch, resumed),
    );

    // H-U4: dropping a Subscription unsubscribes it.
    let n0 = hub.stats().subscribers;
    let c = hub.subscribe(&[0], None);
    let n1 = hub.stats().subscribers;
    drop(c);
    let n2 = hub.stats().subscribers;
    result("H-U4", n1 == n0 + 1 && n2 == n0, &format!("subscribers {} -> {} -> {} (drop)", n0, n1, n2));

    // H-C1: ending a stream frees its max_subscribers slot at once.
    let mut small = hub_config();
    small.max_subscribers = 2;
    let tiny = Hub::new(vec![tbl_channel().sig().clone()], small, epoch);
    let s1 = tiny.subscribe(&[0], None);
    let s2 = tiny.subscribe(&[0], None);
    let full = tiny.subscribe(&[0], None).is_none();
    let id1 = match &s1 {
        Some(s) => s.id(),
        None => 0,
    };
    tiny.unsubscribe(id1);
    let s3 = tiny.subscribe(&[0], None);
    result(
        "H-C1",
        s1.is_some() && s2.is_some() && full && s3.is_some() && tiny.stats().subscribers == 2,
        &format!("cap 2: third refused={}, after unsubscribe a new one admitted={}, subscribers={}", full, s3.is_some(), tiny.stats().subscribers),
    );

    // H-R*: stale resume. Head is 3; ring holds the last 4 events.
    hub.publish_all(vec![event(4), event(5), event(6), event(7)]);
    let head = hub.stats().head;
    let cases: [(&str, Option<cascabel::Cursor>); 4] = [
        ("H-R1", Some(cascabel::Cursor { epoch: epoch - 1, seq: 2 })),
        ("H-R2", Some(cascabel::Cursor { epoch, seq: head + 5 })),
        ("H-R3", Some(cascabel::Cursor { epoch, seq: 1 })),
        ("H-R4", None),
    ];
    let names = ["another epoch", "ahead of the head", "older than the ring", "no cursor"];
    let mut k = 0;
    while k < cases.len() {
        let (id, since) = cases[k];
        let got = match hub.subscribe(&[0], since) {
            Some(s) => drain(&s),
            None => vec!["refused".to_string()],
        };
        let want = vec![format!("resync:{}", head), format!("idle:{}", head)];
        result(id, got == want, &format!("{}: got {:?}, want {:?}", names[k], got, want));
        k += 1;
    }
    // H-R5: a cursor at the oldest retained edge replays exactly (no resync, no gap).
    let edge = head - 4;
    let got = match hub.subscribe(&[0], Some(cascabel::Cursor { epoch, seq: edge })) {
        Some(s) => drain(&s),
        None => vec!["refused".to_string()],
    };
    let mut want = Vec::new();
    let mut s = edge + 1;
    while s <= head {
        want.push(format!("frame:{}", s));
        s += 1;
    }
    want.push(format!("idle:{}", head));
    result("H-R5", got == want, &format!("cursor {}.{}: got {:?}", epoch, edge, got));
    println!("hub-check: done");
}

// ---------------------------------------------------------------- live server

struct App {
    version: i64,
    seated: Vec<u64>,
    hub: Option<Arc<Hub>>,
    /// `NAME.HASH` of every channel, space-separated (for the client's `ch=`).
    chans: String,
}

fn policy() -> PolicyDecl {
    PolicyDecl::new().roles(&["member"]).resource("table", &["view"]).allow("table", "view", Who::Member)
}

fn query_u64(cx: &Cx, name: &str) -> Result<u64, Error> {
    let form = cx.query()?;
    match form.get_named(name) {
        Some(text) => match text.parse::<u64>() {
            Ok(n) => Ok(n),
            Err(_) => Err(Error::bad_request("number")),
        },
        None => Err(Error::bad_request("missing parameter")),
    }
}

fn publish_version(app: &mut App, out: &mut Outbox) -> Result<(), Error> {
    app.version += 1;
    let v = app.version;
    if out.publish(&tbl_channel(), &v).is_err() || out.publish(&seat_channel(), &v).is_err() {
        return Err(Error::internal("publish"));
    }
    Ok(())
}

fn login(cx: &Cx, _app: &App) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    let account = match query_u64(cx, "a") {
        Ok(a) => a,
        Err(_) => 1,
    };
    let cookie = cx.start_session(p, account, "member")?;
    Ok(Response::plain_text("ok").with_session(cookie))
}

fn act(_cx: &Cx, app: &mut App, out: &mut Outbox) -> Result<Response, Error> {
    publish_version(app, out)?;
    Ok(Response::plain_text(&format!("v={}", app.version)))
}

/// The app approves the membership change (it removes the seat), then ends the removed
/// member's open streams in the same write. The account comes from the caller's policy
/// decision (`Allowed::tenant`); `p` is the app's own principal number in that account.
fn kick(cx: &Cx, app: &mut App, allowed: &Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    app.seated.retain(|q| *q != p);
    publish_version(app, out)?;
    if out.end_streams(EndStreams::of(StreamSubject::member(&allowed.tenant(), p))).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text(&format!("v={}", app.version)))
}

/// As `kick`, but ends only the member's `seat` streams (`EndStreams::on`).
fn kick_seat(cx: &Cx, app: &mut App, allowed: &Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    app.seated.retain(|q| *q != p);
    publish_version(app, out)?;
    let target = EndStreams::of(StreamSubject::member(&allowed.tenant(), p)).on(&seat_channel());
    if out.end_streams(target).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text(&format!("v={}", app.version)))
}

fn seat(cx: &Cx, app: &mut App, out: &mut Outbox) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    if !app.seated.contains(&p) {
        app.seated.push(p);
    }
    publish_version(app, out)?;
    Ok(Response::plain_text(&format!("v={}", app.version)))
}

/// Revokes `p`'s sessions and ends `p`'s open streams in the caller's account, in one write.
fn revoke(cx: &Cx, _app: &mut App, allowed: &Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = query_u64(cx, "p")?;
    let n = cx.revoke_sessions_of(p, u64::MAX);
    if out.end_streams(EndStreams::of(StreamSubject::member(&allowed.tenant(), p))).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text(&format!("revoked={}", n)))
}

fn unsub(cx: &Cx, app: &App) -> Result<Response, Error> {
    let id = query_u64(cx, "id")?;
    match &app.hub {
        Some(hub) => {
            hub.unsubscribe(id);
            Ok(Response::plain_text(&format!("unsubscribed={}", id)))
        }
        None => Err(Error::internal("no hub")),
    }
}

fn stats(_cx: &Cx, app: &App) -> Result<Response, Error> {
    match &app.hub {
        Some(hub) => {
            let s = hub.stats();
            Ok(Response::plain_text(&format!("{} {} {}", hub.epoch(), s.head, s.subscribers)))
        }
        None => Err(Error::internal("no hub")),
    }
}

fn chans(_cx: &Cx, app: &App) -> Result<Response, Error> {
    Ok(Response::plain_text(&app.chans))
}

fn snapshot(cx: &Cx, app: &App, _allowed: &cascabel::Allowed) -> Result<Response, Error> {
    let who = match cx.subject() {
        Some(s) => s.principal(),
        None => return Err(Error::new(401, "unauthenticated")),
    };
    if !app.seated.contains(&who) {
        return Err(Error::forbidden());
    }
    Ok(Response::plain_text(&format!("v={} cursor={}", app.version, cx.event_cursor())))
}

fn allow_seated(cx: &Cx, app: &App) -> Result<(), ProcError> {
    match cx.subject() {
        Some(s) if app.seated.contains(&s.principal()) => Ok(()),
        _ => Err(ProcError::Forbidden),
    }
}

fn serve(port: u64) {
    if port < PORT_MIN || port > PORT_MAX {
        eprintln!("stream_lifecycle_probe: port {} outside {}..={}", port, PORT_MIN, PORT_MAX);
        std::process::exit(2);
    }
    // Synthetic key: 32 fixed bytes, loopback test server only.
    let key = Hmac::new(b"stream-lifecycle-synthetic-key!!");
    let sessions = SessionConfig::new(key, 600).dangerously_insecure_cookies();
    let access = match Access::new(policy(), sessions) {
        Ok(a) => a,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("stream_lifecycle_probe: {}", i);
            }
            std::process::exit(1);
        }
    };
    let mut push = cascabel::default_push_config();
    push.replay_events = 8;
    push.heartbeat_ms = 400;
    push.ws_idle_ms = 4000;
    let host = format!("127.0.0.1:{}", port);
    let built = Router::secure(access)
        .allowed_hosts(&[host.as_str()])
        .push_config(push)
        .public_post_read("/login", login)
        .public_post_pub("/act", act)
        .post_for("/kick", Guard::new("table", "view"), kick)
        .post_for("/kick_seat", Guard::new("table", "view"), kick_seat)
        .public_post_pub("/seat", seat)
        .post_for("/revoke", Guard::new("table", "view"), revoke)
        // HARNESS ONLY: the scripted client sends the session cookie without a CSRF token.
        .dangerously_skip_csrf("/kick")
        .dangerously_skip_csrf("/kick_seat")
        .dangerously_skip_csrf("/revoke")
        .public_post_read("/unsub", unsub)
        .public_get("/stats", stats)
        .public_get("/chans", chans)
        .get_for("/snapshot", Guard::new("table", "view"), snapshot)
        .channel_for(&tbl_channel(), Guard::new("table", "view"), Audience::All)
        .public_channel(&seat_channel(), allow_seated)
        .build();
    let router = match built {
        Ok(r) => r,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("stream_lifecycle_probe: {}", i);
            }
            std::process::exit(1);
        }
    };
    let mut names = Vec::new();
    for sig in router.channels().iter() {
        names.push(format!(
            "{}.{}",
            String::from_utf8_lossy(sig.name().as_bytes()),
            String::from_utf8_lossy(sig.hash())
        ));
    }
    let state = App { version: 0, seated: Vec::new(), hub: Some(router.hub().clone()), chans: names.join(" ") };
    let listener = match std::net::TcpListener::bind(host.as_str()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("stream_lifecycle_probe: cannot listen on {}: {}", host, e);
            std::process::exit(1);
        }
    };
    println!("stream_lifecycle_probe: listening on http://{}/ epoch {}", host, router.hub().epoch());
    if let Err(e) = cascabel::serve(listener, router, state) {
        eprintln!("stream_lifecycle_probe: serve: {}", e);
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "--hub-check" {
        hub_check();
        return;
    }
    if args.len() >= 3 && args[1] == "--serve" {
        match args[2].parse::<u64>() {
            Ok(port) => serve(port),
            Err(_) => {
                eprintln!("stream_lifecycle_probe: bad port");
                std::process::exit(2);
            }
        }
        return;
    }
    eprintln!("usage: stream_lifecycle_probe --hub-check | --serve PORT (39210..=39219)");
    std::process::exit(2);
}
