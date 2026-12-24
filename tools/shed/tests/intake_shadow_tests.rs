use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::evidence::{compute_transitive_evidence, ToolchainEvidenceBinding};
use shed::intake::{
    build_admission_receipt, build_receipt_inputs, evaluate_receipt_freshness,
    evaluate_shadow_admission, license_tier_for_package, AdmissionReceipt, AssumptionFlags,
    CheckRecord, CheckStatus, ConsentRecordStatus, CuratorRecipe, FileDeltaEntry, FileDeltaOrigin,
    LegalFileRecord, LegalFileRole, LicenseScreenCheck, LicenseTier, LifecycleLedger,
    MaintainerConsentRecord, PerFileNotice, ReceiptChecks, ReceiptDecisionState, ReceiptOrigin,
    ReviewRecommendation, ReviewRecord, ShadowPolicyConfig, ShadowProposal, StewardshipStatus,
    CURATOR_RECIPE_KIND, CURATOR_RECIPE_SCHEMA,
};
use shed::lockfile::{LockedPackage, SourceLock};
use shed::manifest::load_workspace;
use shed::pack::pack_workspace;
use shed::sha256::sha256_hex;

const RATTLE_COMMIT: &str = "3237c1496bb7566637d2bacf51c67d8c984d4e56";
const BAZEL_VERSION: &str = "9.3.1";
const SYNTH_COMMIT_1: &str = "1111111111111111111111111111111111111111";
const SYNTH_TREE_1: &str = "2222222222222222222222222222222222222222";
const SYNTH_BLOB_A: &str = "3333333333333333333333333333333333333333";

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
        let dir = base.join(format!("shed-intake-{}-{}-{}", label, std::process::id(), n));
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

    fn pack_dir(&self) -> PathBuf {
        self.path.join("out")
    }

    fn lock_path(&self) -> PathBuf {
        self.path.join("out/Shed.lock")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_lock(dir: &TempDir, rel: &str, crate_name: &str) {
    let content = format!(
        "# contracts-lock 1\n# crate {}\ncrate\tallows\tnone\nitem\tcompute\t0123456789abcdef\town=0123456789abcdef\tcites=\n",
        crate_name
    );
    dir.write(rel, &content);
}

fn base_toolchain() -> ToolchainEvidenceBinding {
    ToolchainEvidenceBinding {
        impl_id: "rattle-ref".to_string(),
        rattle_commit: RATTLE_COMMIT.to_string(),
        compiler_sha256: sha256_hex(b"synth-compiler-v1"),
        bazel_version: BAZEL_VERSION.to_string(),
        checker_id: "rattle-proof-checker-v1".to_string(),
        checker_flags: vec!["--strict".to_string()],
        host_triple: "x86_64-unknown-linux-gnu".to_string(),
        target_triple: "x86_64-unknown-linux-gnu".to_string(),
        assumptions_sha256: sha256_hex(b"synth-assumptions-v1"),
        build_rules_sha256: sha256_hex(b"synth-rules-v1"),
    }
}

fn write_workspace(
    dir: &TempDir,
    license: &str,
    helper_body: &str,
    dep_body: &str,
    notice_body: &str,
    pub_kind: &str,
) {
    dir.write("LICENSE-MIT", "MIT License\n\nCopyright (c) 2026 Synthetic\n");
    dir.write("NOTICE", notice_body);
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"intake-ws\"\nmembers = [\"dep\", \"app\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\", \"foreign-ffi\"]\n"
        ),
    );

    dir.write(
        "dep/Shed.toml",
        r#"schema = 2

[package]
id = "synth/basedep"
version = "0.1.0"
license = "MIT"
default_export = "base"

[[crates]]
name = "base"
crate_name = "synth_basedep"
export = "public"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//dep:synth_basedep"
contracts = { lock = "CONTRACTS.lock", status = "locked", items = 1 }
"#,
    );
    dir.write("dep/src/lib.rt", dep_body);
    write_lock(dir, "dep/CONTRACTS.lock", "synth_basedep");

    let helper_contracts = if pub_kind == "pure-rattle" {
        r#"contracts = { lock = "crates/helper/CONTRACTS.lock", status = "locked", items = 1 }"#
    } else {
        r#"contracts = { status = "none" }"#
    };

    dir.write(
        "app/Shed.toml",
        &format!(
            r#"schema = 2

[package]
id = "synth/ledger"
version = "0.1.0"
license = "{license}"
default_export = "pub_api"

[dependencies]
"synth/basedep" = {{ version = "0.1.0", source = "workspace" }}

[[crates]]
name = "helper"
crate_name = "synth_ledger_helper"
export = "private"
kind = "{pub_kind}"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//app/crates/helper:synth_ledger_helper"
external_deps = ["synth/basedep#base"]
{helper_contracts}

[[crates]]
name = "pub_api"
crate_name = "synth_ledger_pub"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub/src/lib.rt"
bazel_target = "//app/crates/pub:synth_ledger_pub"
deps = ["helper"]
contracts = {{ lock = "crates/pub/CONTRACTS.lock", status = "locked", items = 1 }}
"#
        ),
    );
    dir.write("app/crates/helper/src/lib.rt", helper_body);
    dir.write(
        "app/crates/pub/src/lib.rt",
        "pub fn entry(x: u64) -> u64 { synth_ledger_helper::compute(x) }\n",
    );
    if pub_kind == "pure-rattle" {
        write_lock(dir, "app/crates/helper/CONTRACTS.lock", "synth_ledger_helper");
    }
    write_lock(dir, "app/crates/pub/CONTRACTS.lock", "synth_ledger_pub");
}

