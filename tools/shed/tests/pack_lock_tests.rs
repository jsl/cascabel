use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::archive::parse_canonical_tar;
use shed::error::ShedError;
use shed::graph::build_plan;
use shed::lockfile::parse_source_lock_toml;
use shed::manifest::{load_workspace, ContractLockStatus};
use shed::pack::{lock_workspace, pack_workspace, sync_locked};
use shed::verify::verify_workspace;

const PINNED_RATTLE_COMMIT: &str = "3237c1496bb7566637d2bacf51c67d8c984d4e56";
const PINNED_BAZEL_VERSION: &str = "9.3.1";

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "shed-m1-test-{}-{}-{}",
            label,
            std::process::id(),
            seq
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp dir under TMPDIR");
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

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("tools/")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn sample_lock(crate_name: &str, item_count: usize) -> String {
    let mut s = format!(
        "# contracts-lock 1\n# crate {}\ncrate\tallows\tnone\n",
        crate_name
    );
    for idx in 0..item_count {
        s.push_str(&format!(
            "item\tfn_{}\t0123456789abcdef\town=0123456789abcdef\tcites=\n",
            idx
        ));
    }
    s
}

fn write_minimal_workspace(dir: &TempDir) {
    dir.write("LICENSE", "Fixture license");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"mini\"\nmembers = [\"civil\", \"pdf\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "civil/Shed.toml",
        "schema = 1\n\n[package]\nid = \"acme/civil\"\ncrate_name = \"acme_civil\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//civil:acme_civil\"\nrattle_std = true\nexclude = [\"shell\", \"tz\"]\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"candidate-unreviewed\"\n\n[dependencies]\n",
    );
    dir.write("civil/src/lib.rt", "pub fn day() -> u32 { 1 }\n");
    dir.write("civil/specs/Lib.antt", "spec day_ok {}\n");
    dir.write("civil/proofs/Lib.antt", "proof day_ok {}\n");
    dir.write("civil/shell/BUILD.bazel", "# excluded shell\n");
    dir.write("civil/shell/src/lib.rs", "// excluded rust shell\n");
    dir.write("civil/tz/BUILD.bazel", "# excluded tz subpackage\n");
    dir.write("civil/tz/src/lib.rt", "// excluded tz\n");
    dir.write("civil/BUILD.bazel", "# monorepo bazel file not packed\n");
    dir.write("civil/check-with-rattle.sh", "#!/usr/bin/env bash\n");

    dir.write(
        "pdf/Shed.toml",
        "schema = 1\n\n[package]\nid = \"acme/pdf\"\ncrate_name = \"acme_pdf\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pdf:acme_pdf\"\nrattle_std = true\nexclude = [\"tests\"]\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 2\n\n[dependencies]\n\"acme/civil\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );
    dir.write("pdf/src/lib.rt", "pub fn render() -> u32 { 2 }\n");
    dir.write("pdf/specs/Lib.antt", "spec render_ok {}\n");
    dir.write("pdf/proofs/Lib.antt", "proof render_ok {}\n");
    dir.write("pdf/CONTRACTS.lock", &sample_lock("acme_pdf", 2));
    dir.write("pdf/tests/self_check.rs", "// excluded test\n");
}

