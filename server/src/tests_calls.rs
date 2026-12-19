//! Self-checks for typed procedures and server push (DESIGN-SERVER-CALLS.md §5, §6,
//! §11 "Server"), without a socket: every row of §5.1 and §5.2 through `router.handle`,
//! the event-stream handshake through `response.stream` and `Subscription::try_next`,
//! and the hub alone (replay window edges, epoch change, lag → resync, capacity, ring
//! byte cap). `hub_threads` runs publishers on 8 threads and checks a total order.
//!
//! `demo_router` is also the app that `server_check --serve` runs for the live test.

use std::sync::{Arc, RwLock};

use crate::cx::Cx;
use crate::error::Error;
use crate::http::{Method, Request, Response};
use crate::proc::{
    codec, wire, Bound, Codec, Issue, ProcError, Procedure, ReadProc, Record, Value, WriteProc, ARG_MAX_INPUT,
    ERROR_CONTENT_TYPE, RECORD_CONTENT_TYPE, STALE_HEADER,
};
use crate::pure::{HeaderName, Html};
use crate::push::{default_push_config, Channel, Cursor, Delivery, Hub, Outbox, PushConfig};
use crate::router::Router;
use crate::sse;
use crate::view::text;

pub const MAX_INT: i64 = 9007199254740991;

/// The demo app's state: a list of laps.
pub struct Laps {
    pub laps: Vec<i64>,
}

/// §9.2's `save_lap`.
pub fn save_lap() -> WriteProc<i64, i64> {
    Procedure::write("save_lap", codec::int("elapsed_ms", 0, 31536000000), codec::int("count", 0, MAX_INT))
}

/// §9.2's `laps` channel.
pub fn laps() -> Channel<i64> {
    Channel::new("laps", codec::int("count", 0, MAX_INT))
}

/// A second channel, never allowed.
pub fn secret() -> Channel<i64> {
    Channel::new("secret", codec::int("n", 0, 10))
}

pub fn lap_count() -> ReadProc<(), i64> {
    Procedure::read("lap_count", codec::unit(), codec::int("count", 0, MAX_INT))
}

/// Every field type, for shape validation.
pub fn echo_shape() -> crate::proc::Shape {
    codec::shape(&[
        ("n", Bound::Int { min: -5, max: 5 }),
        ("b", Bound::Bool),
        ("s", Bound::Str { max_bytes: 4 }),
        ("xs", Bound::Ints { max_len: 3, min: 0, max: 9 }),
        ("ss", Bound::Strs { max_len: 2, max_bytes: 3 }),
    ])
}

pub fn echo() -> ReadProc<Record, Record> {
    Procedure::read("echo", codec::record(echo_shape()), codec::record(echo_shape()))
}

fn picky_enc(v: &i64) -> Vec<Value> {
    vec![Value::Int(*v)]
}
/// A `dec` that refuses 4: §5.1 step 6.
fn picky_dec(r: &Record) -> Option<i64> {
    let v = r.int(0);
    if v == 4 {
        None
    } else {
        Some(v)
    }
}
pub fn picky() -> ReadProc<i64, i64> {
    let c: Codec<i64> = Codec::new(codec::shape(&[("v", Bound::Int { min: 0, max: 9 })]), picky_enc, picky_dec);
    Procedure::read("picky", c.clone(), c)
}

/// The special `elapsed_ms` values that make `save_lap_handler` fail, each after
/// publishing (so the checks see that an `Err` drops the outbox).
pub const FAIL_FORBIDDEN: i64 = 7;
pub const FAIL_NOT_FOUND: i64 = 8;
pub const FAIL_INVALID: i64 = 9;
pub const FAIL_INTERNAL: i64 = 10;
pub const FAIL_CONFLICT: i64 = 13;
pub const FAIL_MANY_ISSUES: i64 = 14;
/// Pushes, publishes, and returns a count outside the result shape → 500, write stands.
pub const BAD_RESULT: i64 = 11;

pub fn save_lap_handler(_cx: &Cx, state: &mut Laps, elapsed: i64, out: &mut Outbox) -> Result<i64, ProcError> {
    let count = state.laps.len() as i64;
    let failing = elapsed == FAIL_FORBIDDEN
        || elapsed == FAIL_NOT_FOUND
        || elapsed == FAIL_INVALID
        || elapsed == FAIL_INTERNAL
        || elapsed == FAIL_CONFLICT
        || elapsed == FAIL_MANY_ISSUES;
    if failing {
        out.publish(&laps(), &(count + 1))?;
        if elapsed == FAIL_FORBIDDEN {
            return Err(ProcError::Forbidden);
        }
        if elapsed == FAIL_NOT_FOUND {
            return Err(ProcError::NotFound);
        }
        if elapsed == FAIL_INVALID {
            return Err(ProcError::invalid("elapsed_ms", "not_lucky", "Pick another number."));
        }
        if elapsed == FAIL_CONFLICT {
            return Err(ProcError::Conflict);
        }
        if elapsed == FAIL_MANY_ISSUES {
            let mut issues = Vec::new();
            let mut i = 0;
            while i < 100 {
                issues.push(Issue { field: "".to_string(), code: "c".to_string(), message: format!("m{}", i) });
                i += 1;
            }
            return Err(ProcError::Invalid(issues));
        }
        return Err(ProcError::Internal("secret detail".to_string()));
    }
    state.laps.push(elapsed);
    let count = state.laps.len() as i64;
    out.publish(&laps(), &count)?;
    if elapsed == BAD_RESULT {
        return Ok(-1);
    }
    Ok(count)
}

fn lap_count_handler(_cx: &Cx, state: &Laps, _args: ()) -> Result<i64, ProcError> {
    Ok(state.laps.len() as i64)
}

fn echo_handler(_cx: &Cx, _state: &Laps, args: Record) -> Result<Record, ProcError> {
    Ok(args)
}

fn picky_handler(_cx: &Cx, _state: &Laps, v: i64) -> Result<i64, ProcError> {
    Ok(v)
}

fn allow_all(_cx: &Cx, _state: &Laps) -> Result<(), ProcError> {
    Ok(())
}

fn allow_none(_cx: &Cx, _state: &Laps) -> Result<(), ProcError> {
    Err(ProcError::Forbidden)
}

/// The home page: the cursor it was rendered at, then the lap count.
fn home(cx: &Cx, state: &Laps) -> Result<Html, Error> {
    Ok(text(&format!("cursor {} laps {}", cx.event_cursor(), state.laps.len())))
}

/// A classic form post that publishes (`post_pub`). `?fail=1` publishes then fails.
fn reset(cx: &Cx, state: &mut Laps, out: &mut Outbox) -> Result<Response, Error> {
    let fail = cx.query()?.get_named("fail").is_some();
    if out.publish(&laps(), &0).is_err() {
        return Err(Error::internal("publish failed"));
    }
    if fail {
        return Err(Error::bad_request("asked to fail"));
    }
    state.laps.clear();
    Ok(Response::plain_text("reset"))
}

pub fn demo_router_with(config: PushConfig) -> Router<Laps> {
    Router::public()
        .public_page("/", home)
        .public_post_pub("/reset", reset)
        .public_procedure_mut(&save_lap(), save_lap_handler)
        .public_procedure(&lap_count(), lap_count_handler)
        .public_procedure(&echo(), echo_handler)
        .public_procedure(&picky(), picky_handler)
        .public_channel(&laps(), allow_all)
        .public_channel(&secret(), allow_none)
        .push_config(config)
        .build()
        .expect("demo router")
}

pub fn demo_router() -> Router<Laps> {
    demo_router_with(default_push_config())
}

/// Registers `save_lap` twice: must panic (`server_check --duplicate-proc`).
pub fn duplicate_procedure() -> Router<Laps> {
    Router::public()
        .public_procedure_mut(&save_lap(), save_lap_handler)
        .public_procedure_mut(&save_lap(), save_lap_handler)
        .build()
        .expect("duplicate procedure")
}

/// Registers two channels named `laps`: must panic (`server_check --duplicate-chan`).
pub fn duplicate_channel() -> Router<Laps> {
    let other: Channel<i64> = Channel::new("laps", codec::int("count", 0, 5));
    Router::public().public_channel(&laps(), allow_all).public_channel(&other, allow_all).build().expect("duplicate channel")
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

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

    fn eq(&mut self, name: &str, got: &str, want: &str) {
        self.run += 1;
        if got != want {
            self.failures.push(format!("{}: got {:?}, want {:?}", name, got, want));
        }
    }
}

fn s(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

fn call_req(name: &str, sig: &str, body: &str) -> Request {
    Request::new(Method::Post, &format!("/_cascabel/rpc/{}", name))
        .with_header("Host", "localhost")
        .with_header("Content-Type", "application/json")
        .with_header("X-Cascabel-Sig", sig)
        .with_body(body.as_bytes())
}

fn sig_of_write<A, R>(p: &WriteProc<A, R>) -> String {
    s(p.sig().hash())
}

fn sig_of_read<A, R>(p: &ReadProc<A, R>) -> String {
    s(p.sig().hash())
}

fn status_body(r: &Response) -> String {
    format!("{} {}", r.status, s(&r.body))
}

fn deliveries(r: &Response) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(events) = &r.stream {
        if let Some(sub) = &events.subscription {
            while let Some(d) = sub.try_next() {
                out.push(s(&sse::delivery_bytes(&d)));
            }
        }
    }
    out
}

fn preamble(r: &Response) -> String {
    match &r.stream {
        Some(events) => s(&events.preamble),
        None => "(no stream)".to_string(),
    }
}

fn has_subscription(r: &Response) -> bool {
    match &r.stream {
        Some(events) => events.subscription.is_some(),
        None => false,
    }
}

fn data_frame(epoch: u64, seq: u64, chan: &str, data: &str) -> String {
    format!("id: {}.{}\nevent: c-{}\ndata: {}\n\n", epoch, seq, chan, data)
}

const LAPS_KEY: &str = "laps.975604f5868c7ef3";

fn events_req(query: &str) -> Request {
    Request::new(Method::Get, &format!("/_cascabel/events?{}", query)).with_header("Host", "localhost")
}

// ---------------------------------------------------------------------------
// the checks
// ---------------------------------------------------------------------------

/// Failures, then one last entry `#count N` (the number of checks run).
pub fn self_check() -> Vec<String> {
    let mut c = Checks { failures: Vec::new(), run: 0 };
    signatures(&mut c);
    procedures(&mut c);
    binary_procedures(&mut c);
    shapes(&mut c);
    events(&mut c);
    events_hex(&mut c);
    hub(&mut c);
    secure_default(&mut c);
    accept_negotiation(&mut c);
    content_type_d2_d3_rpc(&mut c);
    let mut out = c.failures;
    out.push(format!("#count {}", c.run));
    out
}

