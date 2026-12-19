//! Self-check of cascabel_fetch_queue (Rust dialect; run by check-with-rattle.sh and
//! tools/agent/check as `fetch_queue_check`).
//!
//! A call and a webhook delivery posted in the app's transaction (commit and rollback), the
//! worker sending them to a live HTTP sink on 127.0.0.1 (a port of `CASCABEL_TEST_PORTS`,
//! default 4900-5299), the outbox key sent as `Idempotency-Key` on every attempt, the
//! authorization added at send time and never stored, retries on 503 (the webhook on its
//! proved schedule), a permanent 400, an undeclared endpoint refused, the signature checked
//! by `Inbound::verify`, and the client's log through `ToLog` with no URL or key in it.
//! Last line: `N checks, M failed`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use cascabel_authz::Hmac;
use cascabel_fetch_queue::{attempt_call, call_outbox, hook_outbox, send_call, send_hook, Attempt, Call, HookPost, SendsHooks, SendsHttp};
use cascabel_fetch_shell::{
    Body, Client, ContentType, Endpoint, EndpointId, FetchError, FetchEvent, FetchLog, Inbound, MemoryLog, Method,
    OutboundDecl, OutboundHook, PlainTcp, RequestBuilder, Scheme, SystemResolver, ToLog, WebhookDecl,
};
use cascabel_jobs_worker::{db_error, entities, outbox_entities, Clock, Jobs, Key, ManualClock, NoLog as JobsNoLog, Parcel, Registry};
use cascabel_observe::{Level, Log, LogValue};
use db_query::{DbError, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn port_range(lo: u16, hi: u16) -> (u16, u16) {
    let text = match std::env::var("CASCABEL_TEST_PORTS") {
        Ok(t) => t,
        Err(_) => return (lo, hi),
    };
    let mut parts = text.split('-');
    let a = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    let b = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    match (a, b) {
        (Some(a), Some(b)) if a <= b => (a, b),
        _ => (lo, hi),
    }
}

/// One request as the sink saw it: the head (request line and headers) and the body.
#[derive(Clone)]
struct Seen {
    head: String,
    body: Vec<u8>,
}

impl Seen {
    fn line(&self) -> &str {
        self.head.lines().next().unwrap_or("")
    }

    fn header(&self, name: &str) -> Option<String> {
        for l in self.head.lines().skip(1) {
            if let Some((n, v)) = l.split_once(':') {
                if n.trim().eq_ignore_ascii_case(name) {
                    return Some(String::from(v.trim()));
                }
            }
        }
        None
    }

    fn headers(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        for l in self.head.lines().skip(1) {
            if let Some((n, v)) = l.split_once(':') {
                out.push((n.trim().to_ascii_lowercase().into_bytes(), v.trim().as_bytes().to_vec()));
            }
        }
        out
    }
}

/// A tiny HTTP server: answers each request with the next status of `script` (200 when it
/// is empty) and records what it received.
struct Sink {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    script: Arc<Mutex<Vec<u16>>>,
}

fn start_sink() -> Sink {
    let (lo, hi) = port_range(4900, 5299);
    let mut port = lo;
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => break l,
            Err(_) => {
                port += 1;
                if port > hi {
                    panic!("no free port in the test range (CASCABEL_TEST_PORTS)");
                }
            }
        }
    };
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::new(Mutex::new(Vec::new()));
    let script: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(Vec::new()));
    let (s2, sc2) = (seen.clone(), script.clone());
    std::thread::spawn(move || loop {
        let (mut stream, _) = match listener.accept() {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break Some(p);
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let end = match head_end {
            Some(e) => e,
            None => continue,
        };
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        let seen_head = Seen { head: head.clone(), body: Vec::new() };
        let length = seen_head.header("content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        let mut body = buf[end + 4..].to_vec();
        while body.len() < length {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
            }
        }
        s2.lock().unwrap().push(Seen { head, body });
        let status = {
            let mut s = sc2.lock().unwrap();
            if s.is_empty() { 200 } else { s.remove(0) }
        };
        let reply = format!("HTTP/1.1 {} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok", status);
        let _ = stream.write_all(reply.as_bytes());
    });
    Sink { port, seen, script }
}

/// The app's state: its client (logging to `log`), a token for `authorize`, its hooks.
struct App {
    client: Client,
    token: Vec<u8>,
    hooks: Vec<OutboundHook>,
}

