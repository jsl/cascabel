//! Comprehensive tests for Deliverable 1 (evidence-graph integrity & trust-root separation),
//! Deliverable 2 (closed dependency & export graph, availability vs history, public filtering),
//! and Deliverable 3 (deterministic offline builder/validator, empty input, selective invalidation).
//!
//! All data in this file is strictly an isolated synthetic acceptance fixture used ONLY in tests.
//! It is never compiled into default public output or deployable artifacts.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use shed::catalog::{
    compute_private_helper_digest, query_evidence, query_explain, query_inspect, query_plan,
    query_search, render_snapshot_json, AxiomInventory, CapabilityDef, CatalogMode,
    CatalogSnapshot, CheckedExample, CompilerImplementation, DependencyEdge, EvidenceKind,
    EvidenceRecord, EvidenceSummary, EvidenceQuery, ExplainQuery, ImplClassification,
    ImplVerdictRecord, InspectQuery, LicenseInfo, MaintainerInfo, OptionalAttributes,
    PackageCapabilities, PackageRelease, PlanQuery, PrivateHelper, PublicExport, QueryOutcome,
    QueryReason, ReleaseAvailability, ReviewLevel, SearchQuery, SourceEvidenceRef, SourcePin,
    VerdictSet, VerdictState, ALLOWED_REVIEW_LEVEL_LABELS, CATALOG_SNAPSHOT_KIND,
    CATALOG_SNAPSHOT_SCHEMA,
};
use shed::catalog_io::{
    build_snapshot_from_input, parse_catalog_snapshot_json, validate_snapshot,
};
use shed::sha256::sha256_hex;

const PRIMARY_IMPL: &str = "acme-cc/primary@1.0.0";
const SECONDARY_IMPL: &str = "acme-alt/secondary@2.0.0";

fn shed_bin() -> &'static str {
    env!("CARGO_BIN_EXE_shed")
}