fn signatures(c: &mut Checks) {
    c.eq("save_lap hash", &sig_of_write(&save_lap()), "7144cc62abb20877");
    c.eq("laps hash", &s(laps().sig().hash()), "975604f5868c7ef3");
    c.eq("laps key", &s(&laps().sig().key()), LAPS_KEY);
    c.eq("save_lap path", &s(&save_lap().sig().path()), "/_cascabel/rpc/save_lap");
    c.eq("empty fnv", &s(&crate::proc::wire::fnv1a_hex(b"")), "cbf29ce484222325");
    let router = demo_router();
    let procs = router.procedures();
    let names: Vec<String> = procs.iter().map(|p| s(p.name().as_bytes())).collect();
    c.eq("procedures()", &names.join(","), "save_lap,lap_count,echo,picky");
    c.ok("procedures() hashes", procs.len() == 4 && procs[0].hash() == save_lap().sig().hash());
    let chans: Vec<String> = router.channels().iter().map(|ch| s(&ch.key())).collect();
    let want = format!("{},{}", LAPS_KEY, s(&secret().sig().key()));
    c.eq("channels()", &chans.join(","), &want);
    // Codecs: a round trip and the refusal of a non-conforming value.
    let ci = codec::int("v", 0, 9);
    c.ok("codec encode ok", match ci.encode(&3) {
        Ok(r) => r.int(0) == 3 && ci.decode(&r) == Some(3),
        Err(_) => false,
    });
    c.ok("codec encode refuses", ci.encode(&10).is_err());
    let ct = codec::text("t", 3);
    c.ok("text codec too long", ct.encode(&"abcd".to_string()).is_err());
    c.ok("text codec counts bytes", ct.encode(&"héy".to_string()).is_err());
    c.ok("text codec round trip", match ct.encode(&"hé".to_string()) {
        Ok(r) => ct.decode(&r) == Some("hé".to_string()),
        Err(_) => false,
    });
    c.ok("unit codec", codec::unit().encode(&()).is_ok());
    c.ok(
        "ProcError statuses",
        ProcError::Forbidden.status() == 403
            && ProcError::NotFound.status() == 404
            && ProcError::Conflict.status() == 409
            && ProcError::Internal(String::new()).status() == 500
            && ProcError::invalid("a", "b", "c").status() == 422,
    );
    c.eq("cursor parse", &match Cursor::parse("12.34") {
        Some(k) => k.text(),
        None => "none".to_string(),
    }, "12.34");
    c.ok(
        "cursor parse refuses",
        Cursor::parse("12").is_none()
            && Cursor::parse("1.2.3").is_none()
            && Cursor::parse("a.1").is_none()
            && Cursor::parse(".1").is_none()
            && Cursor::parse("1.").is_none()
            && Cursor::parse("18446744073709551616.0").is_none()
            && Cursor::parse("-1.0").is_none(),
    );
    c.ok("cursor max", Cursor::parse("18446744073709551615.0") == Some(Cursor { epoch: 18446744073709551615, seq: 0 }));
    let cx = Cx::new(Request::new(Method::Get, "/"), Vec::new());
    c.eq("hand-built cx cursor", cx.event_cursor(), "0.0");
    c.eq("frame", &s(&sse::frame(Cursor { epoch: 1, seq: 2 }, "c-laps", b"{}")), "id: 1.2\nevent: c-laps\ndata: {}\n\n");
}

fn procedures(c: &mut Checks) {
    let router = demo_router();
    let state = RwLock::new(Laps { laps: Vec::new() });
    let epoch = router.hub().epoch();
    let sig = sig_of_write(&save_lap());

    // 1. Route match: another method → 405.
    let r = router.handle(Request::new(Method::Get, "/_cascabel/rpc/save_lap"), &state);
    c.ok("GET on a procedure: 405", r.status == 405);
    // 2. Origin, for writes and reads alike.
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":5}").with_header("Origin", "http://evil.test"), &state);
    c.eq("write cross-origin", &status_body(&r), "403 {\"err\":\"forbidden\"}");
    let r = router.handle(
        call_req("lap_count", &sig_of_read(&lap_count()), "{}").with_header("Sec-Fetch-Site", "cross-site"),
        &state,
    );
    c.eq("read cross-site", &status_body(&r), "403 {\"err\":\"forbidden\"}");
    // The origin check runs before the signature check.
    let r = router.handle(call_req("save_lap", "bad", "{}").with_header("Origin", "http://evil.test"), &state);
    c.eq("origin before sig", &status_body(&r), "403 {\"err\":\"forbidden\"}");
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":5}").with_header("Origin", "http://localhost"), &state);
    c.eq("same origin passes", &status_body(&r), "200 {\"ok\":{\"count\":1}}");
    // 3. Signature, before the content type and the body.
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap").with_header("Content-Type", "text/plain").with_body(b"x"),
        &state,
    );
    c.eq("no sig: stale", &status_body(&r), "409 {\"err\":\"stale\"}");
    let r = router.handle(call_req("save_lap", "0000000000000000", "{\"elapsed_ms\":5}"), &state);
    c.eq("wrong sig: stale", &status_body(&r), "409 {\"err\":\"stale\"}");
    c.ok(
        "stale headers",
        r.header_value(HeaderName::ContentType) == Some("application/json".to_string())
            && r.header_value(HeaderName::CacheControl) == Some("no-store".to_string()),
    );
    let r = router.handle(call_req("save_lap", &sig_of_read(&lap_count()), "{\"elapsed_ms\":5}"), &state);
    c.eq("another procedure's sig: stale", &status_body(&r), "409 {\"err\":\"stale\"}");
    // 4. Content type and JSON limits.
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Content-Type", "text/plain")
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(b"{\"elapsed_ms\":5}"),
        &state,
    );
    c.eq("text/plain", &status_body(&r), "415 {\"err\":\"bad_request\"}");
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(b"{\"elapsed_ms\":5}"),
        &state,
    );
    c.eq("no content type", &status_body(&r), "415 {\"err\":\"bad_request\"}");
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Content-Type", "application/json; charset=utf-8")
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(b"{\"elapsed_ms\":5}"),
        &state,
    );
    c.eq("json with charset", &status_body(&r), "200 {\"ok\":{\"count\":2}}");
    let bad_bodies = [
        ("bad json", "{\"elapsed_ms\":"),
        ("trailing garbage", "{\"elapsed_ms\":5} x"),
        ("duplicate key", "{\"elapsed_ms\":5,\"elapsed_ms\":6}"),
        ("depth 4", "{\"elapsed_ms\":[[[1]]]}"),
        ("empty body", ""),
        ("invalid utf-8", "{\"elapsed_ms\":5,\"x\":\"\u{fffd}\"}"),
    ];
    for (name, body) in bad_bodies.iter() {
        let mut req = call_req("save_lap", &sig, body);
        if *name == "invalid utf-8" {
            req.body = b"{\"x\":\"\xff\"}".to_vec();
        }
        let r = router.handle(req, &state);
        c.eq(name, &status_body(&r), "400 {\"err\":\"bad_request\"}");
    }
    let mut big = String::from("{\"elapsed_ms\":5,\"pad\":\"");
    while big.len() < 262144 {
        big.push_str("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    }
    big.push_str("\"}");
    let r = router.handle(call_req("save_lap", &sig, &big), &state);
    c.eq("over 262144 bytes", &status_body(&r), "400 {\"err\":\"bad_request\"}");
    // 5. Shape validation (more in `shapes`).
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":-1}"), &state);
    c.eq("too small", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"elapsed_ms\",\"too_small\",\"too_small\"]]}");
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":1.0}"), &state);
    c.eq("fraction", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"elapsed_ms\",\"wrong_type\",\"wrong_type\"]]}");
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":1e2}"), &state);
    c.eq("exponent", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"elapsed_ms\",\"wrong_type\",\"wrong_type\"]]}");
    let r = router.handle(call_req("save_lap", &sig, "{}"), &state);
    c.eq("missing", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"elapsed_ms\",\"required\",\"required\"]]}");
    // 6. dec refuses.
    let r = router.handle(call_req("picky", &sig_of_read(&picky()), "{\"v\":4}"), &state);
    c.eq("dec None: malformed", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"\",\"malformed\",\"malformed\"]]}");
    let r = router.handle(call_req("picky", &sig_of_read(&picky()), "{\"v\":3}"), &state);
    c.eq("picky ok", &status_body(&r), "200 {\"ok\":{\"v\":3}}");
    // 7-9. Handler outcomes. Each failing run publishes first; nothing may reach the hub.
    let head = router.hub().cursor().seq;
    let outcomes = [
        (FAIL_FORBIDDEN, "403 {\"err\":\"forbidden\"}"),
        (FAIL_NOT_FOUND, "404 {\"err\":\"not_found\"}"),
        (FAIL_CONFLICT, "409 {\"err\":\"conflict\"}"),
        (FAIL_INTERNAL, "500 {\"err\":\"internal\"}"),
        (FAIL_INVALID, "422 {\"err\":\"invalid\",\"issues\":[[\"elapsed_ms\",\"not_lucky\",\"Pick another number.\"]]}"),
    ];
    for (elapsed, want) in outcomes.iter() {
        let r = router.handle(call_req("save_lap", &sig, &format!("{{\"elapsed_ms\":{}}}", elapsed)), &state);
        c.eq(&format!("handler error {}", elapsed), &status_body(&r), want);
        c.ok(&format!("headers on {}", elapsed), r.header_value(HeaderName::CacheControl) == Some("no-store".to_string()));
    }
    let r = router.handle(call_req("save_lap", &sig, &format!("{{\"elapsed_ms\":{}}}", FAIL_MANY_ISSUES)), &state);
    let body = s(&r.body);
    let triples = body.matches("[\"\",\"c\",\"m").count();
    c.ok("issues capped at 64", r.status == 422 && triples == 64 && body.ends_with("\"m63\"]]}"));
    c.ok("Err drops the outbox", router.hub().cursor().seq == head);
    c.ok("Err writes nothing", match state.read() {
        Ok(g) => g.laps.len() == 2,
        Err(_) => false,
    });
    // A result that does not conform: 500, but the write and its event stand.
    let r = router.handle(call_req("save_lap", &sig, &format!("{{\"elapsed_ms\":{}}}", BAD_RESULT)), &state);
    c.eq("bad result", &status_body(&r), "500 {\"err\":\"internal\"}");
    c.ok("bad result: event stands", router.hub().cursor().seq == head + 1);
    c.ok("bad result: write stands", match state.read() {
        Ok(g) => g.laps.len() == 3,
        Err(_) => false,
    });
    // A read procedure, the unit codec.
    let r = router.handle(call_req("lap_count", &sig_of_read(&lap_count()), "{}"), &state);
    c.eq("read proc", &status_body(&r), "200 {\"ok\":{\"count\":3}}");
    let r = router.handle(call_req("lap_count", &sig_of_read(&lap_count()), "{\"x\":1}"), &state);
    c.eq("unit: unknown key", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"x\",\"unknown_field\",\"unknown_field\"]]}");
    // The cursor on Cx: a page sees the head under its lock.
    let r = router.handle(Request::new(Method::Get, "/"), &state);
    c.ok("page cursor", s(&r.body).contains(&format!("cursor {}.{} laps 3", epoch, head + 1)));
    // post_pub: Ok flushes, Err drops.
    let before = router.hub().cursor().seq;
    let r = router.handle(Request::new(Method::Post, "/reset?fail=1").with_header("Host", "localhost"), &state);
    c.ok("post_pub Err: 400, nothing published", r.status == 400 && router.hub().cursor().seq == before);
    let r = router.handle(
        Request::new(Method::Post, "/reset").with_header("Origin", "http://evil.test").with_header("Host", "localhost"),
        &state,
    );
    c.ok("post_pub cross-origin: 403", r.status == 403 && router.hub().cursor().seq == before);
    let r = router.handle(Request::new(Method::Post, "/reset").with_header("Host", "localhost"), &state);
    c.ok("post_pub Ok: published", r.status == 200 && router.hub().cursor().seq == before + 1);
    c.ok("post_pub Ok: written", match state.read() {
        Ok(g) => g.laps.len() == 0,
        Err(_) => false,
    });
    // Bounds and the 200 headers.
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":31536000000}"), &state);
    c.eq("upper bound", &status_body(&r), "200 {\"ok\":{\"count\":1}}");
    c.ok(
        "200 headers",
        r.header_value(HeaderName::ContentType) == Some("application/json".to_string())
            && r.header_value(HeaderName::CacheControl) == Some("no-store".to_string())
            && r.stream.is_none(),
    );
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":31536000001}"), &state);
    c.eq("over upper bound", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"elapsed_ms\",\"too_large\",\"too_large\"]]}");
    let r = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":99999999999999999999}"), &state);
    c.eq("beyond i64", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"elapsed_ms\",\"wrong_type\",\"wrong_type\"]]}");
    let r = router.handle(call_req("nope", &sig, "{}"), &state);
    c.ok("unknown procedure: 404", r.status == 404);
}

