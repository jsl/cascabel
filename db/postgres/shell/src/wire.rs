//! One connection to the server: TLS negotiation (when configured), the bounded message reader,
//! start-up and authentication, and the pipeline runner (Parse/Bind/Describe/Execute per step,
//! one Sync).
//!
//! TLS: with `PgConfig::with_tls`, the first bytes sent are SSLRequest and exactly ONE byte of
//! answer is read (so nothing a man in the middle appends after it can be taken as a
//! plaintext reply: it reaches the TLS handshake and fails it). `S` runs the handshake through
//! the configured `PgTls` with the configured server name, and the stream must then report
//! itself encrypted. `N` is refused unless `dangerously_plaintext` was set as well; any other
//! answer is refused.
//!
//! After any transport or protocol error the connection is marked broken and every later call
//! is `Io`: a half-read reply can never be mistaken for the answer to the next request.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use db_query::DbError;
use db_schema::Value;
use db_postgres_wire::frame::{self, Auth, Column, ErrorFields, Split, SslAnswer};
use db_postgres_wire::scram::client_first;
use db_postgres_wire::value::{decode_value, encode_param};

use crate::config::PgConfig;
use crate::stream::{HandshakeError, PgStream, PlainStream};

/// One statement of a pipeline: its text (rendered from a `Statement`, or one of the fixed
/// texts), its parameters, and each parameter's type OID.
pub(crate) struct Step {
    pub sql: String,
    pub params: Vec<Value>,
    pub types: Vec<u32>,
}

impl Step {
    /// A fixed text without parameters.
    pub fn fixed(sql: &str) -> Step {
        Step { sql: sql.to_string(), params: Vec::new(), types: Vec::new() }
    }
    pub fn with(sql: &str, params: Vec<Value>, types: Vec<u32>) -> Step {
        Step { sql: sql.to_string(), params, types }
    }
}

/// What one step returned.
pub(crate) struct StepOut {
    pub rows: Vec<Vec<Value>>,
    pub changed: u64,
}

/// Where start-up authentication stands. Each server request is accepted only in the state
/// that expects it, so a server cannot skip a step or restart the exchange.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthState {
    /// Nothing sent yet beyond the StartupMessage.
    Start,
    /// SASLInitialResponse sent; waiting for SASLContinue.
    ScramFirstSent,
    /// SASLResponse (client-final) sent; waiting for SASLFinal with the server signature.
    ScramFinalSent,
    /// The server signature was verified: the server knows the password.
    ScramVerified,
    /// A cleartext password was sent (only when explicitly allowed): the server proved nothing.
    CleartextSent,
    /// AuthenticationOk accepted.
    Done,
}

/// Why a pipeline failed.
pub(crate) enum PipeError {
    /// The server refused step `step` with an ErrorResponse; the connection is fine.
    Server { step: usize, fields: ErrorFields },
    /// Transport, protocol or decoding failure (the connection may be broken).
    Db(DbError),
}

/// Strict wire reply observed for `COMMIT` (`Wire::simple_commit`).
///
/// Mixed (`CommandComplete` + `ErrorResponse`), duplicate, empty, or unexpected messages are
/// never mapped here: `simple_commit` marks the wire broken and returns `Err(DbError::Io(_))`.
pub(crate) enum CommitWireReply {
    Tag(String),
    ServerError(ErrorFields),
}

/// Remaining DataRow count and body bytes, excluding fixed per-row metadata.
pub(crate) struct RowBudget {
    pub rows: usize,
    pub bytes: usize,
    pub metadata: usize,
}

pub(crate) struct Wire {
    stream: Box<dyn PgStream>,
    /// The TLS handshake completed and the stream reports itself encrypted.
    encrypted: bool,
    buf: Vec<u8>,
    max_body: usize,
    /// Set by any transport or protocol error; then every call is refused.
    broken: bool,
    /// The last ReadyForQuery status: `I`, `T` or `E`.
    pub status: u8,
    /// `read_timeout`: the most one call (start-up, a pipeline, a simple query) may wait for
    /// its whole reply, not just for each socket read.
    read_timeout: Duration,
    /// When the current call's reply must be complete; set by `arm`.
    deadline: Instant,
    /// When set, every connect/negotiate/startup/setup read and write shares this monotonic
    /// deadline and maps expiry to `DbError::Timeout`. Cleared by `finish_open` once the
    /// session is ready for ordinary post-checkout calls.
    open_deadline: Option<Instant>,
}

fn io(text: &str) -> DbError {
    DbError::Io(text.to_string())
}

