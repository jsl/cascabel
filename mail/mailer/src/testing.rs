//! The in-memory test sink: a mail transport for apps and their tests (Rust dialect, tested).
//!
//! An app selects it in its `Mailer` declaration, by name, and nowhere else:
//!
//! ```text
//! let sink = MemSink::new();
//! let mailer = Mailer::in_memory_test_sink(&sink, helo, from);   // the loud opt-in
//! ... the app sends as it always does (send_job, cascabel_mail_queue::send) ...
//! assert!(sink.captured()[0].subject() == "Join Builders");
//! ```
//!
//! What it is:
//! - **A real SMTP conversation, in memory.** `MemTransport` answers the real
//!   `cascabel_mail::Session` (the same code that talks to a relay): greeting, EHLO, MAIL,
//!   RCPT, DATA, the dot-stuffed message, QUIT. What it accepts is stored unstuffed, as a
//!   server stores it, and `Captured` reads it back with the crate's reader (`read`), so a
//!   test sees the decoded subject, text, HTML and attachments, not base64.
//! - **Injected failures.** `fail_next(Failure::..)` scripts the next connection: a 4xx
//!   (`Temporary`, transient: the queue retries) or a 5xx (`Permanent`: the job fails), at the
//!   end of DATA or at any verb (`Failure::Reply(Verb, ReplyCode)`), or no connection at all
//!   (`Unreachable`). `refuse_recipient` refuses one address on every attempt.
//! - **Never encrypted, never on the network.** `MemTransport::is_encrypted` is always
//!   false and `start_tls` always fails, so a session that requires TLS (every
//!   `Mailer::smtp`) fails closed with `mail.tls.unavailable` over it, exactly as over plain
//!   TCP: the sink cannot be used to get around "TLS is required unless you name the
//!   opt-out". The test-sink mailer itself sends no credentials (it has none), refuses
//!   `connect_tcp`, and `Mailer::deliver` (which `send_job` and `cascabel_mail_queue` use)
//!   refuses to run its session over any transport but a connection to its own sink, with
//!   `mail.tls.unavailable` before a byte is written. The low-level pair `Mailer::session` +
//!   `deliver` does not check this; neither does it for `local_relay_plaintext`.
//! - **Addresses compare with ASCII case ignored** (`refuse_recipient`, `sent_to`), as most
//!   servers route them, so a refusal written `Ann@Example.ORG` refuses `ann@example.org`.
//!
//! What it is not: a model of every server. It never offers STARTTLS or AUTH, and it holds
//! what it accepted in memory for as long as the `MemSink` lives.

use std::sync::{Arc, Mutex};

use cascabel_mail::{dot_unstuff, read, Address, Domain, Io, MailError, ReadMessage};

use crate::deliver::Transport;

/// An SMTP step at which an injected reply strikes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Verb {
    /// The server's first line (220 normally).
    Greeting,
    /// The reply to EHLO.
    Ehlo,
    /// The reply to MAIL FROM (the sender).
    Mail,
    /// The reply to every RCPT TO (each recipient).
    Rcpt,
    /// The reply to DATA (354 normally).
    Data,
    /// The reply after the message's final dot (250 normally): the server's verdict.
    Message,
}

impl Verb {
    pub fn name(self) -> &'static str {
        match self {
            Verb::Greeting => "greeting",
            Verb::Ehlo => "ehlo",
            Verb::Mail => "mail",
            Verb::Rcpt => "rcpt",
            Verb::Data => "data",
            Verb::Message => "message",
        }
    }
}

/// A refusal code for an injected failure: 400 to 599. A success code cannot be injected,
/// so a scripted "failure" can never make the sink accept a message (the field is private;
/// `broken/forge_reply_code.rs`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ReplyCode {
    code: u16,
}

impl ReplyCode {
    /// `None` unless 400 <= code <= 599.
    pub fn new(code: u16) -> Option<ReplyCode> {
        if code >= 400 && code <= 599 {
            Some(ReplyCode { code })
        } else {
            None
        }
    }

    pub fn get(self) -> u16 {
        self.code
    }

    /// Whether a retry may succeed (4xx).
    pub fn temporary(self) -> bool {
        self.code < 500
    }
}

