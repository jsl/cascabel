//! Tests for converting raw `tools/contracts/coverage.py` JSON reports into typed,
//! content-bound catalog `ContractCoverage` inventories via `shed::catalog_io`.

use shed::catalog::{compute_contract_coverage_sha256, ContractBucket, ScanCompleteness};
use shed::catalog_io::{convert_coverage_report_json, ImportCoverageOptions};

fn base_opts() -> ImportCoverageOptions {
    ImportCoverageOptions {
        package: "acme/demo-csv".to_string(),
        version: "0.1.0".to_string(),
        release_tree_sha256: "8d39c5aa33a8".repeat(5) + "8d39",
        archive_sha256: "1".repeat(64),
        implementation: "plain-rattle".to_string(),
        impl_revision: "abcdef1234567890abcdef1234567890abcdef12".to_string(),
        target: "x86_64-linux".to_string(),
        evidence_identity: "ev-demo-csv-cov".to_string(),
        lock_sha256: Some("2".repeat(64)),
        config: Some("features=default".to_string()),
        expected_crate: Some("acme_demo_csv".to_string()),
        expected_scanner_tree_sha256: Some("c".repeat(64)),
    }
}

fn minimal_raw_report(scanner_sha: &str, lock_sha: &str) -> String {
    format!(
        r#"{{
  "schema": "shed-contract-coverage-v1",
  "package": "acme_demo_csv",
  "crate": "acme_demo_csv",
  "release": "unreleased",
  "implementation": "plain-rattle",
  "target": "x86_64-linux",
  "cfg": {{"features": [], "features_known": false, "flags": {{}}, "target": "x86_64-linux"}},
  "evidence_identity": "sha256:0123456789abcdef",
  "source_tree_sha256": "{scanner_sha}",
  "lock_sha256": "{lock_sha}",
  "scan_completeness": "complete",
  "known_denominators": true,
  "known_empty_api": false,
  "incomplete_reasons": [],
  "unknown_exports": [],
  "build_trust": {{"has_build_file": true, "rule": "rattle_library", "name": "acme_demo_csv", "axioms": [], "unproved_modules": [], "proved": "True", "proves_on_build": true, "inner_attrs": [], "has_allows_antt": false}},
  "counts": {{
    "reachable_canonical_total": 2,
    "ensures_present": 1,
    "requires_only": 0,
    "neither": 1,
    "unresolved": 0,
    "defined_public_total": 2,
    "defined_public_not_reachable": 0,
    "duplicate_export_aliases": 1,
    "reachable_types_total": 1,
    "reachable_traits_total": 1,
    "reachable_trait_methods_total": 1,
    "reachable_consts_total": 0,
    "total_marked_total": 2,
    "rust_dialect_total": 0
  }},
  "functions": [
    {{
      "canonical_id": "Delimiter::as_byte",
      "export_paths": ["Delimiter::as_byte", "prelude::Delimiter::as_byte"],
      "defined_public": true,
      "reachable_api": true,
      "file": "src/lib.rt",
      "line": 12,
      "dialect": "rt",
      "item_kind": "inherent_method",
      "signature": "pub fn as_byte(self) -> u8",
      "bucket": "ensures_present",
      "requires_clauses": [],
      "ensures_clauses": ["result \u2261 self.byte"],
      "other_clauses": [],
      "totality": "total",
      "type_invariants": ["Delimiter"],
      "explicit_trust": [],
      "proof_status": "checked_lock_only",
      "functional_evidence": "present",
      "exclusions": [],
      "legacy_lock_present": true,
      "contract_sha256": "deadbeef"
    }},
    {{
      "canonical_id": "Delimiter::default_csv",
      "export_paths": ["Delimiter::default_csv"],
      "defined_public": true,
      "reachable_api": true,
      "file": "src/lib.rt",
      "line": 22,
      "dialect": "rt",
      "item_kind": "associated_fn",
      "signature": "pub fn default_csv() -> Delimiter",
      "bucket": "neither",
      "requires_clauses": [],
      "ensures_clauses": [],
      "other_clauses": [],
      "totality": "total",
      "type_invariants": [],
      "explicit_trust": [],
      "proof_status": "unknown",
      "functional_evidence": "absent",
      "exclusions": [],
      "legacy_lock_present": false,
      "contract_sha256": "cafebabe"
    }}
  ],
  "traits": [
    {{
      "canonical_id": "CellFmt",
      "export_paths": ["CellFmt"],
      "file": "src/lib.rt",
      "line": 40,
      "dialect": "rt",
      "methods": [
        {{
          "canonical_id": "CellFmt::fmt_cell",
          "name": "fmt_cell",
          "export_paths": ["CellFmt::fmt_cell"],
          "signature": "fn fmt_cell(self) -> u8",
          "requires_clauses": [],
          "ensures_clauses": ["result < 128"],
          "totality": "total"
        }}
      ]
    }}
  ],
  "types": [
    {{
      "canonical_id": "Delimiter",
      "kind": "struct",
      "export_paths": ["Delimiter"],
      "file": "src/lib.rt",
      "line": 4,
      "dialect": "rt",
      "has_ghost_invariant": true,
      "ghost_invariants": [{{"name": "ok", "text": "byte < 128"}}]
    }}
  ],
  "diagnostics": {{"missing_modules": [], "macro_definitions": [], "macro_invocations": [], "unresolved_uses": [], "cfg_unknowns": [], "cycle_notes": []}}
}}"#
    )
}

