//! An in-memory SMTP transport for app and integration tests.
//!
//! `MemoryTransport` implements `Transport` with a minimal RFC 5321 state machine (`EHLO`,
//! `STARTTLS`, `AUTH PLAIN`, `MAIL FROM`, `RCPT TO`, `DATA`, `QUIT`). It works directly with
//! `Mailer::smtp` (TLS required, with or without credentials) so apps can test outbound mail
//! flows end-to-end in memory without spawning a TCP server or falling back to
//! `Mailer::local_relay_plaintext`.
//!
//! Accepted envelopes and unstuffed RFC 5322 message bytes are captured in a shared
//! `MemoryInbox`. Failure injection (`fail_starttls`, `reject_auth`, `reject_recipient`, ...)
//! lets tests verify fail-closed security and retry behavior.

use std::sync::{Arc, Mutex};

use cascabel_mail::wire::base64_decode;
use cascabel_mail::{dot_unstuff, Domain, Io, MailError};

use crate::deliver::Transport;

/// One message accepted by `MemoryTransport` after `DATA` and `.` (unstuffed RFC 5322 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct SentMail {
    /// Envelope sender address from `MAIL FROM:<...>`.
    pub from: String,
    /// Envelope recipient addresses from `RCPT TO:<...>`.
    pub recipients: Vec<String>,
    /// Unstuffed RFC 5322 message bytes, readable with `cascabel_mailer::read`.
    pub message: Vec<u8>,
    /// Whether the connection upgraded via `STARTTLS`.
    pub tls: bool,
    /// Authenticated username from `AUTH PLAIN`, if authenticated (never the password).
    pub auth_user: Option<String>,
}

#[derive(Default)]
struct InboxState {
    sent: Vec<SentMail>,
    commands: Vec<Vec<u8>>,
}

#[derive(Clone, Default)]
struct Faults {
    starttls_code: Option<u16>,
    auth_code: Option<u16>,
    mail_code: Option<u16>,
    rcpt_code: Option<u16>,
    data_code: Option<u16>,
    message_code: Option<u16>,
}

/// Shared, thread-safe capture of messages accepted by one or more `MemoryTransport` sessions.
#[derive(Clone)]
pub struct MemoryInbox {
    state: Arc<Mutex<InboxState>>,
    faults: Faults,
}

impl MemoryInbox {
    /// Creates an empty inbox with no failure injections.
    pub fn new() -> MemoryInbox {
        MemoryInbox {
            state: Arc::new(Mutex::new(InboxState::default())),
            faults: Faults::default(),
        }
    }

    /// Creates a `MemoryTransport` that records accepted mail and commands into this inbox.
    pub fn transport(&self) -> MemoryTransport {
        MemoryTransport::with_inbox(self.clone())
    }

    /// Refuses `STARTTLS` with `454` (and fails `start_tls`), before any credentials can be sent.
    pub fn fail_starttls(mut self) -> MemoryInbox {
        self.faults.starttls_code = Some(454);
        self
    }

    /// Rejects `AUTH PLAIN` with `535`.
    pub fn reject_auth(mut self) -> MemoryInbox {
        self.faults.auth_code = Some(535);
        self
    }

    /// Rejects `AUTH PLAIN` with the given SMTP reply code.
    pub fn reject_auth_code(mut self, code: u16) -> MemoryInbox {
        self.faults.auth_code = Some(code);
        self
    }

    /// Rejects `MAIL FROM` with the given SMTP reply code.
    pub fn reject_mail(mut self, code: u16) -> MemoryInbox {
        self.faults.mail_code = Some(code);
        self
    }

    /// Rejects `RCPT TO` with the given SMTP reply code (e.g. `550` or `450`).
    pub fn reject_recipient(mut self, code: u16) -> MemoryInbox {
        self.faults.rcpt_code = Some(code);
        self
    }

    /// Rejects `DATA` with the given SMTP reply code (e.g. `554`).
    pub fn reject_data(mut self, code: u16) -> MemoryInbox {
        self.faults.data_code = Some(code);
        self
    }

