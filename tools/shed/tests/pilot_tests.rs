use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::error::ShedError;
use shed::format::{render_plan, OutputFormat};
use shed::graph::build_plan;
use shed::manifest::{
    extract_rattle_commit_from_module_bazel, load_workspace, validate_toolchain,
    ContractLockStatus,
};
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
            "shed-test-{}-{}-{}",
            label,
            std::process::id(),
            seq
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp dir");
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

fn minimal_pkg_manifest(
    id: &str,
    crate_name: &str,
    version: &str,
    bazel_target: &str,
    contract_block: &str,
    deps_block: &str,
) -> String {
    format!(
        "schema = 1\n\n[package]\nid = \"{}\"\ncrate_name = \"{}\"\nversion = \"{}\"\nlicense = \"MIT OR Apache-2.0\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"{}\"\nrattle_std = true\n\n{}\n[dependencies]\n{}\n",
        id, crate_name, version, bazel_target, contract_block, deps_block
    )
}

#[test]
fn shed_workspace_loads_and_plans_deterministically() {
    let manifest_path = repo_root().join("Shed.toml");
    let ws = load_workspace(&manifest_path).expect("load Cascabel Shed.toml");

    let tc = validate_toolchain(
        &ws,
        Some(PINNED_RATTLE_COMMIT),
        Some(PINNED_BAZEL_VERSION),
    )
    .expect("validate Cascabel toolchain against MODULE.bazel and .bazelversion");
    assert_eq!(tc.rattle_commit, PINNED_RATTLE_COMMIT);
    assert_eq!(tc.bazel_version, PINNED_BAZEL_VERSION);
    assert_eq!(tc.module_bazel_checked.as_deref(), Some("MODULE.bazel"));
    assert_eq!(tc.bazelversion_checked.as_deref(), Some(".bazelversion"));

    let plan = build_plan(&ws, &[]).expect("build Cascabel graph plan");
    let ids: Vec<&str> = plan.packages.iter().map(|p| p.id.as_str()).collect();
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
    let crates: Vec<&str> = plan.packages.iter().map(|p| p.crate_name.as_str()).collect();
    assert_eq!(
        crates,
        vec![
            "cascabel_civil",
            "cascabel_csv",
            "cascabel_json",
            "cascabel_money",
            "cascabel_pdf",
            "cascabel_ws",
            "cascabel_xlsx",
        ]
    );
    assert!(!plan.authorizes_publish);
    assert!(!plan.claims_verified);
    assert!(!plan.signed);

    assert_eq!(
        plan.packages[0].contract_status,
        ContractLockStatus::CandidateUnreviewed
    );
    let counts: Vec<_> = plan.packages.iter().map(|p| p.contract_items).collect();
    assert_eq!(
        counts,
        vec![None, None, Some(47), Some(122), Some(142), Some(46), Some(74)]
    );

    let toml_out = render_plan(&plan, OutputFormat::Toml).expect("render plan as TOML");
    let parsed: toml::Table = toml_out.parse().expect("rendered TOML parses cleanly");
    assert_eq!(
        parsed.get("authorizes_publish").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert_eq!(
        parsed.get("claims_verified").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert_eq!(parsed.get("signed").and_then(|v| v.as_bool()), Some(false));
}

#[test]
fn codecs_preflight_independently_without_any_server_or_document_packages() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).expect("load workspace");
    for id in ["shed/json", "shed/ws"] {
        let report = verify_workspace(&ws, &[id.to_string()]).expect("codec preflight");
        assert_eq!(report.plan.packages.len(), 1);
        assert_eq!(report.plan.packages[0].id, id);
        assert_eq!(report.contract_locks_checked.len(), 1);
        assert!(!report.plan.claims_verified);
    }
}

#[test]
fn shed_document_packages_resolve_civil_once_without_server() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).expect("load workspace");
    let roots = vec!["shed/pdf".to_string(), "shed/xlsx".to_string()];
    let plan = build_plan(&ws, &roots).expect("plan pdf + xlsx");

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
    let civil_count = plan
        .packages
        .iter()
        .filter(|p| p.crate_name == "cascabel_civil")
        .count();
    assert_eq!(civil_count, 1);
    assert!(plan.packages.iter().all(|p| !p.id.contains("server")));
}

