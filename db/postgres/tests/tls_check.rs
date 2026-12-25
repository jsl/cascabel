//! TLS checks of the TLS build of db_postgres (shell/src/lib_tls.rs; built as `pg_tls_check` by
//! db/postgres/scripts/build-tls.sh, which links rustls by way of cascabel_tls).
//!
//!   pg_tls_check PKI_DIR        PKI_DIR from tls/scripts/make-certs.sh (ca.pem, chain.pem,
//!                               key.pem for localhost/127.0.0.1, other-ca.pem, other-chain.pem)
//!
//! Offline, against fake servers on 127.0.0.1 (ports from CASCABEL_PG_FAKE_PORTS, default
//! 4850-4859) that answer SSLRequest and run a real TLS server handshake (cascabel_tls):
//! a verified connection reads a row and reports itself encrypted; a certificate for another
//! name, an untrusted root, a server answering `N` (downgrade), a garbage answer, and plaintext
//! injected after `S` are refused; `N` with an explicit `dangerously_plaintext` connects
//! unencrypted.
//!
//! Live, when CASCABEL_PG_TLS_HOST, _PORT, _USER, _DATABASE, _ROOTS (a PEM file) and
//! CASCABEL_PG_TLS_PASSWORD are set: SCRAM-SHA-256 inside TLS to a real PostgreSQL, a write
//! and a read through `db_query::store`, the connection encrypted; and the same server refused
//! with the wrong roots and with a server name its certificate does not carry.
//!
//! `pg_tls_check PKI_DIR --outcomes` runs tls_outcomes.rs instead (scripts/check-tls-outcomes.sh).

mod tls_outcomes;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use cascabel_tls::TlsAcceptor;
use db_postgres::{Password, PgBackend, PgConfig, PgConn, PgTlsRoots};
use db_query::{describe, Backend, Connection, DbError, Filter, MigratePolicy, OpenMode, Statement};
use db_schema::example::{self, TAG, TAG_NAME};
use db_schema::{Changeset, Value};

struct Checks {
    total: usize,
    failed: usize,
}

impl Checks {
    fn ok(&mut self, cond: bool, what: &str) {
        self.total += 1;
        if !cond {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
    fn fail(&mut self, what: String) {
        self.total += 1;
        self.failed += 1;
        println!("FAIL {}", what);
    }
}

fn s(t: &str) -> String {
    t.to_string()
}

fn be32(n: usize) -> [u8; 4] {
    [(n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, n as u8]
}

fn backend_msg(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&be32(body.len() + 4));
    out.extend_from_slice(body);
    out
}

fn len_of(b: &[u8]) -> usize {
    ((b[0] as usize) << 24) | ((b[1] as usize) << 16) | ((b[2] as usize) << 8) | (b[3] as usize)
}

fn read_n<S: Read>(stream: &mut S, n: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; n];
    let mut got = 0;
    while got < n {
        match stream.read(&mut out[got..]) {
            Ok(0) | Err(_) => return None,
            Ok(k) => got += k,
        }
    }
    Some(out)
}

fn read_frontend<S: Read>(stream: &mut S) -> Option<(u8, Vec<u8>)> {
    let head = read_n(stream, 5)?;
    let n = len_of(&head[1..5]);
    if n < 4 || n > 1 << 20 {
        return None;
    }
    let body = read_n(stream, n - 4)?;
    Some((head[0], body))
}

/// The start-up and query part of a trusting fake server (after any TLS): AuthenticationOk,
/// client_encoding UTF8, ReadyForQuery; then the first pipeline (the session settings) gets no
/// data, later ones one int8 column with the value 7.
fn serve_pg<S: Read + Write>(stream: &mut S) {
    let head = match read_n(stream, 4) {
        Some(h) => h,
        None => return,
    };
    let n = len_of(&head);
    if n < 8 || read_n(stream, n - 4).is_none() {
        return;
    }
    let mut out = backend_msg(b'R', &[0, 0, 0, 0]);
    let mut enc = b"client_encoding\0UTF8\0".to_vec();
    out.extend_from_slice(&backend_msg(b'S', &enc));
    enc.clear();
    out.extend_from_slice(&backend_msg(b'Z', b"I"));
    if stream.write_all(&out).is_err() || stream.flush().is_err() {
        return;
    }
    let mut round = 0;
    loop {
        let mut executes = 0;
        loop {
            match read_frontend(stream) {
                Some((b'E', _)) => executes += 1,
                Some((b'S', _)) => break,
                Some((b'X', _)) | None => return,
                Some(_) => {}
            }
        }
        let mut reply: Vec<u8> = Vec::new();
        for _ in 0..executes {
            reply.extend_from_slice(&backend_msg(b'1', b""));
            reply.extend_from_slice(&backend_msg(b'2', b""));
            if round == 0 {
                reply.extend_from_slice(&backend_msg(b'n', b""));
                reply.extend_from_slice(&backend_msg(b'C', b"SET\0"));
            } else {
                let mut rd = vec![0, 1];
                rd.extend_from_slice(b"count\0");
                rd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 8, 255, 255, 255, 255, 0, 1]);
                reply.extend_from_slice(&backend_msg(b'T', &rd));
                reply.extend_from_slice(&backend_msg(b'D', &[0, 1, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 7]));
                reply.extend_from_slice(&backend_msg(b'C', b"SELECT 1\0"));
            }
        }
        reply.extend_from_slice(&backend_msg(b'Z', b"I"));
        if stream.write_all(&reply).is_err() || stream.flush().is_err() {
            return;
        }
        round += 1;
    }
}

