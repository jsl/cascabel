//! `PgConfig`: everything a connection needs, validated once when the backend is made.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;

use db_query::DbError;
use db_postgres_wire::pgddl::pg_name_ok;

use crate::stream::PgTls;

/// A password. No `Debug`, no `Display`, no `Clone` outside this crate's use: it is only ever
/// handed to the SCRAM computation (or, when explicitly allowed, a cleartext PasswordMessage).
pub struct Password {
    secret: String,
}

impl Password {
    pub fn new(secret: String) -> Password {
        Password { secret }
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        self.secret.as_bytes()
    }
    pub(crate) fn copy(&self) -> Password {
        Password { secret: self.secret.clone() }
    }
}

/// Connection settings. Build with `PgConfig::new`, adjust with the `with_*` methods, then
/// `PgBackend::new` validates the whole of it.
pub struct PgConfig {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) user: String,
    pub(crate) database: String,
    pub(crate) password: Option<Password>,
    pub(crate) schema: String,
    pub(crate) busy_timeout_ms: u32,
    pub(crate) connect_timeout_ms: u32,
    pub(crate) read_timeout_ms: u32,
    pub(crate) max_message_bytes: usize,
    pub(crate) allow_cleartext_password: bool,
    pub(crate) dangerously_plaintext: bool,
    /// When set, every connection asks for TLS (SSLRequest) and refuses to go on without it.
    pub(crate) tls: Option<Arc<dyn PgTls>>,
    /// The name the server certificate must be valid for; None: the host.
    pub(crate) tls_server_name: Option<String>,
}

impl PgConfig {
    /// A configuration with the defaults: busy timeout 5 s, connect timeout 5 s, read timeout
    /// 30 s, messages up to 64 MiB, no password, cleartext refused, loopback only.
    /// `schema` is the PostgreSQL schema the app's tables live in (created by the first
    /// ReadWrite connection; an identifier `[a-z][a-z0-9_]*`, not `pg_*`).
    pub fn new(host: &str, port: u16, user: &str, database: &str, schema: &str) -> PgConfig {
        PgConfig {
            host: host.to_string(),
            port,
            user: user.to_string(),
            database: database.to_string(),
            password: None,
            schema: schema.to_string(),
            busy_timeout_ms: 5000,
            connect_timeout_ms: 5000,
            read_timeout_ms: 30000,
            max_message_bytes: 64 * 1024 * 1024,
            allow_cleartext_password: false,
            dangerously_plaintext: false,
            tls: None,
            tls_server_name: None,
        }
    }

    /// The settings from `CASCABEL_PG_HOST`, `CASCABEL_PG_PORT`, `CASCABEL_PG_USER`,
    /// `CASCABEL_PG_DATABASE` and `CASCABEL_PG_PASSWORD` (optional), for `schema`; None when
    /// a required one is missing or the port is not a number.
    pub fn from_env(schema: &str) -> Option<PgConfig> {
        let get = |k: &str| match std::env::var(k) {
            Ok(v) if !v.is_empty() => Some(v),
            _ => None,
        };
        let host = get("CASCABEL_PG_HOST")?;
        let port: u16 = get("CASCABEL_PG_PORT")?.parse().ok()?;
        let user = get("CASCABEL_PG_USER")?;
        let database = get("CASCABEL_PG_DATABASE")?;
        let mut config = PgConfig::new(&host, port, &user, &database, schema);
        if let Some(p) = get("CASCABEL_PG_PASSWORD") {
            config.password = Some(Password::new(p));
        }
        Some(config)
    }