fn run_shed(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(shed_bin())
        .args(args)
        .output()
        .expect("failed to execute shed binary");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("shed-public-snapshot-integrity-tests")
        .join(format!("{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn make_impl(
    impl_id: &str,
    target: &str,
    checker_id: Option<&str>,
    rules_seed: &str,
    assumptions_seed: &str,
) -> CompilerImplementation {
    CompilerImplementation {
        impl_id: impl_id.to_string(),
        project: "acme-compiler".to_string(),
        upstream_url: "https://example.org/acme-compiler".to_string(),
        classification: ImplClassification::Independent,
        revision: sha256_hex(format!("rev:{impl_id}").as_bytes())[..40].to_string(),
        binary_sha256: sha256_hex(format!("bin:{impl_id}").as_bytes()),
        host_triple: "x86_64-linux".to_string(),
        target_triple: target.to_string(),
        backend: "native-elf64".to_string(),
        stdlib_id: format!("acme-std@{impl_id}"),
        checker_id: checker_id.map(str::to_string),
        flags: vec!["--locked".to_string(), "--offline".to_string()],
        build_rules_id: "acme-rules@1.0.0/rules.bzl".to_string(),
        rules_digest: Some(sha256_hex(rules_seed.as_bytes())),
        assumptions_digest: Some(sha256_hex(assumptions_seed.as_bytes())),
        synthetic: false,
    }
}

fn make_verdict(
    imp: &CompilerImplementation,
    verdicts: VerdictSet,
    evidence_refs: Vec<String>,
) -> ImplVerdictRecord {
    ImplVerdictRecord {
        impl_id: imp.impl_id.clone(),
        project: imp.project.clone(),
        upstream_url: imp.upstream_url.clone(),
        classification: imp.classification,
        revision: imp.revision.clone(),
        binary_sha256: imp.binary_sha256.clone(),
        host_triple: imp.host_triple.clone(),
        target_triple: imp.target_triple.clone(),
        backend: imp.backend.clone(),
        stdlib_id: imp.stdlib_id.clone(),
        checker_id: imp.checker_id.clone(),
        flags: imp.flags.clone(),
        build_rules_id: imp.build_rules_id.clone(),
        rules_digest: imp.rules_digest.clone(),
        assumptions_digest: imp.assumptions_digest.clone(),
        synthetic: false,
        verdicts,
        verdict_notes: BTreeMap::new(),
        evidence_refs,
        inherited_from: None,
    }
}

fn make_ev(
    id: &str,
    kind: EvidenceKind,
    pkg: &PackageRelease,
    imp: Option<&CompilerImplementation>,
    checker_version: Option<&str>,
    result: VerdictState,
) -> EvidenceRecord {
    EvidenceRecord {
        evidence_id: id.to_string(),
        kind,
        package_id: pkg.package_id.clone(),
        version: pkg.version.clone(),
        source_pin_revision: pkg.source_pin.revision.clone(),
        source_pin_tree_sha256: pkg.source_pin.tree_sha256.clone().unwrap(),
        source_pin_subdir: pkg.source_pin.subdir.clone(),
        archive_sha256: pkg.source_pin.archive_sha256.clone().unwrap(),
        closure_sha256: pkg.source_pin.closure_sha256.clone().unwrap(),
        impl_id: imp.map(|i| i.impl_id.clone()),
        impl_revision: imp.map(|i| i.revision.clone()),
        impl_binary_sha256: imp.map(|i| i.binary_sha256.clone()),
        impl_flags: imp.map(|i| i.flags.clone()).unwrap_or_default(),
        rules_digest: imp.and_then(|i| i.rules_digest.clone()),
        assumptions_digest: imp.and_then(|i| i.assumptions_digest.clone()),
        target_triple: imp.map(|i| i.target_triple.clone()),
        checker_id: if kind == EvidenceKind::ContractProof {
            imp.and_then(|i| i.checker_id.clone())
        } else {
            None
        },
        checker_version: checker_version.map(str::to_string),
        result,
        digest_sha256: sha256_hex(format!("ev:{id}").as_bytes()),
        synthetic: false,
    }
}

fn base_release(
    package_id: &str,
    version: &str,
    subdir: &str,
    review_level: ReviewLevel,
    availability: ReleaseAvailability,
    exports: Vec<PublicExport>,
    default_export: Option<&str>,
    closure_seed: &str,
) -> PackageRelease {
    let rev = sha256_hex(format!("src:{package_id}@{version}").as_bytes())[..40].to_string();
    let tree = sha256_hex(format!("tree:{package_id}@{version}").as_bytes());
    let archive = sha256_hex(format!("archive:{package_id}@{version}").as_bytes());
    let closure = sha256_hex(closure_seed.as_bytes());
    PackageRelease {
        package_id: package_id.to_string(),
        version: version.to_string(),
        summary: format!("Synthetic acceptance release {package_id}@{version}."),
        admitted: true,
        listed: true,
        availability,
        availability_reason: if availability == ReleaseAvailability::Active {
            None
        } else {
            Some("superseded by newer release".to_string())
        },
        demo_visible: false,
        synthetic: false,
        fixture: false,
        grounded_in_real_inputs: false,
        review_level: Some(review_level),
        illustrative_review_level: None,
        admission_evidence_ref: None,
        source_pin: SourcePin {
            repository_url: format!("https://example.org/{package_id}"),
            revision: rev,
            tree_sha256: Some(tree),
            subdir: subdir.to_string(),
            archive_sha256: Some(archive.clone()),
            closure_sha256: Some(closure),
            lockfile_sha256: Some(sha256_hex(format!("lock:{package_id}@{version}").as_bytes())),
            contract_lock_sha256: Some(sha256_hex(format!("cl:{package_id}").as_bytes())),
            contract_lock_status: "locked".to_string(),
            contract_items: Some(3),
            human_approved_contract_digest: true,
        },
        license: LicenseInfo {
            expression: "MIT OR Apache-2.0".to_string(),
            review_bucket: "standard_review".to_string(),
            notice_files: vec!["LICENSE-MIT".to_string()],
        },
        attributes: OptionalAttributes {
            pure_rattle: true,
            native_deps: Vec::new(),
            experimental_features: Vec::new(),
            axiom_inventory: AxiomInventory {
                scope: "package".to_string(),
                package_axioms: Vec::new(),
                stdlib_exclusions: vec!["core".to_string()],
                zero_axioms_claim: false,
            },
            maintainer: MaintainerInfo {
                display: "Acme Test Org".to_string(),
                consent_recorded: true,
            },
        },
        multi_crate: exports.len() > 1,
        default_export: default_export.map(str::to_string),
        public_exports: exports,
        private_helpers: Vec::new(),
        private_helper_count: 0,
        private_helper_digest: None,
        capabilities: PackageCapabilities {
            supported: vec!["data-format".to_string()],
            unsupported: Vec::new(),
        },
        limitations: vec!["Test acceptance fixture only.".to_string()],
        dependencies: Vec::new(),
        examples: vec![CheckedExample {
            example_id: format!("ex-{}-{}", package_id.replace('/', "-"), version),
            export: default_export.unwrap_or("main").to_string(),
            package_id: package_id.to_string(),
            version: version.to_string(),
            pin_sha256: archive,
            target_platform: "x86_64-linux".to_string(),
            impl_id: PRIMARY_IMPL.to_string(),
            synthetic: false,
            title: "Smoke check".to_string(),
            source_code: "fn main() { println!(\"ok\"); }\n".to_string(),
            expected_stdout: "ok\n".to_string(),
            expected_output_bytes_len: Some(3),
            expected_output_sha256: Some(sha256_hex(b"ok\n")),
            expected_output_base64: None,
            limitations: Vec::new(),
            run_mode: "clean-consumer".to_string(),
        }],
        evidence_summary: EvidenceSummary {
            proved_claims: Vec::new(),
            assumptions_remaining: vec!["stdlib core excluded".to_string()],
            platforms_tested: vec!["x86_64-linux".to_string()],
            evidence_refs: Vec::new(),
            approved_for_use: true,
            authorizes_publish: false,
            signed: false,
        },
        implementations: Vec::new(),
        blocker_refs: Vec::new(),
        contract_coverage: None,
    }
}

fn export(name: &str, crate_name: &str, targets: &[&str]) -> PublicExport {
    PublicExport {
        name: name.to_string(),
        crate_name: crate_name.to_string(),
        export: "public".to_string(),
        source_root: format!("crates/{name}/src/lib.rt"),
        declared_targets: targets.iter().map(|s| (*s).to_string()).collect(),
        api_symbols: vec!["run".to_string()],
        public_contract_digest: Some(sha256_hex(format!("contract:{name}").as_bytes())),
    }
}

/// Isolated synthetic acceptance fixture with:
/// - `acme/alpha@1.0.0` (Listed, multi-export with no default_export, active)
/// - `acme/beta@0.9.0` (Tested, yanked historical release)
/// - `acme/beta@1.0.0` (Tested, active, depends on `acme/alpha@1.0.0#core_api`)
/// - `acme/gamma@1.0.0` (Proved, active, private helper stripped to opaque digest/count)
/// - `acme/delta@1.0.0` (Proved, active, separate independent toolchain `SECONDARY_IMPL`)
fn acceptance_snapshot() -> CatalogSnapshot {
    let imp_primary = make_impl(
        PRIMARY_IMPL,
        "x86_64-linux",
        Some("acme-checker"),
        "rules-v1",
        "assumptions-primary-v1",
    );
    let imp_secondary = make_impl(
        SECONDARY_IMPL,
        "x86_64-linux",
        Some("alt-checker"),
        "rules-alt-v1",
        "assumptions-secondary-v1",
    );

    let mut ev_records = Vec::new();

    // 1. acme/alpha@1.0.0 — Listed, multi-export, no default_export
    let mut alpha = base_release(
        "acme/alpha",
        "1.0.0",
        "alpha",
        ReviewLevel::Listed,
        ReleaseAvailability::Active,
        vec![
            export("core_api", "acme_alpha_core", &["x86_64-linux"]),
            export("extra_api", "acme_alpha_extra", &["x86_64-linux"]),
        ],
        None,
        "closure:alpha@1.0.0",
    );
    alpha.examples[0].export = "core_api".to_string();
    alpha.admission_evidence_ref = Some("ev-alpha-adm".to_string());
    alpha.evidence_summary.evidence_refs = vec!["ev-alpha-sal".to_string()];
    alpha.implementations = vec![make_verdict(
        &imp_primary,
        VerdictSet {
            parse_build: VerdictState::Pass,
            run: VerdictState::Untested,
            behavioral_parity: VerdictState::Untested,
            contract_check: VerdictState::Untested,
            artifact_recheck: VerdictState::Untested,
        },
        vec!["ev-alpha-build".to_string()],
    )];
    ev_records.push(make_ev(
        "ev-alpha-adm",
        EvidenceKind::HumanAdmission,
        &alpha,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-alpha-sal",
        EvidenceKind::SourceAuthorshipLicense,
        &alpha,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-alpha-build",
        EvidenceKind::BuildTest,
        &alpha,
        Some(&imp_primary),
        None,
        VerdictState::Pass,
    ));

    // 2. acme/beta@0.9.0 — Tested, Yanked historical release
    let mut beta_old = base_release(
        "acme/beta",
        "0.9.0",
        "beta",
        ReviewLevel::Tested,
        ReleaseAvailability::Yanked,
        vec![export("main", "acme_beta", &["x86_64-linux"])],
        Some("main"),
        "closure:beta@0.9.0",
    );
    beta_old.admission_evidence_ref = Some("ev-beta-09-adm".to_string());
    beta_old.evidence_summary.evidence_refs =
        vec!["ev-beta-09-bt".to_string(), "ev-beta-09-ai".to_string()];
    beta_old.implementations = vec![make_verdict(
        &imp_primary,
        VerdictSet {
            parse_build: VerdictState::Pass,
            run: VerdictState::Pass,
            behavioral_parity: VerdictState::Pass,
            contract_check: VerdictState::Untested,
            artifact_recheck: VerdictState::Pass,
        },
        vec!["ev-beta-09-bt".to_string()],
    )];
    ev_records.push(make_ev(
        "ev-beta-09-adm",
        EvidenceKind::HumanAdmission,
        &beta_old,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-beta-09-bt",
        EvidenceKind::BuildTest,
        &beta_old,
        Some(&imp_primary),
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-beta-09-ai",
        EvidenceKind::AiReview,
        &beta_old,
        None,
        None,
        VerdictState::Pass,
    ));

    // 3. acme/beta@1.0.0 — Tested, Active, depends on acme/alpha@1.0.0#core_api
    let mut beta = base_release(
        "acme/beta",
        "1.0.0",
        "beta",
        ReviewLevel::Tested,
        ReleaseAvailability::Active,
        vec![export("main", "acme_beta", &["x86_64-linux"])],
        Some("main"),
        "closure:beta@1.0.0",
    );
    beta.dependencies = vec![DependencyEdge {
        package_id: "acme/alpha".to_string(),
        version: "1.0.0".to_string(),
        source: "catalog".to_string(),
        selected_export: Some("core_api".to_string()),
        targets: vec!["x86_64-linux".to_string()],
    }];
    beta.admission_evidence_ref = Some("ev-beta-10-adm".to_string());
    beta.evidence_summary.evidence_refs =
        vec!["ev-beta-10-bt".to_string(), "ev-beta-10-ai".to_string()];
    beta.implementations = vec![make_verdict(
        &imp_primary,
        VerdictSet {
            parse_build: VerdictState::Pass,
            run: VerdictState::Pass,
            behavioral_parity: VerdictState::Pass,
            contract_check: VerdictState::Untested,
            artifact_recheck: VerdictState::Pass,
        },
        vec!["ev-beta-10-bt".to_string()],
    )];
    ev_records.push(make_ev(
        "ev-beta-10-adm",
        EvidenceKind::HumanAdmission,
        &beta,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-beta-10-bt",
        EvidenceKind::BuildTest,
        &beta,
        Some(&imp_primary),
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-beta-10-ai",
        EvidenceKind::AiReview,
        &beta,
        None,
        None,
        VerdictState::Pass,
    ));

    // 4. acme/gamma@1.0.0 — Proved, Active, with stripped private helper metadata
    let helper = PrivateHelper {
        name: "internal_secret_helper".to_string(),
        crate_name: "acme_secret_helper_crate".to_string(),
        source_root: "crates/internal_secret_helper/src/lib.rt".to_string(),
        content_sha256: sha256_hex(b"helper-v1"),
        used_by: vec!["main".to_string()],
        unused: false,
    };
    let helper_digest = compute_private_helper_digest(&[helper]).unwrap();
    let mut gamma = base_release(
        "acme/gamma",
        "1.0.0",
        "gamma",
        ReviewLevel::Proved,
        ReleaseAvailability::Active,
        vec![export("main", "acme_gamma", &["x86_64-linux"])],
        Some("main"),
        &format!("closure:gamma@1.0.0:{helper_digest}"),
    );
    gamma.private_helper_count = 1;
    gamma.private_helper_digest = Some(helper_digest);
    gamma.admission_evidence_ref = Some("ev-gamma-adm".to_string());
    gamma.evidence_summary.proved_claims = vec!["total_fn".to_string()];
    gamma.evidence_summary.evidence_refs = vec![
        "ev-gamma-bt".to_string(),
        "ev-gamma-ai".to_string(),
        "ev-gamma-proof".to_string(),
    ];
    gamma.implementations = vec![make_verdict(
        &imp_primary,
        VerdictSet {
            parse_build: VerdictState::Pass,
            run: VerdictState::Pass,
            behavioral_parity: VerdictState::Pass,
            contract_check: VerdictState::Pass,
            artifact_recheck: VerdictState::Pass,
        },
        vec!["ev-gamma-bt".to_string(), "ev-gamma-proof".to_string()],
    )];
    ev_records.push(make_ev(
        "ev-gamma-adm",
        EvidenceKind::HumanAdmission,
        &gamma,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-gamma-bt",
        EvidenceKind::BuildTest,
        &gamma,
        Some(&imp_primary),
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-gamma-ai",
        EvidenceKind::AiReview,
        &gamma,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-gamma-proof",
        EvidenceKind::ContractProof,
        &gamma,
        Some(&imp_primary),
        Some("1.0.0"),
        VerdictState::Pass,
    ));

    // 5. acme/delta@1.0.0 — Proved, Active, unrelated release on SECONDARY_IMPL
    let mut delta = base_release(
        "acme/delta",
        "1.0.0",
        "delta",
        ReviewLevel::Proved,
        ReleaseAvailability::Active,
        vec![export("main", "acme_delta", &["x86_64-linux"])],
        Some("main"),
        "closure:delta@1.0.0",
    );
    delta.examples[0].impl_id = SECONDARY_IMPL.to_string();
    delta.admission_evidence_ref = Some("ev-delta-adm".to_string());
    delta.evidence_summary.proved_claims = vec!["bounds_ok".to_string()];
    delta.evidence_summary.evidence_refs = vec![
        "ev-delta-bt".to_string(),
        "ev-delta-ai".to_string(),
        "ev-delta-proof".to_string(),
    ];
    delta.implementations = vec![make_verdict(
        &imp_secondary,
        VerdictSet {
            parse_build: VerdictState::Pass,
            run: VerdictState::Pass,
            behavioral_parity: VerdictState::Pass,
            contract_check: VerdictState::Pass,
            artifact_recheck: VerdictState::Pass,
        },
        vec!["ev-delta-bt".to_string(), "ev-delta-proof".to_string()],
    )];
    ev_records.push(make_ev(
        "ev-delta-adm",
        EvidenceKind::HumanAdmission,
        &delta,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-delta-bt",
        EvidenceKind::BuildTest,
        &delta,
        Some(&imp_secondary),
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-delta-ai",
        EvidenceKind::AiReview,
        &delta,
        None,
        None,
        VerdictState::Pass,
    ));
    ev_records.push(make_ev(
        "ev-delta-proof",
        EvidenceKind::ContractProof,
        &delta,
        Some(&imp_secondary),
        Some("2.0.0"),
        VerdictState::Pass,
    ));

    CatalogSnapshot {
        schema: CATALOG_SNAPSHOT_SCHEMA,
        kind: CATALOG_SNAPSHOT_KIND.to_string(),
        catalog_mode: CatalogMode::PublicDeployed,
        snapshot_id: "acme-synthetic-acceptance-v1".to_string(),
        generated_at: "2026-12-20T00:00:00Z".to_string(),
        synthetic_data_present: false,
        reference_impl_id: PRIMARY_IMPL.to_string(),
        review_levels_allowed: ALLOWED_REVIEW_LEVEL_LABELS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        source_evidence: vec![SourceEvidenceRef {
            evidence_id: "src-bundle-1".to_string(),
            path_label: "releases/acme-bundle-v1.json".to_string(),
            sha256: sha256_hex(b"acme-bundle-v1"),
            synthetic: false,
        }],
        evidence_records: ev_records,
        capabilities: vec![CapabilityDef {
            id: "data-format".to_string(),
            status: "known".to_string(),
            description: "Structured data formatting".to_string(),
        }],
        implementations: vec![imp_primary, imp_secondary],
        packages: vec![alpha, beta_old, beta, gamma, delta],
    }
}

#[test]
fn acceptance_fixture_validates_and_separates_graph_integrity_from_origin_auth() {
    let snap = acceptance_snapshot();
    let rep = validate_snapshot(&snap);
    assert!(rep.valid, "errors={:?}", rep.errors);
    assert!(rep.evidence_graph_verified);
    assert!(!rep.origin_authenticated);
    assert_eq!(rep.package_count, 5);
    assert_eq!(rep.active_package_count, 4);
    assert!(!rep.empty_catalog);
    assert!(rep.trust_root_note.contains("origin authentication"));
    assert!(rep.errors.is_empty());

    // Strict JSON round-trip preserves exact struct & digest.
    let rendered = render_snapshot_json(&snap);
    let reparsed = parse_catalog_snapshot_json(&rendered).expect("reparse valid");
    assert_eq!(reparsed, snap);
}

#[test]
fn evidence_graph_rejects_unresolved_duplicates_stale_mismatches_and_bad_review_levels() {
    let base = acceptance_snapshot();

    // Unresolved admission_evidence_ref
    let mut s = base.clone();
    s.packages[0].admission_evidence_ref = Some("missing-ev".into());
    assert!(s.validate().unwrap_err().contains("unresolved"));

    // Unresolved summary evidence_ref
    let mut s = base.clone();
    s.packages[0].evidence_summary.evidence_refs.push("missing-ev".into());
    assert!(s.validate().unwrap_err().contains("unresolved"));

    // Unresolved verdict evidence_ref & empty verdict evidence_refs
    let mut s = base.clone();
    s.packages[0].implementations[0].evidence_refs = vec!["missing-verdict-ev".into()];
    assert!(s.validate().unwrap_err().contains("unresolved"));
    let mut s = base.clone();
    s.packages[0].implementations[0].evidence_refs.clear();
    assert!(s.validate().unwrap_err().contains("non-empty evidence_refs"));

    // Duplicate IDs
    let mut s = base.clone();
    let dup_ev = s.evidence_records[0].clone();
    s.evidence_records.push(dup_ev);
    assert!(s.validate().unwrap_err().contains("duplicate evidence_records id"));

    let mut s = base.clone();
    let dup_src = s.source_evidence[0].clone();
    s.source_evidence.push(dup_src);
    assert!(s.validate().unwrap_err().contains("duplicate source_evidence id"));

    let mut s = base.clone();
    let dup_imp = s.implementations[0].clone();
    s.implementations.push(dup_imp);
    assert!(s.validate().unwrap_err().contains("duplicate implementation id"));

    let mut s = base.clone();
    let dup_pkg = s.packages[0].clone();
    s.packages.push(dup_pkg);
    assert!(s.validate().unwrap_err().contains("duplicate package release"));

    let mut s = base.clone();
    let dup_v = s.packages[0].implementations[0].clone();
    s.packages[0].implementations.push(dup_v);
    assert!(s.validate().unwrap_err().contains("duplicate verdict record"));

    // Stale/mismatched evidence record fields (every coordinate!)
    for (field, mutate) in [
        ("package_id", Box::new(|r: &mut EvidenceRecord| r.package_id = "other/pkg".into()) as Box<dyn FnOnce(&mut EvidenceRecord)>),
        ("version", Box::new(|r: &mut EvidenceRecord| r.version = "9.9.9".into())),
        ("source_pin_revision", Box::new(|r: &mut EvidenceRecord| r.source_pin_revision = "0".repeat(40))),
        ("source_pin_tree_sha256", Box::new(|r: &mut EvidenceRecord| r.source_pin_tree_sha256 = "0".repeat(64))),
        ("source_pin_subdir", Box::new(|r: &mut EvidenceRecord| r.source_pin_subdir = "wrong-dir".into())),
        ("archive_sha256", Box::new(|r: &mut EvidenceRecord| r.archive_sha256 = "0".repeat(64))),
        ("closure_sha256", Box::new(|r: &mut EvidenceRecord| r.closure_sha256 = "0".repeat(64))),
        ("impl_id", Box::new(|r: &mut EvidenceRecord| r.impl_id = Some(SECONDARY_IMPL.into()))),
        ("impl_revision", Box::new(|r: &mut EvidenceRecord| r.impl_revision = Some("0".repeat(40)))),
        ("impl_binary_sha256", Box::new(|r: &mut EvidenceRecord| r.impl_binary_sha256 = Some("0".repeat(64)))),
        ("impl_flags", Box::new(|r: &mut EvidenceRecord| r.impl_flags.push("--tampered".into()))),
        ("rules_digest", Box::new(|r: &mut EvidenceRecord| r.rules_digest = Some("0".repeat(64)))),
        ("assumptions_digest", Box::new(|r: &mut EvidenceRecord| r.assumptions_digest = Some("0".repeat(64)))),
        ("target_triple", Box::new(|r: &mut EvidenceRecord| r.target_triple = Some("aarch64-linux".into()))),
    ] {
        let mut s = base.clone();
        let ev = s
            .evidence_records
            .iter_mut()
            .find(|r| r.evidence_id == "ev-gamma-proof")
            .unwrap();
        mutate(ev);
        assert!(
            s.validate().is_err(),
            "mismatching evidence coordinate '{field}' must fail closed"
        );
    }

    // admission_evidence_ref pointing to wrong kind
    let mut s = base.clone();
    s.packages[0].admission_evidence_ref = Some("ev-alpha-sal".into());
    assert!(s.validate().unwrap_err().contains("human_admission"));

    // Missing checker_id / checker_version for proof
    let mut s = base.clone();
    let proof_ev = s
        .evidence_records
        .iter_mut()
        .find(|r| r.evidence_id == "ev-gamma-proof")
        .unwrap();
    proof_ev.checker_id = None;
    assert!(s.validate().unwrap_err().contains("checker_id"));

    let mut s = base.clone();
    let proof_ev = s
        .evidence_records
        .iter_mut()
        .find(|r| r.evidence_id == "ev-gamma-proof")
        .unwrap();
    proof_ev.checker_version = None;
    assert!(s.validate().unwrap_err().contains("checker_version"));

    // Inconsistent review levels: Listed without SourceAuthorshipLicense
    let mut s = base.clone();
    let alpha = s.packages.iter_mut().find(|p| p.package_id == "acme/alpha").unwrap();
    alpha.evidence_summary.evidence_refs = vec!["ev-alpha-adm".into()];
    assert!(s.validate().unwrap_err().contains("source_authorship_license"));

    // Tested without AiReview
    let mut s = base.clone();
    let beta = s
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap();
    beta.evidence_summary.evidence_refs = vec!["ev-beta-10-bt".into()];
    assert!(s.validate().unwrap_err().contains("ai_review"));

    // Tested claiming Proved without proof evidence
    let mut s = base.clone();
    let beta = s
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap();
    beta.review_level = Some(ReviewLevel::Proved);
    assert!(s.validate().unwrap_err().contains("contract_proof"));

    // Trust-root invalid state on error
    let rep = validate_snapshot(&s);
    assert!(!rep.valid);
    assert!(!rep.evidence_graph_verified);
    assert!(!rep.origin_authenticated);
}

#[test]
fn closed_graph_rejects_all_six_bad_edge_cases() {
    let base = acceptance_snapshot();

    // 1. Yanked / Unavailable dependency edge from Active release
    let mut s_yanked = base.clone();
    s_yanked
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap()
        .dependencies = vec![DependencyEdge {
        package_id: "acme/beta".into(),
        version: "0.9.0".into(),
        source: "catalog".into(),
        selected_export: Some("main".into()),
        targets: vec!["x86_64-linux".into()],
    }];
    assert!(s_yanked.validate().unwrap_err().contains("yanked edge"));

    let mut s_unavail = base.clone();
    s_unavail
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/alpha")
        .unwrap()
        .availability = ReleaseAvailability::Unavailable;
    assert!(s_unavail.validate().unwrap_err().contains("unavailable edge"));

    // 2. Orphan edge (missing dependency release)
    let mut s_orphan = base.clone();
    s_orphan
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap()
        .dependencies
        .push(DependencyEdge {
            package_id: "acme/ghost".into(),
            version: "1.0.0".into(),
            source: "catalog".into(),
            selected_export: None,
            targets: Vec::new(),
        });
    assert!(s_orphan.validate().unwrap_err().contains("orphan edge"));

    // 3. Ambiguous edge (multi-export target without selected_export or default_export)
    let mut s_ambig = base.clone();
    s_ambig
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap()
        .dependencies[0]
        .selected_export = None;
    assert!(s_ambig.validate().unwrap_err().contains("ambiguous edge"));

    // Invalid selected_export (not in target's public exports)
    let mut s_bad_exp = base.clone();
    s_bad_exp
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap()
        .dependencies[0]
        .selected_export = Some("private_helper_name".into());
    assert!(s_bad_exp
        .validate()
        .unwrap_err()
        .contains("unknown or non-public export"));

    // 4. Cyclic dependency graph (self-cycle and multi-node cycle A -> B -> A)
    let mut s_self = base.clone();
    s_self
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/gamma")
        .unwrap()
        .dependencies
        .push(DependencyEdge {
            package_id: "acme/gamma".into(),
            version: "1.0.0".into(),
            source: "catalog".into(),
            selected_export: Some("main".into()),
            targets: vec!["x86_64-linux".into()],
        });
    assert!(s_self.validate().unwrap_err().contains("cyclic edge"));

    let mut s_cycle = base.clone();
    s_cycle
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/alpha")
        .unwrap()
        .dependencies
        .push(DependencyEdge {
            package_id: "acme/beta".into(),
            version: "1.0.0".into(),
            source: "catalog".into(),
            selected_export: Some("main".into()),
            targets: vec!["x86_64-linux".into()],
        });
    assert!(s_cycle.validate().unwrap_err().contains("cyclic edge"));

    // 5. Candidate edge (dependency points to unadmitted/non-public release)
    let mut s_cand = base.clone();
    let mut cand_pkg = base_release(
        "acme/cand",
        "0.1.0",
        "cand",
        ReviewLevel::Listed,
        ReleaseAvailability::Active,
        vec![export("main", "acme_cand", &["x86_64-linux"])],
        Some("main"),
        "closure:cand@0.1.0",
    );
    cand_pkg.admitted = false;
    cand_pkg.listed = false;
    cand_pkg.review_level = None;
    s_cand.packages.push(cand_pkg);
    s_cand
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap()
        .dependencies
        .push(DependencyEdge {
            package_id: "acme/cand".into(),
            version: "0.1.0".into(),
            source: "catalog".into(),
            selected_export: Some("main".into()),
            targets: vec!["x86_64-linux".into()],
        });
    let err_cand = s_cand.validate().unwrap_err();
    assert!(
        err_cand.contains("unadmitted") || err_cand.contains("candidate"),
        "unexpected err: {err_cand}"
    );

    // 6. Mismatched platform edge (edge requests target unsupported by dependency)
    let mut s_plat = base.clone();
    s_plat
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap()
        .dependencies[0]
        .targets = vec!["aarch64-linux".into()];
    assert!(s_plat
        .validate()
        .unwrap_err()
        .contains("mismatched platform edge"));
}

#[test]
fn availability_is_separate_from_historical_evidence_discoverability() {
    let snap = acceptance_snapshot();

    // Default search excludes Yanked release acme/beta@0.9.0.
    let s_def = query_search(&snap, &SearchQuery::default());
    let j_def = s_def.to_json_value().to_json_compact();
    assert!(j_def.contains("\"version\":\"1.0.0\""));
    assert!(!j_def.contains("\"version\":\"0.9.0\""));
    assert!(j_def.contains("\"available_for_new_locks\":true"));

    // Opt-in include_unavailable=true discovers historical release clearly marked.
    let s_hist = query_search(
        &snap,
        &SearchQuery {
            query: Some("beta".into()),
            include_unavailable: true,
            ..SearchQuery::default()
        },
    );
    let j_hist = s_hist.to_json_value().to_json_compact();
    assert!(j_hist.contains("\"version\":\"0.9.0\""));
    assert!(j_hist.contains("\"availability\":\"yanked\""));
    assert!(j_hist.contains("\"available_for_new_locks\":false"));

    // inspect, evidence, explain preserve historical evidence discoverability.
    let insp = query_inspect(
        &snap,
        &InspectQuery {
            package_id: "acme/beta".into(),
            version: Some("0.9.0".into()),
            include_synthetic: false,
        },
    );
    assert!(insp.ok);
    let ij = insp.to_json_value().to_json_compact();
    assert!(ij.contains("\"availability\":\"yanked\""));
    assert!(ij.contains("\"available_for_new_locks\":false"));

    let ev = query_evidence(
        &snap,
        &EvidenceQuery {
            package_id: "acme/beta".into(),
            version: Some("0.9.0".into()),
            impl_id: None,
            target_platform: Some("x86_64-linux".into()),
            include_synthetic: false,
        },
    );
    assert!(ev.ok);
    assert!(ev.to_json_value().to_json_compact().contains("\"ev-beta-09-bt\""));

    // plan and explain refuse yanked release for new locks with release_unavailable.
    let pl = query_plan(
        &snap,
        &PlanQuery {
            package_id: "acme/beta".into(),
            version: Some("0.9.0".into()),
            target_platform: Some("x86_64-linux".into()),
            impl_id: None,
            include_synthetic: false,
        },
    );
    assert_eq!(pl.outcome, QueryOutcome::Blocked);
    assert_eq!(pl.reason, QueryReason::ReleaseUnavailable);

    let ex = query_explain(
        &snap,
        &ExplainQuery {
            package_id: "acme/beta".into(),
            version: Some("0.9.0".into()),
            target_platform: Some("x86_64-linux".into()),
            impl_id: None,
            include_synthetic: false,
        },
    );
    assert_eq!(ex.outcome, QueryOutcome::Blocked);
    assert_eq!(ex.reason, QueryReason::ReleaseUnavailable);
}

#[test]
fn private_helper_identities_and_forbidden_paths_are_filtered_in_public_output() {
    let mut snap = acceptance_snapshot();

    // Verify private helper names never appear in public inspect/evidence/plan responses.
    let ev = query_evidence(
        &snap,
        &EvidenceQuery {
            package_id: "acme/gamma".into(),
            version: Some("1.0.0".into()),
            impl_id: None,
            target_platform: Some("x86_64-linux".into()),
            include_synthetic: false,
        },
    );
    let ev_j = ev.to_json_value().to_json_compact();
    assert!(!ev_j.contains("internal_secret_helper"));
    assert!(!ev_j.contains("acme_secret_helper_crate"));
    assert!(ev_j.contains("\"private_helper_count\":1"));
    assert!(ev_j.contains("\"private_helper_digest\":\""));

    // Public validate() rejects non-empty private_helpers directly.
    let mut with_helper = snap.clone();
    with_helper
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/gamma")
        .unwrap()
        .private_helpers
        .push(PrivateHelper {
            name: "internal_secret_helper".into(),
            crate_name: "acme_secret_helper_crate".into(),
            source_root: "crates/internal_secret_helper/src/lib.rt".into(),
            content_sha256: sha256_hex(b"helper-v1"),
            used_by: vec!["main".into()],
            unused: false,
        });
    assert!(with_helper.validate().unwrap_err().contains("private_helpers"));

    // to_public_projection strips private_helpers while preserving count & opaque digest.
    let projected = with_helper.to_public_projection();
    assert!(projected.validate().is_ok(), "{:?}", projected.validate());
    let g_proj = projected
        .packages
        .iter()
        .find(|p| p.package_id == "acme/gamma")
        .unwrap();
    assert!(g_proj.private_helpers.is_empty());
    assert_eq!(g_proj.private_helper_count, 1);
    assert!(g_proj.private_helper_digest.is_some());

    // Forbidden local paths / private refs / demo markers rejected in source_evidence AND examples.
    for bad in [
        "/data/secret/file",
        "/home/alice/repo",
        "/Users/bob/src",
        "/tmp/scratch",
        "file:///etc/passwd",
        "C:\\Users\\alice\\src",
        "synthetic-fixture",
        "SYNTHETIC FIXTURE",
        "demo/mini-report",
    ] {
        let mut s_ev = snap.clone();
        s_ev.source_evidence[0].path_label = bad.to_string();
        assert!(
            s_ev.validate().is_err(),
            "source_evidence path_label '{bad}' must fail closed"
        );

        let mut s_ex = snap.clone();
        s_ex.packages[0].examples[0].source_code = format!("// {bad}\nfn main() {{}}");
        assert!(
            s_ex.validate().is_err(),
            "example source_code containing '{bad}' must fail closed"
        );
    }

    // Demo metadata flags must fail closed in PublicDeployed mode.
    snap.packages[0].demo_visible = true;
    assert!(snap.validate().unwrap_err().contains("demo_visible"));
}

#[test]
fn deterministic_builder_empty_input_and_cli_validator() {
    let base = scratch_dir("builder");

    // 1. Empty real input stays empty (zero invented releases, consent, reviews, signatures).
    let empty_in = base.join("empty-in");
    let empty_out = base.join("empty-out.json");
    fs::create_dir_all(&empty_in).unwrap();
    let built_empty = build_snapshot_from_input(&empty_in, CatalogMode::PublicDeployed)
        .expect("empty public snapshot builds cleanly");
    assert_eq!(built_empty.snapshot.packages.len(), 0);
    assert!(built_empty.snapshot.implementations.is_empty());
    assert!(built_empty.report.empty_catalog);
    assert!(built_empty.report.evidence_graph_verified);
    assert!(!built_empty.report.origin_authenticated);

    let (code, stdout, stderr) = run_shed(&[
        "catalog",
        "build-snapshot",
        "--input",
        empty_in.to_str().unwrap(),
        "--output",
        empty_out.to_str().unwrap(),
        "--mode",
        "public",
    ]);
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(stdout.contains("\"empty_catalog\": true"));
    assert!(stdout.contains("\"package_count\": 0"));
    assert!(stdout.contains("\"origin_authenticated\": false"));

    let (vcode, vstdout, _) = run_shed(&[
        "catalog",
        "validate-snapshot",
        "--snapshot",
        empty_out.to_str().unwrap(),
        "--mode",
        "public",
    ]);
    assert_eq!(vcode, 0);
    assert!(vstdout.contains("\"valid\": true"));
    assert!(vstdout.contains("\"empty_catalog\": true"));

    // Mode mismatch fails validate-snapshot with exit code 1.
    let (mcode, mstdout, _) = run_shed(&[
        "catalog",
        "validate-snapshot",
        "--snapshot",
        empty_out.to_str().unwrap(),
        "--mode",
        "demo",
    ]);
    assert_eq!(mcode, 1);
    assert!(mstdout.contains("catalog_mode mismatch"));

    // 2. Two builds of the same snapshot in reversed input order are byte-identical.
    let snap = acceptance_snapshot();
    let in_file = base.join("snap-in.json");
    let mut rev_snap = snap.clone();
    rev_snap.packages.reverse();
    rev_snap.evidence_records.reverse();
    fs::write(&in_file, render_snapshot_json(&rev_snap)).unwrap();

    let out_a = base.join("out-a.json");
    let out_b = base.join("out-b.json");
    let (c1, s1, e1) = run_shed(&[
        "catalog",
        "build-snapshot",
        "--input",
        in_file.to_str().unwrap(),
        "--output",
        out_a.to_str().unwrap(),
        "--mode",
        "public",
    ]);
    assert_eq!(c1, 0, "stderr={e1}");
    let (c2, s2, e2) = run_shed(&[
        "catalog",
        "build-snapshot",
        "--input",
        in_file.to_str().unwrap(),
        "--output",
        out_b.to_str().unwrap(),
        "--mode",
        "public",
    ]);
    assert_eq!(c2, 0, "stderr={e2}");
    assert_eq!(fs::read_to_string(&out_a).unwrap(), fs::read_to_string(&out_b).unwrap());
    assert_eq!(s1.replace("out-a.json", "X"), s2.replace("out-b.json", "X"));

    // 3. Strict JSON parser rejects duplicate keys, trailing garbage, and depth > 64.
    let dup = r#"{"schema":1,"schema":1}"#;
    assert!(parse_catalog_snapshot_json(dup).unwrap_err().contains("duplicate JSON object key"));
    let trail = format!("{} {{}}", fs::read_to_string(&out_a).unwrap());
    assert!(parse_catalog_snapshot_json(&trail).unwrap_err().contains("trailing bytes"));
    let depth_65 = format!("{}{}", "[".repeat(65), "]".repeat(65));
    assert!(parse_catalog_snapshot_json(&depth_65).unwrap_err().contains("depth exceeded"));
    let depth_64 = format!("{}{}", "[".repeat(64), "]".repeat(64));
    assert!(parse_catalog_snapshot_json(&depth_64).unwrap_err().contains("expected JSON object"));

    // 4. build-snapshot --mode public fails closed without --project when raw input has unadmitted/demo entries.
    let mut dirty_snap = acceptance_snapshot();
    dirty_snap.packages[0].demo_visible = true;
    let dirty_in = base.join("dirty-in.json");
    let dirty_out = base.join("dirty-out.json");
    fs::write(&dirty_in, render_snapshot_json(&dirty_snap)).unwrap();
    let (dc, _, de) = run_shed(&[
        "catalog",
        "build-snapshot",
        "--input",
        dirty_in.to_str().unwrap(),
        "--output",
        dirty_out.to_str().unwrap(),
        "--mode",
        "public",
    ]);
    assert_eq!(dc, 1, "expected fail-closed exit without --project, stderr={de}");
    assert!(!dirty_out.exists(), "failed build must not write output file");

    // With explicit --project, unadmitted/synthetic/demo entries are stripped cleanly.
    let mut proj_in_snap = acceptance_snapshot();
    let mut cand = base_release(
        "acme/unadmitted",
        "0.1.0",
        "unadmitted",
        ReviewLevel::Listed,
        ReleaseAvailability::Active,
        vec![export("main", "acme_unadmitted", &["x86_64-linux"])],
        Some("main"),
        "closure:unadmitted@0.1.0",
    );
    cand.admitted = false;
    cand.listed = false;
    cand.review_level = None;
    proj_in_snap.packages.push(cand);
    let proj_in = base.join("proj-in.json");
    let proj_out = base.join("proj-out.json");
    fs::write(&proj_in, render_snapshot_json(&proj_in_snap)).unwrap();
    let (pc, _, pe) = run_shed(&[
        "catalog",
        "build-snapshot",
        "--input",
        proj_in.to_str().unwrap(),
        "--output",
        proj_out.to_str().unwrap(),
        "--mode",
        "public",
        "--project",
    ]);
    assert_eq!(pc, 0, "expected --project build to succeed, stderr={pe}");
    let projected_text = fs::read_to_string(&proj_out).unwrap();
    assert!(!projected_text.contains("acme/unadmitted"));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn hardened_evidence_digests_verdict_kinds_and_remaining_string_scans() {
    let base = acceptance_snapshot();

    // Empty/invalid digests & revisions must fail closed.
    let mut s = base.clone();
    s.packages[0].source_pin.revision = "   ".into();
    assert!(s.validate().unwrap_err().contains("source_pin.revision"));

    let mut s = base.clone();
    s.implementations[0].revision = "".into();
    assert!(s.validate().unwrap_err().contains("revision"));

    let mut s = base.clone();
    s.implementations[0].binary_sha256 = "not-a-sha256".into();
    assert!(s.validate().unwrap_err().contains("binary_sha256"));

    let mut s = base.clone();
    s.evidence_records[0].digest_sha256 = "bad".into();
    assert!(s.validate().unwrap_err().contains("digest_sha256"));

    let mut s = base.clone();
    s.source_evidence[0].sha256 = "".into();
    assert!(s.validate().unwrap_err().contains("sha256"));

    // Passing build/run verdict cannot be satisfied by CompatibilityVerdict or failing BuildTest.
    let mut s = base.clone();
    let ev = s
        .evidence_records
        .iter_mut()
        .find(|r| r.evidence_id == "ev-beta-10-bt")
        .unwrap();
    ev.kind = EvidenceKind::CompatibilityVerdict;
    assert!(s.validate().unwrap_err().contains("build_test"));

    let mut s = base.clone();
    let ev = s
        .evidence_records
        .iter_mut()
        .find(|r| r.evidence_id == "ev-beta-10-bt")
        .unwrap();
    ev.result = VerdictState::Fail;
    assert!(s.validate().unwrap_err().contains("build_test"));

    // Unbound BuildTest (impl_id: None, target_triple: None) cannot satisfy Tested verdict.
    let mut s = base.clone();
    let ev = s
        .evidence_records
        .iter_mut()
        .find(|r| r.evidence_id == "ev-beta-10-bt")
        .unwrap();
    ev.impl_id = None;
    ev.target_triple = None;
    assert!(s.validate().is_err());

    // Remaining string-field scans catch forbidden paths in dep.targets, verdict fields, and note keys.
    let mut s = base.clone();
    s.packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap()
        .dependencies[0]
        .targets
        .push("/data/leak".into());
    assert!(s.validate().unwrap_err().contains("dependencies.targets"));

    let mut s = base.clone();
    s.packages[0].implementations[0]
        .verdict_notes
        .insert("/tmp/secret-key".into(), "ok".into());
    assert!(s.validate().unwrap_err().contains("verdict_notes.key"));

    let mut s = base.clone();
    s.implementations[0].build_rules_id = "/home/user/rules.bzl".into();
    s.packages[0].implementations[0].build_rules_id = "/home/user/rules.bzl".into();
    assert!(s.validate().unwrap_err().contains("build_rules_id"));

    let mut s = base.clone();
    s.implementations[0].flags.push("--root=/tmp/x".into());
    s.packages[0].implementations[0].flags.push("--root=/tmp/x".into());
    assert!(s.validate().unwrap_err().contains("flags"));
}

#[test]
fn canonicalize_snapshot_sorts_all_nested_collections_deterministically() {
    use shed::catalog_io::canonicalize_snapshot;

    let mut a = acceptance_snapshot();
    let mut b = acceptance_snapshot();

    let alpha_a = a.packages.iter_mut().find(|p| p.package_id == "acme/alpha").unwrap();
    alpha_a.public_exports[0].declared_targets = vec!["z-target".into(), "a-target".into(), "a-target".into()];
    alpha_a.public_exports[0].api_symbols = vec!["zeta".into(), "alpha".into(), "alpha".into()];
    alpha_a.implementations[0].evidence_refs = vec!["ev-b".into(), "ev-a".into(), "ev-a".into()];

    let alpha_b = b.packages.iter_mut().find(|p| p.package_id == "acme/alpha").unwrap();
    alpha_b.public_exports[0].declared_targets = vec!["a-target".into(), "z-target".into()];
    alpha_b.public_exports[0].api_symbols = vec!["alpha".into(), "zeta".into()];
    alpha_b.implementations[0].evidence_refs = vec!["ev-a".into(), "ev-b".into()];

    let beta_a = a
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap();
    beta_a.dependencies.push(DependencyEdge {
        package_id: "acme/alpha".into(),
        version: "1.0.0".into(),
        source: "catalog".into(),
        selected_export: Some("core_api".into()),
        targets: vec!["z-linux".into(), "a-linux".into()],
    });
    let beta_b = b
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/beta" && p.version == "1.0.0")
        .unwrap();
    beta_b.dependencies.insert(
        0,
        DependencyEdge {
            package_id: "acme/alpha".into(),
            version: "1.0.0".into(),
            source: "catalog".into(),
            selected_export: Some("core_api".into()),
            targets: vec!["a-linux".into(), "z-linux".into()],
        },
    );

    let ca = canonicalize_snapshot(a);
    let cb = canonicalize_snapshot(b);
    assert_eq!(render_snapshot_json(&ca), render_snapshot_json(&cb));
}

#[test]
fn changing_one_private_helper_or_toolchain_assumption_invalidates_only_affected_releases() {
    let base = acceptance_snapshot();

    // 1. Change ONE private helper on acme/gamma@1.0.0 -> updates closure_sha256 & private_helper_digest.
    let mut helper_changed = base.clone();
    let new_helper = PrivateHelper {
        name: "internal_secret_helper".into(),
        crate_name: "acme_secret_helper_crate".into(),
        source_root: "crates/internal_secret_helper/src/lib.rt".into(),
        content_sha256: sha256_hex(b"helper-v2-mutated"),
        used_by: vec!["main".into()],
        unused: false,
    };
    let new_helper_digest = compute_private_helper_digest(&[new_helper]).unwrap();
    let new_closure = sha256_hex(format!("closure:gamma@1.0.0:{new_helper_digest}").as_bytes());
    let gamma = helper_changed
        .packages
        .iter_mut()
        .find(|p| p.package_id == "acme/gamma")
        .unwrap();
    gamma.private_helper_digest = Some(new_helper_digest);
    gamma.source_pin.closure_sha256 = Some(new_closure.clone());

    // Old evidence for gamma is now stale and MUST fail closed pointing at acme/gamma@1.0.0.
    let err = helper_changed.validate().unwrap_err();
    assert!(
        err.contains("acme/gamma@1.0.0") && err.contains("closure_sha256"),
        "expected gamma closure_sha256 invalidation, got: {err}"
    );

    // Every OTHER release in the same snapshot stays completely valid without touching its evidence!
    let mut unaffected = helper_changed.clone();
    unaffected.packages.retain(|p| p.package_id != "acme/gamma");
    unaffected
        .evidence_records
        .retain(|r| r.package_id != "acme/gamma");
    assert!(
        unaffected.validate().is_ok(),
        "unrelated releases must stay valid: {:?}",
        unaffected.validate()
    );

    // 2. Change ONE toolchain assumption (assumptions_digest) on PRIMARY_IMPL.
    let mut assumption_changed = base.clone();
    let new_assumption = sha256_hex(b"assumptions-primary-v2");
    assumption_changed
        .implementations
        .iter_mut()
        .find(|i| i.impl_id == PRIMARY_IMPL)
        .unwrap()
        .assumptions_digest = Some(new_assumption);

    let err_a = assumption_changed.validate().unwrap_err();
    assert!(
        err_a.contains("assumptions_digest") || err_a.contains("implementation identity"),
        "expected assumption mismatch error, got: {err_a}"
    );

    // Unrelated release acme/delta@1.0.0 built on SECONDARY_IMPL stays completely valid!
    let mut delta_only = assumption_changed.clone();
    delta_only.packages.retain(|p| p.package_id == "acme/delta");
    delta_only
        .evidence_records
        .retain(|r| r.package_id == "acme/delta");
    delta_only
        .implementations
        .retain(|i| i.impl_id == SECONDARY_IMPL);
    delta_only.reference_impl_id = SECONDARY_IMPL.to_string();
    assert!(
        delta_only.validate().is_ok(),
        "unrelated release on unchanged toolchain must remain valid: {:?}",
        delta_only.validate()
    );
}

#[test]
fn public_contract_coverage_binding_hygiene_and_cross_snapshot_cursor_staleness() {
    use shed::catalog::{
        query_contracts, query_search, ContractBucket, ContractCoverage, ContractCoverageCounts,
        ContractFunctionRecord, ContractsQuery, JsonValue, QueryOutcome, QueryReason,
        ScanCompleteness, SearchQuery, CONTRACT_COVERAGE_SCHEMA,
    };

    let base = acceptance_snapshot();
    let mut with_cov = base.clone();
    let alpha_idx = with_cov
        .packages
        .iter()
        .position(|p| p.package_id == "acme/alpha")
        .unwrap();
    let alpha_tree = with_cov.packages[alpha_idx]
        .source_pin
        .tree_sha256
        .clone()
        .unwrap();
    let alpha_ev_id = with_cov.packages[alpha_idx].evidence_summary.evidence_refs[0].clone();
    let alpha_lock = with_cov.packages[alpha_idx]
        .source_pin
        .contract_lock_sha256
        .clone();

    let valid_cov = ContractCoverage {
        schema_version: CONTRACT_COVERAGE_SCHEMA.to_string(),
        package: "acme/alpha".to_string(),
        crate_name: "acme_alpha".to_string(),
        release: with_cov.packages[alpha_idx].version.clone(),
        implementation: PRIMARY_IMPL.to_string(),
        compiler_revision: None,
        target: "x86_64-linux".to_string(),
        config: None,
        evidence_identity: alpha_ev_id.clone(),
        source_tree_sha256: alpha_tree.clone(),
        scanner_source_tree_sha256: None,
        archive_sha256: None,
        lock_sha256: alpha_lock.clone(),
        inventory_sha256: None,
        scan_completeness: ScanCompleteness::Complete,
        known_denominators: true,
        known_empty_api: false,
        incomplete_reasons: Vec::new(),
        unknown_exports: Vec::new(),
        counts: ContractCoverageCounts {
            reachable_canonical_total: 2,
            ensures_present: 1,
            requires_only: 1,
            neither: 0,
            unresolved: 0,
            defined_public_total: 2,
            duplicate_export_aliases: 0,
        },
        functions: vec![
            ContractFunctionRecord {
                canonical_id: "acme_alpha::f1".to_string(),
                export_paths: vec!["acme_alpha::f1".to_string()],
                file: "src/lib.rt".to_string(),
                line: 10,
                signature: "pub fn f1(x: u64) -> u64".to_string(),
                bucket: ContractBucket::EnsuresPresent,
                requires_clauses: vec!["x < 100".to_string()],
                ensures_clauses: vec!["result >= x".to_string()],
                totality: Some("total".to_string()),
                type_invariants: Vec::new(),
                explicit_trust: Vec::new(),
                proof_status: "proved".to_string(),
                exclusions: Vec::new(),
            },
            ContractFunctionRecord {
                canonical_id: "acme_alpha::f2".to_string(),
                export_paths: vec!["acme_alpha::f2".to_string()],
                file: "src/lib.rt".to_string(),
                line: 20,
                signature: "pub fn f2(x: u64) -> u64".to_string(),
                bucket: ContractBucket::RequiresOnly,
                requires_clauses: vec!["x > 0".to_string()],
                ensures_clauses: Vec::new(),
                totality: Some("total".to_string()),
                type_invariants: Vec::new(),
                explicit_trust: Vec::new(),
                proof_status: "unproved".to_string(),
                exclusions: Vec::new(),
            },
        ],
        traits: Vec::new(),
        types: Vec::new(),
    }
    .with_inventory_sha256();

    // Bind the linked evidence record's digest_sha256 to the canonical inventory_sha256.
    let inv_sha = valid_cov.inventory_sha256.clone().unwrap();
    if let Some(ev) = with_cov
        .evidence_records
        .iter_mut()
        .find(|e| e.evidence_id == alpha_ev_id)
    {
        ev.digest_sha256 = inv_sha.clone();
    }

    with_cov.packages[alpha_idx].contract_coverage = Some(valid_cov.clone());
    assert!(
        with_cov.validate().is_ok(),
        "valid bound contract_coverage must pass: {:?}",
        with_cov.validate()
    );

    // 1. Mismatched package rejected in PublicDeployed (both via inventory_sha256 and package binding)
    let mut bad_pkg = with_cov.clone();
    bad_pkg.packages[alpha_idx]
        .contract_coverage
        .as_mut()
        .unwrap()
        .package = "acme/beta".to_string();
    assert!(bad_pkg.validate().unwrap_err().contains("inventory_sha256 mismatch"));
    {
        let cov = bad_pkg.packages[alpha_idx].contract_coverage.as_mut().unwrap();
        cov.inventory_sha256 = Some(shed::catalog::compute_contract_coverage_sha256(cov));
    }
    assert!(bad_pkg.validate().unwrap_err().contains("does not match package_id"));

    // 2. Mismatched release rejected in PublicDeployed
    let mut bad_rel = with_cov.clone();
    {
        let cov = bad_rel.packages[alpha_idx].contract_coverage.as_mut().unwrap();
        cov.release = "9.9.9".to_string();
        cov.inventory_sha256 = Some(shed::catalog::compute_contract_coverage_sha256(cov));
    }
    assert!(bad_rel.validate().unwrap_err().contains("does not match version"));

    // 3. Stale source_tree_sha256 rejected in PublicDeployed
    let mut bad_tree = with_cov.clone();
    {
        let cov = bad_tree.packages[alpha_idx].contract_coverage.as_mut().unwrap();
        cov.source_tree_sha256 = "0".repeat(64);
        cov.inventory_sha256 = Some(shed::catalog::compute_contract_coverage_sha256(cov));
    }
    assert!(bad_tree
        .validate()
        .unwrap_err()
        .contains("source_tree_sha256 does not match"));

    // 4. Unlinked evidence_identity rejected in PublicDeployed
    let mut bad_ev = with_cov.clone();
    bad_ev.packages[alpha_idx]
        .contract_coverage
        .as_mut()
        .unwrap()
        .evidence_identity = "missing-ev-ref".to_string();
    assert!(bad_ev
        .validate()
        .unwrap_err()
        .contains("not linked in evidence_summary.evidence_refs"));

    // 5b. Missing lock_sha256 rejected when source_pin.contract_lock_sha256 is set (unconditional)
    let mut bad_lock = with_cov.clone();
    bad_lock.packages[alpha_idx]
        .source_pin
        .contract_lock_sha256 = Some("a".repeat(64));
    {
        let cov = bad_lock.packages[alpha_idx].contract_coverage.as_mut().unwrap();
        cov.lock_sha256 = None;
        cov.inventory_sha256 = Some(shed::catalog::compute_contract_coverage_sha256(cov));
    }
    assert!(bad_lock
        .validate()
        .unwrap_err()
        .contains("contract_coverage.lock_sha256 must be present"));

    // 5c. Mismatched evidence record impl_id vs coverage.implementation rejected (unconditional)
    let mut bad_impl = with_cov.clone();
    bad_impl.packages[alpha_idx]
        .evidence_summary
        .evidence_refs
        .push("ev-alpha-build".to_string());
    {
        let cov = bad_impl.packages[alpha_idx].contract_coverage.as_mut().unwrap();
        cov.evidence_identity = "ev-alpha-build".to_string();
        cov.implementation = SECONDARY_IMPL.to_string();
        cov.inventory_sha256 = Some(shed::catalog::compute_contract_coverage_sha256(cov));
    }
    assert!(bad_impl
        .validate()
        .unwrap_err()
        .contains("does not match evidence record impl_id"));

    // 5d. Verify target match + impl miss returns coverage_missing (NOT platform_gap)
    let miss_impl = query_contracts(
        &with_cov,
        &ContractsQuery {
            package_id: "acme/alpha".into(),
            target_platform: Some("x86_64-linux".into()),
            impl_id: Some(SECONDARY_IMPL.into()),
            ..ContractsQuery::default()
        },
    );
    assert_eq!(miss_impl.outcome, QueryOutcome::Blocked);
    assert_eq!(miss_impl.reason, QueryReason::CoverageMissing);

    // 5e. Forbidden host path inside verbatim ensures clause rejected in PublicDeployed
    let mut bad_path = with_cov.clone();
    {
        let cov = bad_path.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        cov.functions[0]
            .ensures_clauses
            .push("loaded(/data/private/secret)".to_string());
        let new_inv = shed::catalog::compute_contract_coverage_sha256(cov);
        cov.inventory_sha256 = Some(new_inv.clone());
        bad_path
            .evidence_records
            .iter_mut()
            .find(|e| e.evidence_id == alpha_ev_id)
            .unwrap()
            .digest_sha256 = new_inv;
    }
    assert!(bad_path.validate().unwrap_err().contains("/data/"));

    // 5f. Stripped ensures_clauses with ensures_present bucket rejected (even if hash recomputed!)
    let mut stripped = with_cov.clone();
    {
        let cov = stripped.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        cov.functions[0].ensures_clauses.clear();
        let new_inv = shed::catalog::compute_contract_coverage_sha256(cov);
        cov.inventory_sha256 = Some(new_inv.clone());
        stripped
            .evidence_records
            .iter_mut()
            .find(|e| e.evidence_id == alpha_ev_id)
            .unwrap()
            .digest_sha256 = new_inv;
    }
    assert!(stripped.validate().unwrap_err().contains("empty ensures_clauses"));

    // 5g. Changed clause text invalidates inventory_sha256 AND stale evidence
    let mut changed_text = with_cov.clone();
    changed_text.packages[alpha_idx]
        .contract_coverage
        .as_mut()
        .unwrap()
        .functions[0]
        .ensures_clauses = vec!["result > 0".to_string()];
    assert!(changed_text
        .validate()
        .unwrap_err()
        .contains("inventory_sha256 mismatch"));
    // Even if inventory_sha256 is recomputed, the old evidence_record digest is now stale!
    let mut stale_ev = changed_text.clone();
    stale_ev.packages[alpha_idx]
        .contract_coverage
        .as_mut()
        .unwrap()
        .inventory_sha256 = Some(shed::catalog::compute_contract_coverage_sha256(
        stale_ev.packages[alpha_idx].contract_coverage.as_ref().unwrap(),
    ));
    assert!(stale_ev.validate().unwrap_err().contains("stale evidence"));

    // 5h. Changed alias (export_paths) invalidates inventory_sha256; duplicate alias rejected
    let mut changed_alias = with_cov.clone();
    changed_alias.packages[alpha_idx]
        .contract_coverage
        .as_mut()
        .unwrap()
        .functions[0]
        .export_paths
        .push("acme_alpha::alias_f1".to_string());
    assert!(changed_alias
        .validate()
        .unwrap_err()
        .contains("inventory_sha256 mismatch"));
    let mut dup_alias = with_cov.clone();
    {
        let cov = dup_alias.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        cov.functions[0]
            .export_paths
            .push("acme_alpha::f1".to_string());
        cov.inventory_sha256 = None;
    }
    assert!(dup_alias
        .validate()
        .unwrap_err()
        .contains("duplicate export_paths"));

    // 5i. Trait method change invalidates inventory_sha256; duplicate trait/fn canonical_id rejected
    let mut with_trait = with_cov.clone();
    with_trait.packages[alpha_idx]
        .contract_coverage
        .as_mut()
        .unwrap()
        .traits
        .push(shed::catalog::ContractTraitRecord {
            canonical_id: "acme_alpha::Scorer".to_string(),
            export_paths: vec!["acme_alpha::Scorer".to_string()],
            file: "src/lib.rt".to_string(),
            line: 50,
            dialect: "rt".to_string(),
            methods: vec![shed::catalog::ContractTraitMethodRecord {
                canonical_id: "acme_alpha::Scorer::score".to_string(),
                name: "score".to_string(),
                export_paths: vec!["acme_alpha::Scorer::score".to_string()],
                signature: "fn score(&self) -> u64".to_string(),
                requires_clauses: Vec::new(),
                ensures_clauses: vec!["result <= 100".to_string()],
                totality: Some("total".to_string()),
            }],
        });
    // Without updating inventory_sha256, adding a trait method MUST fail!
    assert!(with_trait
        .validate()
        .unwrap_err()
        .contains("inventory_sha256 mismatch"));
    {
        let cov = with_trait.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        let new_inv = shed::catalog::compute_contract_coverage_sha256(cov);
        cov.inventory_sha256 = Some(new_inv.clone());
        with_trait
            .evidence_records
            .iter_mut()
            .find(|e| e.evidence_id == alpha_ev_id)
            .unwrap()
            .digest_sha256 = new_inv;
    }
    assert!(with_trait.validate().is_ok());

    let mut dup_fn = with_cov.clone();
    {
        let cov = dup_fn.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        let clone_f = cov.functions[0].clone();
        cov.functions.push(clone_f);
        cov.counts.reachable_canonical_total += 1;
        cov.counts.ensures_present += 1;
        cov.inventory_sha256 = None;
    }
    assert!(dup_fn
        .validate()
        .unwrap_err()
        .contains("duplicate canonical_id"));

    // 5j. scan_completeness=complete rejected with unknown_exports or unresolved > 0
    let mut complete_with_unk = with_cov.clone();
    {
        let cov = complete_with_unk.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        cov.unknown_exports
            .push("macro: emit_row! (src/lib.rt:1)".to_string());
        cov.inventory_sha256 = None;
    }
    assert!(complete_with_unk
        .validate()
        .unwrap_err()
        .contains("cannot claim scan_completeness='complete'"));

    let mut complete_with_unres = with_cov.clone();
    {
        let cov = complete_with_unres.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        cov.functions[0].bucket = ContractBucket::Unresolved;
        cov.counts.ensures_present = 0;
        cov.counts.unresolved = 1;
        cov.inventory_sha256 = None;
    }
    assert!(complete_with_unres
        .validate()
        .unwrap_err()
        .contains("cannot claim scan_completeness='complete'"));

    // 5k. Demo mode ALSO enforces clause-to-bucket consistency (cannot sneak stripped ensures past FixtureDemo)
    let mut demo_stripped = with_cov.clone();
    demo_stripped.catalog_mode = shed::catalog::CatalogMode::FixtureDemo;
    demo_stripped.synthetic_data_present = true;
    {
        let cov = demo_stripped.packages[alpha_idx]
            .contract_coverage
            .as_mut()
            .unwrap();
        cov.functions[0].ensures_clauses.clear();
        cov.inventory_sha256 = None;
    }
    assert!(demo_stripped
        .validate()
        .unwrap_err()
        .contains("empty ensures_clauses"));

    // 6. Cross-snapshot cursor staleness (rollout invalidates cursor!)
    let p1 = query_search(
        &base,
        &SearchQuery {
            limit: Some(1),
            ..SearchQuery::default()
        },
    );
    let cursor = match &p1.data {
        JsonValue::Obj(m) => match m.get("next_cursor") {
            Some(JsonValue::Str(s)) => s.clone(),
            other => panic!("expected next_cursor string, got {other:?}"),
        },
        _ => panic!("expected object data"),
    };
    let stale_rollout = query_search(
        &with_cov,
        &SearchQuery {
            limit: Some(1),
            cursor: Some(cursor),
            ..SearchQuery::default()
        },
    );
    assert_eq!(stale_rollout.outcome, QueryOutcome::InvalidRequest);
    assert_eq!(stale_rollout.reason, QueryReason::StaleCursor);

    // 7. Cross-operation cursor staleness
    let cp1 = query_contracts(
        &with_cov,
        &ContractsQuery {
            package_id: "acme/alpha".into(),
            limit: Some(1),
            ..ContractsQuery::default()
        },
    );
    let c_cursor = match &cp1.data {
        JsonValue::Obj(m) => match m.get("next_cursor") {
            Some(JsonValue::Str(s)) => s.clone(),
            other => panic!("expected contracts next_cursor, got {other:?}"),
        },
        _ => panic!("expected object data"),
    };
    let cross_op = query_search(
        &with_cov,
        &SearchQuery {
            limit: Some(1),
            cursor: Some(c_cursor),
            ..SearchQuery::default()
        },
    );
    assert_eq!(cross_op.outcome, QueryOutcome::InvalidRequest);
    assert_eq!(cross_op.reason, QueryReason::StaleCursor);
}
