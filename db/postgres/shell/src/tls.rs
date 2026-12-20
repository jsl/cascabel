//! TLS to the PostgreSQL server, over `cascabel_tls`. Compiled only into the TLS build of this
//! crate (root `lib_tls.rs`, built by `db/postgres/scripts/build-tls.sh`): it links rustls by
//! way of `cascabel_tls_ffi`, and the plain build (`lib.rs`) has no foreign code.
//!
//! `PgTlsRoots` is the only TLS layer a `PgConfig` accepts (`PgConfig::with_tls`). It is made
//! only from root certificates (PEM): there is no constructor without roots and no switch that
//! skips verification, because `cascabel_tls` has none. Every handshake checks the server's
//! certificate chain against those roots and that the certificate is valid for the server name
//! the connection asked for (`PgConfig::with_tls_server_name`, else the host), and the stream
//! it returns reports `encrypted()` only after that handshake completed. The seam it plugs into
//! (`stream::PgTls`, `stream::PgStream`) is crate-private, so no other layer can be configured
//! (enforced by types; `broken/foreign_tls_layer.rs`).
//!
//! ```text
//! let tls = PgTlsRoots::from_roots_file("/etc/app/db-ca.pem")?;
//! let config = PgConfig::new("db.internal", 5432, "app", "app", "app").with_tls(tls);
//! ```
//!
//! Not provided: SCRAM-SHA-256-PLUS channel binding. `tls-server-end-point` needs a hash of
//! the server's certificate as received, and `cascabel_tls` exposes no accessor for the peer
//! certificate (`cascabel_tls_ffi` has no such function), so the client authenticates with
//! SCRAM-SHA-256 (`n,,`) inside the verified TLS channel.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use cascabel_tls::{ClientConfig, Limits, TlsError, TlsStream};

use crate::config::PgConfig;
use crate::stream::{HandshakeError, PgStream, PgTls};

/// Verifying TLS: roots required, chain and server name always checked.
#[derive(Clone)]
pub struct PgTlsRoots {
    config: Arc<ClientConfig>,
}

impl PgTlsRoots {
    /// From PEM root certificates; empty or malformed PEM is refused.
    pub fn from_roots_pem(roots_pem: &[u8]) -> Result<PgTlsRoots, TlsError> {
        Ok(PgTlsRoots { config: Arc::new(ClientConfig::from_roots_pem(roots_pem)?) })
    }

    /// From a PEM file of root certificates.
    pub fn from_roots_file(path: &str) -> Result<PgTlsRoots, TlsError> {
        Ok(PgTlsRoots { config: Arc::new(ClientConfig::from_roots_file(path)?) })
    }
}

impl PgConfig {
    /// Encrypt every connection with TLS: the client sends SSLRequest, and the server must
    /// answer `S` and complete a handshake that `tls` verifies (certificate chain against its
    /// roots, and the server name). A server answering `N` is refused (unless
    /// `dangerously_plaintext` is also set). With TLS a non-loopback host needs no
    /// `dangerously_plaintext`.
    pub fn with_tls(mut self, tls: PgTlsRoots) -> PgConfig {
        self.tls = Some(Arc::new(tls));
        self
    }
}

/// A completed, verified TLS stream.
struct PgTlsStream {
    inner: TlsStream,
}

impl PgStream for PgTlsStream {
    fn send_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.inner.write_all(bytes)?;
        self.inner.flush()
    }
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
    fn set_read_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        self.inner.set_read_timeout(Some(timeout))
    }
    fn set_write_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        self.inner.set_write_timeout(Some(timeout))
    }
    fn encrypted(&self) -> bool {
        self.inner.is_encrypted()
    }
}

impl PgTls for PgTlsRoots {
    fn handshake(&self, tcp: TcpStream, server_name: &str, timeout: Duration) -> Result<Box<dyn PgStream>, HandshakeError> {
        let limits = Limits { handshake: timeout, io: timeout };
        match cascabel_tls::connect(tcp, &self.config, server_name, &limits) {
            Ok(inner) => Ok(Box::new(PgTlsStream { inner })),
            // cascabel_tls_pure::HANDSHAKE_TIMEOUT == 42 (tls/pure/src/lib.rt).
            Err(e) if e.code == 42 => Err(HandshakeError::Timeout),
            Err(e) => Err(HandshakeError::Other(e.to_string())),
        }
    }
}
