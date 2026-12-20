//! The byte stream under a connection, and the seam through which TLS is added.
//!
//! `Wire` talks to the server through a `PgStream`: plain TCP (`PlainStream`, loopback or an
//! explicit `dangerously_plaintext`), or a TLS stream made by a `PgTls`. Both traits are
//! crate-private: the only `PgTls` is `tls::PgTlsRoots` (over `cascabel_tls`: roots required,
//! certificate chain and server name always verified), compiled only into the TLS build of
//! this crate (`lib_tls.rs`). The plain build (`lib.rs`) has no TLS layer at all, so it can
//! only connect in plaintext (loopback, or an explicit `dangerously_plaintext`). An application
//! cannot plug in a layer of its own (enforced by types; `broken/foreign_tls_layer.rs`).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// A connected byte stream to the server.
pub(crate) trait PgStream: Send {
    /// Writes every byte.
    fn send_all(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    /// Reads into `buf`; `Ok(0)` is end of stream.
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    /// The most the next `recv` may wait.
    fn set_read_timeout(&mut self, timeout: Duration) -> std::io::Result<()>;
    /// The most the next `send_all` may wait.
    fn set_write_timeout(&mut self, timeout: Duration) -> std::io::Result<()>;
    /// True only for a stream whose TLS handshake completed and verified the server.
    fn encrypted(&self) -> bool;
}

/// Failure from a TLS handshake, distinguishing deadline expiry from other errors.
pub(crate) enum HandshakeError {
    Timeout,
    Other(String),
}

/// Turns a TCP connection on which the server has just answered `S` to SSLRequest into an
/// encrypted stream. `server_name` is the name the server's certificate must be valid for
/// (`PgConfig::with_tls_server_name`, else the configured host); an implementation must
/// verify the certificate chain against its roots and that name, and fail otherwise.
pub(crate) trait PgTls: Send + Sync {
    fn handshake(&self, tcp: TcpStream, server_name: &str, timeout: Duration) -> Result<Box<dyn PgStream>, HandshakeError>;
}

/// Plain TCP: nothing is encrypted.
pub(crate) struct PlainStream {
    tcp: TcpStream,
}

impl PlainStream {
    pub fn new(tcp: TcpStream) -> PlainStream {
        PlainStream { tcp }
    }
}

impl PgStream for PlainStream {
    fn send_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.tcp.write_all(bytes)
    }
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.tcp.read(buf)
    }
    fn set_read_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        self.tcp.set_read_timeout(Some(timeout))
    }
    fn set_write_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        self.tcp.set_write_timeout(Some(timeout))
    }
    fn encrypted(&self) -> bool {
        false
    }
}
