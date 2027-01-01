use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use shed::bazel_verify::{
    render_trusted_package_build, render_trusted_package_builds, render_trusted_workspace_builds,
};
use shed::lockfile::{
    compute_crate_tree_sha256, LockedCrate, LockedFileEntry, LockedPackage,
};
use shed::manifest::{
    load_workspace, ContractLockStatus, CrateExportPolicy, DependencySource, PackageKind, Version,
};
use shed::outcome::{plan_outcome, render_outcome_json, verify_outcome};
use shed::pack::{lock_workspace, pack_workspace, sync_locked};
use shed::publish::publish_dry_run;
use shed::sha256::sha256_hex;
use shed::verify::verify_workspace;

const RATTLE_COMMIT: &str = "9e57822798fe1ee3dd8db771fc9cd88ac631c053";
const BAZEL_VERSION: &str = "9.3.1";

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "shed-nested-specs-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&full, content).unwrap();
        full
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_toolchain(dir: &TempDir) {
    dir.write(".bazelversion", &format!("{BAZEL_VERSION}\n"));
    dir.write(
        "MODULE.bazel",
        &format!(
            "module(name = \"synth_ws\", version = \"0.1.0\")\n\
             bazel_dep(name = \"rattle\", version = \"0.0.0\")\n\
             git_override(module_name = \"rattle\", remote = \"https://github.com/rattle-foundation/rattle.git\", commit = \"{RATTLE_COMMIT}\")\n"
        ),
    );
}

fn write_synthetic_lock(crate_name: &str) -> String {
    format!(
        "# contracts-lock 1\n# crate {crate_name}\nitem\tcompute\t{}\t{}\t\n",
        "a".repeat(64),
        "b".repeat(64)
    )
}

fn write_two_crate_nested_specs_ws(dir: &TempDir) {
    write_toolchain(dir);
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n\
             [workspace]\n\
             name = \"synth-qr-ws\"\n\
             members = [\"pkg\"]\n\n\
             [toolchain]\n\
             rattle_commit = \"{RATTLE_COMMIT}\"\n\
             bazel_version = \"{BAZEL_VERSION}\"\n\n\
             [policy]\n\
             require_contract_locks = true\n\
             allow_package_axioms = false\n\
             allow_package_unproved_modules = false\n\
             allowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    dir.write(
        "pkg/Shed.toml",
        "schema = 2\n\n\
         [package]\n\
         id = \"demo/qr-synth\"\n\
         version = \"0.1.0\"\n\
         license = \"Apache-2.0\"\n\
         default_export = \"root\"\n\n\
         [[crates]]\n\
         name = \"root\"\n\
         crate_name = \"demo_qr\"\n\
         export = \"public\"\n\
         kind = \"pure-rattle\"\n\
         source_root = \"root/src/lib.rt\"\n\
         bazel_target = \"//pkg/root:demo_qr\"\n\
         rattle_std = true\n\
         deps = [\"helper\"]\n\
         contracts = { lock = \"root/CONTRACTS.lock\", status = \"locked\", items = 1 }\n\n\
         [[crates]]\n\
         name = \"helper\"\n\
         crate_name = \"demo_mend\"\n\
         export = \"private\"\n\
         kind = \"pure-rattle\"\n\
         source_root = \"helper/src/lib.rt\"\n\
         bazel_target = \"//pkg/helper:demo_mend\"\n\
         rattle_std = true\n\
         contracts = { lock = \"helper/CONTRACTS.lock\", status = \"locked\", items = 1 }\n\n\
         [dependencies]\n",
    );
    // Crate 1: public root crate with its own specs/Lib.antt, lemmas/Law.antt, proofs/Lib.antt, proofs/Impls.antt
    dir.write(
        "pkg/root/src/lib.rt",
        "ghost { use Rattle.demo_qr.specs.Lib as spec };\n\
         #[total]\n\
         pub fn encode_pair(x: u64) -> u64\n\
             ensures { result ≡ spec.bump (demo_mend::parity x) }\n\
         {\n\
             demo_mend::parity(x) + 1\n\
         }\n",
    );
    dir.write(
        "pkg/root/specs/Lib.antt",
        "abbrev pub bump : ℕ → ℕ\nbump n = n + 1\n",
    );
    dir.write(
        "pkg/root/lemmas/Law.antt",
        "abbrev pub id_nat : ℕ → ℕ\nid_nat n = n\n",
    );
    dir.write("pkg/LICENSE", "Apache License 2.0 (synthetic test fixture)\n");
    dir.write("pkg/root/proofs/Lib.antt", "-- root proof module\n");
    dir.write("pkg/root/proofs/Impls.antt", "-- root impl proof module\n");
    dir.write("pkg/root/CONTRACTS.lock", &write_synthetic_lock("demo_qr"));

    // Crate 2: private helper crate with SAME-NAMED specs/Lib.antt and proofs/Lib.antt
    dir.write(
        "pkg/helper/src/lib.rt",
        "ghost { use Rattle.demo_mend.specs.Lib as spec };\n\
         #[total]\n\
         pub fn parity(x: u64) -> u64\n\
             ensures { result ≡ spec.parity x }\n\
         {\n\
             x % 2\n\
         }\n",
    );
    dir.write(
        "pkg/helper/specs/Lib.antt",
        "abbrev pub parity : ℕ → ℕ\nparity n = n % 2\n",
    );
    dir.write("pkg/helper/proofs/Lib.antt", "-- helper proof module\n");
    dir.write("pkg/helper/CONTRACTS.lock", &write_synthetic_lock("demo_mend"));
}

