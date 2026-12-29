//! db_sqlite: backends for cascabel-db (DESIGN.md section 6), in Rattle's Rust dialect.
//!
//! - `MemBackend`: the in-memory reference backend. It interprets `db_query::Statement`
//!   directly and models SQLite's WAL isolation (one writer, snapshot readers).
//! - `SqliteBackend`: SQLite through C FFI blocks whose every import has a contract
//!   (`ffi.rt`) and takes handle ids that c/cascabel_sqlite.c checks, statements rendered by `db_query::render`, with a per-connection LRU cache of
//!   prepared statements.
//! - `conformance`: the scenarios every backend must pass, the differential cases that run
//!   both backends side by side, and a concurrency stress test.
//!
//! No interface of this crate accepts SQL text: both backends take `Statement` values.
//!
//! The SQLite backend (`conn`, `ffi`) is behind `feature = "sqlite"`, because under Rattle a
//! program that calls foreign code links only against an `--image` that provides it
//! (`rattle build` refuses otherwise: "the program calls foreign code through
//! `sqlite3_libversion_number`, so it needs an `--image`"). Without the feature the crate is
//! MemBackend, the conformance suite, and a MemBackend-only self-check. Rattle:
//! `--feature db_sqlite/sqlite`; rustc: `--cfg 'feature="sqlite"'`.

#[cfg(feature = "sqlite")]
mod conn;
#[cfg(feature = "sqlite")]
mod ffi;
#[cfg(feature = "sqlite")]
pub mod migration;
#[cfg(feature = "sqlite")]
pub mod migration_tests;
#[cfg(feature = "sqlite")]
mod lost_tx_tests;
mod mem;
pub mod conformance;
pub mod selfcheck;

pub use conformance::{conformance, differential, stress};
#[cfg(feature = "sqlite")]
pub use conn::{sqlite_version, SqliteBackend, SqliteConfig, SqliteConn};
pub use mem::{MemBackend, MemConn};
pub use selfcheck::self_check;
