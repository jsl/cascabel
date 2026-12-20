//! Built-in offline demonstration catalog snapshot (`z20-offline-v1`, `catalog_mode = "fixture-demo"`).
//!
//! Combines grounded local evidence facts for `shed/csv`, `shed/money`, `shed/xlsx`, and
//! hidden candidate `shed/civil` (`fixture: true`, `grounded_in_real_inputs: true`,
//! `admitted: false`, `listed: false`, `review_level: null`) with unmistakably synthetic fixtures:
//! - `demo/mini-report@0.1.0` and `0.1.1` (`synthetic: true`, `fixture: true`, `grounded_in_real_inputs: false`)
//! - `synth/rattle-alt-llvm@0.1.0-synth` (`classification: "independent"`, `synthetic: true`)
//!
//! None of these demo records are live-admitted or carry maintainer consent.
//! Only `Listed`, `Tested`, and `Proved` (or `None`) may appear in `review_level` or
//! `illustrative_review_level`. No private inbox leads or local checkout paths are included.

use std::collections::BTreeMap;

use crate::catalog::{
    compute_private_helper_digest, AxiomInventory, CapabilityDef, CatalogMode, CatalogSnapshot,
    CheckedExample, CompilerImplementation, ContractBucket, ContractCoverage,
    ContractCoverageCounts, ContractFunctionRecord, DependencyEdge, EvidenceSummary,
    ImplClassification, ImplVerdictRecord, LicenseInfo, MaintainerInfo, OptionalAttributes,
    PackageCapabilities, PackageRelease, PrivateHelper, PublicExport, ReleaseAvailability,
    ReviewLevel, ScanCompleteness, SourceEvidenceRef, SourcePin, UnsupportedCapability, VerdictSet,
    VerdictState, ALLOWED_REVIEW_LEVEL_LABELS, CATALOG_SNAPSHOT_KIND, CATALOG_SNAPSHOT_SCHEMA,
    CONTRACT_COVERAGE_SCHEMA,
};
use crate::sha256::sha256_hex;

pub const REFERENCE_IMPL_ID: &str = "anthropics/rattle@3237c1496bb7";
pub const SYNTH_IMPL_ID: &str = "synth/rattle-alt-llvm@0.1.0-synth";
pub const DEFAULT_TARGET_TRIPLE: &str = "x86_64-linux";

fn reference_impl() -> CompilerImplementation {
    CompilerImplementation {
        impl_id: REFERENCE_IMPL_ID.to_string(),
        project: "rattle".to_string(),
        upstream_url: "https://github.com/anthropics/rattle".to_string(),
        classification: ImplClassification::Reference,
        revision: "3237c1496bb7566637d2bacf51c67d8c984d4e56".to_string(),
        binary_sha256: "f33002fbf311d44a0c1d4df229dbcbed5bdb06e401a992fb12f615fdc35747e0"
            .to_string(),
        host_triple: "x86_64-linux".to_string(),
        target_triple: "x86_64-linux".to_string(),
        backend: "rattle-native-elf64".to_string(),
        stdlib_id: "rattle-std@3237c1496bb7".to_string(),
        checker_id: Some("antt@3237c1496bb7".to_string()),
        flags: vec![
            "--repository_disable_download".to_string(),
            "--mode=bazel-libraries".to_string(),
        ],
        build_rules_id: "rattle-bazel@3237c1496bb7/rules.bzl".to_string(),
        rules_digest: None,
        assumptions_digest: None,
        synthetic: false,
    }
}

fn synthetic_alt_impl() -> CompilerImplementation {
    CompilerImplementation {
        impl_id: SYNTH_IMPL_ID.to_string(),
        project: "rattle-alt-llvm (SYNTHETIC FIXTURE)".to_string(),
        upstream_url: "https://example.invalid/synthetic/rattle-alt-llvm".to_string(),
        classification: ImplClassification::Independent,
        revision: "0000000000000000000000000000000000000001".to_string(),
        binary_sha256: "0000000000000000000000000000000000000000000000000000000000000001"
            .to_string(),
        host_triple: "x86_64-linux".to_string(),
        target_triple: "x86_64-linux".to_string(),
        backend: "synthetic-llvm-ir".to_string(),
        stdlib_id: "synth-alt-std@0.1.0".to_string(),
        checker_id: None,
        flags: vec!["--compile-only".to_string(), "--no-proofs".to_string()],
        build_rules_id: "synth-rules@0.1.0".to_string(),
        rules_digest: None,
        assumptions_digest: None,
        synthetic: true,
    }
}

fn verdict_record(
    imp: &CompilerImplementation,
    verdicts: VerdictSet,
    notes: &[(&str, &str)],
    evidence_refs: &[&str],
) -> ImplVerdictRecord {
    let mut verdict_notes = BTreeMap::new();
    for (k, v) in notes {
        verdict_notes.insert((*k).to_string(), (*v).to_string());
    }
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
        synthetic: imp.synthetic,
        verdicts,
        verdict_notes,
        evidence_refs: evidence_refs.iter().map(|s| (*s).to_string()).collect(),
        inherited_from: None,
    }
}

fn std_axiom_inventory() -> AxiomInventory {
    AxiomInventory {
        scope: "package_and_direct_checked_targets".to_string(),
        package_axioms: Vec::new(),
        stdlib_exclusions: vec!["alloc".to_string(), "core".to_string(), "std".to_string()],
        zero_axioms_claim: false,
    }
}