    /// Rejects the message body after `.` with the given SMTP reply code (e.g. `451` or `552`).
    pub fn reject_message(mut self, code: u16) -> MemoryInbox {
        self.faults.message_code = Some(code);
        self
    }

    /// Returns a snapshot of every accepted message in send order.
    pub fn messages(&self) -> Vec<SentMail> {
        self.state.lock().unwrap().sent.clone()
    }

    /// Number of accepted messages.
    pub fn len(&self) -> usize {
        self.state.lock().unwrap().sent.len()
    }

    /// Whether no messages have been accepted.
    pub fn is_empty(&self) -> bool {
        self.state.lock().unwrap().sent.is_empty()
    }

    /// Clears captured messages and recorded commands.
    pub fn clear(&self) {
        let mut g = self.state.lock().unwrap();
        g.sent.clear();
        g.commands.clear();
    }

    /// Returns every SMTP command line received (with `AUTH PLAIN` payloads redacted).
    pub fn commands(&self) -> Vec<Vec<u8>> {
        self.state.lock().unwrap().commands.clone()
    }

    /// Whether any received SMTP command line starts with `prefix` (case-insensitive on ASCII).
    pub fn saw_command(&self, prefix: &[u8]) -> bool {
        let want: Vec<u8> = prefix.iter().map(|b| b.to_ascii_uppercase()).collect();
        self.state.lock().unwrap().commands.iter().any(|cmd| {
            cmd.len() >= want.len()
                && cmd[..want.len()]
                    .iter()
                    .zip(want.iter())
                    .all(|(a, b)| a.to_ascii_uppercase() == *b)
        })
    }
}

/// An in-memory SMTP `Transport` supporting `EHLO`, `STARTTLS`, `AUTH PLAIN`, `MAIL FROM`,
/// `RCPT TO`, `DATA`, and `QUIT`.
pub struct MemoryTransport {
    inbox: MemoryInbox,
    faults: Faults,
    buf: Vec<u8>,
    pending: Vec<u8>,
    encrypted: bool,
    closed: bool,
    in_data: bool,
    auth_user: Option<String>,
    current_from: Option<String>,
    current_recipients: Vec<String>,
}

impl MemoryTransport {
    /// Creates a `MemoryTransport` backed by a fresh `MemoryInbox`.
    pub fn new() -> MemoryTransport {
        MemoryTransport::with_inbox(MemoryInbox::new())
    }

    /// Creates a `MemoryTransport` attached to an existing `MemoryInbox`.
    pub fn with_inbox(inbox: MemoryInbox) -> MemoryTransport {
        let faults = inbox.faults.clone();
        MemoryTransport {
            inbox,
            faults,
            buf: Vec::new(),
            pending: b"220 memory.test ESMTP\r\n".to_vec(),
            encrypted: false,
            closed: false,
            in_data: false,
            auth_user: None,
            current_from: None,
            current_recipients: Vec::new(),
        }
    }

    /// Returns a handle to the shared inbox where accepted messages and commands are recorded.
    pub fn inbox(&self) -> &MemoryInbox {
        &self.inbox
    }

    /// Refuses `STARTTLS` with `454` (and fails `start_tls`), before any credentials can be sent.
    pub fn fail_starttls(mut self) -> MemoryTransport {
        self.faults.starttls_code = Some(454);
        self
    }

    /// Rejects `AUTH PLAIN` with `535`.
    pub fn reject_auth(mut self) -> MemoryTransport {
        self.faults.auth_code = Some(535);
        self
    }

    /// Rejects `AUTH PLAIN` with the given SMTP reply code.
    pub fn reject_auth_code(mut self, code: u16) -> MemoryTransport {
        self.faults.auth_code = Some(code);
        self
    }

    /// Rejects `MAIL FROM` with the given SMTP reply code.
    pub fn reject_mail(mut self, code: u16) -> MemoryTransport {
        self.faults.mail_code = Some(code);
        self
    }

