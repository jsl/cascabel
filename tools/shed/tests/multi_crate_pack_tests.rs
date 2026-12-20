use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::archive::{build_canonical_tar, parse_canonical_tar};
use shed::error::ShedError;
use shed::lockfile::{parse_source_lock_toml, LOCK_SCHEMA_VERSION_V2};
use shed::manifest::{load_workspace, ContractLockStatus, CrateExportPolicy};
use shed::pack::{lock_workspace, pack_workspace, sync_locked};
use shed::sha256::sha256_hex;
use shed::verify::verify_workspace;

const RATTLE_COMMIT: &str = "3237c1496bb7566637d2bacf51c67d8c984d4e56";
const BAZEL_VERSION: &str = "9.3.1";

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir();
        assert!(
            !base.starts_with("/tmp"),
            "TMPDIR must point to disk-backed scratch, not /tmp (got {})",
            base.display()
        );
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("shed-a5-{}-{}-{}", label, std::process::id(), n));
        if dir.exists() {
            fs::remove_dir_all(&dir).expect("clean old scratch dir");
        }
        fs::create_dir_all(&dir).expect("create scratch dir");
        TempDir { path: dir }
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&full, content).expect("write fixture file");
    }

    fn manifest(&self) -> PathBuf {
        self.path.join("Shed.toml")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_lock(dir: &TempDir, rel: &str, crate_name: &str, items: usize) {
    let mut s = format!(
        "# contracts-lock 1\n# crate {}\ncrate\tallows\tnone\n",
        crate_name
    );
    for idx in 0..items {
        s.push_str(&format!(
            "item\tfn_{}\t0123456789abcdef\town=0123456789abcdef\tcites=\n",
            idx
        ));
    }
    dir.write(rel, &s);
}

fn write_ws_root(dir: &TempDir, schema: u64, members: &[&str], require_locks: bool, rattle: &str, bazel: &str) {
    let members_toml = members
        .iter()
        .map(|m| format!("\"{}\"", m))
        .collect::<Vec<_>>()
        .join(", ");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = {schema}\n\n[workspace]\nname = \"a5-ws\"\nmembers = [{members_toml}]\n\n[toolchain]\nrattle_commit = \"{rattle}\"\nbazel_version = \"{bazel}\"\n\n[policy]\nrequire_contract_locks = {require_locks}\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\", \"rattle-binary\"]\n"
        ),
    );
}

fn write_v1_golden_ws(dir: &TempDir) {
    dir.write("LICENSE", "MIT License\n\nCopyright (c) 2026 Golden Fixture\n");
    write_ws_root(dir, 1, &["alpha"], true, RATTLE_COMMIT, BAZEL_VERSION);
    dir.write(
        "alpha/Shed.toml",
        "schema = 1\n\n[package]\nid = \"golden/alpha\"\ncrate_name = \"golden_alpha\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//alpha:golden_alpha\"\nrattle_std = true\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n\n[dependencies]\n",
    );
    dir.write("alpha/src/lib.rt", "pub fn answer() -> u64 { 42 }\n");
    dir.write("alpha/specs/Lib.antt", "spec answer_ok {}\n");
    dir.write("alpha/proofs/Lib.antt", "proof answer_ok {}\n");
    write_lock(dir, "alpha/CONTRACTS.lock", "golden_alpha", 1);
}