#[test]
fn nested_two_crate_package_generates_per_crate_subpackage_builds_with_relative_specs() {
    let dir = TempDir::new("ok");
    write_two_crate_nested_specs_ws(&dir);

    let ws = load_workspace(&dir.path.join("Shed.toml")).unwrap();
    let plan = plan_outcome(&ws, &["demo/qr-synth".into()]);
    assert!(plan.ok, "plan failed: {:?}", plan.blockers);

    let pack_dir = dir.path.join("pack");
    let lock_path = dir.path.join("Shed.lock");
    let packed = pack_workspace(&ws, &["demo/qr-synth".into()], &pack_dir, Some(&lock_path)).unwrap();
    assert_eq!(packed.lock.schema, 2);

    lock_workspace(&ws, &["demo/qr-synth".into()], &pack_dir, &lock_path, true).unwrap();

    let stage_dir = dir.path.join("stage");
    sync_locked(
        &lock_path,
        &pack_dir,
        Some(&stage_dir),
        false,
        Some(RATTLE_COMMIT),
        Some(BAZEL_VERSION),
        true,
    )
    .unwrap();

    // Verify both same-named specs/Lib.antt and proofs/Lib.antt survived distinctly in stage.
    let staged_root = stage_dir.join("packages/demo/qr-synth/0.1.0");
    assert!(fs::read_to_string(staged_root.join("root/specs/Lib.antt"))
        .unwrap()
        .contains("bump"));
    assert!(fs::read_to_string(staged_root.join("helper/specs/Lib.antt"))
        .unwrap()
        .contains("parity"));

    // Generate trusted BUILD.bazel files and verify per-crate subpackage layout.
    let builds = render_trusted_workspace_builds(&packed.lock, true).unwrap();
    assert!(builds.contains_key("lib_demo_qr"));
    assert!(builds.contains_key("lib_demo_qr/root"));
    assert!(builds.contains_key("lib_demo_qr/helper"));

    let root_pkg_build = &builds["lib_demo_qr"];
    assert!(root_pkg_build.contains("crates live in subpackages"));
    assert!(!root_pkg_build.contains("rattle_library("));

    let qr_build = &builds["lib_demo_qr/root"];
    assert!(qr_build.contains("name = \"demo_qr\""));
    assert!(qr_build.contains("root = \"src/lib.rt\""));
    assert!(qr_build.contains("\"lemmas/Law.antt\""));
    assert!(qr_build.contains("\"specs/Lib.antt\""));
    assert!(qr_build.contains("\"proofs/Impls.antt\""));
    assert!(qr_build.contains("\"proofs/Lib.antt\""));
    assert!(!qr_build.contains("\"root/specs/Lib.antt\""));
    assert!(!qr_build.contains("\"root/proofs/Lib.antt\""));
    assert!(qr_build.contains("\"//lib_demo_qr/helper:demo_mend\""));
    assert!(qr_build.contains("visibility = [\"//visibility:public\"]"));

    let mend_build = &builds["lib_demo_qr/helper"];
    assert!(mend_build.contains("name = \"demo_mend\""));
    assert!(mend_build.contains("root = \"src/lib.rt\""));
    assert!(mend_build.contains("\"specs/Lib.antt\""));
    assert!(mend_build.contains("\"proofs/Lib.antt\""));
    assert!(!mend_build.contains("\"helper/specs/Lib.antt\""));
    assert!(!mend_build.contains("\"helper/proofs/Lib.antt\""));
    assert!(mend_build.contains("visibility = [\"//lib_demo_qr/root:__pkg__\"]"));

    // Legacy single-file API must refuse nested multi-crate packages instead of emitting
    // a broken flat BUILD.bazel that breaks proofs.bzl's _in_package prefix stripping.
    let pkg = &packed.lock.packages[0];
    let mut pkgs_by_id = BTreeMap::new();
    pkgs_by_id.insert(pkg.id.as_str(), pkg);
    let mut dirs_by_id = BTreeMap::new();
    dirs_by_id.insert(pkg.id.as_str(), "lib_demo_qr");
    let err = render_trusted_package_build(pkg, "lib_demo_qr", &pkgs_by_id, &dirs_by_id, true)
        .unwrap_err();
    assert!(
        err.to_string().contains("subpackage BUILD.bazel"),
        "unexpected error: {err}"
    );
}

