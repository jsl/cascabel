//! A TCP proxy in front of a disposable PostgreSQL, to lose a connection at a chosen statement.
//! Plaintext loopback only. It counts the COMMITs the client sends, also over a connection it has
//! cut, so a hidden retry shows on the old session as well as on a new one.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use db_postgres::{Password, PgBackend, PgConfig, PgPool, PgPoolConfig};

/// What to do, once, with the next client message that contains the text.
#[derive(Clone, Copy)]
pub enum Cut {
    /// Drop both sides; the server never sees the statement.
    Before(&'static str),
    /// Let the server run it, then drop both sides instead of passing on the reply.
    LoseReply(&'static str),
}

pub struct Proxy {
    pub port: u16,
    pub commits: Arc<AtomicUsize>,
    /// Cut connections that the client has not closed yet.
    draining: Arc<AtomicUsize>,
    cut: Arc<Mutex<Option<Cut>>>,
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn close(a: &TcpStream, b: &TcpStream) {
    let _ = a.shutdown(Shutdown::Both);
    let _ = b.shutdown(Shutdown::Both);
}

impl Proxy {
    pub fn start() -> Option<Proxy> {
        let upstream: u16 = std::env::var("CASCABEL_PG_PORT").ok()?.parse().ok()?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        let commits = Arc::new(AtomicUsize::new(0));
        let cut: Arc<Mutex<Option<Cut>>> = Arc::new(Mutex::new(None));
        let draining = Arc::new(AtomicUsize::new(0));
        let (seen, plan, left) = (commits.clone(), cut.clone(), draining.clone());
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let (Ok(client), Ok(server)) = (client, TcpStream::connect(("127.0.0.1", upstream))) else { continue };
                let (seen, plan, left) = (seen.clone(), plan.clone(), left.clone());
                std::thread::spawn(move || relay(client, server, seen, plan, left));
            }
        });
        Some(Proxy { port, commits, draining, cut })
    }

    pub fn cut(&self, cut: Cut) {
        *self.cut.lock().unwrap() = Some(cut);
    }

    /// True once the planned cut happened.
    pub fn done(&self) -> bool {
        self.cut.lock().unwrap().is_none()
    }

    /// COMMITs seen so far. Waits until the client has closed every cut connection, to miss none.
    pub fn commits(&self) -> usize {
        let start = std::time::Instant::now();
        while self.draining.load(Ordering::SeqCst) != 0 {
            if start.elapsed().as_secs() >= 10 {
                println!("the client keeps a cut connection open");
                return usize::MAX;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        self.commits.load(Ordering::SeqCst)
    }

    /// A pool that reaches `schema` through this proxy.
    pub fn pool(&self, schema: &str) -> Option<PgPool> {
        let get = |k: &str| std::env::var(k).ok();
        let config = PgConfig::new("127.0.0.1", self.port, &get("CASCABEL_PG_USER")?, &get("CASCABEL_PG_DATABASE")?, schema)
            .with_password(Password::new(get("CASCABEL_PG_PASSWORD")?));
        pool_of(config)
    }
}

pub fn pool_of(config: PgConfig) -> Option<PgPool> {
    let sizes = PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 4, acquire_timeout_ms: 5000, max_idle_ms: 60000 };
    PgPool::new(PgBackend::new(config).ok()?, sizes).ok()
}

fn relay(client: TcpStream, server: TcpStream, seen: Arc<AtomicUsize>, plan: Arc<Mutex<Option<Cut>>>, draining: Arc<AtomicUsize>) {
    let (Ok(mut from_client), Ok(mut from_server)) = (client.try_clone(), server.try_clone()) else { return };
    let (Ok(mut to_client), Ok(mut to_server)) = (client.try_clone(), server.try_clone()) else { return };
    let losing = Arc::new(AtomicBool::new(false));
    let lose = losing.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 65536];
        while let Ok(n) = from_server.read(&mut buf) {
            if n == 0 || lose.load(Ordering::SeqCst) || to_client.write_all(&buf[..n]).is_err() { break; }
        }
        // After a lost reply the client may still send, and is still counted.
        if lose.load(Ordering::SeqCst) {
            let _ = from_server.shutdown(Shutdown::Both);
            let _ = to_client.shutdown(Shutdown::Write);
        } else {
            close(&from_server, &to_client);
        }
    });
    let (mut cut_here, mut delivers) = (false, true);
    let mut buf = vec![0u8; 65536];
    while let Ok(n) = from_client.read(&mut buf) {
        if n == 0 { break; }
        let chunk = &buf[..n];
        if contains(chunk, "COMMIT\0") { seen.fetch_add(1, Ordering::SeqCst); }
        let mut hit = None;
        {
            let mut planned = plan.lock().unwrap();
            if let Some(cut) = *planned {
                let (Cut::Before(text) | Cut::LoseReply(text)) = cut;
                if contains(chunk, text) {
                    hit = Some(cut);
                    cut_here = true;
                    draining.fetch_add(1, Ordering::SeqCst);
                    *planned = None;
                }
            }
        }
        match hit {
            Some(Cut::Before(_)) => {
                delivers = false;
                // First, so that the other thread leaves the client's side open.
                losing.store(true, Ordering::SeqCst);
                let _ = server.shutdown(Shutdown::Both);
                let _ = client.shutdown(Shutdown::Write);
            }
            Some(Cut::LoseReply(_)) => losing.store(true, Ordering::SeqCst),
            None => {}
        }
        if delivers && to_server.write_all(chunk).is_err() {
            if !cut_here { break; }
            delivers = false;
        }
    }
    close(&client, &server);
    if cut_here { draining.fetch_sub(1, Ordering::SeqCst); }
}