#[test]
fn cascabel_verify_money_passes_preflight_without_claiming_proof() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).expect("load workspace");
    let report =
        verify_workspace(&ws, &["shed/money".to_string()]).expect("verify shed/money");

    assert!(report.policy_checked);
    assert_eq!(report.proof_verdict, "not-run-in-m0");
    assert!(!report.signed);
    assert!(!report.authorizes_publish);
    let money_lock = report
        .contract_locks_checked
        .get("shed/money")
        .expect("money lock checked");
    assert_eq!(money_lock.items, 122);
    assert_eq!(money_lock.specs, 26);
    assert_eq!(money_lock.types, 8);
}

#[test]
fn csv_needs_review_even_after_the_library_proves() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).expect("load workspace");
    let result = verify_workspace(&ws, &["shed/csv".to_string()]);
    assert!(matches!(
        result,
        Err(ShedError::MissingRequiredContractLock { package_id, reason })
            if package_id == "shed/csv" && reason.contains("candidate-unreviewed")
    ));
}

#[test]
fn cascabel_verify_refuses_unreviewed_civil_lock() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).expect("load workspace");

    for roots in [
        vec![],
        vec!["shed/civil".to_string()],
        vec!["shed/pdf".to_string()],
        vec!["shed/xlsx".to_string()],
    ] {
        let err = verify_workspace(&ws, &roots).expect_err("civil missing lock must fail verify");
        match err {
            ShedError::MissingRequiredContractLock { package_id, reason } => {
                assert_eq!(package_id, "shed/civil");
                assert!(
                    reason.contains("candidate-unreviewed"),
                    "unexpected reason: {}",
                    reason
                );
            }
            other => panic!(
                "expected MissingRequiredContractLock for civil, got {:?}",
                other
            ),
        }
    }
}

#[test]
fn external_consumer_resolves_pdf_and_xlsx_with_single_civil_and_no_server() {
    let dir = TempDir::new("ext-consumer");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[package]\nid = \"acme/report-cli\"\ncrate_name = \"acme_report_cli\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"rattle-binary\"\nsource_root = \"src/main.rt\"\nbazel_target = \"//:acme_report_cli\"\nrattle_std = true\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\", \"rattle-binary\"]\n\n[dependencies]\n\"shed/pdf\" = {{ version = \"0.1.0\", source = \"path\", path = \"vendor/pdf\" }}\n\"shed/xlsx\" = {{ version = \"0.1.0\", source = \"path\", path = \"vendor/xlsx\" }}\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write("src/main.rt", "fn main() {}\n");

    dir.write(
        "vendor/civil/Shed.toml",
        &minimal_pkg_manifest(
            "shed/civil",
            "cascabel_civil",
            "0.1.0",
            "//vendor/civil:cascabel_civil",
            "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"candidate-unreviewed\"\n",
            "",
        ),
    );
    dir.write("vendor/civil/src/lib.rt", "");

    dir.write(
        "vendor/money/Shed.toml",
        &minimal_pkg_manifest(
            "shed/money",
            "cascabel_money",
            "0.1.0",
            "//vendor/money:cascabel_money",
            "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 2\n",
            "",
        ),
    );
    dir.write("vendor/money/src/lib.rt", "");
    dir.write(
        "vendor/money/CONTRACTS.lock",
        &sample_lock("cascabel_money", 2),
    );

    dir.write(
        "vendor/pdf/Shed.toml",
        &minimal_pkg_manifest(
            "shed/pdf",
            "cascabel_pdf",
            "0.1.0",
            "//vendor/pdf:cascabel_pdf",
            "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 2\n",
            "\"shed/civil\" = { version = \"0.1.0\", source = \"path\", path = \"../civil\" }",
        ),
    );
    dir.write("vendor/pdf/src/lib.rt", "");
    dir.write("vendor/pdf/CONTRACTS.lock", &sample_lock("cascabel_pdf", 2));

    dir.write(
        "vendor/xlsx/Shed.toml",
        &minimal_pkg_manifest(
            "shed/xlsx",
            "cascabel_xlsx",
            "0.1.0",
            "//vendor/xlsx:cascabel_xlsx",
            "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 2\n",
            "\"shed/civil\" = { version = \"0.1.0\", source = \"path\", path = \"../civil\" }\n\"shed/money\" = { version = \"0.1.0\", source = \"path\", path = \"../money\" }",
        ),
    );
    dir.write("vendor/xlsx/src/lib.rt", "");
    dir.write(
        "vendor/xlsx/CONTRACTS.lock",
        &sample_lock("cascabel_xlsx", 2),
    );

    let ws = load_workspace(&dir.manifest()).expect("load external consumer");
    let plan = build_plan(&ws, &[]).expect("plan external consumer");
    let ids: Vec<&str> = plan.packages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "shed/civil",
            "shed/money",
            "shed/pdf",
            "shed/xlsx",
            "acme/report-cli",
        ]
    );

    // Verification must still fail explicitly because civil's lock is unreviewed.
    let err = verify_workspace(&ws, &[]).expect_err("unreviewed civil must fail");
    assert!(matches!(
        err,
        ShedError::MissingRequiredContractLock { ref package_id, .. } if package_id == "shed/civil"
    ));

    // Once civil has a reviewed lock in this synthetic fixture, consumer verification passes.
    dir.write(
        "vendor/civil/Shed.toml",
        &minimal_pkg_manifest(
            "shed/civil",
            "cascabel_civil",
            "0.1.0",
            "//vendor/civil:cascabel_civil",
            "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 2\n",
            "",
        ),
    );
    dir.write(
        "vendor/civil/CONTRACTS.lock",
        &sample_lock("cascabel_civil", 2),
    );
    let ws_locked = load_workspace(&dir.manifest()).expect("reload locked consumer");
    let rep = verify_workspace(&ws_locked, &[]).expect("verify locked consumer");
    assert_eq!(rep.contract_locks_checked.len(), 4);
    assert_eq!(rep.proof_verdict, "not-run-in-m0");
    assert!(!rep.signed);
}