#[test]
fn nested_build_generator_refuses_overlapping_dirs_and_cross_subpackage_data() {
    let mk_file = |path: &str| LockedFileEntry {
        path: path.to_string(),
        bytes: 1,
        sha256: sha256_hex(b"x"),
    };
    let mk_crate = |name: &str, crate_name: &str, root: &str, export: CrateExportPolicy| {
        let files = vec![mk_file(root)];
        LockedCrate {
            name: name.to_string(),
            crate_name: crate_name.to_string(),
            export,
            kind: PackageKind::PureRattle,
            source_root: root.to_string(),
            bazel_target: format!("//pkg:{crate_name}"),
            rattle_std: true,
            const_eval: false,
            deps: vec![],
            external_deps: vec![],
            data: vec![],
            crate_tree_sha256: compute_crate_tree_sha256(&files, root, None),
            contract_status: ContractLockStatus::None,
            contract_approved: false,
            contract_lock: None,
            contract_lock_sha256: None,
            contract_items: None,
            evidence_key_sha256: sha256_hex(b"ev"),
        }
    };
    let base_pkg = |crates: Vec<LockedCrate>, files: Vec<LockedFileEntry>, data_files: Vec<LockedFileEntry>| {
        LockedPackage {
            id: "demo/bad".to_string(),
            crate_name: "demo_bad".to_string(),
            version: Version::parse("0.1.0", "Shed.lock").unwrap(),
            license: "Apache-2.0".to_string(),
            manifest_schema: 2,
            default_export: Some("root".to_string()),
            kind: PackageKind::PureRattle,
            source: DependencySource::Workspace,
            source_root: "root/src/lib.rt".to_string(),
            bazel_target: "//pkg:demo_bad".to_string(),
            rattle_std: true,
            dependencies: vec![],
            exclude: vec![],
            archive: "archives/demo/bad/0.1.0/bad.shed.tar".to_string(),
            archive_sha256: sha256_hex(b""),
            archive_bytes: 0,
            source_tree_sha256: sha256_hex(b""),
            manifest_sha256: sha256_hex(b""),
            file_count: files.len() as u64,
            legal_files: vec![],
            data_files,
            contract_status: ContractLockStatus::None,
            contract_approved: false,
            review_state: "unreviewed".to_string(),
            contract_lock: None,
            contract_lock_sha256: None,
            contract_items: None,
            files,
            crates,
        }
    };

    let empty_pkgs = BTreeMap::new();
    let empty_dirs = BTreeMap::new();

    // Case 1: two crates sharing package root base dir.
    let pkg_root_shared = base_pkg(
        vec![
            mk_crate("root", "demo_bad", "src/lib.rt", CrateExportPolicy::Public),
            mk_crate("helper", "demo_bad_helper", "helper/src/lib.rt", CrateExportPolicy::Private),
        ],
        vec![mk_file("src/lib.rt"), mk_file("helper/src/lib.rt")],
        vec![],
    );
    let err1 = render_trusted_package_builds(&pkg_root_shared, "lib_demo_bad", &empty_pkgs, &empty_dirs, true)
        .unwrap_err();
    assert!(err1.to_string().contains("package root"), "unexpected: {err1}");

    // Case 2: nested/overlapping crate base dirs (pkg/ vs pkg/sub/).
    let pkg_overlap = base_pkg(
        vec![
            mk_crate("root", "demo_bad", "a/src/lib.rt", CrateExportPolicy::Public),
            mk_crate("helper", "demo_bad_helper", "a/b/src/lib.rt", CrateExportPolicy::Private),
        ],
        vec![mk_file("a/src/lib.rt"), mk_file("a/b/src/lib.rt")],
        vec![],
    );
    let err2 = render_trusted_package_builds(&pkg_overlap, "lib_demo_bad", &empty_pkgs, &empty_dirs, true)
        .unwrap_err();
    assert!(err2.to_string().contains("overlapping"), "unexpected: {err2}");

    // Case 3: crate references a data file located inside a sibling crate's subpackage directory.
    let mut c_root = mk_crate("root", "demo_bad", "root/src/lib.rt", CrateExportPolicy::Public);
    c_root.data = vec!["helper/data/secret.csv".to_string()];
    let c_helper = mk_crate("helper", "demo_bad_helper", "helper/src/lib.rt", CrateExportPolicy::Private);
    let pkg_cross_data = base_pkg(
        vec![c_root, c_helper],
        vec![
            mk_file("root/src/lib.rt"),
            mk_file("helper/src/lib.rt"),
            mk_file("helper/data/secret.csv"),
        ],
        vec![LockedFileEntry {
            path: "helper/data/secret.csv".to_string(),
            bytes: 1,
            sha256: sha256_hex(b"x"),
        }],
    );
    let err3 = render_trusted_package_builds(&pkg_cross_data, "lib_demo_bad", &empty_pkgs, &empty_dirs, true)
        .unwrap_err();
    assert!(err3.to_string().contains("sibling crate"), "unexpected: {err3}");
}

