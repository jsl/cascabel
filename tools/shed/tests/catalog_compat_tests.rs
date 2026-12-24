use std::process::Command;

use shed::catalog::{
    evaluate_compatibility_corpus, lookup_verdict_exact, query_compare, query_evidence,
    query_example, query_explain, query_inspect, query_plan, query_search, render_corpus_json,
    render_query_response_json, render_snapshot_json, validate_query_field_name,
    validate_review_level_label, CatalogMode, CompareEndpoint, CompareQuery, EvidenceQuery,
    ExampleQuery, ExplainQuery, InspectQuery, PlanQuery, QueryOutcome, QueryReason, ReviewLevel,
    SearchQuery, VerdictLookup, VerdictState, CATALOG_SNAPSHOT_KIND, CATALOG_SNAPSHOT_SCHEMA,
    MAX_SEARCH_LIMIT,
};
use shed::catalog_fixtures::{builtin_catalog_snapshot, REFERENCE_IMPL_ID, SYNTH_IMPL_ID};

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

#[test]
fn builtin_snapshot_validates_and_is_deterministic() {
    let snap = builtin_catalog_snapshot();
    assert_eq!(snap.schema, CATALOG_SNAPSHOT_SCHEMA);
    assert_eq!(snap.kind, CATALOG_SNAPSHOT_KIND);
    assert!(snap.synthetic_data_present);
    assert!(snap.validate().is_ok());

    let j1 = render_snapshot_json(&snap);
    let j2 = render_snapshot_json(&snap);
    assert_eq!(j1, j2, "snapshot JSON must be byte-deterministic");
    assert!(j1.contains("\"review_levels_allowed\": [\n    \"Listed\",\n    \"Tested\",\n    \"Proved\"\n  ]"));
    assert!(!j1.contains("/data/"), "snapshot must not leak local paths");
    assert!(!j1.contains("/home/"), "snapshot must not leak handoff paths");
    assert!(!j1.contains("rattle-inbox"), "snapshot must not contain private inbox leads");
}

#[test]
fn snapshot_rejects_bad_badges_and_inheritance_and_missing_checker_pass() {
    // Badge validation
    assert_eq!(validate_review_level_label(None).unwrap(), None);
    assert_eq!(
        validate_review_level_label(Some("Listed")).unwrap(),
        Some(ReviewLevel::Listed)
    );
    assert_eq!(
        validate_review_level_label(Some("Tested")).unwrap(),
        Some(ReviewLevel::Tested)
    );
    assert_eq!(
        validate_review_level_label(Some("Proved")).unwrap(),
        Some(ReviewLevel::Proved)
    );
    for bad in ["Verified", "Gold", "Certified", "Safe", "Pure-Verified", "listed"] {
        assert!(
            validate_review_level_label(Some(bad)).is_err(),
            "custom badge '{}' must be rejected",
            bad
        );
    }

    // Inherited verdict rejected
    let mut bad_inh = builtin_catalog_snapshot();
    bad_inh.packages[0].implementations[0].inherited_from = Some("other-impl".into());
    assert!(bad_inh.validate().is_err());

    // checker_id=null claiming contract_check=pass rejected
    let mut bad_chk = builtin_catalog_snapshot();
    let synth_rec = bad_chk.packages[0]
        .implementations
        .iter_mut()
        .find(|r| r.impl_id == SYNTH_IMPL_ID)
        .unwrap();
    synth_rec.verdicts.contract_check = VerdictState::Pass;
    assert!(bad_chk.validate().is_err());

    // unlisted package with review_level rejected
    let mut bad_unlisted = builtin_catalog_snapshot();
    let civil = bad_unlisted
        .packages
        .iter_mut()
        .find(|p| p.package_id == "shed/civil")
        .unwrap();
    civil.review_level = Some(ReviewLevel::Listed);
    assert!(bad_unlisted.validate().is_err());
}

