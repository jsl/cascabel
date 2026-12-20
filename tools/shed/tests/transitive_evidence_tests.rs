use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::evidence::{
    compute_transitive_evidence, verify_proof_reuse_key, AdmissionEvidenceDecision,
    ToolchainEvidenceBinding, TRANSITIVE_EVIDENCE_KIND, TRANSITIVE_EVIDENCE_SCHEMA,
};
use shed::lockfile::{render_source_lock_toml, LOCK_SCHEMA_VERSION, LOCK_SCHEMA_VERSION_V2};
use shed::manifest::load_workspace;
use shed::pack::pack_workspace;
use shed::sha256::sha256_hex;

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
        let dir = base.join(format!("shed-tev-{}-{}-{}", label, std::process::id(), n));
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

fn base_toolchain() -> ToolchainEvidenceBinding {
    ToolchainEvidenceBinding {
        impl_id: "rattle-ref".to_string(),
        rattle_commit: RATTLE_COMMIT.to_string(),
        compiler_sha256: sha256_hex(b"compiler-binary-v1"),
        bazel_version: BAZEL_VERSION.to_string(),
        checker_id: "rattle-proof-checker-v1".to_string(),
        checker_flags: vec!["--strict".to_string(), "--zero-axioms".to_string()],
        host_triple: "x86_64-unknown-linux-gnu".to_string(),
        target_triple: "x86_64-unknown-linux-gnu".to_string(),
        assumptions_sha256: sha256_hex(b"stdlib-assumptions-v1"),
        build_rules_sha256: sha256_hex(b"bazel-rules-v1"),
    }
}