    /// Rejects `RCPT TO` with the given SMTP reply code (e.g. `550`).
    pub fn reject_recipient(mut self, code: u16) -> MemoryTransport {
        self.faults.rcpt_code = Some(code);
        self
    }

    /// Rejects `DATA` with the given SMTP reply code (e.g. `554`).
    pub fn reject_data(mut self, code: u16) -> MemoryTransport {
        self.faults.data_code = Some(code);
        self
    }

    /// Rejects the message body after `.` with the given SMTP reply code (e.g. `451`).
    pub fn reject_message(mut self, code: u16) -> MemoryTransport {
        self.faults.message_code = Some(code);
        self
    }

    fn ehlo_reply(&self) -> Vec<u8> {
        let mut r = b"250-memory.test greets you\r\n".to_vec();
        if !self.encrypted {
            r.extend_from_slice(b"250-STARTTLS\r\n");
        } else {
            r.extend_from_slice(b"250-AUTH PLAIN\r\n");
        }
        r.extend_from_slice(b"250 8BITMIME\r\n");
        r
    }

    fn process_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        loop {
            if self.in_data {
                let end = find_data_end(&self.buf);
                match end {
                    Some((body_end, total)) => {
                        let raw = self.buf[..body_end].to_vec();
                        self.buf.drain(..total);
                        self.in_data = false;
                        let stored = dot_unstuff(&raw);
                        match self.faults.message_code {
                            Some(code) if code != 250 => {
                                self.current_from = None;
                                self.current_recipients.clear();
                                self.pending.extend_from_slice(format!("{} message rejected\r\n", code).as_bytes());
                            }
                            _ => {
                                let sent = SentMail {
                                    from: self.current_from.take().unwrap_or_default(),
                                    recipients: std::mem::take(&mut self.current_recipients),
                                    message: stored,
                                    tls: self.encrypted,
                                    auth_user: self.auth_user.clone(),
                                };
                                self.inbox.state.lock().unwrap().sent.push(sent);
                                self.pending.extend_from_slice(b"250 2.0.0 Ok: queued\r\n");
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
            let line = self.buf[..pos].to_vec();
            self.buf.drain(..pos + 2);
            let upper: Vec<u8> = line.iter().map(|b| b.to_ascii_uppercase()).collect();
            let logged_line = if upper.starts_with(b"AUTH PLAIN ") {
                b"AUTH PLAIN [REDACTED]".to_vec()
            } else {
                line.clone()
            };
            self.inbox.state.lock().unwrap().commands.push(logged_line);

            if upper.starts_with(b"EHLO ") || upper == b"EHLO" {
                let reply = self.ehlo_reply();
                self.pending.extend_from_slice(&reply);
            } else if upper == b"STARTTLS" {
                if self.encrypted {
                    self.pending.extend_from_slice(b"503 5.5.1 Already in TLS\r\n");
                } else if let Some(code) = self.faults.starttls_code {
                    self.pending.extend_from_slice(format!("{} 4.7.0 TLS not available\r\n", code).as_bytes());
                } else {
                    self.pending.extend_from_slice(b"220 2.0.0 Ready to start TLS\r\n");
                }
            } else if upper.starts_with(b"AUTH PLAIN ") {
                if !self.encrypted {
                    self.pending.extend_from_slice(b"530 5.7.0 Must issue a STARTTLS command first\r\n");
                } else if let Some(code) = self.faults.auth_code {
                    self.pending.extend_from_slice(format!("{} 5.7.8 Authentication credentials invalid\r\n", code).as_bytes());
                } else if let Some(user) = decode_auth_plain_user(&line[11..]) {
                    self.auth_user = Some(user);
                    self.pending.extend_from_slice(b"235 2.7.0 Authentication successful\r\n");
                } else {
                    self.pending.extend_from_slice(b"535 5.7.8 Authentication credentials invalid\r\n");
                }
            } else if upper.starts_with(b"MAIL FROM:") {
                if let Some(code) = self.faults.mail_code {
                    self.pending.extend_from_slice(format!("{} 5.1.0 Sender rejected\r\n", code).as_bytes());
                } else {
                    self.current_from = Some(extract_angle_addr(&line[10..]));
                    self.current_recipients.clear();
                    self.pending.extend_from_slice(b"250 2.1.0 Ok\r\n");
                }
            } else if upper.starts_with(b"RCPT TO:") {
                if self.current_from.is_none() {
                    self.pending.extend_from_slice(b"503 5.5.1 Need MAIL command\r\n");
                } else if let Some(code) = self.faults.rcpt_code {
                    self.pending.extend_from_slice(format!("{} recipient rejected\r\n", code).as_bytes());
                } else {
                    self.current_recipients.push(extract_angle_addr(&line[8..]));
                    self.pending.extend_from_slice(b"250 2.1.5 Ok\r\n");
                }
            } else if upper == b"DATA" {
                if self.current_from.is_none() || self.current_recipients.is_empty() {
                    self.pending.extend_from_slice(b"503 5.5.1 Need MAIL and RCPT commands\r\n");
                } else if let Some(code) = self.faults.data_code {
                    self.pending.extend_from_slice(format!("{} data rejected\r\n", code).as_bytes());
                } else {
                    self.in_data = true;
                    self.pending.extend_from_slice(b"354 End data with <CR><LF>.<CR><LF>\r\n");
                }
            } else if upper == b"QUIT" {
                self.closed = true;
                self.pending.extend_from_slice(b"221 2.0.0 Bye\r\n");
            } else {
                self.pending.extend_from_slice(b"500 5.5.2 Syntax error, command unrecognized\r\n");
            }
        }
    }
}

impl Transport for MemoryTransport {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        if self.closed {
            return Err(MailError::Io(Io::Closed));
        }
        self.process_bytes(bytes);
        Ok(())
    }

    fn read_some(&mut self, buf: &mut [u8], _timeout_secs: u64) -> Result<usize, MailError> {
        if self.pending.is_empty() {
            return Err(MailError::Io(if self.closed { Io::Closed } else { Io::Timeout }));
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }

    fn start_tls(&mut self, _server: &Domain) -> Result<(), MailError> {
        if self.faults.starttls_code.is_some() {
            return Err(MailError::TlsUnavailable);
        }
        self.encrypted = true;
        self.pending.clear();
        self.buf.clear();
        Ok(())
    }

    fn is_encrypted(&self) -> bool {
        self.encrypted
    }
}

pub(crate) fn find_data_end(buf: &[u8]) -> Option<(usize, usize)> {
    if buf.starts_with(b".\r\n") {
        return Some((0, 3));
    }
    buf.windows(5).position(|w| w == b"\r\n.\r\n").map(|p| (p + 2, p + 5))
}

fn trim_spaces(s: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < s.len() && s[start] == b' ' {
        start += 1;
    }
    let mut end = s.len();
    while end > start && s[end - 1] == b' ' {
        end -= 1;
    }
    &s[start..end]
}

pub(crate) fn extract_angle_bytes(raw: &[u8]) -> Vec<u8> {
    let s = trim_spaces(raw);
    if let Some(open) = s.iter().position(|&b| b == b'<') {
        if let Some(rel_close) = s[open + 1..].iter().position(|&b| b == b'>') {
            return s[open + 1..open + 1 + rel_close].to_vec();
        }
    }
    s.to_vec()
}

fn extract_angle_addr(raw: &[u8]) -> String {
    String::from_utf8_lossy(&extract_angle_bytes(raw)).to_string()
}

fn decode_auth_plain_user(raw_b64: &[u8]) -> Option<String> {
    let decoded = base64_decode(trim_spaces(raw_b64))?;
    let mut parts = decoded.split(|&b| b == 0);
    let _authzid = parts.next()?;
    let authcid = parts.next()?;
    let _passwd = parts.next()?;
    if parts.next().is_some() || authcid.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(authcid).to_string())
}