fn write_r22_synthetic_ws(dir: &TempDir, allowed_kinds: &str) {
    write_toolchain(dir);
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n\
             [workspace]\n\
             name = \"r22-synth-ws\"\n\
             members = [\"pure_term\", \"dialect_env\", \"dialect_flags\", \"dialect_glob\"]\n\n\
             [toolchain]\n\
             rattle_commit = \"{RATTLE_COMMIT}\"\n\
             bazel_version = \"{BAZEL_VERSION}\"\n\n\
             [policy]\n\
             require_contract_locks = true\n\
             allow_package_axioms = false\n\
             allow_package_unproved_modules = false\n\
             allowed_kinds = [{allowed_kinds}]\n"
        ),
    );
    // Pure plain-Rattle package with checked CONTRACTS.lock.
    dir.write(
        "pure_term/Shed.toml",
        "schema = 1\n\n\
         [package]\n\
         id = \"acme/pure-term\"\n\
         crate_name = \"acme_pure_term\"\n\
         version = \"0.1.0\"\n\
         license = \"MIT\"\n\
         kind = \"pure-rattle\"\n\
         source_root = \"src/lib.rt\"\n\
         bazel_target = \"//pure_term:acme_pure_term\"\n\
         rattle_std = true\n\n\
         [contracts]\n\
         lock = \"CONTRACTS.lock\"\n\
         status = \"locked\"\n\
         items = 1\n\n\
         [dependencies]\n",
    );
    dir.write("pure_term/LICENSE", "MIT License (synthetic test fixture)\n");
    dir.write("pure_term/src/lib.rt", "pub fn clean(x: u8) -> u8 { x }\n");
    dir.write("pure_term/CONTRACTS.lock", &write_synthetic_lock("acme_pure_term"));

    // Three synthetic Rust-dialect packages with zero contract locks.
    for (dir_name, pkg_id, crate_name) in [
        ("dialect_env", "acme/dialect-env", "acme_dialect_env"),
        ("dialect_flags", "acme/dialect-flags", "acme_dialect_flags"),
        ("dialect_glob", "acme/dialect-glob", "acme_dialect_glob"),
    ] {
        dir.write(
            &format!("{dir_name}/Shed.toml"),
            &format!(
                "schema = 1\n\n\
                 [package]\n\
                 id = \"{pkg_id}\"\n\
                 crate_name = \"{crate_name}\"\n\
                 version = \"0.1.0\"\n\
                 license = \"MIT\"\n\
                 kind = \"rust-dialect\"\n\
                 source_root = \"src/lib.rt\"\n\
                 bazel_target = \"//{dir_name}:{crate_name}\"\n\
                 rattle_std = true\n\n\
                 [contracts]\n\
                 status = \"none\"\n\n\
                 [dependencies]\n"
            ),
        );
        dir.write(&format!("{dir_name}/LICENSE"), "MIT License (synthetic test fixture)\n");
        if dir_name == "dialect_glob" {
            dir.write(&format!("{dir_name}/NOTICE"), "Synthetic imported work notice.\n");
        }
        dir.write(&format!("{dir_name}/src/lib.rt"), "pub fn run() -> u64 { 0 }\n");
    }
}