fn is_timeout_err(e: &std::io::Error) -> bool {
    let k = e.kind();
    k == std::io::ErrorKind::WouldBlock || k == std::io::ErrorKind::TimedOut
}

fn remaining_until(deadline: Instant) -> Result<Duration, DbError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        Err(DbError::Timeout)
    } else {
        // Avoid sub-microsecond durations truncating to {0, 0} (infinite wait in POSIX SO_RCVTIMEO/SO_SNDTIMEO).
        Ok(rem.max(Duration::from_micros(1)))
    }
}

fn encode_query(sql: &str) -> Result<Vec<u8>, PipeError> {
    match frame::query(sql) {
        Ok(b) => Ok(b),
        Err(e) => Err(PipeError::Db(DbError::Misuse(format!("cannot encode Query: {}", e.code())))),
    }
}

/// Parse, Bind, Describe portal and Execute for each step, and one Sync.
fn encode_pipeline(steps: &[Step]) -> Result<Vec<u8>, PipeError> {
    let mut out: Vec<u8> = Vec::new();
    for s in steps.iter() {
        let parse = match frame::parse(&s.sql, &s.types) {
            Ok(b) => b,
            Err(e) => return Err(PipeError::Db(DbError::Misuse(format!("cannot encode Parse: {}", e.code())))),
        };
        let params: Vec<Option<Vec<u8>>> = s.params.iter().map(encode_param).collect();
        let bind = match frame::bind(&params) {
            Ok(b) => b,
            Err(e) => return Err(PipeError::Db(DbError::Misuse(format!("cannot encode Bind: {}", e.code())))),
        };
        out.extend_from_slice(&parse);
        out.extend_from_slice(&bind);
        out.extend_from_slice(&frame::describe_portal());
        out.extend_from_slice(&frame::execute());
    }
    out.extend_from_slice(&frame::sync());
    Ok(out)
}

impl Wire {
    /// Connects, authenticates and waits for the first ReadyForQuery.
    pub fn open(config: &PgConfig, addrs: &[SocketAddr]) -> Result<Wire, DbError> {
        Self::open_with_deadline(config, addrs, None)
    }

