//! db_postgres: the PostgreSQL backend for cascabel-db, in Rattle's Rust dialect.
//!
//! `PgBackend` implements `db_query::Backend` and `PgConn` implements `db_query::Connection`,
//! speaking the PostgreSQL v3 wire protocol natively over TCP: no libpq, no C, no foreign code,
//! THIS root (`lib_tls.rs`) is the TLS build: the modules of `lib.rs` (the plain build, no
//! foreign code) plus `tls` (`PgTlsRoots` and `PgConfig::with_tls`, over `cascabel_tls`, which
//! links rustls; `scripts/build-tls.sh`). The TLS seam (`stream::PgTls`) is crate-private, so
//! `PgTlsRoots` is the only TLS layer a configuration accepts. Keep the module and re-export
//! lines identical to `lib.rs` plus the two `tls` lines (`scripts/build-tls.sh` checks it).
//!
//! The typed page reader uses page.rt for its projection and additional result formats.
//! The shell wraps that projection in a size-limited query for `read_replay`, moves bytes,
//! keeps the connection state and maps each `Statement` onto transactions.
//!
//! No interface here accepts SQL text: connections take `db_query::Statement` values, as the
//! SQLite backend does. Values only ever reach the server as bound binary parameters.
//!
//! - `config`: `PgConfig` (validated once: schema name, host and TLS policy, timeouts) and
//!   `Password`
//! - `stream`: `PgStream` (the byte stream: TCP or TLS) and the `PgTls` seam (crate-private)
//! - `wire`: one connection (SSLRequest and the TLS handshake when configured; a server
//!   answering `N` is refused unless plaintext was explicitly allowed), the bounded message
//!   reader, start-up and authentication
//!   (SCRAM-SHA-256, required whenever a password is configured; trust only without a password;
//!   cleartext only when explicitly allowed; MD5 refused)
//! - `conn`: `PgBackend`, `PgConn`, the transaction and error discipline of the Backend contract
//! - `pool`: opt-in bounded lease pool (`PgPool`) for `PgBackend`'s native operations
//! - `tls`: `PgTlsRoots` (roots required; chain and server name always verified) and
//!   `PgConfig::with_tls`
//! - `migration`: `db_query::evolve` plans on PostgreSQL (preview, then apply that plan after a
//!   verified backup schema, in one transaction)
//!
//! Not in scope yet (USAGE.md): SCRAM channel binding (`-PLUS`; the TLS layer does not expose
//! the server certificate), a non-loopback host without TLS is refused unless
//! `dangerously_plaintext` is set.

mod config;
mod stream;
mod wire;
mod conn;
mod pool;
pub mod migration;
mod tls;

pub use config::{PgConfig, Password};
pub use conn::{AppendError, AppendGuard, Bound, Column, CompanionAppend, DependentInsert, DueKeys, JsonbAppend, LookupKey, NativeValue, NewProjection, PageType, PendingAppend, PgBackend, PgConn, PgSnapshot, ProjectedCleanup, ProjectionFilter, RowChange, VersionedRelation, JSONB_APPEND_LIMIT, MAX_JSONB_ARRAY_BYTES};
pub use conn::{ReplayError, ReplayLimits, ReplayNext, ReplayPage, MAX_REPLAY_BYTES, MAX_REPLAY_ROWS};
pub use pool::{PgPool, PgPoolConfig, PgPoolMetrics, PgPoolRoleMetrics, PgPoolStats, PooledAppendGuard, PooledCommitOutcome, PooledPendingAppend, PooledSnapshot};
pub use tls::PgTlsRoots;