fn recipe_from_locked(pkg: &LockedPackage) -> CuratorRecipe {
    let legal_files: Vec<LegalFileRecord> = pkg
        .legal_files
        .iter()
        .map(|lf| {
            let bytes = pkg
                .files
                .iter()
                .find(|f| f.path == lf.path)
                .map(|f| f.bytes)
                .unwrap_or(0);
            let role = if lf.path.to_ascii_uppercase().starts_with("LICENSE") {
                LegalFileRole::License
            } else {
                LegalFileRole::Attribution
            };
            LegalFileRecord {
                path: lf.path.clone(),
                role,
                sha256: lf.sha256.clone(),
                bytes,
            }
        })
        .collect();

    let notice_ref = legal_files
        .iter()
        .find(|l| l.path == "NOTICE")
        .unwrap_or(&legal_files[0]);

    let file_deltas: Vec<FileDeltaEntry> = pkg
        .files
        .iter()
        .map(|f| {
            if f.path == "Shed.toml" {
                FileDeltaEntry {
                    path: f.path.clone(),
                    sha256: f.sha256.clone(),
                    bytes: f.bytes,
                    origin: FileDeltaOrigin::CuratorAdded,
                    upstream_blob_sha1: None,
                    patch_sha256: None,
                    rationale: Some("curator-added Shed manifest".to_string()),
                }
            } else {
                FileDeltaEntry {
                    path: f.path.clone(),
                    sha256: f.sha256.clone(),
                    bytes: f.bytes,
                    origin: FileDeltaOrigin::UpstreamVerbatim,
                    upstream_blob_sha1: Some(SYNTH_BLOB_A.to_string()),
                    patch_sha256: None,
                    rationale: None,
                }
            }
        })
        .collect();

    let per_file_notices: Vec<PerFileNotice> = pkg
        .files
        .iter()
        .filter(|f| f.path.ends_with(".rt") || f.path.ends_with(".antt"))
        .map(|f| PerFileNotice {
            path: f.path.clone(),
            copyright_notice: "Copyright (c) 2026 Synthetic".to_string(),
            spdx_expression: pkg.license.clone(),
            source_notice_file: notice_ref.path.clone(),
            notice_file_sha256: notice_ref.sha256.clone(),
        })
        .collect();

    CuratorRecipe {
        schema: CURATOR_RECIPE_SCHEMA,
        kind: CURATOR_RECIPE_KIND.to_string(),
        package_id: pkg.id.clone(),
        version: pkg.version.to_string(),
        upstream_repo: "https://example.invalid/synth/ledger".to_string(),
        upstream_commit: SYNTH_COMMIT_1.to_string(),
        upstream_tree_sha1: SYNTH_TREE_1.to_string(),
        upstream_authors: vec!["Synthetic Upstream Author".to_string()],
        curator_id: "synth-curator-1".to_string(),
        implies_author_control: false,
        implies_author_endorsement: false,
        authorizes_publish: false,
        consent_status: StewardshipStatus::UnsolicitedLocalCuration,
        file_deltas,
        legal_files,
        per_file_notices,
        archive_sha256: pkg.archive_sha256.clone(),
        source_tree_sha256: pkg.source_tree_sha256.clone(),
    }
}

