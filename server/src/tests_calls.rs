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
    revocation_ordering(&mut c);
    revocation_barrier_checks(&mut c);
    session_logout_and_revocation_checks(&mut c);
    membership_aware_lifecycle_checks(&mut c);
    backpressure_and_limits(&mut c);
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
    let race_failures = revocation_race_threads();
    for f in race_failures.into_iter() {
        failures.push(f);
    }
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

// ---------------------------------------------------------------- revocation ordering (B2)

struct RevApp {
    version: i64,
    /// Per-principal session epoch (for `session_check`).
    epochs: Vec<(u64, u64)>,
    /// Allowed `(account, principal)` pairs for the `allow`-checked channel.
    members: Vec<(u64, u64)>,
}

impl RevApp {
    fn new() -> RevApp {
        RevApp {
            version: 0,
            epochs: vec![(1, 1), (2, 1), (3, 1), (4, 1)],
            members: vec![(1, 1), (2, 1), (1, 2), (1, 3), (1, 4)],
        }
    }

    fn epoch_of(&self, principal: u64) -> u64 {
        for &(p, e) in self.epochs.iter() {
            if p == principal {
                return e;
            }
        }
        0
    }

    fn bump_epoch(&mut self, principal: u64) -> u64 {
        let mut i = 0;
        while i < self.epochs.len() {
            if self.epochs[i].0 == principal {
                self.epochs[i].1 += 1;
                return self.epochs[i].1;
            }
            i += 1;
        }
        self.epochs.push((principal, 2));
        2
    }

    fn is_member(&self, account: u64, principal: u64) -> bool {
        self.members.iter().any(|&(a, p)| a == account && p == principal)
    }

    fn remove_member(&mut self, account: u64, principal: u64) {
        self.members.retain(|&(a, p)| !(a == account && p == principal));
    }
}

fn rev_ch_a() -> Channel<i64> {
    Channel::new("rev_a", codec::int("v", 0, 10000000))
}

fn rev_ch_b() -> Channel<i64> {
    Channel::new("rev_b", codec::int("v", 0, 10000000))
}

fn rev_session_current(state: &RevApp, principal: u64, epoch: u64) -> bool {
    let cur = state.epoch_of(principal);
    cur > 0 && cur == epoch
}

fn rev_allow_member(cx: &Cx, state: &RevApp) -> Result<(), ProcError> {
    match cx.subject() {
        Some(subj) if state.is_member(subj.account(), subj.principal()) => Ok(()),
        _ => Err(ProcError::Forbidden),
    }
}

fn rev_verified(principal: u64, epoch: u64) -> cascabel_accounts::Verified {
    match cascabel_accounts::Account::restore(principal, true, epoch, 0, 0)
        .and_then(|a| a.sign_in(cascabel_accounts::SignInPolicy::VerifiedOnly))
    {
        Some(v) => v,
        None => panic!("rev_verified"),
    }
}

fn rev_query_u64(cx: &Cx, name: &str) -> Result<u64, Error> {
    let form = cx.query()?;
    match form.get_named(name) {
        Some(text) => text.parse::<u64>().map_err(|_| Error::bad_request("bad number")),
        None => Err(Error::bad_request("missing param")),
    }
}

fn rev_login(cx: &Cx, state: &RevApp) -> Result<Response, Error> {
    let p = rev_query_u64(cx, "p")?;
    let a = rev_query_u64(cx, "a").unwrap_or(1);
    let epoch = state.epoch_of(p);
    let cookie = cx.start_session_verified(&rev_verified(p, epoch), a, "member")?;
    Ok(Response::plain_text("ok").with_session(cookie))
}

fn rev_publish(state: &mut RevApp, out: &mut Outbox, val: i64) -> Result<(), Error> {
    state.version = val;
    if out.publish(&rev_ch_a(), &val).is_err() || out.publish(&rev_ch_b(), &val).is_err() {
        return Err(Error::internal("publish"));
    }
    Ok(())
}

fn rev_pub_write(cx: &Cx, state: &mut RevApp, out: &mut Outbox) -> Result<Response, Error> {
    let v = rev_query_u64(cx, "v")? as i64;
    rev_publish(state, out, v)?;
    Ok(Response::plain_text("ok"))
}

fn rev_kick(cx: &Cx, state: &mut RevApp, allowed: &cascabel_authz::Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = rev_query_u64(cx, "p")?;
    let v = rev_query_u64(cx, "v")? as i64;
    let only_b = rev_query_u64(cx, "only_b").unwrap_or(0) == 1;
    let fail = rev_query_u64(cx, "fail").unwrap_or(0) == 1;
    let target_account = allowed.tenant().account();
    if fail {
        // Queue both a publish and end_streams before failing so rollback drops the Outbox
        // without mutating membership state.
        rev_publish(state, out, v)?;
        let mut target = crate::push::EndStreams::of(crate::push::StreamSubject::member(&allowed.tenant(), p));
        if only_b {
            target = target.on(&rev_ch_b());
        }
        if out.end_streams(target).is_err() {
            return Err(Error::internal("end_streams"));
        }
        return Err(Error::new(409, "rollback"));
    }
    state.remove_member(target_account, p);
    rev_publish(state, out, v)?;
    let mut target = crate::push::EndStreams::of(crate::push::StreamSubject::member(&allowed.tenant(), p));
    if only_b {
        target = target.on(&rev_ch_b());
    }
    if out.end_streams(target).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text("ok"))
}

fn rev_logout(cx: &Cx, state: &mut RevApp, _allowed: &cascabel_authz::Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let v = rev_query_u64(cx, "v").unwrap_or(0) as i64;
    let subj = match cx.subject() {
        Some(subj) => subj,
        None => return Err(Error::new(401, "unauthenticated")),
    };
    let cookie = cx.end_session()?;
    if v > 0 {
        rev_publish(state, out, v)?;
    }
    if out.end_streams(crate::push::EndStreams::of(crate::push::StreamSubject::of(&subj))).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text("logged out").with_session(cookie))
}

fn rev_bump_epoch(cx: &Cx, state: &mut RevApp, allowed: &cascabel_authz::Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = rev_query_u64(cx, "p")?;
    let v = rev_query_u64(cx, "v")? as i64;
    let also_revoke = rev_query_u64(cx, "revoke").unwrap_or(0) == 1;
    let new_epoch = state.bump_epoch(p);
    if also_revoke {
        let _ = cx.revoke_sessions_of(p, new_epoch);
    }
    rev_publish(state, out, v)?;
    if out.end_streams(crate::push::EndStreams::of(crate::push::StreamSubject::member(&allowed.tenant(), p))).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text(&format!("epoch={}", new_epoch)))
}

fn rev_cookie_of(resp: &Response) -> String {
    resp.set_cookie().and_then(|v| v.split(';').next().map(|x| x.to_string())).unwrap_or_default()
}

fn rev_chan_key(router: &Router<RevApp>, name: &str) -> String {
    for sig in router.channels().iter() {
        if sig.name().as_bytes() == name.as_bytes() {
            return String::from_utf8_lossy(&sig.key()).to_string();
        }
    }
    String::new()
}

fn rev_sse_req(query: &str, cookie: &str) -> Request {
    Request::new(Method::Get, &format!("/_cascabel/events?{}", query))
        .with_header("Host", "localhost")
        .with_header("Cookie", cookie)
}

fn rev_ws_req(query: &str, cookie: &str) -> Request {
    Request::new(Method::Get, &format!("/_cascabel/events?{}", query))
        .with_header("Host", "localhost")
        .with_header("Cookie", cookie)
        .with_header("Upgrade", "websocket")
        .with_header("Connection", "Upgrade")
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
}

fn rev_logout_session(cx: &Cx, state: &mut RevApp, _allowed: &cascabel_authz::Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let v = rev_query_u64(cx, "v").unwrap_or(0) as i64;
    let fail = rev_query_u64(cx, "fail").unwrap_or(0) == 1;
    let dup = rev_query_u64(cx, "dup").unwrap_or(0) == 1;
    let only_b = rev_query_u64(cx, "only_b").unwrap_or(0) == 1;
    let sid = match cx.session_id() {
        Some(sid) => sid,
        None => return Err(Error::new(401, "unauthenticated")),
    };
    if fail {
        if v > 0 {
            rev_publish(state, out, v)?;
        }
        if out.end_streams(crate::push::EndStreams::of_session(sid)).is_err() {
            return Err(Error::internal("end_streams"));
        }
        return Err(Error::new(409, "rollback"));
    }
    let cookie = cx.end_session()?;
    if v > 0 {
        rev_publish(state, out, v)?;
    }
    let mut target = crate::push::EndStreams::of_session(sid);
    if only_b {
        target = target.on(&rev_ch_b());
    }
    if out.end_streams(target).is_err() {
        return Err(Error::internal("end_streams"));
    }
    if dup {
        if out.end_streams(crate::push::EndStreams::of_session(sid)).is_err() {
            return Err(Error::internal("end_streams"));
        }
    }
    Ok(Response::plain_text("logged out session").with_session(cookie))
}

fn rev_revoke_receipt(cx: &Cx, state: &mut RevApp, _allowed: &cascabel_authz::Allowed, out: &mut Outbox) -> Result<Response, Error> {
    let p = rev_query_u64(cx, "p")?;
    let v = rev_query_u64(cx, "v").unwrap_or(0) as i64;
    let target_epoch = rev_query_u64(cx, "epoch").unwrap_or(u64::MAX);
    let bump = rev_query_u64(cx, "bump").unwrap_or(0) == 1;
    let fail = rev_query_u64(cx, "fail").unwrap_or(0) == 1;
    if fail {
        // Stage an event and end_streams with current caller's session id, then roll back.
        if v > 0 {
            rev_publish(state, out, v)?;
        }
        if let Some(sid) = cx.session_id() {
            if out.end_streams(crate::push::EndStreams::of_session(sid)).is_err() {
                return Err(Error::internal("end_streams"));
            }
        }
        return Err(Error::new(409, "rollback"));
    }
    let effective_epoch = if bump {
        state.bump_epoch(p)
    } else {
        target_epoch
    };
    let revoked = cx.revoke_sessions_of_receipt(p, effective_epoch);
    if v > 0 {
        rev_publish(state, out, v)?;
    }
    if out.end_streams(crate::push::EndStreams::of_revoked(&revoked)).is_err() {
        return Err(Error::internal("end_streams"));
    }
    Ok(Response::plain_text(&format!("revoked={}", revoked.len())))
}