fn write_diamond_multicrate_ws(dir: &TempDir, rattle: &str, bazel: &str, notice: &str) {
    dir.write("LICENSE", "MIT License\n\nCopyright (c) 2026 Acme\n");
    dir.write("NOTICE", notice);
    write_ws_root(dir, 1, &["report", "consumer"], true, rattle, bazel);

    dir.write(
        "report/Shed.toml",
        r#"schema = 2

[package]
id = "acme/report"
version = "0.1.0"
license = "MIT"
default_export = "summary"

[[crates]]
name = "helper_leaf"
crate_name = "acme_report_leaf"
kind = "pure-rattle"
source_root = "crates/helper_leaf/src/lib.rt"
bazel_target = "//report/crates/helper_leaf:acme_report_leaf"
const_eval = true
contracts = { lock = "crates/helper_leaf/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "helper_mid"
crate_name = "acme_report_mid"
export = "private"
kind = "pure-rattle"
source_root = "crates/helper_mid/src/lib.rt"
bazel_target = "//report/crates/helper_mid:acme_report_mid"
deps = ["helper_leaf"]
contracts = { lock = "crates/helper_mid/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "summary"
crate_name = "acme_report_summary"
export = "public"
kind = "pure-rattle"
source_root = "crates/summary/src/lib.rt"
bazel_target = "//report/crates/summary:acme_report_summary"
deps = ["helper_mid"]
contracts = { lock = "crates/summary/CONTRACTS.lock", status = "locked", items = 2 }

[[crates]]
name = "details"
crate_name = "acme_report_details"
export = "public"
kind = "pure-rattle"
source_root = "crates/details/src/lib.rt"
bazel_target = "//report/crates/details:acme_report_details"
deps = ["helper_mid"]
contracts = { lock = "crates/details/CONTRACTS.lock", status = "locked", items = 1 }
"#,
    );
    dir.write("report/crates/helper_leaf/src/lib.rt", "pub fn leaf() -> u64 { 1 }\n");
    dir.write("report/crates/helper_leaf/lemmas/Leaf.antt", "lemma leaf_pos {}\n");
    dir.write("report/crates/helper_mid/src/lib.rt", "pub fn mid() -> u64 { 2 }\n");
    dir.write("report/crates/helper_mid/specs/Mid.antt", "spec mid_ok {}\n");
    dir.write("report/crates/summary/src/lib.rt", "pub fn summary() -> u64 { 3 }\n");
    dir.write("report/crates/summary/proofs/Sum.antt", "proof sum_ok {}\n");
    dir.write("report/crates/details/src/lib.rt", "pub fn details() -> u64 { 4 }\n");
    write_lock(dir, "report/crates/helper_leaf/CONTRACTS.lock", "acme_report_leaf", 1);
    write_lock(dir, "report/crates/helper_mid/CONTRACTS.lock", "acme_report_mid", 1);
    write_lock(dir, "report/crates/summary/CONTRACTS.lock", "acme_report_summary", 2);
    write_lock(dir, "report/crates/details/CONTRACTS.lock", "acme_report_details", 1);

    dir.write(
        "consumer/Shed.toml",
        r#"schema = 1

[package]
id = "acme/consumer"
crate_name = "acme_consumer"
version = "0.2.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//consumer:acme_consumer"
rattle_std = true

[contracts]
lock = "CONTRACTS.lock"
status = "locked"
items = 1

[dependencies]
"acme/report" = { version = "0.1.0", source = "workspace", exports = ["details", "summary"] }
"#,
    );
    dir.write("consumer/src/lib.rt", "pub fn run() -> u64 { 10 }\n");
    write_lock(dir, "consumer/CONTRACTS.lock", "acme_consumer", 1);
}

#[test]
fn v1_golden_archive_and_lock_hashes_and_strict_version_separation() {
    const GOLDEN_TAR_SHA256: &str =
        "ec354f7eb49f261137946ac4afa974b2ef56b1745d326d5efa3cda16801130b3";
    const GOLDEN_LOCK_SHA256: &str =
        "d60e36e8f8f6b1207190dbb8c9a77550e2b0cb8b0e317cc0cf5dd6084ef18a88";

    let pack_dir = TempDir::new("v1-golden-pack");
    let stage_dir = TempDir::new("v1-golden-stage");
    let lockfile = pack_dir.path.join("Shed.lock");

    let (tar_bytes, lock_text) = {
        let src = TempDir::new("v1-golden-src");
        write_v1_golden_ws(&src);
        let ws = load_workspace(&src.manifest()).expect("load v1 golden");
        let rep = pack_workspace(&ws, &[], &pack_dir.path, Some(&lockfile)).expect("pack v1");
        assert_eq!(rep.lock.schema, 1);
        let tar = fs::read(pack_dir.path.join(&rep.lock.packages[0].archive)).unwrap();
        let lock = fs::read_to_string(&lockfile).unwrap();
        (tar, lock)
    };

    let tar_sha = sha256_hex(&tar_bytes);
    let lock_sha = sha256_hex(lock_text.as_bytes());
    assert_eq!(tar_sha, GOLDEN_TAR_SHA256, "v1 archive bytes drifted!");
    assert_eq!(lock_sha, GOLDEN_LOCK_SHA256, "v1 Shed.lock bytes drifted!");

    // Offline replay succeeds with source deleted.
    let rep = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        Some(RATTLE_COMMIT),
        Some(BAZEL_VERSION),
        true,
    )
    .expect("offline v1 replay");
    assert_eq!(rep.lock.schema, 1);
    let staged_root = fs::read_to_string(stage_dir.path.join("Shed.toml")).unwrap();
    assert!(staged_root.starts_with("schema = 1\n"));

    // v1 lock rejects v2-only fields.
    for v2_field in [
        "manifest_schema = 1\n",
        "default_export = \"golden_alpha\"\n",
        "legal_files = []\n",
        "crates = []\n",
    ] {
        let mut tampered = lock_text.clone();
        let pos = tampered.find("id = \"golden/alpha\"").unwrap();
        tampered.insert_str(pos, v2_field);
        let err = parse_source_lock_toml(&tampered, "Shed.lock")
            .expect_err("v1 lock must reject v2-only field");
        assert!(
            matches!(err, ShedError::UnknownKey { .. }),
            "for {:?} got {:?}",
            v2_field,
            err
        );
    }

    // Re-labelling a v1 lock as schema = 2 must fail (never misparsed as v1!).
    let relabeled = lock_text.replacen("schema = 1", "schema = 2", 1);
    assert!(
        parse_source_lock_toml(&relabeled, "Shed.lock").is_err(),
        "schema = 2 must not parse a v1 package entry"
    );
}

#[test]
fn multicrate_deterministic_pack_lock_check_offline_replay_and_verify() {
    let pack_a = TempDir::new("mc-pack-a");
    let pack_b = TempDir::new("mc-pack-b");
    let stage = TempDir::new("mc-stage");
    let lock_a = pack_a.path.join("Shed.lock");
    let lock_b = pack_b.path.join("Shed.lock");

    {
        let src = TempDir::new("mc-src");
        write_diamond_multicrate_ws(&src, RATTLE_COMMIT, BAZEL_VERSION, "Acme Notice v1\n");
        let ws = load_workspace(&src.manifest()).expect("load multi-crate ws");
        let rep_a = pack_workspace(&ws, &[], &pack_a.path, Some(&lock_a)).expect("pack A");
        let rep_b = pack_workspace(&ws, &[], &pack_b.path, Some(&lock_b)).expect("pack B");

        assert_eq!(rep_a.lock.schema, LOCK_SCHEMA_VERSION_V2);
        assert_eq!(rep_a.lock, rep_b.lock);
        assert!(rep_a.unapproved_packages.is_empty());
        assert!(!rep_a.authorizes_publish);
        assert!(!rep_a.claims_verified);
        assert!(!rep_a.signed);

        assert_eq!(
            fs::read(&lock_a).unwrap(),
            fs::read(&lock_b).unwrap(),
            "v2 Shed.lock must be byte-for-byte deterministic"
        );
        for pkg in &rep_a.lock.packages {
            assert_eq!(
                fs::read(pack_a.path.join(&pkg.archive)).unwrap(),
                fs::read(pack_b.path.join(&pkg.archive)).unwrap(),
                "archive for {} must be deterministic",
                pkg.id
            );
        }

        // Check legal_files and sorted crates.
        let report_pkg = rep_a
            .lock
            .packages
            .iter()
            .find(|p| p.id == "acme/report")
            .unwrap();
        let crate_names: Vec<&str> = report_pkg.crates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            crate_names,
            vec!["details", "helper_leaf", "helper_mid", "summary"]
        );
        let legal_names: Vec<&str> = report_pkg
            .legal_files
            .iter()
            .map(|l| l.path.as_str())
            .collect();
        assert_eq!(legal_names, vec!["LICENSE", "NOTICE"]);
        assert!(report_pkg.contract_approved);
        assert_eq!(report_pkg.contract_status, ContractLockStatus::Locked);

        // lock --check passes with zero drift.
        let chk = lock_workspace(&ws, &[], &pack_a.path, &lock_a, true).expect("lock --check");
        assert!(chk.checked_only);
        assert_eq!(chk.lock.schema, 2);

        // CLI JSON/TOML output check.
        let bin = env!("CARGO_BIN_EXE_shed");
        let out = Command::new(bin)
            .args(["lock", "--check", "--manifest-path"])
            .arg(src.manifest())
            .args(["--pack-dir"])
            .arg(&pack_a.path)
            .args(["--lockfile"])
            .arg(&lock_a)
            .args(["--format", "json"])
            .output()
            .expect("run shed lock --check");
        assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
        let json = String::from_utf8(out.stdout).unwrap();
        assert!(json.contains("\"schema\": 2,"));
        assert!(json.contains("\"evidence_key_sha256\""));
    }
    // Source workspace has been deleted! Replay purely offline.
    let sync_rep = sync_locked(
        &lock_a,
        &pack_a.path,
        Some(&stage.path),
        false,
        Some(RATTLE_COMMIT),
        Some(BAZEL_VERSION),
        true,
    )
    .expect("offline v2 replay");
    assert_eq!(sync_rep.lock.schema, 2);
    assert_eq!(sync_rep.mode, "stage");

    let staged_root = fs::read_to_string(stage.path.join("Shed.toml")).unwrap();
    assert!(staged_root.starts_with("schema = 2\n"));

    // sync --locked --check passes on staged directory with zero drift.
    let chk_rep = sync_locked(
        &lock_a,
        &pack_a.path,
        Some(&stage.path),
        true,
        Some(RATTLE_COMMIT),
        Some(BAZEL_VERSION),
        true,
    )
    .expect("sync --locked --check");
    assert_eq!(chk_rep.mode, "check");

    // Verify staged workspace checks ALL crates including private helpers.
    let staged_ws = load_workspace(&stage.path.join("Shed.toml")).expect("load staged v2 ws");
    let vrep = verify_workspace(&staged_ws, &[]).expect("verify staged v2 ws");
    assert_eq!(vrep.contract_locks_checked.len(), 5);
    assert!(vrep.contract_locks_checked.contains_key("acme/report#helper_leaf"));
    assert!(vrep.contract_locks_checked.contains_key("acme/report#helper_mid"));
    assert!(vrep.contract_locks_checked.contains_key("acme/report#summary"));
    assert!(vrep.contract_locks_checked.contains_key("acme/report#details"));
    assert!(vrep.contract_locks_checked.contains_key("acme/consumer"));
}