#[test]
fn external_consumer_local_registry_resolution() {
    let dir = TempDir::new("local-registry");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[package]\nid = \"acme/app\"\ncrate_name = \"acme_app\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"rattle-binary\"\nsource_root = \"src/main.rt\"\nbazel_target = \"//:acme_app\"\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = true\nallowed_kinds = [\"pure-rattle\", \"rattle-binary\"]\n\n[registries.curated]\nid = \"shed.cascabel.dev\"\npath = \"index\"\n\n[dependencies]\n\"shed/money\" = {{ version = \"0.1.0\", source = \"registry\", registry = \"shed.cascabel.dev\" }}\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write("src/main.rt", "");
    dir.write(
        "index/shed/money/0.1.0/Shed.toml",
        &minimal_pkg_manifest(
            "shed/money",
            "cascabel_money",
            "0.1.0",
            "//money:cascabel_money",
            "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n",
            "",
        ),
    );
    dir.write("index/shed/money/0.1.0/src/lib.rt", "");
    dir.write(
        "index/shed/money/0.1.0/CONTRACTS.lock",
        &sample_lock("cascabel_money", 1),
    );

    let ws = load_workspace(&dir.manifest()).expect("load registry consumer");
    let rep = verify_workspace(&ws, &[]).expect("verify registry consumer");
    let ids: Vec<&str> = rep.plan.packages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["shed/money", "acme/app"]);
}

#[test]
fn rejects_unknown_keys_and_policy_in_member_manifest() {
    let dir = TempDir::new("unknown-keys");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\nunknown_root = true\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::UnknownKey { ref key, .. }) if key == "unknown_root"
    ));

    // Valid root, but member tries to relax policy with its own [policy] section.
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = true\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        &format!(
            "{}\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            minimal_pkg_manifest("acme/a", "acme_a", "0.1.0", "//a:acme_a", "", "")
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::UnknownKey { ref key, .. }) if key == "policy"
    ));
}