fn bin_req(name: &str, sig: &str, body: &[u8]) -> Request {
    Request::new(Method::Post, &format!("/_cascabel/rpc/{}", name))
        .with_header("Host", "localhost")
        .with_header("Content-Type", RECORD_CONTENT_TYPE)
        .with_header("X-Cascabel-Sig", sig)
        .with_body(body)
}

fn decode_binary_err(body: &[u8]) -> Option<(i64, Vec<(String, String, String)>)> {
    if body.len() < 12 {
        return None;
    }
    let code = i64::from_le_bytes(body[0..8].try_into().ok()?);
    let count = u32::from_le_bytes(body[8..12].try_into().ok()?) as usize;
    let mut at = 12;
    let mut read_str = |at: &mut usize| -> Option<String> {
        if *at + 4 > body.len() {
            return None;
        }
        let len = u32::from_le_bytes(body[*at..*at + 4].try_into().ok()?) as usize;
        *at += 4;
        if *at + len > body.len() {
            return None;
        }
        let s = String::from_utf8(body[*at..*at + len].to_vec()).ok()?;
        *at += len;
        Some(s)
    };
    let mut issues = Vec::new();
    for _ in 0..count {
        let f = read_str(&mut at)?;
        let k = read_str(&mut at)?;
        let m = read_str(&mut at)?;
        issues.push((f, k, m));
    }
    if at != body.len() {
        return None;
    }
    Some((code, issues))
}

fn binary_procedures(c: &mut Checks) {
    let router = demo_router();
    let state = RwLock::new(Laps { laps: Vec::new() });
    let sig = sig_of_write(&save_lap());

    // 200 OK on write procedure (save_lap), plus case-insensitive Content-Type with parameter.
    let arg_blob = 123i64.to_le_bytes().to_vec();
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "Application/Vnd.Cascabel.Record; charset=binary")
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(&arg_blob),
        &state,
    );
    c.ok(
        "bin 200 headers",
        r.status == 200
            && r.header_value(HeaderName::ContentType) == Some(RECORD_CONTENT_TYPE.to_string())
            && r.header_value(HeaderName::CacheControl) == Some("no-store".to_string()),
    );
    c.ok(
        "bin 200 body decodes to count=1",
        matches!(wire::record_from_blob(save_lap().sig().result(), &r.body), Ok(rec) if rec.int(0) == 1),
    );

    // 200 OK on echo (all 5 types) and unit (lap_count).
    let echo_p = echo();
    let echo_sig = sig_of_read(&echo_p);
    let echo_rec = Record::new(
        echo_p.sig().args(),
        vec![
            Value::Int(-5),
            Value::Bool(true),
            Value::Str("hé".as_bytes().to_vec()),
            Value::Ints(vec![0, 9, 3]),
            Value::Strs(vec![b"abc".to_vec(), vec![]]),
        ],
    )
    .ok()
    .unwrap();
    let echo_blob = wire::record_blob(echo_p.sig().args(), &echo_rec);
    let r = router.handle(bin_req("echo", &echo_sig, &echo_blob), &state);
    c.ok("bin echo 200 exact bytes", r.status == 200 && r.body == echo_blob);
    let r = router.handle(bin_req("lap_count", &sig_of_read(&lap_count()), &[]), &state);
    c.ok(
        "bin unit read 200",
        r.status == 200
            && matches!(wire::record_from_blob(lap_count().sig().result(), &r.body), Ok(rec) if rec.int(0) == 1),
    );

    // 422 Invalid from wire bound violation (-1 < 0).
    let r = router.handle(bin_req("save_lap", &sig, &(-1i64).to_le_bytes()), &state);
    c.ok(
        "bin 422 wire bound headers",
        r.status == 422
            && r.header_value(HeaderName::ContentType) == Some(ERROR_CONTENT_TYPE.to_string())
            && r.header_value(HeaderName::CacheControl) == Some("no-store".to_string()),
    );
    c.ok(
        "bin 422 wire bound payload",
        decode_binary_err(&r.body)
            == Some((wire::ERR_INVALID, vec![("elapsed_ms".to_string(), "too_small".to_string(), "too_small".to_string())])),
    );

    // 422 Invalid from handler + 64-issue cap.
    let r = router.handle(bin_req("save_lap", &sig, &FAIL_INVALID.to_le_bytes()), &state);
    c.ok(
        "bin 422 handler Invalid",
        r.status == 422
            && decode_binary_err(&r.body)
                == Some((
                    wire::ERR_INVALID,
                    vec![("elapsed_ms".to_string(), "not_lucky".to_string(), "Pick another number.".to_string())],
                )),
    );
    let r = router.handle(bin_req("save_lap", &sig, &FAIL_MANY_ISSUES.to_le_bytes()), &state);
    c.ok(
        "bin 422 issues capped at 64",
        r.status == 422
            && matches!(
                decode_binary_err(&r.body),
                Some((code, ref issues)) if code == wire::ERR_INVALID && issues.len() == 64 && issues[63].2 == "m63"
            ),
    );
    // 422 from picky dec.
    let r = router.handle(bin_req("picky", &sig_of_read(&picky()), &4i64.to_le_bytes()), &state);
    c.ok(
        "bin 422 picky dec",
        r.status == 422
            && decode_binary_err(&r.body)
                == Some((wire::ERR_INVALID, vec![(String::new(), "malformed".to_string(), "malformed".to_string())])),
    );

    // 403, 404, 409 conflict, 500 internal.
    let err_cases = [
        ("bin 403 handler", FAIL_FORBIDDEN, 403u16, wire::ERR_FORBIDDEN),
        ("bin 404 handler", FAIL_NOT_FOUND, 404u16, wire::ERR_NOT_FOUND),
        ("bin 409 conflict", FAIL_CONFLICT, 409u16, wire::ERR_CONFLICT),
        ("bin 500 internal", FAIL_INTERNAL, 500u16, wire::ERR_TRANSPORT),
    ];
    for (name, elapsed, status, code) in err_cases.iter() {
        let r = router.handle(bin_req("save_lap", &sig, &elapsed.to_le_bytes()), &state);
        c.ok(
            name,
            r.status == *status
                && r.header_value(HeaderName::ContentType) == Some(ERROR_CONTENT_TYPE.to_string())
                && r.header_value(HeaderName::CacheControl) == Some("no-store".to_string())
                && decode_binary_err(&r.body) == Some((*code, Vec::new())),
        );
    }
    let r = router.handle(bin_req("save_lap", &sig, &arg_blob).with_header("Origin", "http://evil.test"), &state);
    c.ok(
        "bin 403 cross-origin",
        r.status == 403
            && r.header_value(HeaderName::ContentType) == Some(ERROR_CONTENT_TYPE.to_string())
            && decode_binary_err(&r.body) == Some((wire::ERR_FORBIDDEN, Vec::new())),
    );
    let r = router.handle(bin_req("nope", &sig, &[]), &state);
    c.ok("bin unknown proc 404", r.status == 404);

    // 409 Stale: X-Cascabel-Stale: 1 + binary error for binary Content-Type or Accept, JSON for JSON.
    let r = router.handle(bin_req("save_lap", "0000000000000000", &arg_blob), &state);
    let raw_bytes = s(&r.to_bytes(false));
    c.ok(
        "bin 409 stale",
        r.status == 409
            && r.header_value(HeaderName::ContentType) == Some(ERROR_CONTENT_TYPE.to_string())
            && r.header_named(STALE_HEADER) == Some("1".to_string())
            && raw_bytes.contains("X-Cascabel-Stale: 1\r\n")
            && decode_binary_err(&r.body) == Some((wire::ERR_TRANSPORT, Vec::new())),
    );
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Accept", RECORD_CONTENT_TYPE)
            .with_header("X-Cascabel-Sig", "0000000000000000"),
        &state,
    );
    c.ok(
        "bin 409 stale via Accept",
        r.status == 409
            && r.header_value(HeaderName::ContentType) == Some(ERROR_CONTENT_TYPE.to_string())
            && r.header_named(STALE_HEADER) == Some("1".to_string())
            && decode_binary_err(&r.body) == Some((wire::ERR_TRANSPORT, Vec::new())),
    );
    let r = router.handle(call_req("save_lap", "0000000000000000", "{}"), &state);
    c.ok(
        "json 409 stale also sets X-Cascabel-Stale",
        r.status == 409
            && r.header_value(HeaderName::ContentType) == Some("application/json".to_string())
            && r.header_named(STALE_HEADER) == Some("1".to_string())
            && s(&r.body) == "{\"err\":\"stale\"}",
    );

    // 400 BadRequest: truncated, trailing, bad bool, > ARG_MAX_INPUT.
    let r = router.handle(bin_req("save_lap", &sig, &[1, 2, 3]), &state);
    c.ok(
        "bin 400 truncated",
        r.status == 400
            && r.header_value(HeaderName::ContentType) == Some(ERROR_CONTENT_TYPE.to_string())
            && decode_binary_err(&r.body) == Some((wire::ERR_TRANSPORT, Vec::new())),
    );
    let mut with_tail = arg_blob.clone();
    with_tail.push(0);
    let r = router.handle(bin_req("save_lap", &sig, &with_tail), &state);
    c.ok("bin 400 trailing byte", r.status == 400 && decode_binary_err(&r.body) == Some((wire::ERR_TRANSPORT, Vec::new())));
    let mut bad_bool = echo_blob.clone();
    bad_bool[8] = 2;
    let r = router.handle(bin_req("echo", &echo_sig, &bad_bool), &state);
    c.ok("bin 400 bool > 1", r.status == 400 && decode_binary_err(&r.body) == Some((wire::ERR_TRANSPORT, Vec::new())));
    let too_big = vec![0u8; ARG_MAX_INPUT + 1];
    let r = router.handle(bin_req("save_lap", &sig, &too_big), &state);
    c.ok("bin 400 over ARG_MAX_INPUT", r.status == 400 && decode_binary_err(&r.body) == Some((wire::ERR_TRANSPORT, Vec::new())));

    // 415 Unsupported Media Type.
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "text/plain")
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(&arg_blob),
        &state,
    );
    c.eq("415 text/plain", &status_body(&r), "415 {\"err\":\"bad_request\"}");
    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "text/plain")
            .with_header("Accept", RECORD_CONTENT_TYPE)
            .with_header("X-Cascabel-Sig", &sig)
            .with_body(&arg_blob),
        &state,
    );
    c.ok(
        "415 with binary Accept",
        r.status == 415
            && r.header_value(HeaderName::ContentType) == Some(ERROR_CONTENT_TYPE.to_string())
            && decode_binary_err(&r.body) == Some((wire::ERR_TRANSPORT, Vec::new())),
    );
}