fn synthetic_passing_checks(lock: &SourceLock, package_id: &str, is_update: bool) -> ReceiptChecks {
    let spdx = lock
        .packages
        .iter()
        .find(|p| p.id == package_id)
        .map(|p| p.license.clone())
        .unwrap_or_else(|| "MIT".to_string());
    let tier = license_tier_for_package(lock, package_id);
    ReceiptChecks {
        license_screen: LicenseScreenCheck {
            status: CheckStatus::Pass,
            tier,
            spdx,
            legal_files_bijective: true,
            undeclared_notice_issues: Vec::new(),
        },
        contract_lock: CheckRecord {
            status: CheckStatus::Pass,
            detail: Some("synthetic lock check passed".to_string()),
        },
        consumer_test: CheckRecord {
            status: CheckStatus::Pass,
            detail: Some("synthetic consumer test passed".to_string()),
        },
        bazel_proof: CheckRecord {
            status: CheckStatus::Pass,
            detail: Some("synthetic bazel proof passed".to_string()),
        },
        external_static_review: ReviewRecord {
            status: CheckStatus::Pass,
            reviewer: Some("synth-external-claude".to_string()),
            report_sha256: Some(sha256_hex(b"synth-external-claude-report-v1")),
            recommendation: ReviewRecommendation::Pass,
            omissions: Vec::new(),
            synthetic_fixture: true,
        },
        additional_reviews: Vec::new(),
        maintainer_consent: MaintainerConsentRecord {
            status: ConsentRecordStatus::Verified,
            author_id: Some("synth-maintainer".to_string()),
            synthetic_fixture: true,
        },
        assumptions: AssumptionFlags::default(),
        categories: Vec::new(),
        is_update,
    }
}

fn pack_fixture(dir: &TempDir) -> SourceLock {
    let ws = load_workspace(&dir.manifest()).expect("load workspace");
    let report = pack_workspace(
        &ws,
        &["synth/ledger".to_string()],
        &dir.pack_dir(),
        Some(&dir.lock_path()),
    )
    .expect("pack workspace");
    report.lock
}

fn build_full_pipeline(
    dir: &TempDir,
    is_update: bool,
) -> (
    SourceLock,
    CuratorRecipe,
    AdmissionReceipt,
    ToolchainEvidenceBinding,
) {
    let lock = pack_fixture(dir);
    let tc = base_toolchain();
    let pkg = lock
        .packages
        .iter()
        .find(|p| p.id == "synth/ledger")
        .expect("find synth/ledger");
    let recipe = recipe_from_locked(pkg);
    recipe.validate().expect("recipe valid");

    let mut recipe_map = BTreeMap::new();
    recipe_map.insert(pkg.id.clone(), recipe.recipe_sha256());
    let evidence = compute_transitive_evidence(&lock, &tc, &recipe_map).expect("transitive evidence");
    let checks = synthetic_passing_checks(&lock, "synth/ledger", is_update);

    let receipt = build_admission_receipt(
        &lock,
        &evidence,
        &tc,
        "synth/ledger",
        Some(&recipe),
        ReceiptOrigin::CuratedRecipe,
        checks,
        ReceiptDecisionState::Pending,
        Some("synth-human-reviewer".to_string()),
    )
    .expect("build receipt");
    assert!(!receipt.signed);
    assert!(!receipt.claims_verified);
    assert!(!receipt.authorizes_publish);
    (lock, recipe, receipt, tc)
}

