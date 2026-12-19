//! Self-checks for `cascabel_deploy_shell` (proxy extraction, probes, DrainCoordinator,
//! and real SQLite backup + restore + retention pruning).

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cascabel::{HeaderName, Method, Request};
use cascabel_deploy_shell::{
    extract_client, extract_client_ip, format_ipv4, ip_addr_to_ipv4, ipv4_to_ip_addr,
    livez_response, readyz_response, restore_backup, sqlite_backup, sqlite_backup_with,
    verify_sqlite_header, BackupConfig, BackupError, BackupPolicy, Cidr, DrainCoordinator, Ipv4,
    Lifecycle, TrustedProxies,
};
use cascabel_observe_shell::{Check, Observe};

struct Runner {
    checks: usize,
    failed: usize,
}

impl Runner {
    fn new() -> Runner {
        Runner { checks: 0, failed: 0 }
    }

    fn check(&mut self, name: &str, ok: bool) {
        self.checks += 1;
        if !ok {
            self.failed += 1;
            eprintln!("FAIL: {}", name);
        }
    }
}

static CLOCK_NOW: AtomicU64 = AtomicU64::new(1000);
fn test_clock() -> u64 {
    CLOCK_NOW.load(Ordering::SeqCst)
}

static DB_HEALTHY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
fn probe_db() -> bool {
    DB_HEALTHY.load(Ordering::SeqCst)
}
fn probe_cache() -> bool {
    false
}

/// Builds a minimal valid 4096-byte SQLite 3 database image with a distinct marker byte.
fn minimal_sqlite3_bytes(marker: u8) -> Vec<u8> {
    let mut page = vec![0u8; 4096];
    page[0..16].copy_from_slice(b"SQLite format 3\0");
    // Page size = 4096 (0x1000)
    page[16] = 0x10;
    page[17] = 0x00;
    page[18] = 1; // write version
    page[19] = 1; // read version
    page[21] = 64;
    page[22] = 32;
    page[23] = 32;
    // Database size in pages = 1
    page[31] = 1;
    // Text encoding = 1 (UTF-8)
    page[59] = 1;
    // Page 1 root leaf-table B-tree header starts at byte 100
    page[100] = 0x0d;
    page[4095] = marker;
    page
}

fn ok_d<T>(res: Result<T, cascabel_deploy_shell::DeployError>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("unexpected DeployError: {}", e.code()),
    }
}

fn ok_b<T>(res: Result<T, BackupError>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("unexpected BackupError: {}", e.code()),
    }
}

fn test_extract_client(r: &mut Runner) {
    let mut proxies = TrustedProxies::loopback();
    ok_d(proxies.add_cidr(ok_d(Cidr::from_octets(10, 0, 0, 0, 8))));

    // Untrusted peer spoofing XFF / XFP / XFH.
    let attacker = Ipv4::from_octets(198, 51, 100, 44);
    let spoof_req = Request::new(Method::Get, "/login")
        .with_header("X-Forwarded-For", "203.0.113.10")
        .with_header("X-Forwarded-Proto", "https")
        .with_header("X-Forwarded-Host", "evil.example");
    let info_spoof = extract_client(&proxies, attacker, &spoof_req);
    r.check("shell untrusted keeps peer", info_spoof.client_ip() == attacker);
    r.check("shell untrusted is_https false", !info_spoof.is_https());
    r.check("shell untrusted host None", info_spoof.forwarded_host().is_none());

    // Trusted proxy with multiple X-Forwarded-For headers (rightmost trusted stripped).
    let req = Request::new(Method::Get, "/app")
        .with_header("x-forwarded-for", "198.51.100.1")
        .with_header("X-Forwarded-For", "203.0.113.8, 10.2.3.4")
        .with_header("X-Forwarded-Proto", "HTTPS")
        .with_header("X-Forwarded-Host", "app.example.org");
    let info = extract_client(&proxies, Ipv4::LOCALHOST, &req);
    r.check("shell multi-XFF resolves rightmost untrusted", format_ipv4(info.client_ip()) == "203.0.113.8");
    r.check("shell https true", info.is_https());
    r.check("shell host app.example.org", info.forwarded_host() == Some("app.example.org"));

    // Duplicate X-Forwarded-Proto or X-Forwarded-Host fails closed.
    let dup_req = Request::new(Method::Get, "/app")
        .with_header("X-Forwarded-Proto", "https")
        .with_header("X-Forwarded-Proto", "http")
        .with_header("X-Forwarded-Host", "a.example")
        .with_header("X-Forwarded-Host", "b.example");
    let info_dup = extract_client(&proxies, Ipv4::LOCALHOST, &dup_req);
    r.check("duplicate XFP fails closed", !info_dup.is_https());
    r.check("duplicate XFH fails closed", info_dup.forwarded_host().is_none());

    // IpAddr bridge helpers (IPv4, IPv4-mapped IPv6, and pure IPv6).
    let v4_std = std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1));
    let mapped_std: std::net::IpAddr = "::ffff:127.0.0.1".parse().unwrap();
    let v6_std: std::net::IpAddr = "::1".parse().unwrap();
    r.check("ip_addr_to_ipv4 v4", ip_addr_to_ipv4(v4_std) == Some(Ipv4::LOCALHOST));
    r.check("ip_addr_to_ipv4 mapped", ip_addr_to_ipv4(mapped_std) == Some(Ipv4::LOCALHOST));
    r.check("ip_addr_to_ipv4 v6 None", ip_addr_to_ipv4(v6_std).is_none());
    r.check("ipv4_to_ip_addr roundtrip", ipv4_to_ip_addr(Ipv4::LOCALHOST) == v4_std);
    let info_mapped = extract_client_ip(&proxies, mapped_std, &req).unwrap();
    r.check("extract_client_ip mapped trusted", info_mapped.via_trusted_proxy());
    r.check("extract_client_ip mapped resolves client", format_ipv4(info_mapped.client_ip()) == "203.0.113.8");
    r.check("extract_client_ip pure v6 None", extract_client_ip(&proxies, v6_std, &req).is_none());
}

