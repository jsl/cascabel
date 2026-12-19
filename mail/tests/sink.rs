//! A tiny SMTP server for tests: it answers a client the way a configured server would and
//! captures each message it accepts (unstuffed, as a real server stores it). The same logic
//! runs in memory (`Fake`, a `Transport`) and over a real loopback socket (`serve`).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use cascabel_mailer::{Domain, Io, MailError, Transport};

/// How the sink behaves.
#[derive(Clone)]
pub struct Conf {
    pub greeting: Vec<u8>,
    pub starttls: bool,
    pub auth: &'static str,
    pub size: u64,
    pub rcpt_code: u16,
    pub data_code: u16,
    pub message_code: u16,
    /// Bytes sent right after the 220 to STARTTLS (an injection attempt).
    pub inject_after_starttls: Vec<u8>,
    /// Replaces the EHLO reply.
    pub ehlo_reply: Option<Vec<u8>>,
}

impl Conf {
    pub fn plain() -> Conf {
        Conf {
            greeting: b"220 sink.test ESMTP\r\n".to_vec(),
            starttls: false,
            auth: "",
            size: 0,
            rcpt_code: 250,
            data_code: 354,
            message_code: 250,
            inject_after_starttls: Vec::new(),
            ehlo_reply: None,
        }
    }
}

/// What the sink saw.
pub struct State {
    pub conf: Conf,
    pub buf: Vec<u8>,
    pub in_data: bool,
    pub data: Vec<u8>,
    pub tls: bool,
    pub commands: Vec<Vec<u8>>,
    pub messages: Vec<Vec<u8>>,
    pub senders: Vec<Vec<u8>>,
    pub recipients: Vec<Vec<u8>>,
    pub login_step: u8,
}

impl State {
    pub fn new(conf: Conf) -> State {
        State {
            conf,
            buf: Vec::new(),
            in_data: false,
            data: Vec::new(),
            tls: false,
            commands: Vec::new(),
            messages: Vec::new(),
            senders: Vec::new(),
            recipients: Vec::new(),
            login_step: 0,
        }
    }

    /// Whether any command the client sent starts with `prefix`.
    pub fn saw(&self, prefix: &[u8]) -> bool {
        self.commands.iter().any(|c| c.starts_with(prefix))
    }

    fn ehlo(&self) -> Vec<u8> {
        if let Some(r) = &self.conf.ehlo_reply {
            return r.clone();
        }
        let mut r = b"250-sink.test greets you\r\n".to_vec();
        if self.conf.starttls && !self.tls {
            r.extend_from_slice(b"250-STARTTLS\r\n");
        }
        if !self.conf.auth.is_empty() {
            r.extend_from_slice(format!("250-AUTH {}\r\n", self.conf.auth).as_bytes());
        }
        if self.conf.size > 0 {
            r.extend_from_slice(format!("250-SIZE {}\r\n", self.conf.size).as_bytes());
        }
        r.extend_from_slice(b"250 8BITMIME\r\n");
        r
    }

    /// Takes client bytes; returns the reply bytes.
    pub fn on_bytes(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if self.in_data {
                // Look for CRLF . CRLF (the data block starts right after 354, so a `.` CRLF
                // at the very start also ends it).
                let end = find_end(&self.buf);
                match end {
                    Some((body_end, total)) => {
                        let raw: Vec<u8> = self.buf[..body_end].to_vec();
                        self.buf.drain(..total);
                        self.in_data = false;
                        let stored = cascabel_mail::dot_unstuff(&raw);
                        if self.conf.message_code == 250 {
                            self.messages.push(stored);
                        }
                        out.extend_from_slice(format!("{} done\r\n", self.conf.message_code).as_bytes());
                        continue;
                    }
                    None => break,
                }
            }
            let pos = match self.buf.windows(2).position(|w| w == b"\r\n") {
                Some(p) => p,
                None => break,
            };
            let line: Vec<u8> = self.buf[..pos].to_vec();
            self.buf.drain(..pos + 2);
            self.commands.push(line.clone());
            let upper: Vec<u8> = line.iter().map(|b| b.to_ascii_uppercase()).collect();
            if self.login_step == 1 {
                self.login_step = 2;
                out.extend_from_slice(b"334 UGFzc3dvcmQ6\r\n");
            } else if self.login_step == 2 {
                self.login_step = 0;
                out.extend_from_slice(b"235 ok\r\n");
            } else if upper.starts_with(b"EHLO ") {
                out.extend_from_slice(&self.ehlo());
            } else if upper == b"STARTTLS" {
                out.extend_from_slice(b"220 go ahead\r\n");
                out.extend_from_slice(&self.conf.inject_after_starttls.clone());
            } else if upper.starts_with(b"AUTH PLAIN ") {
                out.extend_from_slice(b"235 ok\r\n");
            } else if upper == b"AUTH LOGIN" {
                self.login_step = 1;
                out.extend_from_slice(b"334 VXNlcm5hbWU6\r\n");
            } else if upper.starts_with(b"MAIL FROM:") {
                self.senders.push(line[10..].to_vec());
                out.extend_from_slice(b"250 ok\r\n");
            } else if upper.starts_with(b"RCPT TO:") {
                self.recipients.push(line[8..].to_vec());
                out.extend_from_slice(format!("{} rcpt\r\n", self.conf.rcpt_code).as_bytes());
            } else if upper == b"DATA" {
                if self.conf.data_code == 354 {
                    self.in_data = true;
                }
                out.extend_from_slice(format!("{} go\r\n", self.conf.data_code).as_bytes());
            } else if upper == b"QUIT" {
                out.extend_from_slice(b"221 bye\r\n");
            } else {
                out.extend_from_slice(b"500 what\r\n");
            }
        }
        out
    }
}