#[test]
fn preserves_both_digests_traits_types_and_binds_inventory_sha256() {
    let opts = base_opts();
    let raw = minimal_raw_report(&"c".repeat(64), &"2".repeat(64));
    let cov = convert_coverage_report_json(&raw, &opts).expect("valid conversion");

    // Distinct digests preserved — never substituted!
    assert_eq!(cov.source_tree_sha256, opts.release_tree_sha256);
    assert_eq!(cov.scanner_source_tree_sha256.as_deref(), Some("cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"));
    assert_ne!(cov.source_tree_sha256, cov.scanner_source_tree_sha256.clone().unwrap());
    assert_eq!(cov.archive_sha256.as_deref(), Some(opts.archive_sha256.as_str()));
    assert_eq!(cov.compiler_revision.as_deref(), Some(opts.impl_revision.as_str()));
    assert_eq!(cov.config.as_deref(), Some("features=default"));
    assert_eq!(cov.evidence_identity, "ev-demo-csv-cov");
    assert_eq!(cov.scan_completeness, ScanCompleteness::Complete);
    assert_eq!(cov.counts.ensures_present, 1);
    assert_eq!(cov.counts.neither, 1);
    assert_eq!(cov.functions[0].bucket, ContractBucket::EnsuresPresent);
    assert_eq!(cov.functions[0].ensures_clauses, vec!["result \u{2261} self.byte"]);
    assert_eq!(cov.traits.len(), 1);
    assert_eq!(cov.traits[0].methods.len(), 1);
    assert_eq!(cov.types.len(), 1);
    assert_eq!(cov.types[0].ghost_invariants, vec!["ok: byte < 128"]);

    let recomputed = compute_contract_coverage_sha256(&cov);
    assert_eq!(cov.inventory_sha256.as_deref(), Some(recomputed.as_str()));
}