fn rev_router() -> Router<RevApp> {
    use crate::access::{Access, Guard, PolicyDecl, SessionConfig, Who};
    use cascabel_authz::Hmac;
    let policy = PolicyDecl::new()
        .roles(&["member"])
        .resource("room", &["view"])
        .allow("room", "view", Who::Member);
    let key = Hmac::new(b"revocation-ordering-test-key!!!!");
    let access = Access::new(policy, SessionConfig::new(key, 600).dangerously_insecure_cookies()).expect("rev access");
    let mut cfg = default_push_config();
    cfg.replay_events = 32;
    cfg.queue_events = 32;
    cfg.heartbeat_ms = 50;
    Router::<RevApp>::secure(access)
        .push_config(cfg)
        .session_check(rev_session_current)
        .public_post_read("/login", rev_login)
        .public_post_pub("/pub", rev_pub_write)
        .post_for("/kick", Guard::new("room", "view"), rev_kick)
        .post_for("/logout", Guard::new("room", "view"), rev_logout)
        .post_for("/logout_session", Guard::new("room", "view"), rev_logout_session)
        .post_for("/revoke_receipt", Guard::new("room", "view"), rev_revoke_receipt)
        .post_for("/bump", Guard::new("room", "view"), rev_bump_epoch)
        .dangerously_skip_csrf("/kick")
        .dangerously_skip_csrf("/logout")
        .dangerously_skip_csrf("/logout_session")
        .dangerously_skip_csrf("/revoke_receipt")
        .dangerously_skip_csrf("/bump")
        .channel_for(&rev_ch_a(), Guard::new("room", "view"), crate::access::Audience::All)
        .public_channel(&rev_ch_b(), rev_allow_member)
        .build()
        .expect("rev router")
}

fn rev_login_cookie(router: &Router<RevApp>, state: &RwLock<RevApp>, principal: u64, account: u64) -> String {
    let req = Request::new(Method::Post, &format!("/login?p={}&a={}", principal, account))
        .with_header("Host", "localhost");
    rev_cookie_of(&router.handle(req, state))
}

fn rev_drain_all(resp: &Response) -> (Vec<Delivery>, bool, bool) {
    let sub = match &resp.stream {
        Some(stream) => match &stream.subscription {
            Some(sub) => sub,
            None => return (Vec::new(), false, false),
        },
        None => return (Vec::new(), false, false),
    };
    let mut out = Vec::new();
    while let Some(d) = sub.try_next() {
        out.push(d);
    }
    (out, sub.is_ended(), sub.is_finished())
}

fn rev_is_resync_only(items: &[Delivery], epoch: u64, want_min_seq: u64) -> bool {
    if items.len() != 1 {
        return false;
    }
    match &items[0] {
        Delivery::Resync(c) => {
            let sse_bytes = s(&sse::delivery_bytes(&items[0]));
            let ws_bytes = s(&crate::ws::delivery_text(&items[0]));
            let want_sse = format!("id: {}.{}\nevent: resync\ndata: 1\n\n", epoch, c.seq);
            let want_ws = format!("id: {}.{}\nevent: resync\ndata: 1", epoch, c.seq);
            c.epoch == epoch && c.seq >= want_min_seq && sse_bytes == want_sse && ws_bytes == want_ws
        }
        _ => false,
    }
}

fn rev_frame_has_val(d: &Delivery, val: i64) -> bool {
    match d {
        Delivery::Frame(b) => s(b).contains(&format!("\"v\":{}", val)),
        _ => false,
    }
}

fn rev_is_denied_sse(r: &Response) -> bool {
    r.status == 200
        && !has_subscription(r)
        && preamble(r) == "retry: 2000\n\nevent: denied\ndata: 1\n\n"
}

fn rev_is_denied_ws(r: &Response) -> bool {
    r.status == 101
        && !has_subscription(r)
        && preamble(r) == "event: denied\ndata: 1"
}

fn revocation_ordering(c: &mut Checks) {
    let router = rev_router();
    let state = RwLock::new(RevApp::new());
    let epoch = router.hub().epoch();
    let key_a = rev_chan_key(&router, "rev_a");
    let key_b = rev_chan_key(&router, "rev_b");
    let q_a = format!("ch={}&since={}.0", key_a, epoch);
    let q_b = format!("ch={}&since={}.0", key_b, epoch);

    let c_a1_p1 = rev_login_cookie(&router, &state, 1, 1);
    let c_a2_p1 = rev_login_cookie(&router, &state, 1, 2);
    let c_a1_p2 = rev_login_cookie(&router, &state, 2, 1);
    let c_a1_p3 = rev_login_cookie(&router, &state, 3, 1);
    let c_a1_p4 = rev_login_cookie(&router, &state, 4, 1);

    // 1) Open streams: same user (p=1) in two accounts, multi-tab (p=2), unaffected (p=3), channel-scoped (p=4).
    let s_a1_p1_sse = router.handle(rev_sse_req(&q_a, &c_a1_p1), &state);
    let s_a1_p1_ws = router.handle(rev_ws_req(&q_b, &c_a1_p1), &state);
    let s_a2_p1_sse = router.handle(rev_sse_req(&q_a, &c_a2_p1), &state);
    let s_a1_p2_t1 = router.handle(rev_sse_req(&q_a, &c_a1_p2), &state);
    let s_a1_p2_t2 = router.handle(rev_ws_req(&q_a, &c_a1_p2), &state);
    let s_a1_p2_t3 = router.handle(rev_sse_req(&q_b, &c_a1_p2), &state);
    let s_a1_p3_obs = router.handle(rev_sse_req(&q_a, &c_a1_p3), &state);
    let s_a1_p4_a = router.handle(rev_sse_req(&q_a, &c_a1_p4), &state);
    let s_a1_p4_b = router.handle(rev_sse_req(&q_b, &c_a1_p4), &state);

    // Drain initial empty queues (since=epoch.0 at head 0).
    let _ = rev_drain_all(&s_a1_p1_sse);
    let _ = rev_drain_all(&s_a1_p1_ws);
    let _ = rev_drain_all(&s_a2_p1_sse);
    let _ = rev_drain_all(&s_a1_p2_t1);
    let _ = rev_drain_all(&s_a1_p2_t2);
    let _ = rev_drain_all(&s_a1_p2_t3);
    let _ = rev_drain_all(&s_a1_p3_obs);
    let _ = rev_drain_all(&s_a1_p4_a);
    let _ = rev_drain_all(&s_a1_p4_b);
    c.ok("rev: 9 initial streams subscribed", router.hub().stats().subscribers == 9);

    // 2) Already transmitted event (dequeued before revocation) vs queued (undelivered) output.
    let _ = router.handle(Request::new(Method::Post, "/pub?v=101").with_header("Host", "localhost"), &state);
    let (tx_items, _, _) = rev_drain_all(&s_a1_p1_sse);
    c.ok("rev: already-transmitted event delivered before revoke", tx_items.iter().any(|d| rev_frame_has_val(d, 101)));
    let _ = router.handle(Request::new(Method::Post, "/pub?v=102").with_header("Host", "localhost"), &state);
    let _ = router.handle(Request::new(Method::Post, "/pub?v=103").with_header("Host", "localhost"), &state);

    // 3) Rollback: returning Err drops Outbox — ends no stream, publishes nothing.
    let before_head = router.hub().stats().head;
    let rb = router.handle(
        Request::new(Method::Post, "/kick?p=1&v=999&fail=1")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_a1_p3),
        &state,
    );
    c.ok("rev: rollback handler returns 409", rb.status == 409);
    c.ok("rev: rollback keeps subscriber count and head", router.hub().stats().subscribers == 9 && router.hub().stats().head == before_head);
    let (rb_items, rb_ended, _) = rev_drain_all(&s_a1_p1_sse);
    c.ok("rev: rollback leaves stream open with queued 102,103 only", !rb_ended && rb_items.len() == 2 && rev_frame_has_val(&rb_items[0], 102) && rev_frame_has_val(&rb_items[1], 103));
    // Re-queue 104 (undelivered) on s_a1_p1_sse before committing kick.
    let _ = router.handle(Request::new(Method::Post, "/pub?v=104").with_header("Host", "localhost"), &state);

    // 4) Committing kick on (account=1, p=1) with same-write event 200:
    //    - clears queued 104 on s_a1_p1_sse and s_a1_p1_ws (only Resync(post_write_head), no 104, no 200)
    //    - leaves (account=2, p=1) and observer (account=1, p=3) open and delivering 200!
    let k1 = router.handle(
        Request::new(Method::Post, "/kick?p=1&v=200")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_a1_p3),
        &state,
    );
    c.ok("rev: kick (a=1,p=1) -> 200", k1.status == 200 && router.hub().stats().subscribers == 7);
    let post_head = router.hub().stats().head;
    let (p1_sse_d, p1_sse_end, p1_sse_fin) = rev_drain_all(&s_a1_p1_sse);
    let (p1_ws_d, p1_ws_end, p1_ws_fin) = rev_drain_all(&s_a1_p1_ws);
    c.ok("rev: (a=1,p=1) SSE queue cleared, final Resync only (no private state)", p1_sse_end && p1_sse_fin && rev_is_resync_only(&p1_sse_d, epoch, post_head));
    c.ok("rev: (a=1,p=1) WS queue cleared, final Resync only (no private state)", p1_ws_end && p1_ws_fin && rev_is_resync_only(&p1_ws_d, epoch, post_head));

    // Same principal number (p=1) in account=2 unaffected!
    let (a2_d, a2_end, _) = rev_drain_all(&s_a2_p1_sse);
    c.ok("rev: (a=2,p=1) unaffected and receives same-write event 200", !a2_end && a2_d.iter().any(|d| rev_frame_has_val(d, 200)));

    // Unaffected observer (a=1, p=3) receives same-write event 200!
    let (obs_d, obs_end, _) = rev_drain_all(&s_a1_p3_obs);
    c.ok("rev: observer (a=1,p=3) unaffected and receives same-write event 200", !obs_end && obs_d.iter().any(|d| rev_frame_has_val(d, 200)));

    // 5) Multi-tab: kick (a=1, p=2) ends all 3 tabs together with only final Resync.
    let k2 = router.handle(
        Request::new(Method::Post, "/kick?p=2&v=300")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_a1_p3),
        &state,
    );
    let head_300 = router.hub().stats().head;
    c.ok("rev: multi-tab kick drops 3 subscribers", k2.status == 200 && router.hub().stats().subscribers == 4);
    let (t1_d, t1_e, t1_f) = rev_drain_all(&s_a1_p2_t1);
    let (t2_d, t2_e, t2_f) = rev_drain_all(&s_a1_p2_t2);
    let (t3_d, t3_e, t3_f) = rev_drain_all(&s_a1_p2_t3);
    c.ok("rev: tab1 ended with Resync only", t1_e && t1_f && rev_is_resync_only(&t1_d, epoch, head_300));
    c.ok("rev: tab2 (WS) ended with Resync only", t2_e && t2_f && rev_is_resync_only(&t2_d, epoch, head_300));
    c.ok("rev: tab3 (ch_b) ended with Resync only", t3_e && t3_f && rev_is_resync_only(&t3_d, epoch, head_300));

    // 6) Channel-scoped .on(&rev_ch_b()): ends p=4's ch_b stream, keeps ch_a stream open.
    let k4 = router.handle(
        Request::new(Method::Post, "/kick?p=4&v=400&only_b=1")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_a1_p3),
        &state,
    );
    let head_400 = router.hub().stats().head;
    c.ok("rev: channel-scoped kick drops only 1 subscriber", k4.status == 200 && router.hub().stats().subscribers == 3);
    let (p4b_d, p4b_e, p4b_f) = rev_drain_all(&s_a1_p4_b);
    let (p4a_d, p4a_e, _) = rev_drain_all(&s_a1_p4_a);
    c.ok("rev: p=4 ch_b ended with Resync only", p4b_e && p4b_f && rev_is_resync_only(&p4b_d, epoch, head_400));
    c.ok("rev: p=4 ch_a stays open and receives 400", !p4a_e && p4a_d.iter().any(|d| rev_frame_has_val(d, 400)));

    // 7) Contrast Hub::unsubscribe: preserves already-queued frames, appends final Idle(safe) with no private data.
    let sub_u = router.hub().subscribe(&[0], Some(Cursor { epoch, seq: head_400 })).expect("sub_u");
    let _ = router.handle(Request::new(Method::Post, "/pub?v=501").with_header("Host", "localhost"), &state);
    let _ = router.handle(Request::new(Method::Post, "/pub?v=502").with_header("Host", "localhost"), &state);
    router.hub().unsubscribe(sub_u.id());
    let mut u_items = Vec::new();
    while let Some(d) = sub_u.try_next() {
        u_items.push(d);
    }
    let u_idle_ok = match u_items.last() {
        Some(Delivery::Idle(cur)) => {
            s(&sse::delivery_bytes(&Delivery::Idle(*cur))) == format!("id: {}.{}\nevent: hb\ndata: 1\n\n", epoch, cur.seq)
        }
        _ => false,
    };
    c.ok(
        "rev: Hub::unsubscribe keeps queued 501,502 then final Idle(safe) with no private state",
        u_items.len() == 3 && rev_frame_has_val(&u_items[0], 501) && rev_frame_has_val(&u_items[1], 502) && u_idle_ok && sub_u.is_ended() && sub_u.is_finished(),
    );

    // 8) Logout (write handler holding state.write(): cx.end_session + out.end_streams).
    let s_obs_ws = router.handle(rev_ws_req(&q_a, &c_a1_p3), &state);
    let _ = rev_drain_all(&s_obs_ws);
    let _ = rev_drain_all(&s_a1_p3_obs);
    let lo = router.handle(
        Request::new(Method::Post, "/logout?v=600")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_a1_p3),
        &state,
    );
    let head_600 = router.hub().stats().head;
    c.ok("rev: logout -> 200 and ends both observer tabs", lo.status == 200 && router.hub().stats().subscribers == 2);
    let (lo_sse_d, lo_sse_e, lo_sse_f) = rev_drain_all(&s_a1_p3_obs);
    let (lo_ws_d, lo_ws_e, lo_ws_f) = rev_drain_all(&s_obs_ws);
    c.ok("rev: logout SSE ended with Resync only", lo_sse_e && lo_sse_f && rev_is_resync_only(&lo_sse_d, epoch, head_600));
    c.ok("rev: logout WS ended with Resync only", lo_ws_e && lo_ws_f && rev_is_resync_only(&lo_ws_d, epoch, head_600));
    // Reconnect after logout -> denied on both SSE and WS, zero subscription, zero private state.
    c.ok("rev: reconnect after logout SSE -> denied", rev_is_denied_sse(&router.handle(rev_sse_req(&q_a, &c_a1_p3), &state)));
    c.ok("rev: reconnect after logout WS -> denied", rev_is_denied_ws(&router.handle(rev_ws_req(&q_b, &c_a1_p3), &state)));

    // 9) Epoch bump without revoke_sessions_of -> ends open s_a1_p4_a and refuses reconnect
    //    on both SSE and WS independently via session_check.
    let c_a1_p4_ws = rev_login_cookie(&router, &state, 4, 1);
    let c_a1_p3_new = rev_login_cookie(&router, &state, 3, 1);
    let b_resp = router.handle(
        Request::new(Method::Post, "/bump?p=4&v=700&revoke=0")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_a1_p3_new),
        &state,
    );
    let head_700 = router.hub().stats().head;
    c.ok("rev: epoch-bump-only write -> 200 and drops s_a1_p4_a", b_resp.status == 200 && router.hub().stats().subscribers == 1);
    let (p4a_end_d, p4a_end_e, p4a_end_f) = rev_drain_all(&s_a1_p4_a);
    c.ok("rev: epoch-bump-only ends open p=4 ch_a with Resync only", p4a_end_e && p4a_end_f && rev_is_resync_only(&p4a_end_d, epoch, head_700));
    c.ok("rev: epoch-bump-only SSE reconnect -> denied", rev_is_denied_sse(&router.handle(rev_sse_req(&q_a, &c_a1_p4), &state)));
    c.ok("rev: epoch-bump-only WS reconnect -> denied", rev_is_denied_ws(&router.handle(rev_ws_req(&q_a, &c_a1_p4_ws), &state)));

    drop(s_a1_p1_sse);
    drop(s_a1_p1_ws);
    drop(s_a2_p1_sse);
    drop(s_a1_p2_t1);
    drop(s_a1_p2_t2);
    drop(s_a1_p2_t3);
    drop(s_a1_p3_obs);
    drop(s_a1_p4_a);
    drop(s_a1_p4_b);
    drop(s_obs_ws);
    drop(sub_u);
}