#[test]
fn rejects_paths_escaping_workspace_or_package() {
    // 1. Member path escaping workspace with `..`
    let dir = TempDir::new("escape-member");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"../outside\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::PathEscapesBoundary {
            boundary: "workspace",
            ..
        })
    ));

    // 2. Absolute member path
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"/etc/passwd\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::PathEscapesBoundary {
            boundary: "workspace",
            ..
        })
    ));

    // 3. source_root escaping package directory
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        "schema = 1\n\n[package]\nid = \"acme/a\"\ncrate_name = \"acme_a\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"../b/src/lib.rt\"\nbazel_target = \"//a:acme_a\"\n",
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::PathEscapesBoundary {
            boundary: "package",
            ..
        })
    ));

    // 4. dependency path escaping workspace root
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest(
            "acme/a",
            "acme_a",
            "0.1.0",
            "//a:acme_a",
            "",
            "\"acme/b\" = { version = \"0.1.0\", source = \"path\", path = \"../../outside\" }",
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::PathEscapesBoundary {
            boundary: "workspace",
            ..
        })
    ));

    // 5. toolchain.module_bazel escaping workspace
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = []\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\nmodule_bazel = \"../MODULE.bazel\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::PathEscapesBoundary {
            boundary: "workspace",
            ..
        })
    ));
}

#[cfg(unix)]
#[test]
fn rejects_symlink_escaping_workspace() {
    use std::os::unix::fs::symlink;

    let outside = TempDir::new("symlink-outside");
    outside.write(
        "Shed.toml",
        &minimal_pkg_manifest("acme/evil", "acme_evil", "0.1.0", "//evil:acme_evil", "", ""),
    );
    outside.write("src/lib.rt", "");

    let ws_dir = TempDir::new("symlink-ws");
    ws_dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"evil\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    symlink(&outside.path, ws_dir.path.join("evil")).expect("create escaping symlink");

    assert!(matches!(
        load_workspace(&ws_dir.manifest()),
        Err(ShedError::PathEscapesBoundary {
            boundary: "workspace",
            ..
        })
    ));
}

#[test]
fn rejects_duplicate_members_ids_crate_names_and_toml_dep_keys() {
    // 1. Duplicate workspace member
    let dir = TempDir::new("dups");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\", \"./a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest("acme/a", "acme_a", "0.1.0", "//a:acme_a", "", ""),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::DuplicateMember { .. })
    ));

    // 2. Duplicate package ID across two distinct directories
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\", \"b\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest("acme/same", "acme_a", "0.1.0", "//a:acme_a", "", ""),
    );
    dir.write(
        "b/Shed.toml",
        &minimal_pkg_manifest("acme/same", "acme_b", "0.1.0", "//b:acme_b", "", ""),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::DuplicatePackageId { ref id, .. }) if id == "acme/same"
    ));

    // 3. Two publishers claiming the same Rattle crate_name
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest(
            "alpha/dates",
            "shared_dates",
            "0.1.0",
            "//a:shared_dates",
            "",
            "",
        ),
    );
    dir.write(
        "b/Shed.toml",
        &minimal_pkg_manifest(
            "beta/dates",
            "shared_dates",
            "0.1.0",
            "//b:shared_dates",
            "",
            "",
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::DuplicateCrateName { ref crate_name, .. }) if crate_name == "shared_dates"
    ));

    // 4. Duplicate dependency key in TOML table
    dir.write(
        "b/Shed.toml",
        &minimal_pkg_manifest(
            "beta/dates",
            "beta_dates",
            "0.1.0",
            "//b:beta_dates",
            "",
            "\"alpha/dates\" = { version = \"0.1.0\", source = \"workspace\" }\n\"alpha/dates\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::TomlParse { .. })
    ));
}

