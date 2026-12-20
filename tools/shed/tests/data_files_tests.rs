use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::archive::{build_canonical_tar, parse_canonical_tar};
use shed::bazel_verify::render_trusted_workspace_builds;
use shed::evidence::{compute_transitive_evidence, ToolchainEvidenceBinding};
use shed::lockfile::{
    parse_source_lock_toml, render_source_lock_toml, LOCK_SCHEMA_VERSION, LOCK_SCHEMA_VERSION_V2,
};
use shed::manifest::load_workspace;
use shed::pack::{lock_workspace, pack_workspace, sync_locked};
use shed::publish::publish_dry_run;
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
        let dir = base.join(format!("shed-data-{}-{}-{}", label, std::process::id(), n));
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
        compiler_sha256: sha256_hex(b"compiler-v1"),
        bazel_version: BAZEL_VERSION.to_string(),
        checker_id: "rattle-checker-v1".to_string(),
        checker_flags: vec!["--strict".to_string()],
        host_triple: "x86_64-unknown-linux-gnu".to_string(),
        target_triple: "x86_64-unknown-linux-gnu".to_string(),
        assumptions_sha256: sha256_hex(b"assumptions-v1"),
        build_rules_sha256: sha256_hex(b"rules-v1"),
    }
}

fn write_table_ws(dir: &TempDir, pkg_table: &str, helper_table: &str, notice: &str, include_unicode_lic: bool) {
    dir.write("LICENSE-MIT", "MIT License\n\nCopyright (c) 2026 Demo\n");
    if include_unicode_lic {
        dir.write(
            "LICENSE-UNICODE",
            "Unicode License v3\n\nSynthetic notice fixture for Unicode-3.0 tests.\n",
        );
    }
    dir.write("NOTICE", notice);
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"data-ws\"\nmembers = [\"tbl\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\", \"rust-dialect\"]\n"
        ),
    );
    dir.write(
        "tbl/Shed.toml",
        r#"schema = 2

[package]
id = "demo/table-lookup"
version = "0.1.0"
license = "(MIT OR Apache-2.0) AND Unicode-3.0"
default_export = "api"
data = ["data/lookup.txt"]

[[crates]]
name = "helper"
crate_name = "demo_table_helper"
export = "private"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//tbl/crates/helper:demo_table_helper"
data = ["crates/helper/data/helper.csv"]
contracts = { lock = "crates/helper/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "api"
crate_name = "demo_table_pub"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//tbl/crates/api:demo_table_pub"
deps = ["helper"]
contracts = { lock = "crates/api/CONTRACTS.lock", status = "locked", items = 1 }
"#,
    );
    dir.write("tbl/data/lookup.txt", pkg_table);
    dir.write("tbl/crates/helper/data/helper.csv", helper_table);
    dir.write("tbl/crates/helper/src/lib.rt", "pub fn h() -> u64 { 1 }\n");
    write_lock(dir, "tbl/crates/helper/CONTRACTS.lock", "demo_table_helper", 1);
    dir.write("tbl/crates/api/src/lib.rt", "pub fn a() -> u64 { 2 }\n");
    write_lock(dir, "tbl/crates/api/CONTRACTS.lock", "demo_table_pub", 1);
}