/// B2: Comprehensive checks for opaque monotonic `SessionId`, session-wide logout
/// across accounts (`EndStreams::of_session`), account-scoped membership removal
/// (`EndStreams::of`), explicit principal-wide epoch revocation (`EndStreams::of_revoked`),
/// same-write events, queued-vs-written output, rollback, reconnect denial, unsubscribe,
/// duplicate end idempotence, id non-reuse, empty receipt no-op, and channel scoping.
fn session_logout_and_revocation_checks(c: &mut Checks) {
    let router = rev_router();
    let state = RwLock::new(RevApp::new());
    {
        let mut g = state.write().expect("seed b2 principals");
        for p in [10u64, 20, 21, 22, 30, 31, 32, 33] {
            g.epochs.push((p, 1));
        }
        for (a, p) in [(1u64, 20u64), (2, 20), (1, 21), (1, 22), (1, 32), (2, 32), (1, 33), (2, 2)] {
            g.members.push((a, p));
        }
    }
    let epoch = router.hub().epoch();
    let access = router.access().expect("rev access");
    let key_a = rev_chan_key(&router, "rev_a");
    let key_b = rev_chan_key(&router, "rev_b");
    let q_a = format!("ch={}&since={}.0", key_a, epoch);
    let q_b = format!("ch={}&since={}.0", key_b, epoch);

    // 1) Monotonic non-reused SessionId across login -> logout -> login and rotation.
    let ck1 = rev_login_cookie(&router, &state, 10, 1);
    let id1 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck1), crate::access::now_seconds()).expect("id1").session_id;
    let ck2 = rev_login_cookie(&router, &state, 10, 1);
    let id2 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck2), crate::access::now_seconds()).expect("id2").session_id;
    c.ok("b2: two independent logins get distinct SessionIds", id1 != id2);
    let _ = router.handle(
        Request::new(Method::Post, "/logout_session").with_header("Host", "localhost").with_header("Cookie", &ck1),
        &state,
    );
    let ck3 = rev_login_cookie(&router, &state, 10, 1);
    let id3 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck3), crate::access::now_seconds()).expect("id3").session_id;
    c.ok("b2: SessionId never reused after logout", id3 != id1 && id3 != id2);
    let _ = access.revoke_principal_sessions(10, None);
    let ck4 = rev_login_cookie(&router, &state, 10, 1);
    let id4 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck4), crate::access::now_seconds()).expect("id4").session_id;
    c.ok("b2: SessionId never reused after revoke_principal_sessions", id4 != id1 && id4 != id2 && id4 != id3);

    // 2) Session-wide logout via EndStreams::of_session across TWO accounts on the same SessionId
    //    (in-process Hub binding) while preserving a second independent session of the SAME
    //    principal and an unrelated principal.
    {
        let hub = router.hub();
        let ck_s1 = rev_login_cookie(&router, &state, 20, 1);
        let ck_s1_a2 = rev_login_cookie(&router, &state, 20, 2);
        let ck_s2 = rev_login_cookie(&router, &state, 20, 1);
        let ck_other = rev_login_cookie(&router, &state, 21, 1);
        let ident_s1 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck_s1), crate::access::now_seconds()).expect("s1");
        let ident_s1_a2 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck_s1_a2), crate::access::now_seconds()).expect("s1_a2");
        let ident_s2 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck_s2), crate::access::now_seconds()).expect("s2");
        let ident_other = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck_other), crate::access::now_seconds()).expect("other");
        let id_s1 = ident_s1.session_id;
        let id_s2 = ident_s2.session_id;
        let id_other = ident_other.session_id;
        let subj_a1 = ident_s1.subject;
        let subj_a2 = ident_s1_a2.subject;
        let subj_other = ident_other.subject;
        let cur0 = hub.cursor();
        let sub_s1_a1 = hub.subscribe_for_session(&[0], Some(cur0), crate::push::EventFormat::Json, &subj_a1, id_s1).expect("sub_s1_a1");
        let sub_s1_a2 = hub.subscribe_for_session(&[0], Some(cur0), crate::push::EventFormat::Json, &subj_a2, id_s1).expect("sub_s1_a2");
        let sub_s2_a1 = hub.subscribe_for_session(&[0], Some(cur0), crate::push::EventFormat::Json, &subj_a1, id_s2).expect("sub_s2_a1");
        let sub_other = hub.subscribe_for_session(&[0], Some(cur0), crate::push::EventFormat::Json, &subj_other, id_other).expect("sub_other");

        // Already-written event (dequeued before logout) vs queued undelivered event.
        let _ = router.handle(Request::new(Method::Post, "/pub?v=1001").with_header("Host", "localhost"), &state);
        let mut pre_s1 = Vec::new();
        while let Some(d) = sub_s1_a1.try_next() {
            pre_s1.push(d);
        }
        c.ok("b2: already-delivered event precedes session logout", pre_s1.iter().any(|d| rev_frame_has_val(d, 1001)));
        let _ = router.handle(Request::new(Method::Post, "/pub?v=1002").with_header("Host", "localhost"), &state);

        // Rollback: failed write with EndStreams::of_session ends nothing and publishes nothing.
        let head_before_rb = hub.stats().head;
        let rb = router.handle(
            Request::new(Method::Post, "/logout_session?v=9999&fail=1")
                .with_header("Host", "localhost")
                .with_header("Cookie", &ck_s1),
            &state,
        );
        c.ok(
            "b2: rollback on of_session leaves all 4 streams open and head unchanged",
            rb.status == 409 && hub.stats().subscribers == 4 && hub.stats().head == head_before_rb && !sub_s1_a1.is_ended() && !sub_s1_a2.is_ended(),
        );

        // Commit logout of id_s1 with duplicate end_streams call (idempotent) and same-write event 1003.
        let ended_before = hub.ended_streams();
        let lo = router.handle(
            Request::new(Method::Post, "/logout_session?v=1003&dup=1")
                .with_header("Host", "localhost")
                .with_header("Cookie", &ck_s1),
            &state,
        );
        let post_head = hub.stats().head;
        let mut d_a1 = Vec::new();
        while let Some(d) = sub_s1_a1.try_next() { d_a1.push(d); }
        let mut d_a2 = Vec::new();
        while let Some(d) = sub_s1_a2.try_next() { d_a2.push(d); }
        let mut d_s2 = Vec::new();
        while let Some(d) = sub_s2_a1.try_next() { d_s2.push(d); }
        let mut d_oth = Vec::new();
        while let Some(d) = sub_other.try_next() { d_oth.push(d); }
        c.ok(
            "b2: of_session ends same session across BOTH accounts (dropped 1002, no 1003, final Resync only)",
            lo.status == 200
                && hub.stats().subscribers == 2
                && hub.ended_streams() == ended_before + 2
                && sub_s1_a1.is_ended() && sub_s1_a1.is_finished() && rev_is_resync_only(&d_a1, epoch, post_head)
                && sub_s1_a2.is_ended() && sub_s1_a2.is_finished() && rev_is_resync_only(&d_a2, epoch, post_head),
        );
        c.ok(
            "b2: second independent session of SAME principal and unrelated principal stay OPEN and get 1003",
            !sub_s2_a1.is_ended() && d_s2.iter().any(|d| rev_frame_has_val(d, 1003))
                && !sub_other.is_ended() && d_oth.iter().any(|d| rev_frame_has_val(d, 1003)),
        );
        // Duplicate end across a subsequent write is idempotent.
        let mut out_dup = Outbox::new(hub.clone());
        let _ = out_dup.end_streams(crate::push::EndStreams::of_session(id_s1));
        out_dup.flush();
        c.ok("b2: duplicate end_streams across writes is idempotent", hub.ended_streams() == ended_before + 2);
        // Reconnect with logged-out cookie -> denied on SSE & WS.
        c.ok("b2: reconnect after of_session logout SSE denied", rev_is_denied_sse(&router.handle(rev_sse_req(&q_a, &ck_s1), &state)));
        c.ok("b2: reconnect after of_session logout WS denied", rev_is_denied_ws(&router.handle(rev_ws_req(&q_b, &ck_s1), &state)));
        drop(sub_s1_a1);
        drop(sub_s1_a2);
        drop(sub_s2_a1);
        drop(sub_other);
    }

    // 3) Router HTTP flow: two independent logins of the same principal; logout of s1
    //    ends s1's SSE + WS streams only; s2 stays open!
    {
        let ck_s1 = rev_login_cookie(&router, &state, 22, 1);
        let ck_s2 = rev_login_cookie(&router, &state, 22, 1);
        let s1_sse = router.handle(rev_sse_req(&q_a, &ck_s1), &state);
        let s1_ws = router.handle(rev_ws_req(&q_b, &ck_s1), &state);
        let s2_sse = router.handle(rev_sse_req(&q_a, &ck_s2), &state);
        let _ = rev_drain_all(&s1_sse);
        let _ = rev_drain_all(&s1_ws);
        let _ = rev_drain_all(&s2_sse);
        let lo = router.handle(
            Request::new(Method::Post, "/logout_session?v=1100").with_header("Host", "localhost").with_header("Cookie", &ck_s1),
            &state,
        );
        let post_head = router.hub().stats().head;
        let (d1, e1, f1) = rev_drain_all(&s1_sse);
        let (d2, e2, f2) = rev_drain_all(&s1_ws);
        let (d3, e3, _) = rev_drain_all(&s2_sse);
        c.ok(
            "b2: router logout_session ends s1 SSE+WS only; s2 of same principal receives 1100",
            lo.status == 200
                && router.hub().stats().subscribers == 1
                && e1 && f1 && rev_is_resync_only(&d1, epoch, post_head)
                && e2 && f2 && rev_is_resync_only(&d2, epoch, post_head)
                && !e3 && d3.iter().any(|d| rev_frame_has_val(d, 1100)),
        );
        // Channel-scoped .on(&rev_ch_b()) with of_session ends only ch_b stream of s2.
        let s2_ws_b = router.handle(rev_ws_req(&q_b, &ck_s2), &state);
        let _ = rev_drain_all(&s2_ws_b);
        let lo_b = router.handle(
            Request::new(Method::Post, "/logout_session?v=1101&only_b=1").with_header("Host", "localhost").with_header("Cookie", &ck_s2),
            &state,
        );
        let head_b = router.hub().stats().head;
        let (db, eb, fb) = rev_drain_all(&s2_ws_b);
        let (da, ea, _) = rev_drain_all(&s2_sse);
        c.ok(
            "b2: of_session.on(ch_b) ends only ch_b stream, leaves ch_a open with 1101",
            lo_b.status == 200 && eb && fb && rev_is_resync_only(&db, epoch, head_b) && !ea && da.iter().any(|d| rev_frame_has_val(d, 1101)),
        );
        drop(s1_sse);
        drop(s1_ws);
        drop(s2_sse);
        drop(s2_ws_b);
    }

    // 4) Principal-wide epoch revocation across two accounts using RevokedSessions receipt:
    //    ends revoked epoch-1 sessions in BOTH account 1 and account 2, while preserving
    //    a newer epoch-2 session of the SAME principal and an unrelated principal!
    {
        let admin = rev_login_cookie(&router, &state, 3, 1);
        let ck_e1_a1 = rev_login_cookie(&router, &state, 32, 1);
        let ck_e1_a2 = rev_login_cookie(&router, &state, 32, 2);
        let ck_other2 = rev_login_cookie(&router, &state, 33, 1);
        let st_e1_a1 = router.handle(rev_sse_req(&q_a, &ck_e1_a1), &state);
        let st_e1_a2 = router.handle(rev_ws_req(&q_a, &ck_e1_a2), &state);
        let st_other2 = router.handle(rev_sse_req(&q_a, &ck_other2), &state);
        // Also subscribe a newer-epoch (epoch=2) session for p=32 BEFORE revoking < 2.
        let ck_e2_a2 = {
            let mut g = state.write().expect("state write");
            let new_ep = g.bump_epoch(32);
            let nonce_cookie = access.start(None, 32, 2, 0, crate::access::now_seconds(), Some(new_ep));
            nonce_cookie.value().as_bytes().to_vec()
        };
        let ck_e2_hdr = String::from_utf8_lossy(&ck_e2_a2).split(';').next().unwrap_or("").to_string();
        let id_e2 = access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck_e2_hdr), crate::access::now_seconds()).expect("id_e2").session_id;
        let st_e2_a2 = router.handle(rev_sse_req(&q_a, &ck_e2_hdr), &state);
        let _ = rev_drain_all(&st_e1_a1);
        let _ = rev_drain_all(&st_e1_a2);
        let _ = rev_drain_all(&st_e2_a2);
        let _ = rev_drain_all(&st_other2);

        // Queue undelivered event 1200 before revoking < 2.
        let _ = router.handle(Request::new(Method::Post, "/pub?v=1200").with_header("Host", "localhost"), &state);
        let rr = router.handle(
            Request::new(Method::Post, "/revoke_receipt?p=32&epoch=2&v=1201")
                .with_header("Host", "localhost")
                .with_header("Cookie", &admin),
            &state,
        );
        let post_head = router.hub().stats().head;
        let (d_e1_a1, e_e1_a1, f_e1_a1) = rev_drain_all(&st_e1_a1);
        let (d_e1_a2, e_e1_a2, f_e1_a2) = rev_drain_all(&st_e1_a2);
        let (d_e2_a2, e_e2_a2, _) = rev_drain_all(&st_e2_a2);
        let (d_oth2, e_oth2, _) = rev_drain_all(&st_other2);
        c.ok(
            "b2: revoke_receipt ends BOTH epoch-1 sessions across acct1 & acct2 with Resync only (no 1200/1201)",
            rr.status == 200
                && s(&rr.body) == "revoked=2"
                && router.hub().stats().subscribers == 2
                && e_e1_a1 && f_e1_a1 && rev_is_resync_only(&d_e1_a1, epoch, post_head)
                && e_e1_a2 && f_e1_a2 && rev_is_resync_only(&d_e1_a2, epoch, post_head),
        );
        c.ok(
            "b2: revoke_receipt preserves newer epoch-2 session of SAME principal and unrelated principal",
            !e_e2_a2 && d_e2_a2.iter().any(|d| rev_frame_has_val(d, 1201))
                && !e_oth2 && d_oth2.iter().any(|d| rev_frame_has_val(d, 1201))
                && access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &ck_e2_hdr), crate::access::now_seconds()).map(|i| i.session_id) == Some(id_e2),
        );
        // Empty receipt is a clean no-op.
        let rr_empty = router.handle(
            Request::new(Method::Post, "/revoke_receipt?p=32&epoch=2&v=1202")
                .with_header("Host", "localhost")
                .with_header("Cookie", &admin),
            &state,
        );
        c.ok(
            "b2: empty RevokedSessions receipt ends 0 streams (no-op)",
            rr_empty.status == 200 && s(&rr_empty.body) == "revoked=0" && router.hub().stats().subscribers == 2,
        );
        // Reconnect with old epoch-1 cookies denied on both SSE and WS.
        c.ok("b2: old epoch-1 reconnect SSE denied", rev_is_denied_sse(&router.handle(rev_sse_req(&q_a, &ck_e1_a1), &state)));
        c.ok("b2: old epoch-1 reconnect WS denied", rev_is_denied_ws(&router.handle(rev_ws_req(&q_a, &ck_e1_a2), &state)));
        drop(st_e1_a1);
        drop(st_e1_a2);
        drop(st_e2_a2);
        drop(st_other2);
    }

    // 5) Account-scoped membership removal preserves same principal in another account.
    {
        let admin = rev_login_cookie(&router, &state, 3, 1);
        let b1 = rev_login_cookie(&router, &state, 2, 1);
        let b2 = rev_login_cookie(&router, &state, 2, 2);
        let s1 = router.handle(rev_sse_req(&q_a, &b1), &state);
        let s2 = router.handle(rev_sse_req(&q_a, &b2), &state);
        let _ = rev_drain_all(&s1);
        let _ = rev_drain_all(&s2);
        let k = router.handle(
            Request::new(Method::Post, "/kick?p=2&v=1300").with_header("Host", "localhost").with_header("Cookie", &admin),
            &state,
        );
        let post_head = router.hub().stats().head;
        let (d1, e1, f1) = rev_drain_all(&s1);
        let (d2, e2, _) = rev_drain_all(&s2);
        c.ok(
            "b2: account-scoped kick ends (acct=1, p=2) only; (acct=2, p=2) stays open with 1300",
            k.status == 200
                && e1 && f1 && rev_is_resync_only(&d1, epoch, post_head)
                && !e2 && d2.iter().any(|d| rev_frame_has_val(d, 1300)),
        );
        drop(s1);
        drop(s2);
    }

    // 6) Unsubscribe contrast: preserves queued frames then appends final Idle(safe).
    {
        let hub = router.hub();
        let sub_u = hub.subscribe(&[0], Some(hub.cursor())).expect("b2 sub_u");
        let _ = router.handle(Request::new(Method::Post, "/pub?v=1401").with_header("Host", "localhost"), &state);
        let head_u = hub.stats().head;
        hub.unsubscribe(sub_u.id());
        let mut items = Vec::new();
        while let Some(d) = sub_u.try_next() { items.push(d); }
        let ok_idle = matches!(items.last(), Some(Delivery::Idle(cur)) if cur.epoch == epoch && cur.seq == head_u);
        c.ok(
            "b2: Hub::unsubscribe preserves queued 1401 then appends final Idle(safe)",
            items.len() == 2 && rev_frame_has_val(&items[0], 1401) && ok_idle && sub_u.is_ended() && sub_u.is_finished(),
        );
        drop(sub_u);
    }
}