/// One injected failure, consumed by the next connection to the sink.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Failure {
    /// 451 after the message: transient, `MailError::transient()` is true (queues retry).
    Temporary,
    /// 550 after the message: permanent (queues fail the job at once).
    Permanent,
    /// This reply at this step.
    Reply(Verb, ReplyCode),
    /// The connection cannot be opened: `mail.io.connect`, transient.
    Unreachable,
}

/// A message the sink accepted: the envelope it was sent with and the bytes as stored.
/// Only the sink makes one (the fields are private; `broken/forge_captured.rs`), so a test
/// cannot count a message as sent that went through no SMTP conversation.
#[derive(Clone)]
pub struct Captured {
    sender: Vec<u8>,
    recipients: Vec<Vec<u8>>,
    bytes: Vec<u8>,
}

fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

/// Whether two addresses are the same, ASCII case ignored (see the module notes).
fn same_address(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
}

/// The address inside `<...>` of a MAIL or RCPT argument (parameters after it dropped).
fn angle(arg: &[u8]) -> Vec<u8> {
    crate::memory::extract_angle_bytes(arg)
}

impl Captured {
    /// The envelope sender (MAIL FROM), as an address.
    pub fn sender(&self) -> String {
        utf8(&self.sender)
    }

    /// The envelope recipients (RCPT TO), in order. These are who the message went to,
    /// Bcc included; the `To:` header is `read().to`.
    pub fn recipients(&self) -> Vec<String> {
        self.recipients.iter().map(|r| utf8(r)).collect()
    }

    /// Whether `address` was an envelope recipient (ASCII case ignored).
    pub fn sent_to(&self, address: &str) -> bool {
        self.recipients.iter().any(|r| same_address(r, address.as_bytes()))
    }

    /// The message as the server stored it (CR LF lines, dot-unstuffed).
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The message read back with the crate's reader. `None` only for bytes the writer did
    /// not make (the sink captures whatever a client sends).
    pub fn read(&self) -> Option<ReadMessage> {
        read(&self.bytes)
    }

    /// The decoded subject; empty when the message cannot be read.
    pub fn subject(&self) -> String {
        match self.read() {
            Some(m) => utf8(&m.subject),
            None => String::new(),
        }
    }

    /// The decoded plain-text part; empty when the message cannot be read.
    pub fn text(&self) -> String {
        match self.read() {
            Some(m) => utf8(&m.text),
            None => String::new(),
        }
    }

    /// The decoded HTML part, when there is one.
    pub fn html(&self) -> Option<String> {
        match self.read() {
            Some(m) => m.html.map(|h| utf8(&h)),
            None => None,
        }
    }

    /// The attachments: (file name, media type, bytes).
    pub fn attachments(&self) -> Vec<(String, String, Vec<u8>)> {
        match self.read() {
            Some(m) => m.attachments.iter().map(|a| (utf8(&a.name), utf8(&a.media), a.bytes.clone())).collect(),
            None => Vec::new(),
        }
    }

    /// The declared mail's name (the `X-Cascabel-Mail` header `MailDecl::compose` writes).
    pub fn mail_name(&self) -> Option<String> {
        self.header("X-Cascabel-Mail")
    }

    /// A header field's value (folds undone; not decoded), by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<String> {
        let m = self.read()?;
        for f in m.fields.iter() {
            if cascabel_mail::read::same_name(&f.name, name.as_bytes()) {
                return Some(utf8(&f.value));
            }
        }
        None
    }
}

/// What the sink holds: the script of failures, the refused recipients, what it accepted.
struct SinkState {
    script: Vec<Failure>,
    refused: Vec<(Vec<u8>, ReplyCode)>,
    captured: Vec<Captured>,
    attempts: usize,
}

/// The sink: shared by the mailer (which opens transports to it) and the test (which reads
/// what it accepted and scripts failures). Cloning shares it.
#[derive(Clone)]
pub struct MemSink {
    state: Arc<Mutex<SinkState>>,
}

impl MemSink {
    pub fn new() -> MemSink {
        MemSink {
            state: Arc::new(Mutex::new(SinkState {
                script: Vec::new(),
                refused: Vec::new(),
                captured: Vec::new(),
                attempts: 0,
            })),
        }
    }