#[test]
fn refuses_mismatched_crate_target_lock_scanner_and_incomplete_claims() {
    let opts = base_opts();
    let raw = minimal_raw_report(&"c".repeat(64), &"2".repeat(64));

    // Wrong expected crate
    let mut bad = opts.clone();
    bad.expected_crate = Some("other_crate".into());
    assert!(convert_coverage_report_json(&raw, &bad)
        .unwrap_err()
        .contains("does not match expected crate"));

    // Wrong explicit package ID
    let raw_bad_pkg = raw.replace("\"package\": \"acme_demo_csv\"", "\"package\": \"other/pkg\"");
    assert!(convert_coverage_report_json(&raw_bad_pkg, &opts)
        .unwrap_err()
        .contains("does not match requested package"));

    // Wrong target
    let mut bad_t = opts.clone();
    bad_t.target = "aarch64-linux".into();
    assert!(convert_coverage_report_json(&raw, &bad_t)
        .unwrap_err()
        .contains("does not match requested target"));

    // Stale scanner digest
    let mut bad_s = opts.clone();
    bad_s.expected_scanner_tree_sha256 = Some("d".repeat(64));
    assert!(convert_coverage_report_json(&raw, &bad_s)
        .unwrap_err()
        .contains("stale or mismatched scanner_source_tree_sha256"));

    // Mismatched lock digest
    let mut bad_l = opts.clone();
    bad_l.lock_sha256 = Some("e".repeat(64));
    assert!(convert_coverage_report_json(&raw, &bad_l)
        .unwrap_err()
        .contains("lock_sha256"));

    // Invalid release_tree_sha256
    let mut bad_rel = opts.clone();
    bad_rel.release_tree_sha256 = "not-a-sha".into();
    assert!(convert_coverage_report_json(&raw, &bad_rel)
        .unwrap_err()
        .contains("invalid release_tree_sha256"));

    // Stripped ensures_clauses with ensures_present bucket rejected
    let raw_stripped = raw.replace("\"ensures_clauses\": [\"result \\u2261 self.byte\"]", "\"ensures_clauses\": []");
    assert!(convert_coverage_report_json(&raw_stripped, &opts)
        .unwrap_err()
        .contains("empty ensures_clauses"));

    // Complete with unknown_exports rejected
    let raw_unk = raw.replace(
        "\"unknown_exports\": []",
        "\"unknown_exports\": [{\"kind\": \"macro\", \"path\": \"emit!\", \"file\": \"src/lib.rt\", \"line\": 1}]",
    );
    assert!(convert_coverage_report_json(&raw_unk, &opts)
        .unwrap_err()
        .contains("claims scan_completeness='complete'"));

    // Complete with non-complete classification_completeness rejected
    let raw_class = raw.replace(
        "\"scan_completeness\": \"complete\",",
        "\"scan_completeness\": \"complete\", \"classification_completeness\": \"incomplete\",",
    );
    assert!(convert_coverage_report_json(&raw_class, &opts)
        .unwrap_err()
        .contains("classification_completeness"));

    // Duplicate function canonical_id rejected
    let raw_dup = raw.replace(
        "\"canonical_id\": \"Delimiter::default_csv\"",
        "\"canonical_id\": \"Delimiter::as_byte\"",
    );
    assert!(convert_coverage_report_json(&raw_dup, &opts)
        .unwrap_err()
        .contains("duplicate function canonical_id"));

    // Missing build_trust rejected
    let raw_no_bt = raw.replace("\"build_trust\":", "\"_omitted\":");
    assert!(convert_coverage_report_json(&raw_no_bt, &opts)
        .unwrap_err()
        .contains("build_trust"));
}

#[test]
fn explicit_scan_release_must_match_import_version() {
    let opts = base_opts();
    let report = minimal_raw_report(&"c".repeat(64), &"2".repeat(64));
    let pinned = report.replace("unreleased", "0.1.0");
    let converted = convert_coverage_report_json(&pinned, &opts).unwrap();
    assert_eq!(converted.release, opts.version);
    let wrong_version = ImportCoverageOptions {
        version: "0.2.0".into(),
        ..opts
    };
    let error = convert_coverage_report_json(&pinned, &wrong_version).unwrap_err();
    assert!(error.contains("coverage_report.release"), "{error}");
    for bad in ["null", "42", r#""""#] {
        let invalid = report.replace(r#""unreleased""#, bad);
        assert!(convert_coverage_report_json(&invalid, &wrong_version).is_err());
    }
}