/// Where the data block ends: (end of the message bytes, bytes consumed).
fn find_end(buf: &[u8]) -> Option<(usize, usize)> {
    if buf.starts_with(b".\r\n") {
        return Some((0, 3));
    }
    buf.windows(5).position(|w| w == b"\r\n.\r\n").map(|p| (p + 2, p + 5))
}

/// The sink in memory, as a transport. `start_tls` succeeds when the sink offers STARTTLS:
/// a stand-in for the TLS library's transport, used to test what happens after encryption.
pub struct Fake {
    pub state: State,
    pub pending: Vec<u8>,
    pub encrypted: bool,
    pub can_tls: bool,
}

impl Fake {
    pub fn new(conf: Conf, can_tls: bool) -> Fake {
        let pending = conf.greeting.clone();
        Fake { state: State::new(conf), pending, encrypted: false, can_tls }
    }
}

impl Transport for Fake {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        let reply = self.state.on_bytes(bytes);
        self.pending.extend_from_slice(&reply);
        Ok(())
    }

    fn read_some(&mut self, buf: &mut [u8], _timeout: u64) -> Result<usize, MailError> {
        if self.pending.is_empty() {
            return Err(MailError::Io(Io::Timeout));
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }

    fn start_tls(&mut self, _server: &Domain) -> Result<(), MailError> {
        if !self.can_tls {
            return Err(MailError::TlsUnavailable);
        }
        self.encrypted = true;
        self.state.tls = true;
        self.pending.clear();
        Ok(())
    }

    fn is_encrypted(&self) -> bool {
        self.encrypted
    }
}

/// The ports a live check may bind: `CASCABEL_TEST_PORTS=LO-HI` (inclusive) on a shared host,
/// else the default range.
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

/// Binds the first free port in 4950..5249 (or `CASCABEL_TEST_PORTS`) on 127.0.0.1.
pub fn bind() -> (TcpListener, u16) {
    let (lo, hi) = port_range(4950, 5249);
    let mut port: u16 = lo;
    while port <= hi {
        if let Ok(l) = TcpListener::bind(format!("127.0.0.1:{}", port).as_str()) {
            return (l, port);
        }
        port += 1;
    }
    panic!("no free port in the test range");
}

/// Serves `connections` connections on `listener` with the sink, one at a time, on a thread.
/// The captured states are pushed to `log`.
pub fn serve(listener: TcpListener, conf: Conf, connections: usize, log: Arc<Mutex<Vec<State>>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for _ in 0..connections {
            let (mut stream, _) = match listener.accept() {
                Ok(s) => s,
                Err(_) => return,
            };
            let mut state = State::new(conf.clone());
            let _ = stream.write_all(&conf.greeting);
            let mut buf = [0u8; 65536];
            loop {
                let n = match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let reply = state.on_bytes(&buf[..n]);
                if !reply.is_empty() && stream.write_all(&reply).is_err() {
                    break;
                }
                if state.commands.last().map(|c| c.as_slice() == b"QUIT").unwrap_or(false) {
                    break;
                }
            }
            log.lock().unwrap().push(state);
        }
    })
}