#[test]
fn multicrate_data_pack_lock_offline_replay_preserves_data_and_unicode_license() {
    let src = TempDir::new("src");
    write_table_ws(&src, "alpha=1\nbeta=2\n", "k,v\na,1\n", "Demo attribution notice.\n", true);
    let ws = load_workspace(&src.manifest()).unwrap();

    let consumer = TempDir::new("consumer");
    let pack_dir = consumer.path.join("pack");
    let lock_path = consumer.path.join("Shed.lock");
    let p1 = pack_workspace(&ws, &[], &pack_dir, Some(&lock_path)).unwrap();
    assert_eq!(p1.lock.schema, LOCK_SCHEMA_VERSION_V2);

    // Deterministic second pack produces identical tar and lock bytes.
    let pack_dir2 = consumer.path.join("pack2");
    let lock_path2 = consumer.path.join("Shed2.lock");
    let _p2 = pack_workspace(&ws, &[], &pack_dir2, Some(&lock_path2)).unwrap();
    assert_eq!(
        fs::read(&lock_path).unwrap(),
        fs::read(&lock_path2).unwrap()
    );
    let rel_arch = &p1.lock.packages[0].archive;
    assert_eq!(
        fs::read(pack_dir.join(rel_arch)).unwrap(),
        fs::read(pack_dir2.join(rel_arch)).unwrap()
    );

    // data_files[] and legal_files[] recorded accurately.
    let pkg = &p1.lock.packages[0];
    let data_paths: Vec<&str> = pkg.data_files.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(data_paths, vec!["crates/helper/data/helper.csv", "data/lookup.txt"]);
    let legal_paths: Vec<&str> = pkg.legal_files.iter().map(|l| l.path.as_str()).collect();
    assert_eq!(legal_paths, vec!["LICENSE-MIT", "LICENSE-UNICODE", "NOTICE"]);

    // lock --check passes and publish --dry-run succeeds with data files listed.
    lock_workspace(&ws, &[], &pack_dir, &lock_path, true).unwrap();
    let dry = publish_dry_run(&ws, &[]).unwrap();
    assert!(dry.lock.packages[0].files.iter().any(|f| f.path == "data/lookup.txt"));

    // Trusted Bazel BUILD generation exports shared package data from the root package and
    // keeps crate-owned data local to the owning subpackage.
    let builds = render_trusted_workspace_builds(&p1.lock, true).unwrap();
    let root_txt = &builds["lib_demo_table_pub"];
    assert!(root_txt.contains("exports_files("), "root BUILD missing exports_files: {root_txt}");
    assert!(root_txt.contains("\"data/lookup.txt\""), "root BUILD missing shared data: {root_txt}");
    assert!(root_txt.contains("\"//lib_demo_table_pub/crates/api:__pkg__\""), "root BUILD missing api vis: {root_txt}");
    assert!(root_txt.contains("\"//lib_demo_table_pub/crates/helper:__pkg__\""), "root BUILD missing helper vis: {root_txt}");
    let api_section = &builds["lib_demo_table_pub/crates/api"];
    let helper_section = &builds["lib_demo_table_pub/crates/helper"];
    assert!(helper_section.contains("\"//lib_demo_table_pub:data/lookup.txt\""), "helper section missing shared data: {helper_section}");
    assert!(helper_section.contains("\"data/helper.csv\""), "helper section missing crate data: {helper_section}");
    assert!(api_section.contains("\"//lib_demo_table_pub:data/lookup.txt\""), "api section missing shared data: {api_section}");
    assert!(!api_section.contains("helper.csv"), "api section unexpectedly contains helper data: {api_section}");

    // Delete original source checkout completely, then replay strictly offline!
    let src_path = src.path.clone();
    drop(src);
    assert!(!src_path.exists());

    let stage_dir = consumer.path.join("stage");
    sync_locked(&lock_path, &pack_dir, Some(&stage_dir), false, Some(RATTLE_COMMIT), Some(BAZEL_VERSION), true).unwrap();
    let pkg_stage = stage_dir.join("packages/demo/table-lookup/0.1.0");
    assert_eq!(fs::read_to_string(pkg_stage.join("data/lookup.txt")).unwrap(), "alpha=1\nbeta=2\n");
    assert_eq!(fs::read_to_string(pkg_stage.join("crates/helper/data/helper.csv")).unwrap(), "k,v\na,1\n");
    assert!(pkg_stage.join("LICENSE-UNICODE").is_file());
    assert_eq!(fs::read_to_string(pkg_stage.join("NOTICE")).unwrap(), "Demo attribution notice.\n");
}

