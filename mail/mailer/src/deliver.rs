//! Transports, the mailer configuration, and the loop that drives a session.
//!
//! TLS is the default and cannot be switched off silently. `Mailer::smtp` builds a mailer for
//! a real server: the session requires STARTTLS before anything after EHLO, and credentials
//! can only be sent once the transport says it is encrypted. The plain `TcpTransport` cannot
//! encrypt, so with it alone such a mailer fails closed with `mail.tls.unavailable`; the TLS
//! transport is the `tls/` library's (seam: implement `Transport::start_tls`). Plain text
//! needs the named opt-out `Mailer::local_relay_plaintext`, which connects to 127.0.0.1 only
//! and holds no credentials.
//!
//! The third route is for tests and local runs: `Mailer::in_memory_test_sink`, a named opt-in
//! that delivers to a `MemSink` in this process (see `testing`). It holds no credentials,
//! refuses `connect_tcp`, its session runs only over a connection to its own sink
//! (`Mailer::admits`, checked by `Mailer::deliver`, `send_job` and `cascabel_mail_queue`), and
//! `describe` shows it in capitals.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::log::{MailEvent, MailLog, NoLog};
use crate::testing::{MemSink, MemTransport};

use cascabel_mail::{Credentials, Domain, Envelope, Io, MailError, Mailbox, Security, Session, Stamp, Step};

/// A byte stream to a mail server.
pub trait Transport {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError>;
    /// Reads at least one byte, waiting at most `timeout_secs`. `Io::Closed` at end of stream.
    fn read_some(&mut self, buf: &mut [u8], timeout_secs: u64) -> Result<usize, MailError>;
    /// Runs the TLS handshake for `server` on this stream (after STARTTLS). A transport that
    /// cannot encrypt returns `mail.tls.unavailable`.
    fn start_tls(&mut self, server: &Domain) -> Result<(), MailError>;
    /// Whether the stream is encrypted now. The session sends credentials only when this is
    /// true, so an implementation must not claim it falsely (this is trusted, not checked).
    fn is_encrypted(&self) -> bool;
    /// The test-sink connection this transport is, if it is one. Only `MemTransport` (and
    /// `Connection` holding one) answers `Some`: a test-sink mailer's session runs over
    /// nothing else (`Mailer::deliver`). Leave the default for every other transport.
    fn as_test_sink(&self) -> Option<&MemTransport> {
        None
    }
}

/// How long connecting to a mail server may take when the caller names no limit.
pub const CONNECT_LIMIT: Duration = Duration::from_secs(30);

/// Opens a TCP connection to `address` (`host:port`) with `connect_any`. Looking the name up is
/// not covered by `limit`.
pub fn connect_within(address: &str, limit: Duration) -> Result<TcpStream, MailError> {
    match address.to_socket_addrs() {
        Ok(found) => connect_any(&found.collect::<Vec<SocketAddr>>(), limit),
        Err(_) => Err(MailError::Io(Io::Connect)),
    }
}

/// Opens a TCP connection to the first of `addrs` that answers, in order. `limit` covers all
/// attempts: each address gets an equal share of the time that is left, so one that does not
/// answer leaves time for the next.
pub fn connect_any(addrs: &[SocketAddr], limit: Duration) -> Result<TcpStream, MailError> {
    let start = Instant::now();
    let mut untried = addrs.len() as u32;
    for addr in addrs.iter() {
        let share = limit.saturating_sub(start.elapsed()) / untried;
        if share.is_zero() {
            break;
        }
        if let Ok(stream) = TcpStream::connect_timeout(addr, share) {
            return Ok(stream);
        }
        untried -= 1;
    }
    Err(MailError::Io(Io::Connect))
}

/// Plain TCP. It never encrypts.
pub struct TcpTransport {
    stream: TcpStream,
}

impl TcpTransport {
    fn connect_to(address: &str) -> Result<TcpTransport, MailError> {
        let stream = connect_within(address, CONNECT_LIMIT)?;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(600)));
        Ok(TcpTransport { stream })
    }
}

impl Transport for TcpTransport {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        match self.stream.write_all(bytes) {
            Ok(()) => Ok(()),
            Err(_) => Err(MailError::Io(Io::Write)),
        }
    }

    fn read_some(&mut self, buf: &mut [u8], timeout_secs: u64) -> Result<usize, MailError> {
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(timeout_secs.max(1))));
        match self.stream.read(buf) {
            Ok(0) => Err(MailError::Io(Io::Closed)),
            Ok(n) => Ok(n),
            Err(e) => {
                let kind = e.kind();
                if kind == std::io::ErrorKind::WouldBlock || kind == std::io::ErrorKind::TimedOut {
                    Err(MailError::Io(Io::Timeout))
                } else {
                    Err(MailError::Io(Io::Read))
                }
            }
        }
    }

    fn start_tls(&mut self, _server: &Domain) -> Result<(), MailError> {
        Err(MailError::TlsUnavailable)
    }

    fn is_encrypted(&self) -> bool {
        false
    }
}

