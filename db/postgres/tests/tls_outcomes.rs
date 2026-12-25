//! Commit outcomes over verified TLS to a real, disposable PostgreSQL that refuses plaintext
//! (scripts/check-tls-outcomes.sh). A TCP proxy between the pool and the server loses, cuts or
//! damages the encrypted record that carries COMMIT or its answer; it cannot read either. The
//! durable state is always read back over a separate connection that does not use the proxy.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use db_postgres::Column::Required as R;
use db_postgres::{AppendError, LookupKey, NativeValue as V, PageType as P, Password, PgBackend, PgConfig, PgPool, PgPoolConfig,
    PgTlsRoots, PooledCommitOutcome as Outcome, PooledPendingAppend, VersionedRelation};
use db_query::DbError;

use crate::Checks;

/// A COMMIT query message (12 bytes) in a TLS 1.3 record: one byte of type and a tag of 16 more.
const COMMIT_RECORD: usize = 29;

const FIELDS: [(&str, db_postgres::Column); 3] = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("data", R(P::Jsonb))];

fn rel(table: &str) -> VersionedRelation<'_> {
    VersionedRelation { table, fields: &FIELDS }
}

/// What to do, once, from the next bytes the client sends.
#[derive(Clone, Copy, PartialEq)]
enum Cut {
    /// Close both sides; the server never gets the record.
    Undelivered,
    /// The server answers, the client gets nothing.
    ReplyLost,
    /// The client gets only the first bytes of the answer's record.
    ReplyShort,
    /// One bit of the answer is changed: TLS must refuse it.
    ReplyDamaged,
}

#[derive(Default)]
struct Shared {
    plan: Mutex<Option<Cut>>,
    open: Mutex<Vec<TcpStream>>,
    connections: AtomicUsize,
    /// Sizes of the encrypted records the client sent since the last plan was made.
    records: Mutex<Vec<usize>>,
    /// Cut connections that the client has not closed yet.
    draining: AtomicUsize,
    /// Bytes from the client that held a plaintext COMMIT or password message.
    readable: AtomicUsize,
}

struct Proxy {
    port: u16,
    shared: Arc<Shared>,
}

fn close(a: &TcpStream, b: &TcpStream) {
    let _ = a.shutdown(Shutdown::Both);
    let _ = b.shutdown(Shutdown::Both);
}

impl Proxy {
    fn start(upstream: u16) -> Option<Proxy> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let (Ok(client), Ok(server)) = (client, TcpStream::connect(("127.0.0.1", upstream))) else { continue };
                state.connections.fetch_add(1, Ordering::SeqCst);
                for s in [&client, &server] {
                    if let Ok(s) = s.try_clone() { state.open.lock().unwrap().push(s); }
                }
                let state = state.clone();
                std::thread::spawn(move || relay(client, server, state));
            }
        });
        Some(Proxy { port, shared })
    }

    fn plan(&self, cut: Option<Cut>) {
        self.shared.records.lock().unwrap().clear();
        *self.shared.plan.lock().unwrap() = cut;
    }

    /// The sizes of the records sent since `plan`, once the client has closed every cut connection.
    fn records(&self) -> Option<Vec<usize>> {
        let start = std::time::Instant::now();
        while self.shared.draining.load(Ordering::SeqCst) != 0 {
            if start.elapsed().as_secs() >= 10 { return None; }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Some(self.shared.records.lock().unwrap().clone())
    }

    fn drop_all(&self) {
        for s in self.shared.open.lock().unwrap().drain(..) { let _ = s.shutdown(Shutdown::Both); }
    }
}

/// The payload sizes of the encrypted records completed by `bytes`; `held` keeps an incomplete one.
/// Sizes and types of TLS records are readable, their content is not.
fn encrypted(held: &mut Vec<u8>, bytes: &[u8]) -> Vec<usize> {
    held.extend_from_slice(bytes);
    let mut sizes = Vec::new();
    // The SSLRequest message before the handshake: no TLS record starts with a zero.
    if held.len() >= 8 && held[0] == 0 { held.drain(..8); }
    while held.len() >= 5 {
        let size = usize::from(held[3]) << 8 | usize::from(held[4]);
        if held.len() < 5 + size { break; }
        if held[0] == 23 { sizes.push(size); }
        held.drain(..5 + size);
    }
    sizes
}