#[test]
fn rejects_missing_dependency_version_conflicts_source_and_registry_conflicts() {
    // 1. Missing dependency
    let dir = TempDir::new("conflicts");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest(
            "acme/a",
            "acme_a",
            "0.1.0",
            "//a:acme_a",
            "",
            "\"acme/missing\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load");
    assert!(matches!(
        build_plan(&ws, &[]),
        Err(ShedError::MissingDependency { ref dependency, .. }) if dependency == "acme/missing"
    ));

    // 2. Single requester version mismatch
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"base\", \"left\", \"right\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "base/Shed.toml",
        &minimal_pkg_manifest("acme/base", "acme_base", "0.1.0", "//base:acme_base", "", ""),
    );
    dir.write(
        "left/Shed.toml",
        &minimal_pkg_manifest(
            "acme/left",
            "acme_left",
            "0.1.0",
            "//left:acme_left",
            "",
            "\"acme/base\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    dir.write(
        "right/Shed.toml",
        &minimal_pkg_manifest(
            "acme/right",
            "acme_right",
            "0.1.0",
            "//right:acme_right",
            "",
            "\"acme/base\" = { version = \"0.2.0\", source = \"workspace\" }",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load");
    assert!(matches!(
        build_plan(&ws, &["acme/right".to_string()]),
        Err(ShedError::VersionMismatch { ref dependency, .. }) if dependency == "acme/base"
    ));

    // 3. Diamond version conflict (0.1.0 vs 0.2.0)
    assert!(matches!(
        build_plan(&ws, &["acme/left".to_string(), "acme/right".to_string()]),
        Err(ShedError::VersionConflict { ref dependency, .. }) if dependency == "acme/base"
    ));

    // 4. Source conflict (workspace vs path)
    dir.write(
        "right/Shed.toml",
        &minimal_pkg_manifest(
            "acme/right",
            "acme_right",
            "0.1.0",
            "//right:acme_right",
            "",
            "\"acme/base\" = { version = \"0.1.0\", source = \"path\", path = \"../base\" }",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load");
    assert!(matches!(
        build_plan(&ws, &["acme/left".to_string(), "acme/right".to_string()]),
        Err(ShedError::SourceConflict { ref dependency, .. }) if dependency == "acme/base"
    ));

    // 5. Registry conflict (reg-a vs reg-b)
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"left\", \"right\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n\n[registries.a]\nid = \"reg-a.example\"\npath = \"idx_a\"\n\n[registries.b]\nid = \"reg-b.example\"\npath = \"idx_b\"\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "idx_a/acme/base/0.1.0/Shed.toml",
        &minimal_pkg_manifest("acme/base", "acme_base", "0.1.0", "//base:acme_base", "", ""),
    );
    dir.write(
        "idx_b/acme/base/0.1.0/Shed.toml",
        &minimal_pkg_manifest("acme/base", "acme_base", "0.1.0", "//base:acme_base", "", ""),
    );
    dir.write(
        "left/Shed.toml",
        &minimal_pkg_manifest(
            "acme/left",
            "acme_left",
            "0.1.0",
            "//left:acme_left",
            "",
            "\"acme/base\" = { version = \"0.1.0\", source = \"registry\", registry = \"reg-a.example\" }",
        ),
    );
    dir.write(
        "right/Shed.toml",
        &minimal_pkg_manifest(
            "acme/right",
            "acme_right",
            "0.1.0",
            "//right:acme_right",
            "",
            "\"acme/base\" = { version = \"0.1.0\", source = \"registry\", registry = \"reg-b.example\" }",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load");
    assert!(matches!(
        build_plan(&ws, &[]),
        Err(ShedError::RegistryConflict { ref dependency, .. }) if dependency == "acme/base"
    ));
}

#[test]
fn rejects_version_ranges_unscoped_ids_and_target_mismatch() {
    let dir = TempDir::new("invalid-ids");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );

    // Version range rejected
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest("acme/a", "acme_a", "^0.1.0", "//a:acme_a", "", ""),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::InvalidVersion { .. })
    ));

    // Unscoped package ID rejected
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest(
            "civil",
            "cascabel_civil",
            "0.1.0",
            "//a:cascabel_civil",
            "",
            "",
        ),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::InvalidPackageId { .. })
    ));

    // Bazel target name differing from crate_name rejected
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest("acme/a", "acme_a", "0.1.0", "//a:other_name", "", ""),
    );
    assert!(matches!(
        load_workspace(&dir.manifest()),
        Err(ShedError::InvalidBazelTarget { .. })
    ));
}

