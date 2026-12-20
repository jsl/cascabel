use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use shed::manifest::load_workspace;
use shed::proved_gate::{
    normalize_workspace_to_sg1, run_proved_gate, run_proved_gate_with_timeout,
    verify_workspace_with_proved_gate, ExpectedGateCheck, NormalizedGateInput,
    ASSUMPTION_ALLOW_PACKAGE_AXIOMS, ASSUMPTION_RATTLE_STD, FOREIGN_RULE_FFI,
    MAX_GATE_STDERR_BYTES, MAX_GATE_STDOUT_BYTES, PROVED_MAX_CRATES, REASON_CANDIDATE_UNREVIEWED,
    REASON_FOREIGN_FFI, REASON_LOCKED_PREFLIGHT_ONLY, REASON_NO_CONTRACT_LOCK, REASON_RUST_DIALECT,
    UNPROVED_CANDIDATE_CONTRACT_LOCK, UNPROVED_NO_BAZEL_PROOF_RUN, UNPROVED_NO_CONTRACT_LOCK,
    UNPROVED_RUST_DIALECT,
};

fn make_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "shed_proved_gate_{}_{}_{}",
        label,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn write_stub_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    write_file(&p, body);
    let mut perms = fs::metadata(&p).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&p, perms).unwrap();
    p
}

fn build_single_crate_workspace(
    dir: &Path,
    pkg_id: &str,
    crate_name: &str,
    source_body: &str,
    kind: &str,
    rattle_std: bool,
    extra_manifest: &str,
    extra_ws_policy: &str,
    rattle_commit: &str,
    bazel_version: &str,
) {
    write_file(
        &dir.join("Shed.toml"),
        &format!(
            r#"schema = 2

[workspace]
members = ["pkg"]

[toolchain]
rattle_commit = "{rattle_commit}"
bazel_version = "{bazel_version}"

[policy]
allowed_kinds = ["pure-rattle", "rattle-binary", "rust-dialect", "foreign-ffi"]
require_contract_locks = false
{extra_ws_policy}"#
        ),
    );
    write_file(&dir.join("pkg/src/lib.rt"), source_body);
    write_file(
        &dir.join("pkg/Shed.toml"),
        &format!(
            r#"schema = 2

[package]
id = "{pkg_id}"
crate_name = "{crate_name}"
version = "0.1.0"
license = "MIT"
kind = "{kind}"
source_root = "src/lib.rt"
bazel_target = "//pkg:{crate_name}"
rattle_std = {rattle_std}
{extra_manifest}
[dependencies]
"#
        ),
    );
}

fn build_diamond_workspace(dir: &Path) {
    write_file(
        &dir.join("Shed.toml"),
        r#"schema = 2

[workspace]
members = ["base", "left", "right", "app"]

[toolchain]
rattle_commit = "3237c1496bb7566637d2bacf51c67d8c984d4e56"
bazel_version = "9.3.1"

[policy]
allowed_kinds = ["pure-rattle"]
require_contract_locks = false
"#,
    );

    for (pkg, crate_name, deps) in [
        ("base", "syn_base", ""),
        (
            "left",
            "syn_left",
            "\"org/base\" = { version = \"0.1.0\", source = \"workspace\" }\n",
        ),
        (
            "right",
            "syn_right",
            "\"org/base\" = { version = \"0.1.0\", source = \"workspace\" }\n",
        ),
        (
            "app",
            "syn_app",
            "\"org/left\" = { version = \"0.1.0\", source = \"workspace\" }\n\"org/right\" = { version = \"0.1.0\", source = \"workspace\" }\n",
        ),
    ] {
        let pdir = dir.join(pkg);
        write_file(&pdir.join("src/lib.rt"), "// synthetic\n");
        write_file(
            &pdir.join("Shed.toml"),
            &format!(
                r#"schema = 2

[package]
id = "org/{pkg}"
crate_name = "{crate_name}"
version = "0.1.0"
license = "MIT"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//{pkg}:{crate_name}"
rattle_std = false

[dependencies]
{deps}"#
            ),
        );
    }
}

/// Independent minimal raw declaration parsed directly from `Shed.toml` (never uses
/// `shed::graph::resolve_plan` or `shed::manifest::load_workspace`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RawDeclaredEdge {
    from_pkg: String,
    from_crate: String,
    to_pkg: String,
    has_explicit_export: bool,
    explicit_export: Option<String>,
}

#[derive(Debug, Default)]
struct RawWorkspaceDecls {
    roots: BTreeSet<String>,
    private_helpers: BTreeSet<String>,
    used_helpers: BTreeSet<String>,
    unused_helpers: BTreeSet<String>,
    local_edges: BTreeSet<(String, String)>,
    cross_edges: BTreeSet<RawDeclaredEdge>,
}

