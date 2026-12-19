//! cascabel_deploy_shell: Rust-dialect operational shell over `cascabel_deploy`,
//! `cascabel_observe_shell` (`Health`), and `cascabel` (`Request`, `Response`).
//!
//! - `extract_client`: reads `x-forwarded-for`, `x-forwarded-proto`, and `x-forwarded-host`
//!   through `cascabel_deploy::resolve_forwarded`.
//! - `livez_response` / `readyz_response`: JSON probe responses (`200` / `503`) with
//!   `Cache-Control: no-store`.
//! - `DrainCoordinator`: wraps `Lifecycle` + `Arc<AtomicBool>` shutdown signal so a
//!   shutdown hook can flip drain and poll `can_exit`.
//! - `sqlite_backup` / `sqlite_backup_with` / `restore_backup`: atomic temp-file ->
//!   `fsync` -> rename + SQLite header/integrity check + `select_expired_backups` pruning.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub use cascabel_deploy::*;
use cascabel::{HeaderName, HeaderValue, Request, Response};
use cascabel_json::{encode, Json, Member, Number};
use cascabel_observe_shell::{now_millis, Health};

// ---------------------------------------------------------------------------
// Reverse-proxy extraction
// ---------------------------------------------------------------------------

/// Extracts client IP, HTTPS flag, and validated host from `req` using `proxies` and `peer_ip`.
///
/// Multiple `X-Forwarded-For` headers are joined in order (rightmost is closest to proxy),
/// capped above `MAX_XFF_BYTES` so oversized chains fail closed. Multiple `X-Forwarded-Proto`
/// or `X-Forwarded-Host` headers fail closed (`None`) to prevent header-smuggling ambiguity.
pub fn extract_client(proxies: &TrustedProxies, peer_ip: Ipv4, req: &Request) -> ForwardedInfo {
    let mut xff_buf: Vec<u8> = Vec::new();
    let mut has_xff = false;
    let mut xff_overflow = false;

    let mut xfp: Option<&[u8]> = None;
    let mut xfp_ambiguous = false;

    let mut xfh: Option<&[u8]> = None;
    let mut xfh_ambiguous = false;

    for (k, v) in req.headers.iter() {
        if k.eq_ignore_ascii_case("x-forwarded-for") {
            if has_xff {
                if xff_buf.len() + 1 + v.len() <= MAX_XFF_BYTES {
                    xff_buf.push(b',');
                    xff_buf.extend_from_slice(v.as_bytes());
                } else {
                    xff_overflow = true;
                }
            } else {
                has_xff = true;
                if v.len() <= MAX_XFF_BYTES {
                    xff_buf.extend_from_slice(v.as_bytes());
                } else {
                    xff_overflow = true;
                }
            }
        } else if k.eq_ignore_ascii_case("x-forwarded-proto") {
            if xfp.is_some() {
                xfp_ambiguous = true;
            } else {
                xfp = Some(v.as_bytes());
            }
        } else if k.eq_ignore_ascii_case("x-forwarded-host") {
            if xfh.is_some() {
                xfh_ambiguous = true;
            } else {
                xfh = Some(v.as_bytes());
            }
        }
    }

    let xff_arg = if has_xff && !xff_overflow {
        Some(xff_buf.as_slice())
    } else {
        None
    };
    let xfp_arg = if xfp_ambiguous { None } else { xfp };
    let xfh_arg = if xfh_ambiguous { None } else { xfh };

    resolve_forwarded(proxies, peer_ip, xff_arg, xfp_arg, xfh_arg)
}

/// Formats an `Ipv4` address as dotted-quad ASCII `String`.
pub fn format_ipv4(ip: Ipv4) -> String {
    let bytes = ip.format_bytes();
    String::from_utf8_lossy(&bytes).to_string()
}

/// Converts a `std::net::IpAddr` (IPv4 or IPv4-mapped IPv6) to `cascabel_deploy::Ipv4`.
pub fn ip_addr_to_ipv4(ip: std::net::IpAddr) -> Option<Ipv4> {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            Some(Ipv4::from_octets(o[0], o[1], o[2], o[3]))
        }
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map(|v4| {
            let o = v4.octets();
            Ipv4::from_octets(o[0], o[1], o[2], o[3])
        }),
    }
}

/// Converts a `cascabel_deploy::Ipv4` to `std::net::IpAddr`.
pub fn ipv4_to_ip_addr(ip: Ipv4) -> std::net::IpAddr {
    std::net::IpAddr::V4(std::net::Ipv4Addr::from_octets(ip.octets()))
}