#[test]
fn data_and_notice_mutations_invalidate_locks_and_transitive_evidence() {
    let dir1 = TempDir::new("mut-base");
    write_table_ws(&dir1, "alpha=1\nbeta=2\n", "k,v\na,1\n", "Notice v1\n", true);
    let ws1 = load_workspace(&dir1.manifest()).unwrap();
    let pack_dir = dir1.path.join("pack");
    let lock_path = dir1.path.join("Shed.lock");
    let p1 = pack_workspace(&ws1, &[], &pack_dir, Some(&lock_path)).unwrap();

    let tc = base_toolchain();
    let ev1 = compute_transitive_evidence(&p1.lock, &tc, &BTreeMap::new()).unwrap();

    // 1. Modify shared package data/lookup.txt by 1 byte -> lock --check refuses + both crates invalidate.
    dir1.write("tbl/data/lookup.txt", "alpha=1\nbeta=3\n");
    assert!(lock_workspace(&ws1, &[], &pack_dir, &lock_path, true).is_err());
    let p_shared = pack_workspace(&ws1, &[], &dir1.path.join("pack-s"), None).unwrap();
    let ev_shared = compute_transitive_evidence(&p_shared.lock, &tc, &BTreeMap::new()).unwrap();
    for name in ["helper", "api"] {
        assert_ne!(
            p1.lock.packages[0].find_crate(name).unwrap().evidence_key_sha256,
            p_shared.lock.packages[0].find_crate(name).unwrap().evidence_key_sha256,
        );
        assert_ne!(
            ev1.find_crate("demo/table-lookup", name).unwrap().transitive_closure_sha256,
            ev_shared.find_crate("demo/table-lookup", name).unwrap().transitive_closure_sha256,
        );
    }

    // 2. Restore shared data; modify crate-owned helper.csv by 1 byte -> helper local key changes,
    //    api local key unchanged, api transitive closure & proof action key MUST invalidate!
    dir1.write("tbl/data/lookup.txt", "alpha=1\nbeta=2\n");
    dir1.write("tbl/crates/helper/data/helper.csv", "k,v\na,9\n");
    let p_helper = pack_workspace(&ws1, &[], &dir1.path.join("pack-h"), None).unwrap();
    let ev_helper = compute_transitive_evidence(&p_helper.lock, &tc, &BTreeMap::new()).unwrap();
    assert_ne!(
        p1.lock.packages[0].find_crate("helper").unwrap().evidence_key_sha256,
        p_helper.lock.packages[0].find_crate("helper").unwrap().evidence_key_sha256,
    );
    assert_eq!(
        p1.lock.packages[0].find_crate("api").unwrap().evidence_key_sha256,
        p_helper.lock.packages[0].find_crate("api").unwrap().evidence_key_sha256,
    );
    assert_ne!(
        ev1.find_crate("demo/table-lookup", "api").unwrap().transitive_closure_sha256,
        ev_helper.find_crate("demo/table-lookup", "api").unwrap().transitive_closure_sha256,
    );

    // 3. Missing declared data/lookup.txt -> pack refuses!
    fs::remove_file(dir1.path.join("tbl/data/lookup.txt")).unwrap();
    assert!(pack_workspace(&ws1, &[], &dir1.path.join("pack-missing"), None).is_err());

    // 4. Omitted LICENSE-UNICODE or altered NOTICE -> lock --check refuses!
    dir1.write("tbl/data/lookup.txt", "alpha=1\nbeta=2\n");
    dir1.write("tbl/crates/helper/data/helper.csv", "k,v\na,1\n");
    fs::remove_file(dir1.path.join("LICENSE-UNICODE")).unwrap();
    assert!(lock_workspace(&ws1, &[], &pack_dir, &lock_path, true).is_err());

    dir1.write("LICENSE-UNICODE", "Unicode License v3\n\nSynthetic notice fixture for Unicode-3.0 tests.\n");
    dir1.write("NOTICE", "Notice v2 altered\n");
    assert!(lock_workspace(&ws1, &[], &pack_dir, &lock_path, true).is_err());

    // 5. Tampered archive missing LICENSE-UNICODE -> sync --locked refuses!
    let arch_path = pack_dir.join(&p1.lock.packages[0].archive);
    let raw = fs::read(&arch_path).unwrap();
    let mut entries = parse_canonical_tar(&raw, &p1.lock.packages[0].archive).unwrap();
    entries.remove("LICENSE-UNICODE");
    let tampered = build_canonical_tar(&entries, &p1.lock.packages[0].archive).unwrap();
    fs::write(&arch_path, tampered).unwrap();
    assert!(sync_locked(&lock_path, &pack_dir, None, true, None, None, false).is_err());
}