/// Deterministic pre-lock barrier checks proving revocation:
/// (1) before handshake -> denied, 0 leaked streams, 0 frames;
/// (2) during handshake (parked right between `dispatch`'s `access.identify` and
///     `Router::events`'s `state.read()` while a revoking write commits
///     `end_session` / `revoke_sessions_of` + epoch bump / epoch-bump-only +
///     `end_streams`) -> deterministically denied on both SSE and WS, both
///     `channel_for` and `public_channel`, with 0 leaked streams and 0 frames;
/// (3) after registration -> already-registered stream ends cleanly with single
///     final Resync(post_write_head);
/// (4) positive control -> parked handshake with no revocation is admitted cleanly.
fn revocation_barrier_checks(c: &mut Checks) {
    let barrier = crate::router::EventsPreLockBarrier::new();
    let mut router_owned = rev_router();
    router_owned.set_events_pre_lock_barrier(Some(barrier.clone()));
    let router = Arc::new(router_owned);
    let state = Arc::new(RwLock::new(RevApp::new()));
    let epoch = router.hub().epoch();
    let key_a = rev_chan_key(&router, "rev_a");
    let key_b = rev_chan_key(&router, "rev_b");

    // 4) Positive control: parked at barrier with NO revocation -> admitted cleanly.
    {
        let cookie = rev_login_cookie(&router, &state, 1, 1);
        barrier.arm();
        let r = router.clone();
        let s = state.clone();
        let k = key_a.clone();
        let ck = cookie.clone();
        let th = std::thread::spawn(move || r.handle(rev_sse_req(&format!("ch={}", k), &ck), &s));
        let reached = barrier.wait_reached();
        barrier.release();
        let resp = th.join().expect("barrier positive control thread");
        c.ok(
            "barrier: positive control (no revoke) admits stream",
            reached && has_subscription(&resp) && router.hub().stats().subscribers == 1,
        );
        drop(resp);
    }

    // 1) Revocation BEFORE handshake (both SSE and WS, channel_for and public_channel).
    for mode in 0..3 {
        let victim = rev_login_cookie(&router, &state, 1, 1);
        let admin = rev_login_cookie(&router, &state, 3, 1);
        barrier.disarm();
        let rev_req = if mode == 0 {
            Request::new(Method::Post, "/bump?p=1&v=10&revoke=0").with_header("Host", "localhost").with_header("Cookie", &admin)
        } else if mode == 1 {
            Request::new(Method::Post, "/bump?p=1&v=11&revoke=1").with_header("Host", "localhost").with_header("Cookie", &admin)
        } else {
            Request::new(Method::Post, "/logout?v=12").with_header("Host", "localhost").with_header("Cookie", &victim)
        };
        let wr = router.handle(rev_req, &state);
        let sse_a = router.handle(rev_sse_req(&format!("ch={}", key_a), &victim), &state);
        let ws_b = router.handle(rev_ws_req(&format!("ch={}", key_b), &victim), &state);
        c.ok(
            &format!("barrier: before-handshake mode {} denied, 0 leaked", mode),
            wr.status == 200
                && rev_is_denied_sse(&sse_a)
                && rev_is_denied_ws(&ws_b)
                && router.hub().stats().subscribers == 0,
        );
    }

    // 2) Revocation DURING handshake: parked at pre-lock barrier AFTER dispatch accepted cookie.
    //    Test all 3 revocation modes x both transports (SSE/WS) x both channel kinds (rev_a/rev_b).
    let mut mode = 0usize;
    while mode < 3 {
        let mut combo = 0usize;
        while combo < 4 {
            let use_ws = combo % 2 == 1;
            let use_pub = combo >= 2;
            let ch = if use_pub { key_b.clone() } else { key_a.clone() };
            let victim = rev_login_cookie(&router, &state, 1, 1);
            let admin = rev_login_cookie(&router, &state, 3, 1);
            barrier.arm();
            let r = router.clone();
            let s = state.clone();
            let ck = victim.clone();
            let q = format!("ch={}&since={}.0", ch, epoch);
            let hs = std::thread::spawn(move || {
                let req = if use_ws { rev_ws_req(&q, &ck) } else { rev_sse_req(&q, &ck) };
                r.handle(req, &s)
            });
            let reached = barrier.wait_reached();
            let rev_val = 9000 + (mode as i64) * 10 + (combo as i64);
            let rev_req = if mode == 0 {
                Request::new(Method::Post, &format!("/bump?p=1&v={}&revoke=0", rev_val))
                    .with_header("Host", "localhost")
                    .with_header("Cookie", &admin)
            } else if mode == 1 {
                Request::new(Method::Post, &format!("/bump?p=1&v={}&revoke=1", rev_val))
                    .with_header("Host", "localhost")
                    .with_header("Cookie", &admin)
            } else {
                Request::new(Method::Post, &format!("/logout?v={}", rev_val))
                    .with_header("Host", "localhost")
                    .with_header("Cookie", &victim)
            };
            let wr = router.handle(rev_req, &state);
            barrier.release();
            let resp = hs.join().expect("barrier during handshake thread");
            let denied = if use_ws { rev_is_denied_ws(&resp) } else { rev_is_denied_sse(&resp) };
            let label = format!("barrier: during mode {} ws={} pub={}", mode, use_ws, use_pub);
            c.ok(
                &label,
                reached
                    && wr.status == 200
                    && denied
                    && !has_subscription(&resp)
                    && router.hub().stats().subscribers == 0,
            );
            combo += 1;
        }
        mode += 1;
    }

    // 3) Revocation AFTER registration: already-registered stream ends cleanly with Resync only.
    {
        barrier.disarm();
        let victim = rev_login_cookie(&router, &state, 1, 1);
        let admin = rev_login_cookie(&router, &state, 3, 1);
        let s_sse = router.handle(rev_sse_req(&format!("ch={}&since={}.0", key_a, epoch), &victim), &state);
        let s_ws = router.handle(rev_ws_req(&format!("ch={}&since={}.0", key_b, epoch), &victim), &state);
        let _ = rev_drain_all(&s_sse);
        let _ = rev_drain_all(&s_ws);
        let _ = router.handle(Request::new(Method::Post, "/pub?v=55").with_header("Host", "localhost"), &state);
        let wr = router.handle(
            Request::new(Method::Post, "/bump?p=1&v=56&revoke=1")
                .with_header("Host", "localhost")
                .with_header("Cookie", &admin),
            &state,
        );
        let post_head = router.hub().stats().head;
        let (ds, es, fs) = rev_drain_all(&s_sse);
        let (dw, ew, fw) = rev_drain_all(&s_ws);
        c.ok(
            "barrier: after-registration revoke ends SSE & WS cleanly (queued 55 dropped, final Resync only)",
            wr.status == 200
                && router.hub().stats().subscribers == 0
                && es && fs && rev_is_resync_only(&ds, epoch, post_head)
                && ew && fw && rev_is_resync_only(&dw, epoch, post_head),
        );
        drop(s_sse);
        drop(s_ws);
    }
}