impl SendsHttp for App {
    fn client(&self) -> &Client {
        &self.client
    }
    fn authorize(&self, _endpoint: EndpointId, b: RequestBuilder) -> Result<RequestBuilder, FetchError> {
        let mut v = b"Bearer ".to_vec();
        v.extend_from_slice(&self.token);
        b.header(b"Authorization", &v)
    }
}

impl SendsHooks for App {
    fn hooks(&self) -> &[OutboundHook] {
        &self.hooks
    }
}

fn scheme() -> WebhookDecl {
    WebhookDecl::new(b"order_events", b"Hook-Signature", b"Hook-Timestamp", 300).ok().unwrap().with_id_header(b"Hook-Id").ok().unwrap()
}

const HOOK_KEY: &[u8] = b"whsec-queue-check-key-0123";

fn open() -> Db<MemBackend> {
    let mut all = vec![EntityDef {
        name: String::from("order"),
        fields: vec![FieldDef { name: String::from("number"), ty: FieldType::Int { min: 0, max: 1000000 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    }];
    all.extend(entities());
    all.extend(outbox_entities());
    let mut db = Db::open(MemBackend::new(), Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    db
}

fn registry() -> Registry<App> {
    Registry::new()
        .deliver(&call_outbox("charge").ok().unwrap(), send_call::<App>)
        .deliver(&hook_outbox("order_hook").ok().unwrap(), send_hook::<App>)
}

fn charge(n: u64) -> Call {
    Call::post(b"payments", ContentType::Json, format!("{{\"order\":{}}}", n).into_bytes()).segment(b"charges").query(b"order", n.to_string().as_bytes())
}

/// Writes an order and posts its call in one transaction.
fn order_tx(db: &mut Db<MemBackend>, jobs: &Jobs, n: u64, key: &str, call: Call, fail_after: bool) -> Result<(i64, bool), DbError> {
    let jobs = jobs.clone();
    let key = Key::new(key.as_bytes()).unwrap();
    db.transaction(move |tx| {
        let def = tx.schema().entity(0).unwrap().clone();
        let mut cs = Changeset::for_insert(&def);
        cs.put(0, Value::Int(n as i64));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)?;
        let posted = jobs.post(tx, &call_outbox("charge").ok().unwrap(), &key, &call).map_err(db_error)?;
        if fail_after {
            return Err(DbError::Rule(String::from("app.refused")));
        }
        Ok((posted.parcel(), posted.deduped()))
    })
}

fn hook_tx(db: &mut Db<MemBackend>, jobs: &Jobs, key: &str, post: HookPost) -> Result<i64, DbError> {
    let jobs = jobs.clone();
    let key = Key::new(key.as_bytes()).unwrap();
    db.transaction(move |tx| jobs.post(tx, &hook_outbox("order_hook").ok().unwrap(), &key, &post).map_err(db_error).map(|p| p.job()))
}

struct Recorder {
    entries: Mutex<Vec<(Level, &'static str, Vec<String>)>>,
}

impl Log for Recorder {
    fn log(&self, level: Level, event: &'static str, fields: &[(&'static str, LogValue)]) {
        let mut shown = Vec::new();
        for (name, value) in fields.iter() {
            let v = match value {
                LogValue::Int(v) => format!("{}", v),
                LogValue::Uint(v) => format!("{}", v),
                LogValue::Flag(v) => format!("{}", v),
                LogValue::Code(v) => format!("{}", v),
            };
            shown.push(format!("{}={}", name, v));
        }
        self.entries.lock().unwrap().push((level, event, shown));
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let t0: u64 = 1_700_000_000_000;

    // ---- the parcels
    let call = charge(42);
    let mut bytes = Vec::new();
    call.encode(&mut bytes);
    let back = Call::decode(&bytes);
    let mut again = Vec::new();
    if let Some(b) = &back {
        b.encode(&mut again);
    }
    c.check(back.is_some() && again == bytes, "Call: round trip");
    let mut longer = bytes.clone();
    longer.push(0);
    c.check(Call::decode(&longer).is_none() && Call::decode(&bytes[..bytes.len() - 1]).is_none(), "Call: trailing or missing bytes refused");
    let hp = HookPost { hook: b"order_events".to_vec(), body: b"{\"id\":1}".to_vec() };
    let mut hb = Vec::new();
    hp.encode(&mut hb);
    c.check(HookPost::decode(&hb) == Some(hp.clone()), "HookPost: round trip");

    // ---- the app
    let sink = start_sink();
    println!("queue sink on 127.0.0.1:{}", sink.port);
    let mut decl = OutboundDecl::new();
    let payments = Endpoint::new(b"payments", Scheme::Http, b"127.0.0.1", b"/v1").ok().unwrap().port(sink.port).ok().unwrap()
        .allow(Method::Post).internal().timeout_ms(2000).ok().unwrap().retries(0).ok().unwrap();
    let _ = decl.add(payments);
    let hooks_ep = Endpoint::new(b"hooks", Scheme::Http, b"127.0.0.1", b"/hooks").ok().unwrap().port(sink.port).ok().unwrap()
        .allow(Method::Post).internal().timeout_ms(2000).ok().unwrap().retries(0).ok().unwrap();
    let hooks_id = decl.add(hooks_ep).ok().unwrap();
    let flog = Arc::new(MemoryLog::new());
    let app = App {
        client: Client::with(decl.clone(), Box::new(PlainTcp), Box::new(SystemResolver)).logging(flog.clone()),
        token: b"tok_live_secret".to_vec(),
        hooks: vec![OutboundHook { scheme: scheme(), endpoint: hooks_id, key: Hmac::new(HOOK_KEY) }],
    };
    let mut db = open();
    let clock = ManualClock::at(t0);
    let reg = registry();
    let jobs = reg.open(db.schema(), Arc::new(clock.clone()), Arc::new(JobsNoLog)).ok().unwrap();
    let orders = |db: &Db<MemBackend>| db.read(|tx| tx.count(0, Filter::All)).unwrap_or(999);

    // ---- one transaction
    let first = order_tx(&mut db, &jobs, 1, "order-0001-charge", charge(1), false);
    c.check(matches!(first, Ok((_, false))) && orders(&db) == 1, "commit: the order and its call");
    let rolled = order_tx(&mut db, &jobs, 2, "order-0002-charge", charge(2), true);
    c.check(rolled.is_err() && orders(&db) == 1 && jobs.parcels(&db).map(|p| p.len()).unwrap_or(0) == 1, "rollback: neither");
    c.check(sink.seen.lock().unwrap().is_empty(), "nothing is sent from inside the transaction");
    let stored = jobs.parcels(&db).unwrap_or_default();
    c.check(stored.len() == 1 && stored[0].bytes == bytes.len() - "42".len() * 2 + "1".len() * 2, "the stored call is the encoded Call");

    // ---- the worker makes the call
    let ran = reg.work_one(&mut db, &jobs, &app);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(2))), "worker: called and done");
    let seen = sink.seen.lock().unwrap().clone();
    c.check(seen.len() == 1 && seen[0].line() == "POST /v1/charges?order=1 HTTP/1.1", "worker: the declared endpoint, path and query");
    c.check(seen.len() == 1 && seen[0].header("idempotency-key").as_deref() == Some("order-0001-charge"), "worker: the outbox key as Idempotency-Key");
    c.check(seen.len() == 1 && seen[0].header("authorization").as_deref() == Some("Bearer tok_live_secret") && seen[0].body == b"{\"order\":1}".to_vec(), "worker: authorization added at send time, the body as posted");
    let stored_bytes: Vec<u8> = {
        let outbox = db.schema().find(cascabel_jobs_worker::OUTBOX).unwrap();
        db.read(move |tx| tx.get(outbox, 1)).ok().flatten().and_then(|r| match r.get(2) {
            Some(Value::Blob(b)) => Some(b.clone()),
            _ => None,
        }).unwrap_or_default()
    };
    c.check(!stored_bytes.is_empty() && !stored_bytes.windows(15).any(|w| w == b"tok_live_secret"), "the token is not in the stored row");
    c.check(jobs.parcels(&db).map(|p| p[0].delivered).unwrap_or(false), "the parcel is delivered");

    // ---- 503: retried on the backoff with the same key; then 200
    sink.script.lock().unwrap().push(503);
    let _ = order_tx(&mut db, &jobs, 3, "order-0003-charge", charge(3), false);
    let ran = reg.work_one(&mut db, &jobs, &app);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(0))), "503: ready again (retry)");
    c.check(matches!(reg.work_one(&mut db, &jobs, &app), Ok(None)), "503: not before the backoff");
    clock.advance(10_000);
    let ran = reg.work_one(&mut db, &jobs, &app);
    c.check(matches!(&ran, Ok(Some(x)) if x.attempt == 2 && matches!(x.stored, Ok(2))), "503 then 200: done on attempt 2");
    let keys: Vec<Option<String>> = sink.seen.lock().unwrap()[1..].iter().map(|s| s.header("idempotency-key")).collect();
    c.check(keys == vec![Some(String::from("order-0003-charge")), Some(String::from("order-0003-charge"))], "both attempts carried the same key");

    // ---- 400: permanent; an undeclared endpoint: permanent, nothing sent
    sink.script.lock().unwrap().push(400);
    let _ = order_tx(&mut db, &jobs, 4, "order-0004-charge", charge(4), false);
    let ran = reg.work_one(&mut db, &jobs, &app);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(3))), "400: dead after one attempt");
    let before = sink.seen.lock().unwrap().len();
    let _ = order_tx(&mut db, &jobs, 5, "order-0005-charge", Call::new(b"gone", Method::Get), false);
    let ran = reg.work_one(&mut db, &jobs, &app);
    c.check(matches!(&ran, Ok(Some(x)) if matches!(x.stored, Ok(3))) && sink.seen.lock().unwrap().len() == before, "an undeclared endpoint: dead, nothing sent");
    c.check(matches!(attempt_call(&app, &Call::new(b"gone", Method::Get), &Key::new(b"abcdefgh").unwrap()), Attempt::Permanent(None, "fetch.request.unknown_endpoint")), "attempt_call: unknown endpoint code");

    // ---- a webhook delivery: signed, key as id, 503 waits the proved 10 s, then delivered
    sink.script.lock().unwrap().push(503);
    let job = hook_tx(&mut db, &jobs, "evt-0001-paid", HookPost { hook: b"order_events".to_vec(), body: b"{\"paid\":1}".to_vec() }).unwrap_or(0);
    let ran = reg.work_one(&mut db, &jobs, &app);
    c.check(matches!(&ran, Ok(Some(x)) if x.id == job && matches!(x.stored, Ok(0))), "hook 503: ready again");
    let run_at = jobs.all(&db).unwrap_or_default().into_iter().find(|j| j.id == job).map(|j| j.run_at).unwrap_or(0);
    c.check(run_at == clock.now_ms() + 10_000, "hook 503: waits retry_delay(1) = 10 s");
    clock.advance(10_000);
    let ran = reg.work_one(&mut db, &jobs, &app);
    c.check(matches!(&ran, Ok(Some(x)) if x.id == job && matches!(x.stored, Ok(2))), "hook: delivered on attempt 2");
    let last = sink.seen.lock().unwrap().last().cloned();
    let inbound = Inbound::new(scheme(), Hmac::new(HOOK_KEY));
    let verified = match &last {
        Some(s) => inbound.verify(&s.headers(), Body::new(s.body.clone()), cascabel_fetch_shell::unix_now()).is_ok(),
        None => false,
    };
    c.check(verified, "hook: the receiver's Inbound::verify accepts it");
    c.check(last.as_ref().map(|s| s.header("hook-id").as_deref() == Some("evt-0001-paid") && s.header("idempotency-key").as_deref() == Some("evt-0001-paid")).unwrap_or(false), "hook: the key is the id and the Idempotency-Key");

    // ---- the client's log: endpoint indexes, codes and numbers only
    let ev = flog.events();
    c.check(ev.iter().filter(|e| matches!(e, FetchEvent::Answered { endpoint: 0, method: "POST", status: 503, .. })).count() == 1
        && ev.iter().filter(|e| matches!(e, FetchEvent::Answered { endpoint: 1, status: 200, .. })).count() == 1, "log: answers by endpoint index and status");
    let rec = ToLog(Recorder { entries: Mutex::new(Vec::new()) });
    for e in ev.iter() {
        rec.record(*e);
    }
    let entries = rec.0.entries.lock().unwrap();
    let all: String = entries.iter().map(|e| e.2.join(" ")).collect::<Vec<_>>().join(" ");
    c.check(entries.len() == ev.len() && entries.iter().all(|e| e.1 == "fetch_answered" || e.1 == "fetch_failed"), "ToLog: one entry per attempt");
    c.check(!all.contains('/') && !all.contains('?') && !all.contains("order-0") && !all.contains("tok_") && !all.contains("127.0.0.1"), "ToLog: no path, query, key, token or host in any field");
    c.check(entries.iter().any(|e| e.1 == "fetch_answered" && e.0 == Level::Warn && e.2.contains(&String::from("status=503"))), "ToLog: a 5xx is a warning");

    db.shutdown();
    println!("fetch queue self-check: {} passed, {} failed", c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
