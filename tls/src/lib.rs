//! cascabel_tls: TLS for Cascabel, by binding rustls (docs/tls.md).
//!
//! Three layers, from most to least trusted-by-proof:
//!
//! - `cascabel_tls_pure` (plain Rattle, proved): every decision about bytes and steps.
//! - this crate (Rust dialect, tested): owns the TCP socket and moves bytes between it and a
//!   session. It never interprets TLS itself.
//! - `ffi` (crate `cascabel_tls_ffi`, `tls/ffi`): the foreign functions, all in `tls/rust` over
//!   rustls. Their contracts are axioms (tls/AXIOMS.md).
//!
//! The types carry the states. `accept` and `connect` drive the handshake to completion and only
//! then return a `TlsStream`, so there is no value through which plaintext could be written or
//! read before the handshake has finished. A client always verifies the server's certificate
//! against the roots it was given and the name it asked for; nothing in this crate or in
//! `tls/rust` turns verification off. Reads and writes are bounded by timeouts, and the
//! ciphertext held for the session is bounded by `MAX_INBOX`.

use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cascabel::router::Router;
use cascabel::server::{serve_with, Transport};
use cascabel_tls_pure as pure;

pub mod check;

/// The foreign functions (`tls/ffi`, crate `cascabel_tls_ffi`).
pub use cascabel_tls_ffi as ffi;

pub use pure::Kind;

/// The most ciphertext read from the socket in one call: one full TLS record and its header.
const CHUNK: usize = 16 * 1024 + 5 + 256;
/// The most plaintext offered to the session in one call (one record's worth).
const MAX_PLAIN_PIECE: usize = 16 * 1024;
/// The most ciphertext held here that the session has not taken yet.
const MAX_INBOX: usize = 64 * 1024;

// ---------------------------------------------------------------------------------------------
// Errors and limits

/// A TLS failure: a code (`cascabel_tls_pure`'s constants) and rustls's text for it.
pub struct TlsError {
    pub code: u32,
    pub text: String,
}

impl TlsError {
    fn new(code: u32, text: &str) -> TlsError {
        TlsError { code, text: text.to_string() }
    }

    fn io(error: &io::Error) -> TlsError {
        let code = match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => pure::HANDSHAKE_TIMEOUT,
            _ => pure::IO,
        };
        TlsError { code, text: error.to_string() }
    }

    pub fn kind(&self) -> Kind {
        pure::classify(self.code)
    }

    fn into_io(self) -> io::Error {
        io::Error::new(ErrorKind::Other, self.to_string())
    }
}

impl fmt::Display for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "tls error {}: {}", self.code, self.text)
    }
}

impl fmt::Debug for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "TlsError({}, {:?})", self.code, self.text)
    }
}

/// How long a handshake may take in all, and how long one read or write of an established
/// stream may wait. A client that opens a connection and sends nothing is dropped after
/// `handshake`; one that stops part way through a request, after `io`.
#[derive(Clone, Copy)]
pub struct Limits {
    pub handshake: Duration,
    pub io: Duration,
}

impl Limits {
    pub fn standard() -> Limits {
        Limits { handshake: Duration::from_secs(10), io: Duration::from_secs(30) }
    }
}

// ---------------------------------------------------------------------------------------------
// Configurations

/// A server's certificate chain and private key, checked by rustls.
pub struct ServerConfig {
    inner: ffi::ServerConfig,
}

impl ServerConfig {
    /// From PEM text: the chain with the leaf first, and the key (PKCS#8, PKCS#1 or SEC1).
    pub fn from_pem(cert_chain_pem: &[u8], key_pem: &[u8]) -> Result<ServerConfig, TlsError> {
        let inner = ffi::server_config_new(cert_chain_pem, key_pem);
        let code = ffi::server_config_error(&inner);
        if code != pure::OK {
            return Err(TlsError::new(code, ffi::server_config_error_text(&inner)));
        }
        Ok(ServerConfig { inner })
    }

