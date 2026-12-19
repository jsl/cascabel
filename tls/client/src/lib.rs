//! cascabel_tls_client: outbound TLS adapters for `cascabel_fetch_shell` (`TlsConnector`) and
//! `cascabel_mailer` (`TlsMailTransport`).
//!
//! Both adapters delegate TLS state and handshake verification to `cascabel_tls` (rustls with
//! mandatory root-CA + hostname/SAN verification) and gate `secure()` / `is_encrypted()` on
//! `cascabel_tls_pure::ClientPhase` so plaintext is never sent before a verified handshake
//! completes or after close/failure.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use cascabel_fetch::{CheckedAddr, FetchError};
use cascabel_fetch_shell::{socket_addr, Conn, Connector, PlainTcp};
use cascabel_mail::{Domain, Io, MailError};
use cascabel_mailer::Transport;
use cascabel_tls::{Limits, TlsClientConfig, TlsClientStream, TlsError};
use cascabel_tls_pure as pure;

// ---------------------------------------------------------------------------------------------
// Outbound HTTPS / HTTP Connector for cascabel_fetch_shell
// ---------------------------------------------------------------------------------------------

/// `Connector` implementation backed by `cascabel_tls`.
///
/// - For `secure == false`, delegates to `PlainTcp` (`secure() == false`).
/// - For `secure == true`, connects to the SSRF-checked `CheckedAddr`, runs the TLS handshake
///   verifying the certificate chain against the configured root CAs and `server_name` (SNI +
///   SAN), and returns a `TlsConn` whose `secure()` is true ONLY after handshake completion.
#[derive(Clone)]
pub struct TlsConnector {
    config: Arc<TlsClientConfig>,
}

impl TlsConnector {
    /// Creates a connector from an owned `TlsClientConfig`.
    pub fn new(config: TlsClientConfig) -> TlsConnector {
        TlsConnector { config: Arc::new(config) }
    }

    /// Creates a connector sharing an existing `Arc<TlsClientConfig>`.
    pub fn from_arc(config: Arc<TlsClientConfig>) -> TlsConnector {
        TlsConnector { config }
    }

    /// Parses PEM-encoded root CAs and builds a verifying `TlsConnector`.
    pub fn from_roots_pem(roots_pem: &[u8]) -> Result<TlsConnector, TlsError> {
        Ok(TlsConnector::new(TlsClientConfig::from_pem(roots_pem)?))
    }

    /// Loads PEM-encoded root CAs from `path` and builds a verifying `TlsConnector`.
    pub fn from_roots_file(path: &str) -> Result<TlsConnector, TlsError> {
        Ok(TlsConnector::new(TlsClientConfig::from_roots_file(path)?))
    }
}

fn map_tls_to_fetch_error(err: &TlsError) -> FetchError {
    if err.code == pure::HANDSHAKE_TIMEOUT {
        return FetchError::Timeout;
    }
    match err.kind() {
        pure::Kind::Transport => FetchError::ConnectFailed,
        pure::Kind::Certificate | pure::Kind::Config | pure::Kind::Protocol | pure::Kind::Internal | pure::Kind::None => {
            FetchError::TlsUnavailable
        }
    }
}

impl Connector for TlsConnector {
    fn provides_tls(&self) -> bool {
        true
    }

    fn connect(
        &self,
        addr: &CheckedAddr,
        server_name: &[u8],
        secure: bool,
        timeout: Duration,
    ) -> Result<Box<dyn Conn>, FetchError> {
        if !secure {
            return PlainTcp.connect(addr, server_name, false, timeout);
        }
        let host = match std::str::from_utf8(server_name) {
            Ok(s) if !s.is_empty() => s,
            _ => return Err(FetchError::TlsUnavailable),
        };
        let tcp = match TcpStream::connect_timeout(&socket_addr(addr), timeout) {
            Ok(s) => s,
            Err(_) => return Err(FetchError::ConnectFailed),
        };
        let _ = tcp.set_nodelay(true);
        let bounded = if timeout.as_millis() == 0 {
            Duration::from_millis(1)
        } else {
            timeout
        };
        let limits = Limits { handshake: bounded, io: bounded };
        let stream = match self.config.connect_stream_with_limits(tcp, host, &limits) {
            Ok(s) => s,
            Err(err) => return Err(map_tls_to_fetch_error(&err)),
        };
        if !stream.is_encrypted() {
            return Err(FetchError::TlsUnavailable);
        }
        Ok(Box::new(TlsConn { stream }))
    }
}

