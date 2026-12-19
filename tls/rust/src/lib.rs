//! The foreign half of `cascabel_tls`: rustls flattened into a handful of functions that
//! Rattle's `extern "Rust"` can call (scalars, slices of bytes, `&str`, opaque boxed types).
//!
//! The shape is sans-IO. Nothing here touches a socket, a file, a clock or the environment:
//! the Rattle side owns the TCP socket and moves bytes in and out of a `Session` through
//! slices. Every function is total from the caller's view: a failure is recorded in the value
//! and read back as a code (`session_error`, `server_config_error`, `client_config_error`), and a
//! panic inside rustls is caught here and becomes `PANICKED`, so none reaches the Rattle frame
//! (where it would abort the process). After an error a session only drains what it still has
//! to send (the alert); every other call is a no-op that returns 0 or false.
//!
//! No `unsafe` in this crate.

#![forbid(unsafe_code)]

use std::io::{ErrorKind, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use rustls::crypto::ring as provider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{CertificateError, Connection, RootCertStore};

/// Error codes. 0 is "no error". They are stable: the Rattle side matches on them.
pub const OK: u32 = 0;
/// The certificate chain PEM held no certificate, or one did not parse.
pub const BAD_CERTIFICATE_PEM: u32 = 1;
/// The private key PEM held no key, or it did not parse.
pub const BAD_KEY_PEM: u32 = 2;
/// rustls refused the configuration (e.g. a key that does not match the certificate).
pub const BAD_CONFIG: u32 = 3;
/// The root store PEM held no usable trust anchor.
pub const BAD_ROOTS: u32 = 4;
/// The server name is neither a DNS name nor an IP address.
pub const BAD_SERVER_NAME: u32 = 5;
/// The session was made from a configuration that had failed.
pub const CONFIG_FAILED: u32 = 6;
/// The peer sent bytes that are not TLS, or broke the protocol.
pub const PROTOCOL: u32 = 10;
/// No protocol version, cipher suite or group in common (for example a TLS 1.1-only peer).
pub const INCOMPATIBLE: u32 = 11;
/// The peer sent a fatal alert.
pub const ALERT_RECEIVED: u32 = 12;
/// The peer's certificate chains to no trusted root.
pub const UNKNOWN_ISSUER: u32 = 20;
/// The peer's certificate is not valid for the name that was asked for.
pub const NAME_MISMATCH: u32 = 21;
/// The peer's certificate is expired or not yet valid.
pub const EXPIRED: u32 = 22;
/// Any other certificate failure.
pub const BAD_PEER_CERTIFICATE: u32 = 23;
/// Any other rustls error.
pub const OTHER: u32 = 30;
/// rustls panicked; the session is unusable.
pub const PANICKED: u32 = 31;

// ---------------------------------------------------------------------------------------------
// Configurations

/// A server configuration: one certificate chain and its private key. TLS 1.3 and 1.2 only,
/// rustls's default cipher suites with the ring provider, no client authentication.
pub struct ServerConfig {
    inner: Option<Arc<rustls::ServerConfig>>,
    error: u32,
    text: String,
}

/// A client configuration: the trusted roots. Certificate verification is always on: there
/// is no function here that turns it off.
pub struct ClientConfig {
    inner: Option<Arc<rustls::ClientConfig>>,
    error: u32,
    text: String,
}

static VERSIONS: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13, &rustls::version::TLS12];

fn build_server(cert_chain_pem: &[u8], key_pem: &[u8]) -> Result<rustls::ServerConfig, (u32, String)> {
    let mut chain = Vec::new();
    for cert in CertificateDer::pem_slice_iter(cert_chain_pem) {
        match cert {
            Ok(cert) => chain.push(cert),
            Err(error) => return Err((BAD_CERTIFICATE_PEM, format!("certificate PEM: {error}"))),
        }
    }
    if chain.is_empty() {
        return Err((BAD_CERTIFICATE_PEM, "certificate PEM: no certificate".to_string()));
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|error| (BAD_KEY_PEM, format!("key PEM: {error}")))?;
    rustls::ServerConfig::builder_with_provider(Arc::new(provider::default_provider()))
        .with_protocol_versions(VERSIONS)
        .map_err(|error| (BAD_CONFIG, error.to_string()))?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|error| (BAD_CONFIG, error.to_string()))
}