#[test]
fn search_covers_csv_export_import_parquet_and_windows_gap() {
    let snap = builtin_catalog_snapshot();

    // Positive: csv-export on x86_64-linux
    let r_ok = query_search(
        &snap,
        &SearchQuery {
            capability: Some("csv-export".into()),
            target_platform: Some("x86_64-linux".into()),
            ..SearchQuery::default()
        },
    );
    assert!(r_ok.ok);
    assert_eq!(r_ok.outcome, QueryOutcome::Ok);
    assert_eq!(r_ok.reason, QueryReason::Ok);
    let j_ok = r_ok.to_json_value().to_json_compact();
    assert!(j_ok.contains("\"package_id\":\"shed/csv\""));
    assert!(j_ok.contains("dc87f36f8f9c02a4b62bc05f0a23a9bb961644e554c86fabeef13de0383f0da5"));
    assert!(j_ok.contains("\"approved_for_use\":false"));

    // Negative: csv-import is known but unsupported by shed/csv
    let r_imp = query_search(
        &snap,
        &SearchQuery {
            capability: Some("csv-import".into()),
            ..SearchQuery::default()
        },
    );
    assert!(!r_imp.ok);
    assert_eq!(r_imp.outcome, QueryOutcome::NoMatch);
    assert_eq!(r_imp.reason, QueryReason::UnsupportedCapability);
    let j_imp = r_imp.to_json_value().to_json_compact();
    assert!(j_imp.contains("\"package_id\":\"shed/csv\""));
    assert!(j_imp.contains("Writer only"));

    // Negative: parquet-import is unknown_capability
    let r_parq = query_search(
        &snap,
        &SearchQuery {
            capability: Some("parquet-import".into()),
            ..SearchQuery::default()
        },
    );
    assert!(!r_parq.ok);
    assert_eq!(r_parq.outcome, QueryOutcome::NoMatch);
    assert_eq!(r_parq.reason, QueryReason::UnknownCapability);
    assert!(r_parq.to_json_value().to_json_compact().contains("\"rejected_candidates\":[]"));

    // Negative: csv-export on x86_64-windows -> platform_gap (no Linux inheritance)
    let r_win = query_search(
        &snap,
        &SearchQuery {
            capability: Some("csv-export".into()),
            target_platform: Some("x86_64-windows".into()),
            ..SearchQuery::default()
        },
    );
    assert!(!r_win.ok);
    assert_eq!(r_win.outcome, QueryOutcome::Blocked);
    assert_eq!(r_win.reason, QueryReason::MissingEvidence);
    let j_win = r_win.to_json_value().to_json_compact();
    assert!(j_win.contains("\"platform_gap\":true"));
    assert!(j_win.contains("\"available_targets\":[\"x86_64-linux\"]"));

    // Limit clamping (<= 25) and bound pagination cursor
    assert_eq!(MAX_SEARCH_LIMIT, 25);
    let r_p1 = query_search(
        &snap,
        &SearchQuery {
            include_synthetic: true,
            limit: Some(2),
            ..SearchQuery::default()
        },
    );
    assert!(r_p1.ok);
    let cursor_p1 = match &r_p1.data {
        shed::catalog::JsonValue::Obj(m) => match m.get("next_cursor") {
            Some(shed::catalog::JsonValue::Str(s)) => s.clone(),
            other => panic!("expected next_cursor string, got {other:?}"),
        },
        _ => panic!("expected object data"),
    };
    assert!(
        cursor_p1.starts_with("v1:") && cursor_p1.ends_with(":2"),
        "expected bound cursor v1:<hash>:2, got {cursor_p1}"
    );

    let r_p2 = query_search(
        &snap,
        &SearchQuery {
            include_synthetic: true,
            limit: Some(2),
            cursor: Some(cursor_p1.clone()),
            ..SearchQuery::default()
        },
    );
    assert!(r_p2.ok);
    let r_p2_next = match &r_p2.data {
        shed::catalog::JsonValue::Obj(m) => match m.get("next_cursor") {
            Some(shed::catalog::JsonValue::Str(s)) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    };
    if let Some(c2) = r_p2_next {
        let r_p3 = query_search(
            &snap,
            &SearchQuery {
                include_synthetic: true,
                limit: Some(2),
                cursor: Some(c2),
                ..SearchQuery::default()
            },
        );
        assert!(r_p3.ok);
        assert!(r_p3.to_json_value().to_json_compact().contains("\"next_cursor\":null"));
    }

    // Changing limit invalidates the cursor with stale_cursor.
    let r_stale_limit = query_search(
        &snap,
        &SearchQuery {
            include_synthetic: true,
            limit: Some(100), // clamped to 25 != 2
            cursor: Some(cursor_p1.clone()),
            ..SearchQuery::default()
        },
    );
    assert!(!r_stale_limit.ok);
    assert_eq!(r_stale_limit.outcome, QueryOutcome::InvalidRequest);
    assert_eq!(r_stale_limit.reason, QueryReason::StaleCursor);

    // Changing query filter invalidates the cursor with stale_cursor.
    let r_stale = query_search(
        &snap,
        &SearchQuery {
            query: Some("csv".into()),
            include_synthetic: true,
            limit: Some(2),
            cursor: Some(cursor_p1),
            ..SearchQuery::default()
        },
    );
    assert!(!r_stale.ok);
    assert_eq!(r_stale.outcome, QueryOutcome::InvalidRequest);
    assert_eq!(r_stale.reason, QueryReason::StaleCursor);

    // Legacy unbound offset cursor is rejected as malformed.
    let r_legacy = query_search(
        &snap,
        &SearchQuery {
            include_synthetic: true,
            limit: Some(2),
            cursor: Some("offset:2".into()),
            ..SearchQuery::default()
        },
    );
    assert!(!r_legacy.ok);
    assert_eq!(r_legacy.outcome, QueryOutcome::InvalidRequest);
    assert_eq!(r_legacy.reason, QueryReason::InvalidArgument);
}

#[test]
fn unlisted_civil_has_zero_existence_oracle_across_all_direct_queries() {
    let snap = builtin_catalog_snapshot();

    // search
    let s = query_search(
        &snap,
        &SearchQuery {
            query: Some("civil".into()),
            include_synthetic: true,
            ..SearchQuery::default()
        },
    );
    assert!(!render_query_response_json(&s).contains("shed/civil"));

    // inspect
    let i_civil = query_inspect(
        &snap,
        &InspectQuery {
            package_id: "shed/civil".into(),
            version: Some("0.1.0".into()),
            include_synthetic: false,
        },
    );
    let i_none = query_inspect(
        &snap,
        &InspectQuery {
            package_id: "shed/does-not-exist".into(),
            version: Some("0.1.0".into()),
            include_synthetic: false,
        },
    );
    assert_eq!(i_civil.outcome, QueryOutcome::NotFound);
    assert_eq!(
        render_query_response_json(&i_civil),
        render_query_response_json(&i_none)
    );

    // example
    let ex_civil = query_example(
        &snap,
        &ExampleQuery {
            package_id: "shed/civil".into(),
            version: Some("0.1.0".into()),
            export: None,
            include_synthetic: false,
        },
    );
    let ex_none = query_example(
        &snap,
        &ExampleQuery {
            package_id: "shed/does-not-exist".into(),
            version: Some("0.1.0".into()),
            export: None,
            include_synthetic: false,
        },
    );
    assert_eq!(
        render_query_response_json(&ex_civil),
        render_query_response_json(&ex_none)
    );

    // evidence
    let ev_civil = query_evidence(
        &snap,
        &EvidenceQuery {
            package_id: "shed/civil".into(),
            version: Some("0.1.0".into()),
            impl_id: None,
            target_platform: None,
            include_synthetic: false,
        },
    );
    let ev_none = query_evidence(
        &snap,
        &EvidenceQuery {
            package_id: "shed/does-not-exist".into(),
            version: Some("0.1.0".into()),
            impl_id: None,
            target_platform: None,
            include_synthetic: false,
        },
    );
    assert_eq!(
        render_query_response_json(&ev_civil),
        render_query_response_json(&ev_none)
    );

    // compare (both version diff & impl diff)
    let c_civil = query_compare(
        &snap,
        &CompareQuery::ImplDiff {
            left: CompareEndpoint {
                package_id: "shed/csv".into(),
                version: Some("0.1.0".into()),
                impl_id: None,
                target_platform: None,
            },
            right: CompareEndpoint {
                package_id: "shed/civil".into(),
                version: Some("0.1.0".into()),
                impl_id: None,
                target_platform: None,
            },
            include_synthetic: false,
        },
    );
    let c_none = query_compare(
        &snap,
        &CompareQuery::ImplDiff {
            left: CompareEndpoint {
                package_id: "shed/csv".into(),
                version: Some("0.1.0".into()),
                impl_id: None,
                target_platform: None,
            },
            right: CompareEndpoint {
                package_id: "shed/does-not-exist".into(),
                version: Some("0.1.0".into()),
                impl_id: None,
                target_platform: None,
            },
            include_synthetic: false,
        },
    );
    assert_eq!(
        render_query_response_json(&c_civil),
        render_query_response_json(&c_none)
    );

    // plan
    let p_civil = query_plan(
        &snap,
        &PlanQuery {
            package_id: "shed/civil".into(),
            version: Some("0.1.0".into()),
            target_platform: None,
            impl_id: None,
            include_synthetic: false,
        },
    );
    let p_none = query_plan(
        &snap,
        &PlanQuery {
            package_id: "shed/does-not-exist".into(),
            version: Some("0.1.0".into()),
            target_platform: None,
            impl_id: None,
            include_synthetic: false,
        },
    );
    assert_eq!(
        render_query_response_json(&p_civil),
        render_query_response_json(&p_none)
    );

    // direct explain
    let x_civil = query_explain(
        &snap,
        &ExplainQuery {
            package_id: "shed/civil".into(),
            version: Some("0.1.0".into()),
            target_platform: None,
            impl_id: None,
            include_synthetic: false,
        },
    );
    let x_none = query_explain(
        &snap,
        &ExplainQuery {
            package_id: "shed/does-not-exist".into(),
            version: Some("0.1.0".into()),
            target_platform: None,
            impl_id: None,
            include_synthetic: false,
        },
    );
    assert_eq!(
        render_query_response_json(&x_civil),
        render_query_response_json(&x_none)
    );

    // transitive explain/plan on listed shed/xlsx DOES surface minimal blocker
    let x_xlsx = query_explain(
        &snap,
        &ExplainQuery {
            package_id: "shed/xlsx".into(),
            version: Some("0.1.0".into()),
            target_platform: None,
            impl_id: None,
            include_synthetic: false,
        },
    );
    assert_eq!(x_xlsx.outcome, QueryOutcome::Blocked);
    assert_eq!(x_xlsx.reason, QueryReason::HumanReviewRequired);
    assert!(x_xlsx.next_action.requires_human);
    assert!(x_xlsx
        .to_json_value()
        .to_json_compact()
        .contains("\"shortest_path\":[\"shed/xlsx\",\"shed/civil\"]"));
}

#[test]
fn multi_crate_private_helper_visibility_and_invalidation() {
    let snap = builtin_catalog_snapshot();

    // inspect hides private helpers from public_exports
    let insp = query_inspect(
        &snap,
        &InspectQuery {
            package_id: "demo/mini-report".into(),
            version: Some("0.1.0".into()),
            include_synthetic: true,
        },
    );
    assert!(insp.ok);
    assert!(insp.synthetic_included);
    let insp_j = insp.to_json_value().to_json_compact();
    assert!(insp_j.contains("\"name\":\"report\""));
    assert!(insp_j.contains("\"private_helper_count\":4"));
    assert!(!insp_j.contains("demo_shared_fmt"));
    assert!(!insp_j.contains("demo_unused_audit"));

    // example blocks private helper export
    let ex_priv = query_example(
        &snap,
        &ExampleQuery {
            package_id: "demo/mini-report".into(),
            version: Some("0.1.0".into()),
            export: Some("shared_fmt".into()),
            include_synthetic: true,
        },
    );
    assert_eq!(ex_priv.outcome, QueryOutcome::Blocked);
    assert_eq!(ex_priv.reason, QueryReason::PrivateExport);

    // evidence closure shows all private helpers
    let ev = query_evidence(
        &snap,
        &EvidenceQuery {
            package_id: "demo/mini-report".into(),
            version: Some("0.1.0".into()),
            impl_id: None,
            target_platform: Some("x86_64-linux".into()),
            include_synthetic: true,
        },
    );
    let ev_j = ev.to_json_value().to_json_compact();
    for helper in ["shared_fmt", "csv_row", "summary_line", "unused_audit"] {
        assert!(ev_j.contains(helper), "missing helper {} in evidence closure", helper);
    }

    // compare 0.1.0 -> 0.1.1 detects helper-only invalidation
    let cmp = query_compare(
        &snap,
        &CompareQuery::VersionDiff {
            package_id: "demo/mini-report".into(),
            from_version: "0.1.0".into(),
            to_version: "0.1.1".into(),
            include_synthetic: true,
        },
    );
    let cmp_j = cmp.to_json_value().to_json_compact();
    assert!(cmp_j.contains("\"helper_only_invalidation\":true"));
    assert!(cmp_j.contains("\"reverification_required\":true"));
    assert!(cmp_j.contains("\"changed_private_helpers\":[\"shared_fmt\"]"));
    assert!(cmp_j.contains("\"affected_public_exports\":[\"report\"]"));
    assert!(cmp_j.contains("\"public_exports_changed\":false"));
}

#[test]
fn strict_non_inheritance_across_impl_target_and_identity() {
    let snap = builtin_catalog_snapshot();
    let csv = snap.find_listed_release("shed/csv", Some("0.1.0")).unwrap();
    let ref_imp = snap.find_implementation(REFERENCE_IMPL_ID).unwrap();

    // Exact match passes
    assert!(matches!(
        lookup_verdict_exact(csv, REFERENCE_IMPL_ID, "x86_64-linux", Some(ref_imp)),
        VerdictLookup::Exact(_)
    ));

    // Wrong target triple -> Missing with platform_gap=true
    match lookup_verdict_exact(csv, REFERENCE_IMPL_ID, "aarch64-linux", Some(ref_imp)) {
        VerdictLookup::Missing {
            platform_gap,
            available_targets,
            ..
        } => {
            assert!(platform_gap);
            assert_eq!(available_targets, vec!["x86_64-linux".to_string()]);
        }
        VerdictLookup::Exact(_) => panic!("must not inherit across target_triple"),
    }

    // Different binary digest with same impl_id -> Missing
    let mut modified_imp = ref_imp.clone();
    modified_imp.binary_sha256 = "f".repeat(64);
    assert!(matches!(
        lookup_verdict_exact(csv, REFERENCE_IMPL_ID, "x86_64-linux", Some(&modified_imp)),
        VerdictLookup::Missing { .. }
    ));

    // Different compiler flags with same impl_id -> Missing
    let mut modified_flags = ref_imp.clone();
    modified_flags.flags.push("--extra".into());
    assert!(matches!(
        lookup_verdict_exact(csv, REFERENCE_IMPL_ID, "x86_64-linux", Some(&modified_flags)),
        VerdictLookup::Missing { .. }
    ));

    // Unknown impl_id -> Missing
    assert!(matches!(
        lookup_verdict_exact(csv, "unknown/impl@1.0.0", "x86_64-linux", None),
        VerdictLookup::Missing {
            platform_gap: false,
            ..
        }
    ));
}

#[test]
fn input_validation_rejects_paths_urls_and_commands() {
    let allowed = &["package_id", "version", "query"];
    assert!(validate_query_field_name("package_id", allowed).is_ok());
    for forbidden in [
        "manifest_path",
        "path",
        "url",
        "command",
        "files",
        "credentials",
        "extra_unknown",
    ] {
        assert!(
            validate_query_field_name(forbidden, allowed).is_err(),
            "field '{}' must be rejected",
            forbidden
        );
    }

    let snap = builtin_catalog_snapshot();
    let bad_url = query_inspect(
        &snap,
        &InspectQuery {
            package_id: "https://evil.example/pkg".into(),
            version: None,
            include_synthetic: false,
        },
    );
    assert_eq!(bad_url.outcome, QueryOutcome::InvalidRequest);
    assert_eq!(bad_url.reason, QueryReason::InvalidArgument);

    let bad_traversal = query_inspect(
        &snap,
        &InspectQuery {
            package_id: "../secret".into(),
            version: None,
            include_synthetic: false,
        },
    );
    assert_eq!(bad_traversal.outcome, QueryOutcome::InvalidRequest);
    assert_eq!(bad_traversal.reason, QueryReason::InvalidArgument);
}

#[test]
fn full_18_case_compatibility_corpus_passes_via_api_and_cli() {
    let snap = builtin_catalog_snapshot();
    let rep = evaluate_compatibility_corpus(&snap);
    assert_eq!(rep.total, 23);
    assert_eq!(rep.failed, 0, "corpus failures: {:?}", rep.cases);
    assert!(rep.all_passed);

    let (code, stdout, stderr) = run_shed(&["catalog", "corpus", "--format", "json"]);
    assert_eq!(code, 0, "stderr={}", stderr);
    assert_eq!(stdout, render_corpus_json(&rep));
    assert!(stdout.contains("\"all_passed\": true"));
    assert!(stdout.contains("\"total\": 23"));
}

#[test]
fn cli_catalog_subcommands_match_library_decisions() {
    // search csv-export Linux
    let (code, stdout, stderr) = run_shed(&[
        "catalog",
        "search",
        "--capability",
        "csv-export",
        "--target",
        "x86_64-linux",
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "stderr={}", stderr);
    assert!(stdout.contains("\"package_id\": \"shed/csv\""));

    // search csv-import (unsupported_capability)
    let (code, stdout, _) = run_shed(&[
        "catalog",
        "search",
        "--capability",
        "csv-import",
        "--format",
        "json",
    ]);
    assert_eq!(code, 1);
    assert!(stdout.contains("\"reason\": \"unsupported_capability\""));

    // search parquet-import (unknown_capability)
    let (code, stdout, _) = run_shed(&[
        "catalog",
        "search",
        "--capability",
        "parquet-import",
        "--format",
        "json",
    ]);
    assert_eq!(code, 1);
    assert!(stdout.contains("\"reason\": \"unknown_capability\""));

    // example shed/csv
    let (code, stdout, _) = run_shed(&[
        "catalog",
        "example",
        "--package",
        "shed/csv",
        "--version",
        "0.1.0",
        "--export",
        "csv",
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("\"expected_output_bytes_len\": 107"));
    assert!(stdout.contains("13b0d3a90d2e2710807c5a3e572b0be46642a579aae37ad76a25141973b89a61"));

    // compare demo/mini-report 0.1.0 -> 0.1.1 (requires explicit --include-synthetic)
    let (code, stdout, _) = run_shed(&[
        "catalog",
        "compare",
        "--package",
        "demo/mini-report",
        "--from",
        "0.1.0",
        "--to",
        "0.1.1",
        "--include-synthetic",
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("\"helper_only_invalidation\": true"));

    // compare impls on shed/money (requires explicit --include-synthetic)
    let (code, stdout, _) = run_shed(&[
        "catalog",
        "compare",
        "--package",
        "shed/money",
        "--impl-a",
        REFERENCE_IMPL_ID,
        "--impl-b",
        SYNTH_IMPL_ID,
        "--include-synthetic",
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("\"behavioral_divergence\": true"));
    assert!(stdout.contains("\"missing_checker_right\": true"));

    // plan shed/xlsx
    let (code, stdout, _) = run_shed(&["catalog", "plan", "--package", "shed/xlsx"]);
    assert_eq!(code, 1);
    assert!(stdout.contains("\"reason\": \"human_review_required\""));
    assert!(stdout.contains("\"authorizes_publish\": false"));
    assert!(stdout.contains("\"signed\": false"));

    // explain shed/xlsx
    let (code, stdout, _) = run_shed(&["catalog", "explain", "--package", "shed/xlsx"]);
    assert_eq!(code, 1);
    assert!(stdout.contains("\"shed/civil\""));

    // export-snapshot matches library
    let (code, stdout, _) = run_shed(&["catalog", "export-snapshot"]);
    assert_eq!(code, 0);
    assert_eq!(stdout, render_snapshot_json(&builtin_catalog_snapshot()));
}

#[test]
fn review_nb_regression_money_bytes_impl_diff_validation_and_platform_gap() {
    let snap = builtin_catalog_snapshot();

    // 1. Every example with expected_output_bytes_len matches its expected_stdout or decoded base64.
    let money = snap.find_listed_release("shed/money", Some("0.1.0")).unwrap();
    let money_ex = &money.examples[0];
    assert_eq!(money_ex.expected_stdout.len(), 69);
    assert_eq!(money_ex.expected_output_bytes_len, Some(69));

    // 2. CompareQuery::ImplDiff validates impl_id / version / target_platform strings.
    let bad_impl = query_compare(
        &snap,
        &CompareQuery::ImplDiff {
            left: CompareEndpoint {
                package_id: "shed/money".into(),
                version: None,
                impl_id: Some("bad://url".into()),
                target_platform: None,
            },
            right: CompareEndpoint {
                package_id: "shed/money".into(),
                version: None,
                impl_id: Some(SYNTH_IMPL_ID.into()),
                target_platform: None,
            },
            include_synthetic: false,
        },
    );
    assert!(!bad_impl.ok);
    assert_eq!(bad_impl.reason, QueryReason::InvalidArgument);

    // 3. Unknown impl_id on capability search must NOT set top-level platform_gap=true.
    let unknown_impl = query_search(
        &snap,
        &SearchQuery {
            query: None,
            capability: Some("csv-export".into()),
            target_platform: Some("x86_64-linux".into()),
            impl_id: Some("unknown/impl@9.9.9".into()),
            include_synthetic: false,
            include_unavailable: false,
            limit: None,
            cursor: None,
        },
    );
    assert!(!unknown_impl.ok);
    assert_eq!(unknown_impl.reason, QueryReason::MissingEvidence);
    let rendered = render_query_response_json(&unknown_impl);
    assert!(rendered.contains("\"platform_gap\": false"));
    assert!(!rendered.contains("\"platform_gap\": true"));

    // 4. Example lookup accepts public_import name (e.g. cascabel_csv) as well as short export name.
    let ex_by_import = query_example(
        &snap,
        &ExampleQuery {
            package_id: "shed/csv".into(),
            version: None,
            export: Some("cascabel_csv".into()),
            include_synthetic: false,
        },
    );
    assert!(ex_by_import.ok);
}

#[test]
fn demo_and_public_admission_are_strictly_separated() {
    let demo = builtin_catalog_snapshot();
    assert_eq!(demo.catalog_mode, CatalogMode::FixtureDemo);
    assert!(demo.validate().is_ok());

    for pkg in &demo.packages {
        assert!(pkg.fixture, "{} must have fixture=true", pkg.package_id);
        assert!(!pkg.admitted, "{} must have admitted=false", pkg.package_id);
        assert!(!pkg.listed, "{} must have listed=false", pkg.package_id);
        assert_eq!(
            pkg.review_level, None,
            "{} must have review_level=None in demo",
            pkg.package_id
        );
        assert_eq!(
            pkg.admission_evidence_ref, None,
            "{} must have admission_evidence_ref=None in demo",
            pkg.package_id
        );
        assert!(
            !pkg.attributes.maintainer.consent_recorded,
            "{} must not fabricate consent_recorded",
            pkg.package_id
        );
        match pkg.package_id.as_str() {
            "shed/csv" | "shed/money" => {
                assert!(pkg.grounded_in_real_inputs);
                assert!(pkg.demo_visible);
                assert_eq!(pkg.illustrative_review_level, Some(ReviewLevel::Tested));
            }
            "shed/xlsx" => {
                assert!(pkg.grounded_in_real_inputs);
                assert!(pkg.demo_visible);
                assert_eq!(pkg.illustrative_review_level, Some(ReviewLevel::Listed));
            }
            "shed/civil" => {
                assert!(pkg.grounded_in_real_inputs);
                assert!(!pkg.demo_visible);
                assert_eq!(pkg.illustrative_review_level, None);
            }
            "demo/mini-report" => {
                assert!(!pkg.grounded_in_real_inputs);
                assert!(pkg.demo_visible);
                assert_eq!(pkg.illustrative_review_level, None);
            }
            other => panic!("unexpected demo package {other}"),
        }
    }

    // Full demo export is NEVER the public projection: projection has 0 packages and 0 synthetic impls.
    let public_proj = demo.to_public_projection();
    assert_eq!(public_proj.catalog_mode, CatalogMode::PublicDeployed);
    assert!(!public_proj.synthetic_data_present);
    assert_eq!(public_proj.packages.len(), 0);
    assert!(public_proj.implementations.iter().all(|i| !i.synthetic));
    assert!(public_proj.source_evidence.iter().all(|e| !e.synthetic));
    assert!(public_proj.validate().is_ok());

    // Build a minimal valid PublicDeployed snapshot to test every rejection rule
    // (strictly synthetic test fixture data, never emitted in production).
    let rules_digest = "a".repeat(64);
    let assumptions_digest = "b".repeat(64);
    let tree_sha = "c".repeat(64);
    let closure_sha = "d".repeat(64);

    let mut valid_pub = public_proj.clone();
    let mut ref_imp = demo.find_implementation(REFERENCE_IMPL_ID).unwrap().clone();
    ref_imp.rules_digest = Some(rules_digest.clone());
    ref_imp.assumptions_digest = Some(assumptions_digest.clone());
    valid_pub.reference_impl_id = ref_imp.impl_id.clone();
    valid_pub.implementations = vec![ref_imp.clone()];

    let mut admitted_pkg = demo
        .packages
        .iter()
        .find(|p| p.package_id == "shed/csv")
        .unwrap()
        .clone();
    admitted_pkg.package_id = "acme/sample-csv".into();
    admitted_pkg.admitted = true;
    admitted_pkg.listed = true;
    admitted_pkg.demo_visible = false;
    admitted_pkg.fixture = false;
    admitted_pkg.synthetic = false;
    admitted_pkg.review_level = Some(ReviewLevel::Tested);
    admitted_pkg.illustrative_review_level = None;
    admitted_pkg.admission_evidence_ref = Some("ev-test-adm".into());
    admitted_pkg.attributes.maintainer.consent_recorded = true;
    admitted_pkg.source_pin.tree_sha256 = Some(tree_sha.clone());
    admitted_pkg.source_pin.closure_sha256 = Some(closure_sha.clone());
    let archive_sha = admitted_pkg.source_pin.archive_sha256.clone().unwrap();
    admitted_pkg.evidence_summary.evidence_refs = vec!["ev-test-build".into(), "ev-test-ai".into()];
    admitted_pkg.implementations.retain(|r| !r.synthetic);
    admitted_pkg.implementations[0].rules_digest = Some(rules_digest.clone());
    admitted_pkg.implementations[0].assumptions_digest = Some(assumptions_digest.clone());
    admitted_pkg.implementations[0].verdicts.run = VerdictState::Pass;
    admitted_pkg.implementations[0].verdicts.contract_check = VerdictState::Untested;
    admitted_pkg.implementations[0].evidence_refs = vec!["ev-test-build".into()];
    admitted_pkg.examples.retain(|e| !e.synthetic);

    let make_ev = |id: &str, kind: shed::catalog::EvidenceKind, with_impl: bool| {
        shed::catalog::EvidenceRecord {
            evidence_id: id.into(),
            kind,
            package_id: admitted_pkg.package_id.clone(),
            version: admitted_pkg.version.clone(),
            source_pin_revision: admitted_pkg.source_pin.revision.clone(),
            source_pin_tree_sha256: tree_sha.clone(),
            source_pin_subdir: admitted_pkg.source_pin.subdir.clone(),
            archive_sha256: archive_sha.clone(),
            closure_sha256: closure_sha.clone(),
            impl_id: if with_impl { Some(ref_imp.impl_id.clone()) } else { None },
            impl_revision: if with_impl { Some(ref_imp.revision.clone()) } else { None },
            impl_binary_sha256: if with_impl { Some(ref_imp.binary_sha256.clone()) } else { None },
            impl_flags: if with_impl { ref_imp.flags.clone() } else { Vec::new() },
            rules_digest: if with_impl { Some(rules_digest.clone()) } else { None },
            assumptions_digest: if with_impl { Some(assumptions_digest.clone()) } else { None },
            target_triple: if with_impl { Some(ref_imp.target_triple.clone()) } else { None },
            checker_id: None,
            checker_version: None,
            result: VerdictState::Pass,
            digest_sha256: "e".repeat(64),
            synthetic: false,
        }
    };
    valid_pub.evidence_records = vec![
        make_ev("ev-test-adm", shed::catalog::EvidenceKind::HumanAdmission, false),
        make_ev("ev-test-build", shed::catalog::EvidenceKind::BuildTest, true),
        make_ev("ev-test-ai", shed::catalog::EvidenceKind::AiReview, false),
    ];
    valid_pub.packages.push(admitted_pkg);
    assert!(valid_pub.validate().is_ok(), "{:?}", valid_pub.validate());

    let q_pub = query_inspect(
        &valid_pub,
        &InspectQuery {
            package_id: "acme/sample-csv".into(),
            version: Some("0.1.0".into()),
            include_synthetic: false,
        },
    );
    assert!(q_pub.ok);
    assert_eq!(q_pub.catalog_mode, CatalogMode::PublicDeployed);
    assert!(q_pub.admission_authoritative);

    // Every single violation in PublicDeployed mode must fail validate().
    let mut bad = valid_pub.clone();
    bad.synthetic_data_present = true;
    assert!(bad.validate().is_err());

    let mut bad = valid_pub.clone();
    bad.packages[0].synthetic = true;
    assert!(bad.validate().is_err());

    let mut bad = valid_pub.clone();
    bad.packages[0].fixture = true;
    assert!(bad.validate().is_err());

    let mut bad = valid_pub.clone();
    bad.packages[0].admitted = false;
    assert!(bad.validate().is_err());

    let mut bad = valid_pub.clone();
    bad.packages[0].listed = false;
    assert!(bad.validate().is_err());

    let mut bad = valid_pub.clone();
    bad.packages[0].illustrative_review_level = Some(ReviewLevel::Tested);
    assert!(bad.validate().is_err());

    // Consent is recorded but not required, and its absence stays visible.
    let mut unasked = valid_pub.clone();
    unasked.packages[0].attributes.maintainer.consent_recorded = false;
    unasked.validate().unwrap();
    let note = "maintainer_consent_not_recorded";
    assert!(unasked.packages[0].to_public_inspect_json().to_json_compact().contains(note));
    assert!(!valid_pub.packages[0].to_public_inspect_json().to_json_compact().contains(note));

    let mut bad = valid_pub.clone();
    bad.packages[0].review_level = None;
    assert!(bad.validate().is_err());

    let mut bad = valid_pub.clone();
    bad.packages[0].admission_evidence_ref = None;
    assert!(bad.validate().is_err());

    let mut bad = valid_pub.clone();
    bad.packages[0].evidence_summary.evidence_refs.clear();
    assert!(bad.validate().is_err());
}

#[test]
fn cli_catalog_help_is_concise_and_subcommand_specific() {
    let (code, overview, stderr) = run_shed(&["catalog", "--help"]);
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(overview.contains("fixture-demo"), "overview={overview}");
    assert!(overview.contains("--include-synthetic"), "overview={overview}");

    let subcommands = [
        "search",
        "inspect",
        "example",
        "evidence",
        "compare",
        "plan",
        "explain",
        "contracts",
        "gaps",
        "compare-contracts",
        "corpus",
        "export-snapshot",
        "build-snapshot",
        "validate-snapshot",
    ];
    let mut seen = std::collections::BTreeSet::new();
    for sub in subcommands {
        let (code, out, stderr) = run_shed(&["catalog", sub, "--help"]);
        assert_eq!(code, 0, "{sub} --help stderr={stderr}");
        assert!(
            out.contains(&format!("shed catalog {sub}")),
            "{sub} --help missing subcommand name:\n{out}"
        );
        assert!(out.contains("Example:"), "{sub} --help missing example:\n{out}");
        assert_ne!(out, overview, "{sub} --help should differ from overview");
        assert!(
            seen.insert(out.clone()),
            "{sub} --help must be distinct from other subcommands"
        );
    }
}

// ============================================================================
// Recursive JSON parser & synthetic truthfulness invariant checker (zero deps)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum TestJson {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<TestJson>),
    Obj(Vec<(String, TestJson)>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self) -> Result<TestJson, String> {
        self.skip_ws();
        let Some(&b) = self.bytes.get(self.pos) else {
            return Err("unexpected EOF".into());
        };
        match b {
            b'n' => {
                self.expect_lit(b"null")?;
                Ok(TestJson::Null)
            }
            b't' => {
                self.expect_lit(b"true")?;
                Ok(TestJson::Bool(true))
            }
            b'f' => {
                self.expect_lit(b"false")?;
                Ok(TestJson::Bool(false))
            }
            b'"' => Ok(TestJson::Str(self.parse_string()?)),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => Ok(TestJson::Num(self.parse_number()?)),
            _ => Err(format!("unexpected byte {} at {}", b as char, self.pos)),
        }
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("expected {:?} at {}", lit, self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        assert_eq!(self.bytes[self.pos], b'"');
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.bytes.get(self.pos).copied().ok_or("unterminated escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(
                                self.bytes
                                    .get(self.pos..self.pos + 4)
                                    .ok_or("short unicode escape")?,
                            )
                            .map_err(|_| "invalid utf8 in unicode escape")?;
                            self.pos += 4;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "bad unicode hex")?;
                            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                        }
                        other => return Err(format!("bad escape \\{}", other as char)),
                    }
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                    {
                        self.pos += 1;
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| "invalid utf8 in string")?;
                    out.push_str(slice);
                }
            }
        }
        Err("unterminated string".into())
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
            )
        {
            self.pos += 1;
        }
        Ok(std::str::from_utf8(&self.bytes[start..self.pos])
            .unwrap()
            .to_string())
    }

    fn parse_array(&mut self) -> Result<TestJson, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(TestJson::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(TestJson::Arr(items));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<TestJson, String> {
        self.pos += 1;
        let mut entries = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(TestJson::Obj(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!("expected ':' at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(TestJson::Obj(entries));
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }
}

fn scan_synthetic(val: &TestJson, path: &str, found_synth_flag: &mut Vec<String>, found_synth_str: &mut Vec<String>) {
    match val {
        TestJson::Str(s) => {
            if s.contains("synth/rattle-alt-llvm") || s.contains("demo/mini-report") {
                found_synth_str.push(format!("{path}={s}"));
            }
        }
        TestJson::Arr(items) => {
            for (i, item) in items.iter().enumerate() {
                scan_synthetic(item, &format!("{path}[{i}]"), found_synth_flag, found_synth_str);
            }
        }
        TestJson::Obj(entries) => {
            for (k, v) in entries {
                let child = format!("{path}.{k}");
                if k == "synthetic" && matches!(v, TestJson::Bool(true)) {
                    found_synth_flag.push(child.clone());
                }
                scan_synthetic(v, &child, found_synth_flag, found_synth_str);
            }
        }
        _ => {}
    }
}

fn assert_synthetic_truthfulness(label: &str, raw_json: &str) {
    let parsed = JsonParser::new(raw_json)
        .parse_value()
        .unwrap_or_else(|e| panic!("{label}: invalid JSON: {e}\n{raw_json}"));
    let TestJson::Obj(entries) = &parsed else {
        panic!("{label}: expected top-level JSON object");
    };
    let synthetic_included = entries
        .iter()
        .find(|(k, _)| k == "synthetic_included")
        .and_then(|(_, v)| match v {
            TestJson::Bool(b) => Some(*b),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{label}: missing boolean top-level synthetic_included"));

    let mut found_flags = Vec::new();
    let mut found_strs = Vec::new();
    scan_synthetic(&parsed, "$", &mut found_flags, &mut found_strs);

    if !synthetic_included {
        assert!(
            found_flags.is_empty(),
            "{label}: synthetic_included=false but nested synthetic=true found at {found_flags:?}"
        );
        assert!(
            found_strs.is_empty(),
            "{label}: synthetic_included=false but synthetic identifier leaked at {found_strs:?}"
        );
    } else {
        assert!(
            !found_flags.is_empty(),
            "{label}: synthetic_included=true but no nested object was labeled synthetic=true"
        );
    }
}

#[test]
fn cli_recursive_synthetic_truthfulness_all_seven_ops() {
    // Default queries (include_synthetic=false) must omit ALL synthetic records everywhere.
    let default_cases: Vec<(&str, &[&str], i32)> = vec![
        ("search_default", &["catalog", "search", "--format", "json"], 0),
        ("search_csv_export", &["catalog", "search", "--capability", "csv-export", "--format", "json"], 0),
        ("search_mini_report_hidden", &["catalog", "search", "--query", "mini-report", "--format", "json"], 0),
        ("inspect_csv", &["catalog", "inspect", "--package", "shed/csv", "--format", "json"], 0),
        ("inspect_money", &["catalog", "inspect", "--package", "shed/money", "--format", "json"], 0),
        ("inspect_xlsx", &["catalog", "inspect", "--package", "shed/xlsx", "--format", "json"], 0),
        ("inspect_mini_hidden", &["catalog", "inspect", "--package", "demo/mini-report", "--format", "json"], 1),
        ("example_csv", &["catalog", "example", "--package", "shed/csv", "--format", "json"], 0),
        ("example_money", &["catalog", "example", "--package", "shed/money", "--format", "json"], 0),
        ("example_mini_hidden", &["catalog", "example", "--package", "demo/mini-report", "--format", "json"], 1),
        ("evidence_csv", &["catalog", "evidence", "--package", "shed/csv", "--format", "json"], 0),
        ("evidence_money", &["catalog", "evidence", "--package", "shed/money", "--format", "json"], 0),
        ("evidence_xlsx", &["catalog", "evidence", "--package", "shed/xlsx", "--format", "json"], 0),
        ("evidence_mini_hidden", &["catalog", "evidence", "--package", "demo/mini-report", "--format", "json"], 1),
        ("compare_mini_hidden", &["catalog", "compare", "--package", "demo/mini-report", "--from", "0.1.0", "--to", "0.1.1", "--format", "json"], 1),
        ("plan_csv", &["catalog", "plan", "--package", "shed/csv", "--format", "json"], 0),
        ("plan_money", &["catalog", "plan", "--package", "shed/money", "--format", "json"], 0),
        ("plan_xlsx", &["catalog", "plan", "--package", "shed/xlsx", "--format", "json"], 1),
        ("explain_csv", &["catalog", "explain", "--package", "shed/csv", "--format", "json"], 0),
        ("explain_money", &["catalog", "explain", "--package", "shed/money", "--format", "json"], 0),
        ("explain_xlsx", &["catalog", "explain", "--package", "shed/xlsx", "--format", "json"], 1),
    ];
    for (label, args, expected_code) in default_cases {
        let (code, stdout, stderr) = run_shed(args);
        assert_eq!(code, expected_code, "{label}: stderr={stderr}\nstdout={stdout}");
        assert_synthetic_truthfulness(label, &stdout);
        assert!(
            stdout.contains("\"synthetic_included\": false"),
            "{label}: expected synthetic_included=false\n{stdout}"
        );
    }

    // Explicit synthetic impl_id without --include-synthetic must be refused cleanly.
    let refusal_cases: Vec<(&str, &[&str])> = vec![
        ("refuse_search_synth", &["catalog", "search", "--impl", SYNTH_IMPL_ID, "--format", "json"]),
        ("refuse_evidence_synth", &["catalog", "evidence", "--package", "shed/csv", "--impl", SYNTH_IMPL_ID, "--format", "json"]),
        ("refuse_compare_synth", &["catalog", "compare", "--package", "shed/money", "--impl-a", REFERENCE_IMPL_ID, "--impl-b", SYNTH_IMPL_ID, "--format", "json"]),
        ("refuse_plan_synth", &["catalog", "plan", "--package", "shed/csv", "--impl", SYNTH_IMPL_ID, "--format", "json"]),
        ("refuse_explain_synth", &["catalog", "explain", "--package", "shed/money", "--impl", SYNTH_IMPL_ID, "--format", "json"]),
    ];
    for (label, args) in refusal_cases {
        let (code, stdout, stderr) = run_shed(args);
        assert_eq!(code, 2, "{label}: expected exit 2, stderr={stderr}\nstdout={stdout}");
        assert!(stdout.contains("\"reason\": \"invalid_argument\""), "{label}: {stdout}");
        assert!(stdout.contains("include_synthetic=true"), "{label}: {stdout}");
        assert_synthetic_truthfulness(label, &stdout);
    }

    // Explicit opt-in (--include-synthetic) sets synthetic_included=true and labels every synthetic entry.
    let optin_cases: Vec<(&str, &[&str], i32)> = vec![
        ("search_synth_optin", &["catalog", "search", "--include-synthetic", "--format", "json"], 0),
        ("inspect_csv_optin", &["catalog", "inspect", "--package", "shed/csv", "--include-synthetic", "--format", "json"], 0),
        ("inspect_money_optin", &["catalog", "inspect", "--package", "shed/money", "--include-synthetic", "--format", "json"], 0),
        ("inspect_xlsx_optin", &["catalog", "inspect", "--package", "shed/xlsx", "--include-synthetic", "--format", "json"], 0),
        ("inspect_mini_optin", &["catalog", "inspect", "--package", "demo/mini-report", "--include-synthetic", "--format", "json"], 0),
        ("example_mini_optin", &["catalog", "example", "--package", "demo/mini-report", "--include-synthetic", "--format", "json"], 0),
        ("evidence_csv_synth_optin", &["catalog", "evidence", "--package", "shed/csv", "--impl", SYNTH_IMPL_ID, "--include-synthetic", "--format", "json"], 0),
        ("compare_money_synth_optin", &["catalog", "compare", "--package", "shed/money", "--impl-a", REFERENCE_IMPL_ID, "--impl-b", SYNTH_IMPL_ID, "--include-synthetic", "--format", "json"], 0),
        ("plan_csv_synth_optin", &["catalog", "plan", "--package", "shed/csv", "--impl", SYNTH_IMPL_ID, "--include-synthetic", "--format", "json"], 0),
        ("explain_money_synth_optin", &["catalog", "explain", "--package", "shed/money", "--impl", SYNTH_IMPL_ID, "--include-synthetic", "--format", "json"], 1),
        ("search_csv_export_synth_ok_optin", &["catalog", "search", "--capability", "csv-export", "--impl", SYNTH_IMPL_ID, "--include-synthetic", "--format", "json"], 0),
        ("search_csv_export_synth_windows_gap_optin", &["catalog", "search", "--capability", "csv-export", "--target", "x86_64-windows", "--impl", SYNTH_IMPL_ID, "--include-synthetic", "--format", "json"], 1),
    ];
    for (label, args, expected_code) in optin_cases {
        let (code, stdout, stderr) = run_shed(args);
        assert_eq!(code, expected_code, "{label}: stderr={stderr}\nstdout={stdout}");
        assert_synthetic_truthfulness(label, &stdout);
        assert!(
            stdout.contains("\"synthetic_included\": true"),
            "{label}: expected synthetic_included=true\n{stdout}"
        );
    }
}