#[test]
fn single_crate_schema_v2_packs_locks_and_replays_offline() {
    let pack_dir = TempDir::new("s2-single-pack");
    let stage_dir = TempDir::new("s2-single-stage");
    let lockfile = pack_dir.path.join("Shed.lock");

    {
        let src = TempDir::new("s2-single-src");
        src.write("LICENSE", "MIT\n");
        write_ws_root(&src, 2, &["solo"], true, RATTLE_COMMIT, BAZEL_VERSION);
        src.write(
            "solo/Shed.toml",
            "schema = 2\n\n[package]\nid = \"acme/solo\"\ncrate_name = \"acme_solo\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//solo:acme_solo\"\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n",
        );
        src.write("solo/src/lib.rt", "pub fn solo() -> u64 { 7 }\n");
        write_lock(&src, "solo/CONTRACTS.lock", "acme_solo", 1);

        let ws = load_workspace(&src.manifest()).unwrap();
        let rep = pack_workspace(&ws, &[], &pack_dir.path, Some(&lockfile)).expect("pack s2 solo");
        assert_eq!(rep.lock.schema, 2);
        assert_eq!(rep.lock.packages[0].manifest_schema, 2);
        assert_eq!(rep.lock.packages[0].crates.len(), 1);
    }

    let rep = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        None,
        None,
        true,
    )
    .expect("offline replay s2 solo");
    assert_eq!(rep.lock.schema, 2);
    let staged_ws = load_workspace(&stage_dir.path.join("Shed.toml")).unwrap();
    verify_workspace(&staged_ws, &[]).expect("verify staged s2 solo");
}