fn test_probes_and_drain(r: &mut Runner) {
    let mut obs = Observe::new(64);
    let health = obs
        .health(&[
            (Check { name: "db", critical: true }, probe_db),
            (Check { name: "cache", critical: false }, probe_cache),
        ])
        .ok()
        .unwrap();

    CLOCK_NOW.store(1000, Ordering::SeqCst);
    DB_HEALTHY.store(true, Ordering::SeqCst);

    let coord = ok_d(DrainCoordinator::with_clock(4, 2000, test_clock));
    r.check("Starting livez 200", coord.livez().status == 200);
    r.check("Starting readyz 503", coord.readyz(&health).status == 503);

    r.check("mark_ready true", coord.mark_ready());
    let rz_ok = coord.readyz(&health);
    r.check("Ready + healthy readyz 200", rz_ok.status == 200);
    r.check("readyz Cache-Control no-store", rz_ok.header_value(HeaderName::CacheControl).as_deref() == Some("no-store"));
    r.check("readyz valid JSON", cascabel_json::decode(rz_ok.body.as_slice()).is_ok());

    // Critical check failing -> 503 even while Ready.
    DB_HEALTHY.store(false, Ordering::SeqCst);
    r.check("Ready + db down -> readyz 503", coord.readyz(&health).status == 503);
    DB_HEALTHY.store(true, Ordering::SeqCst);

    // Admit 2 requests, then flip external shutdown AtomicBool.
    let t1 = coord.admit().unwrap();
    let t2 = coord.admit().unwrap();
    r.check("in_flight == 2", coord.in_flight() == 2);

    let flag = coord.shutdown_signal();
    flag.store(true, Ordering::SeqCst);
    let admit_refused = match coord.admit() {
        Some(t) => {
            coord.finish(t);
            false
        }
        None => true,
    };
    r.check("shutdown flag blocks admit", admit_refused);
    r.check("draining readyz 503", coord.readyz(&health).status == 503);
    r.check("draining livez 200", coord.livez().status == 200);
    r.check("draining mark_ready refused", !coord.mark_ready());
    r.check("cannot exit while in_flight=2 and t=1000", !coord.can_exit());

    coord.finish(t1);
    CLOCK_NOW.store(2999, Ordering::SeqCst);
    r.check("cannot exit at t=2999 with in_flight=1", !coord.can_exit());
    coord.finish(t2);
    r.check("can_exit true once in_flight=0", coord.can_exit());
    r.check("mark_stopped true", coord.mark_stopped());
    r.check("stopped livez 503", coord.livez().status == 503);

    // Multi-thread admit/finish stress under DrainCoordinator.
    CLOCK_NOW.store(10_000, Ordering::SeqCst);
    let mt = ok_d(DrainCoordinator::with_clock(64, 500, test_clock));
    mt.mark_ready();
    let admitted = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let c = mt.clone();
        let adm = admitted.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..50 {
                if let Some(tok) = c.admit() {
                    adm.fetch_add(1, Ordering::Relaxed);
                    c.finish(tok);
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    r.check("mt admitted > 0", admitted.load(Ordering::Relaxed) > 0);
    r.check("mt all tokens finished (in_flight==0)", mt.in_flight() == 0);

    // Direct Lifecycle probe helper check.
    let mut direct = ok_d(Lifecycle::new(1));
    direct.mark_ready();
    r.check("direct livez_response 200", livez_response(&direct).status == 200);
    r.check("direct readyz_response 200", readyz_response(&direct, &health).status == 200);
}

fn test_sqlite_backup_and_restore(r: &mut Runner) {
    let base = format!("deploy-shell-test-{}", std::process::id());
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let live_db = format!("{}/app.sqlite3", base);
    let backup_dir = format!("{}/backups", base);
    let policy = ok_d(BackupPolicy::new(2));
    r.check("bad backup prefix rejected", BackupConfig::new(&backup_dir, "../bad", policy).is_err());
    let cfg = ok_b(BackupConfig::new(&backup_dir, "app", policy));

    // Write valid SQLite 3 file with marker 0x11.
    std::fs::write(&live_db, minimal_sqlite3_bytes(0x11)).unwrap();

    // Active non-empty WAL must refuse raw snapshot copy.
    let wal_path = format!("{}-wal", live_db);
    std::fs::write(&wal_path, b"wal-frame-bytes").unwrap();
    let wal_err = sqlite_backup(&live_db, &cfg, 1000);
    r.check(
        "active WAL refused by file copy",
        wal_err == Err(BackupError::ActiveWalRequiresOnlineSnapshot),
    );
    let _ = std::fs::remove_file(&wal_path);

    // Take 5 backups across timestamps 1000..=5000 with keep_count=2.
    let mut last_backup = String::new();
    for step in 1u64..=5u64 {
        let marker = (0x10 + step) as u8;
        std::fs::write(&live_db, minimal_sqlite3_bytes(marker)).unwrap();
        let rep = ok_b(sqlite_backup(&live_db, &cfg, step * 1000));
        r.check("backup bytes == 4096", rep.bytes == 4096);
        if step <= 2 {
            r.check("no pruning while <= keep_count", rep.pruned.is_empty());
        } else {
            r.check("pruned 1 oldest backup", rep.pruned.len() == 1);
        }
        last_backup = rep.path;
    }

    // Verify only newest 2 backups remain (4000, 5000) and no .tmp files linger.
    let mut files: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&backup_dir).unwrap() {
        files.push(entry.unwrap().file_name().to_string_lossy().to_string());
    }
    files.sort();
    r.check("exactly 2 retained backups", files == vec!["app-4000.sqlite3".to_string(), "app-5000.sqlite3".to_string()]);
    r.check("newest backup verifies header", verify_sqlite_header(&last_backup) == Ok(4096));

    // Failing integrity check in sqlite_backup_with must clean up temp file and preserve existing backups.
    let failed = sqlite_backup_with(
        &cfg,
        6000,
        |tmp| std::fs::write(tmp, minimal_sqlite3_bytes(0x99)).map_err(|e| format!("{}", e)),
        |_tmp| Err("PRAGMA integrity_check failed".to_string()),
    );
    r.check("failed integrity_check returns Err", matches!(failed, Err(BackupError::IntegrityFailed(_))));
    let mut files_after_fail: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&backup_dir).unwrap() {
        files_after_fail.push(entry.unwrap().file_name().to_string_lossy().to_string());
    }
    files_after_fail.sort();
    r.check("failed backup cleaned temp & kept 2", files_after_fail == vec!["app-4000.sqlite3".to_string(), "app-5000.sqlite3".to_string()]);

    // Corrupt backup rejection.
    let corrupt_path = format!("{}/corrupt.sqlite3", base);
    {
        let mut f = std::fs::File::create(&corrupt_path).unwrap();
        f.write_all(&[0u8; 4096]).unwrap();
    }
    r.check("corrupt backup rejected", verify_sqlite_header(&corrupt_path) == Err(BackupError::InvalidSqliteHeader));
    r.check("restore rejects corrupt backup", restore_backup(&corrupt_path, &live_db).is_err());

    // Overwrite live DB with stale marker and add stale -wal/-shm, then restore newest backup (marker 0x15).
    std::fs::write(&live_db, minimal_sqlite3_bytes(0xFF)).unwrap();
    std::fs::write(&wal_path, b"stale-wal").unwrap();
    let shm_path = format!("{}-shm", live_db);
    std::fs::write(&shm_path, b"stale-shm").unwrap();

    let restored_bytes = ok_b(restore_backup(&last_backup, &live_db));
    r.check("restored 4096 bytes", restored_bytes == 4096);
    let restored_data = std::fs::read(&live_db).unwrap();
    r.check("restored byte marker == 0x15", restored_data[4095] == 0x15);
    r.check("stale -wal removed on restore", !std::path::Path::new(&wal_path).exists());
    r.check("stale -shm removed on restore", !std::path::Path::new(&shm_path).exists());

    let _ = std::fs::remove_dir_all(&base);
}

fn main() {
    let mut r = Runner::new();
    test_extract_client(&mut r);
    test_probes_and_drain(&mut r);
    test_sqlite_backup_and_restore(&mut r);
    println!("deploy_shell self-check: {} checks, {} failed", r.checks, r.failed);
    if r.failed != 0 {
        std::process::exit(1);
    }
}
