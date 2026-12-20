use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::error::ShedError;
use shed::format::{render_plan, render_verification, OutputFormat};
use shed::graph::build_plan;
use shed::manifest::{load_workspace, CrateExportPolicy, PackageKind};
use shed::pack::pack_workspace;
use shed::verify::verify_workspace;

const RATTLE_COMMIT: &str = "3237c1496bb7566637d2bacf51c67d8c984d4e56";
const BAZEL_VERSION: &str = "9.3.1";

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn scratch_dir(label: &str) -> PathBuf {
    let base = std::env::temp_dir();
    assert!(
        !base.starts_with("/tmp"),
        "TMPDIR must point to disk-backed scratch, not /tmp (got {})",
        base.display()
    );
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("shed-a34-{}-{}-{}", label, std::process::id(), n));
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("clean old scratch dir");
    }
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write file");
}

fn write_lock(path: &Path, crate_name: &str, items: u64) {
    let mut s = format!("# contracts-lock 1\n# crate {}\n", crate_name);
    s.push_str(&format!("crate\t{}\tdeadbeef\n", crate_name));
    for i in 0..items {
        s.push_str(&format!("item\tfn_{}\t0123456789abcdef\n", i));
    }
    write_file(path, &s);
}

fn ws_root_toml(schema: u64, members: &[&str], require_locks: bool, allowed_kinds: &[&str]) -> String {
    let members_toml = members
        .iter()
        .map(|m| format!("\"{}\"", m))
        .collect::<Vec<_>>()
        .join(", ");
    let kinds_toml = allowed_kinds
        .iter()
        .map(|k| format!("\"{}\"", k))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"schema = {schema}

[workspace]
members = [{members_toml}]

[toolchain]
rattle_commit = "{RATTLE_COMMIT}"
bazel_version = "{BAZEL_VERSION}"

[policy]
require_contract_locks = {require_locks}
allow_package_axioms = false
allow_package_unproved_modules = false
allowed_kinds = [{kinds_toml}]
"#
    )
}

fn write_dummy_sources(dir: &Path, rel_paths: &[&str]) {
    for rel in rel_paths {
        write_file(&dir.join(rel), "pub fn ok() -> u64 { 1 }\n");
    }
}