/// Deterministic 8-thread handshake-vs-revoke race test:
/// 7 threads hammer SSE and WS handshakes on both `channel_for` and `public_channel`
/// while 1 thread performs a revoking write (epoch-bump-only, `revoke_sessions_of` +
/// epoch bump, or atomic `logout` via `cx.end_session`) with `Outbox::end_streams`.
/// Asserts 0 leaked open streams and 0 post-revocation event deliveries across 500 rounds.
pub fn revocation_race_threads() -> Vec<String> {
    let mut failures = Vec::new();
    let router = Arc::new(rev_router());
    let state = Arc::new(RwLock::new(RevApp::new()));
    let epoch = router.hub().epoch();
    let key_a = rev_chan_key(&router, "rev_a");
    let key_b = rev_chan_key(&router, "rev_b");

    // 500 rounds: 200 epoch-bump-only, 200 revoke_sessions_of+bump, 100 logout.
    let rounds: usize = 500;
    let mut total_handshakes: usize = 0;
    let mut admitted_total: usize = 0;
    let mut refused_total: usize = 0;
    let mut leaked_total: usize = 0;
    let mut post_rev_frames: usize = 0;

    let mut r_idx: usize = 0;
    while r_idx < rounds {
        let mode = if r_idx < 200 { 0 } else if r_idx < 400 { 1 } else { 2 };
        let victim_cookie = rev_login_cookie(&router, &state, 1, 1);
        let admin_cookie = rev_login_cookie(&router, &state, 3, 1);
        if victim_cookie.is_empty() || admin_cookie.is_empty() {
            failures.push(format!("race round {}: login failed", r_idx));
            break;
        }
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let mut hs_handles = Vec::new();
        let mut t: usize = 0;
        while t < 7 {
            let router = router.clone();
            let state = state.clone();
            let cookie = victim_cookie.clone();
            let barrier = barrier.clone();
            let ch = if t % 2 == 0 { key_a.clone() } else { key_b.clone() };
            let query = if t % 3 == 0 {
                format!("ch={}&since={}.0", ch, epoch)
            } else {
                format!("ch={}", ch)
            };
            let use_ws = t % 2 == 1;
            hs_handles.push(std::thread::spawn(move || {
                let _ = barrier.wait();
                let req = if use_ws {
                    rev_ws_req(&query, &cookie)
                } else {
                    rev_sse_req(&query, &cookie)
                };
                let resp = router.handle(req, &state);
                if has_subscription(&resp) {
                    Ok(resp.stream)
                } else {
                    let denied = if use_ws { rev_is_denied_ws(&resp) } else { rev_is_denied_sse(&resp) };
                    if denied {
                        Ok(None)
                    } else {
                        Err(format!(
                            "unexpected refusal status={} ws={} preamble={:?}",
                            resp.status,
                            use_ws,
                            preamble(&resp)
                        ))
                    }
                }
            }));
            t += 1;
        }

        let w_router = router.clone();
        let w_state = state.clone();
        let w_barrier = barrier.clone();
        let w_cookie = if mode == 2 { victim_cookie.clone() } else { admin_cookie.clone() };
        let w_val = 777000 + r_idx;
        let writer = std::thread::spawn(move || {
            let _ = w_barrier.wait();
            let req = if mode == 0 {
                Request::new(Method::Post, &format!("/bump?p=1&v={}&revoke=0", w_val))
                    .with_header("Host", "localhost")
                    .with_header("Cookie", &w_cookie)
            } else if mode == 1 {
                Request::new(Method::Post, &format!("/bump?p=1&v={}&revoke=1", w_val))
                    .with_header("Host", "localhost")
                    .with_header("Cookie", &w_cookie)
            } else {
                Request::new(Method::Post, &format!("/logout?v={}", w_val))
                    .with_header("Host", "localhost")
                    .with_header("Cookie", &w_cookie)
            };
            w_router.handle(req, &w_state).status
        });

        let w_status = writer.join().unwrap_or(500);
        if w_status != 200 {
            failures.push(format!("race round {} (mode {}): revoking write status {}", r_idx, mode, w_status));
            break;
        }
        let mut admitted = Vec::new();
        for h in hs_handles.into_iter() {
            total_handshakes += 1;
            match h.join() {
                Ok(Ok(Some(stream))) => {
                    admitted_total += 1;
                    admitted.push(stream);
                }
                Ok(Ok(None)) => {
                    refused_total += 1;
                }
                Ok(Err(msg)) => {
                    failures.push(format!("race round {} (mode {}): {}", r_idx, mode, msg));
                }
                Err(_) => failures.push(format!("race round {}: handshake thread panicked", r_idx)),
            }
        }

        // Capture post-revocation head before publishing the sentinel event.
        let stats = router.hub().stats();
        let post_head = stats.head;
        let open = stats.subscribers;
        if open != 0 {
            leaked_total += open;
            failures.push(format!("race round {} (mode {}): {} leaked open streams", r_idx, mode, open));
        }

        // Publish a post-revocation sentinel event and confirm ZERO admitted streams receive any frame.
        let sentinel = 888000 + r_idx;
        let sent_resp = router.handle(
            Request::new(Method::Post, &format!("/pub?v={}", sentinel))
                .with_header("Host", "localhost"),
            &state,
        );
        if sent_resp.status != 200 {
            failures.push(format!("race round {} (mode {}): sentinel /pub status {}", r_idx, mode, sent_resp.status));
        }
        for stream in admitted.into_iter() {
            if let Some(sub) = &stream.subscription {
                if !sub.is_ended() {
                    leaked_total += 1;
                    failures.push(format!("race round {} (mode {}): admitted stream not ended", r_idx, mode));
                }
                let mut seen = Vec::new();
                while let Some(d) = sub.try_next() {
                    if let Delivery::Frame(_) = &d {
                        post_rev_frames += 1;
                    }
                    seen.push(d);
                }
                if !rev_is_resync_only(&seen, epoch, post_head) || !sub.is_finished() {
                    failures.push(format!("race round {} (mode {}): admitted stream did not end with single Resync >= {}", r_idx, mode, post_head));
                }
            }
        }

        // Reconnect with the revoked cookie must be denied with zero subscription.
        let reconn = router.handle(rev_sse_req(&format!("ch={}", key_a), &victim_cookie), &state);
        if !rev_is_denied_sse(&reconn) {
            failures.push(format!("race round {} (mode {}): post-revocation reconnect not denied", r_idx, mode));
        }

        r_idx += 1;
    }

    if failures.is_empty() {
        println!(
            "revocation-race: {} rounds (200 epoch-bump + 200 revoke+bump + 100 logout), {} concurrent handshakes ({} admitted-then-ended, {} refused), {} leaked streams, {} post-revocation frames",
            rounds, total_handshakes, admitted_total, refused_total, leaked_total, post_rev_frames
        );
    }
    failures
}