#[test]
fn undeclared_data_directory_is_refused_in_v1_and_v2_and_publish_dry_run() {
    // v1 single-crate with undeclared data/table.txt must refuse (no silent omission!).
    let v1 = TempDir::new("v1-stray");
    v1.write("LICENSE-MIT", "MIT\n");
    v1.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    v1.write(
        "pkg/Shed.toml",
        "schema = 1\n\n[package]\nid = \"demo/v1\"\ncrate_name = \"demo_v1\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_v1\"\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n\n[dependencies]\n",
    );
    v1.write("pkg/src/lib.rt", "pub fn f() -> u64 { 1 }\n");
    v1.write("pkg/data/table.txt", "secret=table\n");
    write_lock(&v1, "pkg/CONTRACTS.lock", "demo_v1", 1);
    let ws_v1 = load_workspace(&v1.manifest()).unwrap();
    let err = pack_workspace(&ws_v1, &[], &v1.path.join("pack"), None).unwrap_err();
    assert!(err.to_string().contains("data/"), "unexpected error: {err}");
    assert!(publish_dry_run(&ws_v1, &[]).is_err());

    // schema = 2 single-crate with declared data/table.txt succeeds, and stray data/extra.txt refuses!
    let v2s = TempDir::new("v2-single");
    v2s.write("LICENSE-MIT", "MIT\n");
    v2s.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    v2s.write(
        "pkg/Shed.toml",
        "schema = 2\n\n[package]\nid = \"demo/v2s\"\ncrate_name = \"demo_v2s\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_v2s\"\ndata = [\"data/table.txt\"]\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n\n[dependencies]\n",
    );
    v2s.write("pkg/src/lib.rt", "pub fn f() -> u64 { 1 }\n");
    v2s.write("pkg/data/table.txt", "ok=1\n");
    write_lock(&v2s, "pkg/CONTRACTS.lock", "demo_v2s", 1);
    let ws_v2s = load_workspace(&v2s.manifest()).unwrap();
    let p_ok = pack_workspace(&ws_v2s, &[], &v2s.path.join("pack-ok"), None).unwrap();
    assert_eq!(p_ok.lock.schema, LOCK_SCHEMA_VERSION_V2);
    assert_eq!(p_ok.lock.packages[0].data_files.len(), 1);

    v2s.write("pkg/data/extra.txt", "stray=2\n");
    assert!(pack_workspace(&ws_v2s, &[], &v2s.path.join("pack-bad"), None).is_err());
    assert!(publish_dry_run(&ws_v2s, &[]).is_err());

    // Multi-crate schema = 2 with stray data/stray.txt refuses too.
    let mc = TempDir::new("v2-mc-stray");
    write_table_ws(&mc, "a=1\n", "k,v\n", "Notice\n", true);
    mc.write("tbl/data/stray.txt", "undeclared\n");
    let ws_mc = load_workspace(&mc.manifest()).unwrap();
    assert!(pack_workspace(&ws_mc, &[], &mc.path.join("pack"), None).is_err());
    assert!(publish_dry_run(&ws_mc, &[]).is_err());
}