#[test]
fn invalidation_matrix_helper_visibility_notice_toolchain_and_missing_helper() {
    // Baseline pack & lock.
    let src = TempDir::new("inv-src");
    let base_pack = TempDir::new("inv-base-pack");
    let base_lock = base_pack.path.join("Shed.lock");
    write_diamond_multicrate_ws(&src, RATTLE_COMMIT, BAZEL_VERSION, "Acme Notice v1\n");
    let ws_base = load_workspace(&src.manifest()).unwrap();
    let base = pack_workspace(&ws_base, &[], &base_pack.path, Some(&base_lock)).unwrap();
    let base_pkg = base.lock.packages.iter().find(|p| p.id == "acme/report").unwrap();
    let base_leaf = base_pkg.find_crate("helper_leaf").unwrap();
    let base_sum = base_pkg.find_crate("summary").unwrap();

    // 1. Helper-only change (1-byte edit to helper_leaf, public summary & its lock unchanged).
    src.write("report/crates/helper_leaf/src/lib.rt", "pub fn leaf() -> u64 { 9 }\n");
    let ws_h = load_workspace(&src.manifest()).unwrap();
    let err = lock_workspace(&ws_h, &[], &base_pack.path, &base_lock, true).unwrap_err();
    assert!(matches!(err, ShedError::ArchiveDigestMismatch { .. }), "got {:?}", err);

    let h_pack = TempDir::new("inv-helper-pack");
    let h_rep = pack_workspace(&ws_h, &[], &h_pack.path, Some(&h_pack.path.join("Shed.lock"))).unwrap();
    let h_pkg = h_rep.lock.packages.iter().find(|p| p.id == "acme/report").unwrap();
    let h_leaf = h_pkg.find_crate("helper_leaf").unwrap();
    let h_sum = h_pkg.find_crate("summary").unwrap();
    assert_ne!(h_pkg.archive_sha256, base_pkg.archive_sha256);
    assert_ne!(h_pkg.source_tree_sha256, base_pkg.source_tree_sha256);
    assert_ne!(h_leaf.crate_tree_sha256, base_leaf.crate_tree_sha256);
    assert_ne!(h_leaf.evidence_key_sha256, base_leaf.evidence_key_sha256);
    assert_eq!(h_sum.crate_tree_sha256, base_sum.crate_tree_sha256);
    assert_eq!(h_sum.contract_lock_sha256, base_sum.contract_lock_sha256);
    // lock --check against old lock with repacked archive detects LockDrift.
    let err_drift = lock_workspace(&ws_h, &[], &h_pack.path, &base_lock, true).unwrap_err();
    assert!(matches!(err_drift, ShedError::LockDrift { .. }), "got {:?}", err_drift);

    // Restore helper_leaf source.
    src.write("report/crates/helper_leaf/src/lib.rt", "pub fn leaf() -> u64 { 1 }\n");

    // 2. Visibility-only change (private -> public on helper_mid).
    let orig_report_toml = fs::read_to_string(src.path.join("report/Shed.toml")).unwrap();
    let vis_report_toml = orig_report_toml.replace("export = \"private\"", "export = \"public\"");
    src.write("report/Shed.toml", &vis_report_toml);
    let ws_v = load_workspace(&src.manifest()).unwrap();
    let v_pack = TempDir::new("inv-vis-pack");
    let v_rep = pack_workspace(&ws_v, &[], &v_pack.path, Some(&v_pack.path.join("Shed.lock"))).unwrap();
    let v_pkg = v_rep.lock.packages.iter().find(|p| p.id == "acme/report").unwrap();
    let base_mid = base_pkg.find_crate("helper_mid").unwrap();
    let v_mid = v_pkg.find_crate("helper_mid").unwrap();
    assert_ne!(v_pkg.manifest_sha256, base_pkg.manifest_sha256);
    assert_ne!(v_pkg.archive_sha256, base_pkg.archive_sha256);
    assert_ne!(v_mid.evidence_key_sha256, base_mid.evidence_key_sha256);
    assert_eq!(v_mid.export, CrateExportPolicy::Public);
    assert!(lock_workspace(&ws_v, &[], &v_pack.path, &base_lock, true).is_err());
    // sync --locked against old lock fails with repacked archive.
    assert!(sync_locked(&base_lock, &v_pack.path, None, true, None, None, false).is_err());
    // Restore Shed.toml.
    src.write("report/Shed.toml", &orig_report_toml);

    // 3. Missing helper: delete source_root -> pack refuses.
    let saved_leaf = fs::read_to_string(src.path.join("report/crates/helper_leaf/src/lib.rt")).unwrap();
    fs::remove_file(src.path.join("report/crates/helper_leaf/src/lib.rt")).unwrap();
    let ws_m = load_workspace(&src.manifest()).unwrap();
    let m_pack = TempDir::new("inv-miss-pack");
    let err_miss = pack_workspace(&ws_m, &[], &m_pack.path, None).unwrap_err();
    assert!(matches!(err_miss, ShedError::MissingSourceRoot { .. }), "got {:?}", err_miss);
    src.write("report/crates/helper_leaf/src/lib.rt", &saved_leaf);

    // 3b. Strip helper from packed archive -> sync --locked refuses.
    let strip_pack = TempDir::new("inv-strip-pack");
    let strip_arch_path = strip_pack.path.join(&base_pkg.archive);
    fs::create_dir_all(strip_arch_path.parent().unwrap()).unwrap();
    let orig_tar = fs::read(base_pack.path.join(&base_pkg.archive)).unwrap();
    let mut entries = parse_canonical_tar(&orig_tar, &base_pkg.archive).unwrap();
    entries.remove("crates/helper_leaf/src/lib.rt");
    let stripped_tar = build_canonical_tar(&entries, &base_pkg.archive).unwrap();
    fs::write(&strip_arch_path, &stripped_tar).unwrap();
    // Copy consumer archive too.
    let cons_pkg = base.lock.packages.iter().find(|p| p.id == "acme/consumer").unwrap();
    let cons_dst = strip_pack.path.join(&cons_pkg.archive);
    fs::create_dir_all(cons_dst.parent().unwrap()).unwrap();
    fs::copy(base_pack.path.join(&cons_pkg.archive), &cons_dst).unwrap();
    let err_strip = sync_locked(&base_lock, &strip_pack.path, None, true, None, None, false).unwrap_err();
    assert!(
        matches!(err_strip, ShedError::ArchiveDrift { .. } | ShedError::ArchiveDigestMismatch { .. }),
        "got {:?}",
        err_strip
    );

    // 5. Changed notice (1-byte edit to NOTICE).
    src.write("NOTICE", "Acme Notice v2\n");
    let ws_n = load_workspace(&src.manifest()).unwrap();
    let n_pack = TempDir::new("inv-notice-pack");
    let n_rep = pack_workspace(&ws_n, &[], &n_pack.path, Some(&n_pack.path.join("Shed.lock"))).unwrap();
    let n_pkg = n_rep.lock.packages.iter().find(|p| p.id == "acme/report").unwrap();
    assert_ne!(n_pkg.archive_sha256, base_pkg.archive_sha256);
    assert_ne!(n_pkg.source_tree_sha256, base_pkg.source_tree_sha256);
    assert_ne!(n_pkg.legal_files, base_pkg.legal_files);
    // Every crate's evidence_key_sha256 changes when NOTICE changes!
    for (bc, nc) in base_pkg.crates.iter().zip(n_pkg.crates.iter()) {
        assert_ne!(bc.evidence_key_sha256, nc.evidence_key_sha256, "crate {}", bc.name);
    }
    assert!(lock_workspace(&ws_n, &[], &n_pack.path, &base_lock, true).is_err());

    // 6. Toolchain pin change invalidates evidence_key_sha256 for every crate.
    let tc_src = TempDir::new("inv-tc-src");
    let other_commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    write_diamond_multicrate_ws(&tc_src, other_commit, BAZEL_VERSION, "Acme Notice v1\n");
    let tc_pack = TempDir::new("inv-tc-pack");
    let tc_rep = pack_workspace(&load_workspace(&tc_src.manifest()).unwrap(), &[], &tc_pack.path, None).unwrap();
    let tc_pkg = tc_rep.lock.packages.iter().find(|p| p.id == "acme/report").unwrap();
    for (bc, tc) in base_pkg.crates.iter().zip(tc_pkg.crates.iter()) {
        assert_eq!(bc.crate_tree_sha256, tc.crate_tree_sha256);
        assert_ne!(bc.evidence_key_sha256, tc.evidence_key_sha256);
    }
}