fn shapes(c: &mut Checks) {
    let router = demo_router();
    let state = RwLock::new(Laps { laps: Vec::new() });
    let sig = sig_of_read(&echo());
    let ok = "{\"n\":-5,\"b\":true,\"s\":\"h\\u00e9\",\"xs\":[0,9,3],\"ss\":[\"abc\",\"\"]}";
    let r = router.handle(call_req("echo", &sig, ok), &state);
    c.eq("echo every type", &status_body(&r), "200 {\"ok\":{\"n\":-5,\"b\":true,\"s\":\"hé\",\"xs\":[0,9,3],\"ss\":[\"abc\",\"\"]}}");
    let r = router.handle(call_req("echo", &sig, "{\"ss\":[],\"xs\":[],\"s\":\"\",\"b\":false,\"n\":0}"), &state);
    c.eq("any key order", &status_body(&r), "200 {\"ok\":{\"n\":0,\"b\":false,\"s\":\"\",\"xs\":[],\"ss\":[]}}");
    let r = router.handle(call_req("echo", &sig, "[1]"), &state);
    c.eq("not an object", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"\",\"wrong_type\",\"wrong_type\"]]}");
    let r = router.handle(call_req("echo", &sig, "{\"zz\":1,\"n\":\"1\",\"b\":1,\"xs\":[1.5],\"ss\":[1]}"), &state);
    c.eq(
        "every issue, unknown first",
        &status_body(&r),
        "422 {\"err\":\"invalid\",\"issues\":[[\"zz\",\"unknown_field\",\"unknown_field\"],[\"n\",\"wrong_type\",\"wrong_type\"],[\"b\",\"wrong_type\",\"wrong_type\"],[\"s\",\"required\",\"required\"],[\"xs\",\"wrong_type\",\"wrong_type\"],[\"ss\",\"wrong_type\",\"wrong_type\"]]}",
    );
    let r = router.handle(call_req("echo", &sig, "{\"n\":6,\"b\":true,\"s\":\"hééé\",\"xs\":[1,2,3,4],\"ss\":[\"abcd\"]}"), &state);
    c.eq(
        "bounds",
        &status_body(&r),
        "422 {\"err\":\"invalid\",\"issues\":[[\"n\",\"too_large\",\"too_large\"],[\"s\",\"too_long\",\"too_long\"],[\"xs\",\"too_many\",\"too_many\"],[\"ss\",\"too_long\",\"too_long\"]]}",
    );
    let r = router.handle(call_req("echo", &sig, "{\"n\":-6,\"b\":null,\"s\":\"\",\"xs\":[10],\"ss\":[\"a\",\"b\",\"c\"]}"), &state);
    c.eq("types before bounds", &status_body(&r), "422 {\"err\":\"invalid\",\"issues\":[[\"b\",\"wrong_type\",\"wrong_type\"]]}");
    let r = router.handle(call_req("echo", &sig, "{\"n\":-6,\"b\":true,\"s\":\"\",\"xs\":[10],\"ss\":[\"a\",\"b\",\"c\"]}"), &state);
    c.eq(
        "bounds 2",
        &status_body(&r),
        "422 {\"err\":\"invalid\",\"issues\":[[\"n\",\"too_small\",\"too_small\"],[\"xs\",\"too_large\",\"too_large\"],[\"ss\",\"too_many\",\"too_many\"]]}",
    );
    let r = router.handle(call_req("echo", &sig, "{\"n\":-0,\"b\":true,\"s\":\"<&>\",\"xs\":[],\"ss\":[\"\\n\"]}"), &state);
    c.eq(
        "escaping, -0",
        &status_body(&r),
        "200 {\"ok\":{\"n\":0,\"b\":true,\"s\":\"\\u003C\\u0026\\u003E\",\"xs\":[],\"ss\":[\"\\n\"]}}",
    );
    let r = router.handle(call_req("echo", &sig, "{\"\\u0000\\\"\":1,\"n\":0,\"b\":true,\"s\":\"\",\"xs\":[],\"ss\":[]}"), &state);
    c.eq(
        "escaped unknown key",
        &status_body(&r),
        "422 {\"err\":\"invalid\",\"issues\":[[\"\\u0000\\\"\",\"unknown_field\",\"unknown_field\"]]}",
    );
}

fn events(c: &mut Checks) {
    let mut config = default_push_config();
    config.max_subscribers = 3;
    let router = demo_router_with(config);
    let state = RwLock::new(Laps { laps: Vec::new() });
    let epoch = router.hub().epoch();
    let sig = sig_of_write(&save_lap());

    // No cursor: 200, the SSE head, `retry`, then a resync at the head.
    let r = router.handle(events_req(&format!("ch={}", LAPS_KEY)), &state);
    c.ok("stream 200", r.status == 200 && has_subscription(&r));
    c.ok(
        "stream content type",
        r.header_value(HeaderName::ContentType) == Some("text/event-stream".to_string())
            && r.header_value(HeaderName::CacheControl) == Some("no-store".to_string()),
    );
    let head = s(&r.stream_head());
    c.ok(
        "stream head",
        head.starts_with("HTTP/1.1 200 OK\r\n")
            && head.contains("X-Content-Type-Options: nosniff\r\n")
            && head.ends_with("Connection: close\r\n\r\n")
            && !head.contains("Content-Length"),
    );
    c.eq("preamble", &preamble(&r), "retry: 2000\n\n");
    c.eq("no cursor: resync", &deliveries(&r).join("|"), &format!("id: {}.0\nevent: resync\ndata: 1\n\n", epoch));
    c.ok("one subscriber", router.hub().stats().subscribers == 1);
    // A write while it listens.
    let w = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":100}"), &state);
    c.ok("write 200", w.status == 200);
    c.eq("live event", &deliveries(&r).join("|"), &data_frame(epoch, 1, "laps", "{\"count\":1}"));
    let cloned = r.clone();
    drop(r);
    c.ok("a clone keeps the subscription", router.hub().stats().subscribers == 1);
    drop(cloned);
    c.ok("drop unsubscribes", router.hub().stats().subscribers == 0);
    // A page's cursor replays exactly the writes after its render.
    let page = router.handle(Request::new(Method::Get, "/"), &state);
    let cursor = format!("{}.1", epoch);
    c.ok("page carries cursor", s(&page.body).contains(&format!("cursor {} ", cursor)));
    let _ = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":200}"), &state);
    let _ = router.handle(call_req("save_lap", &sig, "{\"elapsed_ms\":300}"), &state);
    let r = router.handle(events_req(&format!("ch={}&since={}", LAPS_KEY, cursor)), &state);
    c.eq(
        "replay since",
        &deliveries(&r).join(""),
        &format!("{}{}", data_frame(epoch, 2, "laps", "{\"count\":2}"), data_frame(epoch, 3, "laps", "{\"count\":3}")),
    );
    drop(r);
    let r = router.handle(
        events_req(&format!("ch={}&since={}.1", LAPS_KEY, epoch)).with_header("Last-Event-ID", &format!("{}.2", epoch)),
        &state,
    );
    c.eq("Last-Event-ID wins", &deliveries(&r).join(""), &data_frame(epoch, 3, "laps", "{\"count\":3}"));
    drop(r);
    let r = router.handle(events_req(&format!("ch={}&since={}.3", LAPS_KEY, epoch)), &state);
    c.ok("up to date: nothing", deliveries(&r).len() == 0 && has_subscription(&r));
    let resyncs = [
        ("other epoch", format!("{}.1", epoch + 1)),
        ("ahead", format!("{}.9", epoch)),
        ("garbage", "x".to_string()),
    ];
    for (name, since) in resyncs.iter() {
        let r2 = router.handle(events_req(&format!("ch={}&since={}", LAPS_KEY, since)), &state);
        c.eq(name, &deliveries(&r2).join(""), &format!("id: {}.3\nevent: resync\ndata: 1\n\n", epoch));
    }
    // In-band refusals.
    let r2 = router.handle(events_req("ch=laps.0000000000000000"), &state);
    c.ok(
        "hash mismatch: stale",
        r2.status == 200 && !has_subscription(&r2) && preamble(&r2) == "retry: 2000\n\nevent: stale\ndata: 1\n\n",
    );
    let r2 = router.handle(events_req("ch=nope.975604f5868c7ef3"), &state);
    c.ok("unknown channel: stale", preamble(&r2) == "retry: 2000\n\nevent: stale\ndata: 1\n\n" && !has_subscription(&r2));
    let r2 = router.handle(events_req("ch=laps"), &state);
    c.ok("no hash: stale", preamble(&r2) == "retry: 2000\n\nevent: stale\ndata: 1\n\n");
    let r2 = router.handle(events_req(&format!("ch={}&ch={}", LAPS_KEY, s(&secret().sig().key()))), &state);
    c.ok("allow Err: denied", preamble(&r2) == "retry: 2000\n\nevent: denied\ndata: 1\n\n" && !has_subscription(&r2));
    let r2 = router.handle(events_req(&format!("ch={}", LAPS_KEY)).with_header("Origin", "http://evil.test"), &state);
    c.ok("cross-origin stream: 403", r2.status == 403 && r2.stream.is_none());
    let r2 = router.handle(events_req(&format!("ch={}", LAPS_KEY)).with_header("Sec-Fetch-Site", "cross-site"), &state);
    c.ok("cross-site stream: 403", r2.status == 403 && r2.stream.is_none());
    let r2 = router.handle(events_req(""), &state);
    c.ok("no ch: 400", r2.status == 400);
    let mut many = String::new();
    let mut i = 0;
    while i < 17 {
        if i > 0 {
            many.push('&');
        }
        many.push_str("ch=");
        many.push_str(LAPS_KEY);
        i += 1;
    }
    let r2 = router.handle(events_req(&many), &state);
    c.ok("17 ch: 400", r2.status == 400);
    let r2 = router.handle(Request::new(Method::Post, &format!("/_cascabel/events?ch={}", LAPS_KEY)), &state);
    c.ok("POST events: 405", r2.status == 405);
    // Capacity 3: `r` holds one; two more fit, the fourth gets 503.
    let a = router.handle(events_req(&format!("ch={}", LAPS_KEY)), &state);
    let b = router.handle(events_req(&format!("ch={}", LAPS_KEY)), &state);
    let full = router.handle(events_req(&format!("ch={}", LAPS_KEY)), &state);
    c.ok("full: 503", has_subscription(&a) && has_subscription(&b) && full.status == 503 && full.stream.is_none());
    drop(a);
    let again = router.handle(events_req(&format!("ch={}", LAPS_KEY)), &state);
    c.ok("after a drop: 200", has_subscription(&again));
    drop(again);
    drop(b);
    drop(r);
    c.ok("all dropped", router.hub().stats().subscribers == 0);
    // A router without channels has no events route.
    let plain: Router<Laps> = Router::public().public_page("/", home).build().expect("plain router");
    let r2 = plain.handle(events_req(&format!("ch={}", LAPS_KEY)), &state);
    c.ok("no channel, no route", r2.status == 404);
}

fn hex_of_i64(n: i64) -> String {
    let mut out = Vec::new();
    wire::push_hex_bytes(&mut out, &n.to_le_bytes());
    s(&out)
}