fn synthetic_mini_report_coverage(version: &str, contract_lock_sha256: &str) -> ContractCoverage {
    if version == "0.1.0" {
        ContractCoverage {
            schema_version: CONTRACT_COVERAGE_SCHEMA.to_string(),
            package: "demo/mini-report".to_string(),
            crate_name: "mini_report".to_string(),
            release: "0.1.0".to_string(),
            implementation: REFERENCE_IMPL_ID.to_string(),
            compiler_revision: None,
            target: DEFAULT_TARGET_TRIPLE.to_string(),
            config: None,
            evidence_identity: "synthetic-mini-report-cov-0.1.0".to_string(),
            source_tree_sha256: sha256_hex(b"demo/mini-report@0.1.0:synthetic-tree"),
            scanner_source_tree_sha256: None,
            archive_sha256: None,
            lock_sha256: Some(contract_lock_sha256.to_string()),
            inventory_sha256: None,
            scan_completeness: ScanCompleteness::Complete,
            known_denominators: true,
            known_empty_api: false,
            incomplete_reasons: Vec::new(),
            unknown_exports: Vec::new(),
            counts: ContractCoverageCounts {
                reachable_canonical_total: 4,
                ensures_present: 2,
                requires_only: 1,
                neither: 1,
                unresolved: 0,
                defined_public_total: 4,
                duplicate_export_aliases: 0,
            },
            functions: vec![
                ContractFunctionRecord {
                    canonical_id: "mini_report::format_row".to_string(),
                    export_paths: vec!["mini_report::format_row".to_string()],
                    file: "src/format.rt".to_string(),
                    line: 14,
                    signature: "pub fn format_row(idx: u64, val: u64) -> String".to_string(),
                    bucket: ContractBucket::Neither,
                    requires_clauses: Vec::new(),
                    ensures_clauses: Vec::new(),
                    totality: Some("total".to_string()),
                    type_invariants: Vec::new(),
                    explicit_trust: vec!["synthetic-fixture-note".to_string()],
                    proof_status: "unknown".to_string(),
                    exclusions: Vec::new(),
                },
                ContractFunctionRecord {
                    canonical_id: "mini_report::normalize_header".to_string(),
                    export_paths: vec!["mini_report::normalize_header".to_string()],
                    file: "src/format.rt".to_string(),
                    line: 5,
                    signature: "pub fn normalize_header(raw: &str) -> String".to_string(),
                    bucket: ContractBucket::RequiresOnly,
                    requires_clauses: vec!["!raw.is_empty()".to_string()],
                    ensures_clauses: Vec::new(),
                    totality: Some("total".to_string()),
                    type_invariants: Vec::new(),
                    explicit_trust: Vec::new(),
                    proof_status: "unproved".to_string(),
                    exclusions: Vec::new(),
                },
                ContractFunctionRecord {
                    canonical_id: "mini_report::render".to_string(),
                    export_paths: vec!["mini_report::render".to_string()],
                    file: "src/lib.rt".to_string(),
                    line: 12,
                    signature: "pub fn render(rows: &[u64]) -> String".to_string(),
                    bucket: ContractBucket::EnsuresPresent,
                    requires_clauses: vec!["rows.len() <= 1024".to_string()],
                    ensures_clauses: vec!["result.len() >= 1".to_string()],
                    totality: None,
                    type_invariants: Vec::new(),
                    explicit_trust: Vec::new(),
                    proof_status: "proved".to_string(),
                    exclusions: Vec::new(),
                },
                ContractFunctionRecord {
                    canonical_id: "mini_report::sum_cents".to_string(),
                    export_paths: vec!["mini_report::sum_cents".to_string()],
                    file: "src/lib.rt".to_string(),
                    line: 28,
                    signature: "pub fn sum_cents(rows: &[u64]) -> u64".to_string(),
                    bucket: ContractBucket::EnsuresPresent,
                    requires_clauses: Vec::new(),
                    ensures_clauses: vec!["result >= 0".to_string()],
                    totality: Some("total".to_string()),
                    type_invariants: Vec::new(),
                    explicit_trust: Vec::new(),
                    proof_status: "proved".to_string(),
                    exclusions: Vec::new(),
                },
            ],
            traits: Vec::new(),
            types: Vec::new(),
        }
        .with_inventory_sha256()
    } else {
        ContractCoverage {
            schema_version: CONTRACT_COVERAGE_SCHEMA.to_string(),
            package: "demo/mini-report".to_string(),
            crate_name: "mini_report".to_string(),
            release: version.to_string(),
            implementation: REFERENCE_IMPL_ID.to_string(),
            compiler_revision: None,
            target: DEFAULT_TARGET_TRIPLE.to_string(),
            config: None,
            evidence_identity: format!("synthetic-mini-report-cov-{version}"),
            source_tree_sha256: sha256_hex(format!("demo/mini-report@{version}:synthetic-tree").as_bytes()),
            scanner_source_tree_sha256: None,
            archive_sha256: None,
            lock_sha256: Some(contract_lock_sha256.to_string()),
            inventory_sha256: None,
            scan_completeness: ScanCompleteness::Incomplete,
            known_denominators: false,
            known_empty_api: false,
            incomplete_reasons: vec!["macro_expansion_unknown: emit_row!".to_string()],
            unknown_exports: vec!["pub use mini_report::generated::*".to_string()],
            counts: ContractCoverageCounts {
                reachable_canonical_total: 5,
                ensures_present: 1,
                requires_only: 2,
                neither: 2,
                unresolved: 0,
                defined_public_total: 5,
                duplicate_export_aliases: 1,
            },
            functions: vec![
                ContractFunctionRecord {
                    canonical_id: "mini_report::export_summary".to_string(),
                    export_paths: vec!["mini_report::export_summary".to_string()],
                    file: "src/export.rt".to_string(),
                    line: 8,
                    signature: "pub fn export_summary(rows: &[u64]) -> String".to_string(),
                    bucket: ContractBucket::Neither,
                    requires_clauses: Vec::new(),
                    ensures_clauses: Vec::new(),
                    totality: None,
                    type_invariants: Vec::new(),
                    explicit_trust: Vec::new(),
                    proof_status: "unproved".to_string(),
                    exclusions: vec!["unproved-module:export".to_string()],
                },
                ContractFunctionRecord {
                    canonical_id: "mini_report::format_row".to_string(),
                    export_paths: vec!["mini_report::format_row".to_string()],
                    file: "src/format.rt".to_string(),
                    line: 14,
                    signature: "pub fn format_row(idx: u64, val: u64) -> String".to_string(),
                    bucket: ContractBucket::Neither,
                    requires_clauses: Vec::new(),
                    ensures_clauses: Vec::new(),
                    totality: Some("total".to_string()),
                    type_invariants: Vec::new(),
                    explicit_trust: vec!["synthetic-fixture-note".to_string()],
                    proof_status: "unknown".to_string(),
                    exclusions: Vec::new(),
                },
                ContractFunctionRecord {
                    canonical_id: "mini_report::normalize_header".to_string(),
                    export_paths: vec!["mini_report::normalize_header".to_string()],
                    file: "src/format.rt".to_string(),
                    line: 5,
                    signature: "pub fn normalize_header(raw: &str) -> String".to_string(),
                    bucket: ContractBucket::RequiresOnly,
                    requires_clauses: vec!["!raw.is_empty()".to_string()],
                    ensures_clauses: Vec::new(),
                    totality: Some("total".to_string()),
                    type_invariants: Vec::new(),
                    explicit_trust: Vec::new(),
                    proof_status: "unproved".to_string(),
                    exclusions: Vec::new(),
                },
                ContractFunctionRecord {
                    canonical_id: "mini_report::render".to_string(),
                    export_paths: vec![
                        "mini_report::prelude::render".to_string(),
                        "mini_report::render".to_string(),
                    ],
                    file: "src/lib.rt".to_string(),
                    line: 12,
                    signature: "pub fn render(rows: &[u64]) -> String".to_string(),
                    bucket: ContractBucket::EnsuresPresent,
                    requires_clauses: vec!["rows.len() <= 1024".to_string()],
                    ensures_clauses: vec!["result.len() > 0".to_string()],
                    totality: None,
                    type_invariants: Vec::new(),
                    explicit_trust: Vec::new(),
                    proof_status: "proved".to_string(),
                    exclusions: Vec::new(),
                },
                ContractFunctionRecord {
                    canonical_id: "mini_report::sum_cents".to_string(),
                    export_paths: vec!["mini_report::sum_cents".to_string()],
                    file: "src/lib.rt".to_string(),
                    line: 28,
                    signature: "pub fn sum_cents(rows: &[u64]) -> u64".to_string(),
                    bucket: ContractBucket::RequiresOnly,
                    requires_clauses: vec!["rows.len() > 0".to_string()],
                    ensures_clauses: Vec::new(),
                    totality: Some("total".to_string()),
                    type_invariants: Vec::new(),
                    explicit_trust: vec!["axiom:unchecked_cast".to_string()],
                    proof_status: "unproved".to_string(),
                    exclusions: Vec::new(),
                },
            ],
            traits: Vec::new(),
            types: Vec::new(),
        }
        .with_inventory_sha256()
    }
}