fn bp_text_ch(name: &'static str) -> Channel<String> {
    Channel::new(name, codec::text("m", 4096))
}

fn backpressure_and_limits(c: &mut Checks) {
    use crate::access::{Access, Audience, Guard, PolicyDecl, SessionConfig, Who};
    use cascabel_authz::Hmac;

    // ------------------------------------------------------------------
    // 1. Final-event ordering under hub queue saturation & lag
    // ------------------------------------------------------------------
    {
        let policy = PolicyDecl::new()
            .roles(&["member"])
            .resource("room", &["view"])
            .allow("room", "view", Who::Member);
        let key = Hmac::new(b"bp-saturation-test-key-12345678!");
        let access = Access::new(policy, SessionConfig::new(key, 600).dangerously_insecure_cookies()).expect("bp access");
        let mut cfg = default_push_config();
        cfg.replay_events = 8;
        cfg.queue_events = 3;
        cfg.max_subscribers = 8;
        cfg.heartbeat_ms = 50;

        let router = Router::<RevApp>::secure(access)
            .push_config(cfg)
            .session_check(rev_session_current)
            .public_post_read("/login", rev_login)
            .public_post_pub("/pub", rev_pub_write)
            .post_for("/kick", Guard::new("room", "view"), rev_kick)
            .dangerously_skip_csrf("/kick")
            .channel_for(&rev_ch_a(), Guard::new("room", "view"), Audience::All)
            .public_channel(&rev_ch_b(), rev_allow_member)
            .build()
            .expect("bp router");
        let state = RwLock::new(RevApp::new());
        let epoch = router.hub().epoch();
        let key_a = rev_chan_key(&router, "rev_a");
        let key_b = rev_chan_key(&router, "rev_b");
        let q_a = format!("ch={}&since={}.0", key_a, epoch);
        let q_b = format!("ch={}&since={}.0", key_b, epoch);

        let c_p1 = rev_login_cookie(&router, &state, 1, 1);
        let c_p2 = rev_login_cookie(&router, &state, 2, 1);
        let c_p3 = rev_login_cookie(&router, &state, 3, 1);

        // 1a. Queue ALREADY FULL (len == queue_events == 3) when end_streams fires with a same-write event.
        let s_full = router.handle(rev_sse_req(&q_a, &c_p1), &state);
        let _ = rev_drain_all(&s_full);
        for v in 1..=3 {
            let _ = router.handle(Request::new(Method::Post, &format!("/pub?v={}", v)).with_header("Host", "localhost"), &state);
        }
        let full_len = s_full.stream.as_ref().and_then(|e| e.subscription.as_ref()).map(|sub| sub.queued()).unwrap_or(99);
        c.ok("bp: queue full at queue_events=3 before end_streams", full_len == 3);
        let k1 = router.handle(
            Request::new(Method::Post, "/kick?p=1&v=999").with_header("Host", "localhost").with_header("Cookie", &c_p3),
            &state,
        );
        let head_k1 = router.hub().stats().head;
        let (k1_d, k1_e, k1_f) = rev_drain_all(&s_full);
        c.ok("bp: end_streams on full queue -> 200", k1.status == 200 && router.hub().stats().subscribers == 0);
        c.ok(
            "bp: end_streams clears full queue, delivers single Resync(post_write_head), no 999",
            k1_e && k1_f && rev_is_resync_only(&k1_d, epoch, head_k1),
        );
        drop(s_full);

        // 1b. Queue ALREADY LAGGED ([Resync(old), f_after]) when end_streams fires with a same-write event.
        let s_lag = router.handle(rev_ws_req(&q_a, &c_p2), &state);
        let _ = rev_drain_all(&s_lag);
        let lag_before = router.hub().stats().lagged;
        for v in 10..=14 {
            let _ = router.handle(Request::new(Method::Post, &format!("/pub?v={}", v)).with_header("Host", "localhost"), &state);
        }
        let lag_after = router.hub().stats().lagged;
        let lag_len = s_lag.stream.as_ref().and_then(|e| e.subscription.as_ref()).map(|sub| sub.queued()).unwrap_or(99);
        c.ok("bp: queue lagged with bounded len <= queue_events", lag_after > lag_before && lag_len <= 3);
        let k2 = router.handle(
            Request::new(Method::Post, "/kick?p=2&v=888").with_header("Host", "localhost").with_header("Cookie", &c_p3),
            &state,
        );
        let head_k2 = router.hub().stats().head;
        let (k2_d, k2_e, k2_f) = rev_drain_all(&s_lag);
        c.ok("bp: end_streams on lagged queue -> 200", k2.status == 200 && router.hub().stats().subscribers == 0);
        c.ok(
            "bp: end_streams replaces stale lag Resync with single post-write Resync, no 888",
            k2_e && k2_f && rev_is_resync_only(&k2_d, epoch, head_k2),
        );
        drop(s_lag);

        // 1c. Queue ALREADY FULL (len == queue_events == 3) when Hub::unsubscribe fires.
        let cur_u1 = router.hub().cursor();
        let sub_u1 = router.hub().subscribe(&[0], Some(cur_u1)).expect("sub_u1");
        for v in 21..=23 {
            let _ = router.handle(Request::new(Method::Post, &format!("/pub?v={}", v)).with_header("Host", "localhost"), &state);
        }
        let head_u1 = router.hub().stats().head;
        c.ok("bp: sub_u1 full at queue_events=3 before unsubscribe", sub_u1.queued() == 3);
        router.hub().unsubscribe(sub_u1.id());
        let mut u1_items = Vec::new();
        while let Some(d) = sub_u1.try_next() {
            u1_items.push(d);
        }
        let u1_idle_ok = match u1_items.last() {
            Some(Delivery::Idle(cur)) => cur.epoch == epoch && cur.seq == head_u1,
            _ => false,
        };
        c.ok(
            "bp: unsubscribe on full queue keeps 21..23 then appends final Idle(safe) (never dropped)",
            u1_items.len() == 4
                && rev_frame_has_val(&u1_items[0], 21)
                && rev_frame_has_val(&u1_items[1], 22)
                && rev_frame_has_val(&u1_items[2], 23)
                && u1_idle_ok
                && sub_u1.is_ended()
                && sub_u1.is_finished()
                && router.hub().stats().subscribers == 0,
        );
        drop(sub_u1);

        // 1d. Queue ALREADY LAGGED when Hub::unsubscribe fires.
        let cur_u2 = router.hub().cursor();
        let sub_u2 = router.hub().subscribe(&[0], Some(cur_u2)).expect("sub_u2");
        for v in 30..=34 {
            let _ = router.handle(Request::new(Method::Post, &format!("/pub?v={}", v)).with_header("Host", "localhost"), &state);
        }
        let head_u2 = router.hub().stats().head;
        router.hub().unsubscribe(sub_u2.id());
        let mut u2_items = Vec::new();
        while let Some(d) = sub_u2.try_next() {
            u2_items.push(d);
        }
        let u2_starts_resync = matches!(u2_items.first(), Some(Delivery::Resync(_)));
        let u2_ends_idle = matches!(u2_items.last(), Some(Delivery::Idle(cur)) if cur.epoch == epoch && cur.seq == head_u2);
        c.ok(
            "bp: unsubscribe on lagged queue preserves Resync then ends with Idle(safe)",
            u2_starts_resync && u2_ends_idle && sub_u2.is_ended() && sub_u2.is_finished(),
        );
        drop(sub_u2);

        // 1e. Sustained overflow (500 events, queue_events=3) keeps queue strictly bounded O(1).
        let sub_ov = router.hub().subscribe(&[0], Some(router.hub().cursor())).expect("sub_ov");
        let lag_ov_before = router.hub().stats().lagged;
        let mut max_seen_len = 0usize;
        let mut j = 0i64;
        while j < 500 {
            router.hub().publish_all(vec![(0, format!("{{\"v\":{}}}", j).into_bytes(), b"00".to_vec())]);
            let qlen = sub_ov.queued();
            if qlen > max_seen_len {
                max_seen_len = qlen;
            }
            j += 1;
        }
        c.ok(
            "bp: sustained overflow keeps queue <= queue_events and increments lagged",
            max_seen_len <= 3 && router.hub().stats().lagged > lag_ov_before,
        );
        drop(sub_ov);

        // 1f. Channel fairness: noisy flood on ch 0 (200 events) does not lag or drop
        //     live ch 1 (5 events in a queue_events=6 hub), even without draining ch 1
        //     during the flood — while evicting ch 1's old entries from the shared ring.
        let mut fair_cfg = default_push_config();
        fair_cfg.replay_events = 8;
        fair_cfg.queue_events = 6;
        fair_cfg.max_subscribers = 8;
        let hub_fair = Hub::new(vec![rev_ch_a().sig().clone(), rev_ch_b().sig().clone()], fair_cfg, epoch);
        let cur_fair = hub_fair.cursor();
        let sub_quiet = hub_fair.subscribe(&[1], Some(cur_fair)).expect("sub_quiet");
        let sub_noisy = hub_fair.subscribe(&[0], Some(cur_fair)).expect("sub_noisy");
        let lag_fair_before = hub_fair.stats().lagged;
        let mut k = 0i64;
        while k < 200 {
            hub_fair.publish_all(vec![(0, format!("{{\"v\":{}}}", k).into_bytes(), b"00".to_vec())]);
            if k % 40 == 0 {
                hub_fair.publish_all(vec![(1, format!("{{\"v\":{}}}", 1000 + k).into_bytes(), b"01".to_vec())]);
            }
            k += 1;
        }
        let mut quiet_vals = Vec::new();
        while let Some(d) = sub_quiet.try_next() {
            if let Delivery::Frame(b) = d {
                quiet_vals.push(s(&b));
            } else {
                quiet_vals.push("NON_FRAME".to_string());
            }
        }
        c.ok(
            "bp: channel fairness live quiet subscriber receives all 5 frames gap-free with no resync",
            quiet_vals.len() == 5
                && quiet_vals[0].contains("\"v\":1000")
                && quiet_vals[1].contains("\"v\":1040")
                && quiet_vals[2].contains("\"v\":1080")
                && quiet_vals[3].contains("\"v\":1120")
                && quiet_vals[4].contains("\"v\":1160")
                && hub_fair.stats().lagged > lag_fair_before,
        );
        // Reconnecting quiet subscriber from pre-flood cursor sees Resync (shared replay ring).
        let sub_quiet_re = hub_fair.subscribe(&[1], Some(cur_fair)).expect("sub_quiet_re");
        let re_first = sub_quiet_re.try_next();
        c.ok(
            "bp: shared replay ring evicted by noisy flood forces resync on stale quiet cursor",
            matches!(re_first, Some(Delivery::Resync(cur)) if cur.seq == hub_fair.stats().head),
        );
        drop(sub_quiet);
        drop(sub_noisy);
        drop(sub_quiet_re);
    }

    // ------------------------------------------------------------------
    // 2. Distinct private vs public outbound event & inbound WS frame limits
    // ------------------------------------------------------------------
    {
        let policy = PolicyDecl::new()
            .roles(&["member"])
            .resource("room", &["view"])
            .allow("room", "view", Who::Member);
        let key = Hmac::new(b"bp-limits-test-key-123456789012!");
        let access = Access::new(policy, SessionConfig::new(key, 600).dangerously_insecure_cookies()).expect("lim access");
        let ch_pub = bp_text_ch("pub_ev");
        let ch_priv = bp_text_ch("priv_ev");
        let router = Router::<RevApp>::secure(access)
            .event_frame_limits(32, 256)
            .ws_client_frame_limits(128, 1024)
            .session_check(rev_session_current)
            .public_post_read("/login", rev_login)
            .public_channel(&ch_pub, rev_allow_member)
            .channel_for(&ch_priv, Guard::new("room", "view"), Audience::All)
            .build()
            .expect("lim router");
        let state = RwLock::new(RevApp::new());
        let hub = router.hub();
        c.ok("lim: public event limit is 32", hub.event_limit_for(0) == 32);
        c.ok("lim: private event limit is 256", hub.event_limit_for(1) == 256);
        c.ok("lim: router ws limits distinct", router.public_ws_frame_limit() == 128 && router.private_ws_frame_limit() == 1024);

        let mut out = Outbox::new(hub.clone());
        // Public channel: 10 B JSON fits ({"m":"aaa"} -> 11 B, hex -> 10 B), 40 B rejected.
        c.ok("lim: pub small event ok", out.publish(&ch_pub, &"aaa".to_string()).is_ok());
        c.ok("lim: pub 40B event refused", out.publish(&ch_pub, &"a".repeat(40)).is_err());
        // Private channel: 80 B event accepted (exceeds public 32 B!), 300 B rejected.
        c.ok("lim: priv 80B event ok (> pub 32B)", out.publish(&ch_priv, &"b".repeat(80)).is_ok());
        c.ok("lim: priv 300B event refused (> priv 256B)", out.publish(&ch_priv, &"b".repeat(300)).is_err());
        drop(out);

        // Inbound WS frame limits: public channel uses 128 (even with session cookie!), private uses 1024.
        let cookie = rev_login_cookie(&router, &state, 1, 1);
        let pub_key = rev_chan_key(&router, "pub_ev");
        let priv_key = rev_chan_key(&router, "priv_ev");
        let r_pub_anon = router.handle(rev_ws_req(&format!("ch={}", pub_key), ""), &state);
        let r_pub_auth = router.handle(rev_ws_req(&format!("ch={}", pub_key), &cookie), &state);
        let r_priv_auth = router.handle(rev_ws_req(&format!("ch={}", priv_key), &cookie), &state);
        c.ok(
            "lim: public WS (anon) gets max_client_frame=128",
            r_pub_anon.stream.as_ref().map(|e| e.max_client_frame) == Some(128),
        );
        c.ok(
            "lim: public WS (authed) still gets max_client_frame=128",
            r_pub_auth.stream.as_ref().map(|e| e.max_client_frame) == Some(128),
        );
        c.ok(
            "lim: private WS (authed) gets max_client_frame=1024",
            r_priv_auth.stream.as_ref().map(|e| e.max_client_frame) == Some(1024),
        );
        drop(r_pub_anon);
        drop(r_pub_auth);
        drop(r_priv_auth);

        // Default router (no explicit override): both tiers use PushConfig::max_event_bytes and ws::MAX_CLIENT_MESSAGE.
        let def_router = demo_router();
        c.ok(
            "lim: defaults fall back to max_event_bytes and MAX_CLIENT_MESSAGE",
            def_router.hub().event_limit_for(0) == default_push_config().max_event_bytes
                && def_router.public_ws_frame_limit() == crate::ws::MAX_CLIENT_MESSAGE
                && def_router.private_ws_frame_limit() == crate::ws::MAX_CLIENT_MESSAGE,
        );
    }
}