    /// Queues a failure for the next connection (each connection consumes one; a
    /// connection with nothing queued accepts). Call it several times to script several
    /// attempts.
    pub fn fail_next(&self, failure: Failure) {
        self.state.lock().unwrap().script.push(failure);
    }

    /// Refuses `address` (ASCII case ignored) at RCPT with `code` on every attempt until
    /// `clear_refusals`.
    pub fn refuse_recipient(&self, address: &Address, code: ReplyCode) {
        self.state.lock().unwrap().refused.push((address.to_bytes(), code));
    }

    /// Forgets the refused recipients and any failures still queued.
    pub fn clear_refusals(&self) {
        let mut s = self.state.lock().unwrap();
        s.refused.clear();
        s.script.clear();
    }

    /// Every message accepted so far, oldest first.
    pub fn captured(&self) -> Vec<Captured> {
        self.state.lock().unwrap().captured.clone()
    }

    /// Takes every message accepted so far, leaving the sink empty.
    pub fn take(&self) -> Vec<Captured> {
        let mut s = self.state.lock().unwrap();
        std::mem::replace(&mut s.captured, Vec::new())
    }

    /// The number of messages accepted so far.
    pub fn count(&self) -> usize {
        self.state.lock().unwrap().captured.len()
    }

    /// The last message accepted.
    pub fn last(&self) -> Option<Captured> {
        self.state.lock().unwrap().captured.last().cloned()
    }

    /// The messages whose envelope included `address` (ASCII case ignored).
    pub fn sent_to(&self, address: &str) -> Vec<Captured> {
        self.state.lock().unwrap().captured.iter().filter(|c| c.sent_to(address)).cloned().collect()
    }

    /// The number of connections opened (attempts), including failed ones.
    pub fn attempts(&self) -> usize {
        self.state.lock().unwrap().attempts
    }

    /// Opens a connection: counts the attempt and takes the next scripted failure. Crate
    /// private: only a mailer declared with `Mailer::in_memory_test_sink` opens one
    /// (`Mailer::connect`, `Mailer::connect_test_sink`), so `describe` always shows where
    /// mail goes (`broken/sink_without_mailer.rs`).
    pub(crate) fn connect(&self) -> Result<MemTransport, MailError> {
        let failure = {
            let mut s = self.state.lock().unwrap();
            s.attempts += 1;
            if s.script.is_empty() {
                None
            } else {
                Some(s.script.remove(0))
            }
        };
        if failure == Some(Failure::Unreachable) {
            return Err(MailError::Io(Io::Connect));
        }
        let injected = match failure {
            Some(Failure::Temporary) => Some((Verb::Message, 451)),
            Some(Failure::Permanent) => Some((Verb::Message, 550)),
            Some(Failure::Reply(verb, code)) => Some((verb, code.get())),
            _ => None,
        };
        let greeting = match injected {
            Some((Verb::Greeting, code)) => format!("{} sink.test unavailable\r\n", code).into_bytes(),
            _ => b"220 sink.test ESMTP (in-memory test sink)\r\n".to_vec(),
        };
        Ok(MemTransport {
            sink: self.clone(),
            injected,
            pending: greeting,
            buf: Vec::new(),
            in_data: false,
            sender: Vec::new(),
            recipients: Vec::new(),
            closed: false,
        })
    }

    fn refused(&self, address: &[u8]) -> Option<ReplyCode> {
        let s = self.state.lock().unwrap();
        for (a, code) in s.refused.iter() {
            if same_address(a, address) {
                return Some(*code);
            }
        }
        None
    }

    /// Whether `other` is this sink (a clone of it), not merely an equal one.
    fn same(&self, other: &MemSink) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    fn store(&self, captured: Captured) {
        self.state.lock().unwrap().captured.push(captured);
    }
}

/// One connection to the sink. Only a test-sink `Mailer` opens one (`broken/forge_mem_transport.rs`).
pub struct MemTransport {
    sink: MemSink,
    injected: Option<(Verb, u16)>,
    pending: Vec<u8>,
    buf: Vec<u8>,
    in_data: bool,
    sender: Vec<u8>,
    recipients: Vec<Vec<u8>>,
    closed: bool,
}