#[test]
fn shadow_pipeline_ordinary_new_and_update_windows_and_idempotency() {
    let dir = TempDir::new("windows");
    write_workspace(
        &dir,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v1.\n",
        "pure-rattle",
    );

    let (_, recipe, receipt_new, _) = build_full_pipeline(&dir, false);
    let mut ledger = LifecycleLedger::new();
    let pin1 = ledger.record_curated_intake(&recipe).expect("record pin");
    // Repeated intake with exact same recipe is idempotent.
    let pin2 = ledger.record_curated_intake(&recipe).expect("repeat pin");
    assert_eq!(pin1, pin2);

    let cfg = ShadowPolicyConfig::default();
    assert_eq!(cfg.new_package_wait_hours, 72);
    assert_eq!(cfg.update_wait_hours, 24);

    // Ordinary new package at 24h -> Hold("waiting-window-new-package").
    let d24 = evaluate_shadow_admission(&receipt_new, &receipt_new.inputs, &ledger, &cfg, 24);
    assert_eq!(d24.proposal, ShadowProposal::Hold);
    assert!(d24.reasons.contains(&"waiting-window-new-package".to_string()));
    assert!(d24.shadow_mode);
    assert!(!d24.authorizes_publish);
    assert!(!d24.grants_admission);
    assert!(d24.actual_authorization.is_none());

    // Ordinary new package at 72h -> WouldAdmit in SHADOW MODE ONLY.
    let d72 = evaluate_shadow_admission(&receipt_new, &receipt_new.inputs, &ledger, &cfg, 72);
    assert_eq!(d72.proposal, ShadowProposal::WouldAdmit);
    assert!(d72.reasons.is_empty());
    assert!(d72.shadow_mode);
    assert!(!d72.authorizes_publish);
    assert!(!d72.grants_admission);
    assert!(d72.actual_authorization.is_none());

    // Idempotent repeated evaluation yields identical decision.
    let d72_again = evaluate_shadow_admission(&receipt_new, &receipt_new.inputs, &ledger, &cfg, 72);
    assert_eq!(d72, d72_again);

    // Adjustable wait parameter (96h) holds at 72h, passes at 96h.
    let custom_cfg = ShadowPolicyConfig {
        new_package_wait_hours: 96,
        update_wait_hours: 48,
        ..ShadowPolicyConfig::default()
    };
    let d72_custom =
        evaluate_shadow_admission(&receipt_new, &receipt_new.inputs, &ledger, &custom_cfg, 72);
    assert_eq!(d72_custom.proposal, ShadowProposal::Hold);
    assert!(d72_custom.reasons.contains(&"waiting-window-new-package".to_string()));
    let d96_custom =
        evaluate_shadow_admission(&receipt_new, &receipt_new.inputs, &ledger, &custom_cfg, 96);
    assert_eq!(d96_custom.proposal, ShadowProposal::WouldAdmit);

    // Ordinary update at 12h -> Hold("waiting-window-update"); at 24h -> WouldAdmit.
    let mut receipt_upd = receipt_new.clone();
    receipt_upd.checks.is_update = true;
    let u12 = evaluate_shadow_admission(&receipt_upd, &receipt_upd.inputs, &ledger, &cfg, 12);
    assert_eq!(u12.proposal, ShadowProposal::Hold);
    assert!(u12.reasons.contains(&"waiting-window-update".to_string()));
    let u24 = evaluate_shadow_admission(&receipt_upd, &receipt_upd.inputs, &ledger, &cfg, 24);
    assert_eq!(u24.proposal, ShadowProposal::WouldAdmit);
    assert!(!u24.authorizes_publish);
    assert!(!u24.grants_admission);
}