/// Extracts proxy-resolved `ForwardedInfo` from a `std::net::IpAddr` socket peer.
///
/// Returns `None` for non-IPv4-mapped IPv6 peers (which cannot match any IPv4
/// `TrustedProxies` CIDR block and therefore must never trust `X-Forwarded-*`).
pub fn extract_client_ip(
    proxies: &TrustedProxies,
    peer_ip: std::net::IpAddr,
    req: &Request,
) -> Option<ForwardedInfo> {
    let v4 = ip_addr_to_ipv4(peer_ip)?;
    Some(extract_client(proxies, v4, req))
}

// ---------------------------------------------------------------------------
// Health & readiness HTTP responses
// ---------------------------------------------------------------------------

fn json_text(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn json_obj(members: Vec<(&str, Json)>) -> Json {
    let mut out = Vec::with_capacity(members.len());
    for (k, v) in members {
        out.push(Member { key: k.as_bytes().to_vec(), value: v });
    }
    Json::Object(out)
}

fn json_no_store_response(status: u16, value: Json) -> Response {
    let body = encode(&value);
    cascabel_json::dispose(value);
    let ct = HeaderValue::new(b"application/json").unwrap();
    Response::new(status)
        .header(HeaderName::ContentType, ct)
        .cache_control("no-store")
        .body(body)
}

/// HTTP `/livez` response (`200` unless `Stopped` -> `503`), JSON with `Cache-Control: no-store`.
pub fn livez_response(lifecycle: &Lifecycle) -> Response {
    let status = lifecycle.livez_status();
    let label = if status == 200 { "alive" } else { "stopped" };
    let body = json_obj(vec![
        ("status", json_text(label)),
        ("state", json_text(lifecycle.state().name())),
        ("in_flight", Json::Number(Number::from_u64(lifecycle.in_flight()))),
    ]);
    json_no_store_response(status, body)
}

/// HTTP `/readyz` response (`200` iff `Ready` and all critical `Health` checks pass, else `503`),
/// JSON with `Cache-Control: no-store`.
pub fn readyz_response(lifecycle: &Lifecycle, health: &Health) -> Response {
    let hr = health.respond();
    let deps_healthy = hr.status == 200;
    let status = lifecycle.readyz_status(deps_healthy);
    let label = if status == 200 { "ready" } else { "not_ready" };
    let health_json = match cascabel_json::decode(&hr.body) {
        Ok(v) => v,
        Err(_) => json_text("invalid"),
    };
    let body = json_obj(vec![
        ("status", json_text(label)),
        ("state", json_text(lifecycle.state().name())),
        ("in_flight", Json::Number(Number::from_u64(lifecycle.in_flight()))),
        ("deps_healthy", Json::Bool(deps_healthy)),
        ("health", health_json),
    ]);
    json_no_store_response(status, body)
}

/// HTTP `/readyz` response driven by an explicit `deps_healthy` flag (`200` iff `Ready && deps_healthy`).
pub fn readyz_response_flag(lifecycle: &Lifecycle, deps_healthy: bool) -> Response {
    let status = lifecycle.readyz_status(deps_healthy);
    let label = if status == 200 { "ready" } else { "not_ready" };
    let body = json_obj(vec![
        ("status", json_text(label)),
        ("state", json_text(lifecycle.state().name())),
        ("in_flight", Json::Number(Number::from_u64(lifecycle.in_flight()))),
        ("deps_healthy", Json::Bool(deps_healthy)),
    ]);
    json_no_store_response(status, body)
}

// ---------------------------------------------------------------------------
// Graceful drain coordinator
// ---------------------------------------------------------------------------

struct DrainInner {
    lifecycle: Mutex<Lifecycle>,
    shutdown: Arc<AtomicBool>,
    grace_ms: u64,
    clock: fn() -> u64,
}

/// Thread-safe coordinator wrapping `Lifecycle` and an `AtomicBool` shutdown signal.
///
/// Cloning shares the same `Lifecycle` and shutdown flag across request handlers and
/// shutdown/signal hooks.
#[derive(Clone)]
pub struct DrainCoordinator {
    inner: Arc<DrainInner>,
}

impl DrainCoordinator {
    /// Creates a coordinator with `max_in_flight` capacity and `grace_ms` drain window.
    pub fn new(max_in_flight: u64, grace_ms: u64) -> Result<DrainCoordinator, DeployError> {
        DrainCoordinator::with_clock(max_in_flight, grace_ms, now_millis)
    }

    /// Creates a coordinator using a deterministic `clock` (for tests).
    pub fn with_clock(
        max_in_flight: u64,
        grace_ms: u64,
        clock: fn() -> u64,
    ) -> Result<DrainCoordinator, DeployError> {
        let lifecycle = Lifecycle::new(max_in_flight)?;
        Ok(DrainCoordinator {
            inner: Arc::new(DrainInner {
                lifecycle: Mutex::new(lifecycle),
                shutdown: Arc::new(AtomicBool::new(false)),
                grace_ms,
                clock,
            }),
        })
    }

    /// Shared atomic flag: storing `true` causes `sync_signal` / `admit` / `can_exit`
    /// to transition `Lifecycle` into `Draining`.
    pub fn shutdown_signal(&self) -> Arc<AtomicBool> {
        self.inner.shutdown.clone()
    }

    fn sync_signal(&self, lc: &mut Lifecycle) {
        if self.inner.shutdown.load(Ordering::SeqCst) {
            let now = (self.inner.clock)();
            lc.begin_drain(now, self.inner.grace_ms);
        }
    }

    /// Marks the service `Ready` (no-op returning `false` if already `Draining` or `Stopped`).
    pub fn mark_ready(&self) -> bool {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        self.sync_signal(&mut lc);
        lc.mark_ready()
    }

    /// Triggers graceful drain immediately and sets the atomic shutdown flag.
    pub fn begin_drain(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        let mut lc = self.inner.lifecycle.lock().unwrap();
        let now = (self.inner.clock)();
        lc.begin_drain(now, self.inner.grace_ms);
    }

    /// True if shutdown has been requested or `Lifecycle` is `Draining`/`Stopped`.
    pub fn is_shutting_down(&self) -> bool {
        if self.inner.shutdown.load(Ordering::SeqCst) {
            return true;
        }
        let lc = self.inner.lifecycle.lock().unwrap();
        matches!(lc.state(), LifecycleState::Draining | LifecycleState::Stopped)
    }

    /// Admits one request if `Ready`, not shutting down, and below `max_in_flight`.
    pub fn admit(&self) -> Option<InFlightToken> {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        self.sync_signal(&mut lc);
        lc.admit()
    }

    /// Releases an admitted `InFlightToken`.
    pub fn finish(&self, token: InFlightToken) {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        lc.finish(token);
    }

    /// True iff `Lifecycle::can_exit(now_ms)` holds (either `Stopped`, or `Draining` with
    /// `in_flight == 0` or `now_ms >= deadline_ms`).
    pub fn can_exit(&self) -> bool {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        self.sync_signal(&mut lc);
        let now = (self.inner.clock)();
        lc.can_exit(now)
    }

    /// Transitions to `Stopped` if `in_flight == 0`.
    pub fn mark_stopped(&self) -> bool {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        lc.mark_stopped()
    }

    pub fn state(&self) -> LifecycleState {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        self.sync_signal(&mut lc);
        lc.state()
    }

    pub fn in_flight(&self) -> u64 {
        let lc = self.inner.lifecycle.lock().unwrap();
        lc.in_flight()
    }

    pub fn livez(&self) -> Response {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        self.sync_signal(&mut lc);
        livez_response(&lc)
    }

    pub fn readyz(&self, health: &Health) -> Response {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        self.sync_signal(&mut lc);
        readyz_response(&lc, health)
    }

    pub fn readyz_flag(&self, deps_healthy: bool) -> Response {
        let mut lc = self.inner.lifecycle.lock().unwrap();
        self.sync_signal(&mut lc);
        readyz_response_flag(&lc, deps_healthy)
    }
}

// ---------------------------------------------------------------------------
// SQLite online backup, restore, and retention pruning
// ---------------------------------------------------------------------------

const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Errors returned by SQLite backup and restore helpers.
#[derive(Clone, PartialEq)]
pub enum BackupError {
    InvalidPrefix,
    Io(String),
    SnapshotFailed(String),
    IntegrityFailed(String),
    InvalidSqliteHeader,
    ActiveWalRequiresOnlineSnapshot,
    Policy(DeployError),
}

impl BackupError {
    pub fn code(&self) -> &'static str {
        match self {
            BackupError::InvalidPrefix => "deploy.backup.invalid_prefix",
            BackupError::Io(_) => "deploy.backup.io",
            BackupError::SnapshotFailed(_) => "deploy.backup.snapshot_failed",
            BackupError::IntegrityFailed(_) => "deploy.backup.integrity_failed",
            BackupError::InvalidSqliteHeader => "deploy.backup.invalid_sqlite_header",
            BackupError::ActiveWalRequiresOnlineSnapshot => "deploy.backup.active_wal_requires_online_snapshot",
            BackupError::Policy(e) => e.code(),
        }
    }
}