    pub fn from_pem_files(cert_chain_path: &str, key_path: &str) -> Result<ServerConfig, TlsError> {
        let chain = read_file(cert_chain_path)?;
        let key = read_file(key_path)?;
        ServerConfig::from_pem(&chain, &key)
    }
}

/// The roots a client trusts. There is no constructor without roots, and no switch that skips
/// verification.
pub struct ClientConfig {
    inner: ffi::ClientConfig,
}

/// Alias for `ClientConfig` for ergonomic client-side TLS usage.
pub type TlsClientConfig = ClientConfig;

impl ClientConfig {
    pub fn from_roots_pem(roots_pem: &[u8]) -> Result<ClientConfig, TlsError> {
        let inner = ffi::client_config_new(roots_pem);
        let code = ffi::client_config_error(&inner);
        if code != pure::OK {
            return Err(TlsError::new(code, ffi::client_config_error_text(&inner)));
        }
        Ok(ClientConfig { inner })
    }

    /// Alias for `from_roots_pem`: parses PEM root certificates and fails closed on empty/malformed PEM.
    pub fn from_pem(roots_pem: &[u8]) -> Result<ClientConfig, TlsError> {
        ClientConfig::from_roots_pem(roots_pem)
    }

    pub fn from_roots_file(path: &str) -> Result<ClientConfig, TlsError> {
        let roots = read_file(path)?;
        ClientConfig::from_roots_pem(&roots)
    }

    /// Runs the client TLS handshake over an already-connected `TcpStream` using `Limits::standard()`.
    pub fn connect_stream(&self, tcp: TcpStream, server_name: &str) -> Result<TlsStream, TlsError> {
        connect(tcp, self, server_name, &Limits::standard())
    }

    /// Runs the client TLS handshake over an already-connected `TcpStream` with explicit `Limits`.
    pub fn connect_stream_with_limits(
        &self,
        tcp: TcpStream,
        server_name: &str,
        limits: &Limits,
    ) -> Result<TlsStream, TlsError> {
        connect(tcp, self, server_name, limits)
    }

    /// Alias for `connect_stream`: verifies the server certificate against `self`'s roots and `server_name`.
    pub fn handshake(&self, tcp: TcpStream, server_name: &str) -> Result<TlsStream, TlsError> {
        self.connect_stream(tcp, server_name)
    }
}

/// Reusable server-side TLS acceptor for upgrading accepted `TcpStream` connections (HTTPS or STARTTLS).
#[derive(Clone)]
pub struct TlsAcceptor {
    config: Arc<ServerConfig>,
    limits: Limits,
}

impl TlsAcceptor {
    pub fn new(config: ServerConfig) -> TlsAcceptor {
        TlsAcceptor { config: Arc::new(config), limits: Limits::standard() }
    }

    pub fn from_pem(cert_chain_pem: &[u8], key_pem: &[u8]) -> Result<TlsAcceptor, TlsError> {
        Ok(TlsAcceptor::new(ServerConfig::from_pem(cert_chain_pem, key_pem)?))
    }

    pub fn from_pem_files(cert_chain_path: &str, key_path: &str) -> Result<TlsAcceptor, TlsError> {
        Ok(TlsAcceptor::new(ServerConfig::from_pem_files(cert_chain_path, key_path)?))
    }

    pub fn with_limits(mut self, limits: Limits) -> TlsAcceptor {
        self.limits = limits;
        self
    }

    /// Performs the server-side TLS handshake on an already-accepted `TcpStream`.
    pub fn accept(&self, tcp: TcpStream) -> Result<TlsStream, TlsError> {
        accept(tcp, &self.config, &self.limits)
    }
}

fn read_file(path: &str) -> Result<Vec<u8>, TlsError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(error) => Err(TlsError::new(pure::IO, &format!("{}: {}", path, error))),
    }
}