#[test]
fn shadow_time_alone_grants_nothing_and_mandatory_holds_fire() {
    let dir = TempDir::new("holds");
    write_workspace(
        &dir,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v1.\n",
        "pure-rattle",
    );

    let (_, _, base_receipt, _) = build_full_pipeline(&dir, false);
    let ledger = LifecycleLedger::new();
    let cfg = ShadowPolicyConfig::default();

    // Missing external static review at 100h -> Hold.
    let mut r = base_receipt.clone();
    r.checks.external_static_review.status = CheckStatus::NotRun;
    r.checks.external_static_review.recommendation = ReviewRecommendation::NotRun;
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    assert!(d.reasons.contains(&"missing-external-static-review".to_string()));

    // Consent is not required: a missing record changes nothing.
    let with_consent = evaluate_shadow_admission(&base_receipt, &base_receipt.inputs, &ledger, &cfg, 100);
    let mut r = base_receipt.clone();
    r.checks.maintainer_consent.status = ConsentRecordStatus::Missing;
    r.checks.maintainer_consent.author_id = None;
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, with_consent.proposal);
    assert_eq!(d.reasons, with_consent.reasons);

    // A record that claims consent without naming its author -> Hold.
    r.checks.maintainer_consent.status = ConsentRecordStatus::Verified;
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    assert!(d.reasons.contains(&"consent-record-without-author".to_string()));

    // An author's opt-out or withdrawal still rejects.
    for (status, reason) in [
        (ConsentRecordStatus::OptedOut, "author-opted-out"),
        (ConsentRecordStatus::Withdrawn, "package-withdrawn"),
    ] {
        r.checks.maintainer_consent.status = status;
        let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
        assert_eq!(d.proposal, ShadowProposal::Reject);
        assert!(d.reasons.contains(&reason.to_string()));
    }

    // Missing consumer test at 100h -> Hold.
    let mut r = base_receipt.clone();
    r.checks.consumer_test.status = CheckStatus::NotRun;
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    assert!(d.reasons.contains(&"consumer-test-not-pass".to_string()));

    // Conflicting reviews at 100h -> Hold.
    let mut r = base_receipt.clone();
    r.checks.additional_reviews.push(ReviewRecord {
        status: CheckStatus::Pass,
        reviewer: Some("second-reviewer".to_string()),
        report_sha256: Some(sha256_hex(b"second-report")),
        recommendation: ReviewRecommendation::Hold,
        omissions: Vec::new(),
        synthetic_fixture: true,
    });
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    assert!(d.reasons.contains(&"conflicting-reviews".to_string()));

    // Reviewer independence violation (matches curator_id) -> Hold.
    let mut r = base_receipt.clone();
    r.checks.external_static_review.reviewer = r.curator_id.clone();
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    assert!(d.reasons.contains(&"reviewer-not-independent".to_string()));

    // Unclear / additional / deferred / rejected licenses.
    for (tier, expected_prop, expected_reason) in [
        (LicenseTier::Additional, ShadowProposal::Hold, "license-additional-review"),
        (LicenseTier::Manual, ShadowProposal::Hold, "license-manual-review"),
        (LicenseTier::Deferred, ShadowProposal::Hold, "license-deferred"),
        (LicenseTier::Rejected, ShadowProposal::Reject, "license-rejected"),
    ] {
        let mut r = base_receipt.clone();
        r.checks.license_screen.tier = tier;
        let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
        assert_eq!(d.proposal, expected_prop);
        assert!(d.reasons.contains(&expected_reason.to_string()));
    }

    // Non-bijective legal files -> Hold.
    let mut r = base_receipt.clone();
    r.checks.license_screen.legal_files_bijective = false;
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    assert!(d.reasons.contains(&"legal-files-not-bijective".to_string()));

    // New assumptions -> Hold.
    let mut r = base_receipt.clone();
    r.checks.assumptions.new_axioms = vec!["axiom_foo".to_string()];
    r.checks.assumptions.new_unproved_modules = vec!["mod_bar".to_string()];
    r.checks.assumptions.uses_const_eval = true;
    r.checks.assumptions.platform_drift = true;
    let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    for exp in ["new-axioms", "new-unproved-modules", "uses-const-eval", "platform-drift"] {
        assert!(d.reasons.contains(&exp.to_string()), "missing {}", exp);
    }

    // Sensitive infrastructure categories -> Hold even after 100h.
    for cat in ["crypto", "auth", "native", "foreign-ffi", "sensitive-infra"] {
        let mut r = base_receipt.clone();
        r.checks.categories = vec![cat.to_string()];
        let d = evaluate_shadow_admission(&r, &r.inputs, &ledger, &cfg, 100);
        assert_eq!(d.proposal, ShadowProposal::Hold);
        assert!(d.reasons.contains(&format!("sensitive-category:{}", cat)));
    }
}