/// An established TLS connection implementing `cascabel_fetch_shell::Conn`.
pub struct TlsConn {
    stream: TlsClientStream,
}

impl TlsConn {
    /// Negotiated TLS protocol version (`0x0304` = TLS 1.3, `0x0303` = TLS 1.2).
    pub fn protocol_version(&self) -> u16 {
        self.stream.protocol_version()
    }
}

impl Conn for TlsConn {
    fn send(&mut self, bytes: &[u8]) -> Result<(), FetchError> {
        if !self.stream.is_encrypted() {
            return Err(FetchError::TlsUnavailable);
        }
        match self.stream.write_all(bytes) {
            Ok(()) => Ok(()),
            Err(_) => Err(FetchError::Io),
        }
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, FetchError> {
        if !self.stream.is_encrypted() {
            return Err(FetchError::TlsUnavailable);
        }
        match self.stream.read(buf) {
            Ok(n) => Ok(n),
            Err(e) => {
                let kind = e.kind();
                if kind == ErrorKind::WouldBlock || kind == ErrorKind::TimedOut {
                    Err(FetchError::Timeout)
                } else {
                    Err(FetchError::Io)
                }
            }
        }
    }

    fn set_deadline(&mut self, remaining: Duration) {
        let r = if remaining.as_millis() == 0 {
            Duration::from_millis(1)
        } else {
            remaining
        };
        let _ = self.stream.set_read_timeout(Some(r));
        let _ = self.stream.set_write_timeout(Some(r));
    }

    fn secure(&self) -> bool {
        self.stream.is_encrypted()
    }
}

// ---------------------------------------------------------------------------------------------
// Outbound SMTP STARTTLS / SMTPS Transport for cascabel_mailer
// ---------------------------------------------------------------------------------------------

enum MailChannel {
    Plain(TcpStream),
    Tls(TlsClientStream),
    Failed,
}

/// `cascabel_mail_mailer::Transport` supporting STARTTLS upgrade and implicit SMTPS.
///
/// - When opened for STARTTLS (`connect_starttls` / `from_tcp`), begins in `ClientPhase::Plain`
///   (`is_encrypted() == false`). Calling `start_tls(server)` upgrades the live `TcpStream` in
///   place via `TlsClientConfig::connect_stream_with_limits` and flips `is_encrypted()` to `true`
///   ONLY if the handshake and certificate/hostname verification succeed. Any failure poisons the
///   channel (`MailChannel::Failed`, `ClientPhase::Failed`) and returns `Err(MailError::TlsFailed)`.
/// - When opened via `connect_smtps`, completes the TLS handshake before returning so
///   `is_encrypted()` is `true` from the first byte.
pub struct TlsMailTransport {
    config: Arc<TlsClientConfig>,
    limits: Limits,
    channel: MailChannel,
    phase: pure::ClientPhase,
}

fn connect_tcp_address(address: &str, timeout: Option<Duration>) -> Result<TcpStream, MailError> {
    let stream = match timeout {
        Some(limit) => {
            let mut addrs = match address.to_socket_addrs() {
                Ok(it) => it,
                Err(_) => return Err(MailError::Io(Io::Connect)),
            };
            let first = match addrs.next() {
                Some(addr) => addr,
                None => return Err(MailError::Io(Io::Connect)),
            };
            match TcpStream::connect_timeout(&first, limit) {
                Ok(s) => s,
                Err(_) => return Err(MailError::Io(Io::Connect)),
            }
        }
        None => match TcpStream::connect(address) {
            Ok(s) => s,
            Err(_) => return Err(MailError::Io(Io::Connect)),
        },
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(600)));
    Ok(stream)
}

impl TlsMailTransport {
    /// Connects plain TCP to `address` (`host:port`) ready for SMTP STARTTLS upgrade.
    pub fn connect_starttls(address: &str, config: Arc<TlsClientConfig>) -> Result<TlsMailTransport, MailError> {
        let tcp = connect_tcp_address(address, None)?;
        Ok(TlsMailTransport::from_tcp(tcp, config))
    }

    /// Connects plain TCP to `address` with an explicit connect timeout, ready for STARTTLS.
    pub fn connect_starttls_timeout(
        address: &str,
        config: Arc<TlsClientConfig>,
        timeout: Duration,
    ) -> Result<TlsMailTransport, MailError> {
        let tcp = connect_tcp_address(address, Some(timeout))?;
        Ok(TlsMailTransport::from_tcp(tcp, config))
    }