#[test]
fn cascabel_pilot_pack_is_deterministic_and_excludes_shells() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).expect("load Cascabel workspace");

    let out_a = TempDir::new("pilot-pack-a");
    let out_b = TempDir::new("pilot-pack-b");
    let lock_a = out_a.path.join("Shed.lock");
    let lock_b = out_b.path.join("Shed.lock");

    let rep_a = pack_workspace(&ws, &[], &out_a.path, Some(&lock_a)).expect("pack A");
    let rep_b = pack_workspace(&ws, &[], &out_b.path, Some(&lock_b)).expect("pack B");

    assert_eq!(rep_a.lock, rep_b.lock);
    assert!(rep_a.staging_only);
    assert_eq!(rep_a.proof_verdict, "not-run");
    assert!(!rep_a.authorizes_publish);
    assert!(!rep_a.claims_verified);
    assert!(!rep_a.signed);
    assert_eq!(rep_a.unapproved_packages, vec!["shed/civil"]);

    // Lockfiles must be byte-for-byte identical.
    let lock_bytes_a = fs::read(&lock_a).expect("read lock A");
    let lock_bytes_b = fs::read(&lock_b).expect("read lock B");
    assert_eq!(lock_bytes_a, lock_bytes_b);

    let ids: Vec<&str> = rep_a.lock.packages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "shed/civil",
            "shed/csv",
            "shed/json",
            "shed/money",
            "shed/pdf",
            "shed/ws",
            "shed/xlsx",
        ]
    );

    // Every archive must be byte-for-byte identical across runs, include real source sets,
    // and strictly exclude shells, tests, examples, broken fixtures, scripts, and BUILD.bazel.
    for pkg in &rep_a.lock.packages {
        let bytes_a = fs::read(out_a.path.join(&pkg.archive)).expect("read archive A");
        let bytes_b = fs::read(out_b.path.join(&pkg.archive)).expect("read archive B");
        assert_eq!(bytes_a, bytes_b, "non-deterministic archive for {}", pkg.id);

        let entries = parse_canonical_tar(&bytes_a, &pkg.archive).expect("parse canonical tar");
        assert!(entries.contains_key("Shed.toml"));
        for name in ["LICENSE-APACHE", "LICENSE-MIT"] {
            assert_eq!(entries.get(name), Some(&fs::read(repo_root().join(name)).unwrap()));
        }
        assert!(entries.contains_key("src/lib.rt"));

        for path in entries.keys() {
            assert!(
                !path.starts_with("tz/")
                    && !path.starts_with("shell/")
                    && !path.starts_with("decl/")
                    && !path.starts_with("lists/")
                    && !path.starts_with("tests/")
                    && !path.starts_with("examples/")
                    && !path.starts_with("broken/")
                    && !path.starts_with("scripts/")
                    && path != "BUILD.bazel"
                    && !path.ends_with(".rs")
                    && !path.ends_with(".sh")
                    && path != "status.json"
                    && path != "planted.json",
                "unexpected excluded/shell/non-crate path '{}' in {}",
                path,
                pkg.id
            );
        }
    }

    // Check real file counts and contract approval status on each pilot package.
    let civil = rep_a.lock.packages.iter().find(|p| p.id == "shed/civil").unwrap();
    assert_eq!(civil.file_count, 16);
    assert_eq!(civil.contract_status, ContractLockStatus::CandidateUnreviewed);
    assert!(!civil.contract_approved);
    assert_eq!(civil.review_state, "unapproved-candidate");
    assert!(civil.contract_lock_sha256.is_none());
    assert!(civil.files.iter().all(|f| f.path != "CONTRACTS.lock"));
    assert!(civil.files.iter().any(|f| f.path == "src/date.rt"));
    assert!(civil.files.iter().any(|f| f.path == "specs/Calendar.antt"));
    assert!(civil.files.iter().any(|f| f.path == "proofs/Civil.antt"));

    let money = rep_a.lock.packages.iter().find(|p| p.id == "shed/money").unwrap();
    assert_eq!(money.file_count, 21);
    assert_eq!(money.contract_status, ContractLockStatus::Locked);
    assert!(money.contract_approved);
    assert_eq!(money.contract_items, Some(122));
    assert!(money.contract_lock_sha256.is_some());
    assert!(money.files.iter().any(|f| f.path == "CONTRACTS.lock"));
    assert!(money.files.iter().any(|f| f.path == "src/decimal.rt"));

    let pdf = rep_a.lock.packages.iter().find(|p| p.id == "shed/pdf").unwrap();
    assert_eq!(pdf.file_count, 17);
    assert_eq!(pdf.contract_status, ContractLockStatus::Locked);
    assert!(pdf.contract_approved);
    assert_eq!(pdf.contract_items, Some(142));
    assert!(pdf.files.iter().any(|f| f.path == "NOTICE"));
    assert!(pdf.files.iter().any(|f| f.path == "src/write.rt"));

    let xlsx = rep_a.lock.packages.iter().find(|p| p.id == "shed/xlsx").unwrap();
    assert_eq!(xlsx.file_count, 16);
    assert_eq!(xlsx.contract_status, ContractLockStatus::Locked);
    assert!(xlsx.contract_approved);
    assert_eq!(xlsx.contract_items, Some(74));
    assert!(xlsx.files.iter().any(|f| f.path == "src/zip.rt"));
}

#[test]
fn cascabel_pilot_lock_check_and_locked_replay_separate_staging_from_verify() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).expect("load workspace");
    let pack_dir = TempDir::new("pilot-replay-pack");
    let stage_dir = TempDir::new("pilot-replay-stage");
    let lockfile = pack_dir.path.join("Shed.lock");

    // Two-step pack then lock, then lock --check.
    let _ = pack_workspace(&ws, &[], &pack_dir.path, None).expect("pack");
    let lock_rep =
        lock_workspace(&ws, &[], &pack_dir.path, &lockfile, false).expect("write lockfile");
    assert!(!lock_rep.checked_only);
    let check_rep =
        lock_workspace(&ws, &[], &pack_dir.path, &lockfile, true).expect("lock --check");
    assert!(check_rep.checked_only);
    assert_eq!(check_rep.unapproved_packages, vec!["shed/civil"]);

    // Offline locked check (no stage dir yet).
    let check_archives_only = sync_locked(
        &lockfile,
        &pack_dir.path,
        None,
        true,
        Some(PINNED_RATTLE_COMMIT),
        Some(PINNED_BAZEL_VERSION),
        false,
    )
    .expect("sync --locked --check without stage dir");
    assert_eq!(check_archives_only.mode, "check");
    assert!(check_archives_only.expected_rattle_checked);
    assert!(check_archives_only.expected_bazel_checked);

    // Refuses when --require-approved-contracts is enabled because civil is unreviewed.
    let strict_err = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        Some(PINNED_RATTLE_COMMIT),
        Some(PINNED_BAZEL_VERSION),
        true,
    )
    .expect_err("strict sync must refuse unapproved civil");
    assert!(matches!(
        strict_err,
        ShedError::MissingRequiredContractLock { ref package_id, .. } if package_id == "shed/civil"
    ));

    // Local staging succeeds separately from verify and records civil as unapproved.
    let stage_rep = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        Some(PINNED_RATTLE_COMMIT),
        Some(PINNED_BAZEL_VERSION),
        false,
    )
    .expect("sync --locked stage");
    assert_eq!(stage_rep.mode, "stage");
    assert!(stage_rep.staging_only);
    assert_eq!(stage_rep.unapproved_packages, vec!["shed/civil"]);

    // Verify staged directory matches lockfile and archives byte-for-byte.
    let check_staged = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        true,
        Some(PINNED_RATTLE_COMMIT),
        Some(PINNED_BAZEL_VERSION),
        false,
    )
    .expect("sync --locked --check staged");
    assert_eq!(check_staged.mode, "check");

    // Load staged workspace completely independently of the source monorepo.
    let staged_ws =
        load_workspace(&stage_dir.path.join("Shed.toml")).expect("load staged workspace");
    let plan = build_plan(
        &staged_ws,
        &["shed/pdf".to_string(), "shed/xlsx".to_string()],
    )
    .expect("plan pdf + xlsx from staged workspace");
    let ids: Vec<&str> = plan.packages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "shed/civil",
            "shed/money",
            "shed/pdf",
            "shed/xlsx",
        ]
    );

    // Verify passes on locked money...
    let money_rep = verify_workspace(&staged_ws, &["shed/money".to_string()])
        .expect("verify staged money");
    assert_eq!(
        money_rep
            .contract_locks_checked
            .get("shed/money")
            .unwrap()
            .items,
        122
    );

    // ...and explicitly fails on civil / pdf / xlsx / full workspace.
    for roots in [
        vec![],
        vec!["shed/civil".to_string()],
        vec!["shed/pdf".to_string()],
        vec!["shed/xlsx".to_string()],
    ] {
        let err = verify_workspace(&staged_ws, &roots)
            .expect_err("verify on staged workspace must refuse unapproved civil");
        assert!(matches!(
            err,
            ShedError::MissingRequiredContractLock { ref package_id, .. } if package_id == "shed/civil"
        ));
    }
}