#[test]
fn rejects_forbidden_code_scripts_escapes_symlinks_collisions_and_schema1_data() {
    let forbidden = [
        "data/mod.rs",
        "data/mod.rt",
        "data/spec.antt",
        "data/native.c",
        "data/native.cc",
        "data/native.cpp",
        "data/native.h",
        "data/native.hpp",
        "data/run.sh",
        "data/gen.py",
        "data/defs.bzl",
        "data/lib.so",
        "data/lib.a",
        "data/obj.o",
        "data/win.dll",
        "data/mac.dylib",
        "data/app.exe",
        "data/BUILD",
        "data/BUILD.bazel",
        "data/WORKSPACE",
        "data/MODULE.bazel",
        "data/Shed.toml",
        "data/CONTRACTS.lock",
        "LICENSE-MIT",
        "data/unknown.xyz",
        "../outside.txt",
        "/abs/table.txt",
        "./data/table.txt",
        "data\\win.txt",
    ];
    for bad in forbidden {
        let dir = TempDir::new("bad-data");
        dir.write("LICENSE-MIT", "MIT\n");
        dir.write(
            "Shed.toml",
            &format!(
                "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = false\nallow_package_axioms = false\nallow_package_unproved_modules = true\nallowed_kinds = [\"pure-rattle\"]\n"
            ),
        );
        dir.write(
            "pkg/Shed.toml",
            &format!(
                "schema = 2\n\n[package]\nid = \"demo/bad\"\ncrate_name = \"demo_bad\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_bad\"\ndata = [\"{}\"]\n\n[contracts]\nstatus = \"none\"\n\n[dependencies]\n",
                bad.replace('\\', "\\\\")
            ),
        );
        dir.write("pkg/src/lib.rt", "pub fn x() -> u64 { 1 }\n");
        assert!(load_workspace(&dir.manifest()).is_err(), "expected manifest rejection for data path '{bad}'");
    }

    // data on schema = 1 is rejected.
    let s1 = TempDir::new("s1-data");
    s1.write("LICENSE-MIT", "MIT\n");
    s1.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = false\nallow_package_axioms = false\nallow_package_unproved_modules = true\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    s1.write(
        "pkg/Shed.toml",
        "schema = 1\n\n[package]\nid = \"demo/s1\"\ncrate_name = \"demo_s1\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_s1\"\ndata = [\"data/table.txt\"]\n\n[contracts]\nstatus = \"none\"\n\n[dependencies]\n",
    );
    s1.write("pkg/src/lib.rt", "pub fn x() -> u64 { 1 }\n");
    s1.write("pkg/data/table.txt", "ok\n");
    assert!(load_workspace(&s1.manifest()).is_err());

    // Symlink data file is rejected.
    #[cfg(unix)]
    {
        let sym = TempDir::new("sym-data");
        sym.write("LICENSE-MIT", "MIT\n");
        sym.write("outside.txt", "escape\n");
        sym.write(
            "Shed.toml",
            &format!(
                "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = false\nallow_package_axioms = false\nallow_package_unproved_modules = true\nallowed_kinds = [\"pure-rattle\"]\n"
            ),
        );
        sym.write(
            "pkg/Shed.toml",
            "schema = 2\n\n[package]\nid = \"demo/sym\"\ncrate_name = \"demo_sym\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_sym\"\ndata = [\"data/link.txt\"]\n\n[contracts]\nstatus = \"none\"\n\n[dependencies]\n",
        );
        sym.write("pkg/src/lib.rt", "pub fn x() -> u64 { 1 }\n");
        fs::create_dir_all(sym.path.join("pkg/data")).unwrap();
        std::os::unix::fs::symlink(sym.path.join("outside.txt"), sym.path.join("pkg/data/link.txt")).unwrap();
        assert!(load_workspace(&sym.manifest()).is_err());
    }

    // Rust-dialect .rs source root returns explicit unsupported error (never renamed to .rt).
    let rd = TempDir::new("rust-dialect");
    rd.write("LICENSE-MIT", "MIT\n");
    rd.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"uni\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = false\nallow_package_axioms = false\nallow_package_unproved_modules = true\nallowed_kinds = [\"rust-dialect\"]\n"
        ),
    );
    rd.write(
        "uni/Shed.toml",
        "schema = 1\n\n[package]\nid = \"demo/uni\"\ncrate_name = \"demo_uni\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"rust-dialect\"\nsource_root = \"src/lib.rs\"\nbazel_target = \"//uni:demo_uni\"\n\n[contracts]\nstatus = \"none\"\n\n[dependencies]\n",
    );
    rd.write("uni/src/lib.rs", "pub fn f() -> u64 { 1 }\n");
    let ws_rd = load_workspace(&rd.manifest()).unwrap();
    let err = pack_workspace(&ws_rd, &[], &rd.path.join("pack"), None).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("unsupported rust-dialect") && msg.contains("never renamed to '.rt'"), "unexpected error: {msg}");
}

#[test]
fn lockfile_v2_rejects_tampered_data_files_and_v1_omits_data_fields() {
    let dir = TempDir::new("lock-tamper");
    write_table_ws(&dir, "a=1\n", "k,v\n", "Notice\n", true);
    let ws = load_workspace(&dir.manifest()).unwrap();
    let pack = pack_workspace(&ws, &[], &dir.path.join("pack"), Some(&dir.path.join("Shed.lock"))).unwrap();
    let lock_txt = render_source_lock_toml(&pack.lock).unwrap();
    assert!(lock_txt.contains("data_files"));
    assert!(parse_source_lock_toml(&lock_txt, "Shed.lock").is_ok());

    // Tamper bytes count in data_files -> rejected.
    let bad_bytes = lock_txt.replacen("bytes = 4", "bytes = 999", 1);
    assert!(parse_source_lock_toml(&bad_bytes, "Shed.lock").is_err());

    // Tamper data_files to empty array -> rejected.
    let empty_data = {
        let mut t: toml::Table = lock_txt.parse().unwrap();
        let pkg = t.get_mut("package").unwrap().as_array_mut().unwrap()[0].as_table_mut().unwrap();
        pkg.insert("data_files".to_string(), toml::Value::Array(vec![]));
        toml::to_string_pretty(&t).unwrap()
    };
    assert!(parse_source_lock_toml(&empty_data, "Shed.lock").is_err());

    // v1 package without data stays schema = 1 with zero data fields.
    let v1 = TempDir::new("v1-clean");
    v1.write("LICENSE-MIT", "MIT\n");
    v1.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = false\nallow_package_axioms = false\nallow_package_unproved_modules = true\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    v1.write(
        "pkg/Shed.toml",
        "schema = 1\n\n[package]\nid = \"demo/plain\"\ncrate_name = \"demo_plain\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_plain\"\n\n[contracts]\nstatus = \"none\"\n\n[dependencies]\n",
    );
    v1.write("pkg/src/lib.rt", "pub fn ok() -> u64 { 1 }\n");
    let ws1 = load_workspace(&v1.manifest()).unwrap();
    let p1 = pack_workspace(&ws1, &[], &v1.path.join("pack"), None).unwrap();
    assert_eq!(p1.lock.schema, LOCK_SCHEMA_VERSION);
    let rendered = render_source_lock_toml(&p1.lock).unwrap();
    assert!(!rendered.contains("data_files"));
    assert!(!rendered.contains("data = "));
}

