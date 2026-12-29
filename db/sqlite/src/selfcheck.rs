//! The crate's self-check (DESIGN.md 6.3 and section 8): the conformance suite against both
//! backends, the differential cases between them, and a concurrency stress test on each.
//!
//! SQLite files go under `$CASCABEL_DB_SCRATCH` (default `build/scratch/db/db_sqlite/run`),
//! one fresh name per database, removed with their `-wal` and `-shm` siblings afterwards.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::conformance::{conformance_counted, differential, stress, Checks};
#[cfg(feature = "sqlite")]
use crate::conn::{sqlite_version, SqliteBackend, SqliteConfig};
use crate::mem::MemBackend;

const DEFAULT_SCRATCH: &str = "build/scratch/db/db_sqlite/run";

static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

/// A database file that is removed (with `-wal` and `-shm`) when dropped.
pub struct ScratchFile {
    pub path: String,
}

impl ScratchFile {
    /// A fresh, not yet existing path under the scratch directory.
    pub fn new(tag: &str) -> Result<ScratchFile, String> {
        let dir = match std::env::var("CASCABEL_DB_SCRATCH") {
            Ok(d) if !d.is_empty() => d,
            _ => DEFAULT_SCRATCH.to_string(),
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return Err(format!("cannot create scratch directory {}: {}", dir, e));
        }
        let nanos = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos(),
            Err(_) => 0,
        };
        let n = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        let path = format!("{}/{}-{}-{}-{}.sqlite", dir, tag, std::process::id(), nanos, n);
        let file = ScratchFile { path };
        file.remove();
        Ok(file)
    }

    fn remove(&self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{}", self.path, suffix));
        }
    }
}

impl Drop for ScratchFile {
    fn drop(&mut self) {
        self.remove();
    }
}

#[cfg(feature = "sqlite")]
/// An SQLite backend on `file` with a short busy timeout, so the Busy scenarios run quickly.
pub fn test_backend(file: &ScratchFile, busy_timeout_ms: u32) -> SqliteBackend {
    SqliteBackend::with_config(SqliteConfig { path: file.path.clone(), busy_timeout_ms, statement_cache: 16 })
}

/// Runs everything; returns the number of checks and one line per failure.
pub fn self_check_counted() -> (usize, Vec<String>) {
    let mut all = Checks::new("db_sqlite");
    #[cfg(feature = "sqlite")]
    all.ok(sqlite_version().starts_with("3."), &format!("sqlite_version() looks like 3.x: {}", sqlite_version()));

    all.absorb(conformance_counted(&MemBackend::new(), "conformance[mem]"));
    #[cfg(feature = "sqlite")]
    match ScratchFile::new("conformance") {
        Ok(f) => all.absorb(conformance_counted(&test_backend(&f, 100), "conformance[sqlite]")),
        Err(e) => all.fail(e),
    }
    #[cfg(feature = "sqlite")]
    match ScratchFile::new("differential") {
        Ok(f) => all.absorb(differential(&MemBackend::new(), &test_backend(&f, 100))),
        Err(e) => all.fail(e),
    }
    // Without SQLite the differential cases still run, MemBackend against a second MemBackend:
    // that checks the harness and determinism only, not the SQL semantics.
    #[cfg(not(feature = "sqlite"))]
    all.absorb(differential(&MemBackend::new(), &MemBackend::new()));
    let mut s = stress(&MemBackend::new(), 4, 100, 3);
    s.failures = s.failures.into_iter().map(|l| format!("[mem] {}", l)).collect();
    all.absorb(s);
    #[cfg(feature = "sqlite")]
    match ScratchFile::new("stress") {
        Ok(f) => {
            let mut s = stress(&test_backend(&f, 5000), 4, 100, 3);
            s.failures = s.failures.into_iter().map(|l| format!("[sqlite] {}", l)).collect();
            all.absorb(s);
        }
        Err(e) => all.fail(e),
    }
    #[cfg(feature = "sqlite")]
    all.absorb(crate::migration_tests::migration_checks());
    #[cfg(feature = "sqlite")]
    all.absorb(crate::lost_tx_tests::lost_tx_checks());
    (all.count, all.failures)
}

/// One line per failed check; empty when everything passed.
pub fn self_check() -> Vec<String> {
    self_check_counted().1
}