#[test]
fn r22_rust_dialect_preflight_never_masquerades_as_pure_proof_or_admission() {
    // 1. Default pure-only policy refuses all three synthetic Rust-dialect packages.
    let pure_dir = TempDir::new("r22-pure");
    write_r22_synthetic_ws(&pure_dir, "\"pure-rattle\"");
    let pure_ws = load_workspace(&pure_dir.path.join("Shed.toml")).unwrap();
    for id in ["acme/dialect-env", "acme/dialect-flags", "acme/dialect-glob"] {
        assert!(verify_workspace(&pure_ws, &[id.into()]).is_err());
        let outcome = verify_outcome(&pure_ws, &[id.into()]);
        assert!(!outcome.ok);
        assert_eq!(outcome.exit_code, 1);
    }

    // Pure package retains standard preflight verdict and checked lock count.
    let pure_ok = verify_workspace(&pure_ws, &["acme/pure-term".into()]).unwrap();
    assert_eq!(pure_ok.contract_locks_checked.len(), 1);
    assert_eq!(pure_ok.proof_verdict, "not-run-in-m0");
    assert!(!pure_ok.authorizes_publish);
    assert!(!pure_ok.signed);

    // 2. Opt-in Rust-dialect workspace explicitly labels unlocked dialect preflight.
    let opt_dir = TempDir::new("r22-opt");
    write_r22_synthetic_ws(&opt_dir, "\"pure-rattle\", \"rust-dialect\"");
    let opt_ws = load_workspace(&opt_dir.path.join("Shed.toml")).unwrap();

    for id in ["acme/dialect-env", "acme/dialect-flags", "acme/dialect-glob"] {
        let rep = verify_workspace(&opt_ws, &[id.into()]).unwrap();
        assert_eq!(rep.contract_locks_checked.len(), 0);
        assert_eq!(rep.proof_verdict, "unproved-rust-dialect");
        assert!(!rep.authorizes_publish);
        assert!(!rep.signed);

        let out = verify_outcome(&opt_ws, &[id.into()]);
        assert!(out.ok);
        assert_eq!(out.proof_scope.contract_locks_checked, 0);
        assert_eq!(out.proof_scope.proof_verdict, "unproved-rust-dialect");
        assert!(!out.proof_scope.claims_verified);
        assert!(!out.proof_scope.approved_for_use);
        assert!(!out.proof_scope.authorizes_publish);
        assert!(!out.proof_scope.signed);
        assert_eq!(out.next_action.kind, "review_unproved_rust_dialect");
        assert!(out.next_action.requires_human);
        let json = render_outcome_json(&out);
        assert!(json.contains("\"proof_verdict\": \"unproved-rust-dialect\""));
        assert!(json.contains("\"contract_locks_checked\": 0"));

        let dry = publish_dry_run(&opt_ws, &[id.into()]).unwrap();
        assert!(!dry.would_publish);
        assert!(!dry.published);
        assert!(!dry.authorizes_publish);
        assert!(!dry.signed);
        assert_eq!(dry.proof_verdict, "unproved-rust-dialect");
    }

    // 3. Mixed graph (pure-term + dialect-env) MUST NOT mask the unlocked dialect crate.
    let mixed = verify_outcome(&opt_ws, &["acme/pure-term".into(), "acme/dialect-env".into()]);
    assert_eq!(mixed.proof_scope.contract_locks_checked, 1);
    assert_eq!(mixed.proof_scope.proof_verdict, "unproved-rust-dialect");
    assert!(!mixed.proof_scope.claims_verified);
    assert!(!mixed.proof_scope.approved_for_use);
}
