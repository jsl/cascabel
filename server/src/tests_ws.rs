//! Socket-free checks of the WebSocket handshake (`Router::handle` on upgrade requests)
//! and of the text `ws::run` sends. The frame-level behaviour on a real socket is checked
//! by server/scripts/ws_protocol.js and ws_raw.js (live-with-rattle.sh).

use std::sync::RwLock;

use crate::http::{Method, Request, Response};
use crate::push::{default_push_config, Cursor, Delivery};
use crate::tests_calls::{demo_router_with, Laps};
use crate::ws::{self, Upgrade};

const LAPS_KEY: &str = "laps.975604f5868c7ef3";
const SECRET_CH: &str = "secret";
/// RFC 6455 §1.3.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

struct Checks {
    failures: Vec<String>,
    run: u32,
}

impl Checks {
    fn ok(&mut self, name: &str, ok: bool) {
        self.run += 1;
        if !ok {
            self.failures.push(name.to_string());
        }
    }
}

fn upgrade_req(query: &str, version: &str, key: &str) -> Request {
    Request::new(Method::Get, &format!("/_cascabel/events?{}", query))
        .with_header("Host", "localhost")
        .with_header("Upgrade", "websocket")
        .with_header("Connection", "keep-alive, Upgrade")
        .with_header("Sec-WebSocket-Version", version)
        .with_header("Sec-WebSocket-Key", key)
}

fn upgrade_of(r: &Response) -> Option<Upgrade> {
    match &r.stream {
        Some(events) => events.websocket.clone(),
        None => None,
    }
}

fn preamble(r: &Response) -> String {
    match &r.stream {
        Some(events) => String::from_utf8_lossy(&events.preamble).to_string(),
        None => "(no stream)".to_string(),
    }
}

fn subscribed(r: &Response) -> bool {
    match &r.stream {
        Some(events) => events.subscription.is_some(),
        None => false,
    }
}