#[test]
fn shadow_holds_non_pure_helper_crate_kind() {
    let dir = TempDir::new("ffi");
    write_workspace(
        &dir,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v1.\n",
        "foreign-ffi",
    );

    let (_, _, receipt, _) = build_full_pipeline(&dir, false);
    let ledger = LifecycleLedger::new();
    let cfg = ShadowPolicyConfig::default();
    let d = evaluate_shadow_admission(&receipt, &receipt.inputs, &ledger, &cfg, 120);
    assert_eq!(d.proposal, ShadowProposal::Hold);
    assert!(d.reasons.contains(&"sensitive-crate-kind:foreign-ffi".to_string()));
}

#[test]
fn private_helper_notice_dep_and_toolchain_edits_invalidate_receipt() {
    let dir1 = TempDir::new("inv1");
    write_workspace(
        &dir1,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v1.\n",
        "pure-rattle",
    );
    let (_, _, receipt_v1, tc_v1) = build_full_pipeline(&dir1, false);
    let ledger = LifecycleLedger::new();
    let cfg = ShadowPolicyConfig::default();

    // Baseline is fresh.
    let fresh = evaluate_receipt_freshness(&receipt_v1, &receipt_v1.inputs);
    assert!(!fresh.is_stale);
    assert_eq!(fresh.effective_state, ReceiptDecisionState::Pending);

    // 1. Private-helper-only 1-byte edit (1 -> 2), public crate & contracts untouched!
    let dir2 = TempDir::new("inv2");
    write_workspace(
        &dir2,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 2 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v1.\n",
        "pure-rattle",
    );
    let (lock2, recipe2, _, _) = build_full_pipeline(&dir2, false);
    let mut rmap2 = BTreeMap::new();
    rmap2.insert("synth/ledger".to_string(), recipe2.recipe_sha256());
    let ev2 = compute_transitive_evidence(&lock2, &tc_v1, &rmap2).expect("ev2");
    let inputs2 = build_receipt_inputs(&lock2, &ev2, &tc_v1, "synth/ledger", Some(&recipe2))
        .expect("inputs2");

    let stale_helper = evaluate_shadow_admission(&receipt_v1, &inputs2, &ledger, &cfg, 100);
    assert_eq!(stale_helper.effective_state, ReceiptDecisionState::Stale);
    assert_eq!(stale_helper.proposal, ShadowProposal::Hold);
    assert!(stale_helper.reasons.contains(&"stale-inputs".to_string()));
    assert!(stale_helper.diff_paths.contains(&"inputs.archive_sha256".to_string()));
    assert!(stale_helper
        .diff_paths
        .contains(&"inputs.crates[helper].proof_action_key_sha256".to_string()));
    assert!(stale_helper
        .diff_paths
        .contains(&"inputs.crates[pub_api].proof_action_key_sha256".to_string()));

    // 2. Notice-only 1-byte edit.
    let dir3 = TempDir::new("inv3");
    write_workspace(
        &dir3,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v2.\n",
        "pure-rattle",
    );
    let (_, _, receipt_v3, _) = build_full_pipeline(&dir3, false);
    let f_notice = evaluate_receipt_freshness(&receipt_v1, &receipt_v3.inputs);
    assert!(f_notice.is_stale);
    assert_eq!(f_notice.effective_state, ReceiptDecisionState::Stale);
    assert!(f_notice.diff_paths.contains(&"inputs.legal_files[NOTICE]".to_string()));

    // 3. Transitive dependency 1-byte edit.
    let dir4 = TempDir::new("inv4");
    write_workspace(
        &dir4,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x + 0 }\n",
        "Synthetic notice v1.\n",
        "pure-rattle",
    );
    let (_, _, receipt_v4, _) = build_full_pipeline(&dir4, false);
    let f_dep = evaluate_receipt_freshness(&receipt_v1, &receipt_v4.inputs);
    assert!(f_dep.is_stale);
    assert!(f_dep
        .diff_paths
        .contains(&"inputs.dependencies[synth/basedep]".to_string()));

    // 4. Toolchain / platform drift.
    let mut inputs_tc = receipt_v1.inputs.clone();
    inputs_tc.target_triple = "aarch64-unknown-linux-gnu".to_string();
    inputs_tc.compiler_sha256 = sha256_hex(b"synth-compiler-v2");
    let f_tc = evaluate_receipt_freshness(&receipt_v1, &inputs_tc);
    assert!(f_tc.is_stale);
    assert!(f_tc.diff_paths.contains(&"inputs.toolchain.target_triple".to_string()));
    assert!(f_tc.diff_paths.contains(&"inputs.toolchain.compiler_sha256".to_string()));
}