fn build_mini_report_release(
    version: &str,
    archive_sha256: &str,
    shared_fmt_body: &[u8],
    ref_imp: &CompilerImplementation,
    synth_imp: &CompilerImplementation,
) -> PackageRelease {
    let shared_contract_digest = sha256_hex(b"pub fn combined_report(v: u64) -> u64");
    let helpers = vec![
        PrivateHelper {
            name: "shared_fmt".to_string(),
            crate_name: "demo_shared_fmt".to_string(),
            source_root: "crates/shared_fmt/src/lib.rt".to_string(),
            content_sha256: sha256_hex(shared_fmt_body),
            used_by: vec!["report".to_string()],
            unused: false,
        },
        PrivateHelper {
            name: "csv_row".to_string(),
            crate_name: "demo_csv_row".to_string(),
            source_root: "crates/csv_row/src/lib.rt".to_string(),
            content_sha256: sha256_hex(b"pub fn fmt_row(v: u64) -> u64 { v + 3 }"),
            used_by: vec!["report".to_string()],
            unused: false,
        },
        PrivateHelper {
            name: "summary_line".to_string(),
            crate_name: "demo_summary_line".to_string(),
            source_root: "crates/summary_line/src/lib.rt".to_string(),
            content_sha256: sha256_hex(b"pub fn fmt_summary(v: u64) -> u64 { v + 5 }"),
            used_by: vec!["report".to_string()],
            unused: false,
        },
        PrivateHelper {
            name: "unused_audit".to_string(),
            crate_name: "demo_unused_audit".to_string(),
            source_root: "crates/unused_audit/src/lib.rt".to_string(),
            content_sha256: sha256_hex(b"pub fn audit_tag() -> u64 { 0 }"),
            used_by: Vec::new(),
            unused: true,
        },
    ];
    let helpers_digest = compute_private_helper_digest(&helpers);
    let helpers_count = helpers.len() as u32;
    PackageRelease {
        package_id: "demo/mini-report".to_string(),
        version: version.to_string(),
        summary: "SYNTHETIC FIXTURE: multi-crate report checksum with private helper crates."
            .to_string(),
        admitted: false,
        listed: false,
        availability: ReleaseAvailability::Active,
        availability_reason: None,
        demo_visible: true,
        synthetic: true,
        fixture: true,
        grounded_in_real_inputs: false,
        review_level: None,
        illustrative_review_level: None,
        admission_evidence_ref: None,
        source_pin: SourcePin {
            repository_url: "https://example.invalid/synthetic/demo-mini-report".to_string(),
            revision: if version == "0.1.0" {
                "1111111111111111111111111111111111111110".to_string()
            } else {
                "1111111111111111111111111111111111111111".to_string()
            },
            tree_sha256: None,
            subdir: "demo/mini-report".to_string(),
            archive_sha256: Some(archive_sha256.to_string()),
            closure_sha256: None,
            lockfile_sha256: Some(sha256_hex(format!("demo-mini-report-lock-{}", version).as_bytes())),
            contract_lock_sha256: Some(shared_contract_digest.clone()),
            contract_lock_status: "synthetic-fixture".to_string(),
            contract_items: Some(1),
            human_approved_contract_digest: false,
        },
        license: LicenseInfo {
            expression: "MIT OR Apache-2.0".to_string(),
            review_bucket: "synthetic_fixture".to_string(),
            notice_files: Vec::new(),
        },
        attributes: OptionalAttributes {
            pure_rattle: true,
            native_deps: Vec::new(),
            experimental_features: Vec::new(),
            axiom_inventory: AxiomInventory {
                scope: "synthetic_fixture_only".to_string(),
                package_axioms: Vec::new(),
                stdlib_exclusions: Vec::new(),
                zero_axioms_claim: false,
            },
            maintainer: MaintainerInfo {
                display: "SYNTHETIC FIXTURE (A7 multi-crate)".to_string(),
                consent_recorded: false,
            },
        },
        multi_crate: true,
        default_export: Some("report".to_string()),
        public_exports: vec![PublicExport {
            name: "report".to_string(),
            crate_name: "demo_mini_report".to_string(),
            export: "public".to_string(),
            source_root: "crates/report/src/lib.rt".to_string(),
            declared_targets: vec!["x86_64-linux".to_string()],
            api_symbols: vec!["combined_report".to_string()],
            public_contract_digest: Some(shared_contract_digest.clone()),
        }],
        private_helpers: helpers,
        private_helper_count: helpers_count,
        private_helper_digest: helpers_digest,
        capabilities: PackageCapabilities {
            supported: vec!["report-summary".to_string()],
            unsupported: Vec::new(),
        },
        limitations: vec![
            "SYNTHETIC FIXTURE: not a real catalog package.".to_string(),
            "Private helpers (shared_fmt, csv_row, summary_line, unused_audit) are hidden from public imports but included in evidence closure.".to_string(),
        ],
        dependencies: Vec::new(),
        examples: vec![CheckedExample {
            example_id: format!("demo-mini-report-{}", version),
            export: "report".to_string(),
            package_id: "demo/mini-report".to_string(),
            version: version.to_string(),
            pin_sha256: archive_sha256.to_string(),
            target_platform: "x86_64-linux".to_string(),
            impl_id: REFERENCE_IMPL_ID.to_string(),
            synthetic: true,
            title: format!("SYNTHETIC multi-crate report checksum ({})", version),
            source_code: "use demo_mini_report::combined_report;\nfn main() { println!(\"REPORT={}\", combined_report(10)); }\n".to_string(),
            expected_stdout: if version == "0.1.0" {
                "REPORT=222\n".to_string()
            } else {
                "REPORT=224\n".to_string()
            },
            expected_output_bytes_len: Some(11),
            expected_output_sha256: Some(sha256_hex(if version == "0.1.0" {
                b"REPORT=222\n"
            } else {
                b"REPORT=224\n"
            })),
            expected_output_base64: None,
            limitations: vec!["SYNTHETIC FIXTURE only.".to_string()],
            run_mode: "synthetic-fixture".to_string(),
        }],
        evidence_summary: EvidenceSummary {
            proved_claims: vec![format!(
                "SYNTHETIC FIXTURE ({}): public export `report` depends on private helpers included in evidence closure.",
                version
            )],
            assumptions_remaining: vec!["Synthetic fixture only; not a real admission.".to_string()],
            platforms_tested: vec!["x86_64-linux".to_string()],
            evidence_refs: vec![if version == "0.1.0" {
                "a7-mini-report-archive".to_string()
            } else {
                "a7-mini-report-helper-edit".to_string()
            }],
            approved_for_use: false,
            authorizes_publish: false,
            signed: false,
        },
        implementations: vec![
            verdict_record(
                ref_imp,
                VerdictSet {
                    parse_build: VerdictState::Pass,
                    run: VerdictState::Pass,
                    behavioral_parity: VerdictState::Pass,
                    contract_check: VerdictState::Untested,
                    artifact_recheck: VerdictState::Untested,
                },
                &[(
                    "parse_build",
                    "SYNTHETIC FIXTURE: multi-crate layout matching A7 exercise.",
                )],
                &["a7-mini-report-archive"],
            ),
            verdict_record(
                synth_imp,
                VerdictSet {
                    parse_build: VerdictState::Pass,
                    run: VerdictState::Pass,
                    behavioral_parity: VerdictState::Fail,
                    contract_check: VerdictState::Unsupported,
                    artifact_recheck: VerdictState::Untested,
                },
                &[
                    (
                        "behavioral_parity",
                        "SYNTHETIC: output checksum differs from reference multi-crate build.",
                    ),
                    (
                        "contract_check",
                        "SYNTHETIC: checker_id is null; proof checking unavailable.",
                    ),
                ],
                &["synthetic-alt-llvm"],
            ),
        ],
        blocker_refs: Vec::new(),
        contract_coverage: Some(synthetic_mini_report_coverage(version, &shared_contract_digest)),
    }
}