/// What the fake server does with the SSLRequest.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ssl {
    /// `S`, a real TLS handshake with the PKI's localhost certificate, then a trusting server.
    Accept,
    /// `N`, then a trusting server in plaintext.
    Refuse,
    /// An ErrorResponse instead of one byte.
    Error,
    /// `S` followed at once by a plaintext AuthenticationOk and ReadyForQuery, no handshake.
    Inject,
}

fn serve(mut tcp: TcpStream, mode: Ssl, acceptor: Option<TlsAcceptor>) {
    let request = match read_n(&mut tcp, 8) {
        Some(r) => r,
        None => return,
    };
    if len_of(&request[0..4]) != 8 || len_of(&request[4..8]) != 80877103 {
        return;
    }
    match mode {
        Ssl::Accept => {
            if tcp.write_all(b"S").is_err() {
                return;
            }
            let acceptor = match acceptor {
                Some(a) => a,
                None => return,
            };
            if let Ok(mut tls) = acceptor.accept(tcp) {
                serve_pg(&mut tls);
            }
        }
        Ssl::Refuse => {
            if tcp.write_all(b"N").is_err() {
                return;
            }
            serve_pg(&mut tcp);
        }
        Ssl::Error => {
            let _ = tcp.write_all(&backend_msg(b'E', b"SFATAL\0C0A000\0Munsupported frontend protocol\0\0"));
        }
        Ssl::Inject => {
            let mut out = b"S".to_vec();
            out.extend_from_slice(&backend_msg(b'R', &[0, 0, 0, 0]));
            out.extend_from_slice(&backend_msg(b'S', b"client_encoding\0UTF8\0"));
            out.extend_from_slice(&backend_msg(b'Z', b"I"));
            let _ = tcp.write_all(&out);
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

fn port_range() -> (u16, u16) {
    let text = std::env::var("CASCABEL_PG_FAKE_PORTS").unwrap_or_else(|_| s("4850-4859"));
    let mut parts = text.split('-');
    let lo = parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(4850);
    let hi = parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(lo);
    (lo, hi)
}

/// Starts a fake server for one connection; its port.
fn fake(mode: Ssl, acceptor: Option<TlsAcceptor>) -> Option<u16> {
    let (lo, hi) = port_range();
    let mut port = lo;
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => break l,
            Err(_) => {
                if port >= hi {
                    return None;
                }
                port += 1;
            }
        }
    };
    std::thread::spawn(move || {
        if let Ok((tcp, _)) = listener.accept() {
            let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
            serve(tcp, mode, acceptor);
        }
    });
    Some(port)
}

fn read_file(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

/// Connects (ReadOnly) to a fake server with `roots`, optionally another server name and
/// explicit plaintext.
fn connect(mode: Ssl, acceptor: Option<TlsAcceptor>, roots: &[u8], name: Option<&str>, plaintext: bool) -> Result<PgConn, String> {
    let port = match fake(mode, acceptor) {
        Some(p) => p,
        None => return Err(s("no free port for the fake server")),
    };
    let tls = match PgTlsRoots::from_roots_pem(roots) {
        Ok(t) => t,
        Err(e) => return Err(format!("roots: {}", e)),
    };
    let mut config = PgConfig::new("127.0.0.1", port, "u", "d", "app")
        .with_busy_timeout_ms(1)
        .with_read_timeout_ms(3000)
        .with_tls(tls);
    if let Some(n) = name {
        config = config.with_tls_server_name(n);
    }
    if plaintext {
        config = config.dangerously_plaintext();
    }
    match PgBackend::new(config) {
        Ok(pg) => pg.connect(OpenMode::ReadOnly).map_err(|e| describe(&e)),
        Err(e) => Err(describe(&e)),
    }
}

fn reads_row(conn: &mut PgConn) -> bool {
    let schema = example::schema();
    let rows = conn.query(&schema, &Statement::Count { entity: TAG, filter: Filter::All });
    matches!(&rows, Ok(r) if r.len() == 1 && matches!(r[0].first(), Some(Value::Int(7))))
}

fn refused(r: &Result<PgConn, String>, why: &str) -> bool {
    match r {
        Ok(_) => false,
        Err(t) => t.contains(why),
    }
}

fn show(r: &Result<PgConn, String>) -> String {
    match r {
        Ok(c) => format!("connected (encrypted {})", c.is_encrypted()),
        Err(t) => t.clone(),
    }
}

fn offline(c: &mut Checks, pki: &str) {
    let ca = read_file(&format!("{}/ca.pem", pki));
    let other_ca = read_file(&format!("{}/other-ca.pem", pki));
    let acceptor = match TlsAcceptor::from_pem_files(&format!("{}/chain.pem", pki), &format!("{}/key.pem", pki)) {
        Ok(a) => a,
        Err(e) => {
            c.fail(format!("test PKI does not load: {}", e));
            return;
        }
    };
    let other_acceptor = TlsAcceptor::from_pem_files(&format!("{}/other-chain.pem", pki), &format!("{}/other-key.pem", pki)).ok();

    let r = connect(Ssl::Accept, Some(acceptor.clone()), &ca, None, false);
    match r {
        Ok(mut conn) => {
            c.ok(conn.is_encrypted(), "verified TLS: the connection reports itself encrypted");
            c.ok(reads_row(&mut conn), "verified TLS: a query runs inside TLS and reads the fake row");
        }
        Err(e) => c.fail(format!("verified TLS to 127.0.0.1 with the test CA: {}", e)),
    }
    let r = connect(Ssl::Accept, Some(acceptor.clone()), &ca, Some("localhost.test"), false);
    c.ok(matches!(&r, Ok(conn) if conn.is_encrypted()), &format!("a configured server name the certificate carries is accepted: {}", show(&r)));
    let r = connect(Ssl::Accept, Some(acceptor.clone()), &ca, Some("db.wrong.test"), false);
    c.ok(refused(&r, "TLS handshake"), &format!("planted: a certificate not valid for the configured server name is refused: {}", show(&r)));
    let r = connect(Ssl::Accept, other_acceptor, &ca, None, false);
    c.ok(refused(&r, "TLS handshake"), &format!("a certificate for another host (other.example) from the trusted CA is refused for 127.0.0.1: {}", show(&r)));
    let r = connect(Ssl::Accept, Some(acceptor.clone()), &other_ca, None, false);
    c.ok(refused(&r, "TLS handshake"), &format!("a server certificate from an untrusted root is refused: {}", show(&r)));
    let r = connect(Ssl::Refuse, None, &ca, None, false);
    c.ok(refused(&r, "refused TLS"), &format!("planted: a server answering N to SSLRequest is refused (no downgrade): {}", show(&r)));
    let r = connect(Ssl::Refuse, None, &ca, None, true);
    match r {
        Ok(mut conn) => {
            c.ok(!conn.is_encrypted(), "N with an explicit dangerously_plaintext: connected, reported unencrypted");
            c.ok(reads_row(&mut conn), "N with an explicit dangerously_plaintext: reads in plaintext");
        }
        Err(e) => c.fail(format!("N with dangerously_plaintext should connect in plaintext: {}", e)),
    }
    let r = connect(Ssl::Error, None, &ca, None, true);
    c.ok(refused(&r, "no valid answer to SSLRequest"), &format!("an ErrorResponse instead of S/N is refused, even with dangerously_plaintext: {}", show(&r)));
    let r = connect(Ssl::Inject, None, &ca, None, false);
    c.ok(refused(&r, "TLS handshake"), &format!("plaintext injected after S is never read as the server's reply: {}", show(&r)));
    c.ok(PgTlsRoots::from_roots_pem(b"").is_err(), "empty roots are refused");
    c.ok(PgTlsRoots::from_roots_pem(b"-----BEGIN CERTIFICATE-----\nnot base64\n-----END CERTIFICATE-----\n").is_err(), "malformed roots are refused");
    // A remote host with TLS needs no dangerously_plaintext; without TLS it does.
    if let Ok(tls) = PgTlsRoots::from_roots_pem(&ca) {
        let remote = PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app").with_tls(tls.clone()));
        c.ok(remote.is_ok(), "a non-loopback host with TLS is accepted without dangerously_plaintext");
        let bad_name = PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app").with_tls(tls.clone()).with_tls_server_name("a b"));
        c.ok(bad_name.is_err(), "a TLS server name with a space is refused");
        let empty = PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app").with_tls(tls.clone()).with_tls_server_name(""));
        c.ok(matches!(empty, Err(DbError::Misuse(_))), "an empty TLS server name is refused");
        let control = PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app").with_tls(tls).with_tls_server_name("a\nb"));
        c.ok(matches!(control, Err(DbError::Misuse(_))), "a TLS server name with a control byte is refused");
    }
    c.ok(PgBackend::new(PgConfig::new("192.0.2.10", 5432, "u", "d", "app")).is_err(), "a non-loopback host without TLS is still refused");
}

fn live_config(roots: &[u8], schema: &str) -> Option<PgConfig> {
    let get = |k: &str| match std::env::var(k) {
        Ok(v) if !v.is_empty() => Some(v),
        _ => None,
    };
    let host = get("CASCABEL_PG_TLS_HOST")?;
    let port: u16 = get("CASCABEL_PG_TLS_PORT")?.parse().ok()?;
    let user = get("CASCABEL_PG_TLS_USER")?;
    let database = get("CASCABEL_PG_TLS_DATABASE")?;
    let password = get("CASCABEL_PG_TLS_PASSWORD")?;
    let tls = PgTlsRoots::from_roots_pem(roots).ok()?;
    Some(PgConfig::new(&host, port, &user, &database, schema).with_password(Password::new(password)).with_tls(tls))
}

fn live(c: &mut Checks, pki: &str) -> bool {
    let roots_path = match std::env::var("CASCABEL_PG_TLS_ROOTS") {
        Ok(p) if !p.is_empty() => p,
        _ => {
            // Not asked for, unless one of the others is set.
            for name in ["HOST", "PORT", "USER", "DATABASE", "PASSWORD"] {
                if std::env::var(&format!("CASCABEL_PG_TLS_{}", name)).is_ok_and(|v| !v.is_empty()) {
                    c.fail(format!("live TLS: CASCABEL_PG_TLS_{} is set, but not CASCABEL_PG_TLS_ROOTS", name));
                    return true;
                }
            }
            return false;
        }
    };
    let roots = read_file(&roots_path);
    let schema_name = format!("cbt_tls_{}", std::process::id());
    // A connection names its database when it opens, so no server without this one lets any of them in.
    if std::env::var("CASCABEL_PG_TLS_DATABASE").as_deref() != Ok("cascabel_disposable") {
        c.fail(s("live TLS needs CASCABEL_PG_TLS_DATABASE=cascabel_disposable"));
        return true;
    }
    let config = match live_config(&roots, &schema_name) {
        Some(c) => c,
        None => {
            c.fail(s("live TLS: a CASCABEL_PG_TLS_* setting is missing or not valid"));
            return true;
        }
    };
    let pg = match PgBackend::new(config) {
        Ok(p) => p,
        Err(e) => {
            c.fail(format!("live TLS configuration: {}", describe(&e)));
            return true;
        }
    };
    match pg.connect(OpenMode::ReadWrite) {
        Ok(mut conn) => {
            c.ok(conn.is_encrypted(), "live: SCRAM-SHA-256 inside verified TLS connects, encrypted");
            let schema = example::schema();
            let wrote = conn.begin(db_query::TxMode::Write).and_then(|_| db_query::store::migrate(&mut conn, &schema, MigratePolicy::Safe)).and_then(|_| {
                let def = match schema.entity(TAG) {
                    Some(d) => d.clone(),
                    None => return Err(db_query::DbError::Misuse(s("no tag"))),
                };
                let mut cs = Changeset::for_insert(&def);
                cs.put(TAG_NAME, Value::Text(s("over-tls")));
                let row = cs.validate().map_err(db_query::DbError::Invalid)?;
                db_query::store::insert(&mut conn, &schema, &row)?;
                conn.commit()?;
                conn.query(&schema, &Statement::Count { entity: TAG, filter: Filter::All })
            });
            c.ok(matches!(&wrote, Ok(r) if matches!(r.first().and_then(|x| x.first()), Some(Value::Int(1)))), &format!("live: migrate, insert and count over TLS: {:?}", wrote.as_ref().map(|r| r.len()).map_err(describe)));
        }
        Err(e) => c.fail(format!("live: TLS connect: {}", describe(&e))),
    }
    if let Err(e) = pg.drop_schema_dangerously() {
        c.fail(format!("live: drop schema: {}", describe(&e)));
    }
    let other_ca = read_file(&format!("{}/other-ca.pem", pki));
    let untrusted = live_config(&other_ca, &schema_name);
    c.ok(untrusted.is_some(), "live: other-ca.pem of PKI_DIR is a certificate");
    if let Some(config) = untrusted {
        let r = PgBackend::new(config).and_then(|pg| pg.connect(OpenMode::ReadOnly)).map_err(|e| describe(&e));
        c.ok(refused(&r, "TLS handshake"), &format!("live: the real server with an untrusted root is refused: {}", show(&r)));
    }
    if let Some(config) = live_config(&roots, &schema_name) {
        let r = PgBackend::new(config.with_tls_server_name("db.wrong.test")).and_then(|pg| pg.connect(OpenMode::ReadOnly)).map_err(|e| describe(&e));
        c.ok(refused(&r, "TLS handshake"), &format!("live: the real server under a name its certificate lacks is refused: {}", show(&r)));
    }
    true
}

fn main() {
    let pki = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            println!("usage: pg_tls_check PKI_DIR (from tls/scripts/make-certs.sh)");
            std::process::exit(2);
        }
    };
    let mut c = Checks { total: 0, failed: 0 };
    if std::env::args().nth(2).as_deref() == Some("--outcomes") {
        tls_outcomes::run(&mut c, &pki);
        println!("db_postgres TLS outcomes: {} checks, {} failed", c.total, c.failed);
        std::process::exit(if c.failed > 0 { 1 } else { 0 });
    }
    offline(&mut c, &pki);
    println!("offline checks: {}", c.total);
    if live(&mut c, &pki) {
        println!("live TLS: ran");
    } else {
        println!("live TLS: skipped (set CASCABEL_PG_TLS_HOST, _PORT, _USER, _DATABASE, _ROOTS, _PASSWORD)");
    }
    println!("db_postgres TLS check: {} checks, {} failed", c.total, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