fn write_single_v2_ws(dir: &TempDir, pkg_extra_toml: &str) {
    dir.write("LICENSE-MIT", "MIT\n");
    dir.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    dir.write(
        "pkg/Shed.toml",
        &format!(
            "schema = 2\n\n[package]\nid = \"demo/v2tables\"\ncrate_name = \"demo_v2tables\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_v2tables\"\n{pkg_extra_toml}\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n\n[dependencies]\n"
        ),
    );
    dir.write("pkg/src/lib.rt", "pub fn f() -> u64 { 1 }\n");
    write_lock(dir, "pkg/CONTRACTS.lock", "demo_v2tables", 1);
}

#[test]
fn non_data_directory_undeclared_siblings_nested_and_helper_are_refused() {
    // Undeclared sibling regression: single-crate schema = 2 with data = ["tables/a.txt"] + undeclared tables/b.txt
    //    -> BOTH pack and publish --dry-run must refuse!
    let d1 = TempDir::new("tables-sibling");
    write_single_v2_ws(&d1, "data = [\"tables/a.txt\"]");
    d1.write("pkg/tables/a.txt", "a=1\n");
    d1.write("pkg/tables/b.txt", "b=2\n");
    let ws1 = load_workspace(&d1.manifest()).unwrap();
    let err1 = pack_workspace(&ws1, &[], &d1.path.join("pack"), None).unwrap_err();
    assert!(
        err1.to_string().contains("tables/b.txt"),
        "expected error naming tables/b.txt, got: {err1}"
    );
    let pub_err1 = publish_dry_run(&ws1, &[]).unwrap_err();
    assert!(
        pub_err1.to_string().contains("tables/b.txt"),
        "expected publish --dry-run error naming tables/b.txt, got: {pub_err1}"
    );

    // 2. Nested undeclared sibling tables/nested/c.txt when data = ["tables/a.txt"].
    let d2 = TempDir::new("tables-nested");
    write_single_v2_ws(&d2, "data = [\"tables/a.txt\"]");
    d2.write("pkg/tables/a.txt", "a=1\n");
    d2.write("pkg/tables/nested/c.txt", "c=3\n");
    let ws2 = load_workspace(&d2.manifest()).unwrap();
    let err2 = pack_workspace(&ws2, &[], &d2.path.join("pack"), None).unwrap_err();
    assert!(
        err2.to_string().contains("tables/nested/c.txt"),
        "expected error naming tables/nested/c.txt, got: {err2}"
    );
    assert!(publish_dry_run(&ws2, &[]).is_err());

    // 3. Nested declared file data = ["tables/nested/a.txt"] + sibling tables/nested/other.txt
    //    and top-level sibling tables/top.txt -> BOTH refused!
    let d3 = TempDir::new("tables-nested-decl");
    write_single_v2_ws(&d3, "data = [\"tables/nested/a.txt\"]");
    d3.write("pkg/tables/nested/a.txt", "a=1\n");
    d3.write("pkg/tables/nested/other.txt", "o=2\n");
    let ws3 = load_workspace(&d3.manifest()).unwrap();
    assert!(pack_workspace(&ws3, &[], &d3.path.join("pack1"), None).is_err());
    assert!(publish_dry_run(&ws3, &[]).is_err());
    fs::remove_file(d3.path.join("pkg/tables/nested/other.txt")).unwrap();
    d3.write("pkg/tables/top.txt", "t=3\n");
    assert!(pack_workspace(&ws3, &[], &d3.path.join("pack2"), None).is_err());
    assert!(publish_dry_run(&ws3, &[]).is_err());

    // 4. Undeclared sibling in data/ (data = ["data/a.txt"] + data/b.txt) -> refused!
    let d4 = TempDir::new("data-sibling");
    write_single_v2_ws(&d4, "data = [\"data/a.txt\"]");
    d4.write("pkg/data/a.txt", "a=1\n");
    d4.write("pkg/data/b.txt", "b=2\n");
    let ws4 = load_workspace(&d4.manifest()).unwrap();
    let err4 = pack_workspace(&ws4, &[], &d4.path.join("pack"), None).unwrap_err();
    assert!(err4.to_string().contains("data/b.txt"), "got: {err4}");
    assert!(publish_dry_run(&ws4, &[]).is_err());

    // 5. Also refuse stray data/x.txt when declared data lives under tables/.
    let d5 = TempDir::new("tables-plus-stray-data");
    write_single_v2_ws(&d5, "data = [\"tables/a.txt\"]");
    d5.write("pkg/tables/a.txt", "a=1\n");
    d5.write("pkg/data/stray.txt", "s=1\n");
    let ws5 = load_workspace(&d5.manifest()).unwrap();
    let err5 = pack_workspace(&ws5, &[], &d5.path.join("pack"), None).unwrap_err();
    assert!(err5.to_string().contains("data/stray.txt"), "got: {err5}");
    assert!(publish_dry_run(&ws5, &[]).is_err());

    // 6. Helper-owned undeclared sibling in multi-crate package (crates/helper/tables/b.txt).
    let d6 = TempDir::new("helper-tables-sibling");
    d6.write("LICENSE-MIT", "MIT\n");
    d6.write("NOTICE", "Notice\n");
    d6.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"mc-ws\"\nmembers = [\"tbl\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    d6.write(
        "tbl/Shed.toml",
        r#"schema = 2

[package]
id = "demo/helper-tbl"
version = "0.1.0"
license = "MIT"
default_export = "api"

[[crates]]
name = "helper"
crate_name = "demo_helper_tbl_h"
export = "private"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//tbl/crates/helper:demo_helper_tbl_h"
data = ["crates/helper/tables/a.txt"]
contracts = { lock = "crates/helper/CONTRACTS.lock", status = "locked", items = 1 }

[[crates]]
name = "api"
crate_name = "demo_helper_tbl_a"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//tbl/crates/api:demo_helper_tbl_a"
deps = ["helper"]
contracts = { lock = "crates/api/CONTRACTS.lock", status = "locked", items = 1 }
"#,
    );
    d6.write("tbl/crates/helper/src/lib.rt", "pub fn h() -> u64 { 1 }\n");
    d6.write("tbl/crates/helper/tables/a.txt", "a=1\n");
    d6.write("tbl/crates/helper/tables/b.txt", "b=2\n");
    write_lock(&d6, "tbl/crates/helper/CONTRACTS.lock", "demo_helper_tbl_h", 1);
    d6.write("tbl/crates/api/src/lib.rt", "pub fn a() -> u64 { 2 }\n");
    write_lock(&d6, "tbl/crates/api/CONTRACTS.lock", "demo_helper_tbl_a", 1);
    let ws6 = load_workspace(&d6.manifest()).unwrap();
    let err6 = pack_workspace(&ws6, &[], &d6.path.join("pack"), None).unwrap_err();
    assert!(err6.to_string().contains("crates/helper/tables/b.txt"), "got: {err6}");
    assert!(publish_dry_run(&ws6, &[]).is_err());

    // 7. Symlink inside declared tables/ directory is refused!
    #[cfg(unix)]
    {
        let d7 = TempDir::new("tables-symlink");
        write_single_v2_ws(&d7, "data = [\"tables/a.txt\"]");
        d7.write("pkg/tables/a.txt", "a=1\n");
        d7.write("outside.txt", "outside\n");
        std::os::unix::fs::symlink(
            d7.path.join("outside.txt"),
            d7.path.join("pkg/tables/link.txt"),
        )
        .unwrap();
        let ws7 = load_workspace(&d7.manifest()).unwrap();
        assert!(pack_workspace(&ws7, &[], &d7.path.join("pack"), None).is_err());
        assert!(publish_dry_run(&ws7, &[]).is_err());
    }
}