fn events_hex(c: &mut Checks) {
    let router = demo_router();
    let state = RwLock::new(Laps { laps: Vec::new() });
    let epoch = router.hub().epoch();
    let sig = sig_of_write(&save_lap());

    // Invalid fmt -> 400.
    for bad in ["xml", "HEX", ""] {
        let r = router.handle(events_req(&format!("ch={}&fmt={}", LAPS_KEY, bad)), &state);
        c.ok(&format!("sse bad fmt={:?}: 400", bad), r.status == 400 && r.stream.is_none());
    }

    // Concurrent hex and json subscribers on the same router.
    let r_hex = router.handle(events_req(&format!("ch={}&fmt=hex", LAPS_KEY)), &state);
    let r_json = router.handle(events_req(&format!("ch={}&fmt=json", LAPS_KEY)), &state);
    c.ok("sse fmt=hex 200", r_hex.status == 200 && has_subscription(&r_hex));
    c.ok("sse fmt=json 200", r_json.status == 200 && has_subscription(&r_json));
    c.eq("sse hex initial resync", &deliveries(&r_hex).join(""), &format!("id: {}.0\nevent: resync\ndata: 1\n\n", epoch));
    c.eq("sse json initial resync", &deliveries(&r_json).join(""), &format!("id: {}.0\nevent: resync\ndata: 1\n\n", epoch));

    let _ = router.handle(bin_req("save_lap", &sig, &100i64.to_le_bytes()), &state);
    let _ = router.handle(bin_req("save_lap", &sig, &200i64.to_le_bytes()), &state);
    c.eq(
        "sse live hex frames",
        &deliveries(&r_hex).join(""),
        &format!(
            "{}{}",
            data_frame(epoch, 1, "laps", &hex_of_i64(1)),
            data_frame(epoch, 2, "laps", &hex_of_i64(2))
        ),
    );
    c.eq(
        "sse live json frames alongside hex",
        &deliveries(&r_json).join(""),
        &format!(
            "{}{}",
            data_frame(epoch, 1, "laps", "{\"count\":1}"),
            data_frame(epoch, 2, "laps", "{\"count\":2}")
        ),
    );
    drop(r_hex);
    drop(r_json);

    // Replay with since= and fmt=hex.
    let r_since = router.handle(events_req(&format!("ch={}&fmt=hex&since={}.0", LAPS_KEY, epoch)), &state);
    c.eq(
        "sse replay since with fmt=hex",
        &deliveries(&r_since).join(""),
        &format!(
            "{}{}",
            data_frame(epoch, 1, "laps", &hex_of_i64(1)),
            data_frame(epoch, 2, "laps", &hex_of_i64(2))
        ),
    );
    drop(r_since);

    // Replay with Last-Event-ID and fmt=hex.
    let r_lei = router.handle(
        events_req(&format!("ch={}&fmt=hex&since={}.0", LAPS_KEY, epoch))
            .with_header("Last-Event-ID", &format!("{}.1", epoch)),
        &state,
    );
    c.eq(
        "sse replay Last-Event-ID with fmt=hex",
        &deliveries(&r_lei).join(""),
        &data_frame(epoch, 2, "laps", &hex_of_i64(2)),
    );
    drop(r_lei);
}

fn frames(sub: &crate::push::Subscription) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(d) = sub.try_next() {
        out.push(match d {
            Delivery::Frame(b) => s(&b),
            Delivery::Resync(k) => format!("resync {}", k.text()),
            Delivery::Idle(k) => format!("idle {}", k.text()),
        });
    }
    out
}

fn frames_of(sub: &Option<crate::push::Subscription>, sep: &str) -> String {
    match sub {
        Some(sub) => frames(sub).join(sep),
        None => "none".to_string(),
    }
}

fn ev(n: u64) -> Vec<u8> {
    format!("{{\"n\":{}}}", n).into_bytes()
}

fn ev_hex(n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    wire::push_hex_bytes(&mut out, &n.to_le_bytes());
    out
}

fn hub(c: &mut Checks) {
    let chans = vec![laps().sig().clone(), secret().sig().clone()];
    let mut config = default_push_config();
    config.replay_events = 4;
    config.queue_events = 3;
    config.max_subscribers = 2;
    let hub = Hub::new(chans.clone(), config, 77);
    c.ok("fresh cursor", hub.cursor() == Cursor { epoch: 77, seq: 0 });
    let mut i = 1;
    while i <= 6 {
        hub.publish_all(vec![(0, ev(i), ev_hex(i))]);
        i += 1;
    }
    // The ring holds 3..6.
    let sub = hub.subscribe(&[0], Some(Cursor { epoch: 77, seq: 3 }));
    let want = format!(
        "{}{}{}",
        data_frame(77, 4, "laps", "{\"n\":4}"),
        data_frame(77, 5, "laps", "{\"n\":5}"),
        data_frame(77, 6, "laps", "{\"n\":6}")
    );
    c.eq("replay 4..6", &frames_of(&sub, ""), &want);
    drop(sub);
    // seq 2: the next needed (3) is the oldest retained, but 4 missed > queue 3 → resync.
    let sub = hub.subscribe(&[0], Some(Cursor { epoch: 77, seq: 2 }));
    c.eq("more missed than the queue holds", &frames_of(&sub, ","), "resync 77.6");
    drop(sub);
    let mut wide = config;
    wide.queue_events = 10;
    let hub_w = Hub::new(chans.clone(), wide, 77);
    let mut i = 1;
    while i <= 6 {
        hub_w.publish_all(vec![(0, ev(i), ev_hex(i))]);
        i += 1;
    }
    let sub = hub_w.subscribe(&[0], Some(Cursor { epoch: 77, seq: 2 }));
    c.ok("oldest retained edge: replays 3..6", match &sub {
        Some(s) => frames(s).len() == 4,
        None => false,
    });
    drop(sub);
    let sub = hub_w.subscribe(&[0], Some(Cursor { epoch: 77, seq: 1 }));
    c.eq("one older than the ring: resync", &frames_of(&sub, ","), "resync 77.6");
    drop(sub);
    let sub = hub.subscribe(&[0], Some(Cursor { epoch: 78, seq: 5 }));
    c.eq("other epoch", &frames_of(&sub, ","), "resync 77.6");
    drop(sub);
    let sub = hub.subscribe(&[0], Some(Cursor { epoch: 77, seq: 7 }));
    c.eq("ahead of head", &frames_of(&sub, ","), "resync 77.6");
    drop(sub);
    let sub = hub.subscribe(&[0], Some(Cursor { epoch: 77, seq: 6 }));
    c.eq("at head", &frames_of(&sub, ","), "");
    drop(sub);
    // Channel filter: events on channel 1 are not replayed to a channel-0 listener.
    hub.publish_all(vec![(1, ev(7), ev_hex(7)), (0, ev(8), ev_hex(8)), (1, ev(9), ev_hex(9))]);
    let sub = hub.subscribe(&[0], Some(Cursor { epoch: 77, seq: 6 }));
    c.eq("filtered replay", &frames_of(&sub, ""), &data_frame(77, 8, "laps", "{\"n\":8}"));
    match &sub {
        Some(s) => {
            let d = s.next(5);
            c.ok("idle at head", match d {
                Delivery::Idle(k) => k == Cursor { epoch: 77, seq: 9 },
                _ => false,
            });
        }
        None => c.ok("subscribe", false),
    }
    // Capacity 2.
    let other = hub.subscribe(&[1], None);
    let third = hub.subscribe(&[1], None);
    c.ok("max_subscribers", other.is_some() && third.is_none());
    c.eq("no cursor: resync", &frames_of(&other, ","), "resync 77.9");
    // Lag: queue 3, five events unread → cleared, resync, then live again.
    let mut i = 10;
    while i <= 14 {
        hub.publish_all(vec![(0, ev(i), ev_hex(i))]);
        i += 1;
    }
    c.eq("lag", &frames_of(&sub, "|"), &format!("resync 77.13|{}", data_frame(77, 14, "laps", "{\"n\":14}")));
    hub.publish_all(vec![(0, ev(15), ev_hex(15))]);
    c.eq("live after lag", &frames_of(&sub, "|"), &data_frame(77, 15, "laps", "{\"n\":15}"));
    let stats = hub.stats();
    c.ok("stats", stats.subscribers == 2 && stats.head == 15 && stats.published == 15 && stats.lagged == 1);
    // A channel-1 listener got none of the channel-0 events but its heartbeat moved.
    match &other {
        Some(o) => c.ok("quiet channel: heartbeat at head", match o.next(5) {
            Delivery::Idle(k) => k.seq == 15,
            _ => false,
        }),
        None => c.ok("subscribe", false),
    }
    drop(sub);
    drop(other);
    c.ok("stats after drops", hub.stats().subscribers == 0);
    // An unsubscribe by id.
    let sub = hub.subscribe(&[0], None);
    if let Some(s) = &sub {
        hub.unsubscribe(s.id());
    }
    c.ok("unsubscribe by id", hub.stats().subscribers == 0);
    drop(sub);
    // The ring's byte cap.
    let mut small = default_push_config();
    small.replay_bytes = 100;
    let hub2 = Hub::new(chans, small, 5);
    let mut i = 1;
    while i <= 5 {
        hub2.publish_all(vec![(0, ev(i), ev_hex(i))]);
        i += 1;
    }
    let frame_len = data_frame(5, 5, "laps", "{\"n\":5}").len() + data_frame(5, 5, "laps", "0500000000000000").len();
    let keep = 100 / frame_len;
    let since = 5 - keep as u64;
    let sub = hub2.subscribe(&[0], Some(Cursor { epoch: 5, seq: since }));
    c.ok("byte cap keeps the newest", keep >= 1 && match &sub {
        Some(s) => frames(s).len() == keep,
        None => false,
    });
    let sub2 = hub2.subscribe(&[0], Some(Cursor { epoch: 5, seq: since - 1 }));
    c.eq("byte cap: older resyncs", &frames_of(&sub2, ","), "resync 5.5");
    // The Outbox refuses an unregistered channel, a non-conforming value, a big event,
    // and a 65th pending event.
    let router = demo_router();
    let mut out = Outbox::new(router.hub().clone());
    let stranger: Channel<i64> = Channel::new("laps", codec::int("count", 0, 5));
    c.ok("publish: other hash refused", out.publish(&stranger, &1).is_err());
    c.ok("publish: non-conforming refused", out.publish(&laps(), &-1).is_err() && out.len() == 0);
    let big: Channel<String> = Channel::new("big", codec::text("t", 65536));
    let mut config = default_push_config();
    config.max_event_bytes = 16;
    let r2: Router<Laps> = Router::public().public_channel(&big, allow_all).push_config(config).build().expect("r2 router");
    let mut out2 = Outbox::new(r2.hub().clone());
    c.ok("publish: small ok", out2.publish(&big, &"abc".to_string()).is_ok());
    c.ok("publish: over max_event_bytes", out2.publish(&big, &"abcdefghijkl".to_string()).is_err());
    let mut n = 0;
    let mut ok = true;
    while n < 63 {
        ok = ok && out2.publish(&big, &"a".to_string()).is_ok();
        n += 1;
    }
    c.ok("publish: 64 pending", ok && out2.len() == 64 && out2.publish(&big, &"a".to_string()).is_err());
}