#[test]
fn altered_lock_metadata_and_tampered_approvals_are_refused() {
    let src = TempDir::new("tamper-src");
    let pack = TempDir::new("tamper-pack");
    let lockfile = pack.path.join("Shed.lock");
    write_diamond_multicrate_ws(&src, RATTLE_COMMIT, BAZEL_VERSION, "Acme Notice\n");
    let ws = load_workspace(&src.manifest()).unwrap();
    pack_workspace(&ws, &[], &pack.path, Some(&lockfile)).unwrap();
    let orig_lock = fs::read_to_string(&lockfile).unwrap();

    // Tamper 1: export policy
    let t_export = orig_lock.replacen("export = \"private\"", "export = \"public\"", 1);
    assert!(parse_source_lock_toml(&t_export, "Shed.lock").is_err());

    // Tamper 2: local deps
    let t_deps = orig_lock.replacen("deps = [\"helper_leaf\"]", "deps = [\"details\"]", 1);
    assert!(parse_source_lock_toml(&t_deps, "Shed.lock").is_err());

    // Tamper 3: physical crate_name
    let t_cname = orig_lock.replacen(
        "crate_name = \"acme_report_leaf\"",
        "crate_name = \"acme_report_other\"",
        1,
    );
    assert!(parse_source_lock_toml(&t_cname, "Shed.lock").is_err());

    // Tamper 4: evidence_key_sha256
    let t_ev = orig_lock.replacen(
        "evidence_key_sha256 = \"",
        "evidence_key_sha256 = \"0000",
        1,
    );
    // Replace only the first 4 chars after the quote so length stays 64.
    let mut t_ev_fixed = orig_lock.clone();
    if let Some(pos) = t_ev_fixed.find("evidence_key_sha256 = \"") {
        let start = pos + "evidence_key_sha256 = \"".len();
        let replacement = if &t_ev_fixed[start..start + 1] == "0" { "1" } else { "0" };
        t_ev_fixed.replace_range(start..start + 1, replacement);
    }
    assert!(parse_source_lock_toml(&t_ev, "Shed.lock").is_err());
    assert!(parse_source_lock_toml(&t_ev_fixed, "Shed.lock").is_err());

    // Tamper 5: omit NOTICE from legal_files
    let mut t_legal = orig_lock.clone();
    let notice_pos = t_legal.find("path = \"NOTICE\"").unwrap();
    let line_start = t_legal[..notice_pos].rfind("[[").unwrap();
    let line_end = t_legal[notice_pos..].find("\n\n").unwrap() + notice_pos;
    t_legal.replace_range(line_start..line_end, "");
    assert!(parse_source_lock_toml(&t_legal, "Shed.lock").is_err());

    // Tamper 6: claim contract_approved = true on an unapproved helper (and on its parent package!).
    let unapp_src = TempDir::new("tamper-unapp-src");
    let unapp_pack = TempDir::new("tamper-unapp-pack");
    let unapp_lock = unapp_pack.path.join("Shed.lock");
    unapp_src.write("LICENSE", "MIT\n");
    write_ws_root(&unapp_src, 2, &["p"], false, RATTLE_COMMIT, BAZEL_VERSION);
    unapp_src.write(
        "p/Shed.toml",
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "api"
crate_name = "acme_p_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//p/crates/api:acme_p_api"
deps = ["helper"]
contracts = { lock = "crates/api/CONTRACTS.lock", status = "locked", items = 1 }
[[crates]]
name = "helper"
crate_name = "acme_p_helper"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//p/crates/helper:acme_p_helper"
contracts = { status = "candidate-unreviewed" }
"#,
    );
    unapp_src.write("p/crates/api/src/lib.rt", "pub fn api() -> u64 { 1 }\n");
    unapp_src.write("p/crates/helper/src/lib.rt", "pub fn h() -> u64 { 2 }\n");
    write_lock(&unapp_src, "p/crates/api/CONTRACTS.lock", "acme_p_api", 1);

    let ws_u = load_workspace(&unapp_src.manifest()).unwrap();
    let rep_u = pack_workspace(&ws_u, &[], &unapp_pack.path, Some(&unapp_lock)).expect("pack unapp");
    assert_eq!(rep_u.lock.schema, 2);
    assert!(!rep_u.lock.packages[0].contract_approved);
    assert_eq!(
        rep_u.lock.packages[0].contract_status,
        ContractLockStatus::CandidateUnreviewed
    );
    assert_eq!(rep_u.unapproved_packages, vec!["acme/p"]);

    // --require-approved-contracts must refuse and name the unapproved helper!
    let err_strict = sync_locked(
        &unapp_lock,
        &unapp_pack.path,
        None,
        true,
        None,
        None,
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err_strict, ShedError::MissingRequiredContractLock { ref package_id, ref reason } if package_id == "acme/p" && reason.contains("acme/p#helper")),
        "got {:?}",
        err_strict
    );

    let u_text = fs::read_to_string(&unapp_lock).unwrap();
    // Flip package-level contract_approved = false -> true.
    let u_pkg_flip = u_text.replacen("contract_approved = false", "contract_approved = true", 1);
    assert!(parse_source_lock_toml(&u_pkg_flip, "Shed.lock").is_err());
    // Flip helper-level contract_approved = false -> true.
    let u_helper_flip = u_text.replace("contract_approved = false", "contract_approved = true");
    assert!(parse_source_lock_toml(&u_helper_flip, "Shed.lock").is_err());
}