#[test]
fn offline_replay_works_after_source_workspace_is_removed() {
    let pack_dir = TempDir::new("orphan-pack");
    let stage_dir = TempDir::new("orphan-stage");
    let lockfile = pack_dir.path.join("Shed.lock");

    {
        let src_ws_dir = TempDir::new("ephemeral-src");
        write_minimal_workspace(&src_ws_dir);
        let ws = load_workspace(&src_ws_dir.manifest()).expect("load minimal workspace");
        let _ = pack_workspace(&ws, &[], &pack_dir.path, Some(&lockfile)).expect("pack & lock");
        // src_ws_dir drops and deletes the entire source workspace here!
    }

    // Replay purely from pack_dir + lockfile with original source workspace gone.
    let rep = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        Some(PINNED_RATTLE_COMMIT),
        Some(PINNED_BAZEL_VERSION),
        false,
    )
    .expect("offline replay without source workspace");
    assert_eq!(rep.unapproved_packages, vec!["acme/civil"]);

    // Verify shells were excluded in replayed tree.
    let civil_stage = stage_dir.path.join("packages/acme/civil/0.1.0");
    assert!(civil_stage.join("src/lib.rt").is_file());
    assert!(civil_stage.join("specs/Lib.antt").is_file());
    assert!(civil_stage.join("proofs/Lib.antt").is_file());
    assert!(!civil_stage.join("shell").exists());
    assert!(!civil_stage.join("tz").exists());
    assert!(!civil_stage.join("BUILD.bazel").exists());
    assert!(!civil_stage.join("check-with-rattle.sh").exists());

    let staged_ws = load_workspace(&stage_dir.path.join("Shed.toml")).expect("load staged");
    let plan = build_plan(&staged_ws, &[]).expect("plan staged");
    assert_eq!(plan.packages.len(), 2);
}