    /// Connects, authenticates and waits for the first ReadyForQuery under an optional
    /// monotonic `outer_deadline`. When `outer_deadline` is set, every blocking connect,
    /// TLS, startup, and subsequent setup step until `finish_open()` is bounded by the
    /// remaining time and returns `DbError::Timeout` on expiry.
    pub fn open_with_deadline(
        config: &PgConfig,
        addrs: &[SocketAddr],
        outer_deadline: Option<Instant>,
    ) -> Result<Wire, DbError> {
        let base_connect = Duration::from_millis(u64::from(config.connect_timeout_ms));
        let mut last = String::from("no address");
        let mut stream: Option<TcpStream> = None;
        for a in addrs.iter() {
            let timeout = match outer_deadline {
                Some(dl) => base_connect.min(remaining_until(dl)?),
                None => base_connect,
            };
            match TcpStream::connect_timeout(a, timeout) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => {
                    if let Some(dl) = outer_deadline {
                        if is_timeout_err(&e) || Instant::now() >= dl {
                            return Err(DbError::Timeout);
                        }
                    }
                    last = format!("cannot connect to the database server: {}", e);
                }
            }
        }
        let tcp = match stream {
            Some(s) => s,
            None => return Err(DbError::Io(last)),
        };
        let _ = tcp.set_nodelay(true);
        let read = Duration::from_millis(u64::from(config.read_timeout_ms));
        let io_timeout = match outer_deadline {
            Some(dl) => read.min(remaining_until(dl)?),
            None => read,
        };
        if tcp.set_read_timeout(Some(io_timeout)).is_err() || tcp.set_write_timeout(Some(io_timeout)).is_err() {
            return Err(io("cannot set socket timeouts"));
        }
        let (stream, encrypted) = Wire::negotiate(config, tcp, read, outer_deadline)?;
        let initial_deadline = match outer_deadline {
            Some(dl) => dl.min(Instant::now() + read),
            None => Instant::now() + read,
        };
        let mut wire = Wire {
            stream,
            encrypted,
            buf: Vec::new(),
            max_body: config.max_message_bytes,
            broken: false,
            status: b'I',
            read_timeout: read,
            deadline: initial_deadline,
            open_deadline: outer_deadline,
        };
        wire.start(config)?;
        Ok(wire)
    }

    /// SSLRequest and the handshake when TLS is configured; otherwise the TCP stream as is.
    fn negotiate(
        config: &PgConfig,
        mut tcp: TcpStream,
        read: Duration,
        outer_deadline: Option<Instant>,
    ) -> Result<(Box<dyn PgStream>, bool), DbError> {
        let tls = match &config.tls {
            Some(t) => t.clone(),
            None => return Ok((Box::new(PlainStream::new(tcp)), false)),
        };
        if let Some(dl) = outer_deadline {
            let rem = remaining_until(dl)?;
            if tcp.set_write_timeout(Some(read.min(rem))).is_err() {
                return Err(io("cannot set socket timeouts"));
            }
        }
        if let Err(e) = tcp.write_all(&frame::ssl_request()) {
            if let Some(dl) = outer_deadline {
                if is_timeout_err(&e) || Instant::now() >= dl {
                    return Err(DbError::Timeout);
                }
            }
            return Err(DbError::Io(format!("write to the database server: {}", e)));
        }
        if let Some(dl) = outer_deadline {
            let rem = remaining_until(dl)?;
            if tcp.set_read_timeout(Some(read.min(rem))).is_err() {
                return Err(io("cannot set socket timeouts"));
            }
        }
        // Exactly one byte: anything after it belongs to the TLS handshake.
        let mut answer = [0u8; 1];
        match tcp.read(&mut answer) {
            Ok(1) => {}
            Ok(_) => return Err(io("the database server closed the connection at SSLRequest")),
            Err(e) => {
                if let Some(dl) = outer_deadline {
                    if is_timeout_err(&e) || Instant::now() >= dl {
                        return Err(DbError::Timeout);
                    }
                }
                return Err(DbError::Io(format!("no answer to SSLRequest: {}", e)));
            }
        }
        match frame::ssl_answer(answer[0]) {
            SslAnswer::Accept => {}
            SslAnswer::Refuse => {
                if config.dangerously_plaintext {
                    return Ok((Box::new(PlainStream::new(tcp)), false));
                }
                return Err(io("the database server refused TLS (answered N to SSLRequest); refused, no downgrade to plaintext (see dangerously_plaintext)"));
            }
            SslAnswer::Bad => return Err(io("the database server gave no valid answer to SSLRequest; refused")),
        }
        let hs_timeout = match outer_deadline {
            Some(dl) => read.min(remaining_until(dl)?),
            None => read,
        };
        let stream = match tls.handshake(tcp, config.tls_server_name(), hs_timeout) {
            Ok(s) => s,
            Err(HandshakeError::Timeout) if outer_deadline.is_some() => {
                return Err(DbError::Timeout);
            }
            Err(HandshakeError::Timeout) => {
                return Err(io("TLS handshake with the database server timed out"));
            }
            Err(HandshakeError::Other(e)) => {
                if outer_deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return Err(DbError::Timeout);
                }
                return Err(DbError::Io(format!("TLS handshake with the database server failed: {}", e)));
            }
        };
        if !stream.encrypted() {
            return Err(io("the TLS layer returned a stream that is not encrypted; refused"));
        }
        if outer_deadline.is_some_and(|dl| Instant::now() >= dl) {
            return Err(DbError::Timeout);
        }
        Ok((stream, true))
    }

    /// Ends the deadline-bounded open phase and restores the configured ordinary
    /// post-checkout read and write timeouts on the underlying stream.
    pub fn finish_open(&mut self) -> Result<(), DbError> {
        let had_deadline = self.open_deadline.take().is_some();
        self.deadline = Instant::now() + self.read_timeout;
        if had_deadline
            && (self.stream.set_read_timeout(self.read_timeout).is_err()
                || self.stream.set_write_timeout(self.read_timeout).is_err())
        {
            return Err(self.fail(io("cannot set socket timeouts")));
        }
        Ok(())
    }

    /// Whether the connection is encrypted (TLS handshake completed and verified).
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// Starts the clock for one call: its whole reply must arrive within `read_timeout`
    /// (and never past `open_deadline` while opening).
    fn arm(&mut self) {
        let op_dl = Instant::now() + self.read_timeout;
        self.deadline = match self.open_deadline {
            Some(dl) => dl.min(op_dl),
            None => op_dl,
        };
    }

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    pub fn read_timeout(&self) -> Duration {
        self.read_timeout
    }

    fn fail(&mut self, e: DbError) -> DbError {
        self.broken = true;
        e
    }

    pub fn send(&mut self, bytes: &[u8]) -> Result<(), DbError> {
        if self.broken {
            return Err(io("the database connection is broken"));
        }
        if let Some(dl) = self.open_deadline {
            let left = match remaining_until(dl) {
                Ok(d) => d,
                Err(e) => return Err(self.fail(e)),
            };
            if self.stream.set_write_timeout(left.min(self.read_timeout)).is_err() {
                return Err(self.fail(io("cannot set socket timeouts")));
            }
        }
        match self.stream.send_all(bytes) {
            Ok(()) => Ok(()),
            Err(e) => {
                if let Some(dl) = self.open_deadline {
                    if is_timeout_err(&e) || Instant::now() >= dl {
                        return Err(self.fail(DbError::Timeout));
                    }
                }
                Err(self.fail(DbError::Io(format!("write to the database server: {}", e))))
            }
        }
    }

    /// The next backend message: its type byte and body.
    pub fn recv(&mut self) -> Result<(u8, Vec<u8>), DbError> {
        self.recv_bounded(usize::MAX)
    }

    fn recv_bounded(&mut self, row_bytes: usize) -> Result<(u8, Vec<u8>), DbError> {
        if self.broken {
            return Err(io("the database connection is broken"));
        }
        loop {
            // Check a declared DataRow length before growing the receive buffer for it.
            let max = if self.buf.first() == Some(&b'D') { self.max_body.min(row_bytes) } else { self.max_body };
            match frame::split(&self.buf, max) {
                Split::Frame { tag, start, end } => {
                    let body = self.buf[start..end].to_vec();
                    self.buf.drain(..end);
                    return Ok((tag, body));
                }
                Split::TooLarge if max < self.max_body => return Err(self.fail(io("replay row exceeds reply budget"))),
                Split::TooLarge => return Err(self.fail(io("a server message is larger than max_message_bytes"))),
                Split::Bad => return Err(self.fail(io("malformed server message length"))),
                Split::Need => {}
            }
            // The socket timeout is what is left of the call's deadline, so a server that
            // trickles bytes or sends endless notices cannot hold the call past it.
            let now = Instant::now();
            if now >= self.deadline {
                return Err(if self.open_deadline.is_some() {
                    self.fail(DbError::Timeout)
                } else {
                    self.fail(io("timed out waiting for the database server"))
                });
            }
            let left = (self.deadline - now).max(Duration::from_micros(1));
            if self.stream.set_read_timeout(left).is_err() {
                return Err(self.fail(io("cannot set socket timeouts")));
            }
            let mut chunk = [0u8; 16384];
            match self.stream.recv(&mut chunk) {
                Ok(0) => return Err(self.fail(io("the database server closed the connection"))),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) => {
                    if is_timeout_err(&e) {
                        if self.open_deadline.is_some() {
                            return Err(self.fail(DbError::Timeout));
                        }
                        return Err(self.fail(io("timed out waiting for the database server")));
                    }
                    return Err(self.fail(DbError::Io(format!("read from the database server: {}", e))));
                }
            }
        }
    }

    fn send_frame(&mut self, built: Result<Vec<u8>, frame::WireError>) -> Result<(), DbError> {
        match built {
            Ok(bytes) => self.send(&bytes),
            Err(e) => Err(DbError::Misuse(format!("cannot encode a message: {}", e.code()))),
        }
    }

    /// StartupMessage, authentication, then ParameterStatus/BackendKeyData up to ReadyForQuery.
    fn start(&mut self, config: &PgConfig) -> Result<(), DbError> {
        let params = vec![
            ("user".to_string(), config.user.clone()),
            ("database".to_string(), config.database.clone()),
            ("client_encoding".to_string(), "UTF8".to_string()),
            ("application_name".to_string(), "cascabel-db".to_string()),
        ];
        self.arm();
        self.send_frame(frame::startup(&params))?;
        // With a password configured the server must PROVE it knows the password (the SCRAM
        // server signature) before AuthenticationOk is accepted: without TLS that signature is
        // the only evidence that this is the real server. A server that answers "trust" (or an
        // impostor on the port) is refused. The one opt-out is `allow_cleartext_password`,
        // which by its nature proves nothing. Without a password, AuthenticationOk at once
        // (trust) is accepted: the caller chose not to authenticate.
        let mut state = AuthState::Start;
        let mut scram_client = None;
        let mut scram_verifier = None;
        // The server must report client_encoding UTF8 (PostgreSQL always reports it at
        // start-up): text is decoded as UTF-8.
        let mut utf8 = false;
        loop {
            let (tag, body) = self.recv()?;
            match tag {
                b'R' => {
                    let auth = match frame::decode_auth(&body) {
                        Some(a) => a,
                        None => return Err(self.fail(io("malformed authentication request"))),
                    };
                    match auth {
                        Auth::Ok => {
                            let proven = match state {
                                AuthState::ScramVerified | AuthState::CleartextSent => true,
                                AuthState::Start => config.password.is_none(),
                                _ => false,
                            };
                            if !proven {
                                return Err(self.fail(io(if state == AuthState::Start {
                                    "server accepted the connection without SCRAM authentication although a password is configured (a server set to trust, or not the real server); refused"
                                } else {
                                    "server skipped the SCRAM server signature; refused"
                                })));
                            }
                            state = AuthState::Done;
                        }
                        Auth::Cleartext => {
                            if state != AuthState::Start {
                                return Err(self.fail(io("unexpected cleartext password request")));
                            }
                            if !config.allow_cleartext_password {
                                return Err(self.fail(io("server asked for a cleartext password; refused (see allow_cleartext_password)")));
                            }
                            let built = match &config.password {
                                Some(p) => frame::password(p.bytes()),
                                None => return Err(self.fail(io("server asked for a password and none is configured"))),
                            };
                            self.send_frame(built)?;
                            state = AuthState::CleartextSent;
                        }
                        Auth::Md5 => return Err(self.fail(io("server asked for MD5 password authentication; refused (use scram-sha-256)"))),
                        Auth::Sasl(mechanisms) => {
                            if state != AuthState::Start {
                                return Err(self.fail(io("unexpected SASL request")));
                            }
                            let offered = mechanisms.iter().any(|m| m.as_slice() == b"SCRAM-SHA-256");
                            if !offered {
                                return Err(self.fail(io("server offers no SASL mechanism this client supports (SCRAM-SHA-256 without channel binding)")));
                            }
                            if config.password.is_none() {
                                return Err(self.fail(io("server asked for a password and none is configured")));
                            }
                            let mut raw = [0u8; 18];
                            if cascabel_crypto::random::fill(&mut raw).is_err() {
                                return Err(self.fail(io("no OS randomness for the SCRAM nonce")));
                            }
                            let nonce = cascabel_crypto::base64_encode(&raw);
                            let (client, message) = match client_first(b"", &nonce) {
                                Ok(x) => x,
                                Err(e) => return Err(self.fail(DbError::Io(format!("SCRAM: {}", e.code())))),
                            };
                            scram_client = Some(client);
                            state = AuthState::ScramFirstSent;
                            self.send_frame(frame::sasl_initial(b"SCRAM-SHA-256", &message))?;
                        }
                        Auth::SaslContinue(data) => {
                            if state != AuthState::ScramFirstSent {
                                return Err(self.fail(io("unexpected SASL continue")));
                            }
                            let client = match scram_client.take() {
                                Some(c) => c,
                                None => return Err(self.fail(io("unexpected SASL continue"))),
                            };
                            let password = match &config.password {
                                Some(p) => p.bytes(),
                                None => return Err(self.fail(io("no password configured"))),
                            };
                            let (verifier, message) = match client.client_final(&data, password) {
                                Ok(x) => x,
                                Err(e) => return Err(self.fail(DbError::Io(format!("SCRAM: {}", e.code())))),
                            };
                            scram_verifier = Some(verifier);
                            state = AuthState::ScramFinalSent;
                            self.send_frame(frame::sasl_response(&message))?;
                        }
                        Auth::SaslFinal(data) => {
                            if state != AuthState::ScramFinalSent {
                                return Err(self.fail(io("unexpected SASL final")));
                            }
                            let verifier = match scram_verifier.take() {
                                Some(v) => v,
                                None => return Err(self.fail(io("unexpected SASL final"))),
                            };
                            if let Err(e) = verifier.verify(&data) {
                                return Err(self.fail(DbError::Io(format!("SCRAM: {}", e.code()))));
                            }
                            state = AuthState::ScramVerified;
                        }
                        Auth::Other(code) => {
                            return Err(self.fail(DbError::Io(format!("unsupported authentication request {}", code))));
                        }
                    }
                }
                b'E' => {
                    let text = match frame::decode_error(&body) {
                        Some(f) => format!("postgres {}: {}", f.code, f.message),
                        None => "malformed error response during start-up".to_string(),
                    };
                    return Err(self.fail(DbError::Io(text)));
                }
                b'S' => {
                    if let Some((name, value)) = frame::decode_parameter_status(&body) {
                        if name.as_slice() == b"client_encoding" {
                            if value.as_slice() != b"UTF8" {
                                return Err(self.fail(io("server did not accept client_encoding UTF8")));
                            }
                            utf8 = true;
                        }
                    }
                }
                b'K' | b'N' | b'v' => {}
                b'Z' => {
                    if state != AuthState::Done {
                        return Err(self.fail(io("ready before authentication")));
                    }
                    if !utf8 {
                        return Err(self.fail(io("server did not report client_encoding UTF8")));
                    }
                    self.status = match frame::decode_ready(&body) {
                        Some(s) => s,
                        None => return Err(self.fail(io("malformed ReadyForQuery"))),
                    };
                    return Ok(());
                }
                _ => return Err(self.fail(io("unexpected message during start-up"))),
            }
        }
    }

    /// Sends every step (Parse, Bind, Describe portal, Execute) and one Sync, then reads to
    /// ReadyForQuery. Outside BEGIN the steps form one implicit transaction that commits at the
    /// Sync, or rolls back if a step failed; after a failed step the server skips the rest.
    pub fn pipeline(&mut self, steps: &[Step]) -> Result<Vec<StepOut>, PipeError> {
        self.pipeline_typed(steps, &[])
    }

    /// Runs a pipeline strictly bounded by `deadline`, restoring the prior `open_deadline`
    /// afterward. On success with a healthy wire, restores ordinary read/write socket timeouts.
    /// On deadline expiry or timeout, marks the wire broken and returns `DbError::Timeout`.
    pub fn pipeline_with_deadline(
        &mut self,
        steps: &[Step],
        deadline: Instant,
    ) -> Result<Vec<StepOut>, PipeError> {
        self.bounded(deadline, |wire| wire.pipeline(steps))
    }

    /// Runs `commands` (each a simple Query of its own) and then `steps` (one pipeline), all sent in one
    /// write, strictly bounded by `deadline`. The flag is true only if every command was answered with
    /// exactly its own text as the one command tag, and left the session idle. After an error some
    /// replies may be unread: the caller must close the connection.
    pub fn commands_then_pipeline(
        &mut self,
        commands: &[&str],
        steps: &[Step],
        deadline: Instant,
    ) -> Result<(bool, Vec<StepOut>), PipeError> {
        let mut out: Vec<u8> = Vec::new();
        for sql in commands.iter() {
            out.extend_from_slice(&encode_query(sql)?);
        }
        out.extend_from_slice(&encode_pipeline(steps)?);
        self.bounded(deadline, |wire| {
            wire.arm();
            if let Err(e) = wire.send(&out) {
                return Err(PipeError::Db(e));
            }
            let mut confirmed = true;
            for sql in commands.iter() {
                let tags = wire.read_tags()?;
                confirmed = confirmed && tags.len() == 1 && tags[0] == *sql && wire.status == b'I';
            }
            let outs = wire.read_results(steps.len(), &[], None)?;
            Ok((confirmed, outs))
        })
    }

    /// Runs `call` with `deadline` over all its reads and writes, as `pipeline_with_deadline` says.
    fn bounded<T>(
        &mut self,
        deadline: Instant,
        call: impl FnOnce(&mut Wire) -> Result<T, PipeError>,
    ) -> Result<T, PipeError> {
        let prev = self.open_deadline;
        self.open_deadline = Some(deadline);
        let res = call(self);
        self.open_deadline = prev;
        if res.is_ok() && !self.broken {
            self.deadline = Instant::now() + self.read_timeout;
            if self.stream.set_read_timeout(self.read_timeout).is_err()
                || self.stream.set_write_timeout(self.read_timeout).is_err()
            {
                return Err(PipeError::Db(self.fail(io("cannot set socket timeouts"))));
            }
        }
        res
    }

    pub(crate) fn pipeline_typed(&mut self, steps: &[Step], types: &[(u32, bool)]) -> Result<Vec<StepOut>, PipeError> {
        self.pipeline_bounded(steps, types, None)
    }

    pub(crate) fn pipeline_bounded(
        &mut self, steps: &[Step], types: &[(u32, bool)], budget: Option<&mut RowBudget>,
    ) -> Result<Vec<StepOut>, PipeError> {
        let out = encode_pipeline(steps)?;
        self.arm();
        if let Err(e) = self.send(&out) {
            return Err(PipeError::Db(e));
        }
        self.read_results(steps.len(), types, budget)
    }

    fn read_results(
        &mut self, expected: usize, types: &[(u32, bool)], mut budget: Option<&mut RowBudget>,
    ) -> Result<Vec<StepOut>, PipeError> {
        let mut outs: Vec<StepOut> = Vec::new();
        let mut columns: Vec<Column> = Vec::new();
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let mut failed: Option<(usize, ErrorFields)> = None;
        let mut described = false;
        let mut decode_failure: Option<DbError> = None;
        loop {
            let row_bytes = match &budget {
                Some(b) if b.rows == 0 => 0,
                Some(b) => b.bytes + b.metadata,
                None => usize::MAX,
            };
            let (tag, body) = match self.recv_bounded(row_bytes) {
                Ok(m) => m,
                Err(e) => return Err(PipeError::Db(e)),
            };
            match tag {
                b'1' | b'2' | b'3' | b'N' | b'S' | b'A' => {}
                b'T' => match frame::decode_row_description(&body) {
                    Some(cols) => {
                        if cols.iter().any(|c| c.format != 1) {
                            decode_failure = Some(io("server sent a result column in text format"));
                        }
                        if !types.is_empty() {
                            if described || cols.len() != types.len()
                                || cols.iter().zip(types.iter()).any(|(col, (oid, _))| col.type_oid != *oid)
                            {
                                decode_failure = Some(DbError::Corrupt("unexpected projection types".to_string()));
                            }
                            described = true;
                        }
                        columns = cols;
                    }
                    None => return Err(PipeError::Db(self.fail(io("malformed RowDescription")))),
                },
                b'n' => columns = Vec::new(),
                b'D' => {
                    if let Some(b) = &mut budget {
                        if b.rows == 0 || !outs.is_empty() || columns.len() != types.len()
                            || frame::read_u16(&body, 0) != Some(types.len() as u16)
                            || body.len() < b.metadata
                        {
                            return Err(PipeError::Db(self.fail(io("unexpected replay row"))));
                        }
                        b.rows -= 1;
                        b.bytes -= body.len() - b.metadata;
                    }
                    let cells = match frame::decode_data_row(&body) {
                        Some(c) => c,
                        None => return Err(PipeError::Db(self.fail(io("malformed DataRow")))),
                    };
                    if cells.len() != columns.len() {
                        return Err(PipeError::Db(self.fail(io("DataRow width differs from RowDescription"))));
                    }
                    let mut row: Vec<Value> = Vec::new();
                    for (index, (cell, col)) in cells.iter().zip(columns.iter()).enumerate() {
                        let value = if types.is_empty() {
                            decode_value(col.type_oid, cell)
                        } else if cell.is_none() && matches!(types.get(index), Some((_, true))) {
                            Ok(Value::Null)
                        } else {
                            db_postgres_wire::page::decode(col.type_oid, cell)
                        };
                        match value {
                            Ok(v) => row.push(v),
                            Err(why) => {
                                decode_failure = Some(DbError::Corrupt(why.to_string()));
                                row.push(Value::Null);
                            }
                        }
                    }
                    rows.push(row);
                }
                b'C' | b'I' => {
                    let changed = if tag == b'C' {
                        match frame::tag_changed(&body) {
                            Some(n) => n,
                            None => return Err(PipeError::Db(self.fail(io("malformed CommandComplete")))),
                        }
                    } else {
                        0
                    };
                    if budget.is_some() && (!outs.is_empty() || !body.starts_with(b"SELECT ") || changed != rows.len() as u64) {
                        return Err(PipeError::Db(self.fail(io("unexpected replay completion"))));
                    }
                    outs.push(StepOut { rows: std::mem::take(&mut rows), changed });
                    columns = Vec::new();
                }
                b'E' => {
                    let fields = match frame::decode_error(&body) {
                        Some(f) => f,
                        None => return Err(PipeError::Db(self.fail(io("malformed ErrorResponse")))),
                    };
                    if failed.is_none() {
                        failed = Some((outs.len(), fields));
                    }
                }
                b'Z' => {
                    self.status = match frame::decode_ready(&body) {
                        Some(s) => s,
                        None => return Err(PipeError::Db(self.fail(io("malformed ReadyForQuery")))),
                    };
                    if let Some((step, fields)) = failed {
                        return Err(PipeError::Server { step, fields });
                    }
                    if let Some(e) = decode_failure {
                        return Err(PipeError::Db(e));
                    }
                    if !types.is_empty() && !described {
                        return Err(PipeError::Db(DbError::Corrupt("missing projection types".to_string())));
                    }
                    if outs.len() != expected {
                        return Err(PipeError::Db(self.fail(io("server answered a different number of statements"))));
                    }
                    return Ok(outs);
                }
                _ => return Err(PipeError::Db(self.fail(io("unexpected message from the database server")))),
            }
        }
    }

    /// One fixed transaction-control text through the simple Query protocol; the command tags.
    pub fn simple(&mut self, sql: &str) -> Result<Vec<String>, PipeError> {
        let msg = encode_query(sql)?;
        self.arm();
        if let Err(e) = self.send(&msg) {
            return Err(PipeError::Db(e));
        }
        self.read_tags()
    }

    /// The reply to one simple Query, to ReadyForQuery: its command tags.
    fn read_tags(&mut self) -> Result<Vec<String>, PipeError> {
        let mut tags: Vec<String> = Vec::new();
        let mut failed: Option<(usize, ErrorFields)> = None;
        loop {
            let (tag, body) = match self.recv() {
                Ok(m) => m,
                Err(e) => return Err(PipeError::Db(e)),
            };
            match tag {
                b'C' => {
                    let text = match frame::read_cstr(&body, 0) {
                        Some((t, end)) if end == body.len() => match String::from_utf8(t) {
                            Ok(s) => s,
                            Err(_) => return Err(PipeError::Db(self.fail(io("malformed CommandComplete")))),
                        },
                        _ => return Err(PipeError::Db(self.fail(io("malformed CommandComplete")))),
                    };
                    tags.push(text);
                }
                b'T' | b'D' | b'I' | b'N' | b'S' | b'A' => {}
                b'E' => {
                    let f = match frame::decode_error(&body) {
                        Some(f) => f,
                        None => return Err(PipeError::Db(self.fail(io("malformed ErrorResponse")))),
                    };
                    if failed.is_none() {
                        failed = Some((tags.len(), f));
                    }
                }
                b'Z' => {
                    self.status = match frame::decode_ready(&body) {
                        Some(s) => s,
                        None => return Err(PipeError::Db(self.fail(io("malformed ReadyForQuery")))),
                    };
                    if let Some((step, fields)) = failed {
                        return Err(PipeError::Server { step, fields });
                    }
                    return Ok(tags);
                }
                _ => return Err(PipeError::Db(self.fail(io("unexpected message from the database server")))),
            }
        }
    }

    /// Sends `COMMIT` through the simple Query protocol and enforces a strict reply grammar.
    ///
    /// Allows only benign async messages (`N`, `S`, `A`) alongside `C`, `E`, and `Z`.
    /// Rejects `T`, `D`, `I`, any unexpected tag, duplicate `C`/`E`, mixed `C`+`E` (in either
    /// order), or empty replies by marking the connection broken (`Unknown` outcome).
    pub fn simple_commit(&mut self) -> Result<CommitWireReply, DbError> {
        let msg = match frame::query("COMMIT") {
            Ok(b) => b,
            Err(e) => return Err(self.fail(DbError::Misuse(format!("cannot encode COMMIT: {}", e.code())))),
        };
        self.arm();
        if let Err(e) = self.send(&msg) {
            return Err(e);
        }
        let mut tags: Vec<String> = Vec::new();
        let mut errors: Vec<ErrorFields> = Vec::new();
        loop {
            let (tag, body) = match self.recv() {
                Ok(m) => m,
                Err(e) => return Err(e),
            };
            match tag {
                b'C' => {
                    let text = match frame::read_cstr(&body, 0) {
                        Some((t, end)) if end == body.len() => match String::from_utf8(t) {
                            Ok(s) => s,
                            Err(_) => return Err(self.fail(io("malformed CommandComplete"))),
                        },
                        _ => return Err(self.fail(io("malformed CommandComplete"))),
                    };
                    tags.push(text);
                }
                b'E' => {
                    let f = match frame::decode_error(&body) {
                        Some(f) => f,
                        None => return Err(self.fail(io("malformed ErrorResponse"))),
                    };
                    errors.push(f);
                }
                b'N' | b'S' | b'A' => {}
                b'Z' => {
                    self.status = match frame::decode_ready(&body) {
                        Some(s) => s,
                        None => return Err(self.fail(io("malformed ReadyForQuery"))),
                    };
                    if tags.len() == 1 && errors.is_empty() {
                        return Ok(CommitWireReply::Tag(tags.remove(0)));
                    }
                    if tags.is_empty() && errors.len() == 1 {
                        return Ok(CommitWireReply::ServerError(errors.remove(0)));
                    }
                    return Err(self.fail(io("ambiguous or mixed COMMIT reply")));
                }
                _ => return Err(self.fail(io("unexpected message during COMMIT"))),
            }
        }
    }

    /// Terminate (best effort).
    pub fn close(&mut self) {
        if !self.broken {
            let _ = self.stream.send_all(&frame::terminate());
        }
        self.broken = true;
    }
}
