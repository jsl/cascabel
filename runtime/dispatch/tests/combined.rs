//! In-process test only. Fixture authentication must never be served.
use cascabel::{Access, Allowed, Cx, Error, Guard, Method, Outbox, PolicyDecl, Request, Response,
               Router, SessionConfig, Who, root};
use cascabel_authz::Hmac;
use cascabel_command::{CommandError, Table};
use cascabel_delivery::{bind, receipt_entity, Commands, Failure, Outcome};
use cascabel_dispatch::{Dispatch, Poll};
use cascabel_link::Links;
use db_query::{Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use std::time::{Duration, Instant};

type App = Commands<MemBackend>;

fn fixture_login(cx: &Cx, _: &mut App) -> Result<Response, Error> {
    Ok(Response::new(200).with_session(cx.start_session(7, 8, "member")?))
}

fn apply(cx: &Cx, app: &mut App, allowed: &Allowed, _: &mut Outbox) -> Result<Response, Error> {
    let key = cx.header("Idempotency-Key").unwrap_or("");
    let result = app.execute(allowed, "add_v1", key, cx.request().body.clone(),
        |_| Ok::<(), CommandError<()>>(()),
        |changes, input| {
            let id = changes.insert(0, &[(2, Value::Blob(input.to_vec()))])?;
            Ok(Outcome { bytes: id.to_string().into_bytes(), effect: Some(input.to_vec()) })
        });
    Ok(match result {
        Ok(reply) => Response::new(if reply.replayed { 200 } else { 201 }).body(reply.bytes),
        Err(Failure::Conflict) => Response::new(409),
        Err(_) => Response::new(500),
    })
}

fn deadline() -> Instant { Instant::now() + Duration::from_secs(10) }

fn post(path: &str, cookie: &str, input: &[u8]) -> Request {
    Request::new(Method::Post, path).with_header("Host", "localhost")
        .with_header("Cookie", cookie).with_header("Idempotency-Key", "client_0001").with_body(input)
}

/// `post` with the session's CSRF token, as a page's form or the client runtime sends it.
fn post_as(path: &str, cookie: &str, token: &str, input: &[u8]) -> Request {
    post(path, cookie, input).with_header("X-Cascabel-Csrf", token)
}

fn receive(mut poll: Poll) -> Response {
    loop {
        match poll {
            Poll::Waiting(ticket) => {
                std::thread::yield_now();
                poll = ticket.poll();
            }
            Poll::Done(done) => return done.response.unwrap(),
        }
    }
}

fn main() {
    let policy = PolicyDecl::new().roles(&["member"]).resource("item", &["create"])
        .allow("item", "create", Who::Member);
    let access = Access::new(policy, SessionConfig::new(Hmac::new(b"fixture only"), 600)).unwrap();
    let integer = |name: &str| FieldDef { name: name.to_string(), nullable: false, default: None,
                                          ty: FieldType::Int { min: 1, max: 999 } };
    let item = EntityDef { name: "item".to_string(), fields: vec![integer("account"), integer("owner"),
        FieldDef { name: "data".to_string(), ty: FieldType::Blob { max_len: 256 }, nullable: false, default: None }],
        uniques: Vec::new(), checks: Vec::new() };
    let schema = Schema::new(vec![item, receipt_entity()]).ok().unwrap();
    let mut config = default_config();
    config.readers = 1;
    let mut db = Db::open(MemBackend::new(), schema, Vec::new(), config).ok().unwrap();
    assert!(db.migrate(MigratePolicy::Safe).is_ok());
    let table = Table { entity: "item", resource: 0, read: 1, create: 0, update: 2, delete: 3,
                        account: "account", owner: Some("owner") };
    let (store, mut relay) = bind(db.split(), access.policy().clone(), vec![table]).unwrap();
    let add = root().lit("add");
    let builder = Router::secure(access).public_post("/fixture", fixture_login)
        .post_for(&add, Guard::new("item", "create"), apply);
    let linked = Links::new().form("add button", &add, "item.create").link(builder).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let worker = wakes.clone();
    let router = linked.into_router();
    let access = router.access().cloned().unwrap();
    let pool = Dispatch::new(router, store, 1, 4, move || {
        worker.fetch_add(1, Ordering::SeqCst);
    }).unwrap();
    let denied = receive(pool.submit(1, post("/add", "", b"x"), deadline()));
    assert!(denied.status == 401 || denied.status == 403);
    let login = receive(pool.submit(2, post("/fixture", "", b""), deadline()));
    let cookie = login.set_cookie().unwrap().split(';').next().unwrap().to_string();
    let token = access.csrf_token_for_cookie(&cookie).unwrap();
    let first = pool.submit(3, post_as("/add", &cookie, &token, b"move"), deadline());
    let limit = deadline();
    while wakes.load(Ordering::SeqCst) < 3 && Instant::now() < limit { std::thread::yield_now(); }
    match first {
        Poll::Waiting(ticket) => { assert!(ticket.disconnect().started); }
        Poll::Done(_) => panic!("unexpected rejection"),
    }
    let replay = receive(pool.submit(4, post_as("/add", &cookie, &token, b"move"), deadline()));
    assert!(replay.status == 200 && replay.body == b"1");
    assert!(receive(pool.submit(5, post_as("/add", &cookie, &token, b"other"), deadline())).status == 409);
    assert!(db.read(|tx| tx.count(0, Filter::All)).ok() == Some(1));
    assert!(relay.forward_one(|e| {
        assert!(e.account == 8 && e.principal == 7 && e.body == b"move");
        Ok(())
    }).ok() == Some(Some(1)));
    assert!(pool.drain(deadline()));
    println!("linked secure POST: lost reply, replay, conflict and one committed intent passed");
}