#[test]
fn rejects_source_drift_archive_tampering_and_lockfile_tampering() {
    let ws_dir = TempDir::new("drift-ws");
    write_minimal_workspace(&ws_dir);
    let pack_dir = TempDir::new("drift-pack");
    let lockfile = pack_dir.path.join("Shed.lock");

    let ws = load_workspace(&ws_dir.manifest()).expect("load ws");
    let rep = pack_workspace(&ws, &[], &pack_dir.path, Some(&lockfile)).expect("pack");

    // 1. Source file drift detected by lock --check (archive on disk no longer matches source).
    ws_dir.write("civil/src/lib.rt", "pub fn day() -> u32 { 99 }\n");
    let ws2 = load_workspace(&ws_dir.manifest()).expect("reload ws");
    let err = lock_workspace(&ws2, &[], &pack_dir.path, &lockfile, true)
        .expect_err("source drift must fail lock --check");
    assert!(matches!(err, ShedError::ArchiveDigestMismatch { .. }));

    // 2. Re-pack updated sources without updating lockfile -> lock --check detects LockDrift.
    let _ = pack_workspace(&ws2, &[], &pack_dir.path, None).expect("repack");
    let err = lock_workspace(&ws2, &[], &pack_dir.path, &lockfile, true)
        .expect_err("lockfile drift must fail lock --check");
    assert!(matches!(err, ShedError::LockDrift { .. }));

    // Update lockfile back to consistent state for archive tampering checks.
    let _ = lock_workspace(&ws2, &[], &pack_dir.path, &lockfile, false).expect("relock");

    // 3. Flip 1 byte in packed archive -> sync --locked detects ArchiveDigestMismatch.
    let civil_archive = pack_dir.path.join(&rep.lock.packages[0].archive);
    let orig_bytes = fs::read(&civil_archive).expect("read archive");
    let mut tampered = orig_bytes.clone();
    tampered[600] ^= 0x01;
    fs::write(&civil_archive, &tampered).expect("write tampered archive");
    let err = sync_locked(&lockfile, &pack_dir.path, None, true, None, None, false)
        .expect_err("tampered archive must fail sync");
    assert!(matches!(err, ShedError::ArchiveDigestMismatch { .. }));

    // Restore valid archive.
    fs::write(&civil_archive, &orig_bytes).expect("restore archive");

    // 4. Toolchain drift rejected by sync --locked.
    let err = sync_locked(
        &lockfile,
        &pack_dir.path,
        None,
        true,
        Some("0000000000000000000000000000000000000000"),
        None,
        false,
    )
    .expect_err("rattle drift must fail sync");
    assert!(matches!(
        err,
        ShedError::ToolchainMismatch {
            field: "rattle_commit",
            ..
        }
    ));

    // 5. Tampered lockfile claiming claims_verified = true or approving unreviewed civil is rejected.
    let lock_text = fs::read_to_string(&lockfile).expect("read lockfile");
    let forged_verified = lock_text.replace("claims_verified = false", "claims_verified = true");
    assert!(matches!(
        parse_source_lock_toml(&forged_verified, "Shed.lock"),
        Err(ShedError::InvalidLockfile { .. })
    ));

    let forged_approved = lock_text.replacen("contract_approved = false", "contract_approved = true", 1);
    assert!(matches!(
        parse_source_lock_toml(&forged_approved, "Shed.lock"),
        Err(ShedError::InvalidLockfile { .. })
    ));

    let unknown_key_lock = format!("extra_unknown = 123\n{}", lock_text);
    assert!(matches!(
        parse_source_lock_toml(&unknown_key_lock, "Shed.lock"),
        Err(ShedError::UnknownKey { ref key, .. }) if key == "extra_unknown"
    ));
}

#[test]
fn rejects_stage_drift_dirty_stage_dir_and_overlapping_paths() {
    let ws_dir = TempDir::new("stage-drift-ws");
    write_minimal_workspace(&ws_dir);
    let pack_dir = TempDir::new("stage-drift-pack");
    let stage_dir = TempDir::new("stage-drift-stage");
    let lockfile = pack_dir.path.join("Shed.lock");

    let ws = load_workspace(&ws_dir.manifest()).expect("load ws");
    let _ = pack_workspace(&ws, &[], &pack_dir.path, Some(&lockfile)).expect("pack");

    // Overlapping stage_dir inside pack_dir is refused.
    let nested_stage = pack_dir.path.join("nested-stage");
    let err = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&nested_stage),
        false,
        None,
        None,
        false,
    )
    .expect_err("overlapping stage_dir must fail");
    assert!(matches!(err, ShedError::AmbiguousStageDir { .. }));

    // Stage cleanly first.
    let _ = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        None,
        None,
        false,
    )
    .expect("initial stage");

    // Re-staging into non-empty dir fails.
    let err = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        None,
        None,
        false,
    )
    .expect_err("dirty stage_dir must fail");
    assert!(matches!(err, ShedError::AmbiguousStageDir { .. }));

    // Post-stage file edit detected by sync --locked --check.
    let staged_rt = stage_dir.path.join("packages/acme/civil/0.1.0/src/lib.rt");
    fs::write(&staged_rt, "pub fn day() -> u32 { 42 }\n").expect("mutate staged file");
    let err = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        true,
        None,
        None,
        false,
    )
    .expect_err("mutated staged file must fail check");
    assert!(matches!(err, ShedError::StageDrift { .. }));

    // Start again in a fresh directory.
    let stage_dir = TempDir::new("fresh-stage");
    let _ = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        false,
        None,
        None,
        false,
    )
    .expect("clean re-stage");

    // Stray untracked file (e.g. forged CONTRACTS.lock in civil) detected by check.
    let stray = stage_dir
        .path
        .join("packages/acme/civil/0.1.0/CONTRACTS.lock");
    fs::write(&stray, sample_lock("acme_civil", 1)).expect("write stray lock");
    let err = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        true,
        None,
        None,
        false,
    )
    .expect_err("stray file in stage dir must fail check");
    assert!(matches!(err, ShedError::StageDrift { .. }));
    fs::remove_file(&stray).expect("remove stray");

    // Weakening policy in staged Shed.toml detected by check.
    let staged_root = stage_dir.path.join("Shed.toml");
    let orig_root = fs::read_to_string(&staged_root).expect("read staged Shed.toml");
    fs::write(
        &staged_root,
        orig_root.replace("require_contract_locks = true", "require_contract_locks = false"),
    )
    .expect("weaken staged policy");
    let err = sync_locked(
        &lockfile,
        &pack_dir.path,
        Some(&stage_dir.path),
        true,
        None,
        None,
        false,
    )
    .expect_err("weakened staged Shed.toml must fail check");
    assert!(matches!(err, ShedError::StageDrift { .. }));
}