#[test]
fn bare_root_and_reserved_dir_data_files_are_refused() {
    for bad in [
        "root.txt",
        "src/table.txt",
        "specs/table.txt",
        "lemmas/table.txt",
        "proofs/table.txt",
        "crates/helper/src/table.txt",
        "crates/helper/specs/table.txt",
        "crates/helper/lemmas/table.txt",
        "crates/helper/proofs/table.txt",
    ] {
        let dir = TempDir::new("bad-data-dir");
        write_single_v2_ws(&dir, &format!("data = [\"{bad}\"]"));
        dir.write(&format!("pkg/{bad}"), "x=1\n");
        let err = load_workspace(&dir.manifest()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("subdirectory") || msg.contains("reserved"),
            "unexpected error for '{bad}': {msg}"
        );
    }

    // v1 regular file named `data` (not a directory) refuses with accurate message.
    let v1f = TempDir::new("v1-data-file");
    v1f.write("LICENSE-MIT", "MIT\n");
    v1f.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"ws\"\nmembers = [\"pkg\"]\n\n[toolchain]\nrattle_commit = \"{RATTLE_COMMIT}\"\nbazel_version = \"{BAZEL_VERSION}\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n"
        ),
    );
    v1f.write(
        "pkg/Shed.toml",
        "schema = 1\n\n[package]\nid = \"demo/v1f\"\ncrate_name = \"demo_v1f\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//pkg:demo_v1f\"\n\n[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n\n[dependencies]\n",
    );
    v1f.write("pkg/src/lib.rt", "pub fn f() -> u64 { 1 }\n");
    v1f.write("pkg/data", "not-a-dir\n");
    write_lock(&v1f, "pkg/CONTRACTS.lock", "demo_v1f", 1);
    let ws_v1f = load_workspace(&v1f.manifest()).unwrap();
    let err = pack_workspace(&ws_v1f, &[], &v1f.path.join("pack"), None).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("file 'data'"), "expected accurate file message, got: {msg}");
    assert!(!msg.contains("directory 'data/'"), "misleading dir message: {msg}");
}