impl From<DeployError> for BackupError {
    fn from(e: DeployError) -> BackupError {
        BackupError::Policy(e)
    }
}

/// Configuration for atomic SQLite backups and retention pruning.
#[derive(Clone)]
pub struct BackupConfig {
    pub backup_dir: String,
    pub prefix: String,
    pub policy: BackupPolicy,
}

impl BackupConfig {
    /// Validates `prefix` (`1..=64` bytes of `A-Z a-z 0-9 _ -`) and creates `BackupConfig`.
    pub fn new(backup_dir: &str, prefix: &str, policy: BackupPolicy) -> Result<BackupConfig, BackupError> {
        if backup_dir.is_empty() || prefix.is_empty() || prefix.len() > 64 {
            return Err(BackupError::InvalidPrefix);
        }
        for &b in prefix.as_bytes() {
            let ok = (b >= b'a' && b <= b'z')
                || (b >= b'A' && b <= b'Z')
                || (b >= b'0' && b <= b'9')
                || b == b'_'
                || b == b'-';
            if !ok {
                return Err(BackupError::InvalidPrefix);
            }
        }
        Ok(BackupConfig {
            backup_dir: backup_dir.to_string(),
            prefix: prefix.to_string(),
            policy,
        })
    }
}

/// Result of one completed atomic backup and retention pass.
#[derive(Clone, Debug, PartialEq)]
pub struct BackupReport {
    pub path: String,
    pub timestamp_ms: u64,
    pub bytes: u64,
    pub pruned: Vec<String>,
}