// ---------------------------------------------------------------------------------------------
// The wire: a socket and a session, before and after the handshake

struct Wire {
    tcp: TcpStream,
    session: ffi::Session,
    /// Ciphertext read from the socket that the session has not taken yet.
    inbox: Vec<u8>,
    /// The socket has reported end of input.
    eof: bool,
}

impl Wire {
    fn error(&self) -> Option<TlsError> {
        let code = ffi::session_error(&self.session);
        if code == pure::OK {
            None
        } else {
            Some(TlsError::new(code, ffi::session_error_text(&self.session)))
        }
    }

    /// Writes every byte the session has for the socket (records, tickets, an alert).
    fn send_pending(&mut self) -> Result<(), TlsError> {
        let mut out = vec![0u8; CHUNK];
        while ffi::session_wants_write(&self.session) {
            let n = pure::clamp(ffi::session_take_tls(&mut self.session, &mut out), out.len());
            if n == 0 {
                break;
            }
            if let Err(error) = self.tcp.write_all(&out[..n]) {
                return Err(TlsError::io(&error));
            }
        }
        Ok(())
    }

    /// Offers the held ciphertext to the session. Whether it took any.
    fn feed_inbox(&mut self) -> bool {
        if self.inbox.is_empty() {
            return false;
        }
        let n = pure::clamp(ffi::session_feed(&mut self.session, &self.inbox), self.inbox.len());
        self.inbox.drain(..n);
        n > 0
    }

    /// Reads once from the socket into the inbox (at most up to `MAX_INBOX`). Ok(0) is end of
    /// input; a timeout comes back as the socket's error.
    fn read_socket(&mut self) -> io::Result<usize> {
        let want = pure::next_piece(pure::room(self.inbox.len(), MAX_INBOX), CHUNK);
        if want == 0 {
            return Err(io::Error::new(ErrorKind::Other, "tls: ciphertext buffer full"));
        }
        let mut chunk = vec![0u8; want];
        let got = self.tcp.read(&mut chunk)?;
        if got == 0 {
            self.eof = true;
            return Ok(0);
        }
        let got = pure::clamp(got, chunk.len());
        self.inbox.extend_from_slice(&chunk[..got]);
        Ok(got)
    }

    /// Drives the handshake to its end, by `cascabel_tls_pure::handshake_step`.
    fn handshake(mut self, limits: &Limits) -> Result<TlsStream, TlsError> {
        let started = Instant::now();
        let deadline_ms = limits.handshake.as_millis() as u64;
        let _ = self.tcp.set_write_timeout(Some(limits.handshake));
        let mut phase = pure::ClientPhase::Handshaking;
        loop {
            let step = pure::handshake_step(
                ffi::session_error(&self.session),
                ffi::session_wants_write(&self.session),
                ffi::session_is_handshaking(&self.session),
            );
            phase = pure::phase_after_handshake(phase, step);
            match step {
                pure::Step::Send => {
                    if let Err(io_err) = self.send_pending() {
                        return Err(match self.error() {
                            Some(err) => err,
                            None => io_err,
                        });
                    }
                }
                pure::Step::Fail => {
                    return Err(match self.error() {
                        Some(error) => error,
                        None => TlsError::new(pure::OTHER, "handshake failed"),
                    })
                }
                pure::Step::Done => {
                    let _ = self.tcp.set_read_timeout(Some(limits.io));
                    let _ = self.tcp.set_write_timeout(Some(limits.io));
                    return Ok(TlsStream { wire: self, closed: false, phase });
                }
                pure::Step::Receive => {
                    if self.feed_inbox() {
                        continue;
                    }
                    if self.eof {
                        return Err(TlsError::new(pure::TRUNCATED, "connection closed during the handshake"));
                    }
                    let left = pure::time_left(deadline_ms, started.elapsed().as_millis() as u64);
                    if left == 0 {
                        return Err(TlsError::new(pure::HANDSHAKE_TIMEOUT, "handshake took too long"));
                    }
                    if let Err(error) = self.tcp.set_read_timeout(Some(Duration::from_millis(left))) {
                        return Err(TlsError::io(&error));
                    }
                    if let Err(error) = self.read_socket() {
                        return Err(TlsError::io(&error));
                    }
                    if !self.eof && !self.feed_inbox() && !self.inbox.is_empty() {
                        return Err(TlsError::new(pure::STALLED, "the session took no bytes"));
                    }
                }
            }
        }
    }
}