#[test]
fn rejects_undeclared_files_symlinks_and_overlapping_base_dirs() {
    let make_base = |label: &str| -> TempDir {
        let dir = TempDir::new(label);
        dir.write("LICENSE", "MIT\n");
        write_ws_root(&dir, 2, &["p"], false, RATTLE_COMMIT, BAZEL_VERSION);
        dir.write(
            "p/Shed.toml",
            r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "api"
crate_name = "acme_p_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//p/crates/api:acme_p_api"
deps = ["helper"]
[[crates]]
name = "helper"
crate_name = "acme_p_helper"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//p/crates/helper:acme_p_helper"
"#,
        );
        dir.write("p/crates/api/src/lib.rt", "pub fn api() -> u64 { 1 }\n");
        dir.write("p/crates/helper/src/lib.rt", "pub fn h() -> u64 { 2 }\n");
        dir
    };

    // 1. Stray .rt file outside declared crate directories.
    let d1 = make_base("undef-rt");
    d1.write("p/crates/stray/src/lib.rt", "pub fn sneaky() -> u64 { 0 }\n");
    let err1 = pack_workspace(&load_workspace(&d1.manifest()).unwrap(), &[], &d1.path.join("out"), None).unwrap_err();
    assert!(matches!(err1, ShedError::UnexpectedSourceFile { .. }), "got {:?}", err1);

    // 2. Stray CONTRACTS.lock not declared by any crate.
    let d2 = make_base("undef-lock");
    write_lock(&d2, "p/crates/helper/CONTRACTS.lock", "acme_p_helper", 1);
    let err2 = pack_workspace(&load_workspace(&d2.manifest()).unwrap(), &[], &d2.path.join("out"), None).unwrap_err();
    assert!(matches!(err2, ShedError::UnexpectedSourceFile { .. }), "got {:?}", err2);

    // 3. Stray BUILD.bazel in package root or crate subdir.
    let d3 = make_base("undef-build");
    d3.write("p/BUILD.bazel", "# forbidden\n");
    let err3 = pack_workspace(&load_workspace(&d3.manifest()).unwrap(), &[], &d3.path.join("out"), None).unwrap_err();
    assert!(matches!(err3, ShedError::UnexpectedSourceFile { .. }), "got {:?}", err3);

    let d3b = make_base("undef-sub-build");
    d3b.write("p/crates/helper/BUILD.bazel", "# forbidden\n");
    let err3b = pack_workspace(&load_workspace(&d3b.manifest()).unwrap(), &[], &d3b.path.join("out"), None).unwrap_err();
    assert!(
        matches!(err3b, ShedError::UndeclaredSubpackage { .. } | ShedError::UnexpectedSourceFile { .. }),
        "got {:?}",
        err3b
    );

    // 4. Stray shell / starlark / python script.
    for stray in ["p/crates/helper/run.sh", "p/crates/helper/rules.bzl", "p/gen.py"] {
        let ds = make_base("undef-script");
        ds.write(stray, "# nope\n");
        let err = pack_workspace(&load_workspace(&ds.manifest()).unwrap(), &[], &ds.path.join("out"), None).unwrap_err();
        assert!(matches!(err, ShedError::UnexpectedSourceFile { .. }), "stray={} got {:?}", stray, err);
    }

    // 5. Symlink inside helper directory.
    #[cfg(unix)]
    {
        let d5 = make_base("undef-symlink");
        let target = d5.path.join("external.rt");
        fs::write(&target, "pub fn ext() -> u64 { 0 }\n").unwrap();
        std::os::unix::fs::symlink(&target, d5.path.join("p/crates/helper/src/ext.rt")).unwrap();
        let err5 = pack_workspace(&load_workspace(&d5.manifest()).unwrap(), &[], &d5.path.join("out"), None).unwrap_err();
        assert!(matches!(err5, ShedError::SymlinkNotAllowed { .. }), "got {:?}", err5);
    }

    // 6. Overlapping crate base_dir (crates/a/src/lib.rt vs crates/a/sub/lib.rt).
    let d6 = TempDir::new("overlap-base-dir");
    d6.write("LICENSE", "MIT\n");
    write_ws_root(&d6, 2, &["p"], false, RATTLE_COMMIT, BAZEL_VERSION);
    d6.write(
        "p/Shed.toml",
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
export = "public"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a/src:acme_a"
[[crates]]
name = "b"
crate_name = "acme_b"
kind = "pure-rattle"
source_root = "crates/a/sub/lib.rt"
bazel_target = "//p/crates/a/sub:acme_b"
"#,
    );
    d6.write("p/crates/a/src/lib.rt", "pub fn a() -> u64 { 1 }\n");
    d6.write("p/crates/a/sub/lib.rt", "pub fn b() -> u64 { 2 }\n");
    let err6 = pack_workspace(&load_workspace(&d6.manifest()).unwrap(), &[], &d6.path.join("out"), None).unwrap_err();
    assert!(matches!(err6, ShedError::OverlappingCrateRoots { .. }), "got {:?}", err6);
}