#[test]
fn recipe_invariants_and_lifecycle_opt_out_withdrawal_preserve_pins() {
    let dir = TempDir::new("lifecycle");
    write_workspace(
        &dir,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v1.\n",
        "pure-rattle",
    );
    let (_, base_recipe, receipt, _) = build_full_pipeline(&dir, false);

    // Fail-closed curator recipe claim checks.
    let mut bad = base_recipe.clone();
    bad.implies_author_control = true;
    assert!(bad.validate().unwrap_err().to_string().contains("forbidden-author-control-claim"));

    let mut bad = base_recipe.clone();
    bad.implies_author_endorsement = true;
    assert!(bad.validate().unwrap_err().to_string().contains("forbidden-author-endorsement-claim"));

    let mut bad = base_recipe.clone();
    bad.authorizes_publish = true;
    assert!(bad.validate().unwrap_err().to_string().contains("forbidden-publish-authorization"));

    let mut bad = base_recipe.clone();
    bad.per_file_notices[0].notice_file_sha256 = sha256_hex(b"wrong-notice");
    assert!(bad.validate().unwrap_err().to_string().contains("notice-file-tampered"));

    let mut bad = base_recipe.clone();
    bad.legal_files.retain(|l| l.role != LegalFileRole::License);
    assert!(bad.validate().unwrap_err().to_string().contains("missing-license-file"));

    // Record initial curated intake pin.
    let mut ledger = LifecycleLedger::new();
    let pin = ledger.record_curated_intake(&base_recipe).expect("initial pin");
    assert!(ledger.verify_historical_pin(
        &pin.package_id,
        &pin.version,
        &pin.archive_sha256,
        &pin.source_tree_sha256
    ));

    // Opt-out refuses new curated intake AND rejects shadow admission while preserving pin.
    ledger
        .transition_status(
            "synth/ledger",
            StewardshipStatus::AuthorOptedOut,
            "synth-author",
            "author opted out of curated intake",
        )
        .expect("opt out");
    assert!(ledger.record("synth/ledger").unwrap().design_only);

    let mut v2_recipe = base_recipe.clone();
    v2_recipe.version = "0.2.0".to_string();
    assert!(ledger
        .record_curated_intake(&v2_recipe)
        .unwrap_err()
        .to_string()
        .contains("opt-out-refused"));
    assert!(ledger.verify_historical_pin(
        &pin.package_id,
        &pin.version,
        &pin.archive_sha256,
        &pin.source_tree_sha256
    ));

    let cfg = ShadowPolicyConfig::default();
    let rej_opt = evaluate_shadow_admission(&receipt, &receipt.inputs, &ledger, &cfg, 100);
    assert_eq!(rej_opt.proposal, ShadowProposal::Reject);
    assert!(rej_opt.reasons.contains(&"author-opted-out".to_string()));

    // Withdrawn refuses new curated intake AND rejects shadow admission while preserving pin.
    ledger
        .transition_status(
            "synth/ledger",
            StewardshipStatus::Withdrawn,
            "synth-curator",
            "package withdrawn",
        )
        .expect("withdraw");
    assert!(ledger
        .record_curated_intake(&v2_recipe)
        .unwrap_err()
        .to_string()
        .contains("withdrawn-refused"));
    let rej_wd = evaluate_shadow_admission(&receipt, &receipt.inputs, &ledger, &cfg, 100);
    assert_eq!(rej_wd.proposal, ShadowProposal::Reject);
    assert!(rej_wd.reasons.contains(&"package-withdrawn".to_string()));
    assert!(ledger.verify_historical_pin(
        &pin.package_id,
        &pin.version,
        &pin.archive_sha256,
        &pin.source_tree_sha256
    ));

    // Design-only author adoption refuses unsolicited curated intake while preserving pin.
    ledger
        .transition_status(
            "synth/ledger",
            StewardshipStatus::AuthorAdopted,
            "synth-author",
            "design-only adoption record",
        )
        .expect("adopt");
    assert!(ledger.record("synth/ledger").unwrap().design_only);
    assert!(ledger
        .record_curated_intake(&v2_recipe)
        .unwrap_err()
        .to_string()
        .contains("curated-after-adoption-refused"));
    assert!(ledger.verify_historical_pin(
        &pin.package_id,
        &pin.version,
        &pin.archive_sha256,
        &pin.source_tree_sha256
    ));
}