#[test]
fn rejects_undeclared_shells_unexpected_files_stray_locks_and_ambiguous_archives() {
    // 1. Undeclared shell/subpackage directory containing BUILD.bazel.
    let ws1 = TempDir::new("undeclared-shell");
    write_minimal_workspace(&ws1);
    ws1.write("pdf/extra_shell/BUILD.bazel", "# undeclared shell\n");
    let out1 = TempDir::new("undeclared-shell-out");
    let loaded1 = load_workspace(&ws1.manifest()).expect("load ws1");
    let err = pack_workspace(&loaded1, &[], &out1.path, None)
        .expect_err("undeclared subpackage must fail pack");
    assert!(matches!(
        err,
        ShedError::UndeclaredSubpackage { ref package_id, ref subpackage }
            if package_id == "acme/pdf" && subpackage == "extra_shell"
    ));

    // 2. Unexpected .rs file inside src/ of a pure-rattle package.
    let ws2 = TempDir::new("unexpected-rs");
    write_minimal_workspace(&ws2);
    ws2.write("civil/src/escape_shell.rs", "pub fn leak() {}\n");
    let out2 = TempDir::new("unexpected-rs-out");
    let loaded2 = load_workspace(&ws2.manifest()).expect("load ws2");
    let err = pack_workspace(&loaded2, &[], &out2.path, None)
        .expect_err("non-.rt file in src/ must fail pack");
    assert!(matches!(err, ShedError::UnexpectedSourceFile { .. }));

    // 3. Stray CONTRACTS.lock on disk while contracts.status = "candidate-unreviewed".
    let ws3 = TempDir::new("stray-lock");
    write_minimal_workspace(&ws3);
    ws3.write("civil/CONTRACTS.lock", &sample_lock("acme_civil", 1));
    let out3 = TempDir::new("stray-lock-out");
    let loaded3 = load_workspace(&ws3.manifest()).expect("load ws3");
    let err = pack_workspace(&loaded3, &[], &out3.path, None)
        .expect_err("stray CONTRACTS.lock for unreviewed package must fail pack");
    assert!(matches!(err, ShedError::UnexpectedSourceFile { .. }));

    // 4. Ambiguous sibling file in archive version directory.
    let ws4 = TempDir::new("ambig-arch");
    write_minimal_workspace(&ws4);
    let out4 = TempDir::new("ambig-arch-out");
    let lock4 = out4.path.join("Shed.lock");
    let loaded4 = load_workspace(&ws4.manifest()).expect("load ws4");
    let _ = pack_workspace(&loaded4, &[], &out4.path, Some(&lock4)).expect("pack ws4");
    fs::write(
        out4.path.join("archives/acme/civil/0.1.0/other.shed.tar"),
        b"ambiguous",
    )
    .expect("write sibling");
    let err = sync_locked(&lock4, &out4.path, None, true, None, None, false)
        .expect_err("ambiguous sibling archive must fail");
    assert!(matches!(err, ShedError::AmbiguousArchiveDir { .. }));
}

#[cfg(unix)]
#[test]
fn rejects_symlink_inside_packed_sources() {
    use std::os::unix::fs::symlink;

    let ws_dir = TempDir::new("sym-src");
    write_minimal_workspace(&ws_dir);
    symlink(
        ws_dir.path.join("civil/src/lib.rt"),
        ws_dir.path.join("civil/src/alias.rt"),
    )
    .expect("create symlink");
    let out = TempDir::new("sym-src-out");
    let ws = load_workspace(&ws_dir.manifest()).expect("load ws");
    let err = pack_workspace(&ws, &[], &out.path, None).expect_err("symlink in src must fail");
    assert!(matches!(err, ShedError::SymlinkNotAllowed { .. }));
}