/// Runs a server-side handshake on an accepted socket.
pub fn accept(tcp: TcpStream, config: &ServerConfig, limits: &Limits) -> Result<TlsStream, TlsError> {
    let session = ffi::session_new_server(&config.inner);
    let wire = Wire { tcp, session, inbox: Vec::new(), eof: false };
    wire.handshake(limits)
}

/// Runs a client-side handshake on a connected socket. `server_name` is sent as SNI (when it
/// is a DNS name) and the certificate must be valid for it and chain to `config`'s roots.
pub fn connect(tcp: TcpStream, config: &ClientConfig, server_name: &str, limits: &Limits) -> Result<TlsStream, TlsError> {
    let session = ffi::session_new_client(&config.inner, server_name);
    let wire = Wire { tcp, session, inbox: Vec::new(), eof: false };
    wire.handshake(limits)
}

/// Alias for `connect`: performs the full TLS handshake over an already-connected `TcpStream`.
pub fn connect_stream(tcp: TcpStream, config: &ClientConfig, server_name: &str, limits: &Limits) -> Result<TlsStream, TlsError> {
    connect(tcp, config, server_name, limits)
}

// ---------------------------------------------------------------------------------------------
// The established stream

/// A TLS connection whose handshake has completed. Plaintext goes through `Read` and `Write`.
/// Dropping it sends close_notify (best effort); `close` does the same and reports failure.
pub struct TlsStream {
    wire: Wire,
    closed: bool,
    phase: pure::ClientPhase,
}

/// Alias for `TlsStream` for client-side TLS usage.
pub type TlsClientStream = TlsStream;

impl TlsStream {
    /// Whether the stream is currently established and encrypted.
    pub fn is_encrypted(&self) -> bool {
        pure::phase_encrypted(self.phase)
    }

    /// The current pure-Rattle phase of the stream.
    pub fn handshake_phase(&self) -> pure::ClientPhase {
        self.phase
    }

    /// Sets the underlying TCP read timeout.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.wire.tcp.set_read_timeout(timeout)
    }

    /// Sets the underlying TCP write timeout.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.wire.tcp.set_write_timeout(timeout)
    }

    /// Sets TCP_NODELAY on the underlying socket.
    pub fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
        self.wire.tcp.set_nodelay(nodelay)
    }

    /// The negotiated version as on the wire: 0x0304 for TLS 1.3, 0x0303 for TLS 1.2.
    pub fn protocol_version(&self) -> u16 {
        ffi::session_protocol_version(&self.wire.session)
    }

    /// Sends close_notify and shuts the socket for writing.
    pub fn close(mut self) -> Result<(), TlsError> {
        self.end()
    }

    fn end(&mut self) -> Result<(), TlsError> {
        self.closed = true;
        self.phase = pure::phase_on_close(self.phase);
        ffi::session_close(&mut self.wire.session);
        self.wire.send_pending()?;
        let _ = self.wire.tcp.shutdown(Shutdown::Write);
        Ok(())
    }
}

impl Drop for TlsStream {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            self.phase = pure::phase_on_close(self.phase);
            ffi::session_close(&mut self.wire.session);
            let _ = self.wire.send_pending();
        }
    }
}