fn independent_parse_workspace_decls(ws_dir: &Path, members: &[&str], root_pkgs: &[&str]) -> RawWorkspaceDecls {
    let root_set: BTreeSet<&str> = root_pkgs.iter().copied().collect();
    let mut decls = RawWorkspaceDecls::default();
    let mut reachable: BTreeSet<String> = BTreeSet::new();
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut all_private: BTreeSet<String> = BTreeSet::new();

    for m in members {
        let text = fs::read_to_string(ws_dir.join(m).join("Shed.toml")).unwrap();
        let val: toml::Value = toml::from_str(&text).unwrap();
        let pkg_id = val["package"]["id"].as_str().unwrap().to_string();

        if let Some(crates_arr) = val.get("crates").and_then(|v| v.as_array()) {
            for ct in crates_arr {
                let name = ct["name"].as_str().unwrap();
                let cid = format!("{}#{}", pkg_id, name);
                let is_pub = ct["export"].as_str().unwrap() == "public";
                if root_set.contains(pkg_id.as_str()) && is_pub {
                    decls.roots.insert(cid.clone());
                    reachable.insert(cid.clone());
                }
                if !is_pub {
                    all_private.insert(cid.clone());
                }
                if let Some(deps) = ct.get("deps").and_then(|v| v.as_array()) {
                    for d in deps {
                        let dname = d.as_str().unwrap();
                        let dcid = format!("{}#{}", pkg_id, dname);
                        decls.local_edges.insert((cid.clone(), dcid.clone()));
                        adj.entry(cid.clone()).or_default().push(dcid);
                    }
                }
                if let Some(ext_deps) = ct.get("external_deps").and_then(|v| v.as_array()) {
                    for ed in ext_deps {
                        let raw = ed.as_str().unwrap();
                        let (to_pkg, explicit_export) = match raw.split_once('#') {
                            Some((p, e)) => (p.to_string(), Some(e.to_string())),
                            None => (raw.to_string(), None),
                        };
                        decls.cross_edges.insert(RawDeclaredEdge {
                            from_pkg: pkg_id.clone(),
                            from_crate: name.to_string(),
                            to_pkg,
                            has_explicit_export: explicit_export.is_some(),
                            explicit_export,
                        });
                    }
                }
            }
        } else {
            let cname = val["package"]["crate_name"].as_str().unwrap();
            let cid = format!("{}#{}", pkg_id, cname);
            if root_set.contains(pkg_id.as_str()) {
                decls.roots.insert(cid.clone());
                reachable.insert(cid.clone());
            }
            if let Some(deps) = val.get("dependencies").and_then(|v| v.as_table()) {
                for (dep_id, dep_val) in deps {
                    let exports = dep_val
                        .get("exports")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if exports.is_empty() {
                        decls.cross_edges.insert(RawDeclaredEdge {
                            from_pkg: pkg_id.clone(),
                            from_crate: cname.to_string(),
                            to_pkg: dep_id.clone(),
                            has_explicit_export: false,
                            explicit_export: None,
                        });
                    } else {
                        for ev in exports {
                            let e = ev.as_str().unwrap().to_string();
                            decls.cross_edges.insert(RawDeclaredEdge {
                                from_pkg: pkg_id.clone(),
                                from_crate: cname.to_string(),
                                to_pkg: dep_id.clone(),
                                has_explicit_export: true,
                                explicit_export: Some(e),
                            });
                        }
                    }
                }
            }
        }
    }

    // BFS reachability from roots across local AND resolved external edges.
    // For private-helper usage within the workspace, also follow default/explicit cross-package
    // targets declared in `Shed.toml` so `used_helpers` vs `unused_helpers` are computed
    // independently of `shed::graph::resolve_plan`.
    let mut pkg_defaults: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut pkg_publics: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for m in members {
        let text = fs::read_to_string(ws_dir.join(m).join("Shed.toml")).unwrap();
        let val: toml::Value = toml::from_str(&text).unwrap();
        let pkg_id = val["package"]["id"].as_str().unwrap().to_string();
        if let Some(crates_arr) = val.get("crates").and_then(|v| v.as_array()) {
            let def = val["package"]
                .get("default_export")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            pkg_defaults.insert(pkg_id.clone(), def);
            let pubs: Vec<String> = crates_arr
                .iter()
                .filter(|ct| ct["export"].as_str().unwrap() == "public")
                .map(|ct| ct["name"].as_str().unwrap().to_string())
                .collect();
            pkg_publics.insert(pkg_id, pubs);
        } else {
            let cname = val["package"]["crate_name"].as_str().unwrap().to_string();
            pkg_defaults.insert(pkg_id.clone(), None);
            pkg_publics.insert(pkg_id, vec![cname]);
        }
    }
    for edge in &decls.cross_edges {
        let from_cid = format!("{}#{}", edge.from_pkg, edge.from_crate);
        let chosen = if let Some(ref exp) = edge.explicit_export {
            Some(exp.clone())
        } else if let Some(pubs) = pkg_publics.get(&edge.to_pkg) {
            if pubs.len() == 1 {
                Some(pubs[0].clone())
            } else {
                pkg_defaults.get(&edge.to_pkg).and_then(|d| d.clone())
            }
        } else {
            None
        };
        if let Some(target_name) = chosen {
            adj.entry(from_cid)
                .or_default()
                .push(format!("{}#{}", edge.to_pkg, target_name));
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        let cur: Vec<String> = reachable.iter().cloned().collect();
        for node in cur {
            if let Some(nexts) = adj.get(&node) {
                for n in nexts {
                    if reachable.insert(n.clone()) {
                        changed = true;
                    }
                }
            }
        }
    }
    for priv_cid in all_private {
        if reachable.contains(&priv_cid) {
            decls.used_helpers.insert(priv_cid.clone());
        } else {
            decls.unused_helpers.insert(priv_cid.clone());
        }
        decls.private_helpers.insert(priv_cid);
    }
    decls
}

/// Parses an SG1 payload's `G`, `E`, and `C` sections back into raw structural observations.
#[derive(Debug, Default)]
struct ParsedSg1 {
    n_crates: usize,
    n_edges: usize,
    n_roots: usize,
    edges: BTreeSet<(usize, usize)>,
    roots: BTreeSet<usize>,
    export_checks: Vec<(u32, u32, u32, u32, bool, u32, u32)>,
    closure_edges: BTreeSet<(usize, usize)>,
    in_closure: Vec<bool>,
    reach_rank: Vec<u32>,
}

fn parse_sg1(payload: &str) -> ParsedSg1 {
    let tokens: Vec<&str> = payload.split_whitespace().collect();
    assert_eq!(tokens[0], "SG1");
    let mut p = 1usize;
    let mut out = ParsedSg1::default();
    while p < tokens.len() {
        match tokens[p] {
            "Z" => break,
            "G" => {
                let nc: usize = tokens[p + 1].parse().unwrap();
                let _np: usize = tokens[p + 2].parse().unwrap();
                let ne: usize = tokens[p + 3].parse().unwrap();
                let nr: usize = tokens[p + 4].parse().unwrap();
                let no: usize = tokens[p + 5].parse().unwrap();
                p += 6;
                out.n_crates = nc;
                out.n_edges = ne;
                out.n_roots = nr;
                p += nc * 3; // pkg, ver, pub
                for _ in 0..ne {
                    let a: usize = tokens[p].parse().unwrap();
                    let b: usize = tokens[p + 1].parse().unwrap();
                    out.edges.insert((a, b));
                    p += 2;
                }
                for _ in 0..nr {
                    out.roots.insert(tokens[p].parse().unwrap());
                    p += 1;
                }
                p += no;
            }
            "E" => {
                let nc: usize = tokens[p + 1].parse().unwrap();
                let cp: u32 = tokens[p + 2].parse().unwrap();
                let cv: u32 = tokens[p + 3].parse().unwrap();
                let tp: u32 = tokens[p + 4].parse().unwrap();
                let tv: u32 = tokens[p + 5].parse().unwrap();
                let has_req = tokens[p + 6] == "1";
                let req_exp: u32 = tokens[p + 7].parse().unwrap();
                let chosen: u32 = tokens[p + 8].parse().unwrap();
                p += 9 + nc * 6;
                out.export_checks
                    .push((cp, cv, tp, tv, has_req, req_exp, chosen));
            }
            "C" => {
                let _nc: usize = tokens[p + 1].parse().unwrap();
                let ne: usize = tokens[p + 2].parse().unwrap();
                let nr: usize = tokens[p + 3].parse().unwrap();
                let ni: usize = tokens[p + 4].parse().unwrap();
                let nk: usize = tokens[p + 5].parse().unwrap();
                p += 6;
                for _ in 0..ne {
                    let a: usize = tokens[p].parse().unwrap();
                    let b: usize = tokens[p + 1].parse().unwrap();
                    out.closure_edges.insert((a, b));
                    p += 2;
                }
                p += nr;
                out.in_closure = (0..ni).map(|i| tokens[p + i] == "1").collect();
                p += ni;
                out.reach_rank = (0..nk).map(|i| tokens[p + i].parse().unwrap()).collect();
                p += nk;
            }
            "P" => {
                let n: usize = tokens[p + 1].parse().unwrap();
                p += 2 + n * 5;
            }
            other => panic!("unexpected SG1 tag: {}", other),
        }
    }
    out
}

fn build_multi_crate_export_workspace(dir: &Path, default_export_line: &str, consumer_ext_dep: &str) {
    write_file(
        &dir.join("Shed.toml"),
        r#"schema = 2

[workspace]
members = ["libpkg", "app"]

[toolchain]
rattle_commit = "3237c1496bb7566637d2bacf51c67d8c984d4e56"
bazel_version = "9.3.1"

[policy]
allowed_kinds = ["pure-rattle"]
require_contract_locks = false
"#,
    );

    write_file(&dir.join("libpkg/alpha/src/lib.rt"), "// alpha\n");
    write_file(&dir.join("libpkg/beta/src/lib.rt"), "// beta\n");
    write_file(&dir.join("libpkg/used_helper/src/lib.rt"), "// used helper\n");
    write_file(&dir.join("libpkg/unused_helper/src/lib.rt"), "// unused helper\n");
    write_file(
        &dir.join("libpkg/Shed.toml"),
        &format!(
            r#"schema = 2

[package]
id = "org/libpkg"
version = "0.1.0"
license = "MIT"
{default_export_line}

[[crates]]
name = "alpha"
crate_name = "syn_alpha"
export = "public"
kind = "pure-rattle"
source_root = "alpha/src/lib.rt"
bazel_target = "//libpkg/alpha:syn_alpha"
deps = ["used_helper"]

[[crates]]
name = "beta"
crate_name = "syn_beta"
export = "public"
kind = "pure-rattle"
source_root = "beta/src/lib.rt"
bazel_target = "//libpkg/beta:syn_beta"

[[crates]]
name = "used_helper"
crate_name = "syn_used_helper"
export = "private"
kind = "pure-rattle"
source_root = "used_helper/src/lib.rt"
bazel_target = "//libpkg/used_helper:syn_used_helper"

[[crates]]
name = "unused_helper"
crate_name = "syn_unused_helper"
export = "private"
kind = "pure-rattle"
source_root = "unused_helper/src/lib.rt"
bazel_target = "//libpkg/unused_helper:syn_unused_helper"

[dependencies]
"#
        ),
    );

    write_file(&dir.join("app/src/lib.rt"), "// app\n");
    write_file(
        &dir.join("app/Shed.toml"),
        &format!(
            r#"schema = 2

[package]
id = "org/app"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "main"
crate_name = "syn_main"
export = "public"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//app:syn_main"
external_deps = ["{consumer_ext_dep}"]

[dependencies]
"org/libpkg" = {{ version = "0.1.0", source = "workspace" }}
"#
        ),
    );
}

#[test]
fn item4_strict_protocol_refuses_mock_3x_order_and_all_adversarial_stubs() {
    let dir = make_temp_dir("item4_stubs");
    build_single_crate_workspace(
        &dir,
        "org/single",
        "syn_single",
        "// single\n",
        "pure-rattle",
        true,
        "",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    let ws = load_workspace(&dir.join("Shed.toml")).unwrap();
    let norm = normalize_workspace_to_sg1(&ws, &["org/single".to_string()]).unwrap();
    assert_eq!(norm.expected_checks.len(), 3); // G, C, P
    let exp_policy = norm.policy_summary.as_ref().unwrap().expected_reply_line().unwrap();

    // Duplicate-line regression stub: 3× ORDER ACCEPT + VERDICT ACCEPT checks=3
    let mock_3x_order = write_stub_script(
        &dir,
        "mock_3x_order.sh",
        "#!/bin/sh\nprintf 'ORDER ACCEPT\\nORDER ACCEPT\\nORDER ACCEPT\\nVERDICT ACCEPT checks=3\\n'\nexit 0\n",
    );
    let err = run_proved_gate(&mock_3x_order, &norm).unwrap_err();
    assert!(
        err.to_string().contains("protocol mismatch at check 1"),
        "expected mismatch on duplicate ORDER ACCEPT, got: {}",
        err
    );

    // Reordered C / G / P
    let reordered = write_stub_script(
        &dir,
        "reordered.sh",
        &format!(
            "#!/bin/sh\nprintf 'CLOSURE ACCEPT\\nORDER ACCEPT\\n{}\\nVERDICT ACCEPT checks=3\\n'\nexit 0\n",
            exp_policy
        ),
    );
    assert!(run_proved_gate(&reordered, &norm).is_err());

    // Missing line (only G + C + verdict)
    let missing_line = write_stub_script(
        &dir,
        "missing.sh",
        "#!/bin/sh\nprintf 'ORDER ACCEPT\\nCLOSURE ACCEPT\\nVERDICT ACCEPT checks=2\\n'\nexit 0\n",
    );
    assert!(run_proved_gate(&missing_line, &norm).is_err());

    // Extra trailing line after verdict
    let extra_line = write_stub_script(
        &dir,
        "extra.sh",
        &format!(
            "#!/bin/sh\nprintf 'ORDER ACCEPT\\nCLOSURE ACCEPT\\n{}\\nVERDICT ACCEPT checks=3\\nEXTRA\\n'\nexit 0\n",
            exp_policy
        ),
    );
    assert!(run_proved_gate(&extra_line, &norm).is_err());

    // Wrong POLICY OK fields (tier, masks, entry_count, any_unknown, auto_approved=1)
    let wrong_policies = [
        ("tier", "POLICY OK Proved 1 9 0 1 0 0 0 1 0"),
        ("assumptions", "POLICY OK Listed 0 9 0 1 0 0 0 1 0"),
        ("unproved", "POLICY OK Listed 1 0 0 1 0 0 0 1 0"),
        ("foreign", "POLICY OK Listed 1 9 1 1 0 0 0 1 0"),
        ("reason", "POLICY OK Listed 1 9 0 0 0 0 0 1 0"),
        ("unknown_flag", "POLICY OK Listed 1 9 0 1 1 0 0 1 0"),
        ("entry_count", "POLICY OK Listed 1 9 0 1 0 0 0 2 0"),
        ("auto_approved", "POLICY OK Listed 1 9 0 1 0 0 0 1 1"),
    ];
    for (label, bad_pol) in wrong_policies {
        let stub = write_stub_script(
            &dir,
            &format!("bad_pol_{}.sh", label),
            &format!(
                "#!/bin/sh\nprintf 'ORDER ACCEPT\\nCLOSURE ACCEPT\\n{}\\nVERDICT ACCEPT checks=3\\n'\nexit 0\n",
                bad_pol
            ),
        );
        let err = run_proved_gate(&stub, &norm).unwrap_err();
        assert!(
            err.to_string().contains("protocol mismatch"),
            "case {}: unexpected err: {}",
            label,
            err
        );
    }

    // Truncated output (missing final newline)
    let truncated = write_stub_script(
        &dir,
        "truncated.sh",
        &format!(
            "#!/bin/sh\nprintf 'ORDER ACCEPT\\nCLOSURE ACCEPT\\n{}\\nVERDICT ACCEPT checks=3'\nexit 0\n",
            exp_policy
        ),
    );
    let err = run_proved_gate(&truncated, &norm).unwrap_err();
    assert!(err.to_string().contains("truncated"), "{}", err);

    // Blank line injection
    let blank_line = write_stub_script(
        &dir,
        "blank.sh",
        &format!(
            "#!/bin/sh\nprintf 'ORDER ACCEPT\\n\\nCLOSURE ACCEPT\\n{}\\nVERDICT ACCEPT checks=3\\n'\nexit 0\n",
            exp_policy
        ),
    );
    assert!(run_proved_gate(&blank_line, &norm).is_err());

    // Exact matching stub passes cleanly
    let valid = write_stub_script(
        &dir,
        "valid.sh",
        &format!(
            "#!/bin/sh\nprintf 'ORDER ACCEPT\\nCLOSURE ACCEPT\\n{}\\nVERDICT ACCEPT checks=3\\n'\nexit 0\n",
            exp_policy
        ),
    );
    let rep = run_proved_gate(&valid, &norm).unwrap();
    assert_eq!(rep.verdict, "ACCEPT");
    assert_eq!(rep.checks_run, 3);
    assert!(rep.preflight_only);
    assert!(!rep.locked_artifact_verified);
    assert!(!rep.signed);
    assert!(!rep.authorizes_publish);

    // Verify CLI path ALSO refuses the 3× ORDER ACCEPT stub.
    let shed_bin = env!("CARGO_BIN_EXE_shed");
    let out = Command::new(shed_bin)
        .args([
            "verify",
            "--manifest-path",
            dir.join("Shed.toml").to_str().unwrap(),
            "--root",
            "org/single",
            "--proved-gate",
            mock_3x_order.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "CLI erroneously accepted 3× ORDER ACCEPT stub");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("protocol mismatch at check 1"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn item4_bounds_stdout_stderr_and_timeout_with_clean_teardown() {
    let dir = make_temp_dir("item4_bounds");
    build_single_crate_workspace(
        &dir,
        "org/single",
        "syn_single",
        "// single\n",
        "pure-rattle",
        false,
        "",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    let ws = load_workspace(&dir.join("Shed.toml")).unwrap();
    let norm = normalize_workspace_to_sg1(&ws, &["org/single".to_string()]).unwrap();

    // Oversized stdout (> MAX_GATE_STDOUT_BYTES)
    let big_stdout = write_stub_script(
        &dir,
        "big_stdout.sh",
        &format!(
            "#!/bin/sh\nhead -c {} /dev/zero | tr '\\0' 'A'\nexit 0\n",
            MAX_GATE_STDOUT_BYTES + 1024
        ),
    );
    let err = run_proved_gate_with_timeout(&big_stdout, &norm, Duration::from_secs(5)).unwrap_err();
    assert!(err.to_string().contains("stdout exceeded maximum"), "{}", err);

    // Oversized stderr (> MAX_GATE_STDERR_BYTES)
    let big_stderr = write_stub_script(
        &dir,
        "big_stderr.sh",
        &format!(
            "#!/bin/sh\nhead -c {} /dev/zero | tr '\\0' 'E' >&2\nexit 0\n",
            MAX_GATE_STDERR_BYTES + 1024
        ),
    );
    let err = run_proved_gate_with_timeout(&big_stderr, &norm, Duration::from_secs(5)).unwrap_err();
    assert!(err.to_string().contains("stderr exceeded maximum"), "{}", err);

    // Hanging child process -> killed cleanly on timeout
    let pid_file = dir.join("hang.pid");
    let hang_stub = write_stub_script(
        &dir,
        "hang.sh",
        &format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n", pid_file.display()),
    );
    let err = run_proved_gate_with_timeout(&hang_stub, &norm, Duration::from_millis(200)).unwrap_err();
    assert!(err.to_string().contains("timed out"), "{}", err);
    if let Ok(pid_str) = fs::read_to_string(&pid_file) {
        let pid = pid_str.trim();
        let status = Command::new("kill").args(["-0", pid]).output().unwrap();
        assert!(!status.status.success(), "timed-out child pid {} is still alive", pid);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn item5a_binding_context_separates_identical_topologies_data_and_toolchain() {
    let dir_a = make_temp_dir("item5a_a");
    let dir_b = make_temp_dir("item5a_b");
    let dir_data1 = make_temp_dir("item5a_d1");
    let dir_data2 = make_temp_dir("item5a_d2");
    let dir_tc = make_temp_dir("item5a_tc");

    build_single_crate_workspace(
        &dir_a,
        "org/alpha",
        "syn_alpha",
        "// body alpha\n",
        "pure-rattle",
        true,
        "",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    build_single_crate_workspace(
        &dir_b,
        "org/beta",
        "syn_beta",
        "// body beta\n",
        "pure-rattle",
        true,
        "",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    build_single_crate_workspace(
        &dir_tc,
        "org/alpha",
        "syn_alpha",
        "// body alpha\n",
        "pure-rattle",
        true,
        "",
        "",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "9.3.1",
    );
    write_file(&dir_data1.join("pkg/data/tbl.txt"), "v1\n");
    write_file(&dir_data2.join("pkg/data/tbl.txt"), "v2\n");
    build_single_crate_workspace(
        &dir_data1,
        "org/alpha",
        "syn_alpha",
        "// body alpha\n",
        "pure-rattle",
        true,
        "data = [\"data/tbl.txt\"]\n",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    build_single_crate_workspace(
        &dir_data2,
        "org/alpha",
        "syn_alpha",
        "// body alpha\n",
        "pure-rattle",
        true,
        "data = [\"data/tbl.txt\"]\n",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );

    let ws_a = load_workspace(&dir_a.join("Shed.toml")).unwrap();
    let ws_b = load_workspace(&dir_b.join("Shed.toml")).unwrap();
    let ws_tc = load_workspace(&dir_tc.join("Shed.toml")).unwrap();
    let ws_d1 = load_workspace(&dir_data1.join("Shed.toml")).unwrap();
    let ws_d2 = load_workspace(&dir_data2.join("Shed.toml")).unwrap();

    let norm_a = normalize_workspace_to_sg1(&ws_a, &["org/alpha".to_string()]).unwrap();
    let norm_b = normalize_workspace_to_sg1(&ws_b, &["org/beta".to_string()]).unwrap();
    // Same single-crate topology shares payload_sha256.
    assert_eq!(norm_a.payload_sha256, norm_b.payload_sha256);

    let exp_pol = norm_a.policy_summary.as_ref().unwrap().expected_reply_line().unwrap();
    let stub = write_stub_script(
        &dir_a,
        "ok.sh",
        &format!(
            "#!/bin/sh\nprintf 'ORDER ACCEPT\\nCLOSURE ACCEPT\\n{}\\nVERDICT ACCEPT checks=3\\n'\nexit 0\n",
            exp_pol
        ),
    );
    let (_, rep_a) = verify_workspace_with_proved_gate(&ws_a, &["org/alpha".to_string()], &stub).unwrap();
    let (_, rep_b) = verify_workspace_with_proved_gate(&ws_b, &["org/beta".to_string()], &stub).unwrap();
    let (_, rep_tc) = verify_workspace_with_proved_gate(&ws_tc, &["org/alpha".to_string()], &stub).unwrap();
    let (_, rep_d1) = verify_workspace_with_proved_gate(&ws_d1, &["org/alpha".to_string()], &stub).unwrap();
    let (_, rep_d2) = verify_workspace_with_proved_gate(&ws_d2, &["org/alpha".to_string()], &stub).unwrap();

    let d_a = rep_a.reusable_input_digest.as_ref().unwrap();
    let d_b = rep_b.reusable_input_digest.as_ref().unwrap();
    let d_tc = rep_tc.reusable_input_digest.as_ref().unwrap();
    let d_1 = rep_d1.reusable_input_digest.as_ref().unwrap();
    let d_2 = rep_d2.reusable_input_digest.as_ref().unwrap();

    assert_ne!(d_a, d_b, "distinct packages must have distinct reusable_input_digest");
    assert_ne!(d_a, d_tc, "toolchain change must change reusable_input_digest");
    assert_ne!(d_1, d_2, "static data change must change reusable_input_digest");
    assert_ne!(
        rep_d1.binding_context.as_ref().unwrap().static_data_sha256,
        rep_d2.binding_context.as_ref().unwrap().static_data_sha256
    );
    assert!(rep_a.preflight_only);
    assert!(!rep_a.locked_artifact_verified);
    assert!(rep_a.binding_context.as_ref().unwrap().lock_sha256.is_none());
    assert_eq!(rep_a.check_counts.executed_tags(), vec!["G", "C", "P"]);
    assert_eq!(rep_a.check_counts.export, 0);

    for d in [dir_a, dir_b, dir_data1, dir_data2, dir_tc] {
        let _ = fs::remove_dir_all(&d);
    }
}

#[test]
fn item5b_export_intent_default_ambiguity_and_independent_cli_control() {
    // 1. Implicit edge with unique default_export = "alpha" -> has_requested_export=false.
    let dir_def_a = make_temp_dir("item5b_def_a");
    build_multi_crate_export_workspace(&dir_def_a, "default_export = \"alpha\"", "org/libpkg");
    let ws_a = load_workspace(&dir_def_a.join("Shed.toml")).unwrap();
    let norm_a = normalize_workspace_to_sg1(&ws_a, &["org/app".to_string()]).unwrap();
    let parsed_a = parse_sg1(&norm_a.payload);
    let raw_a = independent_parse_workspace_decls(&dir_def_a, &["libpkg", "app"], &["org/app"]);

    assert_eq!(raw_a.roots, BTreeSet::from(["org/app#main".to_string()]));
    assert_eq!(raw_a.private_helpers.len(), 2);
    assert_eq!(raw_a.used_helpers, BTreeSet::from(["org/libpkg#used_helper".to_string()]));
    assert_eq!(raw_a.unused_helpers, BTreeSet::from(["org/libpkg#unused_helper".to_string()]));
    assert_eq!(raw_a.local_edges, BTreeSet::from([("org/libpkg#alpha".to_string(), "org/libpkg#used_helper".to_string())]));
    assert_eq!(raw_a.cross_edges.len(), 1);
    assert_eq!(parsed_a.export_checks.len(), 1);
    assert!(!parsed_a.export_checks[0].4, "implicit declaration must emit has_requested_export=false");
    assert_eq!(norm_a.check_counts.executed_tags(), vec!["G", "E", "C", "P"]);

    // Exact set equality between independent raw declarations and emitted SG1 payload.
    let plan_a = shed::graph::build_plan(&ws_a, &["org/app".to_string()]).unwrap();
    let idx_to_id_a: Vec<String> = plan_a.crates.iter().map(|c| c.canonical_id()).collect();
    let sg1_roots_a: BTreeSet<String> = parsed_a.roots.iter().map(|&i| idx_to_id_a[i].clone()).collect();
    assert_eq!(sg1_roots_a, raw_a.roots);
    let sg1_local_a: BTreeSet<(String, String)> = parsed_a
        .edges
        .iter()
        .filter(|&&(u, v)| plan_a.crates[u].package_id == plan_a.crates[v].package_id)
        .map(|&(u, v)| (idx_to_id_a[u].clone(), idx_to_id_a[v].clone()))
        .collect();
    assert_eq!(sg1_local_a, raw_a.local_edges);
    let sg1_used_a: BTreeSet<String> = parsed_a
        .in_closure
        .iter()
        .enumerate()
        .filter(|&(i, &b)| b && plan_a.crates[i].export == shed::manifest::CrateExportPolicy::Private)
        .map(|(i, _)| idx_to_id_a[i].clone())
        .collect();
    let sg1_unused_a: BTreeSet<String> = parsed_a
        .in_closure
        .iter()
        .enumerate()
        .filter(|&(i, &b)| !b && plan_a.crates[i].export == shed::manifest::CrateExportPolicy::Private)
        .map(|(i, _)| idx_to_id_a[i].clone())
        .collect();
    assert_eq!(sg1_used_a, raw_a.used_helpers);
    assert_eq!(sg1_unused_a, raw_a.unused_helpers);
    let sg1_cross_a: BTreeSet<(String, String, bool, Option<String>)> = plan_a
        .crates
        .iter()
        .flat_map(|c| {
            c.external_deps.iter().map(|ext| {
                let (to_pkg, _) = ext.split_once('#').unwrap();
                (c.package_id.clone(), c.name.clone(), to_pkg.to_string())
            })
        })
        .zip(parsed_a.export_checks.iter())
        .map(|((from_pkg, from_crate, to_pkg), ec)| {
            let chosen_name = if ec.4 {
                Some(plan_a.crates[ec.6 as usize].name.clone())
            } else {
                None
            };
            (format!("{}#{}", from_pkg, from_crate), to_pkg, ec.4, chosen_name)
        })
        .collect();
    let raw_cross_a: BTreeSet<(String, String, bool, Option<String>)> = raw_a
        .cross_edges
        .iter()
        .map(|e| (format!("{}#{}", e.from_pkg, e.from_crate), e.to_pkg.clone(), e.has_explicit_export, e.explicit_export.clone()))
        .collect();
    assert_eq!(sg1_cross_a, raw_cross_a);

    // 2. Changing default_export to "beta" changes the target choice & payload digest.
    let dir_def_b = make_temp_dir("item5b_def_b");
    build_multi_crate_export_workspace(&dir_def_b, "default_export = \"beta\"", "org/libpkg");
    let ws_b = load_workspace(&dir_def_b.join("Shed.toml")).unwrap();
    let norm_b = normalize_workspace_to_sg1(&ws_b, &["org/app".to_string()]).unwrap();
    let parsed_b = parse_sg1(&norm_b.payload);
    let raw_b = independent_parse_workspace_decls(&dir_def_b, &["libpkg", "app"], &["org/app"]);
    let plan_b = shed::graph::build_plan(&ws_b, &["org/app".to_string()]).unwrap();
    let idx_to_id_b: Vec<String> = plan_b.crates.iter().map(|c| c.canonical_id()).collect();
    assert_ne!(norm_a.payload_sha256, norm_b.payload_sha256);
    assert!(!parsed_b.export_checks[0].4, "implicit declaration must remain implicit");
    // beta has no helper dep, so BOTH private helpers are unused.
    assert!(raw_b.used_helpers.is_empty());
    assert_eq!(
        raw_b.unused_helpers,
        BTreeSet::from([
            "org/libpkg#used_helper".to_string(),
            "org/libpkg#unused_helper".to_string()
        ])
    );
    let sg1_in_closure_b: BTreeSet<String> = parsed_b
        .in_closure
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b)
        .map(|(i, _)| idx_to_id_b[i].clone())
        .collect();
    assert_eq!(
        sg1_in_closure_b,
        BTreeSet::from(["org/app#main".to_string(), "org/libpkg#beta".to_string()])
    );

    // 3. Explicit selection ("org/libpkg#beta") emits has_requested_export=true even without default_export.
    let dir_exp = make_temp_dir("item5b_explicit");
    build_multi_crate_export_workspace(&dir_exp, "", "org/libpkg#beta");
    let ws_exp = load_workspace(&dir_exp.join("Shed.toml")).unwrap();
    let norm_exp = normalize_workspace_to_sg1(&ws_exp, &["org/app".to_string()]).unwrap();
    let parsed_exp = parse_sg1(&norm_exp.payload);
    let raw_exp = independent_parse_workspace_decls(&dir_exp, &["libpkg", "app"], &["org/app"]);
    let plan_exp = shed::graph::build_plan(&ws_exp, &["org/app".to_string()]).unwrap();
    assert!(parsed_exp.export_checks[0].4, "explicit declaration must emit has_requested_export=true");
    assert_eq!(plan_exp.crates[parsed_exp.export_checks[0].6 as usize].canonical_id(), "org/libpkg#beta");
    assert_eq!(raw_exp.cross_edges.iter().next().unwrap().explicit_export.as_deref(), Some("beta"));

    // 4. Implicit selection with NO default_export is refused as AmbiguousPackageExport.
    let dir_nodef = make_temp_dir("item5b_nodef");
    build_multi_crate_export_workspace(&dir_nodef, "", "org/libpkg");
    let ws_nodef = load_workspace(&dir_nodef.join("Shed.toml")).unwrap();
    let err = normalize_workspace_to_sg1(&ws_nodef, &["org/app".to_string()]).unwrap_err();
    assert!(
        err.to_string().contains("ambiguous"),
        "expected AmbiguousPackageExport, got: {}",
        err
    );

    // 5. Real gate binary checks on all export ambiguity mutations when SHED_PROVED_GATE_BIN is set.
    if let Ok(bin) = std::env::var("SHED_PROVED_GATE_BIN") {
        let gate_path = Path::new(&bin);
        let (_, rep_a) = verify_workspace_with_proved_gate(&ws_a, &["org/app".to_string()], gate_path).unwrap();
        let (_, rep_b) = verify_workspace_with_proved_gate(&ws_b, &["org/app".to_string()], gate_path).unwrap();
        let (_, rep_exp) = verify_workspace_with_proved_gate(&ws_exp, &["org/app".to_string()], gate_path).unwrap();
        assert_eq!(rep_a.verdict, "ACCEPT");
        assert_eq!(rep_b.verdict, "ACCEPT");
        assert_eq!(rep_exp.verdict, "ACCEPT");

        // Helper: mutate crate record lines ONLY inside `E` section(s).
        let mutate_e_records = |payload: &str, mut f: Box<dyn FnMut(&mut Vec<&str>) -> String>| -> String {
            let mut out = Vec::new();
            let mut rem = 0usize;
            for line in payload.lines() {
                if let Some(rest) = line.strip_prefix("E ") {
                    let cols: Vec<&str> = rest.split_whitespace().collect();
                    rem = cols[0].parse().unwrap();
                    out.push(line.to_string());
                    continue;
                }
                if rem > 0 {
                    rem -= 1;
                    let mut cols: Vec<&str> = line.split_whitespace().collect();
                    out.push(f(&mut cols));
                    continue;
                }
                out.push(line.to_string());
            }
            out.join("\n") + "\n"
        };

        // Zero defaults in SG1 E table -> NoDefaultExport
        let norm_mut_nodef = NormalizedGateInput {
            payload: mutate_e_records(
                &norm_a.payload,
                Box::new(|cols| {
                    if cols.len() == 6 && cols[4] == "1" {
                        format!("{} {} {} {} 0 {}", cols[0], cols[1], cols[2], cols[3], cols[5])
                    } else {
                        cols.join(" ")
                    }
                }),
            ),
            ..norm_a.clone()
        };
        let err = run_proved_gate(gate_path, &norm_mut_nodef).unwrap_err();
        assert!(err.to_string().contains("NoDefaultExport"), "{}", err);

        // Multiple defaults in SG1 E table -> AmbiguousExport
        let norm_mut_ambig = NormalizedGateInput {
            payload: mutate_e_records(
                &norm_a.payload,
                Box::new(|cols| {
                    if cols.len() == 6 && cols[3] == "1" {
                        format!("{} {} {} 1 1 {}", cols[0], cols[1], cols[2], cols[5])
                    } else {
                        cols.join(" ")
                    }
                }),
            ),
            ..norm_a.clone()
        };
        let err = run_proved_gate(gate_path, &norm_mut_ambig).unwrap_err();
        assert!(err.to_string().contains("AmbiguousExport"), "{}", err);

        // Mutated implicit target choice (chose beta instead of default alpha) -> ChosenMismatch
        let mut lines_mismatch: Vec<String> = norm_a.payload.lines().map(|l| l.to_string()).collect();
        let beta_pos = lines_mismatch
            .iter()
            .skip_while(|l| !l.starts_with("E "))
            .skip(1)
            .take(parsed_a.n_crates)
            .position(|l| {
                let cols: Vec<&str> = l.split_whitespace().collect();
                cols.len() == 6 && cols[3] == "1" && cols[4] == "0"
            })
            .expect("expected non-default public export beta");
        for l in &mut lines_mismatch {
            if l.starts_with("E ") {
                let mut cols: Vec<&str> = l.split_whitespace().collect();
                let beta_str = beta_pos.to_string();
                cols[8] = &beta_str;
                *l = cols.join(" ");
                break;
            }
        }
        let norm_mut_mismatch = NormalizedGateInput {
            payload: lines_mismatch.join("\n") + "\n",
            ..norm_a.clone()
        };
        let err = run_proved_gate(gate_path, &norm_mut_mismatch).unwrap_err();
        assert!(err.to_string().contains("ChosenMismatch"), "{}", err);

        // CLI path end-to-end JSON check on multi-crate workspace
        let shed_bin = env!("CARGO_BIN_EXE_shed");
        let out = Command::new(shed_bin)
            .args([
                "verify",
                "--manifest-path",
                dir_def_a.join("Shed.toml").to_str().unwrap(),
                "--root",
                "org/app",
                "--proved-gate",
                &bin,
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
        let json = String::from_utf8(out.stdout).unwrap();
        assert!(json.contains("\"verdict\":\"ACCEPT\""), "{}", json);
        assert!(json.contains("\"checks_executed\":[\"G\",\"E\",\"C\",\"P\"]"), "{}", json);
        assert!(json.contains("\"checks_standalone\":[\"R\",\"V\"]"), "{}", json);
        assert!(json.contains("\"preflight_only\":true"), "{}", json);
        assert!(json.contains("\"locked_artifact_verified\":false"), "{}", json);
        assert!(json.contains("\"signed\":false"), "{}", json);
        assert!(json.contains("\"authorizes_publish\":false"), "{}", json);
    }

    for d in [dir_def_a, dir_def_b, dir_exp, dir_nodef] {
        let _ = fs::remove_dir_all(&d);
    }
}

#[test]
fn item5b_independent_diamond_declaration_control_and_dropped_edge_refusal() {
    let dir = make_temp_dir("item5b_diamond");
    build_diamond_workspace(&dir);
    let ws = load_workspace(&dir.join("Shed.toml")).unwrap();
    let norm = normalize_workspace_to_sg1(&ws, &["org/app".to_string()]).unwrap();
    let raw = independent_parse_workspace_decls(&dir, &["base", "left", "right", "app"], &["org/app"]);
    let parsed = parse_sg1(&norm.payload);

    // Exact set equality between independent raw declarations and SG1 diamond payload.
    let plan = shed::graph::build_plan(&ws, &["org/app".to_string()]).unwrap();
    let idx_to_id: Vec<String> = plan.crates.iter().map(|c| c.canonical_id()).collect();
    let sg1_roots: BTreeSet<String> = parsed.roots.iter().map(|&i| idx_to_id[i].clone()).collect();
    assert_eq!(sg1_roots, raw.roots);
    assert_eq!(raw.cross_edges.len(), 4);
    assert_eq!(parsed.n_crates, 4);
    assert_eq!(parsed.n_edges, 4);
    assert_eq!(parsed.export_checks.len(), 4);
    assert!(parsed.export_checks.iter().all(|e| !e.4), "diamond deps are unqualified/implicit");
    assert!(parsed.in_closure.iter().all(|&b| b));

    let raw_edge_set: BTreeSet<(String, String)> = raw
        .cross_edges
        .iter()
        .map(|e| (e.from_pkg.clone(), e.to_pkg.clone()))
        .collect();
    let sg1_pkg_edges: BTreeSet<(String, String)> = parsed
        .edges
        .iter()
        .map(|&(u, v)| (plan.crates[u].package_id.clone(), plan.crates[v].package_id.clone()))
        .collect();
    assert_eq!(sg1_pkg_edges, raw_edge_set);

    // Drop the exact real edge (`org/right` -> `org/base`) from `C` and verify independent
    // declaration diff names that exact edge.
    let right_idx = plan.crates.iter().position(|c| c.package_id == "org/right").unwrap();
    let base_idx = plan.crates.iter().position(|c| c.package_id == "org/base").unwrap();
    let mut dropped_c_lines: Vec<String> = Vec::new();
    let mut in_c = false;
    let mut c_line_idx = 0usize;
    for line in norm.payload.lines() {
        if line.starts_with("C ") {
            in_c = true;
            c_line_idx = 0;
            let mut cols: Vec<&str> = line.split_whitespace().collect();
            cols[2] = "3";
            dropped_c_lines.push(cols.join(" "));
            continue;
        }
        if in_c {
            c_line_idx += 1;
            if c_line_idx == 1 {
                let cols: Vec<&str> = line.split_whitespace().collect();
                let mut kept = Vec::new();
                for pair in cols.chunks_exact(2) {
                    let u: usize = pair[0].parse().unwrap();
                    let v: usize = pair[1].parse().unwrap();
                    if !(u == right_idx && v == base_idx) {
                        kept.push(pair[0]);
                        kept.push(pair[1]);
                    }
                }
                dropped_c_lines.push(kept.join(" "));
                continue;
            }
            if line.starts_with("P ") {
                in_c = false;
            }
        }
        dropped_c_lines.push(line.to_string());
    }
    let dropped_payload = dropped_c_lines.join("\n") + "\n";
    let parsed_drop = parse_sg1(&dropped_payload);
    let dropped_pkg_edges: BTreeSet<(String, String)> = parsed_drop
        .closure_edges
        .iter()
        .map(|&(u, v)| (plan.crates[u].package_id.clone(), plan.crates[v].package_id.clone()))
        .collect();
    let missing_edges: Vec<_> = raw_edge_set.difference(&dropped_pkg_edges).collect();
    assert_eq!(
        missing_edges,
        vec![&("org/right".to_string(), "org/base".to_string())],
        "independent declaration diff must name exact dropped edge"
    );

    if let Ok(bin) = std::env::var("SHED_PROVED_GATE_BIN") {
        let gate_path = Path::new(&bin);
        // Valid diamond passes through actual CLI path.
        let shed_bin = env!("CARGO_BIN_EXE_shed");
        let out = Command::new(shed_bin)
            .args([
                "verify",
                "--manifest-path",
                dir.join("Shed.toml").to_str().unwrap(),
                "--root",
                "org/app",
                "--proved-gate",
                &bin,
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
        let json = String::from_utf8(out.stdout).unwrap();
        assert!(json.contains("\"checks_run\":7"), "{}", json);

        // Dropping both edges to `base` in `C` while keeping `base` in closure -> MissingWitness.
        let mut lines_missing_witness: Vec<String> = Vec::new();
        let mut mw_c = false;
        let mut mw_off = 0usize;
        for line in norm.payload.lines() {
            if line.starts_with("C ") {
                mw_c = true;
                mw_off = 0;
                let mut cols: Vec<&str> = line.split_whitespace().collect();
                cols[2] = "2";
                lines_missing_witness.push(cols.join(" "));
                continue;
            }
            if mw_c {
                mw_off += 1;
                if mw_off == 1 {
                    let cols: Vec<&str> = line.split_whitespace().collect();
                    let mut kept = Vec::new();
                    for pair in cols.chunks_exact(2) {
                        let v: usize = pair[1].parse().unwrap();
                        if v != base_idx {
                            kept.push(pair[0]);
                            kept.push(pair[1]);
                        }
                    }
                    lines_missing_witness.push(kept.join(" "));
                    continue;
                }
                if line.starts_with("P ") {
                    mw_c = false;
                }
            }
            lines_missing_witness.push(line.to_string());
        }
        let norm_mw = NormalizedGateInput {
            payload: lines_missing_witness.join("\n") + "\n",
            ..norm.clone()
        };
        let err = run_proved_gate(gate_path, &norm_mw).unwrap_err();
        assert!(err.to_string().contains("MissingWitness"), "{}", err);

        // Mutate C witness to drop `base` (in_closure=0) -> gate refuses with MissingTransitiveDep.
        let mut lines_bad_c: Vec<String> = Vec::new();
        let mut seen_c = false;
        let mut c_offset = 0usize;
        for line in norm.payload.lines() {
            if line.starts_with("C ") {
                seen_c = true;
                c_offset = 0;
                lines_bad_c.push(line.to_string());
                continue;
            }
            if seen_c {
                c_offset += 1;
                if c_offset == 3 {
                    // in_closure flags line — flip first flag from 1 to 0.
                    let mut cols: Vec<&str> = line.split_whitespace().collect();
                    cols[0] = "0";
                    lines_bad_c.push(cols.join(" "));
                    continue;
                }
                if line.starts_with("P ") {
                    seen_c = false;
                }
            }
            lines_bad_c.push(line.to_string());
        }
        let norm_bad_c = NormalizedGateInput {
            payload: lines_bad_c.join("\n") + "\n",
            ..norm.clone()
        };
        let err = run_proved_gate(gate_path, &norm_bad_c).unwrap_err();
        assert!(err.to_string().contains("MissingTransitiveDep"), "{}", err);

        // Mutate G to drop one edge and invert order -> gate refuses with OrderViolation.
        let mut lines_bad_g: Vec<String> = Vec::new();
        let mut in_g = false;
        let mut g_offset = 0usize;
        for line in norm.payload.lines() {
            if line.starts_with("G ") {
                in_g = true;
                g_offset = 0;
                lines_bad_g.push(line.to_string());
                continue;
            }
            if in_g {
                g_offset += 1;
                if g_offset == 6 {
                    // Reverse order line so dependent comes before dependency.
                    let cols: Vec<&str> = line.split_whitespace().rev().collect();
                    lines_bad_g.push(cols.join(" "));
                    in_g = false;
                    continue;
                }
            }
            lines_bad_g.push(line.to_string());
        }
        let norm_bad_g = NormalizedGateInput {
            payload: lines_bad_g.join("\n") + "\n",
            ..norm.clone()
        };
        let err = run_proved_gate(gate_path, &norm_bad_g).unwrap_err();
        assert!(err.to_string().contains("OrderViolation"), "{}", err);

        // Drop an entire `E` section -> protocol mismatch / check count refusal!
        let mut lines_no_e: Vec<String> = Vec::new();
        let mut skip = 0usize;
        let mut dropped_one = false;
        for line in norm.payload.lines() {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if !dropped_one && line.starts_with("E ") {
                dropped_one = true;
                skip = 4; // 4 crate records in diamond
                continue;
            }
            lines_no_e.push(line.to_string());
        }
        let norm_no_e = NormalizedGateInput {
            payload: lines_no_e.join("\n") + "\n",
            ..norm.clone()
        };
        let err = run_proved_gate(gate_path, &norm_no_e).unwrap_err();
        assert!(err.to_string().contains("line count mismatch"), "{}", err);

        // Flip `base`'s export visibility bit to 0 (private) inside `E` sections:
        // - For implicit (unqualified) edges, sole public export disappearing -> MissingExport.
        // - For explicit request targeting the private export -> PrivateExportRefused.
        let mut lines_priv: Vec<String> = Vec::new();
        let mut rem_priv = 0usize;
        for l in norm.payload.lines() {
            if let Some(rest) = l.strip_prefix("E ") {
                let cols: Vec<&str> = rest.split_whitespace().collect();
                rem_priv = cols[0].parse().unwrap();
                lines_priv.push(l.to_string());
                continue;
            }
            if rem_priv > 0 {
                rem_priv -= 1;
                let cols: Vec<&str> = l.split_whitespace().collect();
                if cols.len() == 6 && cols[0] == "1" && cols[3] == "1" && cols[4] == "0" {
                    lines_priv.push(format!("{} {} {} 0 {} {}", cols[0], cols[1], cols[2], cols[4], cols[5]));
                    continue;
                }
            }
            lines_priv.push(l.to_string());
        }
        let norm_priv_implicit = NormalizedGateInput {
            payload: lines_priv.join("\n") + "\n",
            ..norm.clone()
        };
        let err = run_proved_gate(gate_path, &norm_priv_implicit).unwrap_err();
        assert!(err.to_string().contains("MissingExport"), "{}", err);

        // Now flip the same `E` check to explicit (`has_req = 1`, `req_exp = <base export id>`).
        let mut lines_priv_exp: Vec<String> = Vec::new();
        let mut e_base_exp_id = String::new();
        let mut rem_scan = 0usize;
        for l in &lines_priv {
            if let Some(rest) = l.strip_prefix("E ") {
                let cols: Vec<&str> = rest.split_whitespace().collect();
                rem_scan = cols[0].parse().unwrap();
                continue;
            }
            if rem_scan > 0 {
                rem_scan -= 1;
                let cols: Vec<&str> = l.split_whitespace().collect();
                if cols.len() == 6 && cols[0] == "1" && cols[3] == "0" {
                    e_base_exp_id = cols[2].to_string();
                    break;
                }
            }
        }
        assert!(!e_base_exp_id.is_empty());
        for l in &lines_priv {
            if l.starts_with("E ") {
                let mut cols: Vec<&str> = l.split_whitespace().collect();
                if cols[4] == "1" {
                    cols[6] = "1";
                    cols[7] = &e_base_exp_id;
                    lines_priv_exp.push(cols.join(" "));
                    continue;
                }
            }
            lines_priv_exp.push(l.clone());
        }
        let norm_priv_explicit = NormalizedGateInput {
            payload: lines_priv_exp.join("\n") + "\n",
            ..norm.clone()
        };
        let err = run_proved_gate(gate_path, &norm_priv_explicit).unwrap_err();
        assert!(err.to_string().contains("PrivateExportRefused"), "{}", err);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn item5c_real_policy_facts_and_explicit_unknowns() {
    let dir_locked = make_temp_dir("item5c_locked");
    write_file(&dir_locked.join("pkg/CONTRACTS.lock"), "# contracts-lock 1\n# crate syn_locked\n");
    build_single_crate_workspace(
        &dir_locked,
        "org/locked",
        "syn_locked",
        "// locked\n",
        "pure-rattle",
        true,
        "[contracts]\nlock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 0\n",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    let ws_locked = load_workspace(&dir_locked.join("Shed.toml")).unwrap();
    let n_locked = normalize_workspace_to_sg1(&ws_locked, &["org/locked".to_string()]).unwrap();
    let p_locked = n_locked.policy_summary.as_ref().unwrap();
    assert_eq!(p_locked.outcome, "Listed");
    assert_eq!(p_locked.assumptions_mask, ASSUMPTION_RATTLE_STD);
    assert_eq!(p_locked.unproved_mask, UNPROVED_NO_BAZEL_PROOF_RUN);
    assert_eq!(p_locked.foreign_rules_mask, 0);
    assert_eq!(p_locked.reason_mask, REASON_LOCKED_PREFLIGHT_ONLY);
    assert!(!p_locked.auto_approved);
    assert!(n_locked.unknown_facts.iter().any(|f| f == "bazel_proof_verdict_not_run"));
    assert!(n_locked
        .unknown_facts
        .iter()
        .any(|f| f == "locked_artifact_digest_unavailable_in_preflight"));

    let dir_cand = make_temp_dir("item5c_cand");
    build_single_crate_workspace(
        &dir_cand,
        "org/cand",
        "syn_cand",
        "// cand\n",
        "pure-rattle",
        false,
        "[contracts]\nstatus = \"candidate-unreviewed\"\n",
        "allow_package_axioms = true\n",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    let ws_cand = load_workspace(&dir_cand.join("Shed.toml")).unwrap();
    let n_cand = normalize_workspace_to_sg1(&ws_cand, &["org/cand".to_string()]).unwrap();
    let p_cand = n_cand.policy_summary.as_ref().unwrap();
    assert_eq!(p_cand.outcome, "Listed");
    assert_eq!(p_cand.assumptions_mask, ASSUMPTION_ALLOW_PACKAGE_AXIOMS);
    assert_eq!(
        p_cand.unproved_mask,
        UNPROVED_NO_BAZEL_PROOF_RUN | UNPROVED_CANDIDATE_CONTRACT_LOCK
    );
    assert_eq!(p_cand.reason_mask, REASON_CANDIDATE_UNREVIEWED);
    assert!(n_cand
        .unknown_facts
        .iter()
        .any(|f| f == "unreviewed_candidate_contracts"));

    let dir_rust = make_temp_dir("item5c_rust");
    build_single_crate_workspace(
        &dir_rust,
        "org/rd",
        "syn_rd",
        "// rust dialect\n",
        "rust-dialect",
        false,
        "",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    let ws_rust = load_workspace(&dir_rust.join("Shed.toml")).unwrap();
    let n_rust = normalize_workspace_to_sg1(&ws_rust, &["org/rd".to_string()]).unwrap();
    let p_rust = n_rust.policy_summary.as_ref().unwrap();
    assert_eq!(p_rust.outcome, "Unknown");
    assert!(p_rust.any_unknown);
    assert_eq!(
        p_rust.unproved_mask,
        UNPROVED_NO_BAZEL_PROOF_RUN | UNPROVED_RUST_DIALECT | UNPROVED_NO_CONTRACT_LOCK
    );
    assert_eq!(
        p_rust.reason_mask,
        REASON_RUST_DIALECT | REASON_NO_CONTRACT_LOCK
    );
    assert!(n_rust.unknown_facts.iter().any(|f| f == "rust_dialect_crates_present"));

    let dir_ffi = make_temp_dir("item5c_ffi");
    build_single_crate_workspace(
        &dir_ffi,
        "org/ffi",
        "syn_ffi",
        "// ffi\n",
        "foreign-ffi",
        false,
        "",
        "",
        "3237c1496bb7566637d2bacf51c67d8c984d4e56",
        "9.3.1",
    );
    let ws_ffi = load_workspace(&dir_ffi.join("Shed.toml")).unwrap();
    let n_ffi = normalize_workspace_to_sg1(&ws_ffi, &["org/ffi".to_string()]).unwrap();
    let p_ffi = n_ffi.policy_summary.as_ref().unwrap();
    assert_eq!(p_ffi.outcome, "Unsupported");
    assert!(p_ffi.any_unsupported);
    assert_eq!(p_ffi.foreign_rules_mask, FOREIGN_RULE_FFI);
    assert_eq!(p_ffi.reason_mask, REASON_FOREIGN_FFI | REASON_NO_CONTRACT_LOCK);
    assert!(n_ffi.unknown_facts.iter().any(|f| f == "foreign_ffi_crates_present"));

    if let Ok(bin) = std::env::var("SHED_PROVED_GATE_BIN") {
        let gate_path = Path::new(&bin);
        let (_, r_locked) =
            verify_workspace_with_proved_gate(&ws_locked, &["org/locked".to_string()], gate_path)
                .unwrap();
        assert_eq!(r_locked.verdict, "ACCEPT");

        let err_rust = run_proved_gate(gate_path, &n_rust).unwrap_err();
        assert!(err_rust.to_string().contains("Unknown"), "{}", err_rust);

        let err_ffi = run_proved_gate(gate_path, &n_ffi).unwrap_err();
        assert!(err_ffi.to_string().contains("Unsupported"), "{}", err_ffi);
    }

    for d in [dir_locked, dir_cand, dir_rust, dir_ffi] {
        let _ = fs::remove_dir_all(&d);
    }
}

#[test]
fn cli_refuses_bazel_and_unsupported_formats_with_proved_gate() {
    let shed_bin = env!("CARGO_BIN_EXE_shed");
    let dir = make_temp_dir("cli_flags");
    let dummy_gate = write_stub_script(&dir, "dummy.sh", "#!/bin/sh\nexit 0\n");
    let manifest = dir.join("Shed.toml");
    build_diamond_workspace(&dir);

    let out = Command::new(shed_bin)
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            dir.to_str().unwrap(),
            "--lockfile",
            manifest.to_str().unwrap(),
            "--proved-gate",
            dummy_gate.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--proved-gate is not supported with --bazel"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    for fmt in ["json-v2", "toml"] {
        let out = Command::new(shed_bin)
            .args([
                "verify",
                "--manifest-path",
                manifest.to_str().unwrap(),
                "--root",
                "org/app",
                "--proved-gate",
                dummy_gate.to_str().unwrap(),
                "--format",
                fmt,
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "stderr={}", String::from_utf8_lossy(&out.stderr));
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .contains("supports --format text and --format json only"),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn over_bound_flag_never_truncates() {
    let over = PROVED_MAX_CRATES + 1;
    let payload = format!("SG1\nG {} 1 0 1 {}\nZ\n", over, over);
    let norm = NormalizedGateInput {
        payload,
        payload_sha256: "0".repeat(64),
        n_crates: over,
        n_packages: 1,
        n_edges: 0,
        n_cross_edges: 0,
        n_roots: 1,
        expected_checks: vec![ExpectedGateCheck::Order],
        check_counts: Default::default(),
        policy_summary: None,
        unknown_facts: Vec::new(),
        assumptions_mask: 0,
        over_bound: true,
    };
    assert!(norm.over_bound);
    assert!(norm.payload.starts_with(&format!("SG1\nG {} ", over)));

    if let Ok(bin) = std::env::var("SHED_PROVED_GATE_BIN") {
        let err = run_proved_gate(Path::new(&bin), &norm).unwrap_err();
        assert!(err.to_string().contains("Unsupported"), "{}", err);
    }
}