    /// Wraps an already-connected `TcpStream` in `ClientPhase::Plain` for STARTTLS.
    pub fn from_tcp(tcp: TcpStream, config: Arc<TlsClientConfig>) -> TlsMailTransport {
        TlsMailTransport {
            config,
            limits: Limits::standard(),
            channel: MailChannel::Plain(tcp),
            phase: pure::ClientPhase::Plain,
        }
    }

    /// Connects TCP to `address` (`host:port`) and immediately completes implicit TLS (SMTPS)
    /// verifying the server's certificate against `config` and `server_name`.
    pub fn connect_smtps(
        address: &str,
        server_name: &str,
        config: Arc<TlsClientConfig>,
    ) -> Result<TlsMailTransport, MailError> {
        let limits = Limits::standard();
        let tcp = connect_tcp_address(address, None)?;
        let tls = match config.connect_stream_with_limits(tcp, server_name, &limits) {
            Ok(stream) => stream,
            Err(_) => return Err(MailError::TlsFailed),
        };
        if !tls.is_encrypted() {
            return Err(MailError::TlsFailed);
        }
        Ok(TlsMailTransport {
            config,
            limits,
            channel: MailChannel::Tls(tls),
            phase: pure::ClientPhase::Encrypted,
        })
    }

    /// Overrides the TLS handshake and IO `Limits` used by `start_tls` / `connect_smtps`.
    pub fn with_limits(mut self, limits: Limits) -> TlsMailTransport {
        self.limits = limits;
        self
    }

    /// Returns the pure-Rattle transport phase.
    pub fn phase(&self) -> pure::ClientPhase {
        self.phase
    }
}

impl Transport for TlsMailTransport {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), MailError> {
        match &mut self.channel {
            MailChannel::Plain(tcp) => match tcp.write_all(bytes) {
                Ok(()) => Ok(()),
                Err(_) => Err(MailError::Io(Io::Write)),
            },
            MailChannel::Tls(stream) => {
                if !pure::phase_can_write(self.phase) {
                    return Err(MailError::TlsFailed);
                }
                match stream.write_all(bytes) {
                    Ok(()) => Ok(()),
                    Err(_) => Err(MailError::Io(Io::Write)),
                }
            }
            MailChannel::Failed => Err(MailError::TlsFailed),
        }
    }

    fn read_some(&mut self, buf: &mut [u8], timeout_secs: u64) -> Result<usize, MailError> {
        let timeout = Some(Duration::from_secs(timeout_secs.max(1)));
        let res = match &mut self.channel {
            MailChannel::Plain(tcp) => {
                let _ = tcp.set_read_timeout(timeout);
                tcp.read(buf)
            }
            MailChannel::Tls(stream) => {
                if !pure::phase_encrypted(self.phase) {
                    return Err(MailError::TlsFailed);
                }
                let _ = stream.set_read_timeout(timeout);
                stream.read(buf)
            }
            MailChannel::Failed => return Err(MailError::TlsFailed),
        };
        match res {
            Ok(0) => Err(MailError::Io(Io::Closed)),
            Ok(n) => Ok(n),
            Err(e) => {
                let kind = e.kind();
                if kind == ErrorKind::WouldBlock || kind == ErrorKind::TimedOut {
                    Err(MailError::Io(Io::Timeout))
                } else {
                    Err(MailError::Io(Io::Read))
                }
            }
        }
    }

    fn start_tls(&mut self, server: &Domain) -> Result<(), MailError> {
        let prev = std::mem::replace(&mut self.channel, MailChannel::Failed);
        let tcp = match prev {
            MailChannel::Plain(tcp) => tcp,
            MailChannel::Tls(_) | MailChannel::Failed => {
                self.phase = pure::phase_on_error();
                return Err(MailError::TlsFailed);
            }
        };
        let server_name = match std::str::from_utf8(server.as_bytes()) {
            Ok(name) if !name.is_empty() => name,
            _ => {
                self.phase = pure::phase_on_error();
                return Err(MailError::TlsFailed);
            }
        };
        match self.config.connect_stream_with_limits(tcp, server_name, &self.limits) {
            Ok(tls) if tls.is_encrypted() => {
                self.channel = MailChannel::Tls(tls);
                self.phase = pure::phase_after_handshake(self.phase, pure::Step::Done);
                Ok(())
            }
            Ok(_) | Err(_) => {
                self.channel = MailChannel::Failed;
                self.phase = pure::phase_on_error();
                Err(MailError::TlsFailed)
            }
        }
    }

    fn is_encrypted(&self) -> bool {
        pure::phase_encrypted(self.phase)
    }
}