fn write_diamond_with_unused_and_sibling(
    dir: &TempDir,
    shared_fmt_body: &str,
    unused_audit_body: &str,
    sibling_body: &str,
) {
    dir.write("LICENSE-MIT", "MIT License\n\nCopyright (c) 2026 Synthetic\n");
    dir.write("NOTICE", "Synthetic transitive evidence fixture notice.\n");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"tev-ws\"\nmembers = [\"report\", \"sibling\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );

    // Multi-crate package:
    //   shared_fmt -> csv_row & summary_line -> report (public)
    //   unused_audit (private, not depended on by anything)
    dir.write(
        "report/Shed.toml",
        r#"schema = 2

[package]
id = "acme/report"
version = "0.1.0"
license = "MIT"
default_export = "report"

[[crates]]
name = "shared_fmt"
crate_name = "acme_shared_fmt"
export = "private"
kind = "pure-rattle"
source_root = "crates/shared_fmt/src/lib.rt"
bazel_target = "//report/crates/shared_fmt:acme_shared_fmt"
contracts = { lock = "crates/shared_fmt/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "csv_row"
crate_name = "acme_csv_row"
export = "private"
kind = "pure-rattle"
source_root = "crates/csv_row/src/lib.rt"
bazel_target = "//report/crates/csv_row:acme_csv_row"
deps = ["shared_fmt"]
contracts = { lock = "crates/csv_row/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "summary_line"
crate_name = "acme_summary_line"
export = "private"
kind = "pure-rattle"
source_root = "crates/summary_line/src/lib.rt"
bazel_target = "//report/crates/summary_line:acme_summary_line"
deps = ["shared_fmt"]
contracts = { lock = "crates/summary_line/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "report"
crate_name = "acme_report"
export = "public"
kind = "pure-rattle"
source_root = "crates/report/src/lib.rt"
bazel_target = "//report/crates/report:acme_report"
deps = ["csv_row", "summary_line"]
contracts = { lock = "crates/report/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "unused_audit"
crate_name = "acme_unused_audit"
export = "private"
kind = "pure-rattle"
source_root = "crates/unused_audit/src/lib.rt"
bazel_target = "//report/crates/unused_audit:acme_unused_audit"
contracts = { lock = "crates/unused_audit/CONTRACTS.lock", status = "locked", items = 1 }
"#,
    );

    dir.write("report/crates/shared_fmt/src/lib.rt", shared_fmt_body);
    write_lock(dir, "report/crates/shared_fmt/CONTRACTS.lock", "acme_shared_fmt", 1);

    dir.write("report/crates/csv_row/src/lib.rt", "pub fn csv() -> u64 { 10 }\n");
    write_lock(dir, "report/crates/csv_row/CONTRACTS.lock", "acme_csv_row", 1);

    dir.write("report/crates/summary_line/src/lib.rt", "pub fn sum() -> u64 { 20 }\n");
    write_lock(dir, "report/crates/summary_line/CONTRACTS.lock", "acme_summary_line", 1);

    dir.write("report/crates/report/src/lib.rt", "pub fn render() -> u64 { 30 }\n");
    write_lock(dir, "report/crates/report/CONTRACTS.lock", "acme_report", 1);

    dir.write("report/crates/unused_audit/src/lib.rt", unused_audit_body);
    write_lock(dir, "report/crates/unused_audit/CONTRACTS.lock", "acme_unused_audit", 1);

    // Completely unrelated sibling package.
    dir.write(
        "sibling/Shed.toml",
        r#"schema = 1

[package]
id = "acme/sibling"
crate_name = "acme_sibling"
version = "0.2.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//sibling:acme_sibling"
rattle_std = true

[contracts]
lock = "CONTRACTS.lock"
status = "locked"
items = 1

[dependencies]
"#,
    );
    dir.write("sibling/src/lib.rt", sibling_body);
    write_lock(dir, "sibling/CONTRACTS.lock", "acme_sibling", 1);
}

#[test]
fn diamond_helper_change_invalidates_all_dependents_despite_unchanged_local_keys() {
    let dir1 = TempDir::new("diamond-base");
    write_diamond_with_unused_and_sibling(
        &dir1,
        "pub fn fmt() -> u64 { 1 }\n",
        "pub fn audit() -> u64 { 9 }\n",
        "pub fn other() -> u64 { 7 }\n",
    );
    let ws1 = load_workspace(&dir1.manifest()).unwrap();
    let pack1 = pack_workspace(&ws1, &[], &dir1.path.join("pack"), Some(&dir1.path.join("Shed.lock"))).unwrap();
    assert_eq!(pack1.lock.schema, LOCK_SCHEMA_VERSION_V2);

    let dir2 = TempDir::new("diamond-mod");
    // Change shared_fmt by 1 byte ('1' -> '2'), keeping csv_row, summary_line, report, and ALL CONTRACTS.lock identical.
    write_diamond_with_unused_and_sibling(
        &dir2,
        "pub fn fmt() -> u64 { 2 }\n",
        "pub fn audit() -> u64 { 9 }\n",
        "pub fn other() -> u64 { 7 }\n",
    );
    let ws2 = load_workspace(&dir2.manifest()).unwrap();
    let pack2 = pack_workspace(&ws2, &[], &dir2.path.join("pack"), Some(&dir2.path.join("Shed.lock"))).unwrap();

    let tc = base_toolchain();
    let recipes = BTreeMap::new();
    let ev1 = compute_transitive_evidence(&pack1.lock, &tc, &recipes).unwrap();
    let ev2 = compute_transitive_evidence(&pack2.lock, &tc, &recipes).unwrap();

    assert_eq!(ev1.schema, TRANSITIVE_EVIDENCE_SCHEMA);
    assert_eq!(ev1.kind, TRANSITIVE_EVIDENCE_KIND);
    assert!(!ev1.authorizes_publish);
    assert!(!ev1.signed);

    // Local evidence keys of csv_row, summary_line, and report stay identical (proving local scope!).
    for name in ["csv_row", "summary_line", "report"] {
        let c1 = ev1.find_crate("acme/report", name).unwrap();
        let c2 = ev2.find_crate("acme/report", name).unwrap();
        assert_eq!(
            c1.local_evidence_key_sha256, c2.local_evidence_key_sha256,
            "local key for {name} should remain unchanged"
        );
        // Transitive closure AND proof action key MUST invalidate across the entire diamond!
        assert_ne!(
            c1.transitive_closure_sha256, c2.transitive_closure_sha256,
            "transitive closure for {name} must invalidate when shared_fmt changes"
        );
        assert_ne!(
            c1.proof_action_key_sha256, c2.proof_action_key_sha256,
            "proof action key for {name} must invalidate when shared_fmt changes"
        );
    }

    // shared_fmt itself changed locally and transitively.
    let s1 = ev1.find_crate("acme/report", "shared_fmt").unwrap();
    let s2 = ev2.find_crate("acme/report", "shared_fmt").unwrap();
    assert_ne!(s1.local_evidence_key_sha256, s2.local_evidence_key_sha256);
    assert_ne!(s1.transitive_closure_sha256, s2.transitive_closure_sha256);

    // Report's resolved_dep_edges are in canonical sorted order.
    let r1 = ev1.find_crate("acme/report", "report").unwrap();
    let edge_names: Vec<&str> = r1.resolved_dep_edges.iter().map(|e| e.dep_local_name.as_str()).collect();
    assert_eq!(edge_names, vec!["csv_row", "summary_line"]);

    // Package admission binding also changes because the archive changed.
    assert_ne!(
        ev1.find_package("acme/report").unwrap().binding_sha256,
        ev2.find_package("acme/report").unwrap().binding_sha256,
    );
}

#[test]
fn unused_helper_change_spares_report_closure_but_invalidates_helper_and_package_admission() {
    let dir1 = TempDir::new("unused-base");
    write_diamond_with_unused_and_sibling(
        &dir1,
        "pub fn fmt() -> u64 { 1 }\n",
        "pub fn audit() -> u64 { 9 }\n",
        "pub fn other() -> u64 { 7 }\n",
    );
    let ws1 = load_workspace(&dir1.manifest()).unwrap();
    let pack1 = pack_workspace(&ws1, &[], &dir1.path.join("pack"), None).unwrap();

    let dir2 = TempDir::new("unused-mod");
    write_diamond_with_unused_and_sibling(
        &dir2,
        "pub fn fmt() -> u64 { 1 }\n",
        "pub fn audit() -> u64 { 8 }\n",
        "pub fn other() -> u64 { 7 }\n",
    );
    let ws2 = load_workspace(&dir2.manifest()).unwrap();
    let pack2 = pack_workspace(&ws2, &[], &dir2.path.join("pack"), None).unwrap();

    let tc = base_toolchain();
    let recipes = BTreeMap::from([("acme/report".to_string(), sha256_hex(b"recipe-v1"))]);
    let ev1 = compute_transitive_evidence(&pack1.lock, &tc, &recipes).unwrap();
    let ev2 = compute_transitive_evidence(&pack2.lock, &tc, &recipes).unwrap();

    // Report does not depend on unused_audit, so its transitive closure & proof key are unaffected.
    assert_eq!(
        ev1.find_crate("acme/report", "report").unwrap().transitive_closure_sha256,
        ev2.find_crate("acme/report", "report").unwrap().transitive_closure_sha256,
    );
    assert_eq!(
        ev1.find_crate("acme/report", "report").unwrap().proof_action_key_sha256,
        ev2.find_crate("acme/report", "report").unwrap().proof_action_key_sha256,
    );

    // unused_audit itself MUST invalidate.
    assert_ne!(
        ev1.find_crate("acme/report", "unused_audit").unwrap().transitive_closure_sha256,
        ev2.find_crate("acme/report", "unused_audit").unwrap().transitive_closure_sha256,
    );

    // PackageAdmissionBinding MUST invalidate and explicitly record unused_audit.
    let p1 = ev1.find_package("acme/report").unwrap();
    let p2 = ev2.find_package("acme/report").unwrap();
    assert_eq!(p1.unused_helpers_included, vec!["unused_audit".to_string()]);
    assert_eq!(p1.recipe_sha256, Some(sha256_hex(b"recipe-v1")));
    assert_ne!(p1.archive_sha256, p2.archive_sha256);
    assert_ne!(p1.binding_sha256, p2.binding_sha256);

    // Changing recipe_sha256 alone also invalidates PackageAdmissionBinding while leaving compiler closure untouched.
    let recipes_v2 = BTreeMap::from([("acme/report".to_string(), sha256_hex(b"recipe-v2"))]);
    let ev1_r2 = compute_transitive_evidence(&pack1.lock, &tc, &recipes_v2).unwrap();
    assert_eq!(
        ev1.find_crate("acme/report", "report").unwrap().proof_action_key_sha256,
        ev1_r2.find_crate("acme/report", "report").unwrap().proof_action_key_sha256,
    );
    assert_ne!(
        ev1.find_package("acme/report").unwrap().binding_sha256,
        ev1_r2.find_package("acme/report").unwrap().binding_sha256,
    );
}

#[test]
fn toolchain_changes_invalidate_proof_action_key_while_preserving_closure() {
    let dir = TempDir::new("toolchain");
    write_diamond_with_unused_and_sibling(
        &dir,
        "pub fn fmt() -> u64 { 1 }\n",
        "pub fn audit() -> u64 { 9 }\n",
        "pub fn other() -> u64 { 7 }\n",
    );
    let ws = load_workspace(&dir.manifest()).unwrap();
    let pack = pack_workspace(&ws, &[], &dir.path.join("pack"), None).unwrap();

    let base = base_toolchain();
    let base_ev = compute_transitive_evidence(&pack.lock, &base, &BTreeMap::new()).unwrap();
    let base_report = base_ev.find_crate("acme/report", "report").unwrap();

    // Equivalent reordered checker_flags keep exact same digests.
    let mut reordered = base.clone();
    reordered.checker_flags.reverse();
    let reordered_ev = compute_transitive_evidence(&pack.lock, &reordered, &BTreeMap::new()).unwrap();
    assert_eq!(
        reordered_ev.find_crate("acme/report", "report").unwrap().proof_action_key_sha256,
        base_report.proof_action_key_sha256,
    );

    let variants: Vec<(&str, ToolchainEvidenceBinding)> = vec![
        ("compiler_sha256", {
            let mut t = base.clone();
            t.compiler_sha256 = sha256_hex(b"compiler-binary-v2");
            t
        }),
        ("target_triple", {
            let mut t = base.clone();
            t.target_triple = "aarch64-unknown-linux-gnu".to_string();
            t
        }),
        ("checker_flags", {
            let mut t = base.clone();
            t.checker_flags.push("--fuel=100".to_string());
            t
        }),
        ("assumptions_sha256", {
            let mut t = base.clone();
            t.assumptions_sha256 = sha256_hex(b"stdlib-assumptions-v2");
            t
        }),
        ("build_rules_sha256", {
            let mut t = base.clone();
            t.build_rules_sha256 = sha256_hex(b"bazel-rules-v2");
            t
        }),
    ];

    for (label, variant) in variants {
        let ev = compute_transitive_evidence(&pack.lock, &variant, &BTreeMap::new()).unwrap();
        let rep = ev.find_crate("acme/report", "report").unwrap();
        assert_eq!(
            rep.transitive_closure_sha256, base_report.transitive_closure_sha256,
            "{label} change must preserve transitive_closure_sha256"
        );
        assert_ne!(
            rep.proof_action_key_sha256, base_report.proof_action_key_sha256,
            "{label} change must invalidate proof_action_key_sha256"
        );
    }

    // Mismatched rattle_commit or bazel_version must be rejected outright.
    let mut bad_commit = base.clone();
    bad_commit.rattle_commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string();
    assert!(compute_transitive_evidence(&pack.lock, &bad_commit, &BTreeMap::new()).is_err());

    let mut bad_bazel = base.clone();
    bad_bazel.bazel_version = "8.0.0".to_string();
    assert!(compute_transitive_evidence(&pack.lock, &bad_bazel, &BTreeMap::new()).is_err());
}

#[test]
fn unrelated_sibling_change_leaves_other_package_evidence_unchanged() {
    let dir1 = TempDir::new("sibling-base");
    write_diamond_with_unused_and_sibling(
        &dir1,
        "pub fn fmt() -> u64 { 1 }\n",
        "pub fn audit() -> u64 { 9 }\n",
        "pub fn other() -> u64 { 7 }\n",
    );
    let ws1 = load_workspace(&dir1.manifest()).unwrap();
    let pack1 = pack_workspace(&ws1, &[], &dir1.path.join("pack"), None).unwrap();

    let dir2 = TempDir::new("sibling-mod");
    write_diamond_with_unused_and_sibling(
        &dir2,
        "pub fn fmt() -> u64 { 1 }\n",
        "pub fn audit() -> u64 { 9 }\n",
        "pub fn other() -> u64 { 8 }\n",
    );
    let ws2 = load_workspace(&dir2.manifest()).unwrap();
    let pack2 = pack_workspace(&ws2, &[], &dir2.path.join("pack"), None).unwrap();

    let tc = base_toolchain();
    let ev1 = compute_transitive_evidence(&pack1.lock, &tc, &BTreeMap::new()).unwrap();
    let ev2 = compute_transitive_evidence(&pack2.lock, &tc, &BTreeMap::new()).unwrap();

    // Sibling changed.
    assert_ne!(
        ev1.find_crate("acme/sibling", "acme_sibling").unwrap().transitive_closure_sha256,
        ev2.find_crate("acme/sibling", "acme_sibling").unwrap().transitive_closure_sha256,
    );
    assert_ne!(
        ev1.find_package("acme/sibling").unwrap().binding_sha256,
        ev2.find_package("acme/sibling").unwrap().binding_sha256,
    );

    // Every crate in acme/report and its package admission binding remain 100% identical.
    for name in ["shared_fmt", "csv_row", "summary_line", "report", "unused_audit"] {
        assert_eq!(
            ev1.find_crate("acme/report", name).unwrap(),
            ev2.find_crate("acme/report", name).unwrap(),
        );
    }
    assert_eq!(
        ev1.find_package("acme/report").unwrap(),
        ev2.find_package("acme/report").unwrap(),
    );
}

#[test]
fn anti_spoofing_rejects_local_key_and_separates_policy_decision() {
    let dir = TempDir::new("spoof");
    write_diamond_with_unused_and_sibling(
        &dir,
        "pub fn fmt() -> u64 { 1 }\n",
        "pub fn audit() -> u64 { 9 }\n",
        "pub fn other() -> u64 { 7 }\n",
    );
    let ws = load_workspace(&dir.manifest()).unwrap();
    let pack = pack_workspace(&ws, &[], &dir.path.join("pack"), None).unwrap();
    let tc = base_toolchain();
    let ev = compute_transitive_evidence(&pack.lock, &tc, &BTreeMap::new()).unwrap();
    let report = ev.find_crate("acme/report", "report").unwrap();

    // Valid transitive action key with matching toolchain passes.
    verify_proof_reuse_key(&report.proof_action_key_sha256, report, &tc).unwrap();

    // Bare local evidence_key_sha256 MUST be rejected.
    let err = verify_proof_reuse_key(&report.local_evidence_key_sha256, report, &tc)
        .expect_err("local evidence_key_sha256 must never be accepted as proof action key");
    assert!(
        err.to_string().contains("local evidence_key_sha256"),
        "unexpected error: {err}"
    );

    // Mismatched toolchain must be rejected even when passing the old action key.
    let mut changed_tc = tc.clone();
    changed_tc.compiler_sha256 = sha256_hex(b"other-compiler");
    assert!(verify_proof_reuse_key(&report.proof_action_key_sha256, report, &changed_tc).is_err());

    // Malformed key must be rejected.
    assert!(verify_proof_reuse_key("not-a-digest", report, &tc).is_err());

    // Policy decision stays strictly separate from compiler output.
    let decision = AdmissionEvidenceDecision::new(
        "proved-zero-axioms",
        "hold",
        vec!["manual review required for new package".to_string()],
    );
    assert_eq!(decision.compiler_verdict, "proved-zero-axioms");
    assert_eq!(decision.policy_decision, "hold");
    assert!(!decision.authorizes_publish);
    assert!(!decision.signed);
}

#[test]
fn v1_lock_and_archive_bytes_stay_identical_and_support_transitive_evidence() {
    let dir = TempDir::new("v1-preserve");
    dir.write("LICENSE", "MIT License\n\nCopyright (c) 2026 Golden\n");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"v1-ws\"\nmembers = [\"alpha\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    dir.write(
        "alpha/Shed.toml",
        "schema = 1\n\n[package]\nid = \"golden/alpha\"\ncrate_name = \"golden_alpha\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//alpha:golden_alpha\"\nrattle_std = true\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n\n[dependencies]\n",
    );
    dir.write("alpha/src/lib.rt", "pub fn answer() -> u64 { 42 }\n");
    write_lock(&dir, "alpha/CONTRACTS.lock", "golden_alpha", 1);

    let ws = load_workspace(&dir.manifest()).unwrap();
    let pack_a = pack_workspace(&ws, &[], &dir.path.join("pack-a"), Some(&dir.path.join("a.lock"))).unwrap();
    let pack_b = pack_workspace(&ws, &[], &dir.path.join("pack-b"), Some(&dir.path.join("b.lock"))).unwrap();

    assert_eq!(pack_a.lock.schema, LOCK_SCHEMA_VERSION);
    let rendered_a = render_source_lock_toml(&pack_a.lock).unwrap();
    let rendered_b = render_source_lock_toml(&pack_b.lock).unwrap();
    assert_eq!(rendered_a, rendered_b);
    assert!(!rendered_a.contains("transitive_closure_sha256"));
    assert!(!rendered_a.contains("proof_action_key_sha256"));
    assert!(!rendered_a.contains("evidence_key_sha256"));

    let arch_a = fs::read(dir.path.join("pack-a").join(&pack_a.lock.packages[0].archive)).unwrap();
    let arch_b = fs::read(dir.path.join("pack-b").join(&pack_b.lock.packages[0].archive)).unwrap();
    assert_eq!(arch_a, arch_b);

    // Transitive evidence works cleanly on v1 SourceLocks too!
    let tc = base_toolchain();
    let ev = compute_transitive_evidence(&pack_a.lock, &tc, &BTreeMap::new()).unwrap();
    let alpha = ev.find_crate("golden/alpha", "golden_alpha").unwrap();
    assert_ne!(alpha.local_evidence_key_sha256, alpha.transitive_closure_sha256);
    assert_ne!(alpha.transitive_closure_sha256, alpha.proof_action_key_sha256);
    verify_proof_reuse_key(&alpha.proof_action_key_sha256, alpha, &tc).unwrap();
    assert!(verify_proof_reuse_key(&alpha.local_evidence_key_sha256, alpha, &tc).is_err());
    assert!(ev.find_package("golden/alpha").unwrap().unused_helpers_included.is_empty());
}