/// Constructs the deterministic offline catalog snapshot (`z20-offline-v1`).
pub fn builtin_catalog_snapshot() -> CatalogSnapshot {
    let ref_imp = reference_impl();
    let synth_imp = synthetic_alt_impl();

    let csv_pkg = PackageRelease {
        package_id: "shed/csv".to_string(),
        version: "0.1.0".to_string(),
        summary: "RFC 4180 delimited writer/export only (no CSV parser or import API).".to_string(),
        admitted: false,
        listed: false,
        availability: ReleaseAvailability::Active,
        availability_reason: None,
        demo_visible: true,
        synthetic: false,
        fixture: true,
        grounded_in_real_inputs: true,
        review_level: None,
        illustrative_review_level: Some(ReviewLevel::Tested),
        admission_evidence_ref: None,
        source_pin: SourcePin {
            repository_url: "https://github.com/jsl/cascabel".to_string(),
            revision: "f51a23eb4eebc3ccd5e2b96ac2fddd7a14d6af16".to_string(),
            tree_sha256: None,
            subdir: "csv".to_string(),
            archive_sha256: Some(
                "f73691f12fb7144f40acd261f1b3ff590a4d14f8e89ff196423835e5ac36069e".to_string(),
            ),
            closure_sha256: None,
            lockfile_sha256: Some(
                "dc87f36f8f9c02a4b62bc05f0a23a9bb961644e554c86fabeef13de0383f0da5".to_string(),
            ),
            contract_lock_sha256: Some(
                "0300ae16f304905c37beb7189698b4a5e336ee67c7f24294ddb28cc339b9a342".to_string(),
            ),
            contract_lock_status: "locked".to_string(),
            contract_items: Some(14),
            human_approved_contract_digest: true,
        },
        license: LicenseInfo {
            expression: "MIT OR Apache-2.0".to_string(),
            review_bucket: "standard_review".to_string(),
            notice_files: Vec::new(),
        },
        attributes: OptionalAttributes {
            pure_rattle: true,
            native_deps: Vec::new(),
            experimental_features: Vec::new(),
            axiom_inventory: std_axiom_inventory(),
            maintainer: MaintainerInfo {
                display: "Shed / Cascabel (pilot)".to_string(),
                consent_recorded: false,
            },
        },
        multi_crate: false,
        default_export: Some("cascabel_csv".to_string()),
        public_exports: vec![PublicExport {
            name: "csv".to_string(),
            crate_name: "cascabel_csv".to_string(),
            export: "public".to_string(),
            source_root: "src/lib.rt".to_string(),
            declared_targets: vec!["x86_64-linux".to_string()],
            api_symbols: vec![
                "Delimiter".to_string(),
                "encode".to_string(),
                "formula_risk".to_string(),
                "needs_quotes".to_string(),
                "push_field".to_string(),
                "push_row".to_string(),
                "push_utf8_bom".to_string(),
            ],
            public_contract_digest: Some(
                "0300ae16f304905c37beb7189698b4a5e336ee67c7f24294ddb28cc339b9a342".to_string(),
            ),
        }],
        private_helpers: Vec::new(),
        private_helper_count: 0,
        private_helper_digest: None,
        capabilities: PackageCapabilities {
            supported: vec!["csv-export".to_string()],
            unsupported: vec![UnsupportedCapability {
                capability: "csv-import".to_string(),
                reason: "Writer only; there is no parser in this crate (csv/USAGE.md).".to_string(),
            }],
        },
        limitations: vec![
            "Export/writer only; no CSV parser or import API.".to_string(),
            "No automatic formula neutralization; caller must inspect formula_risk(field).".to_string(),
            "No streaming I/O or UTF-16 support.".to_string(),
            "Stale doc note: csv/PROOF-STATUS.md predates CONTRACTS.lock approval.".to_string(),
        ],
        dependencies: Vec::new(),
        examples: vec![CheckedExample {
            example_id: "csv-export-smoke".to_string(),
            export: "csv".to_string(),
            package_id: "shed/csv".to_string(),
            version: "0.1.0".to_string(),
            pin_sha256: "dc87f36f8f9c02a4b62bc05f0a23a9bb961644e554c86fabeef13de0383f0da5"
                .to_string(),
            target_platform: "x86_64-linux".to_string(),
            impl_id: REFERENCE_IMPL_ID.to_string(),
            synthetic: false,
            title: "RFC 4180 CSV export with UTF-8 BOM and explicit formula_risk check".to_string(),
            source_code: "use cascabel_csv::{formula_risk, push_row, push_utf8_bom, Delimiter};\n\
fn main() {\n\
    let untrusted = b\"=SUM(A1:A2)\";\n\
    let risk = formula_risk(untrusted);\n\
    println!(\"FORMULA_RISK_DETECTED={}\", risk);\n\
    println!(\"SAFE_CELL_RISK={}\", formula_risk(b\"Zo\\xc3\\xab, Ltd.\"));\n\
    let mut safe_cell = Vec::new();\n\
    if risk { safe_cell.push(b'\\''); }\n\
    safe_cell.extend_from_slice(untrusted);\n\
    let mut out = Vec::new();\n\
    push_utf8_bom(&mut out);\n\
    push_row(&mut out, Delimiter::comma(), &[b\"id\".to_vec(), b\"customer\".to_vec(), b\"note\".to_vec()]);\n\
    push_row(&mut out, Delimiter::comma(), &[b\"1\".to_vec(), \"Zoë, Ltd.\".as_bytes().to_vec(), b\"said \\\"ok\\\"\".to_vec()]);\n\
    push_row(&mut out, Delimiter::comma(), &[b\"2\".to_vec(), b\"\".to_vec(), b\"line one\\nline two\".to_vec()]);\n\
    push_row(&mut out, Delimiter::comma(), &[b\"3\".to_vec(), b\"Formula check\".to_vec(), safe_cell]);\n\
    println!(\"CSV_BYTES={}\", out.len());\n\
}\n"
            .to_string(),
            expected_stdout: "FORMULA_RISK_DETECTED=true\nSAFE_CELL_RISK=false\nCSV_BYTES=107\n"
                .to_string(),
            expected_output_bytes_len: Some(107),
            expected_output_sha256: Some(
                "13b0d3a90d2e2710807c5a3e572b0be46642a579aae37ad76a25141973b89a61".to_string(),
            ),
            expected_output_base64: Some(
                "77u/aWQsY3VzdG9tZXIsbm90ZQ0KMSwiWm/DqywgTHRkLiIsInNhaWQgIiJvayIiIg0KMiwiIiwibGluZSBvbmUKbGluZSB0d28iDQozLEZvcm11bGEgY2hlY2ssJz1TVU0oQTE6QTIpDQo="
                    .to_string(),
            ),
            limitations: vec![
                "Export only; no CSV parsing.".to_string(),
                "Caller explicitly chose '\'' prefix after formula_risk returned true.".to_string(),
            ],
            run_mode: "smoke-proved-false".to_string(),
        }],
        evidence_summary: EvidenceSummary {
            proved_claims: vec![
                "14 locked writer contract items rechecked in bazel-libraries run (writer.json)"
                    .to_string(),
            ],
            assumptions_remaining: vec![
                "stdlib --unproved-module exclusions: alloc, core, std".to_string(),
                "no functional spec for import or automatic formula neutralization".to_string(),
            ],
            platforms_tested: vec!["x86_64-linux".to_string()],
            evidence_refs: vec!["writer.json".to_string(), "pilot03-csv-smoke".to_string()],
            approved_for_use: false,
            authorizes_publish: false,
            signed: false,
        },
        implementations: vec![
            verdict_record(
                &ref_imp,
                VerdictSet {
                    parse_build: VerdictState::Pass,
                    run: VerdictState::Untested,
                    behavioral_parity: VerdictState::Untested,
                    contract_check: VerdictState::Pass,
                    artifact_recheck: VerdictState::Pass,
                },
                &[(
                    "run",
                    "writer.json ran bazel-libraries only (tested.target=null). Separate smoke consumer run recorded under pilot03-csv-smoke (proved=false).",
                )],
                &["writer.json"],
            ),
            verdict_record(
                &synth_imp,
                VerdictSet {
                    parse_build: VerdictState::Pass,
                    run: VerdictState::Untested,
                    behavioral_parity: VerdictState::Untested,
                    contract_check: VerdictState::Unsupported,
                    artifact_recheck: VerdictState::Untested,
                },
                &[
                    (
                        "parse_build",
                        "SYNTHETIC compile-only check passed on synthetic LLVM backend.",
                    ),
                    (
                        "contract_check",
                        "SYNTHETIC: checker_id is null; proof checking is unsupported.",
                    ),
                ],
                &["synthetic-alt-llvm"],
            ),
        ],
        blocker_refs: Vec::new(),
        contract_coverage: None,
    };

    let money_pkg = PackageRelease {
        package_id: "shed/money".to_string(),
        version: "0.1.0".to_string(),
        summary: "Exact fixed-point decimal and money arithmetic (no floats).".to_string(),
        admitted: false,
        listed: false,
        availability: ReleaseAvailability::Active,
        availability_reason: None,
        demo_visible: true,
        synthetic: false,
        fixture: true,
        grounded_in_real_inputs: true,
        review_level: None,
        illustrative_review_level: Some(ReviewLevel::Tested),
        admission_evidence_ref: None,
        source_pin: SourcePin {
            repository_url: "https://github.com/jsl/cascabel".to_string(),
            revision: "f51a23eb4eebc3ccd5e2b96ac2fddd7a14d6af16".to_string(),
            tree_sha256: None,
            subdir: "money".to_string(),
            archive_sha256: None,
            closure_sha256: None,
            lockfile_sha256: Some(
                "2703bdfd00000000000000000000000000000000000000000000000000000000".to_string(),
            ),
            contract_lock_sha256: Some(
                "b49796d2920b341e634fe642a63372a3661c08bf9ea27261be7145984da63005".to_string(),
            ),
            contract_lock_status: "locked".to_string(),
            contract_items: Some(122),
            human_approved_contract_digest: false,
        },
        license: LicenseInfo {
            expression: "MIT OR Apache-2.0".to_string(),
            review_bucket: "standard_review".to_string(),
            notice_files: Vec::new(),
        },
        attributes: OptionalAttributes {
            pure_rattle: true,
            native_deps: Vec::new(),
            experimental_features: Vec::new(),
            axiom_inventory: std_axiom_inventory(),
            maintainer: MaintainerInfo {
                display: "Shed / Cascabel (pilot)".to_string(),
                consent_recorded: false,
            },
        },
        multi_crate: false,
        default_export: Some("cascabel_money".to_string()),
        public_exports: vec![PublicExport {
            name: "money".to_string(),
            crate_name: "cascabel_money".to_string(),
            export: "public".to_string(),
            source_root: "src/lib.rt".to_string(),
            declared_targets: vec!["x86_64-linux".to_string()],
            api_symbols: vec![
                "AnyMoney".to_string(),
                "Decimal".to_string(),
                "Money".to_string(),
                "Percent".to_string(),
                "Rate".to_string(),
                "Rounding".to_string(),
                "TaxLine".to_string(),
            ],
            public_contract_digest: Some(
                "b49796d2920b341e634fe642a63372a3661c08bf9ea27261be7145984da63005".to_string(),
            ),
        }],
        private_helpers: Vec::new(),
        private_helper_count: 0,
        private_helper_digest: None,
        capabilities: PackageCapabilities {
            supported: vec!["money-exact".to_string()],
            unsupported: Vec::new(),
        },
        limitations: vec![
            "Pure crate cascabel_money only; cascabel_money_decl is separate Rust-dialect code.".to_string(),
            "Contract digest is locked (122 items) but not yet human-approved for release.".to_string(),
            "No floating-point API; callers must supply explicit Rounding.".to_string(),
        ],
        dependencies: Vec::new(),
        examples: vec![CheckedExample {
            example_id: "money-invoice-usage".to_string(),
            export: "money".to_string(),
            package_id: "shed/money".to_string(),
            version: "0.1.0".to_string(),
            pin_sha256: "b49796d2920b341e634fe642a63372a3661c08bf9ea27261be7145984da63005"
                .to_string(),
            target_platform: "x86_64-linux".to_string(),
            impl_id: REFERENCE_IMPL_ID.to_string(),
            synthetic: false,
            title: "Invoice VAT tax, three-way allocation, and EUR conversion (money/USAGE.md)"
                .to_string(),
            source_code: "use cascabel_money::{Money, Percent, Rate, Rounding, TaxLine, EUR, USD};\n\
fn main() {\n\
    let net: Money<USD> = Money::parse(b\"19.99\").ok().unwrap();\n\
    let vat = Percent::parse(b\"21\").ok().unwrap();\n\
    let line = TaxLine::compute(net, vat, Rounding::HalfEven).ok().unwrap();\n\
    let parts = line.gross().allocate(&[1, 1, 1]).ok().unwrap();\n\
    let rate: Rate<USD, EUR> = Rate::parse(b\"0.9214\").ok().unwrap();\n\
    let eur = line.gross().convert(rate, Rounding::HalfUp).ok().unwrap();\n\
    println!(\"net {} tax {} gross {}\", String::from_utf8(line.net().format()).unwrap(), String::from_utf8(line.tax().format()).unwrap(), String::from_utf8(line.gross().format()).unwrap());\n\
    println!(\"split {} + {} + {}\", String::from_utf8(parts[0].format()).unwrap(), String::from_utf8(parts[1].format()).unwrap(), String::from_utf8(parts[2].format()).unwrap());\n\
    println!(\"in EUR {}\", String::from_utf8(eur.format()).unwrap());\n\
}\n"
            .to_string(),
            expected_stdout: "net 19.99 tax 4.20 gross 24.19\nsplit 8.06 + 8.06 + 8.07\nin EUR 22.29\n".to_string(),
            expected_output_bytes_len: Some(69),
            expected_output_sha256: Some(sha256_hex(
                b"net 19.99 tax 4.20 gross 24.19\nsplit 8.06 + 8.06 + 8.07\nin EUR 22.29\n",
            )),
            expected_output_base64: None,
            limitations: vec![
                "Reference output grounded in money/USAGE.md; cascabel_money_decl excluded from pure package.".to_string(),
            ],
            run_mode: "usage-doc-grounded".to_string(),
        }],
        evidence_summary: EvidenceSummary {
            proved_claims: vec![
                "122 locked contract items rechecked in bazel-libraries run (report.json)"
                    .to_string(),
            ],
            assumptions_remaining: vec![
                "stdlib --unproved-module exclusions: alloc, core, std".to_string(),
                "human release approval not yet recorded".to_string(),
            ],
            platforms_tested: vec!["x86_64-linux".to_string()],
            evidence_refs: vec!["report.json".to_string()],
            approved_for_use: false,
            authorizes_publish: false,
            signed: false,
        },
        implementations: vec![
            verdict_record(
                &ref_imp,
                VerdictSet {
                    parse_build: VerdictState::Pass,
                    run: VerdictState::Untested,
                    behavioral_parity: VerdictState::Untested,
                    contract_check: VerdictState::Pass,
                    artifact_recheck: VerdictState::Pass,
                },
                &[(
                    "run",
                    "report.json ran bazel-libraries only (tested.target=null).",
                )],
                &["report.json"],
            ),
            verdict_record(
                &synth_imp,
                VerdictSet {
                    parse_build: VerdictState::Pass,
                    run: VerdictState::Pass,
                    behavioral_parity: VerdictState::Fail,
                    contract_check: VerdictState::Unsupported,
                    artifact_recheck: VerdictState::Untested,
                },
                &[
                    (
                        "behavioral_parity",
                        "SYNTHETIC: HalfEven tie-break mismatch vs reference (split produced 8.06 + 8.07 + 8.06).",
                    ),
                    (
                        "contract_check",
                        "SYNTHETIC: checker_id is null; proof checking is unsupported.",
                    ),
                ],
                &["synthetic-alt-llvm"],
            ),
        ],
        blocker_refs: Vec::new(),
        contract_coverage: None,
    };

    let xlsx_pkg = PackageRelease {
        package_id: "shed/xlsx".to_string(),
        version: "0.1.0".to_string(),
        summary: "XLSX workbook export from declared sheets (strict check blocked pending dependency review).".to_string(),
        admitted: false,
        listed: false,
        availability: ReleaseAvailability::Active,
        availability_reason: None,
        demo_visible: true,
        synthetic: false,
        fixture: true,
        grounded_in_real_inputs: true,
        review_level: None,
        illustrative_review_level: Some(ReviewLevel::Listed),
        admission_evidence_ref: None,
        source_pin: SourcePin {
            repository_url: "https://github.com/jsl/cascabel".to_string(),
            revision: "f51a23eb4eebc3ccd5e2b96ac2fddd7a14d6af16".to_string(),
            tree_sha256: None,
            subdir: "xlsx".to_string(),
            archive_sha256: None,
            closure_sha256: None,
            lockfile_sha256: Some(
                "8746b40300000000000000000000000000000000000000000000000000000000".to_string(),
            ),
            contract_lock_sha256: Some(
                "4e28fc3e8f1549574501dc509248803fa811183b99a866d6cdaeb3410a05e762".to_string(),
            ),
            contract_lock_status: "locked".to_string(),
            contract_items: Some(74),
            human_approved_contract_digest: false,
        },
        license: LicenseInfo {
            expression: "MIT OR Apache-2.0".to_string(),
            review_bucket: "standard_review".to_string(),
            notice_files: Vec::new(),
        },
        attributes: OptionalAttributes {
            pure_rattle: true,
            native_deps: Vec::new(),
            experimental_features: Vec::new(),
            axiom_inventory: std_axiom_inventory(),
            maintainer: MaintainerInfo {
                display: "Shed / Cascabel (pilot)".to_string(),
                consent_recorded: false,
            },
        },
        multi_crate: false,
        default_export: Some("cascabel_xlsx".to_string()),
        public_exports: vec![PublicExport {
            name: "xlsx".to_string(),
            crate_name: "cascabel_xlsx".to_string(),
            export: "public".to_string(),
            source_root: "src/lib.rt".to_string(),
            declared_targets: vec!["x86_64-linux".to_string()],
            api_symbols: vec![
                "Cell".to_string(),
                "SheetDecl".to_string(),
                "Workbook".to_string(),
                "sheet".to_string(),
            ],
            public_contract_digest: Some(
                "4e28fc3e8f1549574501dc509248803fa811183b99a866d6cdaeb3410a05e762".to_string(),
            ),
        }],
        private_helpers: Vec::new(),
        private_helper_count: 0,
        private_helper_digest: None,
        capabilities: PackageCapabilities {
            supported: vec!["spreadsheet-export".to_string()],
            unsupported: Vec::new(),
        },
        limitations: vec![
            "Strict admission/verification blocked on transitive dependency shed/civil (candidate-unreviewed).".to_string(),
            "all.json rehearsal passed only with allow_candidates=true.".to_string(),
            "No formula cell support; Cell::text always writes escaped text.".to_string(),
        ],
        dependencies: vec![
            DependencyEdge {
                package_id: "shed/civil".to_string(),
                version: "0.1.0".to_string(),
                source: "workspace".to_string(),
                selected_export: None,
                targets: Vec::new(),
            },
            DependencyEdge {
                package_id: "shed/money".to_string(),
                version: "0.1.0".to_string(),
                source: "workspace".to_string(),
                selected_export: None,
                targets: Vec::new(),
            },
        ],
        examples: Vec::new(),
        evidence_summary: EvidenceSummary {
            proved_claims: vec![
                "74 locked contract items rehearsed in all.json with allow_candidates=true only"
                    .to_string(),
            ],
            assumptions_remaining: vec![
                "blocked on unlisted dependency shed/civil under strict mode".to_string(),
                "stdlib --unproved-module exclusions: alloc, core, std".to_string(),
            ],
            platforms_tested: vec!["x86_64-linux".to_string()],
            evidence_refs: vec!["all.json".to_string()],
            approved_for_use: false,
            authorizes_publish: false,
            signed: false,
        },
        implementations: vec![
            verdict_record(
                &ref_imp,
                VerdictSet {
                    parse_build: VerdictState::Blocked,
                    run: VerdictState::Untested,
                    behavioral_parity: VerdictState::Untested,
                    contract_check: VerdictState::Blocked,
                    artifact_recheck: VerdictState::Untested,
                },
                &[(
                    "parse_build",
                    "Strict check blocked on transitive candidate-unreviewed dependency shed/civil (rehearsed only with allow_candidates=true).",
                )],
                &["all.json"],
            ),
            verdict_record(
                &synth_imp,
                VerdictSet {
                    parse_build: VerdictState::Blocked,
                    run: VerdictState::Untested,
                    behavioral_parity: VerdictState::Untested,
                    contract_check: VerdictState::Unsupported,
                    artifact_recheck: VerdictState::Untested,
                },
                &[
                    (
                        "parse_build",
                        "SYNTHETIC: blocked on transitive candidate-unreviewed dependency shed/civil.",
                    ),
                    (
                        "contract_check",
                        "SYNTHETIC: checker_id is null; proof checking is unsupported.",
                    ),
                ],
                &["synthetic-alt-llvm"],
            ),
        ],
        blocker_refs: vec!["shed/civil".to_string()],
        contract_coverage: None,
    };

    // Unlisted internal candidate record — NEVER returned directly by public queries.
    let civil_pkg = PackageRelease {
        package_id: "shed/civil".to_string(),
        version: "0.1.0".to_string(),
        summary: "INTERNAL CANDIDATE ONLY (unreviewed calendar/date crate).".to_string(),
        admitted: false,
        listed: false,
        availability: ReleaseAvailability::Active,
        availability_reason: None,
        demo_visible: false,
        synthetic: false,
        fixture: true,
        grounded_in_real_inputs: true,
        review_level: None,
        illustrative_review_level: None,
        admission_evidence_ref: None,
        source_pin: SourcePin {
            repository_url: "https://github.com/jsl/cascabel".to_string(),
            revision: "f51a23eb4eebc3ccd5e2b96ac2fddd7a14d6af16".to_string(),
            tree_sha256: None,
            subdir: "civil".to_string(),
            archive_sha256: None,
            closure_sha256: None,
            lockfile_sha256: None,
            contract_lock_sha256: None,
            contract_lock_status: "candidate-unreviewed".to_string(),
            contract_items: None,
            human_approved_contract_digest: false,
        },
        license: LicenseInfo {
            expression: "MIT OR Apache-2.0".to_string(),
            review_bucket: "candidate_hold".to_string(),
            notice_files: Vec::new(),
        },
        attributes: OptionalAttributes {
            pure_rattle: true,
            native_deps: Vec::new(),
            experimental_features: Vec::new(),
            axiom_inventory: std_axiom_inventory(),
            maintainer: MaintainerInfo {
                display: "Unlisted candidate".to_string(),
                consent_recorded: false,
            },
        },
        multi_crate: false,
        default_export: Some("cascabel_civil".to_string()),
        public_exports: Vec::new(),
        private_helpers: Vec::new(),
        private_helper_count: 0,
        private_helper_digest: None,
        capabilities: PackageCapabilities {
            supported: Vec::new(),
            unsupported: Vec::new(),
        },
        limitations: vec!["Unlisted candidate held for human review.".to_string()],
        dependencies: Vec::new(),
        examples: Vec::new(),
        evidence_summary: EvidenceSummary {
            proved_claims: Vec::new(),
            assumptions_remaining: vec!["candidate-unreviewed".to_string()],
            platforms_tested: Vec::new(),
            evidence_refs: Vec::new(),
            approved_for_use: false,
            authorizes_publish: false,
            signed: false,
        },
        implementations: Vec::new(),
        blocker_refs: Vec::new(),
        contract_coverage: None,
    };

    let mini_010 = build_mini_report_release(
        "0.1.0",
        "a2ff1738c0f00fe54424f7e538e85581689a5ecdda9258376230d1d22927305c",
        b"pub fn fmt_val(n: u64) -> u64 { n * 10 + 7 }",
        &ref_imp,
        &synth_imp,
    );
    let mini_011 = build_mini_report_release(
        "0.1.1",
        "fdfb039100000000000000000000000000000000000000000000000000000000",
        b"pub fn fmt_val(n: u64) -> u64 { n * 10 + 8 }",
        &ref_imp,
        &synth_imp,
    );

    CatalogSnapshot {
        schema: CATALOG_SNAPSHOT_SCHEMA,
        kind: CATALOG_SNAPSHOT_KIND.to_string(),
        catalog_mode: CatalogMode::FixtureDemo,
        snapshot_id: "z20-offline-v1".to_string(),
        generated_at: "2026-12-20T01:50:00Z".to_string(),
        synthetic_data_present: true,
        reference_impl_id: REFERENCE_IMPL_ID.to_string(),
        review_levels_allowed: ALLOWED_REVIEW_LEVEL_LABELS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        evidence_records: Vec::new(),
        source_evidence: vec![
            SourceEvidenceRef {
                evidence_id: "writer.json".to_string(),
                path_label: "shed-admission-z20/writer.json".to_string(),
                sha256: "1753a6efdef4386c57cebd662c993b984794836b4c39d5c06bb75589dac25fe3"
                    .to_string(),
                synthetic: false,
            },
            SourceEvidenceRef {
                evidence_id: "report.json".to_string(),
                path_label: "shed-admission-z20/report.json".to_string(),
                sha256: "221b4f65dc0564f6327be9a357a862a1181b692fc6516ec88f66a5824501c2fc"
                    .to_string(),
                synthetic: false,
            },
            SourceEvidenceRef {
                evidence_id: "all.json".to_string(),
                path_label: "shed-admission-z20/all.json".to_string(),
                sha256: "1e2db9e40729d4037cc57fb8c3e9599f9fee32a9bc0575d6732073aff93e5c35"
                    .to_string(),
                synthetic: false,
            },
            SourceEvidenceRef {
                evidence_id: "a7-mini-report-archive".to_string(),
                path_label: "synthetic/a7-mini-report-baseline.shed.tar".to_string(),
                sha256: "a2ff1738c0f00fe54424f7e538e85581689a5ecdda9258376230d1d22927305c"
                    .to_string(),
                synthetic: true,
            },
        ],
        capabilities: vec![
            CapabilityDef {
                id: "csv-export".to_string(),
                status: "known".to_string(),
                description: "RFC 4180 delimited writer/export only".to_string(),
            },
            CapabilityDef {
                id: "csv-import".to_string(),
                status: "known".to_string(),
                description: "Delimited parsing/import (not provided by shed/csv)".to_string(),
            },
            CapabilityDef {
                id: "money-exact".to_string(),
                status: "known".to_string(),
                description: "Exact fixed-point decimal money arithmetic".to_string(),
            },
            CapabilityDef {
                id: "spreadsheet-export".to_string(),
                status: "known".to_string(),
                description: "XLSX workbook export from declared sheets".to_string(),
            },
            CapabilityDef {
                id: "report-summary".to_string(),
                status: "known".to_string(),
                description: "Synthetic multi-crate report checksum fixture".to_string(),
            },
        ],
        implementations: vec![ref_imp, synth_imp],
        packages: vec![csv_pkg, money_pkg, xlsx_pkg, civil_pkg, mini_010, mini_011],
    }
}
