use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use shed::graph::build_plan;
use shed::manifest::load_workspace;
use shed::proved_gate::{
    normalize_workspace_to_sg1, run_proved_gate, verify_workspace_with_proved_gate,
    NormalizedGateInput, PROVED_MAX_CRATES,
};

fn make_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("shed_proved_gate_{}_{}", label, nanos));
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
        ("left", "syn_left", "\"org/base\" = { version = \"0.1.0\", source = \"workspace\" }\n"),
        ("right", "syn_right", "\"org/base\" = { version = \"0.1.0\", source = \"workspace\" }\n"),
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

/// Independent minimal manifest edge extractor (does NOT reuse `shed::graph::resolve_plan`).
fn independent_extract_declared_edges(ws_dir: &Path, members: &[&str]) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();
    for m in members {
        let text = fs::read_to_string(ws_dir.join(m).join("Shed.toml")).unwrap();
        let val: toml::Value = toml::from_str(&text).unwrap();
        let pkg_id = val["package"]["id"].as_str().unwrap().to_string();
        if let Some(deps) = val.get("dependencies").and_then(|v| v.as_table()) {
            for dep_id in deps.keys() {
                edges.insert((pkg_id.clone(), dep_id.clone()));
            }
        }
    }
    edges
}

#[test]
fn normalizes_diamond_workspace_without_truncation() {
    let dir = make_temp_dir("diamond");
    build_diamond_workspace(&dir);
    let ws = load_workspace(&dir.join("Shed.toml")).unwrap();
    let norm = normalize_workspace_to_sg1(&ws, &["org/app".to_string()]).unwrap();

    assert!(!norm.over_bound);
    assert_eq!(norm.n_crates, 4);
    assert_eq!(norm.n_packages, 4);
    assert_eq!(norm.n_edges, 4);
    assert_eq!(norm.n_roots, 1);
    assert!(norm.payload.starts_with("SG1\n"));
    assert!(norm.payload.ends_with("\nZ\n"));
    // G + 4 E + C + P = 7 checks
    assert_eq!(norm.expected_checks, 7);

    // Real gate check when SHED_PROVED_GATE_BIN is provided.
    if let Ok(bin) = std::env::var("SHED_PROVED_GATE_BIN") {
        let (_, grep) = verify_workspace_with_proved_gate(&ws, &["org/app".to_string()], Path::new(&bin)).unwrap();
        assert_eq!(grep.verdict, "ACCEPT");
        assert_eq!(grep.checks_run, 7);
        assert!(!grep.signed);
        assert!(!grep.authorizes_publish);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bridge_fails_closed_on_missing_malformed_and_disagreeing_gate() {
    let dir = make_temp_dir("fail_closed");
    build_diamond_workspace(&dir);
    let ws = load_workspace(&dir.join("Shed.toml")).unwrap();
    let norm = normalize_workspace_to_sg1(&ws, &["org/app".to_string()]).unwrap();

    // Missing binary.
    assert!(run_proved_gate(&dir.join("nonexistent_gate"), &norm).is_err());

    // Directory instead of file.
    assert!(run_proved_gate(&dir, &norm).is_err());

    // Non-zero exit code.
    let reject_stub = write_stub_script(
        &dir,
        "reject.sh",
        "#!/bin/sh\necho 'VERDICT REJECT reason=OrderViolation'\nexit 1\n",
    );
    let err = run_proved_gate(&reject_stub, &norm).unwrap_err();
    assert!(err.to_string().contains("OrderViolation"), "{}", err);

    // Exit 0 with malformed missing VERDICT line.
    let empty_stub = write_stub_script(&dir, "empty.sh", "#!/bin/sh\necho 'ORDER ACCEPT'\nexit 0\n");
    assert!(run_proved_gate(&empty_stub, &norm).is_err());

    // Exit 0 with REJECT line (contradictory output).
    let sneaky_stub = write_stub_script(
        &dir,
        "sneaky.sh",
        "#!/bin/sh\necho 'EXPORT REJECT PrivateExportRefused'\necho 'VERDICT ACCEPT checks=7'\nexit 0\n",
    );
    assert!(run_proved_gate(&sneaky_stub, &norm).is_err());

    // Exit 0 with check-count disagreement.
    let wrong_cnt_stub = write_stub_script(
        &dir,
        "wrong_cnt.sh",
        "#!/bin/sh\necho 'VERDICT ACCEPT checks=3'\nexit 0\n",
    );
    assert!(run_proved_gate(&wrong_cnt_stub, &norm).is_err());

    // Exit 0 with VERDICT ACCEPT checks=7 but fewer per-check acceptance lines.
    let short_lines_stub = write_stub_script(
        &dir,
        "short_lines.sh",
        "#!/bin/sh\necho 'ORDER ACCEPT'\necho 'VERDICT ACCEPT checks=7'\nexit 0\n",
    );
    let err = run_proved_gate(&short_lines_stub, &norm).unwrap_err();
    assert!(
        err.to_string().contains("per-check line count disagreement"),
        "{}",
        err
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_refuses_bazel_and_unsupported_formats_with_proved_gate() {
    use std::process::Command;

    let shed_bin = env!("CARGO_BIN_EXE_shed");
    let dir = make_temp_dir("cli_flags");
    let dummy_gate = write_stub_script(&dir, "dummy.sh", "#!/bin/sh\nexit 0\n");
    let manifest = dir.join("Shed.toml");
    build_diamond_workspace(&dir);

    // 1. --bazel --proved-gate must fail closed with exit 2 (never silently drop --proved-gate).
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

    // 2. --proved-gate --format json-v2 must fail closed with exit 2.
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
            "json-v2",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("supports --format text and --format json only"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 3. --proved-gate --format toml must fail closed with exit 2.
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
            "toml",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("supports --format text and --format json only"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn boundary_control_a_independent_extractor_detects_dropped_edge() {
    let dir = make_temp_dir("control_a");
    build_diamond_workspace(&dir);
    let ws = load_workspace(&dir.join("Shed.toml")).unwrap();
    let plan = build_plan(&ws, &["org/app".to_string()]).unwrap();

    // Independent manifest edge set.
    let independent = independent_extract_declared_edges(&dir, &["base", "left", "right", "app"]);
    assert_eq!(independent.len(), 4);

    // Simulate a faulty projection that drops one real edge (`org/right -> org/base`).
    let mut projected: BTreeSet<(String, String)> = BTreeSet::new();
    for c in &plan.crates {
        for dep in &c.resolved_deps {
            let (dep_pkg, _) = dep.split_once('#').unwrap();
            projected.insert((c.package_id.clone(), dep_pkg.to_string()));
        }
    }
    assert_eq!(projected, independent);

    projected.remove(&("org/right".to_string(), "org/base".to_string()));
    let missing: Vec<_> = independent.difference(&projected).collect();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0], &("org/right".to_string(), "org/base".to_string()));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn boundary_control_b_mutated_root_or_helper_changes_projection() {
    let dir = make_temp_dir("control_b");
    build_diamond_workspace(&dir);
    let ws = load_workspace(&dir.join("Shed.toml")).unwrap();
    let norm_full = normalize_workspace_to_sg1(&ws, &["org/app".to_string()]).unwrap();

    // Mutate root from org/app to org/left: right branch drops out of the projection/digest.
    let norm_left = normalize_workspace_to_sg1(&ws, &["org/left".to_string()]).unwrap();

    assert_ne!(norm_full.payload_sha256, norm_left.payload_sha256);
    assert_eq!(norm_full.n_crates, 4);
    assert_eq!(norm_left.n_crates, 2);

    // Confirm real gate accepts both valid projections and rejects a mutated private helper.
    if let Ok(bin) = std::env::var("SHED_PROVED_GATE_BIN") {
        let rep_full = run_proved_gate(Path::new(&bin), &norm_full).unwrap();
        let rep_left = run_proved_gate(Path::new(&bin), &norm_left).unwrap();
        assert_ne!(rep_full.payload_sha256, rep_left.payload_sha256);

        // Flip `base`'s export visibility bit in the SG1 `E` check to 0 (private) and confirm gate refuses it.
        let mutated_payload = norm_full
            .payload
            .lines()
            .map(|line| {
                // First crate record line inside each E section has `pkg ver exp 1 0 phys` -> flip is_pub to 0.
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() == 6 && cols[0] == "1" && cols[3] == "1" && cols[4] == "0" {
                    format!("{} {} {} 0 {} {}", cols[0], cols[1], cols[2], cols[4], cols[5])
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let norm_mut = NormalizedGateInput {
            payload: mutated_payload,
            ..norm_full.clone()
        };
        let err = run_proved_gate(Path::new(&bin), &norm_mut).unwrap_err();
        assert!(err.to_string().contains("PrivateExportRefused"), "{}", err);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn over_bound_flag_never_truncates() {
    // Construct an over-bound SG1 request directly (real count > MAX_CRATES) and verify
    // the proved gate returns explicit `Unsupported` without silent truncation.
    let over = PROVED_MAX_CRATES + 1;
    let payload = format!("SG1\nG {} 1 0 1 {}\nZ\n", over, over);
    let norm = NormalizedGateInput {
        payload,
        payload_sha256: "0".repeat(64),
        n_crates: over,
        n_packages: 1,
        n_edges: 0,
        n_roots: 1,
        expected_checks: 1,
        over_bound: true,
    };
    assert!(norm.over_bound);
    assert!(norm.payload.starts_with(&format!("SG1\nG {} ", over)));

    if let Ok(bin) = std::env::var("SHED_PROVED_GATE_BIN") {
        let err = run_proved_gate(Path::new(&bin), &norm).unwrap_err();
        assert!(err.to_string().contains("Unsupported"), "{}", err);
    }
}