fn io_err(e: std::io::Error) -> BackupError {
    BackupError::Io(format!("{}", e))
}

/// Verifies a file has a valid 100-byte SQLite 3 database header, power-of-two page size
/// (`512..=65536`), and non-zero whole-page length.
pub fn verify_sqlite_header(path: &str) -> Result<u64, BackupError> {
    let mut f = std::fs::File::open(path).map_err(io_err)?;
    let meta = f.metadata().map_err(io_err)?;
    let len = meta.len();
    if len < 100 {
        return Err(BackupError::InvalidSqliteHeader);
    }
    let mut hdr = [0u8; 100];
    f.read_exact(&mut hdr).map_err(|_| BackupError::InvalidSqliteHeader)?;
    if &hdr[0..16] != SQLITE_HEADER_MAGIC {
        return Err(BackupError::InvalidSqliteHeader);
    }
    let raw_ps = u16::from_be_bytes([hdr[16], hdr[17]]) as u64;
    let page_size = if raw_ps == 1 { 65536 } else { raw_ps };
    if page_size < 512 || page_size > 65536 || (page_size & (page_size - 1)) != 0 {
        return Err(BackupError::InvalidSqliteHeader);
    }
    if len < page_size || (len % page_size) != 0 {
        return Err(BackupError::InvalidSqliteHeader);
    }
    Ok(len)
}

fn parse_backup_timestamp(name: &str, prefix: &str) -> Option<u64> {
    let with_dash = format!("{}-", prefix);
    if !name.starts_with(&with_dash) || !name.ends_with(".sqlite3") {
        return None;
    }
    let mid = &name[with_dash.len()..name.len() - ".sqlite3".len()];
    if mid.is_empty() || !mid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    mid.parse::<u64>().ok()
}