/// Exercises the membership-aware channel pattern documented in `server/USAGE.md`:
/// `public_channel` with a live `state.is_member(...)` `allow` check paired with
/// `Outbox::end_streams(EndStreams::of(StreamSubject::member(&allowed.tenant(), p)))`.
/// Unlike `channel_for` (general fixture limits `S-M4`/`W-M4`), a removed-but-still-
/// signed-in member is denied on both SSE and WS reconnect, then allowed again once
/// re-admitted, while an unrelated member stays open and keeps receiving events.
fn membership_aware_lifecycle_checks(c: &mut Checks) {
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

    fn team_ch() -> Channel<i64> {
        Channel::new("team_events", codec::int("v", 0, 10000000))
    }

    fn allow_team_member(cx: &Cx, state: &TeamApp) -> Result<(), ProcError> {
        match cx.subject() {
            Some(subj) if state.is_member(subj.account(), subj.principal()) => Ok(()),
            _ => Err(ProcError::Forbidden),
        }
    }

    fn team_login(cx: &Cx, _state: &TeamApp) -> Result<Response, Error> {
        let p = rev_query_u64(cx, "p")?;
        let a = rev_query_u64(cx, "a").unwrap_or(1);
        let cookie = cx.start_session(p, a, "member")?;
        Ok(Response::plain_text("ok").with_session(cookie))
    }

    fn team_whoami(_cx: &Cx, _state: &TeamApp, allowed: &cascabel_authz::Allowed) -> Result<Response, Error> {
        Ok(Response::plain_text(&format!("p={}", allowed.subject().principal())))
    }

    fn team_pub(cx: &Cx, state: &mut TeamApp, out: &mut Outbox) -> Result<Response, Error> {
        let v = rev_query_u64(cx, "v")? as i64;
        state.version = v;
        if out.publish(&team_ch(), &v).is_err() {
            return Err(Error::internal("publish"));
        }
        Ok(Response::plain_text("ok"))
    }

    fn team_remove(
        cx: &Cx,
        state: &mut TeamApp,
        allowed: &cascabel_authz::Allowed,
        out: &mut Outbox,
    ) -> Result<Response, Error> {
        let p = rev_query_u64(cx, "p")?;
        let v = rev_query_u64(cx, "v")? as i64;
        state.remove_member(allowed.tenant().account(), p);
        state.version = v;
        if out.publish(&team_ch(), &v).is_err() {
            return Err(Error::internal("publish"));
        }
        let target = crate::push::EndStreams::of(crate::push::StreamSubject::member(&allowed.tenant(), p));
        if out.end_streams(target).is_err() {
            return Err(Error::internal("end_streams"));
        }
        Ok(Response::plain_text("removed"))
    }

    fn team_add(
        cx: &Cx,
        state: &mut TeamApp,
        allowed: &cascabel_authz::Allowed,
        out: &mut Outbox,
    ) -> Result<Response, Error> {
        let p = rev_query_u64(cx, "p")?;
        let v = rev_query_u64(cx, "v")? as i64;
        state.add_member(allowed.tenant().account(), p);
        state.version = v;
        if out.publish(&team_ch(), &v).is_err() {
            return Err(Error::internal("publish"));
        }
        Ok(Response::plain_text("added"))
    }

    let policy = crate::access::PolicyDecl::new()
        .roles(&["member"])
        .resource("team", &["view", "manage"])
        .allow("team", "view", crate::access::Who::Member)
        .allow("team", "manage", crate::access::Who::Member);
    let key = cascabel_authz::Hmac::new(b"membership-aware-test-key-12345!");
    let access = crate::access::Access::new(policy, crate::access::SessionConfig::new(key, 600).dangerously_insecure_cookies())
        .expect("team access");
    let router = Router::<TeamApp>::secure(access)
        .public_post_read("/login", team_login)
        .get_for("/whoami", crate::access::Guard::new("team", "view"), team_whoami)
        .public_post_pub("/pub", team_pub)
        .post_for("/members/remove", crate::access::Guard::new("team", "manage"), team_remove)
        .post_for("/members/add", crate::access::Guard::new("team", "manage"), team_add)
        .dangerously_skip_csrf("/members/remove")
        .dangerously_skip_csrf("/members/add")
        .public_channel(&team_ch(), allow_team_member)
        .build()
        .expect("team router");

    let state = RwLock::new(TeamApp { version: 0, members: vec![(1, 1), (1, 2), (1, 3)] });
    let epoch = router.hub().epoch();
    let ch_key = s(&team_ch().sig().key());
    let q = format!("ch={}&since={}.0", ch_key, epoch);

    let c_p1 = rev_cookie_of(&router.handle(
        Request::new(Method::Post, "/login?p=1&a=1").with_header("Host", "localhost"),
        &state,
    ));
    let c_p2 = rev_cookie_of(&router.handle(
        Request::new(Method::Post, "/login?p=2&a=1").with_header("Host", "localhost"),
        &state,
    ));
    let c_admin = rev_cookie_of(&router.handle(
        Request::new(Method::Post, "/login?p=3&a=1").with_header("Host", "localhost"),
        &state,
    ));

    // Open SSE + WS streams for member p=1 and unrelated member p=2.
    let s1_sse = router.handle(rev_sse_req(&q, &c_p1), &state);
    let s1_ws = router.handle(rev_ws_req(&q, &c_p1), &state);
    let s2_sse = router.handle(rev_sse_req(&q, &c_p2), &state);
    let s2_ws = router.handle(rev_ws_req(&q, &c_p2), &state);
    let _ = rev_drain_all(&s1_sse);
    let _ = rev_drain_all(&s1_ws);
    let _ = rev_drain_all(&s2_sse);
    let _ = rev_drain_all(&s2_ws);
    c.ok("mem: 4 initial streams subscribed", router.hub().stats().subscribers == 4);

    // Queue an undelivered event (499) before removal to prove queued output is cleared too.
    let _ = router.handle(Request::new(Method::Post, "/pub?v=499").with_header("Host", "localhost"), &state);

    // Remove p=1 via Outbox::end_streams WITHOUT logging out p=1's session.
    let rm = router.handle(
        Request::new(Method::Post, "/members/remove?p=1&v=500")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_admin),
        &state,
    );
    let post_rm_head = router.hub().stats().head;
    c.ok("mem: remove returns 200 and drops p=1 slots", rm.status == 200 && router.hub().stats().subscribers == 2);

    // 1) Open SSE & WS streams for p=1 ended cleanly with terminal Resync only (0 post-removal events).
    let (d1_sse, end1_sse, fin1_sse) = rev_drain_all(&s1_sse);
    let (d1_ws, end1_ws, fin1_ws) = rev_drain_all(&s1_ws);
    c.ok(
        "mem: p=1 SSE closed with single terminal Resync and 0 post-removal events",
        end1_sse && fin1_sse && rev_is_resync_only(&d1_sse, epoch, post_rm_head),
    );
    c.ok(
        "mem: p=1 WS closed with single terminal Resync and 0 post-removal events",
        end1_ws && fin1_ws && rev_is_resync_only(&d1_ws, epoch, post_rm_head),
    );

    // Verify p=1's cookie session is STILL logged in (we did NOT log out p=1).
    let who = router.handle(
        Request::new(Method::Get, "/whoami")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_p1),
        &state,
    );
    c.ok("mem: p=1 session cookie remains signed in", who.status == 200 && s(&who.body) == "p=1");

    // 2) Removed-but-still-signed-in p=1 reconnects: DENIED on both SSE and WS, 0 events.
    let re_sse = router.handle(rev_sse_req(&format!("ch={}", ch_key), &c_p1), &state);
    let re_ws = router.handle(rev_ws_req(&format!("ch={}", ch_key), &c_p1), &state);
    c.ok("mem: removed signed-in p=1 SSE reconnect denied (0 events)", rev_is_denied_sse(&re_sse));
    c.ok("mem: removed signed-in p=1 WS reconnect denied (0 events)", rev_is_denied_ws(&re_ws));
    c.ok("mem: denied reconnects leave subscriber count unchanged", router.hub().stats().subscribers == 2);

    // 3) Unrelated member p=2 remained open and received 499 and 500.
    let (d2_sse, end2_sse, _) = rev_drain_all(&s2_sse);
    let (d2_ws, end2_ws, _) = rev_drain_all(&s2_ws);
    c.ok(
        "mem: unrelated p=2 SSE stayed open and received 499 and 500",
        !end2_sse && d2_sse.iter().any(|d| rev_frame_has_val(d, 499)) && d2_sse.iter().any(|d| rev_frame_has_val(d, 500)),
    );
    c.ok(
        "mem: unrelated p=2 WS stayed open and received 499 and 500",
        !end2_ws && d2_ws.iter().any(|d| rev_frame_has_val(d, 499)) && d2_ws.iter().any(|d| rev_frame_has_val(d, 500)),
    );

    // 4) Re-admit p=1: reconnect succeeds on SSE and WS with Resync first.
    let add = router.handle(
        Request::new(Method::Post, "/members/add?p=1&v=501")
            .with_header("Host", "localhost")
            .with_header("Cookie", &c_admin),
        &state,
    );
    let add_head = router.hub().stats().head;
    c.ok("mem: re-admit returns 200", add.status == 200);

    let ok_sse = router.handle(rev_sse_req(&format!("ch={}", ch_key), &c_p1), &state);
    let ok_ws = router.handle(rev_ws_req(&format!("ch={}", ch_key), &c_p1), &state);
    c.ok(
        "mem: re-admitted p=1 SSE and WS admitted",
        ok_sse.status == 200 && has_subscription(&ok_sse) && ok_ws.status == 101 && has_subscription(&ok_ws),
    );
    let (ok_d_sse, ok_end_sse, _) = rev_drain_all(&ok_sse);
    let (ok_d_ws, ok_end_ws, _) = rev_drain_all(&ok_ws);
    c.ok(
        "mem: re-admitted p=1 SSE starts with Resync(head)",
        !ok_end_sse && rev_is_resync_only(&ok_d_sse, epoch, add_head),
    );
    c.ok(
        "mem: re-admitted p=1 WS starts with Resync(head)",
        !ok_end_ws && rev_is_resync_only(&ok_d_ws, epoch, add_head),
    );

    // Subsequent publish reaches both re-admitted p=1 and unrelated p=2.
    let _ = router.handle(Request::new(Method::Post, "/pub?v=502").with_header("Host", "localhost"), &state);
    let (p1_live, _, _) = rev_drain_all(&ok_sse);
    let (p1_ws_live, _, _) = rev_drain_all(&ok_ws);
    let (p2_live, p2_end, _) = rev_drain_all(&s2_sse);
    c.ok(
        "mem: post-readmit event 502 delivered to p=1 (SSE+WS) and p=2 (SSE)",
        p1_live.iter().any(|d| rev_frame_has_val(d, 502))
            && p1_ws_live.iter().any(|d| rev_frame_has_val(d, 502))
            && !p2_end
            && p2_live.iter().any(|d| rev_frame_has_val(d, 502)),
    );
}