#[test]
fn flat_crate_dir_layout_packs_locks_and_replays_offline() {
    let pack = TempDir::new("flat-pack");
    let stage = TempDir::new("flat-stage");
    let lockfile = pack.path.join("Shed.lock");

    {
        let src = TempDir::new("flat-src");
        src.write("LICENSE", "MIT\n");
        write_ws_root(&src, 2, &["p"], true, RATTLE_COMMIT, BAZEL_VERSION);
        src.write(
            "p/Shed.toml",
            r#"schema = 2
[package]
id = "acme/flat"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "api"
crate_name = "acme_flat_api"
export = "public"
kind = "pure-rattle"
source_root = "api/lib.rt"
bazel_target = "//p/api:acme_flat_api"
deps = ["util"]
contracts = { lock = "api/CONTRACTS.lock", status = "locked", items = 1 }
[[crates]]
name = "util"
crate_name = "acme_flat_util"
kind = "pure-rattle"
source_root = "util/lib.rt"
bazel_target = "//p/util:acme_flat_util"
contracts = { lock = "util/CONTRACTS.lock", status = "locked", items = 1 }
"#,
        );
        src.write("p/api/lib.rt", "pub fn f() -> u64 { 1 }\n");
        src.write("p/api/specs/Api.antt", "spec api_ok {}\n");
        src.write("p/util/lib.rt", "pub fn u() -> u64 { 2 }\n");
        src.write("p/util/extra.rt", "pub fn e() -> u64 { 3 }\n");
        src.write("p/util/proofs/Util.antt", "proof util_ok {}\n");
        write_lock(&src, "p/api/CONTRACTS.lock", "acme_flat_api", 1);
        write_lock(&src, "p/util/CONTRACTS.lock", "acme_flat_util", 1);

        let ws = load_workspace(&src.manifest()).unwrap();
        let rep = pack_workspace(&ws, &[], &pack.path, Some(&lockfile)).expect("pack flat");
        assert_eq!(rep.lock.schema, 2);
        let p = &rep.lock.packages[0];
        assert!(p.files.iter().any(|f| f.path == "util/extra.rt"));
        assert!(p.files.iter().any(|f| f.path == "util/proofs/Util.antt"));
        assert!(p.files.iter().any(|f| f.path == "api/specs/Api.antt"));
    }

    sync_locked(&lockfile, &pack.path, Some(&stage.path), false, None, None, true)
        .expect("offline replay flat");
    let staged_ws = load_workspace(&stage.path.join("Shed.toml")).unwrap();
    verify_workspace(&staged_ws, &[]).expect("verify staged flat");
}