/// Where a mailer's messages go.
enum Route {
    /// A real server, by name (TLS required).
    Relay(Domain),
    /// A relay on 127.0.0.1 (the plain-text opt-out).
    LocalRelay,
    /// The in-memory test sink (the test opt-in): nothing leaves the process.
    TestSink(MemSink),
}

/// Where and how mail leaves. The fields are private: build one with `smtp`,
/// `local_relay_plaintext` or `in_memory_test_sink`, so a route and its security always match.
pub struct Mailer {
    route: Route,
    port: u16,
    security: Security,
    helo: Domain,
    from: Mailbox,
    log: Arc<dyn MailLog>,
}

impl Mailer {
    /// A real server, with TLS required (STARTTLS) and optional credentials.
    pub fn smtp(host: Domain, port: u16, credentials: Option<Credentials>, helo: Domain, from: Mailbox) -> Mailer {
        Mailer { route: Route::Relay(host), port, security: Security::Tls(credentials), helo, from, log: Arc::new(NoLog) }
    }

    /// The opt-out: plain text to a relay (an MTA) listening on 127.0.0.1:`port`, with no
    /// credentials. The relay is responsible for TLS onward.
    pub fn local_relay_plaintext(port: u16, helo: Domain, from: Mailbox) -> Mailer {
        Mailer { route: Route::LocalRelay, port, security: Security::LocalRelayPlaintext, helo, from, log: Arc::new(NoLog) }
    }

    /// THE TEST OPT-IN: delivers to `sink`, in this process, over a real SMTP conversation
    /// in memory. Nothing is delivered to anyone. No credentials (the session's plain-text
    /// mode, which never sends AUTH); `connect_tcp` is refused, and `Mailer::deliver` refuses
    /// any transport but a connection to `sink` (`admits`); `describe` and
    /// `Catalog::test_sink` say so. For an app's self-checks and local runs only.
    pub fn in_memory_test_sink(sink: &MemSink, helo: Domain, from: Mailbox) -> Mailer {
        Mailer {
            route: Route::TestSink(sink.clone()),
            port: 0,
            security: Security::LocalRelayPlaintext,
            helo,
            from,
            log: Arc::new(NoLog),
        }
    }

    /// Whether this mailer is the in-memory test sink (nothing it sends is delivered).
    pub fn is_test_sink(&self) -> bool {
        match &self.route {
            Route::TestSink(_) => true,
            _ => false,
        }
    }

    /// Sends this mailer's events (sent, already sent, failed) to `log`; without it they are
    /// discarded. `ToLog(logger)` writes them through observe.
    pub fn logging(mut self, log: Arc<dyn MailLog>) -> Mailer {
        self.log = log;
        self
    }

    /// Records one event in this mailer's log.
    pub fn record(&self, event: MailEvent) {
        self.log.record(event);
    }

    /// Records how one delivery of `message` bytes to `envelope` ended.
    pub fn record_result(&self, envelope: &Envelope, message: &[u8], result: &Result<u16, MailError>) {
        match result {
            Ok(code) => self.record(MailEvent::Sent {
                code: *code,
                recipients: envelope.recipients().len() as u32,
                bytes: message.len() as u64,
            }),
            Err(e) => self.record(MailEvent::Failed { code: e.code(), transient: e.transient(), reply: e.reply_code() }),
        }
    }

    /// The default sender.
    pub fn from(&self) -> &Mailbox {
        &self.from
    }

    /// The TCP transport to the configured relay. Refused (`mail.io.connect`) for the test
    /// sink, which has no address to connect to.
    pub fn connect_tcp(&self) -> Result<TcpTransport, MailError> {
        match &self.route {
            Route::Relay(h) => {
                let name = String::from_utf8_lossy(h.as_bytes()).to_string();
                TcpTransport::connect_to(&format!("{}:{}", name, self.port))
            }
            Route::LocalRelay => TcpTransport::connect_to(&format!("127.0.0.1:{}", self.port)),
            Route::TestSink(_) => Err(MailError::Io(Io::Connect)),
        }
    }

