//! End-to-end real-TLS integration checks for `cascabel_tls_client`:
//!
//!   tls_client_check CA_PEM CHAIN_PEM KEY_PEM OTHER_CA_PEM OTHER_CHAIN_PEM OTHER_KEY_PEM
//!
//! Tests:
//!   1. Real HTTPS via `cascabel_fetch_shell::Client::send` + `TlsConnector` against a loopback
//!      `cascabel_tls::TlsAcceptor` server (200 OK + exact body; plus plain HTTP fallback).
//!   2. Real STARTTLS SMTP via `cascabel_mail_mailer::deliver` + `TlsMailTransport` against a
//!      loopback mock SMTP server upgrading with `TlsAcceptor` after `220 Ready`, asserting
//!      credentials arrive ONLY AFTER TLS upgrade and delivery returns 250 OK.
//!   3. Real implicit SMTPS via `TlsMailTransport::connect_smtps`.
//!   4. Negative security checks (all must fail closed before sending HTTP requests or SMTP
//!      credentials):
//!      - Untrusted CA (server cert signed by a different CA) -> `fetch` & `mail` refuse.
//!      - Wrong hostname (cert issued for `other.example` while connecting to `localhost`) ->
//!        `fetch` & `mail` refuse.
//!      - Empty / corrupt / non-cert PEM roots -> `TlsClientConfig::from_pem` refuses.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::sync::{Arc, Mutex};

use cascabel_fetch::{Endpoint, FetchError, Method, OutboundDecl};
use cascabel_fetch_shell::{Client, Connector, StaticResolver};
use cascabel_mail::{base64_decode, Address, Credentials, Domain, Envelope, MailError, Mailbox, Security, Session};
use cascabel_mailer::{deliver, Mailer, Transport};
use cascabel_tls::{TlsAcceptor, TlsClientConfig};
use cascabel_tls_client::{TlsConnector, TlsMailTransport};
use cascabel_tls_pure as pure;

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, name: &str, detail: &str) {
        if ok {
            self.passed += 1;
            println!("ok   {}", name);
        } else {
            self.failed += 1;
            println!("FAIL {}: {}", name, detail);
        }
    }
}

fn read_file(path: &str) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("read {}: {}", path, e);
            std::process::exit(2);
        }
    }
}

fn port_range() -> (u16, u16) {
    let text = match std::env::var("CASCABEL_TEST_PORTS") {
        Ok(t) => t,
        Err(_) => return (4845, 4869),
    };
    let mut parts = text.split('-');
    let a = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    let b = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    match (a, b) {
        (Some(a), Some(b)) if a <= b => (a, b),
        _ => (4845, 4869),
    }
}

fn bind_port() -> (TcpListener, u16) {
    let (lo, hi) = port_range();
    let mut port = lo;
    while port <= hi {
        if let Ok(listener) = TcpListener::bind(format!("127.0.0.1:{}", port).as_str()) {
            return (listener, port);
        }
        port += 1;
    }
    panic!("no free port in {}-{}", lo, hi);
}

fn addr(s: &str) -> Address {
    Address::parse(s.as_bytes()).unwrap()
}

fn dom(s: &str) -> Domain {
    Domain::parse(s.as_bytes()).unwrap()
}

fn fetch_code(r: &Result<cascabel_fetch_shell::Response, FetchError>) -> String {
    match r {
        Ok(resp) => format!("ok({})", resp.status),
        Err(e) => e.code().to_string(),
    }
}