/// Where the data block ends: (end of the message bytes, bytes consumed).
fn find_end(buf: &[u8]) -> Option<(usize, usize)> {
    crate::memory::find_data_end(buf)
}

impl MemTransport {
    /// Whether this connection goes to `sink` (`Mailer::admits`).
    pub(crate) fn is_on(&self, sink: &MemSink) -> bool {
        self.sink.same(sink)
    }

    /// The injected code for `verb`, if this connection's failure strikes there.
    fn injected_at(&self, verb: Verb) -> Option<u16> {
        match self.injected {
            Some((v, code)) if v == verb => Some(code),
            _ => None,
        }
    }

    fn reply(&mut self, line: String) {
        self.pending.extend_from_slice(line.as_bytes());
    }

    /// Takes client bytes and queues the replies.
    fn on_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        loop {
            if self.in_data {
                match find_end(&self.buf) {
                    Some((body_end, total)) => {
                        let raw: Vec<u8> = self.buf[..body_end].to_vec();
                        self.buf.drain(..total);
                        self.in_data = false;
                        match self.injected_at(Verb::Message) {
                            Some(code) => self.reply(format!("{} refused by the test sink\r\n", code)),
                            None => {
                                self.sink.store(Captured {
                                    sender: self.sender.clone(),
                                    recipients: self.recipients.clone(),
                                    bytes: dot_unstuff(&raw),
                                });
                                self.reply(String::from("250 accepted by the test sink\r\n"));
                            }
                        }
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
            let upper: Vec<u8> = line.iter().map(|b| b.to_ascii_uppercase()).collect();
            if upper.starts_with(b"EHLO ") {
                match self.injected_at(Verb::Ehlo) {
                    Some(code) => self.reply(format!("{} ehlo refused\r\n", code)),
                    None => self.reply(String::from("250-sink.test\r\n250 8BITMIME\r\n")),
                }
            } else if upper.starts_with(b"MAIL FROM:") {
                match self.injected_at(Verb::Mail) {
                    Some(code) => self.reply(format!("{} sender refused\r\n", code)),
                    None => {
                        self.sender = angle(&line[10..]);
                        self.recipients.clear();
                        self.reply(String::from("250 ok\r\n"));
                    }
                }
            } else if upper.starts_with(b"RCPT TO:") {
                let address = angle(&line[8..]);
                let refused = match self.injected_at(Verb::Rcpt) {
                    Some(code) => Some(code),
                    None => self.sink.refused(&address).map(|c| c.get()),
                };
                match refused {
                    Some(code) => self.reply(format!("{} recipient refused\r\n", code)),
                    None => {
                        self.recipients.push(address);
                        self.reply(String::from("250 ok\r\n"));
                    }
                }
            } else if upper == b"DATA" {
                match self.injected_at(Verb::Data) {
                    Some(code) => self.reply(format!("{} data refused\r\n", code)),
                    None => {
                        self.in_data = true;
                        self.reply(String::from("354 go ahead\r\n"));
                    }
                }
            } else if upper == b"QUIT" {
                self.closed = true;
                self.reply(String::from("221 bye\r\n"));
            } else if upper == b"RSET" || upper == b"NOOP" {
                self.reply(String::from("250 ok\r\n"));
            } else {
                // STARTTLS, AUTH and anything else: not offered here.
                self.reply(String::from("502 not offered by the test sink\r\n"));
            }
        }
    }
}

impl Transport for MemTransport {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        if self.closed {
            return Err(MailError::Io(Io::Write));
        }
        self.on_bytes(bytes);
        Ok(())
    }

    fn read_some(&mut self, buf: &mut [u8], _timeout_secs: u64) -> Result<usize, MailError> {
        if self.pending.is_empty() {
            if self.closed {
                return Err(MailError::Io(Io::Closed));
            }
            return Err(MailError::Io(Io::Timeout));
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }

    /// The sink cannot encrypt: a session that requires TLS fails closed over it.
    fn start_tls(&mut self, _server: &Domain) -> Result<(), MailError> {
        Err(MailError::TlsUnavailable)
    }

    /// Always false: nothing is encrypted, so no session sends credentials over the sink.
    fn is_encrypted(&self) -> bool {
        false
    }

    fn as_test_sink(&self) -> Option<&MemTransport> {
        Some(self)
    }
}