/// 8 writer threads through `router.handle` (save_lap) with a reader draining the event
/// stream concurrently, then 8 threads straight into the hub. Checks: sequence numbers
/// 1..N in order with no gap; through the router the `count` in event order is exactly
/// 1..N (sequencing under the write lock = commit order); per hub thread, its own
/// counter increases.
pub fn hub_threads() -> Vec<String> {
    let mut failures = Vec::new();
    let mut config = default_push_config();
    config.queue_events = 100000;
    let router = Arc::new(demo_router_with(config));
    let state = Arc::new(RwLock::new(Laps { laps: Vec::new() }));
    let epoch = router.hub().epoch();
    let r = router.handle(events_req(&format!("ch={}", LAPS_KEY)), &state);
    let per: i64 = 200;
    let reader_stream = match &r.stream {
        Some(events) => events.clone(),
        None => {
            failures.push("no stream".to_string());
            return failures;
        }
    };
    let reader = std::thread::spawn(move || {
        let mut seen: Vec<String> = Vec::new();
        if let Some(sub) = &reader_stream.subscription {
            while seen.len() < 8 * 200 + 1 {
                match sub.next(2000) {
                    Delivery::Idle(_) => break,
                    d => seen.push(s(&sse::delivery_bytes(&d))),
                }
            }
        }
        seen
    });
    let mut handles = Vec::new();
    let mut t: i64 = 0;
    while t < 8 {
        let router = router.clone();
        let state = state.clone();
        handles.push(std::thread::spawn(move || {
            let sig = s(save_lap().sig().hash());
            let mut bad = 0;
            let mut i: i64 = 0;
            while i < per {
                let body = format!("{{\"elapsed_ms\":{}}}", 1000 + t * 1000 + i);
                let r = router.handle(call_req("save_lap", &sig, &body), &state);
                if r.status != 200 {
                    bad += 1;
                }
                i += 1;
            }
            bad
        }));
        t += 1;
    }
    let mut bad_total = 0;
    for h in handles.into_iter() {
        match h.join() {
            Ok(bad) => bad_total += bad,
            Err(_) => failures.push("thread panicked".to_string()),
        }
    }
    if bad_total != 0 {
        failures.push(format!("{} calls failed", bad_total));
    }
    let seen = match reader.join() {
        Ok(seen) => seen,
        Err(_) => Vec::new(),
    };
    let total = 8 * per as usize;
    if seen.len() != total + 1 {
        failures.push(format!("reader saw {} deliveries, want {}", seen.len(), total + 1));
    }
    let mut k = 1;
    while k < seen.len() {
        let want = data_frame(epoch, k as u64, "laps", &format!("{{\"count\":{}}}", k));
        if seen[k] != want {
            failures.push(format!("router order: delivery {} is {:?}", k, seen[k]));
            break;
        }
        k += 1;
    }
    // Straight into the hub: 8 threads × 500 events, in batches of 1 to 3.
    let hub = Arc::new(Hub::new(vec![laps().sig().clone()], config, 9));
    let sub = hub.subscribe(&[0], Some(Cursor { epoch: 9, seq: 0 }));
    let mut handles = Vec::new();
    let mut t = 0;
    while t < 8 {
        let hub = hub.clone();
        handles.push(std::thread::spawn(move || {
            let mut i = 0;
            while i < 500 {
                let mut batch = Vec::new();
                let size = 1 + (i % 3);
                let mut b = 0;
                while b < size && i < 500 {
                    batch.push((0, format!("{{\"t\":{},\"i\":{}}}", t, i).into_bytes(), vec![]));
                    i += 1;
                    b += 1;
                }
                hub.publish_all(batch);
            }
        }));
        t += 1;
    }
    for h in handles.into_iter() {
        if h.join().is_err() {
            failures.push("hub thread panicked".to_string());
        }
    }
    let mut last: Vec<i64> = vec![-1, -1, -1, -1, -1, -1, -1, -1];
    let mut seq: u64 = 0;
    if let Some(sub) = &sub {
        while let Some(d) = sub.try_next() {
            let text = match d {
                Delivery::Frame(b) => s(&b),
                _ => {
                    failures.push("hub: unexpected resync/idle".to_string());
                    break;
                }
            };
            seq += 1;
            let prefix = format!("id: 9.{}\nevent: c-laps\ndata: {{\"t\":", seq);
            if !text.starts_with(&prefix) {
                failures.push(format!("hub: frame {} out of order: {:?}", seq, text));
                break;
            }
            let rest = &text[prefix.len()..];
            let t: usize = match rest.split(',').next().and_then(|x| x.parse().ok()) {
                Some(t) => t,
                None => 99,
            };
            let i: i64 = match rest.split("\"i\":").nth(1).and_then(|x| x.split('}').next()).and_then(|x| x.parse().ok()) {
                Some(i) => i,
                None => -1,
            };
            if t >= 8 || i != last[t] + 1 {
                failures.push(format!("hub: thread order broken at {:?}", text));
                break;
            }
            last[t] = i;
        }
    }
    if seq != 4000 {
        failures.push(format!("hub: {} frames, want 4000", seq));
    }
    if failures.len() == 0 {
        println!(
            "hub-threads: {} save_lap calls from 8 threads, events 1..{} seen in commit order by a concurrent reader; 4000 hub events from 8 threads in one gap-free order, per-thread order kept",
            total, total
        );
    }
    drop(r);
    failures
}

fn secure_default(c: &mut Checks) {
    use crate::access::{Access, Guard, PolicyDecl, SessionConfig, Who};
    use crate::pure::Href;
    use cascabel_authz::{Allowed, Hmac};

    fn guarded_home(_cx: &Cx, _state: &Laps, _allowed: &Allowed) -> Result<Html, Error> {
        Ok(text("ok"))
    }
    // Router::public() refuses guarded registrations at build().
    let bad = Router::<Laps>::public().page_for("/", Guard::new("card", "view"), guarded_home).build();
    c.ok("Router::public refuses page_for at build", bad.is_err());

    // page_wasm_for redirects 303 to login when unauthenticated, and serves WASM_HTML_CSP when allowed.
    let policy = PolicyDecl::new().roles(&["member"]).resource("card", &["view"]).allow("card", "view", Who::Member);
    let key = Hmac::new(b"test_key_32_bytes_for_wasm_page!");
    let login_href = Href::parse(b"/login").expect("href");
    let access = Access::new(policy, SessionConfig::new(key, 60).login_page(login_href)).expect("access");
    fn do_login(cx: &Cx, _s: &Laps) -> Result<Response, Error> {
        let cookie = cx.start_session(1, 1, "member")?;
        Ok(Response::plain_text("ok").with_session(cookie))
    }
    let router = Router::<Laps>::secure(access)
        .public_post_read("/login", do_login)
        .page_wasm_for("/", Guard::new("card", "view"), guarded_home)
        .build()
        .expect("wasm secure router");
    let state = RwLock::new(Laps { laps: Vec::new() });
    let anon = router.handle(Request::new(Method::Get, "/"), &state);
    c.ok("page_wasm_for anon: 303 /login", anon.status == 303 && anon.header_value(HeaderName::Location).as_deref() == Some("/login"));
    let login = router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let cookie = login.set_cookie().and_then(|v| v.split(';').next().map(|s| s.to_string())).unwrap_or_default();
    let authed = router.handle(Request::new(Method::Get, "/").with_header("Cookie", &cookie), &state);
    c.ok(
        "page_wasm_for authed: 200 WASM_HTML_CSP",
        authed.status == 200 && authed.header_value(HeaderName::ContentSecurityPolicy).as_deref() == Some(crate::http::WASM_HTML_CSP),
    );
    c.ok(
        "Router::secure with secure cookies emits HSTS by default",
        authed.header_named("strict-transport-security").as_deref() == Some("max-age=63072000; includeSubDomains"),
    );

    // HSTS suppressed when dangerously_disable_hsts() or dangerously_insecure_cookies() is used.
    let policy2 = || PolicyDecl::new().roles(&["member"]).resource("card", &["view", "create"]).allow("card", "view", Who::Member).allow("card", "create", Who::Member);
    let key2 = || Hmac::new(b"test_key_32_bytes_for_csrf_page!");
    let access_insecure = Access::new(policy2(), SessionConfig::new(key2(), 60).dangerously_insecure_cookies()).expect("access_insecure");
    let r_insecure = Router::<Laps>::secure(access_insecure)
        .public_page("/login", |_, _| Ok(text("login")))
        .build()
        .expect("r_insecure");
    c.ok(
        "dangerously_insecure_cookies suppresses HSTS by default",
        r_insecure.handle(Request::new(Method::Get, "/login"), &state).header_named("strict-transport-security").is_none(),
    );

    let access_sec_no_hsts = Access::new(policy2(), SessionConfig::new(key2(), 60)).expect("access_sec_no_hsts");
    let r_no_hsts = Router::<Laps>::secure(access_sec_no_hsts)
        .dangerously_disable_hsts()
        .public_page("/login", |_, _| Ok(text("login")))
        .build()
        .expect("r_no_hsts");
    c.ok(
        "dangerously_disable_hsts suppresses HSTS even with secure cookies",
        r_no_hsts.handle(Request::new(Method::Get, "/login"), &state).header_named("strict-transport-security").is_none(),
    );

    let access_sec = Access::new(policy2(), SessionConfig::new(key2(), 60)).expect("access_sec");

    // Session-bound CSRF token, on by default: the router puts it in every POST form of a
    // session page, and refuses a write from a session without it.
    fn form_page(_cx: &Cx, _s: &Laps, _a: &Allowed) -> Result<Html, Error> {
        let form = crate::view::post_form(&crate::view::href("/create"), vec![crate::view::submit("Go")]);
        Ok(form)
    }
    fn form_post(cx: &Cx, _s: &mut Laps, _a: &Allowed, _out: &mut crate::push::Outbox) -> Result<Response, Error> {
        let f = cx.form()?;
        if f.get_named("_csrf").is_some() {
            return Err(Error::bad_request("the handler saw the token"));
        }
        Ok(Response::see_other(&crate::view::href("/")))
    }
    let csrf_router = Router::<Laps>::secure(access_sec)
        .public_post_read("/login", do_login)
        .page_for("/", Guard::new("card", "view"), form_page)
        .post_for("/create", Guard::new("card", "create"), form_post)
        .build()
        .expect("csrf_router");
    let login_a = csrf_router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let cookie_a = login_a.set_cookie().and_then(|v| v.split(';').next().map(|s| s.to_string())).unwrap_or_default();
    let login_b = csrf_router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let cookie_b = login_b.set_cookie().and_then(|v| v.split(';').next().map(|s| s.to_string())).unwrap_or_default();

    let page_a = csrf_router.handle(Request::new(Method::Get, "/").with_header("Host", "localhost").with_header("Cookie", &cookie_a), &state);
    let body_a = String::from_utf8_lossy(&page_a.body).to_string();
    let marker = "name=\"_csrf\" value=\"";
    let token_a = body_a
        .split_once(marker)
        .and_then(|(_, rest)| rest.split_once('"').map(|(tok, _)| tok.to_string()))
        .unwrap_or_default();
    c.ok("the router inserts a non-empty hidden _csrf token into the POST form", token_a.len() == 64);

    let ok_post = csrf_router.handle(
        Request::new(Method::Post, "/create")
            .with_header("Host", "localhost")
            .with_header("Cookie", &cookie_a)
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(format!("_csrf={}", token_a).as_bytes()),
        &state,
    );
    c.ok("valid session-bound CSRF token accepted (303)", ok_post.status == 303);

    let missing_post = csrf_router.handle(
        Request::new(Method::Post, "/create")
            .with_header("Host", "localhost")
            .with_header("Cookie", &cookie_a)
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(b"note=hello"),
        &state,
    );
    c.ok("missing CSRF token refused (403)", missing_post.status == 403);

    let forged_post = csrf_router.handle(
        Request::new(Method::Post, "/create")
            .with_header("Host", "localhost")
            .with_header("Cookie", &cookie_a)
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(b"_csrf=0000000000000000000000000000000000000000000000000000000000000000"),
        &state,
    );
    c.ok("forged CSRF token refused (403)", forged_post.status == 403);

    let cross_session_post = csrf_router.handle(
        Request::new(Method::Post, "/create")
            .with_header("Host", "localhost")
            .with_header("Cookie", &cookie_b)
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(format!("_csrf={}", token_a).as_bytes()),
        &state,
    );
    c.ok("another session's CSRF token refused (403)", cross_session_post.status == 403);
}