#[test]
fn cli_binary_m1_pack_lock_sync_and_verify_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_shed");
    let manifest = repo_root().join("Shed.toml");
    let scratch = TempDir::new("cli-m1-e2e");
    let pack_dir = scratch.path.join("pack");
    let lockfile = pack_dir.join("Shed.lock");
    let stage_dir = scratch.path.join("stage");
    let isolated_cwd = scratch.path.join("isolated-cwd");
    fs::create_dir_all(&isolated_cwd).expect("create isolated cwd");

    // 1. Pack + Lock JSON output.
    let pack_out = Command::new(bin)
        .args([
            "pack",
            "--manifest-path",
            manifest.to_str().unwrap(),
            "--out-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("run shed pack");
    assert!(
        pack_out.status.success(),
        "pack stderr: {}",
        String::from_utf8_lossy(&pack_out.stderr)
    );
    let pack_stdout = String::from_utf8(pack_out.stdout).unwrap();
    assert!(pack_stdout.contains("\"staging_only\": true"));
    assert!(pack_stdout.contains("\"claims_verified\": false"));
    assert!(pack_stdout.contains("\"unapproved_packages\": [\"shed/civil\"]"));

    // 2. Lock --check passes.
    let lock_chk = Command::new(bin)
        .args([
            "lock",
            "--check",
            "--manifest-path",
            manifest.to_str().unwrap(),
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--format",
            "toml",
        ])
        .output()
        .expect("run shed lock --check");
    assert!(
        lock_chk.status.success(),
        "lock --check stderr: {}",
        String::from_utf8_lossy(&lock_chk.stderr)
    );

    // 3. Sync without --locked fails with exit code 2.
    let unlocked = Command::new(bin)
        .current_dir(&isolated_cwd)
        .args([
            "sync",
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--stage-dir",
            stage_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run unlocked sync");
    assert_eq!(unlocked.status.code(), Some(2));

    // 4. Sync --locked --require-approved-contracts refuses shed/civil.
    let strict_sync = Command::new(bin)
        .current_dir(&isolated_cwd)
        .args([
            "sync",
            "--locked",
            "--require-approved-contracts",
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--stage-dir",
            stage_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run strict sync");
    assert_eq!(strict_sync.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&strict_sync.stderr).contains("shed/civil"));

    // 5. Sync --locked from isolated cwd stages cleanly.
    let sync_stage = Command::new(bin)
        .current_dir(&isolated_cwd)
        .args([
            "sync",
            "--locked",
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--stage-dir",
            stage_dir.to_str().unwrap(),
            "--expected-rattle",
            PINNED_RATTLE_COMMIT,
            "--expected-bazel",
            PINNED_BAZEL_VERSION,
            "--format",
            "json",
        ])
        .output()
        .expect("run sync --locked");
    assert!(
        sync_stage.status.success(),
        "sync stderr: {}",
        String::from_utf8_lossy(&sync_stage.stderr)
    );

    // 6. Sync --locked --check passes from isolated cwd.
    let sync_chk = Command::new(bin)
        .current_dir(&isolated_cwd)
        .args([
            "sync",
            "--locked",
            "--check",
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--stage-dir",
            stage_dir.to_str().unwrap(),
            "--expected-rattle",
            PINNED_RATTLE_COMMIT,
            "--expected-bazel",
            PINNED_BAZEL_VERSION,
        ])
        .output()
        .expect("run sync --locked --check");
    assert!(
        sync_chk.status.success(),
        "sync --check stderr: {}",
        String::from_utf8_lossy(&sync_chk.stderr)
    );

    // 7. Verify against staged manifest passes money and fails civil.
    let staged_manifest = stage_dir.join("Shed.toml");
    let verify_money = Command::new(bin)
        .current_dir(&isolated_cwd)
        .args([
            "verify",
            "--manifest-path",
            staged_manifest.to_str().unwrap(),
            "--root",
            "shed/money",
        ])
        .output()
        .expect("verify staged money");
    assert!(verify_money.status.success());

    let verify_all = Command::new(bin)
        .current_dir(&isolated_cwd)
        .args([
            "verify",
            "--manifest-path",
            staged_manifest.to_str().unwrap(),
        ])
        .output()
        .expect("verify staged all");
    assert_eq!(verify_all.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&verify_all.stderr).contains("shed/civil"));
}

#[test]
fn replay_requires_the_exact_dependency_version_in_the_packed_manifest() {
    let src = TempDir::new("version-src");
    let out = TempDir::new("version-pack");
    write_minimal_workspace(&src);
    let ws = load_workspace(&src.manifest()).unwrap();
    let mut graph = pack_workspace(&ws, &[], &out.path, None).unwrap().lock;
    let civil = src.path.join("civil/Shed.toml");
    let next = fs::read_to_string(&civil).unwrap().replace("0.1.0", "0.2.0");
    fs::write(civil, next).unwrap();
    let updated = load_workspace(&src.manifest()).unwrap();
    let newer = pack_workspace(&updated, &["acme/civil".into()], &out.path, None).unwrap();
    graph.packages[0] = newer.lock.packages[0].clone();
    let lock = out.path.join("Shed.lock");
    fs::write(&lock, shed::lockfile::render_source_lock_toml(&graph).unwrap()).unwrap();
    let err = sync_locked(&lock, &out.path, None, true, None, None, false).unwrap_err();
    assert!(matches!(err, ShedError::ArchiveDrift { .. }), "{err}");
}

#[test]
fn standalone_package_replays_as_a_member_without_granting_approval() {
    let src = TempDir::new("standalone");
    src.write("LICENSE", "Fixture license");
    src.write("src/lib.rt", "pub fn answer() -> i32 { 42 }\n");
    src.write("Shed.toml", &format!(r#"schema = 1
[package]
id = "author/answer"
crate_name = "answer"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//:answer"
[contracts]
status = "candidate-unreviewed"
[toolchain]
rattle_commit = "{PINNED_RATTLE_COMMIT}"
bazel_version = "{PINNED_BAZEL_VERSION}"
[policy]
require_contract_locks = true
allowed_kinds = ["pure-rattle"]
"#));
    let ws = load_workspace(&src.manifest()).unwrap();
    let pack = TempDir::new("standalone-pack");
    let lock = pack.path.join("Shed.lock");
    let stage = TempDir::new("standalone-stage");
    let dest = stage.path.join("replay");
    pack_workspace(&ws, &[], &pack.path, Some(&lock)).unwrap();
    sync_locked(&lock, &pack.path, Some(&dest), false, None, None, false).unwrap();
    sync_locked(&lock, &pack.path, Some(&dest), true, None, None, false).unwrap();
    let replay = load_workspace(&dest).unwrap();
    assert!(replay.policy.require_contract_locks);
    assert_eq!(replay.toolchain.rattle_commit, PINNED_RATTLE_COMMIT);
    assert!(verify_workspace(&replay, &[]).is_err());
    let err = sync_locked(&lock, &pack.path, Some(&dest), true, None, None, true).unwrap_err();
    assert!(matches!(err, ShedError::MissingRequiredContractLock { .. }), "{err}");
}

fn compact_fixture(dir: &str) -> TempDir {
    let src = TempDir::new("compact");
    src.write("LICENSE", "Fixture license");
    src.write(".bazelversion", "9.3.1\n");
    src.write(
        "MODULE.bazel",
        "# An override in a comment is not a pin\nbazel_dep(name='rattle')",
    );
    src.write(
        "Shed.toml",
        &format!(
            r#"[package]
id = "author/answer"
version = "0.1.0"
license = "MIT"
bazel_target = "//{dir}:answer"
"#
        ),
    );
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    src.write(
        &format!("{prefix}src/lib.rt"),
        "pub fn answer() -> i32 { 42 }",
    );
    src.write(
        &format!("{prefix}BUILD.bazel"),
        r#"load("@rattle//bazel:rules.bzl", "rattle_library")
rattle_library(name="answer", visibility=["//visibility:public"])"#,
    );
    src
}

#[test]
fn compact_candidates_replay_without_build_files_or_approval() {
    for dir in ["", "packages/answer"] {
        let src = compact_fixture(dir);
        if !dir.is_empty() {
            src.write(
                "packages/answer/BUILD.bazel",
                r#"load("@rattle//bazel:rules.bzl", "rattle_library", "rattle_test")
rattle_library(name='answer', deps=['@rattle//library/std',],)
rattle_test(name="answer_test", crate=":answer")"#,
            );
            src.write(
                "toolchain/pin.env",
                &format!("RATTLE_REV={}\n", "a".repeat(40)),
            );
        }
        let ws = load_workspace(&src.manifest()).unwrap();
        let pkg = ws.root_package.as_ref().unwrap();
        assert_eq!(pkg.rattle_std, !dir.is_empty());
        assert_eq!(pkg.abs_dir, src.path.join(dir));
        assert_eq!(
            ws.toolchain.rattle_commit,
            if dir.is_empty() {
                PINNED_RATTLE_COMMIT.to_owned()
            } else {
                "a".repeat(40)
            }
        );
        let out = TempDir::new("compact-pack");
        let lock = out.path.join("Shed.lock");
        let stage = TempDir::new("compact-stage");
        let dest = stage.path.join("stage");
        pack_workspace(&ws, &[], &out.path, Some(&lock)).unwrap();
        sync_locked(&lock, &out.path, Some(&dest), false, None, None, false).unwrap();
        let replay = load_workspace(&dest).unwrap();
        assert_eq!(replay.toolchain.rattle_commit, ws.toolchain.rattle_commit);
        assert!(matches!(
            verify_workspace(&replay, &[]),
            Err(ShedError::MissingRequiredContractLock { .. })
        ));
    }
}

#[test]
fn compact_requires_literal_dependency_and_target_agreement() {
    let src = compact_fixture("");
    for rule in [
        "rattle_library(name='other')",
        "rattle_library(name='answer', deps=['//custom:dep'])",
        "rattle_library(name='answer', deps=select({}))",
        "rattle_library(name='answer', deps=[], deps=[])",
        "rattle_library(name='answer')\nother_rule()",
    ] {
        src.write(
            "BUILD.bazel",
            &format!("load('@rattle//bazel:rules.bzl','rattle_library')\n{rule}"),
        );
        assert!(load_workspace(&src.manifest()).is_err(), "{rule}");
    }
}

#[test]
fn compact_rejects_conflicting_pins_and_trust_overrides() {
    let src = compact_fixture("");
    src.write(
        "MODULE.bazel",
        &format!(
            "git_override(module_name='rattle', commit='{}')",
            "b".repeat(40)
        ),
    );
    assert_eq!(
        load_workspace(&src.manifest())
            .unwrap()
            .toolchain
            .rattle_commit,
        "b".repeat(40)
    );
    src.write(
        "toolchain/pin.env",
        &format!("RATTLE_REV={}", "a".repeat(40)),
    );
    assert!(load_workspace(&src.manifest()).is_err());
    let src = compact_fixture("");
    let body = fs::read_to_string(src.manifest()).unwrap();
    for extra in [
        "kind='foreign-ffi'",
        "rattle_std=true",
        "[contracts]\nstatus='locked'",
        "[policy]\nrequire_contract_locks=false",
    ] {
        src.write("Shed.toml", &format!("{body}\n{extra}"));
        assert!(load_workspace(&src.manifest()).is_err());
    }
}

#[cfg(unix)]
#[test]
fn compact_rejects_symlinked_build_inputs() {
    let src = compact_fixture("");
    fs::rename(src.path.join("BUILD.bazel"), src.path.join("real")).unwrap();
    std::os::unix::fs::symlink("real", src.path.join("BUILD.bazel")).unwrap();
    assert!(load_workspace(&src.manifest()).is_err());
}

#[test]
fn compact_licenses_and_notices_are_locked_and_replayed_verbatim() {
    let src = compact_fixture("lib");
    src.write("LICENSE", "Upstream text\r\n");
    src.write("NOTICE", "Notice A\n");
    src.write("lib/NOTICE.md", "Library notice\n");
    src.write("lib/LICENSE", "Upstream text\r\n");
    src.write("license_helper.sh", "must not ship");
    let ws = load_workspace(&src.manifest()).unwrap();
    let out = TempDir::new("legal-pack");
    let lock = out.path.join("Shed.lock");
    let stage = TempDir::new("legal-stage");
    let dest = stage.path.join("replay");
    let report = pack_workspace(&ws, &[], &out.path, Some(&lock)).unwrap();
    let pkg = &report.lock.packages[0];
    assert!(!pkg.files.iter().any(|f| f.path == "license_helper.sh"));
    sync_locked(&lock, &out.path, Some(&dest), false, None, None, false).unwrap();
    let dir = dest.join("packages/author/answer/0.1.0");
    for (name, expected) in [
        ("LICENSE", "Upstream text\r\n"),
        ("NOTICE", "Notice A\n"),
        ("NOTICE.md", "Library notice\n"),
    ] {
        assert_eq!(fs::read(dir.join(name)).unwrap(), expected.as_bytes());
    }
    src.write("NOTICE", "Notice B\n");
    assert!(lock_workspace(&ws, &[], &out.path, &lock, true).is_err());
    fs::remove_file(dir.join("NOTICE")).unwrap();
    assert!(sync_locked(&lock, &out.path, Some(&dest), true, None, None, false).is_err());
}

#[test]
fn packing_requires_license_text_and_refuses_ambiguous_notices() {
    let src = compact_fixture("lib");
    fs::remove_file(src.path.join("LICENSE")).unwrap();
    src.write("NOTICE", "This is only attribution.");
    let ws = load_workspace(&src.manifest()).unwrap();
    let out = TempDir::new("missing-license");
    let pack = || pack_workspace(&ws, &[], &out.path, None);
    assert!(pack().is_err());
    src.write("lib/LICENCE.txt", " \n");
    assert!(pack().is_err());
    src.write("lib/LICENCE.txt", "License text");
    src.write("lib/NOTICE", "Conflicting text");
    assert!(pack().is_err());
    fs::remove_file(src.path.join("lib/NOTICE")).unwrap();
    let report = pack().unwrap();
    assert!(report.lock.packages[0]
        .files
        .iter()
        .any(|f| f.path == "LICENCE.txt"));
}

#[cfg(unix)]
#[test]
fn license_symlinks_and_exclusions_are_refused() {
    let src = compact_fixture("");
    std::os::unix::fs::symlink("LICENSE", src.path.join("NOTICE")).unwrap();
    let mut ws = load_workspace(&src.manifest()).unwrap();
    let out = TempDir::new("license-links");
    assert!(matches!(
        pack_workspace(&ws, &[], &out.path, None),
        Err(ShedError::SymlinkNotAllowed { .. })
    ));
    fs::remove_file(src.path.join("NOTICE")).unwrap();
    ws.root_package
        .as_mut()
        .unwrap()
        .exclude
        .push("LICENSE".into());
    assert!(matches!(
        pack_workspace(&ws, &[], &out.path, None),
        Err(ShedError::ExcludedRequiredFile { .. })
    ));
}

#[test]
fn path_dependency_never_borrows_the_consumer_license() {
    let src = TempDir::new("path-license");
    write_minimal_workspace(&src);
    let root = fs::read_to_string(src.manifest())
        .unwrap()
        .replace(r#"["civil", "pdf"]"#, r#"["pdf"]"#);
    src.write("Shed.toml", &root);
    let pdf = fs::read_to_string(src.path.join("pdf/Shed.toml"))
        .unwrap()
        .replace(
            r#"source = "workspace""#,
            r#"source = "path", path = "../civil""#,
        );
    src.write("pdf/Shed.toml", &pdf);
    let ws = load_workspace(&src.manifest()).unwrap();
    let out = TempDir::new("external-license");
    assert!(
        matches!(pack_workspace(&ws, &[], &out.path, None), Err(ShedError::UnexpectedSourceFile { ref package_id, .. }) if package_id == "acme/civil")
    );
    src.write("civil/LICENSE", "Dependency license");
    let report = pack_workspace(&ws, &[], &out.path, None).unwrap();
    for pkg in report.lock.packages {
        let bytes = fs::read(out.path.join(&pkg.archive)).unwrap();
        let files = parse_canonical_tar(&bytes, &pkg.archive).unwrap();
        let expected = if pkg.id == "acme/civil" {
            "Dependency license"
        } else {
            "Fixture license"
        };
        assert_eq!(files["LICENSE"], expected.as_bytes());
    }
}

#[test]
fn license_review_follows_selected_dependency_closure() {
    let ws = TempDir::new("license-review");
    write_minimal_workspace(&ws);
    let check = |root: &str| {
        Command::new(env!("CARGO_BIN_EXE_shed"))
            .current_dir(&ws.path)
            .args(["check-licenses", "--root", root, "--format", "json"])
            .output()
            .unwrap()
    };
    assert!(check("acme/pdf").status.success());
    for package in ["pdf", "civil"] {
        let path = format!("{package}/Shed.toml");
        let original = fs::read_to_string(ws.path.join(&path)).unwrap();
        ws.write(&path, &original.replace("MIT", "GPL-3.0-only"));
        let output = check("acme/pdf");
        assert_eq!(output.status.code(), Some(1));
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(report.contains("\"review\":\"deferred\""));
        assert!(report.contains("\"authorizes_publish\":false"));
        assert_eq!(check("acme/civil").status.success(), package == "pdf");
        ws.write(&path, &original);
    }
    fs::remove_file(ws.path.join("LICENSE")).unwrap();
    assert!(!check("acme/pdf").status.success());
}