#[test]
fn rejects_self_cycle_two_cycle_and_three_cycle() {
    let dir = TempDir::new("cycles");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest(
            "acme/a",
            "acme_a",
            "0.1.0",
            "//a:acme_a",
            "",
            "\"acme/a\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load self cycle");
    assert!(matches!(
        build_plan(&ws, &[]),
        Err(ShedError::CycleDetected { ref cycle })
            if cycle == &vec!["acme/a".to_string(), "acme/a".to_string()]
    ));

    // 2-node cycle a -> b -> a
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\", \"b\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest(
            "acme/a",
            "acme_a",
            "0.1.0",
            "//a:acme_a",
            "",
            "\"acme/b\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    dir.write(
        "b/Shed.toml",
        &minimal_pkg_manifest(
            "acme/b",
            "acme_b",
            "0.1.0",
            "//b:acme_b",
            "",
            "\"acme/a\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load 2-cycle");
    match build_plan(&ws, &[]) {
        Err(ShedError::CycleDetected { cycle }) => {
            assert_eq!(cycle, vec!["acme/a", "acme/b", "acme/a"]);
        }
        other => panic!("expected CycleDetected, got {:?}", other),
    }

    // 3-node cycle a -> b -> c -> a
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\", \"b\", \"c\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "b/Shed.toml",
        &minimal_pkg_manifest(
            "acme/b",
            "acme_b",
            "0.1.0",
            "//b:acme_b",
            "",
            "\"acme/c\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    dir.write(
        "c/Shed.toml",
        &minimal_pkg_manifest(
            "acme/c",
            "acme_c",
            "0.1.0",
            "//c:acme_c",
            "",
            "\"acme/a\" = { version = \"0.1.0\", source = \"workspace\" }",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load 3-cycle");
    match build_plan(&ws, &[]) {
        Err(ShedError::CycleDetected { cycle }) => {
            assert_eq!(cycle, vec!["acme/a", "acme/b", "acme/c", "acme/a"]);
        }
        other => panic!("expected CycleDetected, got {:?}", other),
    }
}

#[test]
fn rejects_toolchain_drift_and_parses_module_bazel_safely() {
    let sample_mod = format!(
        "\"\"\"docstring mentioning git_override(module_name = \"rattle\", commit = \"0000000000000000000000000000000000000000\")\"\"\"\n# git_override(module_name = \"rattle\", commit = \"1111111111111111111111111111111111111111\")\ngit_override(\n    module_name = \"other\",\n    commit = \"2222222222222222222222222222222222222222\",\n)\ngit_override(\n    module_name = \"rattle\",\n    # comment inside call\n    commit = \"{}\",\n    strip_prefix = \"rattle\",\n)\n",
        PINNED_RATTLE_COMMIT
    );
    let extracted = extract_rattle_commit_from_module_bazel(&sample_mod, "MODULE.bazel")
        .expect("extract rattle commit");
    assert_eq!(extracted, PINNED_RATTLE_COMMIT);

    let dir = TempDir::new("toolchain-drift");
    dir.write(
        "MODULE.bazel",
        "git_override(\n  module_name = \"rattle\",\n  commit = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\n)\n",
    );
    dir.write(".bazelversion", "9.3.1\n");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\nmodule_bazel = \"MODULE.bazel\"\nbazelversion_file = \".bazelversion\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest("acme/a", "acme_a", "0.1.0", "//a:acme_a", "", ""),
    );
    let ws = load_workspace(&dir.manifest()).expect("load");
    assert!(matches!(
        build_plan(&ws, &[]),
        Err(ShedError::ToolchainMismatch {
            field: "rattle_commit",
            ..
        })
    ));

    // Match MODULE.bazel, mismatch .bazelversion
    dir.write(
        "MODULE.bazel",
        &format!(
            "git_override(\n  module_name = \"rattle\",\n  commit = \"{}\",\n)\n",
            PINNED_RATTLE_COMMIT
        ),
    );
    dir.write(".bazelversion", "8.0.0\n");
    assert!(matches!(
        validate_toolchain(&ws, None, None),
        Err(ShedError::ToolchainMismatch {
            field: "bazel_version",
            ..
        })
    ));

    // Fix .bazelversion, drift on expected pin
    dir.write(".bazelversion", "9.3.1\n");
    assert!(matches!(
        validate_toolchain(
            &ws,
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            None
        ),
        Err(ShedError::ToolchainMismatch {
            field: "rattle_commit",
            ..
        })
    ));
}

#[test]
fn rejects_policy_violations_missing_source_and_bad_locks() {
    let dir = TempDir::new("verify-neg");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nmembers = [\"a\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = true\nallowed_kinds = [\"pure-rattle\"]\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        ),
    );

    // 1. Disallowed kind
    dir.write(
        "a/Shed.toml",
        "schema = 1\n\n[package]\nid = \"acme/a\"\ncrate_name = \"acme_a\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"rust-dialect\"\nsource_root = \"src/lib.rs\"\nbazel_target = \"//a:acme_a\"\n",
    );
    dir.write("a/src/lib.rs", "");
    let ws = load_workspace(&dir.manifest()).expect("load");
    assert!(matches!(
        verify_workspace(&ws, &[]),
        Err(ShedError::PolicyViolation { .. })
    ));

    // 2. Missing source_root file
    dir.write(
        "a/Shed.toml",
        &minimal_pkg_manifest(
            "acme/a",
            "acme_a",
            "0.1.0",
            "//a:acme_a",
            "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n",
            "",
        ),
    );
    let ws = load_workspace(&dir.manifest()).expect("load");
    assert!(matches!(
        verify_workspace(&ws, &[]),
        Err(ShedError::MissingSourceRoot { .. })
    ));

    // 3. Declared status = "locked" but CONTRACTS.lock file is missing
    dir.write("a/src/lib.rt", "");
    assert!(matches!(
        verify_workspace(&ws, &[]),
        Err(ShedError::MissingRequiredContractLock { .. })
    ));

    // 4. Lock file has wrong crate header
    dir.write("a/CONTRACTS.lock", &sample_lock("wrong_crate", 1));
    assert!(matches!(
        verify_workspace(&ws, &[]),
        Err(ShedError::InvalidContractLock { .. })
    ));

    // 5. Lock file item count disagrees with manifest
    dir.write("a/CONTRACTS.lock", &sample_lock("acme_a", 3));
    assert!(matches!(
        verify_workspace(&ws, &[]),
        Err(ShedError::InvalidContractLock { .. })
    ));
}

#[test]
fn plan_output_is_deterministic_regardless_of_member_order() {
    let make_ws = |label: &str, members_toml: &str| {
        let dir = TempDir::new(label);
        dir.write(
            "Shed.toml",
            &format!(
                "schema = 1\n\n[workspace]\nmembers = [{}]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\n\n[policy]\nrequire_contract_locks = false\nallowed_kinds = [\"pure-rattle\"]\n",
                members_toml, PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
            ),
        );
        dir.write(
            "civil/Shed.toml",
            &minimal_pkg_manifest(
                "shed/civil",
                "cascabel_civil",
                "0.1.0",
                "//civil:cascabel_civil",
                "",
                "",
            ),
        );
        dir.write(
            "money/Shed.toml",
            &minimal_pkg_manifest(
                "shed/money",
                "cascabel_money",
                "0.1.0",
                "//money:cascabel_money",
                "",
                "",
            ),
        );
        dir.write(
            "pdf/Shed.toml",
            &minimal_pkg_manifest(
                "shed/pdf",
                "cascabel_pdf",
                "0.1.0",
                "//pdf:cascabel_pdf",
                "",
                "\"shed/civil\" = { version = \"0.1.0\", source = \"workspace\" }",
            ),
        );
        dir.write(
            "xlsx/Shed.toml",
            &minimal_pkg_manifest(
                "shed/xlsx",
                "cascabel_xlsx",
                "0.1.0",
                "//xlsx:cascabel_xlsx",
                "",
                "\"shed/money\" = { version = \"0.1.0\", source = \"workspace\" }\n\"shed/civil\" = { version = \"0.1.0\", source = \"workspace\" }",
            ),
        );
        dir
    };

    let d1 = make_ws("det-a", "\"civil\", \"money\", \"pdf\", \"xlsx\"");
    let d2 = make_ws("det-b", "\"xlsx\", \"pdf\", \"money\", \"civil\"");

    let p1 = build_plan(&load_workspace(&d1.manifest()).unwrap(), &[]).unwrap();
    let p2 = build_plan(&load_workspace(&d2.manifest()).unwrap(), &[]).unwrap();

    for fmt in [OutputFormat::Text, OutputFormat::Toml, OutputFormat::Json] {
        assert_eq!(render_plan(&p1, fmt).unwrap(), render_plan(&p2, fmt).unwrap());
    }
}

#[test]
fn cli_binary_handles_plan_verify_and_toolchain_checks() {
    let bin = env!("CARGO_BIN_EXE_shed");
    let manifest = repo_root().join("Shed.toml");

    // `shed plan --format json` succeeds and never claims verification/publish authority.
    let plan_out = Command::new(bin)
        .args([
            "plan",
            "--manifest-path",
            manifest.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("run shed plan");
    assert!(
        plan_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&plan_out.stderr)
    );
    let plan_stdout = String::from_utf8(plan_out.stdout).unwrap();
    assert!(plan_stdout.contains("\"authorizes_publish\": false"));
    assert!(plan_stdout.contains("\"claims_verified\": false"));
    assert!(plan_stdout.contains("\"signed\": false"));

    // `shed verify` on full workspace fails explicitly on shed/civil.
    let verify_all = Command::new(bin)
        .args(["verify", "--manifest-path", manifest.to_str().unwrap()])
        .output()
        .expect("run shed verify");
    assert_eq!(verify_all.status.code(), Some(1));
    let verify_stderr = String::from_utf8(verify_all.stderr).unwrap();
    assert!(verify_stderr.contains("shed/civil"));

    // `shed verify --root shed/money` succeeds with explicit non-fabricated M0 status.
    let verify_money = Command::new(bin)
        .args([
            "verify",
            "--manifest-path",
            manifest.to_str().unwrap(),
            "--root",
            "shed/money",
        ])
        .output()
        .expect("run shed verify money");
    assert!(
        verify_money.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&verify_money.stderr)
    );
    let money_stdout = String::from_utf8(verify_money.stdout).unwrap();
    assert!(money_stdout.contains("proof_verdict: not-run-in-m0"));
    assert!(money_stdout.contains("signed: false"));

    // `shed validate-toolchain` succeeds against MODULE.bazel and .bazelversion.
    let tc_out = Command::new(bin)
        .args([
            "validate-toolchain",
            "--manifest-path",
            manifest.to_str().unwrap(),
            "--expected-rattle",
            PINNED_RATTLE_COMMIT,
            "--expected-bazel",
            PINNED_BAZEL_VERSION,
        ])
        .output()
        .expect("run shed validate-toolchain");
    assert!(
        tc_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&tc_out.stderr)
    );
}