#[test]
fn recipe_rejects_mistagged_legal_roles_unsafe_delta_paths_and_fresh_opt_out_or_withdrawn() {
    let dir = TempDir::new("rev4a");
    write_workspace(
        &dir,
        "MIT",
        "pub fn compute(x: u64) -> u64 { synth_basedep::base(x) + 1 }\n",
        "pub fn base(x: u64) -> u64 { x }\n",
        "Synthetic notice v1.\n",
        "pure-rattle",
    );
    let (_, base_recipe, _, _) = build_full_pipeline(&dir, false);

    // 1. NOTICE tagged as LegalFileRole::License -> rejected even when a real license is present.
    let mut bad = base_recipe.clone();
    let notice = bad
        .legal_files
        .iter_mut()
        .find(|l| l.path == "NOTICE")
        .expect("NOTICE legal file");
    notice.role = LegalFileRole::License;
    let err = bad.validate().unwrap_err().to_string();
    assert!(
        err.contains("legal-file-role-mismatch"),
        "expected role mismatch for NOTICE tagged as License, got: {err}"
    );

    // 2. LICENSE-MIT mistagged as LegalFileRole::Attribution -> rejected.
    let mut bad = base_recipe.clone();
    let lic = bad
        .legal_files
        .iter_mut()
        .find(|l| l.path == "LICENSE-MIT")
        .expect("LICENSE-MIT legal file");
    lic.role = LegalFileRole::Attribution;
    let err = bad.validate().unwrap_err().to_string();
    assert!(
        err.contains("legal-file-role-mismatch"),
        "expected role mismatch for LICENSE-MIT tagged as Attribution, got: {err}"
    );

    // 3. Unsafe relative paths in file_deltas -> rejected.
    for unsafe_path in [
        "../evil.rt",
        "/abs/evil.rt",
        "crates\\evil.rt",
        "crates/evil\0.rt",
        "./crates/evil.rt",
        "crates/./evil.rt",
        "crates//evil.rt",
        "crates/",
    ] {
        let mut bad = base_recipe.clone();
        bad.file_deltas.push(FileDeltaEntry {
            path: unsafe_path.to_string(),
            sha256: sha256_hex(b"evil"),
            bytes: 4,
            origin: FileDeltaOrigin::CuratorAdded,
            upstream_blob_sha1: None,
            patch_sha256: None,
            rationale: Some("should be rejected".to_string()),
        });
        let err = bad.validate().unwrap_err().to_string();
        assert!(
            err.contains("unsafe-file-delta-path"),
            "expected unsafe path error for '{unsafe_path}', got: {err}"
        );
    }

    // 4. Duplicate path in file_deltas -> rejected.
    let mut bad = base_recipe.clone();
    let dup = bad.file_deltas[0].clone();
    bad.file_deltas.push(dup);
    let err = bad.validate().unwrap_err().to_string();
    assert!(
        err.contains("duplicate file delta path"),
        "expected duplicate delta path error, got: {err}"
    );

    // 5. Fresh AuthorOptedOut / Withdrawn recipe submitted to an empty LifecycleLedger -> rejected.
    for (status, expected_code) in [
        (StewardshipStatus::AuthorOptedOut, "opt-out-refused"),
        (StewardshipStatus::Withdrawn, "withdrawn-refused"),
    ] {
        let mut empty_ledger = LifecycleLedger::new();
        let mut recipe = base_recipe.clone();
        recipe.consent_status = status;
        let err = empty_ledger
            .record_curated_intake(&recipe)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(expected_code),
            "expected '{expected_code}' for {status:?}, got: {err}"
        );
        assert!(
            empty_ledger.record(&recipe.package_id).is_none(),
            "rejected fresh {status:?} intake must not create a ledger entry"
        );
    }
}