fn accept_negotiation(c: &mut Checks) {
    let router = demo_router();
    let state = RwLock::new(Laps { laps: Vec::new() });
    let sig = sig_of_write(&save_lap());
    let arg_blob = 123i64.to_le_bytes().to_vec();

    let is_bin_err = |r: &Response| {
        r.header_value(HeaderName::ContentType).as_deref() == Some(ERROR_CONTENT_TYPE)
            && r.header_value(HeaderName::Vary).is_none()
    };
    let is_json_err = |r: &Response| {
        r.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && r.header_value(HeaderName::Vary).is_none()
    };

    let rpc_req = |sig_hdr: &str, ct: &str, accepts: &[&str], origin: Option<&str>, body: &[u8]| {
        let mut req = Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Content-Type", ct)
            .with_header("X-Cascabel-Sig", sig_hdr)
            .with_body(body);
        for a in accepts.iter() {
            req.headers.push(("Accept".to_string(), a.to_string()));
        }
        if let Some(o) = origin {
            req = req.with_header("Origin", o);
        }
        req
    };

    // Valid RPC replies stay tied to request Content-Type (ignoring Accept).
    let r = router.handle(rpc_req(&sig, RECORD_CONTENT_TYPE, &["application/json"], None, &arg_blob), &state);
    c.ok(
        "valid binary RPC ignores Accept: application/json",
        r.status == 200
            && r.header_value(HeaderName::ContentType).as_deref() == Some(RECORD_CONTENT_TYPE)
            && matches!(wire::record_from_blob(save_lap().sig().result(), &r.body), Ok(rec) if rec.int(0) == 1),
    );
    let r = router.handle(rpc_req(&sig, "application/json", &[RECORD_CONTENT_TYPE], None, b"{\"elapsed_ms\":45}"), &state);
    c.ok(
        "valid JSON RPC ignores Accept: record",
        r.status == 200
            && r.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && s(&r.body) == "{\"ok\":{\"count\":2}}",
    );

    // Pre-body 409 stale and 415 unsupported media type across Accept edge cases.
    let stale_cases: &[(&str, &[&str], bool)] = &[
        ("absent", &[], false),
        ("empty", &[""], false),
        ("comma-only", &[", ,"], false),
        ("record", &[RECORD_CONTENT_TYPE], true),
        ("record+wildcard", &["application/vnd.cascabel.record, */*"], true),
        ("q0-record-first", &["application/vnd.cascabel.record;q=0, */*;q=1"], false),
        ("q0-record-second", &["*/*;q=1, application/vnd.cascabel.record;q=0"], false),
        ("q0-json-first", &["application/json;q=0, */*;q=1"], true),
        ("q0-json-second", &["*/*;q=1, application/json;q=0"], true),
        ("unequal-q-record", &["application/json;q=0.5, application/vnd.cascabel.record;q=0.9"], true),
        ("unequal-q-json", &["application/json;q=0.9, application/vnd.cascabel.record;q=0.5"], false),
        ("tie-json-first", &["application/json;q=0.8, application/vnd.cascabel.record;q=0.8"], false),
        ("multi-lines-record", &["text/plain", RECORD_CONTENT_TYPE], true),
        ("multi-lines-q0", &["application/vnd.cascabel.record;q=0", "*/*;q=1"], false),
        ("unsupported-param", &["application/vnd.cascabel.record; ext=1"], false),
        ("malformed", &["application / vnd.cascabel.record"], false),
        ("browser-firefox", &["text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"], false),
        // NOTE: Chrome's `application/signed-exchange;v=b3;q=0.7` hits `Err(UnsupportedParameter)`
        // in strict `shed_media_type::Accept::parse` and passes via safe JSON fallback, NOT by matching.
        ("browser-chrome", &["text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7"], false),
        ("record-plus-chrome-v-b3", &["application/vnd.cascabel.record, application/signed-exchange;v=b3;q=0.7"], false),
    ];
    for (label, accepts, want_bin) in stale_cases.iter() {
        let r409 = router.handle(rpc_req("0000000000000000", "text/plain", accepts, None, &[]), &state);
        c.ok(
            &format!("rpc 409 stale Accept {}", label),
            r409.status == 409
                && r409.header_named(STALE_HEADER).as_deref() == Some("1")
                && if *want_bin { is_bin_err(&r409) } else { is_json_err(&r409) },
        );
        let r415 = router.handle(rpc_req(&sig, "text/plain", accepts, None, &arg_blob), &state);
        c.ok(
            &format!("rpc 415 Accept {}", label),
            r415.status == 415 && if *want_bin { is_bin_err(&r415) } else { is_json_err(&r415) },
        );
    }

    // Aggregate byte cap (> 4096) across multiple Accept lines -> JSON fallback on RPC 409/415.
    let mut part1 = String::new();
    while part1.len() < 2048 {
        if !part1.is_empty() { part1.push_str(", "); }
        part1.push_str("a/b");
    }
    let part2 = format!("{}, {}", "c/d, ".repeat(410), RECORD_CONTENT_TYPE);
    let r = router.handle(rpc_req("0000000000000000", "text/plain", &[&part1, &part2], None, &[]), &state);
    c.ok("rpc 409 multi-Accept > 4096 -> JSON fallback", r.status == 409 && is_json_err(&r));
    let r = router.handle(rpc_req(&sig, "text/plain", &[&part1, &part2], None, &arg_blob), &state);
    c.ok("rpc 415 multi-Accept > 4096 -> JSON fallback", r.status == 415 && is_json_err(&r));

    // Aggregate range cap (> 64) across multiple Accept lines -> JSON fallback on RPC 409/415.
    let mut r1 = Vec::new();
    let mut r2 = Vec::new();
    for i in 0..35 {
        r1.push(format!("a/x{}", i));
        r2.push(format!("b/y{}", i));
    }
    r2.push(RECORD_CONTENT_TYPE.to_string());
    let rs1 = r1.join(", ");
    let rs2 = r2.join(", ");
    let r = router.handle(rpc_req("0000000000000000", "text/plain", &[&rs1, &rs2], None, &[]), &state);
    c.ok("rpc 409 multi-Accept > 64 ranges -> JSON fallback", r.status == 409 && is_json_err(&r));
    let r = router.handle(rpc_req(&sig, "text/plain", &[&rs1, &rs2], None, &arg_blob), &state);
    c.ok("rpc 415 multi-Accept > 64 ranges -> JSON fallback", r.status == 415 && is_json_err(&r));

    // Pre-body 403 cross-origin.
    let r = router.handle(rpc_req(&sig, "text/plain", &["application/vnd.cascabel.record;q=0, */*;q=1"], Some("http://evil.test"), &[]), &state);
    c.ok("rpc 403 cross-origin q=0 record -> JSON", r.status == 403 && is_json_err(&r));
    let r = router.handle(rpc_req(&sig, "text/plain", &["application/json;q=0.5, application/vnd.cascabel.record;q=0.9"], Some("http://evil.test"), &[]), &state);
    c.ok("rpc 403 cross-origin unequal q -> binary", r.status == 403 && is_bin_err(&r));
    let r = router.handle(rpc_req(&sig, "text/plain", &["text/plain", RECORD_CONTENT_TYPE], Some("http://evil.test"), &[]), &state);
    c.ok("rpc 403 cross-origin multi-line -> binary", r.status == 403 && is_bin_err(&r));

    // Guarded RPC: 401 auth ordering (before 409 stale and 415) with Accept negotiation.
    use crate::access::{Access, Guard, PolicyDecl, SessionConfig, Who};
    use cascabel_authz::{Allowed, Hmac};
    use crate::pure::Href;
    fn guarded_save(_cx: &Cx, state: &mut Laps, elapsed: i64, _allowed: &Allowed, _out: &mut Outbox) -> Result<i64, ProcError> {
        state.laps.push(elapsed);
        Ok(state.laps.len() as i64)
    }
    fn rpc_login(cx: &Cx, _s: &Laps) -> Result<Response, Error> {
        let cookie = cx.start_session(1, 1, "member")?;
        Ok(Response::plain_text("ok").with_session(cookie))
    }
    let policy = PolicyDecl::new().roles(&["member"]).resource("lap", &["write"]).allow("lap", "write", Who::Member);
    let key = Hmac::new(b"test_key_32_bytes_for_rpc_accept");
    let login_href = Href::parse(b"/login").expect("href");
    let access = Access::new(policy, SessionConfig::new(key, 60).login_page(login_href)).expect("access");
    let sec_router = Router::<Laps>::secure(access)
        .public_post_read("/login", rpc_login)
        .procedure_mut_for(&save_lap(), Guard::new("lap", "write"), guarded_save)
        .build()
        .expect("secure rpc router");

    let r = sec_router.handle(rpc_req("0000000000000000", "text/plain", &[RECORD_CONTENT_TYPE], None, &[]), &state);
    c.ok("guarded rpc 401 before 409/415, binary Accept -> binary 401", r.status == 401 && is_bin_err(&r));
    let r = sec_router.handle(rpc_req("0000000000000000", "text/plain", &["application/vnd.cascabel.record;q=0, */*;q=1"], None, &[]), &state);
    c.ok("guarded rpc 401 before 409/415, q=0 record -> JSON 401", r.status == 401 && is_json_err(&r));
    let r = sec_router.handle(rpc_req(&sig, RECORD_CONTENT_TYPE, &["application/json"], None, &arg_blob), &state);
    c.ok("guarded rpc 401, binary Content-Type ignores Accept json -> binary 401", r.status == 401 && is_bin_err(&r));

    // 403 CSRF RPC refusal (authenticated session, missing X-Cascabel-Csrf) respects wants_binary_proc.
    let login = sec_router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let sess = login.set_cookie().and_then(|v| v.split(';').next().map(|s| s.to_string())).unwrap_or_default();
    let r = sec_router.handle(rpc_req(&sig, "text/plain", &[], None, &[]).with_header("Cookie", &sess), &state);
    c.ok("rpc 403 csrf absent Accept -> JSON 403", r.status == 403 && is_json_err(&r));
    let r = sec_router.handle(rpc_req(&sig, "text/plain", &[RECORD_CONTENT_TYPE], None, &[]).with_header("Cookie", &sess), &state);
    c.ok("rpc 403 csrf binary Accept -> binary 403", r.status == 403 && is_bin_err(&r));
    let r = sec_router.handle(rpc_req(&sig, "text/plain", &["application/vnd.cascabel.record;q=0, */*;q=1"], None, &[]).with_header("Cookie", &sess), &state);
    c.ok("rpc 403 csrf q=0 record -> JSON 403", r.status == 403 && is_json_err(&r));
    let r = sec_router.handle(rpc_req(&sig, "text/plain", &["application/json;q=0, */*;q=1"], None, &[]).with_header("Cookie", &sess), &state);
    c.ok("rpc 403 csrf q=0 json -> binary 403", r.status == 403 && is_bin_err(&r));
}