    /// A connection to the test sink. Refused (`mail.io.connect`) unless this mailer was
    /// declared with `in_memory_test_sink`.
    pub fn connect_test_sink(&self) -> Result<MemTransport, MailError> {
        match &self.route {
            Route::TestSink(sink) => sink.connect(),
            _ => Err(MailError::Io(Io::Connect)),
        }
    }

    /// A connection along this mailer's declared route, for the routes this crate can open:
    /// the test sink, or plain TCP to the loopback relay (`local_relay_plaintext`). A
    /// `Mailer::smtp` route needs TLS, which this crate does not have (it is the `tls/`
    /// library's `TlsMailTransport`), so for it this refuses with `mail.tls.unavailable`
    /// before opening anything. An app whose production mailer is `smtp` opens the TLS
    /// transport itself in `SendsMail::connect` when `is_test_sink()` is false.
    pub fn connect(&self) -> Result<Connection, MailError> {
        match &self.route {
            Route::TestSink(sink) => sink.connect().map(Connection::TestSink),
            Route::LocalRelay => self.connect_tcp().map(Connection::Tcp),
            Route::Relay(_) => Err(MailError::TlsUnavailable),
        }
    }

    /// Whether `transport` may carry this mailer's session. A test-sink mailer's session is
    /// plain text with no opt-out named, so it runs only over a connection to its own sink;
    /// over anything else it is refused with `mail.tls.unavailable` (permanent) before a
    /// byte is written. Every other mailer accepts any transport (its session enforces TLS).
    pub fn admits<T: Transport>(&self, transport: &T) -> Result<(), MailError> {
        match &self.route {
            Route::TestSink(sink) => match transport.as_test_sink() {
                Some(t) if t.is_on(sink) => Ok(()),
                _ => Err(MailError::TlsUnavailable),
            },
            _ => Ok(()),
        }
    }

    /// Sends `message` to `envelope` over `transport` (see `deliver`), after `admits`: a
    /// test-sink mailer never talks to anything but its sink. `send_job` and
    /// `cascabel_mail_queue` send through this; prefer it to `session` + `deliver`.
    pub fn deliver<T: Transport>(
        &self,
        transport: &mut T,
        envelope: Envelope,
        message: Vec<u8>,
        on_accepted: &mut dyn FnMut(u16),
    ) -> Result<u16, MailError> {
        self.admits(&*transport)?;
        deliver(transport, self.session(envelope, message), self.tls_name(), on_accepted)
    }

    /// A session for one message. Low level: `deliver(transport, session, ..)` drives it over
    /// whatever transport the caller passes and does not check `admits`; use `Mailer::deliver`.
    pub fn session(&self, envelope: Envelope, message: Vec<u8>) -> Session {
        Session::new(self.helo.clone(), self.security.clone(), envelope, message, false)
    }

    /// The server name TLS checks.
    pub fn tls_name(&self) -> &Domain {
        match &self.route {
            Route::Relay(h) => h,
            _ => &self.helo,
        }
    }

    /// Rows for `describe`. Never shows a password.
    pub fn describe(&self) -> Vec<(&'static str, String)> {
        let mut rows = Vec::new();
        let relay = match &self.route {
            Route::Relay(h) => format!("{}:{}", String::from_utf8_lossy(h.as_bytes()), self.port),
            Route::LocalRelay => format!("127.0.0.1:{} (local relay)", self.port),
            Route::TestSink(_) => "IN-MEMORY TEST SINK: NOTHING IS DELIVERED".to_string(),
        };
        rows.push(("relay", relay));
        let security = match (&self.route, &self.security) {
            (Route::TestSink(_), _) => {
                "none: in-memory test sink (opt-in: Mailer::in_memory_test_sink); for tests only, never production"
                    .to_string()
            }
            (_, Security::Tls(_)) => "TLS required (STARTTLS); fails closed without it".to_string(),
            (_, Security::LocalRelayPlaintext) => {
                "plain text to a loopback relay (opt-out: LocalRelayPlaintext)".to_string()
            }
        };
        rows.push(("security", security));
        let creds = match &self.security {
            Security::Tls(Some(c)) => format!("AUTH as {} (sent only over TLS)", String::from_utf8_lossy(c.user())),
            _ => "none".to_string(),
        };
        rows.push(("credentials", creds));
        rows.push(("helo", String::from_utf8_lossy(self.helo.as_bytes()).to_string()));
        rows.push(("from", String::from_utf8_lossy(&self.from.address().to_bytes()).to_string()));
        rows
    }
}