fn mail_code(r: &Result<u16, MailError>) -> String {
    match r {
        Ok(code) => format!("ok({})", code),
        Err(e) => e.code().to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// 1. HTTPS loopback server + fetch checks
// ---------------------------------------------------------------------------------------------

struct HttpsObs {
    requests: Vec<Vec<u8>>,
}

fn spawn_https_once(
    acceptor: TlsAcceptor,
    response_body: Vec<u8>,
) -> (u16, Arc<Mutex<HttpsObs>>, std::thread::JoinHandle<()>) {
    let (listener, port) = bind_port();
    let obs = Arc::new(Mutex::new(HttpsObs { requests: Vec::new() }));
    let obs_bg = obs.clone();
    let handle = std::thread::spawn(move || {
        let (tcp, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let mut tls = match acceptor.accept(tcp) {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match tls.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    req.extend_from_slice(&buf[..n]);
                    if req.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        obs_bg.lock().unwrap().requests.push(req);
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response_body.len()
        );
        let _ = tls.write_all(head.as_bytes());
        let _ = tls.write_all(&response_body);
        let _ = tls.flush();
        let _ = tls.close();
    });
    (port, obs, handle)
}

fn spawn_plain_http_once(response_body: Vec<u8>) -> (u16, std::thread::JoinHandle<()>) {
    let (listener, port) = bind_port();
    let handle = std::thread::spawn(move || {
        let (mut tcp, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match tcp.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    req.extend_from_slice(&buf[..n]);
                    if req.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response_body.len()
        );
        let _ = tcp.write_all(head.as_bytes());
        let _ = tcp.write_all(&response_body);
        let _ = tcp.flush();
    });
    (port, handle)
}

fn spawn_https_stall_once(acceptor: TlsAcceptor) -> (u16, std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (listener, port) = bind_port();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        let (tcp, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let mut tls = match acceptor.accept(tcp) {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut buf = [0u8; 1024];
        let _ = tls.read(&mut buf);
        let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        let _ = tls.close();
    });
    (port, tx, handle)
}

fn fetch_get_host(
    host: &str,
    port: u16,
    scheme_https: bool,
    timeout_ms: Option<u32>,
    connector: TlsConnector,
) -> Result<cascabel_fetch_shell::Response, FetchError> {
    let mut decl = OutboundDecl::new();
    let scheme = if scheme_https { cascabel_fetch::Scheme::Https } else { cascabel_fetch::Scheme::Http };
    let mut ep = Endpoint::new(b"api", scheme, host.as_bytes(), b"/v1")
        .ok()
        .unwrap()
        .port(port)
        .ok()
        .unwrap()
        .internal();
    if let Some(ms) = timeout_ms {
        ep = ep.timeout_ms(ms).ok().unwrap();
    }
    let id = decl.add(ep).ok().unwrap();
    let resolver = StaticResolver::new().add(host, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let client = Client::with(decl, Box::new(connector), Box::new(resolver));
    let req = client
        .request(id, Method::Get)
        .ok()
        .unwrap()
        .segment(b"ping")
        .ok()
        .unwrap()
        .finish();
    client.send(req)
}

fn fetch_get(port: u16, scheme_https: bool, connector: TlsConnector) -> Result<cascabel_fetch_shell::Response, FetchError> {
    fetch_get_host("localhost.test", port, scheme_https, None, connector)
}

// ---------------------------------------------------------------------------------------------
// 2. STARTTLS & SMTPS loopback mock servers + mail checks
// ---------------------------------------------------------------------------------------------

struct SmtpObs {
    pre_tls_commands: Vec<String>,
    post_tls_commands: Vec<String>,
    tls_upgraded: bool,
    auth_plain_decoded: Option<Vec<u8>>,
    message_received: Option<Vec<u8>>,
}

fn read_line_crlf<R: Read>(stream: &mut R, buf: &mut Vec<u8>) -> Option<String> {
    let mut tmp = [0u8; 1024];
    loop {
        if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
            let line = String::from_utf8_lossy(&buf[..pos]).to_string();
            buf.drain(..pos + 2);
            return Some(line);
        }
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
}

fn read_data_block<R: Read>(stream: &mut R, buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut tmp = [0u8; 4096];
    loop {
        if buf.starts_with(b".\r\n") {
            buf.drain(..3);
            return Some(Vec::new());
        }
        if let Some(pos) = buf.windows(5).position(|w| w == b"\r\n.\r\n") {
            let raw = buf[..pos + 2].to_vec();
            buf.drain(..pos + 5);
            return Some(cascabel_mail::dot_unstuff(&raw));
        }
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
}

fn serve_smtp_commands<S: Read + Write>(
    stream: &mut S,
    buf: &mut Vec<u8>,
    obs: &Arc<Mutex<SmtpObs>>,
    offer_starttls: bool,
) -> bool {
    while let Some(line) = read_line_crlf(stream, buf) {
        let upper = line.to_ascii_uppercase();
        if offer_starttls {
            obs.lock().unwrap().pre_tls_commands.push(line.clone());
        } else {
            obs.lock().unwrap().post_tls_commands.push(line.clone());
        }
        if upper.starts_with("EHLO ") {
            let reply = if offer_starttls {
                "250-localhost greets you\r\n250-STARTTLS\r\n250 8BITMIME\r\n"
            } else {
                "250-localhost greets you\r\n250-AUTH PLAIN LOGIN\r\n250 8BITMIME\r\n"
            };
            if stream.write_all(reply.as_bytes()).is_err() || stream.flush().is_err() {
                return false;
            }
        } else if upper == "STARTTLS" && offer_starttls {
            if stream.write_all(b"220 Ready\r\n").is_err() || stream.flush().is_err() {
                return false;
            }
            return true;
        } else if upper.starts_with("AUTH PLAIN ") {
            let encoded = &line.as_bytes()[11..];
            obs.lock().unwrap().auth_plain_decoded = base64_decode(encoded);
            if stream.write_all(b"235 Authentication successful\r\n").is_err() || stream.flush().is_err() {
                return false;
            }
        } else if upper.starts_with("MAIL FROM:") {
            if stream.write_all(b"250 OK\r\n").is_err() || stream.flush().is_err() {
                return false;
            }
        } else if upper.starts_with("RCPT TO:") {
            if stream.write_all(b"250 OK\r\n").is_err() || stream.flush().is_err() {
                return false;
            }
        } else if upper == "DATA" {
            if stream.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n").is_err() || stream.flush().is_err() {
                return false;
            }
            if let Some(msg) = read_data_block(stream, buf) {
                obs.lock().unwrap().message_received = Some(msg);
                if stream.write_all(b"250 OK\r\n").is_err() || stream.flush().is_err() {
                    return false;
                }
            } else {
                return false;
            }
        } else if upper == "QUIT" {
            let _ = stream.write_all(b"221 Bye\r\n");
            let _ = stream.flush();
            return false;
        } else {
            let _ = stream.write_all(b"500 Unknown command\r\n");
            let _ = stream.flush();
        }
    }
    false
}

fn spawn_smtp_starttls_once(
    acceptor: TlsAcceptor,
) -> (u16, Arc<Mutex<SmtpObs>>, std::thread::JoinHandle<()>) {
    let (listener, port) = bind_port();
    let obs = Arc::new(Mutex::new(SmtpObs {
        pre_tls_commands: Vec::new(),
        post_tls_commands: Vec::new(),
        tls_upgraded: false,
        auth_plain_decoded: None,
        message_received: None,
    }));
    let obs_bg = obs.clone();
    let handle = std::thread::spawn(move || {
        let (mut tcp, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        if tcp.write_all(b"220 localhost ESMTP\r\n").is_err() || tcp.flush().is_err() {
            return;
        }
        let mut buf = Vec::new();
        let wants_tls = serve_smtp_commands(&mut tcp, &mut buf, &obs_bg, true);
        if !wants_tls {
            return;
        }
        let mut tls = match acceptor.accept(tcp) {
            Ok(s) => s,
            Err(_) => return,
        };
        obs_bg.lock().unwrap().tls_upgraded = true;
        let mut tls_buf = Vec::new();
        serve_smtp_commands(&mut tls, &mut tls_buf, &obs_bg, false);
        let _ = tls.close();
    });
    (port, obs, handle)
}

fn spawn_smtps_once(acceptor: TlsAcceptor) -> (u16, Arc<Mutex<SmtpObs>>, std::thread::JoinHandle<()>) {
    let (listener, port) = bind_port();
    let obs = Arc::new(Mutex::new(SmtpObs {
        pre_tls_commands: Vec::new(),
        post_tls_commands: Vec::new(),
        tls_upgraded: false,
        auth_plain_decoded: None,
        message_received: None,
    }));
    let obs_bg = obs.clone();
    let handle = std::thread::spawn(move || {
        let (tcp, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let mut tls = match acceptor.accept(tcp) {
            Ok(s) => s,
            Err(_) => return,
        };
        obs_bg.lock().unwrap().tls_upgraded = true;
        if tls.write_all(b"220 localhost ESMTP\r\n").is_err() || tls.flush().is_err() {
            return;
        }
        let mut tls_buf = Vec::new();
        serve_smtp_commands(&mut tls, &mut tls_buf, &obs_bg, false);
        let _ = tls.close();
    });
    (port, obs, handle)
}

fn run_smtp_delivery(
    port: u16,
    client_cfg: Arc<TlsClientConfig>,
    implicit_tls: bool,
) -> (Result<u16, MailError>, bool) {
    let creds = Credentials::new(b"mailer", b"s3cret").unwrap();
    let from = addr("from@example.com");
    let to = vec![addr("to@example.org")];
    let env = Envelope::new(from.clone(), to).unwrap();
    let raw_msg = b"Subject: TLS test\r\n\r\nHello over TLS.\r\n".to_vec();
    let mailer = Mailer::smtp(
        dom("localhost.test"),
        port,
        Some(creds.clone()),
        dom("client.example"),
        Mailbox::new(from),
    );
    if implicit_tls {
        let mut transport = match TlsMailTransport::connect_smtps(
            &format!("127.0.0.1:{}", port),
            "localhost.test",
            client_cfg,
        ) {
            Ok(t) => t,
            Err(e) => return (Err(e), false),
        };
        let session = Session::new(dom("client.example"), Security::Tls(Some(creds)), env, raw_msg, true);
        let res = deliver(&mut transport, session, mailer.tls_name(), &mut |_| {});
        let enc = transport.is_encrypted();
        (res, enc)
    } else {
        let mut transport = match TlsMailTransport::connect_starttls(&format!("127.0.0.1:{}", port), client_cfg) {
            Ok(t) => t,
            Err(e) => return (Err(e), false),
        };
        if transport.is_encrypted() {
            return (Err(MailError::TlsFailed), true);
        }
        let session = mailer.session(env, raw_msg);
        let res = deliver(&mut transport, session, mailer.tls_name(), &mut |_| {});
        let enc = transport.is_encrypted();
        (res, enc)
    }
}

/// Connects to a server that never answers, through each mail route. Gives the seconds each took
/// and whether it ended with `mail.io.connect`. The two routes without a limit of their own wait
/// for the whole `CONNECT_LIMIT`, side by side.
fn silent_mail_server(config: &Arc<TlsClientConfig>) -> Vec<(&'static str, f64, bool)> {
    use std::os::fd::AsRawFd;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    // The default backlog can exceed the process's file limit. Linux admits up to
    // backlog + 1 connections, so a backlog of one needs at most three probes.
    assert_eq!(std::os::linux::listen(listener.as_raw_fd() as u32, 1), 0);
    let addr = listener.local_addr().unwrap();
    let mut held = Vec::new();
    let mut full = false;
    for _ in 0..3 {
        match std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200)) {
            Ok(s) => held.push(s),
            Err(e) => {
                full = e.kind() == std::io::ErrorKind::TimedOut;
                break;
            }
        }
    }
    let mut runs = Vec::new();
    for route in ["connect_starttls_timeout", "connect_starttls", "connect_smtps"] {
        let config = config.clone();
        let place = format!("{}", addr);
        runs.push(std::thread::spawn(move || {
            let start = std::time::Instant::now();
            let result = match route {
                "connect_starttls_timeout" => {
                    TlsMailTransport::connect_starttls_timeout(&place, config, std::time::Duration::from_millis(500))
                }
                "connect_starttls" => TlsMailTransport::connect_starttls(&place, config),
                _ => TlsMailTransport::connect_smtps(&place, "localhost.test", config),
            };
            let refused = matches!(&result, Err(e) if e.code() == "mail.io.connect");
            (route, start.elapsed().as_secs_f64(), full && refused)
        }));
    }
    runs.into_iter().map(|r| r.join().unwrap()).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 7 {
        eprintln!(
            "usage: tls_client_check CA_PEM CHAIN_PEM KEY_PEM OTHER_CA_PEM OTHER_CHAIN_PEM OTHER_KEY_PEM"
        );
        std::process::exit(2);
    }
    let ca_pem = read_file(&args[1]);
    let chain_pem = read_file(&args[2]);
    let key_pem = read_file(&args[3]);
    let other_ca_pem = read_file(&args[4]);
    let other_chain_pem = read_file(&args[5]);
    let other_key_pem = read_file(&args[6]);

    let mut c = Checks { passed: 0, failed: 0 };

    // Negative PEM checks (must fail closed).
    c.check(
        TlsClientConfig::from_pem(b"").err().map(|e| e.code) == Some(pure::BAD_ROOTS),
        "empty PEM roots refused with BAD_ROOTS",
        "did not return BAD_ROOTS",
    );
    c.check(
        TlsClientConfig::from_pem(b"not valid pem").err().map(|e| e.code) == Some(pure::BAD_ROOTS),
        "corrupt PEM roots refused with BAD_ROOTS",
        "did not return BAD_ROOTS",
    );
    c.check(
        TlsClientConfig::from_pem(&key_pem).err().map(|e| e.code) == Some(pure::BAD_ROOTS),
        "private key PEM refused as roots with BAD_ROOTS",
        "did not return BAD_ROOTS",
    );

    let ca_config = Arc::new(TlsClientConfig::from_pem(&ca_pem).unwrap());
    let other_ca_config = Arc::new(TlsClientConfig::from_pem(&other_ca_pem).unwrap());
    let acceptor_localhost = TlsAcceptor::from_pem(&chain_pem, &key_pem).unwrap();
    let acceptor_other_host = TlsAcceptor::from_pem(&other_chain_pem, &other_key_pem).unwrap();

    // 1. Real HTTPS via fetch + TlsConnector.
    let expected_body = b"{\"ok\":true,\"tls\":\"verified\"}".to_vec();
    let (port, obs, handle) = spawn_https_once(acceptor_localhost.clone(), expected_body.clone());
    let conn = TlsConnector::from_arc(ca_config.clone());
    c.check(conn.provides_tls(), "TlsConnector::provides_tls is true", "false");
    let resp = fetch_get(port, true, conn);
    let _ = handle.join();
    let https_ok = match &resp {
        Ok(r) => r.status == 200 && r.body == expected_body,
        Err(_) => false,
    };
    c.check(
        https_ok,
        "fetch HTTPS GET 200 OK with exact body",
        &fetch_code(&resp),
    );
    c.check(
        obs.lock().unwrap().requests.len() == 1,
        "HTTPS server received the HTTP request over TLS",
        "no request observed",
    );

    // Also HTTPS by literal IP (127.0.0.1).
    let (ip_port, _ip_obs, ip_handle) = spawn_https_once(acceptor_localhost.clone(), expected_body.clone());
    let ip_resp = fetch_get_host("127.0.0.1", ip_port, true, None, TlsConnector::from_arc(ca_config.clone()));
    let _ = ip_handle.join();
    c.check(
        ip_resp.as_ref().map(|r| r.status == 200 && r.body == expected_body).unwrap_or(false),
        "fetch HTTPS GET 200 OK by IP literal (127.0.0.1)",
        &fetch_code(&ip_resp),
    );

    // Deadline propagation: stalled TLS server triggers FetchError::Timeout.
    let (stall_port, stall_tx, stall_handle) = spawn_https_stall_once(acceptor_localhost.clone());
    let stall_resp = fetch_get_host("localhost.test", stall_port, true, Some(250), TlsConnector::from_arc(ca_config.clone()));
    let _ = stall_tx.send(());
    let _ = stall_handle.join();
    c.check(
        matches!(stall_resp, Err(FetchError::Timeout)),
        "TlsConn::set_deadline enforces timeout on stalled HTTPS server",
        &fetch_code(&stall_resp),
    );

    // Also plain HTTP via TlsConnector (secure == false).
    let plain_body = b"plain ok".to_vec();
    let (pport, phandle) = spawn_plain_http_once(plain_body.clone());
    let presp = fetch_get(pport, false, TlsConnector::from_arc(ca_config.clone()));
    let _ = phandle.join();
    c.check(
        presp.as_ref().map(|r| r.status == 200 && r.body == plain_body).unwrap_or(false),
        "TlsConnector plain HTTP (secure == false) works",
        &fetch_code(&presp),
    );

    // 2. Real STARTTLS SMTP via mail + TlsMailTransport.
    let (sport, sobs, shandle) = spawn_smtp_starttls_once(acceptor_localhost.clone());
    let (sres, senc) = run_smtp_delivery(sport, ca_config.clone(), false);
    let _ = shandle.join();
    let sobs_guard = sobs.lock().unwrap();
    c.check(
        matches!(sres, Ok(250)) && senc,
        "mail STARTTLS delivery succeeded (250 OK, encrypted)",
        &mail_code(&sres),
    );
    c.check(
        sobs_guard.tls_upgraded
            && !sobs_guard.pre_tls_commands.iter().any(|l| l.starts_with("AUTH") || l.starts_with("MAIL"))
            && sobs_guard.auth_plain_decoded.as_deref() == Some(b"\0mailer\0s3cret")
            && sobs_guard.message_received.as_deref() == Some(b"Subject: TLS test\r\n\r\nHello over TLS.\r\n"),
        "SMTP credentials and message sent ONLY AFTER STARTTLS upgrade",
        &format!("pre={:?} post={:?}", sobs_guard.pre_tls_commands, sobs_guard.post_tls_commands),
    );
    drop(sobs_guard);

    // 3. Real implicit SMTPS via TlsMailTransport::connect_smtps.
    let (mport, mobs, mhandle) = spawn_smtps_once(acceptor_localhost.clone());
    let (mres, menc) = run_smtp_delivery(mport, ca_config.clone(), true);
    let _ = mhandle.join();
    let mobs_guard = mobs.lock().unwrap();
    c.check(
        matches!(mres, Ok(250)) && menc,
        "mail implicit SMTPS delivery succeeded (250 OK)",
        &mail_code(&mres),
    );
    c.check(
        mobs_guard.tls_upgraded && mobs_guard.auth_plain_decoded.as_deref() == Some(b"\0mailer\0s3cret"),
        "SMTPS authenticated and delivered over TLS",
        "missing auth",
    );
    drop(mobs_guard);

    // 4a. Negative: Untrusted CA -> fetch refuses before sending request.
    let (u_hport, u_hobs, u_hhandle) = spawn_https_once(acceptor_localhost.clone(), b"secret".to_vec());
    let u_hresp = fetch_get(u_hport, true, TlsConnector::from_arc(other_ca_config.clone()));
    let _ = u_hhandle.join();
    c.check(
        matches!(u_hresp, Err(FetchError::TlsUnavailable)),
        "fetch refuses untrusted CA (TlsUnavailable)",
        &fetch_code(&u_hresp),
    );
    c.check(
        u_hobs.lock().unwrap().requests.is_empty(),
        "fetch sent zero HTTP bytes to untrusted CA server",
        "request leaked",
    );

    // 4b. Negative: Untrusted CA -> mail STARTTLS refuses before sending credentials.
    let (u_sport, u_sobs, u_shandle) = spawn_smtp_starttls_once(acceptor_localhost.clone());
    let (u_sres, u_senc) = run_smtp_delivery(u_sport, other_ca_config.clone(), false);
    let _ = u_shandle.join();
    let u_sobs_guard = u_sobs.lock().unwrap();
    c.check(
        matches!(u_sres, Err(MailError::TlsFailed)) && !u_senc,
        "mail STARTTLS refuses untrusted CA (TlsFailed, !is_encrypted)",
        &format!("{} enc={}", mail_code(&u_sres), u_senc),
    );
    c.check(
        !u_sobs_guard.tls_upgraded
            && !u_sobs_guard.pre_tls_commands.iter().any(|l| l.starts_with("AUTH") || l.starts_with("MAIL"))
            && u_sobs_guard.auth_plain_decoded.is_none(),
        "mail sent zero credentials to untrusted CA server",
        "credentials leaked",
    );
    drop(u_sobs_guard);

    // 4c. Negative: Untrusted CA -> mail SMTPS refuses.
    let (u_mport, _u_mobs, u_mhandle) = spawn_smtps_once(acceptor_localhost.clone());
    let (u_mres, u_menc) = run_smtp_delivery(u_mport, other_ca_config.clone(), true);
    let _ = u_mhandle.join();
    c.check(
        matches!(u_mres, Err(MailError::TlsFailed)) && !u_menc,
        "mail SMTPS refuses untrusted CA (TlsFailed)",
        &mail_code(&u_mres),
    );

    // 5a. Negative: Wrong hostname (cert for other.example, connecting to localhost) -> fetch refuses.
    let (w_hport, w_hobs, w_hhandle) = spawn_https_once(acceptor_other_host.clone(), b"secret".to_vec());
    let w_hresp = fetch_get(w_hport, true, TlsConnector::from_arc(ca_config.clone()));
    let _ = w_hhandle.join();
    c.check(
        matches!(w_hresp, Err(FetchError::TlsUnavailable)),
        "fetch refuses wrong hostname cert (other.example vs localhost)",
        &fetch_code(&w_hresp),
    );
    c.check(
        w_hobs.lock().unwrap().requests.is_empty(),
        "fetch sent zero HTTP bytes on hostname mismatch",
        "request leaked",
    );

    // 5b. Negative: Wrong hostname -> mail STARTTLS refuses before sending credentials.
    let (w_sport, w_sobs, w_shandle) = spawn_smtp_starttls_once(acceptor_other_host);
    let (w_sres, w_senc) = run_smtp_delivery(w_sport, ca_config.clone(), false);
    let _ = w_shandle.join();
    let w_sobs_guard = w_sobs.lock().unwrap();
    c.check(
        matches!(w_sres, Err(MailError::TlsFailed)) && !w_senc,
        "mail STARTTLS refuses wrong hostname cert (other.example vs localhost)",
        &format!("{} enc={}", mail_code(&w_sres), w_senc),
    );
    c.check(
        !w_sobs_guard.tls_upgraded
            && !w_sobs_guard.pre_tls_commands.iter().any(|l| l.starts_with("AUTH") || l.starts_with("MAIL"))
            && w_sobs_guard.auth_plain_decoded.is_none(),
        "mail sent zero credentials on hostname mismatch",
        "credentials leaked",
    );

    // 6. A mail server that never answers: every route gives up in time.
    for (route, took, refused) in silent_mail_server(&ca_config) {
        let (least, most) = if route == "connect_starttls_timeout" { (0.4, 10.0) } else { (28.0, 45.0) };
        c.check(
            refused && took > least && took < most,
            &format!("{} to a silent server ends within its limit", route),
            &format!("{} s, mail.io.connect: {}", took, refused),
        );
    }

    println!("tls client check: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