#[test]
fn v2_lock_rejects_cross_package_private_dep_and_global_crate_name_collision() {
    let src = TempDir::new("xpkg-src");
    let pack = TempDir::new("xpkg-pack");
    let lockfile = pack.path.join("Shed.lock");
    write_diamond_multicrate_ws(&src, RATTLE_COMMIT, BAZEL_VERSION, "Acme Notice\n");
    let ws = load_workspace(&src.manifest()).unwrap();
    let rep = pack_workspace(&ws, &[], &pack.path, Some(&lockfile)).unwrap();
    let mut lock = rep.lock;

    // 1. Re-point consumer's external_deps at private helper_leaf with valid recomputed evidence key.
    let tc = lock.toolchain.clone();
    let cons_idx = lock
        .packages
        .iter()
        .position(|p| p.id == "acme/consumer")
        .unwrap();
    let mut priv_lock = lock.clone();
    let cons_legal = priv_lock.packages[cons_idx].legal_files.clone();
    {
        let c = &mut priv_lock.packages[cons_idx].crates[0];
        c.external_deps = vec!["acme/report#helper_leaf".to_string()];
        c.evidence_key_sha256 = shed::lockfile::compute_crate_evidence_key_sha256(
            &c.crate_tree_sha256,
            &c.name,
            &c.crate_name,
            c.export,
            c.kind,
            c.rattle_std,
            c.const_eval,
            c.contract_lock_sha256.as_deref(),
            &c.deps,
            &c.external_deps,
            &cons_legal,
            &tc,
        );
    }
    let priv_toml = shed::lockfile::render_source_lock_toml(&priv_lock).unwrap();
    let err_priv = parse_source_lock_toml(&priv_toml, "Shed.lock").unwrap_err();
    assert!(
        matches!(err_priv, ShedError::PrivateCrateDependency { .. }),
        "got {:?}",
        err_priv
    );

    // 2. Duplicate physical crate_name between consumer and report's private helper_leaf!
    {
        let c = &mut lock.packages[cons_idx].crates[0];
        c.crate_name = "acme_report_leaf".to_string();
        c.bazel_target = "//consumer:acme_report_leaf".to_string();
        c.evidence_key_sha256 = shed::lockfile::compute_crate_evidence_key_sha256(
            &c.crate_tree_sha256,
            &c.name,
            &c.crate_name,
            c.export,
            c.kind,
            c.rattle_std,
            c.const_eval,
            c.contract_lock_sha256.as_deref(),
            &c.deps,
            &c.external_deps,
            &cons_legal,
            &tc,
        );
    }
    let dup_toml = shed::lockfile::render_source_lock_toml(&lock).unwrap();
    let err_dup = parse_source_lock_toml(&dup_toml, "Shed.lock").unwrap_err();
    assert!(
        matches!(err_dup, ShedError::DuplicateCrateName { .. }),
        "got {:?}",
        err_dup
    );
}

#[test]
fn forged_v2_lock_and_archive_smuggling_undeclared_or_rs_file_is_refused() {
    let src = TempDir::new("smuggle-src");
    let base_pack = TempDir::new("smuggle-base");
    let base_lock = base_pack.path.join("Shed.lock");
    write_diamond_multicrate_ws(&src, RATTLE_COMMIT, BAZEL_VERSION, "Acme Notice\n");
    let ws = load_workspace(&src.manifest()).unwrap();
    let base = pack_workspace(&ws, &[], &base_pack.path, Some(&base_lock)).unwrap();

    let forge_and_sync = |label: &str, extra_path: &str, extra_bytes: &[u8]| {
        let forged_pack = TempDir::new(label);
        let mut lock = base.lock.clone();
        for pkg in &lock.packages {
            if pkg.id != "acme/report" {
                let dst = forged_pack.path.join(&pkg.archive);
                fs::create_dir_all(dst.parent().unwrap()).unwrap();
                fs::copy(base_pack.path.join(&pkg.archive), &dst).unwrap();
            }
        }
        let report_pkg = lock
            .packages
            .iter_mut()
            .find(|p| p.id == "acme/report")
            .unwrap();
        let orig_tar = fs::read(base_pack.path.join(&report_pkg.archive)).unwrap();
        let mut entries = parse_canonical_tar(&orig_tar, &report_pkg.archive).unwrap();
        entries.insert(extra_path.to_string(), extra_bytes.to_vec());
        let forged_tar = build_canonical_tar(&entries, &report_pkg.archive).unwrap();
        let forged_arch_path = forged_pack.path.join(&report_pkg.archive);
        fs::create_dir_all(forged_arch_path.parent().unwrap()).unwrap();
        fs::write(&forged_arch_path, &forged_tar).unwrap();

        report_pkg.archive_bytes = forged_tar.len() as u64;
        report_pkg.archive_sha256 = sha256_hex(&forged_tar);
        report_pkg.files.push(shed::lockfile::LockedFileEntry {
            path: extra_path.to_string(),
            bytes: extra_bytes.len() as u64,
            sha256: sha256_hex(extra_bytes),
        });
        report_pkg.files.sort_by(|a, b| a.path.cmp(&b.path));
        report_pkg.file_count = report_pkg.files.len() as u64;
        report_pkg.source_tree_sha256 =
            shed::lockfile::compute_source_tree_sha256(&report_pkg.files);

        let forged_lock = forged_pack.path.join("Shed.lock");
        let toml = shed::lockfile::render_source_lock_toml(&lock).unwrap();
        fs::write(&forged_lock, toml).unwrap();

        let err = sync_locked(
            &forged_lock,
            &forged_pack.path,
            None,
            true,
            Some(RATTLE_COMMIT),
            Some(BAZEL_VERSION),
            true,
        )
        .unwrap_err();
        err
    };

    // 1. Forged v2 lock+archive smuggling an undeclared .rt file.
    let err_rt = forge_and_sync("smuggle-rt", "crates/stray/evil.rt", b"pub fn evil() -> u64 { 0 }\n");
    assert!(
        matches!(err_rt, ShedError::InvalidLockfile { ref message, .. } if message.contains("crates/stray/evil.rt")),
        "expected undeclared file refusal, got {:?}",
        err_rt
    );

    // 2. Forged v2 lock+archive smuggling a .rs file inside a pure-rattle crate.
    let err_rs = forge_and_sync(
        "smuggle-rs",
        "crates/helper_leaf/src/evil.rs",
        b"pub fn evil() {}\n",
    );
    assert!(
        matches!(
            err_rs,
            ShedError::InvalidLockfile { .. } | ShedError::ArchiveDrift { .. }
        ),
        "expected .rs smuggling refusal, got {:?}",
        err_rs
    );
}