/// A connection along a mailer's route (`Mailer::connect`).
pub enum Connection {
    Tcp(TcpTransport),
    TestSink(MemTransport),
}

impl Transport for Connection {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        match self {
            Connection::Tcp(t) => t.write_all(bytes),
            Connection::TestSink(t) => t.write_all(bytes),
        }
    }

    fn read_some(&mut self, buf: &mut [u8], timeout_secs: u64) -> Result<usize, MailError> {
        match self {
            Connection::Tcp(t) => t.read_some(buf, timeout_secs),
            Connection::TestSink(t) => t.read_some(buf, timeout_secs),
        }
    }

    fn start_tls(&mut self, server: &Domain) -> Result<(), MailError> {
        match self {
            Connection::Tcp(t) => t.start_tls(server),
            Connection::TestSink(t) => t.start_tls(server),
        }
    }

    fn is_encrypted(&self) -> bool {
        match self {
            Connection::Tcp(t) => t.is_encrypted(),
            Connection::TestSink(t) => t.is_encrypted(),
        }
    }

    fn as_test_sink(&self) -> Option<&MemTransport> {
        match self {
            Connection::Tcp(_) => None,
            Connection::TestSink(t) => Some(t),
        }
    }
}

/// Unix time, injected so rendering and tests are deterministic.
pub trait Clock {
    fn unix_now(&self) -> u64;
}

/// The system clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_now(&self) -> u64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs(),
            Err(_) => 0,
        }
    }
}

/// A clock that always says the same time (tests and examples).
pub struct FixedClock(pub u64);

impl Clock for FixedClock {
    fn unix_now(&self) -> u64 {
        self.0
    }
}

/// Random bytes, injected.
pub trait Entropy {
    fn fill16(&mut self) -> [u8; 16];
}

/// The kernel's `getrandom`. Aborts if it fails: a message must never get a guessable id.
pub struct OsEntropy;

impl Entropy for OsEntropy {
    fn fill16(&mut self) -> [u8; 16] {
        let mut buf = [0u8; 16];
        let n = std::os::linux::getrandom(&mut buf, 0);
        if n != 16 {
            panic!("getrandom failed");
        }
        buf
    }
}

/// A counter, for tests and examples: 0, 1, 2, ... in the last byte.
pub struct SeqEntropy(pub u8);

impl Entropy for SeqEntropy {
    fn fill16(&mut self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[15] = self.0;
        self.0 = self.0.wrapping_add(1);
        b
    }
}

/// A stamp from a clock and an entropy source.
pub fn stamp(clock: &dyn Clock, entropy: &mut dyn Entropy) -> Stamp {
    Stamp { unix: clock.unix_now(), random: entropy.fill16() }
}

/// Drives `session` over `transport` until the server has accepted the message and the
/// conversation is closed, or a failure. `on_accepted` is called with the reply code the
/// moment the server accepts (before QUIT), so a delivery log can record it even if the
/// connection then breaks. Returns that code.
pub fn deliver<T: Transport>(
    transport: &mut T,
    session: Session,
    tls_name: &Domain,
    on_accepted: &mut dyn FnMut(u16),
) -> Result<u16, MailError> {
    let mut s = session;
    let mut accepted: Option<u16> = None;
    let mut buf = [0u8; 4096];
    let mut step = Step::Wait;
    loop {
        step = match step {
            Step::Wait => match transport.read_some(&mut buf, s.timeout_secs()) {
                Ok(n) => s.receive(&buf[..n]),
                Err(e) => return finish(accepted, e),
            },
            Step::Send(bytes) => match transport.write_all(&bytes) {
                Ok(()) => s.advance(),
                Err(e) => return finish(accepted, e),
            },
            Step::StartTls => match transport.start_tls(tls_name) {
                Ok(()) => s.tls_started(transport.is_encrypted()),
                Err(e) => {
                    let _ = s.tls_started(false);
                    return finish(accepted, e);
                }
            },
            Step::Accepted(code) => {
                accepted = Some(code);
                on_accepted(code);
                s.advance()
            }
            Step::Closed => {
                return match accepted {
                    Some(code) => Ok(code),
                    None => Err(MailError::Io(Io::Closed)),
                }
            }
            Step::Failed(e) => return finish(accepted, e),
        };
    }
}

/// After acceptance, a failure (of QUIT, say) does not undo the delivery.
fn finish(accepted: Option<u16>, e: MailError) -> Result<u16, MailError> {
    match accepted {
        Some(code) => Ok(code),
        None => Err(e),
    }
}