#[test]
fn seven_package_replay_preserves_candidates_and_refuses_occupied_output() {
    let tmp = TempDir::new("replay");
    let ws = load_workspace(&repo_root().join("Shed.toml")).unwrap();
    let packs = tmp.path.join("packs");
    let lock = packs.join("Shed.lock");
    let report = shed::pack::pack_workspace(&ws, &[], &packs, Some(&lock)).unwrap();
    assert_eq!(report.lock.packages.len(), 7);
    assert_eq!(report.unapproved_packages, ["shed/civil", "shed/csv"]);
    let sync = |check: bool, strict: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shed"));
        cmd.current_dir(&tmp.path)
            .args(["sync", "--locked", "--pack-dir", "packs", "--lockfile", "packs/Shed.lock"])
            .args(["--stage-dir", "stage"]);
        if check {
            cmd.arg("--check");
        }
        if strict {
            cmd.arg("--require-approved-contracts");
        }
        cmd.output().unwrap()
    };
    assert!(!sync(false, true).status.success());
    assert!(!tmp.path.join("stage").exists());
    assert!(sync(false, false).status.success());
    assert!(sync(true, false).status.success());
    tmp.write("stage/keep", "user data");
    assert!(!sync(true, false).status.success());
    assert!(!sync(false, false).status.success());
    assert_eq!(fs::read_to_string(tmp.path.join("stage/keep")).unwrap(), "user data");
}

#[test]
fn standalone_xlsx_selects_only_shed_packages_and_keeps_existing_imports() {
    let ws = load_workspace(&repo_root().join("Shed.toml")).unwrap();
    let plan = build_plan(&ws, &["shed/xlsx".to_string()]).unwrap();
    let names: Vec<_> = plan.packages.iter()
        .map(|p| (p.id.as_str(), p.crate_name.as_str()))
        .collect();
    assert_eq!(names, vec![
        ("shed/civil", "cascabel_civil"),
        ("shed/money", "cascabel_money"),
        ("shed/xlsx", "cascabel_xlsx"),
    ]);
    assert!(build_plan(&ws, &["cascabel/xlsx".to_string()]).is_err());
}