#[test]
fn explicit_exclusion_allows_sibling_missing_file_refuses_and_archive_round_trips() {
    // 1. Explicit exclusion of sibling file + scratch subdir allows pack and excludes them from tar.
    let src = TempDir::new("excl-ok");
    write_single_v2_ws(
        &src,
        "data = [\"tables/a.txt\"]\nexclude = [\"tables/b.txt\", \"tables/scratch\"]",
    );
    src.write("pkg/tables/a.txt", "alpha=42\n");
    src.write("pkg/tables/b.txt", "excluded-sibling\n");
    src.write("pkg/tables/scratch/notes.txt", "excluded-dir-note\n");
    let ws = load_workspace(&src.manifest()).unwrap();

    let consumer = TempDir::new("excl-consumer");
    let pack_dir = consumer.path.join("pack");
    let lock_path = consumer.path.join("Shed.lock");
    let packed = pack_workspace(&ws, &[], &pack_dir, Some(&lock_path)).unwrap();
    let arch_path = pack_dir.join(&packed.lock.packages[0].archive);
    let entries = parse_canonical_tar(&fs::read(&arch_path).unwrap(), &packed.lock.packages[0].archive).unwrap();
    assert!(entries.contains_key("tables/a.txt"));
    assert!(!entries.contains_key("tables/b.txt"));
    assert!(!entries.contains_key("tables/scratch/notes.txt"));
    let data_paths: Vec<&str> = packed.lock.packages[0].data_files.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(data_paths, vec!["tables/a.txt"]);

    // lock --check passes, then delete original source checkout and sync --locked offline!
    lock_workspace(&ws, &[], &pack_dir, &lock_path, true).unwrap();
    let src_path = src.path.clone();
    drop(src);
    assert!(!src_path.exists());

    let stage_dir = consumer.path.join("stage");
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
    let staged_pkg = stage_dir.join("packages/demo/v2tables/0.1.0");
    assert_eq!(fs::read_to_string(staged_pkg.join("tables/a.txt")).unwrap(), "alpha=42\n");
    assert!(!staged_pkg.join("tables/b.txt").exists());
    assert!(!staged_pkg.join("tables/scratch/notes.txt").exists());

    // 2. Missing declared file tables/missing.txt refuses pack and publish --dry-run.
    let miss = TempDir::new("tables-missing");
    write_single_v2_ws(&miss, "data = [\"tables/missing.txt\"]");
    let ws_miss = load_workspace(&miss.manifest()).unwrap();
    assert!(pack_workspace(&ws_miss, &[], &miss.path.join("pack"), None).is_err());
    assert!(publish_dry_run(&ws_miss, &[]).is_err());
}