/// Parses the chain (leaf first) and the key. Never fails: check `server_config_error`.
pub fn server_config_new(cert_chain_pem: &[u8], key_pem: &[u8]) -> ServerConfig {
    match catch_unwind(AssertUnwindSafe(|| build_server(cert_chain_pem, key_pem))) {
        Ok(Ok(config)) => ServerConfig { inner: Some(Arc::new(config)), error: OK, text: String::new() },
        Ok(Err((error, text))) => ServerConfig { inner: None, error, text },
        Err(_) => ServerConfig { inner: None, error: PANICKED, text: "panic".to_string() },
    }
}

pub fn server_config_error(config: &ServerConfig) -> u32 {
    config.error
}

pub fn server_config_error_text(config: &ServerConfig) -> &str {
    &config.text
}

fn build_client(roots_pem: &[u8]) -> Result<rustls::ClientConfig, (u32, String)> {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(roots_pem) {
        match cert {
            Ok(cert) => {
                if let Err(error) = roots.add(cert) {
                    return Err((BAD_ROOTS, format!("root: {error}")));
                }
            }
            Err(error) => return Err((BAD_ROOTS, format!("roots PEM: {error}"))),
        }
    }
    if roots.is_empty() {
        return Err((BAD_ROOTS, "roots PEM: no certificate".to_string()));
    }
    Ok(rustls::ClientConfig::builder_with_provider(Arc::new(provider::default_provider()))
        .with_protocol_versions(VERSIONS)
        .map_err(|error| (BAD_CONFIG, error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Parses the trusted roots. Never fails: check `client_config_error`.
pub fn client_config_new(roots_pem: &[u8]) -> ClientConfig {
    match catch_unwind(AssertUnwindSafe(|| build_client(roots_pem))) {
        Ok(Ok(config)) => ClientConfig { inner: Some(Arc::new(config)), error: OK, text: String::new() },
        Ok(Err((error, text))) => ClientConfig { inner: None, error, text },
        Err(_) => ClientConfig { inner: None, error: PANICKED, text: "panic".to_string() },
    }
}

pub fn client_config_error(config: &ClientConfig) -> u32 {
    config.error
}

pub fn client_config_error_text(config: &ClientConfig) -> &str {
    &config.text
}

// ---------------------------------------------------------------------------------------------
// Sessions

/// One TLS connection's state machine, either side. It holds no socket.
pub struct Session {
    connection: Option<Connection>,
    error: u32,
    text: String,
    /// The peer's close_notify has been read and every plaintext byte before it taken.
    closed: bool,
    /// Local side has queued close_notify via `session_close`.
    closing: bool,
}

impl Session {
    fn failed(error: u32, text: String) -> Session {
        Session { connection: None, error, text, closed: false, closing: false }
    }

    fn fail(&mut self, error: u32, text: String) {
        if self.error == OK {
            self.error = error;
            self.text = text;
        }
    }

    /// Runs `step` on a healthy connection; a panic poisons the session.
    fn with<T>(&mut self, otherwise: T, step: impl FnOnce(&mut Connection, &mut Session) -> T) -> T {
        if self.error != OK {
            return otherwise;
        }
        let Some(mut connection) = self.connection.take() else {
            return otherwise;
        };
        let result = catch_unwind(AssertUnwindSafe(|| step(&mut connection, self)));
        match result {
            Ok(value) => {
                self.connection = Some(connection);
                value
            }
            Err(_) => {
                self.fail(PANICKED, "panic in rustls".to_string());
                otherwise
            }
        }
    }
}

fn code_of(error: &rustls::Error) -> u32 {
    use rustls::Error as E;
    match error {
        E::InvalidCertificate(CertificateError::UnknownIssuer) => UNKNOWN_ISSUER,
        E::InvalidCertificate(CertificateError::NotValidForName)
        | E::InvalidCertificate(CertificateError::NotValidForNameContext { .. }) => NAME_MISMATCH,
        E::InvalidCertificate(CertificateError::Expired)
        | E::InvalidCertificate(CertificateError::ExpiredContext { .. })
        | E::InvalidCertificate(CertificateError::NotValidYet)
        | E::InvalidCertificate(CertificateError::NotValidYetContext { .. }) => EXPIRED,
        E::InvalidCertificate(_) => BAD_PEER_CERTIFICATE,
        E::PeerIncompatible(_) => INCOMPATIBLE,
        E::AlertReceived(_) => ALERT_RECEIVED,
        E::InvalidMessage(_)
        | E::PeerMisbehaved(_)
        | E::InappropriateMessage { .. }
        | E::InappropriateHandshakeMessage { .. }
        | E::DecryptError => PROTOCOL,
        _ => OTHER,
    }
}

/// A server-side session for one accepted connection.
pub fn session_new_server(config: &ServerConfig) -> Session {
    let Some(inner) = &config.inner else {
        return Session::failed(CONFIG_FAILED, "server configuration failed".to_string());
    };
    match catch_unwind(AssertUnwindSafe(|| rustls::ServerConnection::new(inner.clone()))) {
        Ok(Ok(connection)) => Session { connection: Some(connection.into()), error: OK, text: String::new(), closed: false, closing: false },
        Ok(Err(error)) => Session::failed(code_of(&error), error.to_string()),
        Err(_) => Session::failed(PANICKED, "panic".to_string()),
    }
}

/// A client-side session that will verify the server's certificate against `config`'s roots
/// and `server_name` (sent as SNI when it is a DNS name).
pub fn session_new_client(config: &ClientConfig, server_name: &str) -> Session {
    let Some(inner) = &config.inner else {
        return Session::failed(CONFIG_FAILED, "client configuration failed".to_string());
    };
    let name = match ServerName::try_from(server_name.to_string()) {
        Ok(name) => name,
        Err(error) => return Session::failed(BAD_SERVER_NAME, error.to_string()),
    };
    match catch_unwind(AssertUnwindSafe(|| rustls::ClientConnection::new(inner.clone(), name))) {
        Ok(Ok(connection)) => Session { connection: Some(connection.into()), error: OK, text: String::new(), closed: false, closing: false },
        Ok(Err(error)) => Session::failed(code_of(&error), error.to_string()),
        Err(_) => Session::failed(PANICKED, "panic".to_string()),
    }
}

/// Gives the session ciphertext that came from the socket and processes it. Returns how many
/// bytes of `input` it took, at most `input.len()`; the caller keeps the rest and offers it
/// again after it has taken plaintext out. An empty `input` is not end of input.
pub fn session_feed(session: &mut Session, input: &[u8]) -> usize {
    session.with(0, |connection, session| {
        let mut rest = input;
        while !rest.is_empty() {
            match connection.read_tls(&mut rest) {
                Ok(0) => break,
                Ok(_) => {}
                // The received-plaintext buffer is full: take plaintext first.
                Err(error) if error.kind() == ErrorKind::Other => break,
                Err(error) => {
                    session.fail(PROTOCOL, error.to_string());
                    break;
                }
            }
            if let Err(error) = connection.process_new_packets() {
                session.fail(code_of(&error), error.to_string());
                break;
            }
        }
        input.len() - rest.len()
    })
}

/// Copies ciphertext that must go to the socket into `out`. Returns how many bytes, at most
/// `out.len()`. After an error this still drains the alert that tells the peer why.
pub fn session_take_tls(session: &mut Session, out: &mut [u8]) -> usize {
    let Some(connection) = session.connection.as_mut() else {
        return 0;
    };
    let mut written = 0;
    let result = catch_unwind(AssertUnwindSafe(|| {
        while written < out.len() && connection.wants_write() {
            let mut window = &mut out[written..];
            match connection.write_tls(&mut window) {
                Ok(0) | Err(_) => break,
                Ok(n) => written += n,
            }
        }
    }));
    if result.is_err() {
        session.connection = None;
        session.fail(PANICKED, "panic in rustls".to_string());
        return 0;
    }
    written.min(out.len())
}

/// Whether the session has ciphertext for the socket (an alert after an error included).
pub fn session_wants_write(session: &Session) -> bool {
    match &session.connection {
        Some(connection) => connection.wants_write(),
        None => false,
    }
}

/// Whether the handshake is still running. False after an error.
pub fn session_is_handshaking(session: &Session) -> bool {
    match (&session.connection, session.error) {
        (Some(connection), OK) => connection.is_handshaking(),
        _ => false,
    }
}

/// Queues plaintext to be encrypted. Returns how many bytes it took, at most `data.len()`
/// (rustls buffers at most 64 KiB; take ciphertext out and offer the rest again). Takes
/// nothing during the handshake or after `session_close`.
pub fn session_write_plain(session: &mut Session, data: &[u8]) -> usize {
    if session.closing {
        return 0;
    }
    session.with(0, |connection, _| {
        if connection.is_handshaking() {
            return 0;
        }
        match connection.writer().write(data) {
            Ok(n) => n.min(data.len()),
            Err(_) => 0,
        }
    })
}

/// Copies decrypted plaintext into `out`. Returns how many bytes, at most `out.len()`. 0 means
/// none is ready (or the peer has closed: see `session_peer_closed`).
pub fn session_read_plain(session: &mut Session, out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    session.with(0, |connection, session| match connection.reader().read(out) {
        Ok(0) => {
            session.closed = true;
            0
        }
        Ok(n) => n.min(out.len()),
        Err(error) if error.kind() == ErrorKind::WouldBlock => 0,
        Err(error) => {
            session.fail(PROTOCOL, error.to_string());
            0
        }
    })
}

/// Whether the peer sent close_notify and every plaintext byte before it has been read.
pub fn session_peer_closed(session: &Session) -> bool {
    session.closed
}

/// Queues a close_notify alert; take it out with `session_take_tls`.
pub fn session_close(session: &mut Session) {
    session.closing = true;
    session.with((), |connection, _| connection.send_close_notify())
}

/// 0 while healthy, else one of the codes above. Once set it never changes.
pub fn session_error(session: &Session) -> u32 {
    session.error
}

/// rustls's description of the error, empty while healthy.
pub fn session_error_text(session: &Session) -> &str {
    &session.text
}

/// The negotiated version as on the wire (0x0304 for TLS 1.3, 0x0303 for 1.2), or 0.
pub fn session_protocol_version(session: &Session) -> u16 {
    match &session.connection {
        Some(connection) => match connection.protocol_version() {
            Some(version) => u16::from(version),
            None => 0,
        },
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_inputs_become_codes() {
        assert_eq!(server_config_error(&server_config_new(b"", b"")), BAD_CERTIFICATE_PEM);
        assert_eq!(client_config_error(&client_config_new(b"")), BAD_ROOTS);
        assert_eq!(client_config_error(&client_config_new(b"nothing")), BAD_ROOTS);
        let config = client_config_new(b"");
        let session = session_new_client(&config, "example.com");
        assert_eq!(session_error(&session), CONFIG_FAILED);
    }

    #[test]
    fn a_failed_session_is_inert() {
        let mut session = session_new_server(&server_config_new(b"", b""));
        assert_eq!(session_feed(&mut session, b"GET / HTTP/1.1\r\n\r\n"), 0);
        assert_eq!(session_error(&session), CONFIG_FAILED);
        let mut out = [0u8; 16];
        assert_eq!(session_take_tls(&mut session, &mut out), 0);
        assert_eq!(session_write_plain(&mut session, b"hi"), 0);
    }

    #[test]
    fn closed_session_rejects_plaintext_writes() {
        let mut session = session_new_server(&server_config_new(b"", b""));
        session_close(&mut session);
        assert_eq!(session_write_plain(&mut session, b"hi"), 0);
    }
}