fn relay(client: TcpStream, server: TcpStream, state: Arc<Shared>) {
    let (Ok(mut from_client), Ok(mut from_server)) = (client.try_clone(), server.try_clone()) else { return };
    let (Ok(mut to_client), Ok(mut to_server)) = (client.try_clone(), server.try_clone()) else { return };
    let reply: Arc<Mutex<Option<Cut>>> = Arc::new(Mutex::new(None));
    let planned = reply.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 65536];
        while let Ok(n) = from_server.read(&mut buf) {
            if n == 0 { break; }
            let cut = *planned.lock().unwrap();
            let end = match cut {
                None => n,
                Some(Cut::ReplyShort) => n.min(9),
                Some(Cut::ReplyDamaged) => { buf[n - 1] ^= 1; n }
                Some(_) => 0,
            };
            if to_client.write_all(&buf[..end]).is_err() || matches!(cut, Some(Cut::ReplyShort | Cut::ReplyLost)) { break; }
        }
        // After a cut the client may still send, and is still counted.
        if planned.lock().unwrap().is_some() {
            let _ = from_server.shutdown(Shutdown::Both);
            let _ = to_client.shutdown(Shutdown::Write);
        } else {
            close(&from_server, &to_client);
        }
    });
    let mut buf = vec![0u8; 65536];
    let (mut held, mut cut_here, mut delivers) = (Vec::new(), false, true);
    while let Ok(n) = from_client.read(&mut buf) {
        if n == 0 { break; }
        state.records.lock().unwrap().extend(encrypted(&mut held, &buf[..n]));
        if buf[..n].windows(7).any(|w| w == b"COMMIT\0") || buf[..n].windows(13).any(|w| w == b"SCRAM-SHA-256") {
            state.readable.fetch_add(1, Ordering::SeqCst);
        }
        let cut = state.plan.lock().unwrap().take();
        if cut.is_some() {
            cut_here = true;
            state.draining.fetch_add(1, Ordering::SeqCst);
        }
        // Before the server's side closes: the other thread then leaves the client's side open.
        if cut.is_some() { *reply.lock().unwrap() = cut; }
        if cut == Some(Cut::Undelivered) {
            delivers = false;
            let _ = server.shutdown(Shutdown::Both);
            let _ = client.shutdown(Shutdown::Write);
        }
        if delivers && to_server.write_all(&buf[..n]).is_err() {
            if !cut_here { break; }
            delivers = false;
        }
    }
    close(&client, &server);
    if cut_here { state.draining.fetch_sub(1, Ordering::SeqCst); }
}

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn config(port: u16, roots: Option<&[u8]>) -> Option<PgConfig> {
    let c = PgConfig::new("127.0.0.1", port, &var("CASCABEL_PG_USER"), &var("CASCABEL_PG_DATABASE"), "cbt_pages")
        .with_password(Password::new(var("CASCABEL_PG_PASSWORD"))).with_read_timeout_ms(8000);
    Some(match roots { Some(pem) => c.with_tls(PgTlsRoots::from_roots_pem(pem).ok()?), None => c })
}

fn pool(config: PgConfig) -> Option<PgPool> {
    let sizes = PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 4, acquire_timeout_ms: 5000, max_idle_ms: 60000 };
    PgPool::new(PgBackend::new(config).ok()?, sizes).ok()
}

fn stage(p: &PgPool, key: &[u8; 16], expected: i32) -> Result<PooledPendingAppend, AppendError> {
    let row = [V::Uuid(key), V::Int4(expected + 1), V::Jsonb("1")];
    p.stage_versioned("tls:", key, expected, rel("journal"), &[&row], rel("summary"), &row)
}

/// The stored version, read by a new session of its own; 0 without a row, -1 on an error.
fn stored(direct: &PgBackend, key: &[u8; 16]) -> i64 {
    match direct.lookup("summary", "owner_id", LookupKey::Uuid(key), &[("revision", R(P::Int4))]) {
        Ok(None) => 0,
        Ok(Some(row)) => match row.as_slice() { [_, db_schema::Value::Int(n)] => *n, _ => -1 },
        Err(_) => -1,
    }
}