fn create_diamond_multicrate_workspace(label: &str) -> PathBuf {
    let dir = scratch_dir(label);
    write_file(
        &dir.join("Shed.toml"),
        &ws_root_toml(1, &["report", "app"], true, &["pure-rattle", "rattle-binary"]),
    );

    // Multi-crate package: 2 public exports + 2 private helpers (diamond: pub_a & pub_b -> helper_mid -> helper_leaf).
    let report = dir.join("report");
    write_dummy_sources(
        &report,
        &[
            "crates/pub_a/src/lib.rt",
            "crates/pub_b/src/lib.rt",
            "crates/helper_mid/src/lib.rt",
            "crates/helper_leaf/src/lib.rt",
        ],
    );
    write_lock(&report.join("crates/pub_a/CONTRACTS.lock"), "acme_report_a", 2);
    write_lock(&report.join("crates/pub_b/CONTRACTS.lock"), "acme_report_b", 1);
    write_lock(&report.join("crates/helper_mid/CONTRACTS.lock"), "acme_report_mid", 1);
    write_lock(&report.join("crates/helper_leaf/CONTRACTS.lock"), "acme_report_leaf", 1);
    write_file(
        &report.join("Shed.toml"),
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
crate_name = "acme_report_a"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub_a/src/lib.rt"
bazel_target = "//report/crates/pub_a:acme_report_a"
deps = ["helper_mid"]
contracts = { lock = "crates/pub_a/CONTRACTS.lock", status = "locked", items = 2 }

[[crates]]
name = "details"
crate_name = "acme_report_b"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub_b/src/lib.rt"
bazel_target = "//report/crates/pub_b:acme_report_b"
deps = ["helper_mid"]
contracts = { lock = "crates/pub_b/CONTRACTS.lock", status = "locked", items = 1 }
"#,
    );

    // Consumer multi-crate package selecting both explicit export and unqualified (default_export).
    let app = dir.join("app");
    write_dummy_sources(&app, &["crates/core/src/lib.rt", "crates/cli/src/main.rt"]);
    write_lock(&app.join("crates/core/CONTRACTS.lock"), "acme_app_core", 1);
    write_file(
        &app.join("Shed.toml"),
        r#"schema = 2

[package]
id = "acme/app"
version = "0.2.0"
license = "MIT"

[dependencies]
"acme/report" = { version = "0.1.0", source = "workspace" }

[[crates]]
name = "core"
crate_name = "acme_app_core"
export = "public"
kind = "pure-rattle"
source_root = "crates/core/src/lib.rt"
bazel_target = "//app/crates/core:acme_app_core"
external_deps = ["acme/report#details"]
contracts = { lock = "crates/core/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "cli"
crate_name = "acme_app_cli"
kind = "rattle-binary"
source_root = "crates/cli/src/main.rt"
bazel_target = "//app/crates/cli:acme_app_cli"
deps = ["core"]
external_deps = ["acme/report"]
"#,
    );

    dir
}

#[test]
fn valid_diamond_multicrate_workspace_plans_verifies_and_renders_v2() {
    let dir = create_diamond_multicrate_workspace("diamond-valid");
    let ws = load_workspace(&dir).expect("load workspace");
    assert_eq!(ws.schema, 1); // schema = 1 root can load schema = 2 members
    assert!(ws.members["acme/report"].is_multi_crate());
    assert_eq!(
        ws.members["acme/report"]
            .find_crate("helper_leaf")
            .unwrap()
            .export,
        CrateExportPolicy::Private // default is fail-closed private
    );
    assert!(ws.members["acme/report"]
        .find_crate("helper_leaf")
        .unwrap()
        .const_eval);

    let plan = build_plan(&ws, &[]).expect("build plan");
    assert!(plan.has_multi_crate());
    assert!(!plan.authorizes_publish);
    assert!(!plan.claims_verified);
    assert!(!plan.signed);

    // Package order: report before app.
    let pkg_ids: Vec<&str> = plan.packages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(pkg_ids, vec!["acme/report", "acme/app"]);
    assert_eq!(plan.packages[0].public_exports, vec!["details", "summary"]);
    assert_eq!(
        plan.packages[0].private_helpers,
        vec!["helper_leaf", "helper_mid"]
    );
    assert_eq!(plan.packages[0].default_export.as_deref(), Some("summary"));

    // Crate topological order: leaf before mid; mid before details & summary;
    // details before core; core & summary before cli.
    let crate_ids: Vec<String> = plan.crates.iter().map(|c| c.canonical_id()).collect();
    let pos = |id: &str| crate_ids.iter().position(|x| x == id).unwrap();
    assert!(pos("acme/report#helper_leaf") < pos("acme/report#helper_mid"));
    assert!(pos("acme/report#helper_mid") < pos("acme/report#details"));
    assert!(pos("acme/report#helper_mid") < pos("acme/report#summary"));
    assert!(pos("acme/report#details") < pos("acme/app#core"));
    assert!(pos("acme/app#core") < pos("acme/app#cli"));
    assert!(pos("acme/report#summary") < pos("acme/app#cli"));
    assert_eq!(crate_ids.len(), 6);

    // Check resolved unqualified edge landed on default_export = "summary".
    let cli = plan.crates.iter().find(|c| c.name == "cli").unwrap();
    assert_eq!(cli.external_deps, vec!["acme/report#summary"]);
    assert_eq!(
        cli.resolved_deps,
        vec!["acme/app#core", "acme/report#summary"]
    );
    assert_eq!(cli.kind, PackageKind::RattleBinary);

    // Verify checks ALL shipped crates including private helpers.
    let report = verify_workspace(&ws, &[]).expect("verify workspace");
    assert!(report.policy_checked);
    assert_eq!(report.contract_locks_checked.len(), 5);
    assert!(report.contract_locks_checked.contains_key("acme/report#helper_leaf"));
    assert!(report.contract_locks_checked.contains_key("acme/report#helper_mid"));
    assert!(report.contract_locks_checked.contains_key("acme/report#summary"));
    assert!(report.contract_locks_checked.contains_key("acme/report#details"));
    assert!(report.contract_locks_checked.contains_key("acme/app#core"));

    // Text, TOML, and JSON output group public exports & private helpers and include crates.
    let text = render_plan(&plan, OutputFormat::Text).unwrap();
    assert!(text.contains("public_exports=[details, summary]"));
    assert!(text.contains("private_helpers=[helper_leaf, helper_mid]"));
    assert!(text.contains("crate_build_order:"));
    assert!(text.contains("const_eval=true"));

    let toml_out = render_plan(&plan, OutputFormat::Toml).unwrap();
    let parsed_toml: toml::Table = toml_out.parse().expect("valid TOML");
    assert_eq!(parsed_toml["schema"].as_integer(), Some(2));
    assert_eq!(parsed_toml["crates"].as_array().unwrap().len(), 6);

    let json_out = render_plan(&plan, OutputFormat::Json).unwrap();
    assert!(json_out.contains("\"schema\": 2,"));
    assert!(json_out.contains("\"public_exports\": [\"details\", \"summary\"]"));
    assert!(json_out.contains("\"private_helpers\": [\"helper_leaf\", \"helper_mid\"]"));
    assert!(json_out.contains("\"const_eval\": true"));
    assert!(json_out.contains("\"crates\": ["));

    let vtext = render_verification(&report, OutputFormat::Text).unwrap();
    assert!(vtext.contains("acme/report#helper_leaf"));
    let vtoml = render_verification(&report, OutputFormat::Toml).unwrap();
    assert!(vtoml.contains("schema = 2"));

    // A5: pack succeeds with schema = 2 once package LICENSE exists.
    write_file(&dir.join("LICENSE"), "MIT fixture license\n");
    let ws = load_workspace(&dir).expect("reload workspace with LICENSE");
    let pack_out = dir.join("out_pack");
    let pack_rep = pack_workspace(&ws, &[], &pack_out, Some(&pack_out.join("Shed.lock")))
        .expect("multi-crate pack should succeed in A5");
    assert_eq!(pack_rep.lock.schema, 2);
    assert_eq!(pack_rep.lock.packages[0].crates.len(), 4);
    assert_eq!(pack_rep.lock.packages[1].crates.len(), 2);
}

#[test]
fn single_crate_plan_output_stays_schema_v1() {
    let dir = scratch_dir("single-v1-compat");
    write_file(
        &dir.join("Shed.toml"),
        &ws_root_toml(1, &["a"], false, &["pure-rattle"]),
    );
    write_dummy_sources(&dir.join("a"), &["src/lib.rt"]);
    write_file(
        &dir.join("a/Shed.toml"),
        r#"schema = 1

[package]
id = "acme/a"
crate_name = "acme_a"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//a:acme_a"
"#,
    );
    let ws = load_workspace(&dir).unwrap();
    let plan = build_plan(&ws, &[]).unwrap();
    assert!(!plan.has_multi_crate());
    assert_eq!(plan.crates.len(), 1);

    let json = render_plan(&plan, OutputFormat::Json).unwrap();
    assert!(json.contains("\"schema\": 1,"));
    assert!(!json.contains("\"crates\":"));
    assert!(!json.contains("public_exports"));
    assert!(!json.contains("private_helpers"));

    let toml_out = render_plan(&plan, OutputFormat::Toml).unwrap();
    let parsed: toml::Table = toml_out.parse().unwrap();
    assert_eq!(parsed["schema"].as_integer(), Some(1));
    assert!(!parsed.contains_key("crates"));
}

#[test]
fn single_crate_consumer_selects_exports_explicitly_and_via_default() {
    let dir = scratch_dir("single-consumer");
    write_file(
        &dir.join("Shed.toml"),
        &ws_root_toml(1, &["lib", "c_default", "c_explicit"], false, &["pure-rattle"]),
    );
    let lib = dir.join("lib");
    write_dummy_sources(
        &lib,
        &["crates/a/src/lib.rt", "crates/b/src/lib.rt", "crates/priv/src/lib.rt"],
    );
    write_file(
        &lib.join("Shed.toml"),
        r#"schema = 2

[package]
id = "acme/lib"
version = "0.1.0"
license = "MIT"
default_export = "alpha"

[[crates]]
name = "helper"
crate_name = "acme_lib_helper"
kind = "pure-rattle"
source_root = "crates/priv/src/lib.rt"
bazel_target = "//lib/crates/priv:acme_lib_helper"

[[crates]]
name = "alpha"
crate_name = "acme_lib_alpha"
export = "public"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//lib/crates/a:acme_lib_alpha"
deps = ["helper"]

[[crates]]
name = "beta"
crate_name = "acme_lib_beta"
export = "public"
kind = "pure-rattle"
source_root = "crates/b/src/lib.rt"
bazel_target = "//lib/crates/b:acme_lib_beta"
"#,
    );

    write_dummy_sources(&dir.join("c_default"), &["src/lib.rt"]);
    write_file(
        &dir.join("c_default/Shed.toml"),
        r#"schema = 1

[package]
id = "acme/c-default"
crate_name = "acme_c_default"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//c_default:acme_c_default"

[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace" }
"#,
    );

    write_dummy_sources(&dir.join("c_explicit"), &["src/lib.rt"]);
    write_file(
        &dir.join("c_explicit/Shed.toml"),
        r#"schema = 1

[package]
id = "acme/c-explicit"
crate_name = "acme_c_explicit"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//c_explicit:acme_c_explicit"

[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace", exports = ["alpha", "beta"] }
"#,
    );

    let ws = load_workspace(&dir).unwrap();
    let plan = build_plan(&ws, &[]).unwrap();

    let c_def = plan
        .crates
        .iter()
        .find(|c| c.package_id == "acme/c-default")
        .unwrap();
    assert_eq!(c_def.external_deps, vec!["acme/lib#alpha"]);

    let c_exp = plan
        .crates
        .iter()
        .find(|c| c.package_id == "acme/c-explicit")
        .unwrap();
    assert_eq!(c_exp.external_deps, vec!["acme/lib#alpha", "acme/lib#beta"]);
}

#[test]
fn refuses_ambiguous_export_and_no_public_exports() {
    // 1. Ambiguous unqualified selection (>1 public exports, no default_export).
    let dir = scratch_dir("ambiguous-export");
    write_file(
        &dir.join("Shed.toml"),
        &ws_root_toml(1, &["lib", "app"], false, &["pure-rattle"]),
    );
    write_dummy_sources(
        &dir.join("lib"),
        &["crates/a/src/lib.rt", "crates/b/src/lib.rt"],
    );
    write_file(
        &dir.join("lib/Shed.toml"),
        r#"schema = 2

[package]
id = "acme/lib"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "alpha"
crate_name = "acme_lib_alpha"
export = "public"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//lib/crates/a:acme_lib_alpha"

[[crates]]
name = "beta"
crate_name = "acme_lib_beta"
export = "public"
kind = "pure-rattle"
source_root = "crates/b/src/lib.rt"
bazel_target = "//lib/crates/b:acme_lib_beta"
"#,
    );
    write_dummy_sources(&dir.join("app"), &["src/lib.rt"]);
    write_file(
        &dir.join("app/Shed.toml"),
        r#"schema = 1

[package]
id = "acme/app"
crate_name = "acme_app"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//app:acme_app"

[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace" }
"#,
    );
    let ws = load_workspace(&dir).unwrap();
    let err = build_plan(&ws, &[]).unwrap_err();
    match err {
        ShedError::AmbiguousPackageExport {
            package_id,
            available,
            ..
        } => {
            assert_eq!(package_id, "acme/lib");
            assert_eq!(available, vec!["alpha", "beta"]);
        }
        other => panic!("expected AmbiguousPackageExport, got {:?}", other),
    }

    // 2. Zero public exports requested externally -> NoPublicExports.
    let dir2 = scratch_dir("no-public-exports");
    write_file(
        &dir2.join("Shed.toml"),
        &ws_root_toml(1, &["lib", "app"], false, &["pure-rattle"]),
    );
    write_dummy_sources(&dir2.join("lib"), &["crates/p/src/lib.rt"]);
    write_file(
        &dir2.join("lib/Shed.toml"),
        r#"schema = 2

[package]
id = "acme/lib"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "internal"
crate_name = "acme_lib_internal"
kind = "pure-rattle"
source_root = "crates/p/src/lib.rt"
bazel_target = "//lib/crates/p:acme_lib_internal"
"#,
    );
    write_dummy_sources(&dir2.join("app"), &["src/lib.rt"]);
    write_file(
        &dir2.join("app/Shed.toml"),
        r#"schema = 1

[package]
id = "acme/app"
crate_name = "acme_app"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//app:acme_app"

[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace" }
"#,
    );
    let ws2 = load_workspace(&dir2).unwrap();
    let err2 = build_plan(&ws2, &[]).unwrap_err();
    assert!(matches!(err2, ShedError::NoPublicExports { .. }), "got {:?}", err2);
}

#[test]
fn refuses_private_missing_undeclared_and_unselected_cross_package_edges() {
    let setup = |label: &str, app_manifest: &str| {
        let dir = scratch_dir(label);
        write_file(
            &dir.join("Shed.toml"),
            &ws_root_toml(1, &["lib", "app"], false, &["pure-rattle"]),
        );
        write_dummy_sources(
            &dir.join("lib"),
            &[
                "crates/pub_a/src/lib.rt",
                "crates/pub_b/src/lib.rt",
                "crates/priv/src/lib.rt",
            ],
        );
        write_file(
            &dir.join("lib/Shed.toml"),
            r#"schema = 2

[package]
id = "acme/lib"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "secret_helper"
crate_name = "acme_lib_secret"
export = "private"
kind = "pure-rattle"
source_root = "crates/priv/src/lib.rt"
bazel_target = "//lib/crates/priv:acme_lib_secret"

[[crates]]
name = "alpha"
crate_name = "acme_lib_alpha"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub_a/src/lib.rt"
bazel_target = "//lib/crates/pub_a:acme_lib_alpha"
deps = ["secret_helper"]

[[crates]]
name = "beta"
crate_name = "acme_lib_beta"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub_b/src/lib.rt"
bazel_target = "//lib/crates/pub_b:acme_lib_beta"
"#,
        );
        write_dummy_sources(&dir.join("app"), &["crates/main/src/lib.rt"]);
        write_file(&dir.join("app/Shed.toml"), app_manifest);
        dir
    };

    // Private cross-package edge via external_deps.
    let d_priv = setup(
        "edge-private",
        r#"schema = 2
[package]
id = "acme/app"
version = "0.1.0"
license = "MIT"
[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace" }
[[crates]]
name = "main"
crate_name = "acme_app_main"
export = "public"
kind = "pure-rattle"
source_root = "crates/main/src/lib.rt"
bazel_target = "//app/crates/main:acme_app_main"
external_deps = ["acme/lib#secret_helper"]
"#,
    );
    let err = build_plan(&load_workspace(&d_priv).unwrap(), &[]).unwrap_err();
    assert!(
        matches!(err, ShedError::PrivateCrateDependency { ref crate_name, .. } if crate_name == "secret_helper"),
        "got {:?}",
        err
    );

    // Private cross-package edge via [dependencies].exports.
    let d_priv_sel = setup(
        "edge-private-exports",
        r#"schema = 1
[package]
id = "acme/app"
crate_name = "acme_app_main"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "crates/main/src/lib.rt"
bazel_target = "//app/crates/main:acme_app_main"
[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace", exports = ["secret_helper"] }
"#,
    );
    let err = build_plan(&load_workspace(&d_priv_sel).unwrap(), &[]).unwrap_err();
    assert!(matches!(err, ShedError::PrivateCrateDependency { .. }), "got {:?}", err);

    // Missing cross-package target.
    let d_miss = setup(
        "edge-missing",
        r#"schema = 2
[package]
id = "acme/app"
version = "0.1.0"
license = "MIT"
[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace" }
[[crates]]
name = "main"
crate_name = "acme_app_main"
export = "public"
kind = "pure-rattle"
source_root = "crates/main/src/lib.rt"
bazel_target = "//app/crates/main:acme_app_main"
external_deps = ["acme/lib#does_not_exist"]
"#,
    );
    let err = build_plan(&load_workspace(&d_miss).unwrap(), &[]).unwrap_err();
    assert!(
        matches!(err, ShedError::MissingCrateTarget { ref export, .. } if export == "does_not_exist"),
        "got {:?}",
        err
    );

    // Undeclared cross-package package in external_deps.
    let d_undecl = setup(
        "edge-undeclared",
        r#"schema = 2
[package]
id = "acme/app"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "main"
crate_name = "acme_app_main"
export = "public"
kind = "pure-rattle"
source_root = "crates/main/src/lib.rt"
bazel_target = "//app/crates/main:acme_app_main"
external_deps = ["acme/lib#alpha"]
"#,
    );
    let err = load_workspace(&d_undecl).unwrap_err();
    assert!(matches!(err, ShedError::UndeclaredExternalDependency { .. }), "got {:?}", err);

    // Crate requests an export not listed in [dependencies."acme/lib"].exports.
    let d_unsel = setup(
        "edge-unselected",
        r#"schema = 2
[package]
id = "acme/app"
version = "0.1.0"
license = "MIT"
[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace", exports = ["alpha"] }
[[crates]]
name = "main"
crate_name = "acme_app_main"
export = "public"
kind = "pure-rattle"
source_root = "crates/main/src/lib.rt"
bazel_target = "//app/crates/main:acme_app_main"
external_deps = ["acme/lib#beta"]
"#,
    );
    let err = build_plan(&load_workspace(&d_unsel).unwrap(), &[]).unwrap_err();
    assert!(matches!(err, ShedError::CrateExportNotSelected { .. }), "got {:?}", err);
}

#[test]
fn refuses_private_helper_crate_name_collision_naming_both_packages() {
    let dir = scratch_dir("private-collision");
    write_file(
        &dir.join("Shed.toml"),
        &ws_root_toml(1, &["pkg_x", "pkg_y"], false, &["pure-rattle"]),
    );
    write_dummy_sources(
        &dir.join("pkg_x"),
        &["crates/pub/src/lib.rt", "crates/helper/src/lib.rt"],
    );
    write_file(
        &dir.join("pkg_x/Shed.toml"),
        r#"schema = 2
[package]
id = "alpha/pkg-x"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "helper"
crate_name = "shared_helper"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//pkg_x/crates/helper:shared_helper"
[[crates]]
name = "api"
crate_name = "pkg_x_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub/src/lib.rt"
bazel_target = "//pkg_x/crates/pub:pkg_x_api"
deps = ["helper"]
"#,
    );
    write_dummy_sources(
        &dir.join("pkg_y"),
        &["crates/pub/src/lib.rt", "crates/helper/src/lib.rt"],
    );
    write_file(
        &dir.join("pkg_y/Shed.toml"),
        r#"schema = 2
[package]
id = "beta/pkg-y"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "internal"
crate_name = "shared_helper"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//pkg_y/crates/helper:shared_helper"
[[crates]]
name = "api"
crate_name = "pkg_y_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub/src/lib.rt"
bazel_target = "//pkg_y/crates/pub:pkg_y_api"
deps = ["internal"]
"#,
    );

    let err = load_workspace(&dir).unwrap_err();
    let msg = err.to_string();
    assert!(matches!(err, ShedError::DuplicateCrateName { .. }), "got {:?}", err);
    assert!(msg.contains("shared_helper"), "msg={}", msg);
    assert!(msg.contains("alpha/pkg-x#helper"), "msg={}", msg);
    assert!(msg.contains("beta/pkg-y#internal"), "msg={}", msg);
}

#[test]
fn refuses_invalid_schema_combinations_roots_duplicates_and_cycles() {
    let check_manifest_err = |label: &str, root_schema: u64, pkg_toml: &str, files: &[&str]| -> ShedError {
        let dir = scratch_dir(label);
        write_file(
            &dir.join("Shed.toml"),
            &ws_root_toml(root_schema, &["p"], false, &["pure-rattle", "rattle-binary"]),
        );
        write_dummy_sources(&dir.join("p"), files);
        write_file(&dir.join("p/Shed.toml"), pkg_toml);
        load_workspace(&dir).unwrap_err()
    };

    // schema = 1 rejects [[crates]]
    let err = check_manifest_err(
        "v1-crates",
        1,
        r#"schema = 1
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a:acme_a"
"#,
        &["crates/a/src/lib.rt"],
    );
    assert!(err.to_string().contains("schema = 2"), "got {}", err);

    // schema = 1 rejects default_export
    let err = check_manifest_err(
        "v1-default-export",
        1,
        r#"schema = 1
[package]
id = "acme/p"
crate_name = "acme_a"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//p:acme_a"
default_export = "acme_a"
"#,
        &["src/lib.rt"],
    );
    assert!(matches!(err, ShedError::UnknownKey { ref key, .. } if key == "default_export"), "got {:?}", err);

    // schema = 2 with [[crates]] rejects [package].crate_name
    let err = check_manifest_err(
        "v2-mixed-pkg",
        2,
        r#"schema = 2
[package]
id = "acme/p"
crate_name = "bad"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a:acme_a"
"#,
        &["crates/a/src/lib.rt"],
    );
    assert!(err.to_string().contains("package.crate_name"), "got {}", err);

    // schema = 2 with [[crates]] rejects top-level [contracts]
    let err = check_manifest_err(
        "v2-top-contracts",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[contracts]
status = "none"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a:acme_a"
"#,
        &["crates/a/src/lib.rt"],
    );
    assert!(err.to_string().contains("top-level [contracts]"), "got {}", err);

    // rattle-binary cannot have export = "public"
    let err = check_manifest_err(
        "v2-bin-public",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "cli"
crate_name = "acme_cli"
export = "public"
kind = "rattle-binary"
source_root = "crates/cli/src/main.rt"
bazel_target = "//p/crates/cli:acme_cli"
"#,
        &["crates/cli/src/main.rt"],
    );
    assert!(err.to_string().contains("rattle-binary"), "got {}", err);

    // default_export pointing to private crate
    let err = check_manifest_err(
        "v2-default-priv",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
default_export = "h"
[[crates]]
name = "h"
crate_name = "acme_h"
kind = "pure-rattle"
source_root = "crates/h/src/lib.rt"
bazel_target = "//p/crates/h:acme_h"
"#,
        &["crates/h/src/lib.rt"],
    );
    assert!(err.to_string().contains("default_export"), "got {}", err);

    // Duplicate local crate name
    let err = check_manifest_err(
        "v2-dup-local",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a1"
kind = "pure-rattle"
source_root = "crates/a1/src/lib.rt"
bazel_target = "//p/crates/a1:acme_a1"
[[crates]]
name = "a"
crate_name = "acme_a2"
kind = "pure-rattle"
source_root = "crates/a2/src/lib.rt"
bazel_target = "//p/crates/a2:acme_a2"
"#,
        &["crates/a1/src/lib.rt", "crates/a2/src/lib.rt"],
    );
    assert!(matches!(err, ShedError::DuplicateLocalCrateName { .. }), "got {:?}", err);

    // Duplicate bazel_target
    let err = check_manifest_err(
        "v2-dup-target",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a1"
kind = "pure-rattle"
source_root = "crates/a1/src/lib.rt"
bazel_target = "//p:acme_a1"
[[crates]]
name = "b"
crate_name = "acme_a1"
kind = "pure-rattle"
source_root = "crates/a2/src/lib.rt"
bazel_target = "//p:acme_a1"
"#,
        &["crates/a1/src/lib.rt", "crates/a2/src/lib.rt"],
    );
    assert!(matches!(err, ShedError::DuplicateCrateName { .. }), "got {:?}", err);

    // Overlapping crate source dirs (same dir & nested dir)
    let err = check_manifest_err(
        "v2-overlap-same-dir",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "src/a.rt"
bazel_target = "//p:acme_a"
[[crates]]
name = "b"
crate_name = "acme_b"
kind = "pure-rattle"
source_root = "src/b.rt"
bazel_target = "//p:acme_b"
"#,
        &["src/a.rt", "src/b.rt"],
    );
    assert!(matches!(err, ShedError::OverlappingCrateRoots { .. }), "got {:?}", err);

    let err = check_manifest_err(
        "v2-overlap-nested-dir",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//p:acme_a"
[[crates]]
name = "b"
crate_name = "acme_b"
kind = "pure-rattle"
source_root = "src/sub/lib.rt"
bazel_target = "//p/src/sub:acme_b"
"#,
        &["src/lib.rt", "src/sub/lib.rt"],
    );
    assert!(matches!(err, ShedError::OverlappingCrateRoots { .. }), "got {:?}", err);

    // Escaping source_root
    let err = check_manifest_err(
        "v2-escape-root",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "../outside/lib.rt"
bazel_target = "//p:acme_a"
"#,
        &["crates/a/src/lib.rt"],
    );
    assert!(matches!(err, ShedError::PathEscapesBoundary { .. }), "got {:?}", err);

    // Missing local dep
    let err = check_manifest_err(
        "v2-missing-local",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a:acme_a"
deps = ["ghost"]
"#,
        &["crates/a/src/lib.rt"],
    );
    assert!(matches!(err, ShedError::MissingLocalCrateDependency { .. }), "got {:?}", err);

    // Intra-package crate cycle
    let err = check_manifest_err(
        "v2-local-cycle",
        2,
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a:acme_a"
deps = ["b"]
[[crates]]
name = "b"
crate_name = "acme_b"
kind = "pure-rattle"
source_root = "crates/b/src/lib.rt"
bazel_target = "//p/crates/b:acme_b"
deps = ["a"]
"#,
        &["crates/a/src/lib.rt", "crates/b/src/lib.rt"],
    );
    assert!(
        matches!(err, ShedError::CrateCycleDetected { ref cycle } if cycle.len() == 3),
        "got {:?}",
        err
    );
}

#[test]
fn refuses_shared_contract_lock_across_crates() {
    let dir = scratch_dir("shared-lock");
    write_file(
        &dir.join("Shed.toml"),
        &ws_root_toml(2, &["p"], true, &["pure-rattle"]),
    );
    let p = dir.join("p");
    write_dummy_sources(&p, &["crates/a/src/lib.rt", "crates/b/src/lib.rt"]);
    write_lock(&p.join("CONTRACTS.lock"), "acme_a", 1);
    write_file(
        &p.join("Shed.toml"),
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "a"
crate_name = "acme_a"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a:acme_a"
contracts = { lock = "CONTRACTS.lock", status = "locked", items = 1 }
[[crates]]
name = "b"
crate_name = "acme_b"
kind = "pure-rattle"
source_root = "crates/b/src/lib.rt"
bazel_target = "//p/crates/b:acme_b"
contracts = { lock = "CONTRACTS.lock", status = "locked", items = 1 }
"#,
    );
    let err = load_workspace(&dir).unwrap_err();
    assert!(err.to_string().contains("cannot be shared"), "got {}", err);
}

#[test]
fn verify_refuses_foreign_unreviewed_or_missing_private_helper() {
    // 1. Foreign helper under pure-rattle-only policy (even if unused by any public crate!).
    let dir1 = scratch_dir("verify-foreign-helper");
    write_file(
        &dir1.join("Shed.toml"),
        &ws_root_toml(1, &["p"], false, &["pure-rattle"]),
    );
    let p1 = dir1.join("p");
    write_dummy_sources(&p1, &["crates/pub/src/lib.rt", "crates/ffi/src/lib.rt"]);
    write_file(
        &p1.join("Shed.toml"),
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "api"
crate_name = "acme_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub/src/lib.rt"
bazel_target = "//p/crates/pub:acme_api"
[[crates]]
name = "hidden_ffi"
crate_name = "acme_hidden_ffi"
kind = "foreign-ffi"
source_root = "crates/ffi/src/lib.rt"
bazel_target = "//p/crates/ffi:acme_hidden_ffi"
"#,
    );
    let err1 = verify_workspace(&load_workspace(&dir1).unwrap(), &[]).unwrap_err();
    assert!(
        matches!(err1, ShedError::PolicyViolation { ref package_id, .. } if package_id == "acme/p#hidden_ffi"),
        "got {:?}",
        err1
    );

    // 2. candidate-unreviewed private helper even when public crate is locked.
    let dir2 = scratch_dir("verify-unreviewed-helper");
    write_file(
        &dir2.join("Shed.toml"),
        &ws_root_toml(1, &["p"], true, &["pure-rattle"]),
    );
    let p2 = dir2.join("p");
    write_dummy_sources(&p2, &["crates/pub/src/lib.rt", "crates/h/src/lib.rt"]);
    write_lock(&p2.join("crates/pub/CONTRACTS.lock"), "acme_api", 1);
    write_file(
        &p2.join("Shed.toml"),
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "api"
crate_name = "acme_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub/src/lib.rt"
bazel_target = "//p/crates/pub:acme_api"
deps = ["helper"]
contracts = { lock = "crates/pub/CONTRACTS.lock", status = "locked", items = 1 }
[[crates]]
name = "helper"
crate_name = "acme_helper"
kind = "pure-rattle"
source_root = "crates/h/src/lib.rt"
bazel_target = "//p/crates/h:acme_helper"
contracts = { status = "candidate-unreviewed" }
"#,
    );
    let err2 = verify_workspace(&load_workspace(&dir2).unwrap(), &[]).unwrap_err();
    assert!(
        matches!(err2, ShedError::MissingRequiredContractLock { ref package_id, .. } if package_id == "acme/p#helper"),
        "got {:?}",
        err2
    );

    // 3. Missing helper source_root on disk.
    let dir3 = scratch_dir("verify-missing-helper-src");
    write_file(
        &dir3.join("Shed.toml"),
        &ws_root_toml(1, &["p"], false, &["pure-rattle"]),
    );
    let p3 = dir3.join("p");
    write_dummy_sources(&p3, &["crates/pub/src/lib.rt"]);
    write_file(
        &p3.join("Shed.toml"),
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "api"
crate_name = "acme_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/pub/src/lib.rt"
bazel_target = "//p/crates/pub:acme_api"
[[crates]]
name = "helper"
crate_name = "acme_helper"
kind = "pure-rattle"
source_root = "crates/h/src/lib.rt"
bazel_target = "//p/crates/h:acme_helper"
"#,
    );
    let err3 = verify_workspace(&load_workspace(&dir3).unwrap(), &[]).unwrap_err();
    assert!(
        matches!(err3, ShedError::MissingSourceRoot { ref package_id, .. } if package_id == "acme/p#helper"),
        "got {:?}",
        err3
    );
}

#[test]
fn refuses_package_level_cycle_with_multicrate_packages() {
    let dir = scratch_dir("pkg-cycle");
    write_file(
        &dir.join("Shed.toml"),
        &ws_root_toml(1, &["a", "b"], false, &["pure-rattle"]),
    );
    write_dummy_sources(&dir.join("a"), &["crates/x/src/lib.rt"]);
    write_file(
        &dir.join("a/Shed.toml"),
        r#"schema = 2
[package]
id = "acme/a"
version = "0.1.0"
license = "MIT"
[dependencies]
"acme/b" = { version = "0.1.0", source = "workspace" }
[[crates]]
name = "x"
crate_name = "acme_a_x"
export = "public"
kind = "pure-rattle"
source_root = "crates/x/src/lib.rt"
bazel_target = "//a/crates/x:acme_a_x"
external_deps = ["acme/b#y"]
"#,
    );
    write_dummy_sources(&dir.join("b"), &["crates/y/src/lib.rt"]);
    write_file(
        &dir.join("b/Shed.toml"),
        r#"schema = 2
[package]
id = "acme/b"
version = "0.1.0"
license = "MIT"
[dependencies]
"acme/a" = { version = "0.1.0", source = "workspace" }
[[crates]]
name = "y"
crate_name = "acme_b_y"
export = "public"
kind = "pure-rattle"
source_root = "crates/y/src/lib.rt"
bazel_target = "//b/crates/y:acme_b_y"
external_deps = ["acme/a#x"]
"#,
    );
    let err = build_plan(&load_workspace(&dir).unwrap(), &[]).unwrap_err();
    assert!(matches!(err, ShedError::CycleDetected { .. }), "got {:?}", err);
}

#[test]
fn cli_binary_handles_multicrate_plan_and_verify() {
    let dir = create_diamond_multicrate_workspace("cli-e2e");
    let bin = env!("CARGO_BIN_EXE_shed");

    let plan_out = Command::new(bin)
        .args(["plan", "--manifest-path"])
        .arg(dir.join("Shed.toml"))
        .args(["--format", "json"])
        .output()
        .expect("run shed plan");
    assert!(plan_out.status.success(), "stderr={}", String::from_utf8_lossy(&plan_out.stderr));
    let stdout = String::from_utf8(plan_out.stdout).unwrap();
    assert!(stdout.contains("\"schema\": 2,"));
    assert!(stdout.contains("\"acme/report#helper_leaf\""));

    let verify_out = Command::new(bin)
        .args(["verify", "--manifest-path"])
        .arg(dir.join("Shed.toml"))
        .output()
        .expect("run shed verify");
    assert!(verify_out.status.success(), "stderr={}", String::from_utf8_lossy(&verify_out.stderr));
    let vstdout = String::from_utf8(verify_out.stdout).unwrap();
    assert!(vstdout.contains("acme/report#helper_mid"));
}

#[test]
fn a34_review_fixups_exports_empty_root_overlap_symlink_and_diagnostics() {
    // 1. exports = [] refused
    let dir1 = scratch_dir("fixup-empty-exports");
    write_file(
        &dir1.join("Shed.toml"),
        &ws_root_toml(1, &["lib", "app"], false, &["pure-rattle"]),
    );
    write_dummy_sources(&dir1.join("lib"), &["src/lib.rt"]);
    write_file(
        &dir1.join("lib/Shed.toml"),
        r#"schema = 1
[package]
id = "acme/lib"
crate_name = "acme_lib"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//lib:acme_lib"
"#,
    );
    write_dummy_sources(&dir1.join("app"), &["src/lib.rt"]);
    write_file(
        &dir1.join("app/Shed.toml"),
        r#"schema = 1
[package]
id = "acme/app"
crate_name = "acme_app"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//app:acme_app"
[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace", exports = [] }
"#,
    );
    let err1 = load_workspace(&dir1).unwrap_err();
    assert!(
        matches!(err1, ShedError::InvalidFieldValue { ref field, .. } if field == "exports"),
        "got {:?}",
        err1
    );

    // 2. Invalid export name in exports and external_deps reports accurate field name.
    write_file(
        &dir1.join("app/Shed.toml"),
        r#"schema = 1
[package]
id = "acme/app"
crate_name = "acme_app"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//app:acme_app"
[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace", exports = ["BAD!"] }
"#,
    );
    let err1b = load_workspace(&dir1).unwrap_err();
    assert!(
        matches!(err1b, ShedError::InvalidFieldValue { ref field, .. } if field == "exports"),
        "got {:?}",
        err1b
    );

    write_dummy_sources(&dir1.join("app"), &["crates/a/src/lib.rt"]);
    write_file(
        &dir1.join("app/Shed.toml"),
        r#"schema = 2
[package]
id = "acme/app"
version = "0.1.0"
license = "MIT"
[dependencies]
"acme/lib" = { version = "0.1.0", source = "workspace" }
[[crates]]
name = "a"
crate_name = "acme_app"
export = "public"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//app/crates/a:acme_app"
external_deps = ["acme/lib#BAD!"]
"#,
    );
    let err1c = load_workspace(&dir1).unwrap_err();
    assert!(
        matches!(err1c, ShedError::InvalidFieldValue { ref field, .. } if field == "external_deps"),
        "got {:?}",
        err1c
    );

    // 3. Root-level lib.rt vs sub/lib.rt overlap refused.
    let dir2 = scratch_dir("fixup-root-overlap");
    write_file(
        &dir2.join("Shed.toml"),
        &ws_root_toml(2, &["p"], false, &["pure-rattle"]),
    );
    write_dummy_sources(&dir2.join("p"), &["lib.rt", "sub/lib.rt"]);
    write_file(
        &dir2.join("p/Shed.toml"),
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "root_c"
crate_name = "acme_root_c"
export = "public"
kind = "pure-rattle"
source_root = "lib.rt"
bazel_target = "//p:acme_root_c"
[[crates]]
name = "sub_c"
crate_name = "acme_sub_c"
kind = "pure-rattle"
source_root = "sub/lib.rt"
bazel_target = "//p/sub:acme_sub_c"
"#,
    );
    let err2 = load_workspace(&dir2).unwrap_err();
    assert!(matches!(err2, ShedError::OverlappingCrateRoots { .. }), "got {:?}", err2);

    // 4. Escaping symlink on per-crate contracts.lock refused.
    #[cfg(unix)]
    {
        let dir3 = scratch_dir("fixup-symlink-lock");
        let outside = dir3.join("outside_CONTRACTS.lock");
        write_lock(&outside, "acme_a", 1);
        let ws_root = dir3.join("ws");
        write_file(
            &ws_root.join("Shed.toml"),
            &ws_root_toml(2, &["p"], true, &["pure-rattle"]),
        );
        let p = ws_root.join("p");
        write_dummy_sources(&p, &["crates/a/src/lib.rt"]);
        std::os::unix::fs::symlink(&outside, p.join("crates/a/CONTRACTS.lock"))
            .expect("create symlink");
        write_file(
            &p.join("Shed.toml"),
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
bazel_target = "//p/crates/a:acme_a"
contracts = { lock = "crates/a/CONTRACTS.lock", status = "locked", items = 1 }
"#,
        );
        let err3 = load_workspace(&ws_root).unwrap_err();
        assert!(matches!(err3, ShedError::PathEscapesBoundary { .. }), "got {:?}", err3);
    }

    // 5. Primary legacy crate selection is deterministic by sorted public name.
    let dir4 = scratch_dir("fixup-primary-sort");
    write_file(
        &dir4.join("Shed.toml"),
        &ws_root_toml(2, &["p"], false, &["pure-rattle"]),
    );
    write_dummy_sources(
        &dir4.join("p"),
        &["crates/z/src/lib.rt", "crates/a/src/lib.rt"],
    );
    write_file(
        &dir4.join("p/Shed.toml"),
        r#"schema = 2
[package]
id = "acme/p"
version = "0.1.0"
license = "MIT"
[[crates]]
name = "zeta"
crate_name = "acme_zeta"
export = "public"
kind = "pure-rattle"
source_root = "crates/z/src/lib.rt"
bazel_target = "//p/crates/z:acme_zeta"
[[crates]]
name = "alpha"
crate_name = "acme_alpha"
export = "public"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//p/crates/a:acme_alpha"
"#,
    );
    let ws4 = load_workspace(&dir4).unwrap();
    assert_eq!(ws4.members["acme/p"].crate_name, "acme_alpha");
}