impl Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = pure::clamp(ffi::session_read_plain(&mut self.wire.session, buf), buf.len());
            if n > 0 {
                return Ok(n);
            }
            if ffi::session_peer_closed(&self.wire.session) {
                return Ok(0);
            }
            if let Some(error) = self.wire.error() {
                self.phase = pure::phase_on_error();
                let _ = self.wire.send_pending();
                return Err(error.into_io());
            }
            if let Err(error) = self.wire.send_pending() {
                return Err(error.into_io());
            }
            if self.wire.feed_inbox() {
                continue;
            }
            if !self.wire.inbox.is_empty() {
                self.phase = pure::phase_on_error();
                return Err(TlsError::new(pure::STALLED, "the session took no bytes").into_io());
            }
            if self.wire.eof {
                self.phase = pure::phase_on_error();
                return Err(io::Error::new(ErrorKind::UnexpectedEof, "tls: connection closed without close_notify"));
            }
            // A timeout or WouldBlock goes back to the caller as it is; the bytes read so far
            // stay in the session, so the next call carries on.
            self.wire.read_socket()?;
            self.wire.feed_inbox();
        }
    }
}

impl Write for TlsStream {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if !pure::phase_can_write(self.phase) {
            return Err(io::Error::new(ErrorKind::BrokenPipe, "tls: stream is not encrypted"));
        }
        if data.is_empty() {
            return Ok(0);
        }
        let piece = pure::next_piece(data.len(), MAX_PLAIN_PIECE);
        let n = pure::clamp(ffi::session_write_plain(&mut self.wire.session, &data[..piece]), piece);
        if let Err(error) = self.wire.send_pending() {
            return Err(error.into_io());
        }
        if n == 0 {
            return Err(match self.wire.error() {
                Some(error) => {
                    self.phase = pure::phase_on_error();
                    error.into_io()
                }
                None => io::Error::new(ErrorKind::WriteZero, "tls: the session took no plaintext"),
            });
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Err(error) = self.wire.send_pending() {
            return Err(error.into_io());
        }
        self.wire.tcp.flush()
    }
}

impl Transport for TlsStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.wire.tcp.set_read_timeout(timeout)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.wire.tcp.set_write_timeout(timeout)
    }

    /// close_notify, then the end of the TCP stream. The server discards the client's later
    /// records without decrypting them.
    fn end_reply(&mut self) -> Option<&TcpStream> {
        match self.end() {
            Ok(()) => Some(&self.wire.tcp),
            Err(_) => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Serving

/// Serves `router` over HTTPS on a listener the caller bound. Each connection's handshake runs
/// on its own thread, within `limits.handshake`; a failed handshake is logged and dropped, and
/// the server goes on.
pub fn serve_https<S: Send + Sync + 'static>(
    listener: TcpListener,
    mut router: Router<S>,
    state: S,
    config: ServerConfig,
    limits: Limits,
) -> io::Result<()> {
    router.enable_tls_hsts();
    let config = Arc::new(config);
    serve_with(listener, router, state, move |tcp: TcpStream| -> Option<TlsStream> {
        match accept(tcp, &config, &limits) {
            Ok(stream) => Some(stream),
            Err(error) => {
                eprintln!("tls handshake failed: {}", error);
                None
            }
        }
    })
}

/// Binds HOST:PORT (default 127.0.0.1:3443) and serves over HTTPS forever.
pub fn start_https<S: Send + Sync + 'static>(router: Router<S>, state: S, config: ServerConfig) -> io::Result<()> {
    let host = match std::env::var("HOST") {
        Ok(host) => host,
        Err(_) => "127.0.0.1".to_string(),
    };
    let port = match std::env::var("PORT") {
        Ok(port) => port,
        Err(_) => "3443".to_string(),
    };
    let address = format!("{}:{}", host, port);
    let listener = TcpListener::bind(address.as_str())?;
    eprintln!("listening on https://{}", address);
    serve_https(listener, router, state, config, Limits::standard())
}