fn show(o: &Outcome) -> String {
    match o {
        Outcome::Committed => "Committed".to_string(),
        Outcome::NotCommitted(e) => format!("NotCommitted: {}", db_query::describe(e)),
        Outcome::Unknown { error, .. } => format!("Unknown: {}", db_query::describe(error)),
    }
}

pub fn run(c: &mut Checks, pki: &str) {
    let read = |name: &str| std::fs::read(format!("{}/{}", pki, name)).unwrap_or_default();
    let (roots, stranger) = (read("ca.pem"), read("other-ca.pem"));
    let port: u16 = var("CASCABEL_PG_PORT").parse().unwrap_or(0);
    if var("CASCABEL_PG_DATABASE") != "cascabel_disposable" {
        return c.fail("outcomes: needs CASCABEL_PG_DATABASE=cascabel_disposable".to_string());
    }
    let (Some(proxy), Some(direct)) = (Proxy::start(port), config(port, Some(&roots)).and_then(|x| PgBackend::new(x).ok())) else {
        return c.fail("outcomes: no proxy or configuration".to_string());
    };
    let through = |roots| config(proxy.port, roots).and_then(pool);

    // The server takes no plaintext session, and the client no certificate it cannot verify.
    for (roots, what, why) in [(None, "plaintext is refused by the server", "no encryption"), (Some(stranger.as_slice()), "an unknown root is refused by the client", "certificate")] {
        let r = through(roots).map(|p| stage(&p, &[1; 16], 0).map(|_| ()));
        let text = match &r { Some(Err(AppendError::Database(e @ DbError::Io(_)))) => db_query::describe(e), _ => String::new() };
        println!("refused: {}", text);
        c.ok(text.contains(why), &format!("outcomes: {}: {}", what, text));
    }
    c.ok(stored(&direct, &[1; 16]) == 0, "outcomes: neither wrote");

    let Some(p) = through(Some(&roots)) else { return c.fail("outcomes: no pool".to_string()) };
    proxy.shared.readable.store(0, Ordering::SeqCst);
    let before = proxy.shared.connections.load(Ordering::SeqCst);
    let key = [2; 16];
    let all = (0..20).all(|n| stage(&p, &key, n).is_ok_and(|s| matches!(s.commit_with_evidence(), Outcome::Committed)));
    let s = p.stats();
    c.ok(all && stored(&direct, &key) == 20 && s.opens == 1 && s.reuses == 19 && s.discards == 0
        && proxy.shared.connections.load(Ordering::SeqCst) - before == 1, "outcomes: 20 commits reuse one TLS session");

    let mut opens = 1;
    for (n, cut, durable) in [(3u8, Cut::Undelivered, 0), (4, Cut::ReplyLost, 1), (5, Cut::ReplyShort, 1), (6, Cut::ReplyDamaged, 1)] {
        for evidence in [true, false] {
            let key = [n + if evidence { 0 } else { 100 }; 16];
            let what = format!("outcomes: cut {} evidence {}", n, evidence);
            let Ok(staged) = stage(&p, &key, 0) else { c.fail(format!("{}: not staged", what)); continue };
            let connections = proxy.shared.connections.load(Ordering::SeqCst);
            proxy.plan(Some(cut));
            let (unknown, text) = if evidence {
                let o = staged.commit_with_evidence();
                (matches!(o, Outcome::Unknown { error: DbError::Io(_), requires_reconciliation: true }), show(&o))
            } else {
                let r = staged.commit();
                (matches!(r, Err(DbError::Io(_))), format!("{:?}", r.as_ref().map_err(db_query::describe)))
            };
            let records = proxy.records();
            println!("cut {} evidence {}: {} | client records {:?}", n, evidence, text, records);
            // COMMIT is the first record. A second one of its size would be a retry; an alert is smaller.
            let once = records.is_some_and(|r| r.first() == Some(&COMMIT_RECORD) && r.iter().skip(1).all(|n| *n < COMMIT_RECORD));
            if cut == Cut::ReplyDamaged {
                c.ok(text.contains("decrypt"), &format!("{}: TLS refuses the damaged record", what));
            }
            c.ok(unknown && proxy.shared.plan.lock().unwrap().is_none() && once
                && proxy.shared.connections.load(Ordering::SeqCst) == connections, &format!("{}: Unknown, not sent again", what));
            opens += 1;
            c.ok(p.stats().discards == opens - 1 && p.stats().idle_write == 0, &format!("{}: session discarded", what));
            c.ok(stored(&direct, &key) == durable, &format!("{}: durable state {}", what, durable));
            // The caller reconciles with the same expected version: a second write cannot happen.
            proxy.plan(None);
            let again = stage(&p, &key, 0).map(|s| s.commit_with_evidence());
            let right = if durable == 1 { matches!(again, Err(AppendError::Conflict)) } else { matches!(again, Ok(Outcome::Committed)) };
            c.ok(right && stored(&direct, &key) == 1 && p.stats().opens == opens, &format!("{}: the pool opens a new session and the version decides", what));
        }
    }

    // A session lost before COMMIT, and one lost while idle in the pool.
    let key = [7; 16];
    let staged = stage(&p, &key, 0);
    proxy.drop_all();
    let r = staged.map(|s| s.commit_with_evidence());
    println!("dropped before COMMIT: {}", r.as_ref().map(show).unwrap_or_default());
    c.ok(matches!(r, Ok(Outcome::NotCommitted(_) | Outcome::Unknown { .. })) && stored(&direct, &key) == 0, "outcomes: a session lost before COMMIT is never Committed");
    c.ok(stage(&p, &key, 0).is_ok_and(|s| matches!(s.commit_with_evidence(), Outcome::Committed)), "outcomes: and the pool recovers");
    let gone = p.stats().discards;
    proxy.drop_all();
    let r = stage(&p, &key, 1).map(|_| ());
    c.ok(matches!(r, Err(AppendError::Database(DbError::Io(_)))) && stored(&direct, &key) == 1
        && p.stats().discards == gone + 1 && p.stats().idle_write == 0, "outcomes: an idle session that died is reported and discarded, nothing written");
    if let Some(p) = through(Some(&roots)).map(|p| p.with_validate_on_checkout(true)) {
        let first = stage(&p, &key, 1).is_ok_and(|s| matches!(s.commit_with_evidence(), Outcome::Committed));
        proxy.drop_all();
        let second = stage(&p, &key, 2).is_ok_and(|s| matches!(s.commit_with_evidence(), Outcome::Committed));
        let s = p.stats();
        c.ok(first && second && s.opens == 2 && s.discards == 1 && stored(&direct, &key) == 3, "outcomes: with validation the dead session is replaced before use");
    } else {
        c.fail("outcomes: no validating pool".to_string());
    }

    // COMMIT refused by the server itself: known, because its answer arrived.
    let deferred = |key: [u8; 16]| {
        let row = [V::Uuid(&key), V::Int4(1), V::Jsonb("1")];
        p.stage_versioned("tls:", &key, 0, rel("journal"), &[&row], rel("two_deferred"), &row).map(|s| s.commit_with_evidence())
    };
    let first = deferred([8; 16]);
    let was = p.stats();
    let second = deferred([9; 16]);
    let now = p.stats();
    println!("deferred check: {} | opens {} to {}, discards {} to {}, idle {}", second.as_ref().map(show).unwrap_or_default(), was.opens, now.opens, was.discards, now.discards, now.idle_write);
    c.ok(matches!(first, Ok(Outcome::Committed)) && matches!(second, Ok(Outcome::NotCommitted(ref e)) if !matches!(e, DbError::Io(_)))
        && matches!(direct.lookup("two_deferred", "owner_id", LookupKey::Uuid(&[9; 16]), &[("revision", R(P::Int4))]), Ok(None))
        && now.opens == was.opens && now.discards == was.discards + 1 && now.idle_write == 0,
        "outcomes: a COMMIT the server refuses is NotCommitted, and its session is not used again");
    c.ok(proxy.shared.readable.load(Ordering::SeqCst) == 0, "outcomes: the proxy never saw COMMIT or the login in the clear");
}