fn content_type_d2_d3_rpc(c: &mut Checks) {
    use crate::access::{Access, Guard, PolicyDecl, SessionConfig, Who};
    use crate::pure::Href;
    use cascabel_authz::{Allowed, Hmac};

    let name_codec = codec::record(codec::shape(&[("name", Bound::Str { max_bytes: 16 })]));
    let echo_name: ReadProc<Record, Record> = Procedure::read("echo_name", name_codec.clone(), name_codec);
    let echo_sig = s(echo_name.sig().hash());
    let save_sig = sig_of_write(&save_lap());

    fn guarded_save(_cx: &Cx, state: &mut Laps, elapsed: i64, _allowed: &Allowed, _out: &mut Outbox) -> Result<i64, ProcError> {
        state.laps.push(elapsed);
        Ok(state.laps.len() as i64)
    }

    let state = RwLock::new(Laps { laps: Vec::new() });
    let router = Router::<Laps>::public()
        .public_procedure_mut(&save_lap(), save_lap_handler)
        .public_procedure(&echo_name, echo_handler)
        .public_channel(&laps(), allow_all)
        .build()
        .expect("rpc d2/d3 router");

    let arg_blob = 45i64.to_le_bytes().to_vec();
    let is_json_err = |r: &Response, code: &str| {
        r.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && s(&r.body) == format!("{{\"err\":\"{}\"}}", code)
    };
    let is_bin_err = |r: &Response, want_code: i64| {
        r.header_value(HeaderName::ContentType).as_deref() == Some(ERROR_CONTENT_TYPE)
            && r.body.len() >= 12
            && r.body[..8] == want_code.to_le_bytes()
    };

    let rpc_req = |path: &str, sig_hdr: &str, ct: Option<&str>, accepts: &[&str], body: &[u8]| {
        let mut req = Request::new(Method::Post, path)
            .with_header("Host", "localhost")
            .with_header("X-Cascabel-Sig", sig_hdr)
            .with_body(body);
        if let Some(val) = ct {
            req = req.with_header("Content-Type", val);
        }
        for a in accepts.iter() {
            req.headers.push(("Accept".to_string(), a.to_string()));
        }
        req
    };

    // D2: malformed & duplicate parameters -> 400 on Router::call (JSON or binary via Accept).
    let over_4096 = format!("application/json; note={}", "a".repeat(4096));
    let malformed_cases: Vec<(&str, &str)> = vec![
        ("trailing semicolon json", "application/json;"),
        ("trailing semicolon after charset", "application/json; charset=utf-8;"),
        ("ows around equals", "application/json; charset = utf-8"),
        ("ows around slash", "text / plain"),
        ("missing slash", "not-a-type"),
        ("empty header", ""),
        ("unterminated quote", "application/json; charset=\"unterminated"),
        ("empty charset quote", "application/json; charset=\"\""),
        ("empty boundary quote", "application/json; boundary=\"\""),
        ("invalid wildcard */json", "*/json"),
        ("trailing semicolon form", "application/x-www-form-urlencoded;"),
        ("trailing semicolon record", "application/vnd.cascabel.record;"),
        ("trailing semicolon text", "text/plain;"),
        ("trailing semicolon wildcard", "*/*;"),
        ("over 4096 bytes", over_4096.as_str()),
        ("dup charset json", "application/json; charset=utf-8; charset=latin1"),
        ("dup case-insensitive unconsumed", "application/json; version=1; VERSION=2"),
        ("dup unconsumed around charset", "application/json; foo=1; charset=utf-8; foo=2"),
        ("dup charset record", "application/vnd.cascabel.record; charset=binary; charset=utf-8"),
        ("dup unconsumed wildcard", "*/*; a=1; a=2"),
    ];
    for (label, ct) in malformed_cases.iter() {
        let r = router.handle(rpc_req("/_cascabel/rpc/save_lap", &save_sig, Some(ct), &[], b"{\"elapsed_ms\":45}"), &state);
        c.ok(&format!("rpc d2 malformed {} -> 400 JSON", label), r.status == 400 && is_json_err(&r, "bad_request"));

        let r_bin = router.handle(
            rpc_req("/_cascabel/rpc/save_lap", &save_sig, Some(ct), &[RECORD_CONTENT_TYPE], b"{\"elapsed_ms\":45}"),
            &state,
        );
        c.ok(
            &format!("rpc d2 malformed {} with record Accept -> 400 binary ERR_TRANSPORT", label),
            r_bin.status == 400 && is_bin_err(&r_bin, wire::ERR_TRANSPORT),
        );
    }

    // D2: legal unconsumed parameters -> 200.
    for (label, ct) in [
        ("json version=2", "application/json; version=2"),
        ("json profile+charset", "application/json; profile=\"https://example.com/v1\"; charset=utf-8"),
    ] {
        let r = router.handle(rpc_req("/_cascabel/rpc/save_lap", &save_sig, Some(ct), &[], b"{\"elapsed_ms\":45}"), &state);
        c.ok(
            &format!("rpc d2 valid unconsumed {} -> 200 JSON", label),
            r.status == 200 && r.header_value(HeaderName::ContentType).as_deref() == Some("application/json"),
        );
    }
    let r = router.handle(
        rpc_req("/_cascabel/rpc/save_lap", &save_sig, Some("application/vnd.cascabel.record; version=2"), &[], &arg_blob),
        &state,
    );
    c.ok(
        "rpc d2 valid unconsumed record version=2 -> 200 binary",
        r.status == 200 && r.header_value(HeaderName::ContentType).as_deref() == Some(RECORD_CONTENT_TYPE),
    );
    let r = router.handle(
        rpc_req("/_cascabel/rpc/save_lap", &save_sig, Some("application/vnd.cascabel.record; note=\"\""), &[], &arg_blob),
        &state,
    );
    c.ok(
        "rpc d2 valid unconsumed record note=\"\" -> 200 binary",
        r.status == 200 && r.header_value(HeaderName::ContentType).as_deref() == Some(RECORD_CONTENT_TYPE),
    );

    // D2: well-formed unsupported representations -> 415 (JSON or binary via Accept).
    for (label, ct) in [
        ("text/plain", Some("text/plain")),
        ("application/xml", Some("application/xml")),
        ("*/*", Some("*/*")),
        ("application/*", Some("application/*")),
        ("missing", None),
    ] {
        let r = router.handle(rpc_req("/_cascabel/rpc/save_lap", &save_sig, ct, &[], &arg_blob), &state);
        c.ok(&format!("rpc d2 unsupported {} -> 415 JSON", label), r.status == 415 && is_json_err(&r, "bad_request"));

        let r_bin = router.handle(
            rpc_req("/_cascabel/rpc/save_lap", &save_sig, ct, &[RECORD_CONTENT_TYPE], &arg_blob),
            &state,
        );
        c.ok(
            &format!("rpc d2 unsupported {} with record Accept -> 415 binary ERR_TRANSPORT", label),
            r_bin.status == 415 && is_bin_err(&r_bin, wire::ERR_TRANSPORT),
        );
    }

    // D2: 401 and 409 ordering preserved for guarded RPC.
    let policy = PolicyDecl::new().roles(&["member"]).resource("lap", &["write"]).allow("lap", "write", Who::Member);
    let key = Hmac::new(b"test_key_32_bytes_for_d2_d3_ord!");
    let login_href = Href::parse(b"/login").expect("href");
    let access = Access::new(policy, SessionConfig::new(key, 60).login_page(login_href)).expect("access");
    let sec_router = Router::<Laps>::secure(access)
        .procedure_mut_for(&save_lap(), Guard::new("lap", "write"), guarded_save)
        .build()
        .expect("secure d2/d3 router");

    for (label, ct, accepts, want_bin) in [
        ("record version=2", "application/vnd.cascabel.record; version=2", &[][..], true),
        ("json version=2", "application/json; version=2", &[][..], false),
        ("wrong type text/plain", "text/plain", &[][..], false),
        ("malformed application/json;", "application/json;", &[][..], false),
        ("malformed record; no Accept", "application/vnd.cascabel.record;", &[][..], false),
        ("malformed record; with record Accept", "application/vnd.cascabel.record;", &[RECORD_CONTENT_TYPE][..], true),
    ] {
        let r401 = sec_router.handle(rpc_req("/_cascabel/rpc/save_lap", "0000000000000000", Some(ct), accepts, &[]), &state);
        c.ok(
            &format!("rpc d2 guarded 401 before 409/415/400 ({})", label),
            r401.status == 401 && if want_bin { is_bin_err(&r401, wire::ERR_TRANSPORT) } else { is_json_err(&r401, "unauthenticated") },
        );
        let r409 = router.handle(rpc_req("/_cascabel/rpc/save_lap", "0000000000000000", Some(ct), accepts, &[]), &state);
        c.ok(
            &format!("rpc d2 409 before 415/400 ({})", label),
            r409.status == 409
                && r409.header_named(STALE_HEADER).as_deref() == Some("1")
                && if want_bin { is_bin_err(&r409, wire::ERR_TRANSPORT) } else { is_json_err(&r409, "stale") },
        );
    }

    // D3: record charset=binary preserved.
    let r = router.handle(
        rpc_req("/_cascabel/rpc/save_lap", &save_sig, Some("Application/Vnd.Cascabel.Record; charset=binary"), &[], &arg_blob),
        &state,
    );
    c.ok(
        "rpc d3 record charset=binary -> 200 binary",
        r.status == 200 && r.header_value(HeaderName::ContentType).as_deref() == Some(RECORD_CONTENT_TYPE),
    );

    // D3: JSON RPC strictly UTF-8 regardless of charset label.
    let r = router.handle(
        rpc_req("/_cascabel/rpc/echo_name", &echo_sig, Some("application/json; charset=iso-8859-1"), &[], "{\"name\":\"café\"}".as_bytes()),
        &state,
    );
    c.ok(
        "rpc d3 json iso-8859-1 label on UTF-8 body -> 200 preserving café",
        r.status == 200 && s(&r.body) == "{\"ok\":{\"name\":\"café\"}}",
    );

    let r = router.handle(
        rpc_req("/_cascabel/rpc/echo_name", &echo_sig, Some("application/json; charset=iso-8859-1"), &[], b"{\"name\":\"caf\xe9\"}"),
        &state,
    );
    c.ok(
        "rpc d3 json iso-8859-1 label on Latin-1 non-UTF-8 bytes -> 400",
        r.status == 400 && is_json_err(&r, "bad_request"),
    );

    let r = router.handle(
        rpc_req("/_cascabel/rpc/echo_name", &echo_sig, Some("application/json; charset=utf-8"), &[], b"{\"name\":\"\xff\"}"),
        &state,
    );
    c.ok(
        "rpc d3 json utf-8 label on invalid UTF-8 bytes -> 400",
        r.status == 400 && is_json_err(&r, "bad_request"),
    );
}