    /// With a password, the server must prove it knows it (the SCRAM-SHA-256 server
    /// signature) before the connection is accepted; a server that answers without SCRAM is
    /// refused (unless `allow_cleartext_password` is set and it asks for cleartext).
    pub fn with_password(mut self, password: Password) -> PgConfig {
        self.password = Some(password);
        self
    }
    /// How long a writer waits for the schema's write lock (PostgreSQL `lock_timeout`) before
    /// the call returns `Busy`. At least 1 ms.
    pub fn with_busy_timeout_ms(mut self, ms: u32) -> PgConfig {
        self.busy_timeout_ms = ms;
        self
    }
    pub fn with_connect_timeout_ms(mut self, ms: u32) -> PgConfig {
        self.connect_timeout_ms = ms;
        self
    }
    /// The most one call (start-up, or one round trip) waits for its whole reply, however the
    /// server paces it. Must exceed the busy timeout by at least 1 s.
    pub fn with_read_timeout_ms(mut self, ms: u32) -> PgConfig {
        self.read_timeout_ms = ms;
        self
    }
    /// The largest backend message accepted (a row, an error); larger is refused unread.
    pub fn with_max_message_bytes(mut self, n: usize) -> PgConfig {
        self.max_message_bytes = n;
        self
    }
    /// Allow answering a server that asks for a cleartext password. Off by default: the server
    /// proves nothing, and without TLS the password would cross the network as is.
    pub fn allow_cleartext_password(mut self) -> PgConfig {
        self.allow_cleartext_password = true;
        self
    }
    /// Allow an UNENCRYPTED connection to a host that is not loopback: queries, rows and the
    /// authentication exchange cross the network in the clear. Only for a trusted private
    /// network. Together with `with_tls` (TLS build) it also accepts a server that answers SSLRequest
    /// with `N` (no TLS), which is otherwise refused: an explicit downgrade, never a silent one.
    pub fn dangerously_plaintext(mut self) -> PgConfig {
        self.dangerously_plaintext = true;
        self
    }
    // `with_tls(PgTlsRoots)` is in `tls.rs`, compiled only into the TLS build (`lib_tls.rs`).
    /// The name the server certificate must be valid for, when it is not the host (for
    /// example a host given as an IP address whose certificate names a DNS name).
    pub fn with_tls_server_name(mut self, name: &str) -> PgConfig {
        self.tls_server_name = Some(name.to_string());
        self
    }
    /// Whether connections are configured to use TLS.
    pub fn uses_tls(&self) -> bool {
        self.tls.is_some()
    }
    /// The name the server certificate is checked against: the configured server name, else
    /// the host.
    pub fn tls_server_name(&self) -> &str {
        match &self.tls_server_name {
            Some(n) => n,
            None => &self.host,
        }
    }

    pub fn schema(&self) -> &str {
        &self.schema
    }

    pub(crate) fn copy(&self) -> PgConfig {
        PgConfig {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            database: self.database.clone(),
            password: self.password.as_ref().map(|p| p.copy()),
            schema: self.schema.clone(),
            busy_timeout_ms: self.busy_timeout_ms,
            connect_timeout_ms: self.connect_timeout_ms,
            read_timeout_ms: self.read_timeout_ms,
            max_message_bytes: self.max_message_bytes,
            allow_cleartext_password: self.allow_cleartext_password,
            dangerously_plaintext: self.dangerously_plaintext,
            tls: self.tls.clone(),
            tls_server_name: self.tls_server_name.clone(),
        }
    }

    /// Every check that does not need the network, and the addresses to connect to.
    pub(crate) fn validate(&self) -> Result<Vec<SocketAddr>, DbError> {
        let misuse = |t: &str| Err(DbError::Misuse(t.to_string()));
        if !db_schema::is_identifier(&self.schema) || !pg_name_ok(&self.schema) {
            return misuse("schema name must be an identifier [a-z][a-z0-9_]* of at most 48 bytes, not pg_*");
        }
        if self.user.is_empty() || self.user.as_bytes().contains(&0) {
            return misuse("user name must be non-empty text without NUL");
        }
        if self.database.is_empty() || self.database.as_bytes().contains(&0) {
            return misuse("database name must be non-empty text without NUL");
        }
        if self.busy_timeout_ms == 0 {
            return misuse("busy timeout must be at least 1 ms (PostgreSQL reads 0 as wait forever)");
        }
        if u64::from(self.read_timeout_ms) < u64::from(self.busy_timeout_ms) + 1000 {
            return misuse("read timeout must exceed the busy timeout by at least 1 s");
        }
        if self.connect_timeout_ms == 0 || self.max_message_bytes < 1024 {
            return misuse("connect timeout must be positive and the message bound at least 1 KiB");
        }
        let addrs: Vec<SocketAddr> = match self.host.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, self.port)],
            Err(_) => match (self.host.as_str(), self.port).to_socket_addrs() {
                Ok(it) => it.collect(),
                Err(_) => return Err(DbError::Io(format!("cannot resolve database host {}", self.host))),
            },
        };
        if addrs.is_empty() {
            return Err(DbError::Io(format!("database host {} has no address", self.host)));
        }
        if self.tls.is_some() {
            let name = self.tls_server_name();
            if name.is_empty() || name.len() > 253 || name.bytes().any(|b| b <= b' ' || b >= 127) {
                return misuse("TLS server name must be a non-empty host name or address of printable ASCII");
            }
        } else if !self.dangerously_plaintext {
            for a in addrs.iter() {
                if !a.ip().is_loopback() {
                    return misuse(
                        "database host is not loopback and the connection would be unencrypted; configure with_tls, or set dangerously_plaintext only on a trusted private network",
                    );
                }
            }
        }
        Ok(addrs)
    }
}