fn list_backups(backup_dir: &str, prefix: &str) -> Result<Vec<(u64, String)>, BackupError> {
    let mut entries: Vec<(u64, String)> = Vec::new();
    let rd = std::fs::read_dir(backup_dir).map_err(io_err)?;
    for item in rd {
        let entry = item.map_err(io_err)?;
        let fname = entry.file_name();
        let name = fname.to_string_lossy();
        if let Some(ts) = parse_backup_timestamp(&name, prefix) {
            entries.push((ts, format!("{}/{}", backup_dir, name)));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(entries)
}

/// Executes an atomic online SQLite backup using caller-supplied `write_snapshot` (for
/// example, `VACUUM INTO <tmp_path>`) and `integrity_check` (for example, `PRAGMA integrity_check`),
/// followed by `fsync` -> atomic `rename` -> directory `fsync` -> `select_expired_backups` pruning.
pub fn sqlite_backup_with<F, V>(
    config: &BackupConfig,
    now_ms: u64,
    write_snapshot: F,
    integrity_check: V,
) -> Result<BackupReport, BackupError>
where
    F: FnOnce(&str) -> Result<(), String>,
    V: FnOnce(&str) -> Result<(), String>,
{
    std::fs::create_dir_all(&config.backup_dir).map_err(io_err)?;
    let tmp_path = format!("{}/.{}-{}.sqlite3.tmp", config.backup_dir, config.prefix, now_ms);
    let final_path = format!("{}/{}-{}.sqlite3", config.backup_dir, config.prefix, now_ms);

    let _ = std::fs::remove_file(&tmp_path);

    let snap_res = (|| -> Result<u64, BackupError> {
        write_snapshot(&tmp_path).map_err(BackupError::SnapshotFailed)?;
        let bytes = verify_sqlite_header(&tmp_path)?;
        integrity_check(&tmp_path).map_err(BackupError::IntegrityFailed)?;
        let f = std::fs::OpenOptions::new().read(true).open(&tmp_path).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;
        std::fs::rename(&tmp_path, &final_path).map_err(io_err)?;
        if let Ok(dir_file) = std::fs::File::open(&config.backup_dir) {
            let _ = dir_file.sync_all();
        }
        Ok(bytes)
    })();

    let bytes = match snap_res {
        Ok(b) => b,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
    };

    let existing = list_backups(&config.backup_dir, &config.prefix)?;
    let timestamps: Vec<u64> = existing.iter().map(|(ts, _)| *ts).collect();
    let expired_indices = select_expired_backups(&timestamps, &config.policy)?;
    let mut pruned: Vec<String> = Vec::new();
    for idx in expired_indices {
        if idx < existing.len() {
            let path = &existing[idx].1;
            std::fs::remove_file(path).map_err(io_err)?;
            pruned.push(path.clone());
        }
    }

    Ok(BackupReport {
        path: final_path,
        timestamp_ms: now_ms,
        bytes,
        pruned,
    })
}

/// Snapshot-copies a quiescent/checkpointed SQLite database file (`src_db_path`) atomically
/// with header verification, `fsync`/rename, and `BackupPolicy` retention pruning.
///
/// Refuses if a non-empty `<src_db_path>-wal` sidecar exists (`ActiveWalRequiresOnlineSnapshot`),
/// because copying the main file without checkpointing WAL drops uncheckpointed transactions;
/// live WAL-mode databases should use `sqlite_backup_with` with `VACUUM INTO`.
pub fn sqlite_backup(
    src_db_path: &str,
    config: &BackupConfig,
    now_ms: u64,
) -> Result<BackupReport, BackupError> {
    let wal_path = format!("{}-wal", src_db_path);
    if let Ok(meta) = std::fs::metadata(&wal_path) {
        if meta.len() > 0 {
            return Err(BackupError::ActiveWalRequiresOnlineSnapshot);
        }
    }
    sqlite_backup_with(
        config,
        now_ms,
        |tmp_path| {
            let mut src = std::fs::File::open(src_db_path).map_err(|e| format!("{}", e))?;
            let mut dst = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(tmp_path)
                .map_err(|e| format!("{}", e))?;
            let mut buf = [0u8; 8192];
            loop {
                let n = src.read(&mut buf).map_err(|e| format!("{}", e))?;
                if n == 0 {
                    break;
                }
                dst.write_all(&buf[..n]).map_err(|e| format!("{}", e))?;
            }
            dst.sync_all().map_err(|e| format!("{}", e))?;
            Ok(())
        },
        |_tmp_path| Ok(()),
    )
}

/// Atomically restores a verified SQLite backup (`backup_path`) to `dest_db_path`,
/// removing any stale `-wal` and `-shm` sidecars on success.
pub fn restore_backup(backup_path: &str, dest_db_path: &str) -> Result<u64, BackupError> {
    let bytes = verify_sqlite_header(backup_path)?;
    let tmp_path = format!("{}.restore.tmp", dest_db_path);
    let _ = std::fs::remove_file(&tmp_path);

    let res = (|| -> Result<(), BackupError> {
        let mut src = std::fs::File::open(backup_path).map_err(io_err)?;
        let mut dst = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(io_err)?;
        let mut buf = [0u8; 8192];
        loop {
            let n = src.read(&mut buf).map_err(io_err)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).map_err(io_err)?;
        }
        dst.sync_all().map_err(io_err)?;
        std::fs::rename(&tmp_path, dest_db_path).map_err(io_err)?;
        Ok(())
    })();

    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }

    let _ = std::fs::remove_file(&format!("{}-wal", dest_db_path));
    let _ = std::fs::remove_file(&format!("{}-shm", dest_db_path));
    Ok(bytes)
}