/// Failures, then one last entry `#count N`.
pub fn self_check() -> Vec<String> {
    let mut c = Checks { failures: Vec::new(), run: 0 };
    let mut config = default_push_config();
    config.max_subscribers = 2;
    let router = demo_router_with(config);
    let state = RwLock::new(Laps { laps: Vec::new() });
    let accept = Upgrade::Accept(ACCEPT.as_bytes().to_vec());

    // A good upgrade: 101, the RFC's accept value, a subscription, no preamble.
    let r = router.handle(upgrade_req(&format!("ch={}", LAPS_KEY), "13", KEY), &state);
    c.ok("upgrade 101", r.status == 101);
    c.ok("upgrade accept value", upgrade_of(&r) == Some(accept.clone()));
    c.ok("upgrade subscribes", subscribed(&r) && preamble(&r) == "");
    c.ok("101 head", ws::switching_head(ACCEPT.as_bytes())
        == format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", ACCEPT).into_bytes());
    // The same subscription semantics as SSE: no cursor → resync first.
    let first = match &r.stream {
        Some(events) => match &events.subscription {
            Some(sub) => match sub.try_next() {
                Some(d) => String::from_utf8_lossy(&ws::delivery_text(&d)).to_string(),
                None => String::new(),
            },
            None => String::new(),
        },
        None => String::new(),
    };
    c.ok("first message is a resync", first == format!("id: {}.0\nevent: resync\ndata: 1", router.hub().epoch()));
    drop(r);

    // The cursor from `since` (browsers cannot set Last-Event-ID on a WebSocket).
    let since = Cursor { epoch: router.hub().epoch(), seq: 0 }.text();
    let r = router.handle(upgrade_req(&format!("ch={}&since={}", LAPS_KEY, since), "13", KEY), &state);
    let queued = match &r.stream {
        Some(events) => match &events.subscription {
            Some(sub) => sub.queued(),
            None => 99,
        },
        None => 99,
    };
    c.ok("since at the head: nothing queued", r.status == 101 && queued == 0);
    drop(r);

    // Version, key, method, origin.
    let r = router.handle(upgrade_req(&format!("ch={}", LAPS_KEY), "8", KEY), &state);
    c.ok("version 8: 426", r.status == 426 && upgrade_of(&r) == Some(Upgrade::VersionRefused) && !subscribed(&r));
    let r = router.handle(upgrade_req(&format!("ch={}", LAPS_KEY), "13", "short=="), &state);
    c.ok("bad key: 400", r.status == 400 && r.stream.is_none());
    let r = router.handle(
        upgrade_req(&format!("ch={}", LAPS_KEY), "13", KEY).with_header("Origin", "http://evil.example"),
        &state,
    );
    c.ok("foreign origin: 403", r.status == 403 && r.stream.is_none());
    let r = router.handle(
        upgrade_req(&format!("ch={}", LAPS_KEY), "13", KEY).with_header("Origin", "http://localhost"),
        &state,
    );
    c.ok("own origin: 101", r.status == 101);
    drop(r);
    let mut head = upgrade_req(&format!("ch={}", LAPS_KEY), "13", KEY);
    head.method = Method::Head;
    let r = router.handle(head, &state);
    c.ok("HEAD is never upgraded", r.status == 200 && upgrade_of(&r).is_none());
    drop(r);
    let plain = Request::new(Method::Get, &format!("/_cascabel/events?ch={}", LAPS_KEY))
        .with_header("Host", "localhost")
        .with_header("Upgrade", "websocket");
    let r = router.handle(plain, &state);
    c.ok("Upgrade without Connection: SSE", r.status == 200 && upgrade_of(&r).is_none());
    drop(r);

    // In-band refusals: 101, one text message, then the server closes (1008).
    let r = router.handle(upgrade_req("ch=laps.0000000000000000", "13", KEY), &state);
    c.ok("stale over ws", r.status == 101 && preamble(&r) == "event: stale\ndata: 1" && !subscribed(&r));
    let secret = crate::tests_calls::secret().sig().key();
    let r = router.handle(upgrade_req(&format!("ch={}", String::from_utf8_lossy(&secret)), "13", KEY), &state);
    c.ok("denied over ws", r.status == 101 && preamble(&r) == "event: denied\ndata: 1" && !subscribed(&r));
    c.ok("secret channel name", String::from_utf8_lossy(&secret).starts_with(SECRET_CH));

    // The cap is shared with SSE: two subscribers, then 503 before any upgrade.
    let a = router.handle(upgrade_req(&format!("ch={}", LAPS_KEY), "13", KEY), &state);
    let b = router.handle(Request::new(Method::Get, &format!("/_cascabel/events?ch={}", LAPS_KEY)).with_header("Host", "localhost"), &state);
    let full = router.handle(upgrade_req(&format!("ch={}", LAPS_KEY), "13", KEY), &state);
    c.ok("cap: 503 before the upgrade", a.status == 101 && b.status == 200 && full.status == 503 && full.stream.is_none());
    drop(a);
    drop(b);

    // The text of each delivery is the SSE frame without its blank line.
    let cur = Cursor { epoch: 5, seq: 7 };
    c.ok("hb text", ws::delivery_text(&Delivery::Idle(cur)) == b"id: 5.7\nevent: hb\ndata: 1".to_vec());
    c.ok("resync text", ws::delivery_text(&Delivery::Resync(cur)) == b"id: 5.7\nevent: resync\ndata: 1".to_vec());
    c.ok("refusal text", ws::refusal_text("stale") == b"event: stale\ndata: 1".to_vec());
    c.ok("wants_upgrade", ws::wants_upgrade(Some("WebSocket"), Some("Upgrade")));
    c.ok("wants_upgrade list", ws::wants_upgrade(Some("h2c, websocket"), Some("keep-alive, upgrade")));
    c.ok("wants_upgrade no", !ws::wants_upgrade(Some("h2c"), Some("upgrade")) && !ws::wants_upgrade(None, Some("upgrade")));

    // fmt=hex over WebSocket: live events, replay via since=, fmt=json, and bad fmt=400.
    let r_bad_fmt = router.handle(upgrade_req(&format!("ch={}&fmt=bogus", LAPS_KEY), "13", KEY), &state);
    c.ok("ws bad fmt: 400", r_bad_fmt.status == 400 && r_bad_fmt.stream.is_none());

    let r_hex = router.handle(upgrade_req(&format!("ch={}&fmt=hex", LAPS_KEY), "13", KEY), &state);
    let r_json = router.handle(upgrade_req(&format!("ch={}&fmt=json", LAPS_KEY), "13", KEY), &state);
    c.ok("ws fmt=hex 101", r_hex.status == 101 && subscribed(&r_hex));
    c.ok("ws fmt=json 101", r_json.status == 101 && subscribed(&r_json));
    // Drain initial resyncs.
    let _ = r_hex.stream.as_ref().and_then(|e| e.subscription.as_ref()).and_then(|s| s.try_next());
    let _ = r_json.stream.as_ref().and_then(|e| e.subscription.as_ref()).and_then(|s| s.try_next());

    let sig = String::from_utf8_lossy(crate::tests_calls::save_lap().sig().hash()).to_string();
    let _ = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Content-Type", crate::proc::RECORD_CONTENT_TYPE)
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(&55i64.to_le_bytes()),
        &state,
    );
    let _ = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Content-Type", crate::proc::RECORD_CONTENT_TYPE)
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(&66i64.to_le_bytes()),
        &state,
    );
    let epoch = router.hub().epoch();
    let mut hex_msgs = Vec::new();
    if let Some(sub) = r_hex.stream.as_ref().and_then(|e| e.subscription.as_ref()) {
        while let Some(d) = sub.try_next() {
            hex_msgs.push(String::from_utf8_lossy(&ws::delivery_text(&d)).to_string());
        }
    }
    let mut json_msgs = Vec::new();
    if let Some(sub) = r_json.stream.as_ref().and_then(|e| e.subscription.as_ref()) {
        while let Some(d) = sub.try_next() {
            json_msgs.push(String::from_utf8_lossy(&ws::delivery_text(&d)).to_string());
        }
    }
    c.ok(
        "ws live fmt=hex",
        hex_msgs
            == vec![
                format!("id: {}.1\nevent: c-laps\ndata: 0100000000000000", epoch),
                format!("id: {}.2\nevent: c-laps\ndata: 0200000000000000", epoch),
            ],
    );
    c.ok(
        "ws live fmt=json alongside hex",
        json_msgs
            == vec![
                format!("id: {}.1\nevent: c-laps\ndata: {{\"count\":1}}", epoch),
                format!("id: {}.2\nevent: c-laps\ndata: {{\"count\":2}}", epoch),
            ],
    );
    drop(r_hex);
    drop(r_json);

    // WebSocket replay with since= and fmt=hex.
    let r_rep = router.handle(upgrade_req(&format!("ch={}&fmt=hex&since={}.1", LAPS_KEY, epoch), "13", KEY), &state);
    let mut rep_msgs = Vec::new();
    if let Some(sub) = r_rep.stream.as_ref().and_then(|e| e.subscription.as_ref()) {
        while let Some(d) = sub.try_next() {
            rep_msgs.push(String::from_utf8_lossy(&ws::delivery_text(&d)).to_string());
        }
    }
    c.ok(
        "ws replay since with fmt=hex",
        r_rep.status == 101 && rep_msgs == vec![format!("id: {}.2\nevent: c-laps\ndata: 0200000000000000", epoch)],
    );
    drop(r_rep);

    let mut out = c.failures;
    out.push(format!("#count {}", c.run));
    out
}
