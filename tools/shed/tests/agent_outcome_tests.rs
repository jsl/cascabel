use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use shed::error::ShedError;
use shed::outcome::{
    classify_error, next_action_for_error, sanitize_bounded, BlockerPhase, OutcomeReason,
    MAX_MESSAGE_BYTES, MAX_STDERR_BYTES,
};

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
            "shed-agent-outcome-{}-{}-{}",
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

fn shed_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_shed"))
}

fn run_shed(args: &[&str]) -> Output {
    Command::new(shed_bin())
        .args(args)
        .output()
        .expect("run shed binary")
}

fn module_bazel() -> String {
    format!(
        "git_override(\n    module_name = \"rattle\",\n    commit = \"{}\",\n)\n",
        PINNED_RATTLE_COMMIT
    )
}

fn workspace_manifest(members: &[&str]) -> String {
    let list = members
        .iter()
        .map(|m| format!("\"{}\"", m))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "schema = 1\n\n[workspace]\nname = \"demo\"\nmembers = [{}]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\nmodule_bazel = \"MODULE.bazel\"\nbazelversion_file = \".bazelversion\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n",
        list, PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
    )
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

fn pkg_manifest(
    id: &str,
    crate_name: &str,
    kind: &str,
    bazel_target: &str,
    contract_block: &str,
    deps_block: &str,
) -> String {
    format!(
        "schema = 1\n\n[package]\nid = \"{}\"\ncrate_name = \"{}\"\nversion = \"0.1.0\"\nlicense = \"MIT OR Apache-2.0\"\nkind = \"{}\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"{}\"\nrattle_std = true\n\n{}\n[dependencies]\n{}\n",
        id, crate_name, kind, bazel_target, contract_block, deps_block
    )
}

fn setup_workspace(tmp: &TempDir, members: &[&str]) {
    tmp.write("MODULE.bazel", &module_bazel());
    tmp.write(".bazelversion", &format!("{}\n", PINNED_BAZEL_VERSION));
    tmp.write("Shed.toml", &workspace_manifest(members));
}

fn add_locked_pkg(tmp: &TempDir, dir: &str, id: &str, crate_name: &str, items: usize, deps: &str) {
    tmp.write(&format!("{}/src/lib.rt", dir), "pub fn ok() {}\n");
    tmp.write(
        &format!("{}/CONTRACTS.lock", dir),
        &sample_lock(crate_name, items),
    );
    tmp.write(
        &format!("{}/Shed.toml", dir),
        &pkg_manifest(
            id,
            crate_name,
            "pure-rattle",
            &format!("//{}:{}", dir, crate_name),
            &format!(
                "[contracts]\nstatus = \"locked\"\nlock = \"CONTRACTS.lock\"\nitems = {}\n",
                items
            ),
            deps,
        ),
    );
}

fn add_candidate_pkg(tmp: &TempDir, dir: &str, id: &str, crate_name: &str, deps: &str) {
    tmp.write(&format!("{}/src/lib.rt", dir), "pub fn pending() {}\n");
    tmp.write(
        &format!("{}/Shed.toml", dir),
        &pkg_manifest(
            id,
            crate_name,
            "pure-rattle",
            &format!("//{}:{}", dir, crate_name),
            "[contracts]\nstatus = \"candidate-unreviewed\"\n",
            deps,
        ),
    );
}

fn assert_single_json_object(stdout: &str) {
    assert!(stdout.starts_with("{\n"), "expected JSON object start: {stdout}");
    assert!(stdout.ends_with("\n}\n"), "expected JSON object end: {stdout}");
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escape = false;
    let mut closed_at = None;
    for (idx, ch) in stdout.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            } else {
                assert!(
                    (ch as u32) >= 0x20,
                    "unescaped control char in JSON string at byte {idx}"
                );
            }
        } else {
            match ch {
                '"' => in_str = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        assert!(closed_at.is_none(), "multiple top-level JSON objects");
                        closed_at = Some(idx);
                    }
                }
                _ => {}
            }
        }
    }
    assert!(!in_str, "unterminated JSON string");
    assert_eq!(depth, 0, "unbalanced JSON braces");
    assert_eq!(
        closed_at.map(|i| stdout[i + 1..].trim()),
        Some(""),
        "trailing data after top-level JSON object"
    );
}

// Step 0.1 — Synthetic fixtures pinning legacy `--format json` (v1) behavior.
#[test]
fn legacy_v1_json_preserves_approved_blocked_and_unknown_root_behavior() {
    let tmp = TempDir::new("v1-compat");
    setup_workspace(&tmp, &["csv_writer", "date", "money", "sheet"]);
    add_locked_pkg(&tmp, "csv_writer", "demo/csv-writer", "demo_csv_writer", 2, "");
    add_candidate_pkg(&tmp, "date", "demo/date", "demo_date", "");
    add_locked_pkg(&tmp, "money", "demo/money", "demo_money", 3, "");
    add_locked_pkg(
        &tmp,
        "sheet",
        "demo/sheet",
        "demo_sheet",
        1,
        "\"demo/date\" = { version = \"0.1.0\", source = \"workspace\" }\n\"demo/money\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );
    let manifest = tmp.manifest();
    let manifest_s = manifest.to_str().unwrap();

    // 1. Approved leaf (equivalent to shed/csv).
    let ok = run_shed(&[
        "verify",
        "--manifest-path",
        manifest_s,
        "--root",
        "demo/csv-writer",
        "--format",
        "json",
    ]);
    assert_eq!(ok.status.code(), Some(0));
    let ok_out = String::from_utf8(ok.stdout).unwrap();
    let ok_err = String::from_utf8(ok.stderr).unwrap();
    assert!(ok_err.is_empty(), "unexpected stderr: {ok_err}");
    assert_eq!(
        ok_out,
        format!(
            "{{\n  \"mode\": \"preflight\",\n  \"policy_checked\": true,\n  \"proof_verdict\": \"not-run-in-m0\",\n  \"signed\": false,\n  \"authorizes_publish\": false,\n  \"contract_locks_checked\": {{\n    \"demo/csv-writer\": {{\"path\": \"CONTRACTS.lock\", \"items\": 2, \"specs\": 0, \"types\": 0}}\n  }},\n  \"roots\": [\"demo/csv-writer\"],\n  \"toolchain\": {{\n    \"rattle_commit\": \"{}\",\n    \"bazel_version\": \"{}\",\n    \"module_bazel_checked\": \"MODULE.bazel\",\n    \"bazelversion_checked\": \".bazelversion\",\n    \"expected_rattle_checked\": false,\n    \"expected_bazel_checked\": false\n  }}\n}}\n",
            PINNED_RATTLE_COMMIT, PINNED_BAZEL_VERSION
        )
    );

    // 2. Transitive unreviewed candidate (equivalent to shed/xlsx -> shed/civil + shed/money).
    let blocked = run_shed(&[
        "verify",
        "--manifest-path",
        manifest_s,
        "--root",
        "demo/sheet",
        "--format",
        "json",
    ]);
    assert_eq!(blocked.status.code(), Some(1));
    assert!(blocked.stdout.is_empty(), "legacy v1 must keep empty stdout on failure");
    assert_eq!(
        String::from_utf8(blocked.stderr).unwrap(),
        "error: missing required contract lock for 'demo/date': contract lock status is 'candidate-unreviewed' (human review required before locking)\n"
    );

    // 3. Unknown root (equivalent to shed/nonexistent).
    let missing = run_shed(&[
        "verify",
        "--manifest-path",
        manifest_s,
        "--root",
        "demo/does-not-exist",
        "--format",
        "json",
    ]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty(), "legacy v1 must keep empty stdout on failure");
    assert_eq!(
        String::from_utf8(missing.stderr).unwrap(),
        "error: requested root package 'demo/does-not-exist' does not exist in workspace\n"
    );
}

// Step 0.2 — Golden test 1: `plan --format json-v2` ok.
#[test]
fn golden_plan_json_v2_ok() {
    let tmp = TempDir::new("plan-ok");
    setup_workspace(&tmp, &["csv_writer"]);
    add_locked_pkg(&tmp, "csv_writer", "demo/csv-writer", "demo_csv_writer", 2, "");

    let out = run_shed(&[
        "plan",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/csv-writer",
        "--format",
        "json-v2",
    ]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_single_json_object(&stdout);

    let expected = format!(
        r#"{{
  "blockers": [],
  "command": "plan",
  "data": {{
    "packages": [
      {{
        "bazel_target": "//csv_writer:demo_csv_writer",
        "contract_items": 2,
        "contract_lock": "CONTRACTS.lock",
        "contract_status": "locked",
        "crate_name": "demo_csv_writer",
        "dependencies": [],
        "id": "demo/csv-writer",
        "kind": "pure-rattle",
        "license": "MIT OR Apache-2.0",
        "rattle_std": true,
        "rel_dir": "csv_writer",
        "source": "workspace",
        "source_root": "src/lib.rt",
        "version": "0.1.0"
      }}
    ]
  }},
  "exit_code": 0,
  "kind": "shed-outcome",
  "next_action": {{
    "kind": "run_verify_preflight",
    "requires_human": false,
    "summary": "Run Shed verification preflight on the resolved graph; planning does not verify or approve packages.",
    "target": null
  }},
  "ok": true,
  "outcome": "ok",
  "phase": "plan",
  "proof_scope": {{
    "approved_for_use": false,
    "authorizes_publish": false,
    "claims_verified": false,
    "contract_locks_checked": 0,
    "mode": "plan-only",
    "platform_evidence": [],
    "proof_verdict": "not-run",
    "signed": false
  }},
  "reason": "ok",
  "roots": ["demo/csv-writer"],
  "schema": 2,
  "shortest_path": [],
  "toolchain": {{
    "bazel_version": "{bazel}",
    "bazelversion_checked": ".bazelversion",
    "expected_bazel_checked": false,
    "expected_rattle_checked": false,
    "module_bazel_checked": "MODULE.bazel",
    "rattle_commit": "{rattle}"
  }}
}}
"#,
        bazel = PINNED_BAZEL_VERSION,
        rattle = PINNED_RATTLE_COMMIT
    );
    assert_eq!(stdout, expected);
}

// Step 0.2 — Golden test 2: `verify --format json-v2` ok (never infers approval).
#[test]
fn golden_verify_json_v2_ok_never_infers_approval() {
    let tmp = TempDir::new("verify-ok");
    setup_workspace(&tmp, &["csv_writer"]);
    add_locked_pkg(&tmp, "csv_writer", "demo/csv-writer", "demo_csv_writer", 2, "");

    let out = run_shed(&[
        "verify",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/csv-writer",
        "--format",
        "json-v2",
    ]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_single_json_object(&stdout);

    let expected = format!(
        r#"{{
  "blockers": [],
  "command": "verify",
  "data": {{
    "contract_locks_checked": {{
      "demo/csv-writer": {{"items": 2, "path": "CONTRACTS.lock", "specs": 0, "types": 0}}
    }}
  }},
  "exit_code": 0,
  "kind": "shed-outcome",
  "next_action": {{
    "kind": "await_proof_and_review",
    "requires_human": true,
    "summary": "Preflight checks passed only; proofs have not run and this result does not approve the package for use or publication.",
    "target": null
  }},
  "ok": true,
  "outcome": "ok",
  "phase": "verify-preflight",
  "proof_scope": {{
    "approved_for_use": false,
    "authorizes_publish": false,
    "claims_verified": false,
    "contract_locks_checked": 1,
    "mode": "preflight-only",
    "platform_evidence": [],
    "proof_verdict": "not-run-in-m0",
    "signed": false
  }},
  "reason": "ok",
  "roots": ["demo/csv-writer"],
  "schema": 2,
  "shortest_path": [],
  "toolchain": {{
    "bazel_version": "{bazel}",
    "bazelversion_checked": ".bazelversion",
    "expected_bazel_checked": false,
    "expected_rattle_checked": false,
    "module_bazel_checked": "MODULE.bazel",
    "rattle_commit": "{rattle}"
  }}
}}
"#,
        bazel = PINNED_BAZEL_VERSION,
        rattle = PINNED_RATTLE_COMMIT
    );
    assert_eq!(stdout, expected);
}

// Step 0.2 — Golden test 3: transitive `human_review_required`.
#[test]
fn golden_verify_json_v2_transitive_human_review_required() {
    let tmp = TempDir::new("verify-candidate");
    setup_workspace(&tmp, &["date", "money", "sheet"]);
    add_candidate_pkg(&tmp, "date", "demo/date", "demo_date", "");
    add_locked_pkg(&tmp, "money", "demo/money", "demo_money", 3, "");
    add_locked_pkg(
        &tmp,
        "sheet",
        "demo/sheet",
        "demo_sheet",
        1,
        "\"demo/date\" = { version = \"0.1.0\", source = \"workspace\" }\n\"demo/money\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );

    let out = run_shed(&[
        "verify",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/sheet",
        "--format",
        "json-v2",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_single_json_object(&stdout);
    assert!(stderr.len() <= MAX_STDERR_BYTES);
    assert_eq!(
        stderr,
        "shed verify blocked [human_review_required]: missing required contract lock for 'demo/date': contract lock status is 'candidate-unreviewed' (human review required before locking)\n"
    );

    let expected = format!(
        r#"{{
  "blockers": [
    {{
      "message": "missing required contract lock for 'demo/date': contract lock status is 'candidate-unreviewed' (human review required before locking)",
      "next_action": {{
        "kind": "request_human_review",
        "requires_human": true,
        "summary": "Stop and request human review of the candidate contract lock before proceeding.",
        "target": "demo/date"
      }},
      "package_id": "demo/date",
      "phase": "contracts",
      "reason": "human_review_required",
      "shortest_path": ["demo/sheet", "demo/date"]
    }}
  ],
  "command": "verify",
  "data": null,
  "exit_code": 1,
  "kind": "shed-outcome",
  "next_action": {{
    "kind": "request_human_review",
    "requires_human": true,
    "summary": "Stop and request human review of the candidate contract lock before proceeding.",
    "target": "demo/date"
  }},
  "ok": false,
  "outcome": "blocked",
  "phase": "verify-preflight",
  "proof_scope": {{
    "approved_for_use": false,
    "authorizes_publish": false,
    "claims_verified": false,
    "contract_locks_checked": 2,
    "mode": "preflight-only",
    "platform_evidence": [],
    "proof_verdict": "not-run-in-m0",
    "signed": false
  }},
  "reason": "human_review_required",
  "roots": ["demo/sheet"],
  "schema": 2,
  "shortest_path": ["demo/sheet", "demo/date"],
  "toolchain": {{
    "bazel_version": "{bazel}",
    "bazelversion_checked": ".bazelversion",
    "expected_bazel_checked": false,
    "expected_rattle_checked": false,
    "module_bazel_checked": "MODULE.bazel",
    "rattle_commit": "{rattle}"
  }}
}}
"#,
        bazel = PINNED_BAZEL_VERSION,
        rattle = PINNED_RATTLE_COMMIT
    );
    assert_eq!(stdout, expected);
}

// Step 0.2 — Golden test 4: diamond BFS tie-breaking is lexicographically deterministic.
#[test]
fn golden_verify_json_v2_diamond_tie_break() {
    let tmp = TempDir::new("diamond");
    setup_workspace(&tmp, &["root", "beta", "alpha", "leaf"]);
    add_candidate_pkg(&tmp, "leaf", "demo/leaf", "demo_leaf", "");
    add_locked_pkg(
        &tmp,
        "beta",
        "demo/beta",
        "demo_beta",
        1,
        "\"demo/leaf\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );
    add_locked_pkg(
        &tmp,
        "alpha",
        "demo/alpha",
        "demo_alpha",
        1,
        "\"demo/leaf\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );
    add_locked_pkg(
        &tmp,
        "root",
        "demo/root",
        "demo_root",
        1,
        "\"demo/beta\" = { version = \"0.1.0\", source = \"workspace\" }\n\"demo/alpha\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );

    let out = run_shed(&[
        "verify",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/root",
        "--format",
        "json-v2",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_single_json_object(&stdout);
    assert!(
        stdout.contains("\"shortest_path\": [\"demo/root\", \"demo/alpha\", \"demo/leaf\"]"),
        "expected lexicographically smallest diamond path: {stdout}"
    );
}

// Step 0.2 — Golden test 5: multiple independent blockers collected together in one object.
#[test]
fn golden_verify_json_v2_collects_all_independent_blockers() {
    let tmp = TempDir::new("multi-blockers");
    setup_workspace(&tmp, &["hub", "date", "dialect", "nolock", "stale"]);

    add_candidate_pkg(&tmp, "date", "demo/date", "demo_date", "");

    tmp.write("dialect/src/lib.rt", "pub fn shim() {}\n");
    tmp.write(
        "dialect/Shed.toml",
        &pkg_manifest(
            "demo/dialect",
            "demo_dialect",
            "rust-dialect",
            "//dialect:demo_dialect",
            "[contracts]\nstatus = \"none\"\n",
            "",
        ),
    );

    tmp.write("nolock/src/lib.rt", "pub fn missing() {}\n");
    tmp.write(
        "nolock/Shed.toml",
        &pkg_manifest(
            "demo/nolock",
            "demo_nolock",
            "pure-rattle",
            "//nolock:demo_nolock",
            "[contracts]\nstatus = \"locked\"\nlock = \"CONTRACTS.lock\"\nitems = 1\n",
            "",
        ),
    );

    tmp.write("stale/src/lib.rt", "pub fn drifted() {}\n");
    tmp.write("stale/CONTRACTS.lock", &sample_lock("demo_stale", 1));
    tmp.write(
        "stale/Shed.toml",
        &pkg_manifest(
            "demo/stale",
            "demo_stale",
            "pure-rattle",
            "//stale:demo_stale",
            "[contracts]\nstatus = \"locked\"\nlock = \"CONTRACTS.lock\"\nitems = 9\n",
            "",
        ),
    );

    add_locked_pkg(
        &tmp,
        "hub",
        "demo/hub",
        "demo_hub",
        1,
        "\"demo/stale\" = { version = \"0.1.0\", source = \"workspace\" }\n\"demo/nolock\" = { version = \"0.1.0\", source = \"workspace\" }\n\"demo/dialect\" = { version = \"0.1.0\", source = \"workspace\" }\n\"demo/date\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );

    let out = run_shed(&[
        "verify",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/hub",
        "--format",
        "json-v2",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_single_json_object(&stdout);
    assert!(stderr.len() <= MAX_STDERR_BYTES);
    assert!(stderr.contains("(4 blockers total)"), "stderr: {stderr}");

    let expected = format!(
        r#"{{
  "blockers": [
    {{
      "message": "missing required contract lock for 'demo/date': contract lock status is 'candidate-unreviewed' (human review required before locking)",
      "next_action": {{
        "kind": "request_human_review",
        "requires_human": true,
        "summary": "Stop and request human review of the candidate contract lock before proceeding.",
        "target": "demo/date"
      }},
      "package_id": "demo/date",
      "phase": "contracts",
      "reason": "human_review_required",
      "shortest_path": ["demo/hub", "demo/date"]
    }},
    {{
      "message": "policy violation for 'demo/dialect': package kind 'rust-dialect' is disallowed by consuming workspace policy",
      "next_action": {{
        "kind": "review_policy_or_capability",
        "requires_human": true,
        "summary": "Review the unsupported capability, schema, or workspace policy restriction.",
        "target": "demo/dialect"
      }},
      "package_id": "demo/dialect",
      "phase": "policy",
      "reason": "unsupported_capability",
      "shortest_path": ["demo/hub", "demo/dialect"]
    }},
    {{
      "message": "missing required contract lock for 'demo/nolock': declared contract lock 'CONTRACTS.lock' does not exist",
      "next_action": {{
        "kind": "supply_missing_evidence",
        "requires_human": false,
        "summary": "Provide the missing source root, contract lock declaration, or lock file.",
        "target": "demo/nolock"
      }},
      "package_id": "demo/nolock",
      "phase": "contracts",
      "reason": "missing_evidence",
      "shortest_path": ["demo/hub", "demo/nolock"]
    }},
    {{
      "message": "invalid contract lock 'CONTRACTS.lock' for 'demo/stale': manifest declares 9 locked contract items, but lock file contains 1",
      "next_action": {{
        "kind": "refresh_stale_inputs",
        "requires_human": false,
        "summary": "Reconcile the stale toolchain pin or contract lock metadata with current inputs.",
        "target": "demo/stale"
      }},
      "package_id": "demo/stale",
      "phase": "contracts",
      "reason": "stale_inputs",
      "shortest_path": ["demo/hub", "demo/stale"]
    }}
  ],
  "command": "verify",
  "data": null,
  "exit_code": 1,
  "kind": "shed-outcome",
  "next_action": {{
    "kind": "request_human_review",
    "requires_human": true,
    "summary": "Stop and request human review of the candidate contract lock before proceeding.",
    "target": "demo/date"
  }},
  "ok": false,
  "outcome": "blocked",
  "phase": "verify-preflight",
  "proof_scope": {{
    "approved_for_use": false,
    "authorizes_publish": false,
    "claims_verified": false,
    "contract_locks_checked": 1,
    "mode": "preflight-only",
    "platform_evidence": [],
    "proof_verdict": "not-run-in-m0",
    "signed": false
  }},
  "reason": "human_review_required",
  "roots": ["demo/hub"],
  "schema": 2,
  "shortest_path": ["demo/hub", "demo/date"],
  "toolchain": {{
    "bazel_version": "{bazel}",
    "bazelversion_checked": ".bazelversion",
    "expected_bazel_checked": false,
    "expected_rattle_checked": false,
    "module_bazel_checked": "MODULE.bazel",
    "rattle_commit": "{rattle}"
  }}
}}
"#,
        bazel = PINNED_BAZEL_VERSION,
        rattle = PINNED_RATTLE_COMMIT
    );
    assert_eq!(stdout, expected);
}

// Step 0.2 — `missing_package` for unknown root, missing dependency, and missing manifest.
#[test]
fn verify_and_plan_json_v2_missing_package_cases() {
    let tmp = TempDir::new("missing");
    setup_workspace(&tmp, &["app"]);
    add_locked_pkg(
        &tmp,
        "app",
        "demo/app",
        "demo_app",
        1,
        "\"demo/ghost\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );
    let manifest_s = tmp.manifest().to_str().unwrap().to_string();

    // Unknown root
    let unknown = run_shed(&[
        "verify",
        "--manifest-path",
        &manifest_s,
        "--root",
        "demo/does-not-exist",
        "--format",
        "json-v2",
    ]);
    assert_eq!(unknown.status.code(), Some(1));
    let u_out = String::from_utf8(unknown.stdout).unwrap();
    assert_single_json_object(&u_out);
    assert!(u_out.contains("\"reason\": \"missing_package\""), "{u_out}");
    assert!(u_out.contains("\"package_id\": \"demo/does-not-exist\""), "{u_out}");
    assert!(u_out.contains("\"shortest_path\": []"), "{u_out}");

    // Missing dependency
    let missing_dep = run_shed(&[
        "verify",
        "--manifest-path",
        &manifest_s,
        "--root",
        "demo/app",
        "--format",
        "json-v2",
    ]);
    assert_eq!(missing_dep.status.code(), Some(1));
    let d_out = String::from_utf8(missing_dep.stdout).unwrap();
    assert_single_json_object(&d_out);
    assert!(d_out.contains("\"reason\": \"missing_package\""), "{d_out}");
    assert!(d_out.contains("\"package_id\": \"demo/ghost\""), "{d_out}");
    assert!(d_out.contains("\"phase\": \"plan\""), "{d_out}");

    // Missing manifest file
    let missing_manifest = tmp.path.join("no-such/Shed.toml");
    let mm = run_shed(&[
        "plan",
        "--manifest-path",
        missing_manifest.to_str().unwrap(),
        "--format",
        "json-v2",
    ]);
    assert_eq!(mm.status.code(), Some(1));
    let mm_out = String::from_utf8(mm.stdout).unwrap();
    assert_single_json_object(&mm_out);
    assert!(mm_out.contains("\"reason\": \"missing_package\""), "{mm_out}");
    assert!(mm_out.contains("\"phase\": \"manifest\""), "{mm_out}");
    assert!(mm_out.contains("\"toolchain\": null"), "{mm_out}");
}

// Step 0.2 — `plan --format json-v2` toolchain mismatch (`stale_inputs`) and `dependency_cycle`.
#[test]
fn plan_json_v2_stale_toolchain_and_cycle() {
    // Toolchain mismatch
    let tc_tmp = TempDir::new("toolchain-stale");
    tc_tmp.write("MODULE.bazel", &module_bazel());
    tc_tmp.write(".bazelversion", "9.9.9\n");
    tc_tmp.write("Shed.toml", &workspace_manifest(&["leaf"]));
    add_locked_pkg(&tc_tmp, "leaf", "demo/leaf", "demo_leaf", 1, "");

    let tc_out = run_shed(&[
        "plan",
        "--manifest-path",
        tc_tmp.manifest().to_str().unwrap(),
        "--format",
        "json-v2",
    ]);
    assert_eq!(tc_out.status.code(), Some(1));
    let tc_stdout = String::from_utf8(tc_out.stdout).unwrap();
    assert_single_json_object(&tc_stdout);
    assert!(tc_stdout.contains("\"phase\": \"toolchain\""), "{tc_stdout}");
    assert!(tc_stdout.contains("\"reason\": \"stale_inputs\""), "{tc_stdout}");
    assert!(tc_stdout.contains("\"outcome\": \"blocked\""), "{tc_stdout}");
    assert!(tc_stdout.contains("\"toolchain\": null"), "{tc_stdout}");

    // Dependency cycle
    let cyc_tmp = TempDir::new("cycle");
    setup_workspace(&cyc_tmp, &["a", "b"]);
    add_locked_pkg(
        &cyc_tmp,
        "a",
        "demo/a",
        "demo_a",
        1,
        "\"demo/b\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );
    add_locked_pkg(
        &cyc_tmp,
        "b",
        "demo/b",
        "demo_b",
        1,
        "\"demo/a\" = { version = \"0.1.0\", source = \"workspace\" }\n",
    );

    let cyc_out = run_shed(&[
        "plan",
        "--manifest-path",
        cyc_tmp.manifest().to_str().unwrap(),
        "--format",
        "json-v2",
    ]);
    assert_eq!(cyc_out.status.code(), Some(1));
    let cyc_stdout = String::from_utf8(cyc_out.stdout).unwrap();
    assert_single_json_object(&cyc_stdout);
    assert!(cyc_stdout.contains("\"phase\": \"plan\""), "{cyc_stdout}");
    assert!(cyc_stdout.contains("\"reason\": \"dependency_cycle\""), "{cyc_stdout}");
    assert!(cyc_stdout.contains("\"outcome\": \"blocked\""), "{cyc_stdout}");
    assert!(
        cyc_stdout.contains("\"kind\": \"break_dependency_cycle\""),
        "{cyc_stdout}"
    );
}

// Step 0.2 — Unsupported subcommands (and `verify --bazel`) exit 2 for `--format json-v2`.
#[test]
fn json_v2_rejected_with_exit_2_on_unsupported_subcommands() {
    let cases: &[&[&str]] = &[
        &["validate-toolchain", "--format", "json-v2"],
        &["pack", "--out-dir", "unused", "--format", "json-v2"],
        &[
            "lock",
            "--pack-dir",
            "unused",
            "--lockfile",
            "unused.lock",
            "--format",
            "json-v2",
        ],
        &[
            "sync",
            "--locked",
            "--pack-dir",
            "unused",
            "--lockfile",
            "unused.lock",
            "--check",
            "--format",
            "json-v2",
        ],
        &["check-licenses", "--format", "json-v2"],
        &["publish", "--dry-run", "--format", "json-v2"],
        &[
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            "unused",
            "--lockfile",
            "unused.lock",
            "--format",
            "json-v2",
        ],
    ];
    for args in cases {
        let out = run_shed(args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {:?}, got {:?}",
            args,
            out.status
        );
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.contains("json-v2 is currently supported for plan and verify"),
            "unexpected stderr for {:?}: {err}",
            args
        );
    }
}

// Step 0.2 — Exhaustive reason distinction unit tests.
#[test]
fn reason_classification_distinguishes_all_required_categories() {
    assert_eq!(
        classify_error(&ShedError::UnknownRoot {
            root: "demo/x".into(),
        }),
        (
            BlockerPhase::Plan,
            OutcomeReason::MissingPackage,
            Some("demo/x".into())
        )
    );
    assert_eq!(
        classify_error(&ShedError::PolicyViolation {
            package_id: "demo/x".into(),
            message: "disallowed".into(),
        }),
        (
            BlockerPhase::Policy,
            OutcomeReason::UnsupportedCapability,
            Some("demo/x".into())
        )
    );
    assert_eq!(
        classify_error(&ShedError::MissingRequiredContractLock {
            package_id: "demo/x".into(),
            reason: "no [contracts] section".into(),
        }),
        (
            BlockerPhase::Contracts,
            OutcomeReason::MissingEvidence,
            Some("demo/x".into())
        )
    );
    assert_eq!(
        classify_error(&ShedError::MissingRequiredContractLock {
            package_id: "demo/x".into(),
            reason: "contract lock status is 'candidate-unreviewed'".into(),
        }),
        (
            BlockerPhase::Contracts,
            OutcomeReason::HumanReviewRequired,
            Some("demo/x".into())
        )
    );
    assert_eq!(
        classify_error(&ShedError::InvalidContractLock {
            package_id: "demo/x".into(),
            lock_path: "CONTRACTS.lock".into(),
            message: "item count mismatch".into(),
        }),
        (
            BlockerPhase::Contracts,
            OutcomeReason::StaleInputs,
            Some("demo/x".into())
        )
    );
    assert_eq!(
        classify_error(&ShedError::VerificationFailed {
            stage: "bazel",
            message: "failed to run 'bazel': No such file or directory".into(),
        }),
        (BlockerPhase::Verify, OutcomeReason::ToolUnavailable, None)
    );
    assert_eq!(
        classify_error(&ShedError::VerificationFailed {
            stage: "smoke",
            message: "'smoke.sh' exited with exit status: 1".into(),
        }),
        (BlockerPhase::Verify, OutcomeReason::ProofFailure, None)
    );
    assert_eq!(
        OutcomeReason::ProofFailure.outcome_status().as_str(),
        "failed"
    );
    assert_eq!(
        OutcomeReason::MissingEvidence.outcome_status().as_str(),
        "blocked"
    );
    assert_eq!(
        OutcomeReason::ToolUnavailable.outcome_status().as_str(),
        "blocked"
    );
    assert_eq!(
        classify_error(&ShedError::CycleDetected {
            cycle: vec!["demo/a".into(), "demo/b".into(), "demo/a".into()],
        }),
        (
            BlockerPhase::Plan,
            OutcomeReason::DependencyCycle,
            Some("demo/a".into())
        )
    );
    assert_eq!(
        classify_error(&ShedError::VersionConflict {
            dependency: "demo/c".into(),
            first_requester: "demo/a".into(),
            first_version: "0.1.0".into(),
            second_requester: "demo/b".into(),
            second_version: "0.2.0".into(),
        }),
        (
            BlockerPhase::Plan,
            OutcomeReason::DependencyConflict,
            Some("demo/c".into())
        )
    );
}

#[test]
fn sanitize_bounded_strips_controls_and_truncates_utf8_safely() {
    let raw = format!("line1\n\x1b[31mred\t{}", "é".repeat(300));
    let sanitized = sanitize_bounded(&raw, MAX_MESSAGE_BYTES);
    assert!(sanitized.len() <= MAX_MESSAGE_BYTES);
    assert!(sanitized.ends_with("..."));
    assert!(!sanitized.chars().any(|c| c.is_control()));
}

// Milestone 0 — Explicit mapping assertions for ALL 12 new multi-crate ShedError variants.
#[test]
fn classify_and_action_cover_all_twelve_multi_crate_errors() {
    // 1. OverlappingCrateRoots
    let e = ShedError::OverlappingCrateRoots {
        path: "bundle/Shed.toml".into(),
        first_crate: "api".into(),
        first_root: "src/lib.rt".into(),
        second_crate: "helper".into(),
        second_root: "src/helper/lib.rt".into(),
    };
    assert_eq!(
        classify_error(&e),
        (BlockerPhase::Manifest, OutcomeReason::InvalidManifest, None)
    );
    assert_eq!(next_action_for_error(&e).kind, "separate_crate_roots");
    assert!(!next_action_for_error(&e).requires_human);

    // 2. DuplicateCrateTarget
    let e = ShedError::DuplicateCrateTarget {
        path: "bundle/Shed.toml".into(),
        first_crate: "api".into(),
        second_crate: "extra".into(),
        target: "//bundle:shared".into(),
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Manifest,
            OutcomeReason::DependencyConflict,
            None
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "resolve_duplicate_crate_target");
    assert_eq!(act.target.as_deref(), Some("//bundle:shared"));
    assert!(!act.requires_human);

    // 3. DuplicateLocalCrateName
    let e = ShedError::DuplicateLocalCrateName {
        path: "bundle/Shed.toml".into(),
        name: "helper".into(),
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Manifest,
            OutcomeReason::DependencyConflict,
            None
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "rename_duplicate_crate");
    assert_eq!(act.target.as_deref(), Some("helper"));
    assert!(!act.requires_human);

    // 4. MissingLocalCrateDependency
    let e = ShedError::MissingLocalCrateDependency {
        package_id: "demo/bundle".into(),
        crate_name: "api".into(),
        dependency: "ghost".into(),
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Plan,
            OutcomeReason::MissingPackage,
            Some("demo/bundle#ghost".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "fix_local_crate_dependency");
    assert_eq!(act.target.as_deref(), Some("demo/bundle#ghost"));

    // 5. UndeclaredExternalDependency
    let e = ShedError::UndeclaredExternalDependency {
        package_id: "demo/bundle".into(),
        crate_name: "api".into(),
        external_package: "demo/util".into(),
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Plan,
            OutcomeReason::MissingPackage,
            Some("demo/util".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "declare_external_dependency");
    assert_eq!(act.target.as_deref(), Some("demo/util"));

    // 6. MissingCrateTarget
    let e = ShedError::MissingCrateTarget {
        requester: "demo/app#app".into(),
        package_id: "demo/bundle".into(),
        export: "nope".into(),
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Plan,
            OutcomeReason::MissingPackage,
            Some("demo/bundle#nope".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "use_public_export");
    assert_eq!(act.target.as_deref(), Some("demo/bundle#nope"));

    // 7. PrivateCrateDependency
    let e = ShedError::PrivateCrateDependency {
        requester: "demo/app#app".into(),
        package_id: "demo/bundle".into(),
        crate_name: "helper".into(),
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Policy,
            OutcomeReason::UnsupportedCapability,
            Some("demo/bundle#helper".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "use_public_export");
    assert_eq!(act.target.as_deref(), Some("demo/bundle#helper"));
    assert!(!act.requires_human);

    // 8. NoPublicExports
    let e = ShedError::NoPublicExports {
        requester: "demo/app#app".into(),
        package_id: "demo/internal".into(),
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Policy,
            OutcomeReason::UnsupportedCapability,
            Some("demo/internal".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "review_policy_or_capability");
    assert_eq!(act.target.as_deref(), Some("demo/internal"));
    assert!(act.requires_human);

    // 9. AmbiguousPackageExport
    let e = ShedError::AmbiguousPackageExport {
        requester: "demo/app#app".into(),
        package_id: "demo/multi".into(),
        available: vec!["alpha".into(), "beta".into()],
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Plan,
            OutcomeReason::DependencyConflict,
            Some("demo/multi".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "select_crate_export");
    assert_eq!(act.target.as_deref(), Some("demo/multi"));
    assert!(act.summary.contains("alpha, beta"), "summary: {}", act.summary);

    // 10. CrateExportNotSelected
    let e = ShedError::CrateExportNotSelected {
        requester: "demo/app#app".into(),
        package_id: "demo/bundle".into(),
        export: "extra".into(),
        selected: vec!["api".into()],
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Plan,
            OutcomeReason::DependencyConflict,
            Some("demo/bundle#extra".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "select_crate_export");
    assert_eq!(act.target.as_deref(), Some("demo/bundle#extra"));

    // 11. CrateCycleDetected
    let e = ShedError::CrateCycleDetected {
        cycle: vec![
            "demo/bundle#a".into(),
            "demo/bundle#b".into(),
            "demo/bundle#a".into(),
        ],
    };
    assert_eq!(
        classify_error(&e),
        (
            BlockerPhase::Plan,
            OutcomeReason::DependencyCycle,
            Some("demo/bundle#a".into())
        )
    );
    let act = next_action_for_error(&e);
    assert_eq!(act.kind, "break_dependency_cycle");
    assert_eq!(act.target.as_deref(), Some("demo/bundle#a"));

    // 12. InvalidExportRef
    let e = ShedError::InvalidExportRef {
        path: "app/Shed.toml".into(),
        section: "crates[0].external_deps".into(),
        value: "bad##ref".into(),
        reason: "expected single '#' separator",
    };
    assert_eq!(
        classify_error(&e),
        (BlockerPhase::Manifest, OutcomeReason::InvalidManifest, None)
    );
    assert_eq!(next_action_for_error(&e).kind, "fix_manifest");
}

fn bundle_manifest(
    default_export_line: &str,
    helper_kind: &str,
    helper_contracts: &str,
) -> String {
    format!(
        r#"schema = 2

[package]
id = "demo/bundle"
version = "0.1.0"
license = "MIT OR Apache-2.0"
{default_export_line}

[[crates]]
name = "helper"
crate_name = "demo_bundle_helper"
export = "private"
kind = "{helper_kind}"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//bundle:demo_bundle_helper"
{helper_contracts}

[[crates]]
name = "api"
crate_name = "demo_bundle_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//bundle:demo_bundle_api"
deps = ["helper"]
[crates.contracts]
status = "locked"
lock = "crates/api/CONTRACTS.lock"
items = 1

[[crates]]
name = "extra"
crate_name = "demo_bundle_extra"
export = "public"
kind = "pure-rattle"
source_root = "crates/extra/src/lib.rt"
bazel_target = "//bundle:demo_bundle_extra"
deps = ["helper"]
[crates.contracts]
status = "locked"
lock = "crates/extra/CONTRACTS.lock"
items = 2
"#
    )
}

fn write_bundle_files(tmp: &TempDir, include_helper_source: bool, include_extra_source: bool) {
    if include_helper_source {
        tmp.write("bundle/crates/helper/src/lib.rt", "pub fn h() -> i64 { 1 }\n");
    }
    tmp.write(
        "bundle/crates/helper/CONTRACTS.lock",
        &sample_lock("demo_bundle_helper", 1),
    );
    tmp.write("bundle/crates/api/src/lib.rt", "pub fn a() -> i64 { 2 }\n");
    tmp.write(
        "bundle/crates/api/CONTRACTS.lock",
        &sample_lock("demo_bundle_api", 1),
    );
    if include_extra_source {
        tmp.write("bundle/crates/extra/src/lib.rt", "pub fn e() -> i64 { 3 }\n");
    }
    tmp.write(
        "bundle/crates/extra/CONTRACTS.lock",
        &sample_lock("demo_bundle_extra", 2),
    );
}

#[test]
fn multi_crate_plan_and_verify_json_v2_expose_exports_and_private_helpers() {
    let tmp = TempDir::new("mc-ok");
    setup_workspace(&tmp, &["bundle", "app"]);
    write_bundle_files(&tmp, true, true);
    tmp.write(
        "bundle/Shed.toml",
        &bundle_manifest(
            "default_export = \"api\"",
            "pure-rattle",
            "[crates.contracts]\nstatus = \"locked\"\nlock = \"crates/helper/CONTRACTS.lock\"\nitems = 1",
        ),
    );
    tmp.write("app/crates/app/src/lib.rt", "pub fn run() {}\n");
    tmp.write(
        "app/crates/app/CONTRACTS.lock",
        &sample_lock("demo_app", 1),
    );
    tmp.write(
        "app/Shed.toml",
        r#"schema = 2

[package]
id = "demo/app"
version = "0.1.0"
license = "MIT"
default_export = "app"

[dependencies]
"demo/bundle" = { version = "0.1.0", source = "workspace", exports = ["api"] }

[[crates]]
name = "app"
crate_name = "demo_app"
export = "public"
kind = "pure-rattle"
source_root = "crates/app/src/lib.rt"
bazel_target = "//app:demo_app"
external_deps = ["demo/bundle#api"]
[crates.contracts]
status = "locked"
lock = "crates/app/CONTRACTS.lock"
items = 1
"#,
    );

    let plan_out = run_shed(&[
        "plan",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/app",
        "--format",
        "json-v2",
    ]);
    assert_eq!(plan_out.status.code(), Some(0));
    assert!(plan_out.stderr.is_empty());
    let p_stdout = String::from_utf8(plan_out.stdout).unwrap();
    assert_single_json_object(&p_stdout);
    assert!(p_stdout.contains("\"multi_crate\": true"), "{p_stdout}");
    assert!(p_stdout.contains("\"default_export\": \"api\""), "{p_stdout}");
    assert!(
        p_stdout.contains("\"public_exports\": [\"api\", \"extra\"]"),
        "{p_stdout}"
    );
    assert!(
        p_stdout.contains("\"private_helpers\": [\"helper\"]"),
        "{p_stdout}"
    );
    assert!(p_stdout.contains("\"crates\": ["), "{p_stdout}");
    assert!(
        p_stdout.contains("\"crate_name\": \"demo_bundle_helper\""),
        "{p_stdout}"
    );
    assert!(
        p_stdout.contains("\"export\": \"private\""),
        "{p_stdout}"
    );
    assert!(
        p_stdout.contains("\"external_deps\": [\"demo/bundle#api\"]"),
        "{p_stdout}"
    );
    assert!(
        p_stdout.contains("\"local_deps\": [\"helper\"]"),
        "{p_stdout}"
    );
    assert!(
        p_stdout.contains("\"resolved_deps\": [\"demo/bundle#helper\"]"),
        "{p_stdout}"
    );
    assert!(
        !p_stdout.contains("\"deps\":"),
        "crates[] in json-v2 must use local_deps, not deps: {p_stdout}"
    );
    assert!(
        p_stdout.contains("\"approved_for_use\": false"),
        "{p_stdout}"
    );

    // Confirm `plan --format json` (v2) and `plan --format json-v2` agree on dependency field names.
    let plan_json_out = run_shed(&[
        "plan",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/app",
        "--format",
        "json",
    ]);
    assert_eq!(plan_json_out.status.code(), Some(0));
    assert!(plan_json_out.stderr.is_empty());
    let pj_stdout = String::from_utf8(plan_json_out.stdout).unwrap();
    assert!(pj_stdout.contains("\"schema\": 2"), "{pj_stdout}");
    for expected_key in [
        "\"local_deps\": [\"helper\"]",
        "\"external_deps\": [\"demo/bundle#api\"]",
        "\"resolved_deps\": [\"demo/bundle#helper\"]",
    ] {
        assert!(
            pj_stdout.contains(expected_key),
            "plan --format json missing {expected_key}: {pj_stdout}"
        );
        assert!(
            p_stdout.contains(expected_key),
            "plan --format json-v2 missing {expected_key}: {p_stdout}"
        );
    }
    assert!(
        !pj_stdout.contains("\"deps\":"),
        "crates[] in plan --format json (v2) must use local_deps, not deps: {pj_stdout}"
    );

    let verify_out = run_shed(&[
        "verify",
        "--manifest-path",
        tmp.manifest().to_str().unwrap(),
        "--root",
        "demo/app",
        "--format",
        "json-v2",
    ]);
    assert_eq!(verify_out.status.code(), Some(0));
    assert!(verify_out.stderr.is_empty());
    let v_stdout = String::from_utf8(verify_out.stdout).unwrap();
    assert_single_json_object(&v_stdout);
    assert!(
        v_stdout.contains("\"demo/bundle#helper\": {\"items\": 1"),
        "{v_stdout}"
    );
    assert!(
        v_stdout.contains("\"demo/bundle#api\": {\"items\": 1"),
        "{v_stdout}"
    );
    assert!(
        v_stdout.contains("\"demo/bundle#extra\": {\"items\": 2"),
        "{v_stdout}"
    );
    assert!(
        v_stdout.contains("\"contract_locks_checked\": 4"),
        "{v_stdout}"
    );
    assert!(v_stdout.contains("\"crates\": ["), "{v_stdout}");
    assert!(v_stdout.contains("\"multi_crate\": true"), "{v_stdout}");
    assert!(
        v_stdout.contains("\"private_helpers\": [\"helper\"]"),
        "{v_stdout}"
    );
    assert!(
        v_stdout.contains("\"approved_for_use\": false"),
        "{v_stdout}"
    );
}

#[test]
fn multi_crate_verify_json_v2_blocks_unreviewed_ffi_and_missing_helper_source() {
    let manifest_for = |kind: &str, contracts: &str| bundle_manifest("default_export = \"api\"", kind, contracts);

    let app_manifest = r#"schema = 2

[package]
id = "demo/app"
version = "0.1.0"
license = "MIT"
default_export = "app"

[dependencies]
"demo/bundle" = { version = "0.1.0", source = "workspace" }

[[crates]]
name = "app"
crate_name = "demo_app"
export = "public"
kind = "pure-rattle"
source_root = "crates/app/src/lib.rt"
bazel_target = "//app:demo_app"
external_deps = ["demo/bundle"]
[crates.contracts]
status = "locked"
lock = "crates/app/CONTRACTS.lock"
items = 1
"#;

    // 1. Private helper is candidate-unreviewed -> human_review_required with crate_id.
    {
        let tmp = TempDir::new("mc-helper-cand");
        setup_workspace(&tmp, &["bundle", "app"]);
        write_bundle_files(&tmp, true, true);
        tmp.write(
            "bundle/Shed.toml",
            &manifest_for(
                "pure-rattle",
                "[crates.contracts]\nstatus = \"candidate-unreviewed\"",
            ),
        );
        tmp.write("app/crates/app/src/lib.rt", "pub fn run() {}\n");
        tmp.write("app/crates/app/CONTRACTS.lock", &sample_lock("demo_app", 1));
        tmp.write("app/Shed.toml", app_manifest);

        let out = run_shed(&[
            "verify",
            "--manifest-path",
            tmp.manifest().to_str().unwrap(),
            "--root",
            "demo/app",
            "--format",
            "json-v2",
        ]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_single_json_object(&stdout);
        assert!(
            stdout.contains("\"crate_id\": \"demo/bundle#helper\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"package_id\": \"demo/bundle\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"reason\": \"human_review_required\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"shortest_path\": [\"demo/app\", \"demo/bundle\"]"),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"target\": \"demo/bundle#helper\""),
            "{stdout}"
        );
    }

    // 2. Private helper is foreign-ffi -> unsupported_capability with crate_id.
    {
        let tmp = TempDir::new("mc-helper-ffi");
        setup_workspace(&tmp, &["bundle", "app"]);
        write_bundle_files(&tmp, true, true);
        tmp.write(
            "bundle/Shed.toml",
            &manifest_for("foreign-ffi", "[crates.contracts]\nstatus = \"none\""),
        );
        tmp.write("app/crates/app/src/lib.rt", "pub fn run() {}\n");
        tmp.write("app/crates/app/CONTRACTS.lock", &sample_lock("demo_app", 1));
        tmp.write("app/Shed.toml", app_manifest);

        let out = run_shed(&[
            "verify",
            "--manifest-path",
            tmp.manifest().to_str().unwrap(),
            "--root",
            "demo/app",
            "--format",
            "json-v2",
        ]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_single_json_object(&stdout);
        assert!(
            stdout.contains("\"crate_id\": \"demo/bundle#helper\""),
            "{stdout}"
        );
        assert!(stdout.contains("\"phase\": \"policy\""), "{stdout}");
        assert!(
            stdout.contains("\"reason\": \"unsupported_capability\""),
            "{stdout}"
        );
    }

    // 3. Missing helper source_root AND missing extra source_root -> both collected!
    {
        let tmp = TempDir::new("mc-helper-missing-src");
        setup_workspace(&tmp, &["bundle", "app"]);
        write_bundle_files(&tmp, false, false);
        tmp.write(
            "bundle/Shed.toml",
            &manifest_for(
                "pure-rattle",
                "[crates.contracts]\nstatus = \"locked\"\nlock = \"crates/helper/CONTRACTS.lock\"\nitems = 1",
            ),
        );
        tmp.write("app/crates/app/src/lib.rt", "pub fn run() {}\n");
        tmp.write("app/crates/app/CONTRACTS.lock", &sample_lock("demo_app", 1));
        tmp.write("app/Shed.toml", app_manifest);

        let out = run_shed(&[
            "verify",
            "--manifest-path",
            tmp.manifest().to_str().unwrap(),
            "--root",
            "demo/app",
            "--format",
            "json-v2",
        ]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_single_json_object(&stdout);
        assert!(
            stdout.contains("\"crate_id\": \"demo/bundle#extra\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"crate_id\": \"demo/bundle#helper\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"reason\": \"missing_evidence\""),
            "{stdout}"
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("(2 blockers total)"), "stderr: {stderr}");
    }
}

#[test]
fn multi_crate_plan_json_v2_refuses_private_import_ambiguous_export_collision_and_cycle() {
    // 1. Private cross-package import refusal (`demo/bundle#helper`).
    {
        let tmp = TempDir::new("mc-priv-import");
        setup_workspace(&tmp, &["bundle", "app"]);
        write_bundle_files(&tmp, true, true);
        tmp.write(
            "bundle/Shed.toml",
            &bundle_manifest(
                "default_export = \"api\"",
                "pure-rattle",
                "[crates.contracts]\nstatus = \"locked\"\nlock = \"crates/helper/CONTRACTS.lock\"\nitems = 1",
            ),
        );
        tmp.write("app/crates/app/src/lib.rt", "pub fn run() {}\n");
        tmp.write(
            "app/Shed.toml",
            r#"schema = 2

[package]
id = "demo/app"
version = "0.1.0"
license = "MIT"
default_export = "app"

[dependencies]
"demo/bundle" = { version = "0.1.0", source = "workspace" }

[[crates]]
name = "app"
crate_name = "demo_app"
export = "public"
kind = "pure-rattle"
source_root = "crates/app/src/lib.rt"
bazel_target = "//app:demo_app"
external_deps = ["demo/bundle#helper"]
"#,
        );
        let out = run_shed(&[
            "plan",
            "--manifest-path",
            tmp.manifest().to_str().unwrap(),
            "--root",
            "demo/app",
            "--format",
            "json-v2",
        ]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_single_json_object(&stdout);
        assert!(
            stdout.contains("\"reason\": \"unsupported_capability\""),
            "{stdout}"
        );
        assert!(stdout.contains("\"phase\": \"policy\""), "{stdout}");
        assert!(
            stdout.contains("\"crate_id\": \"demo/bundle#helper\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"kind\": \"use_public_export\""),
            "{stdout}"
        );
    }

    // 2. Ambiguous export refusal (>1 public exports, no default_export).
    {
        let tmp = TempDir::new("mc-ambig-export");
        setup_workspace(&tmp, &["bundle", "app"]);
        write_bundle_files(&tmp, true, true);
        tmp.write(
            "bundle/Shed.toml",
            &bundle_manifest(
                "",
                "pure-rattle",
                "[crates.contracts]\nstatus = \"locked\"\nlock = \"crates/helper/CONTRACTS.lock\"\nitems = 1",
            ),
        );
        tmp.write("app/crates/app/src/lib.rt", "pub fn run() {}\n");
        tmp.write(
            "app/Shed.toml",
            r#"schema = 2

[package]
id = "demo/app"
version = "0.1.0"
license = "MIT"
default_export = "app"

[dependencies]
"demo/bundle" = { version = "0.1.0", source = "workspace" }

[[crates]]
name = "app"
crate_name = "demo_app"
export = "public"
kind = "pure-rattle"
source_root = "crates/app/src/lib.rt"
bazel_target = "//app:demo_app"
external_deps = ["demo/bundle"]
"#,
        );
        let out = run_shed(&[
            "plan",
            "--manifest-path",
            tmp.manifest().to_str().unwrap(),
            "--root",
            "demo/app",
            "--format",
            "json-v2",
        ]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_single_json_object(&stdout);
        assert!(
            stdout.contains("\"reason\": \"dependency_conflict\""),
            "{stdout}"
        );
        assert!(stdout.contains("\"phase\": \"plan\""), "{stdout}");
        assert!(
            stdout.contains("\"kind\": \"select_crate_export\""),
            "{stdout}"
        );
        assert!(stdout.contains("api, extra"), "{stdout}");
    }

    // 3. Physical crate_name collision across two private helpers.
    {
        let tmp = TempDir::new("mc-priv-collision");
        setup_workspace(&tmp, &["a", "b"]);
        tmp.write("a/crates/helper/src/lib.rt", "pub fn h() {}\n");
        tmp.write("a/crates/api/src/lib.rt", "pub fn api() {}\n");
        tmp.write(
            "a/Shed.toml",
            r#"schema = 2

[package]
id = "demo/a"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "helper_a"
crate_name = "shared_phys_helper"
export = "private"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//a:shared_phys_helper"

[[crates]]
name = "api"
crate_name = "demo_a_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//a:demo_a_api"
"#,
        );
        tmp.write("b/crates/helper/src/lib.rt", "pub fn h() {}\n");
        tmp.write("b/crates/api/src/lib.rt", "pub fn api() {}\n");
        tmp.write(
            "b/Shed.toml",
            r#"schema = 2

[package]
id = "demo/b"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "helper_b"
crate_name = "shared_phys_helper"
export = "private"
kind = "pure-rattle"
source_root = "crates/helper/src/lib.rt"
bazel_target = "//b:shared_phys_helper"

[[crates]]
name = "api"
crate_name = "demo_b_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//b:demo_b_api"
"#,
        );
        let out = run_shed(&[
            "plan",
            "--manifest-path",
            tmp.manifest().to_str().unwrap(),
            "--format",
            "json-v2",
        ]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_single_json_object(&stdout);
        assert!(
            stdout.contains("\"reason\": \"dependency_conflict\""),
            "{stdout}"
        );
        assert!(stdout.contains("\"phase\": \"manifest\""), "{stdout}");
        assert!(
            stdout.contains("\"crate_id\": \"demo/b#helper_b\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"package_id\": \"demo/b\""),
            "{stdout}"
        );
        assert!(stdout.contains("shared_phys_helper"), "{stdout}");
    }

    // 4. Crate-level cycle detection inside a single multi-crate package.
    {
        let tmp = TempDir::new("mc-crate-cycle");
        setup_workspace(&tmp, &["cyc"]);
        tmp.write("cyc/crates/a/src/lib.rt", "pub fn a() {}\n");
        tmp.write("cyc/crates/b/src/lib.rt", "pub fn b() {}\n");
        tmp.write(
            "cyc/Shed.toml",
            r#"schema = 2

[package]
id = "demo/cyc"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "a"
crate_name = "demo_cyc_a"
export = "public"
kind = "pure-rattle"
source_root = "crates/a/src/lib.rt"
bazel_target = "//cyc:demo_cyc_a"
deps = ["b"]

[[crates]]
name = "b"
crate_name = "demo_cyc_b"
export = "private"
kind = "pure-rattle"
source_root = "crates/b/src/lib.rt"
bazel_target = "//cyc:demo_cyc_b"
deps = ["a"]
"#,
        );
        let out = run_shed(&[
            "plan",
            "--manifest-path",
            tmp.manifest().to_str().unwrap(),
            "--root",
            "demo/cyc",
            "--format",
            "json-v2",
        ]);
        assert_eq!(out.status.code(), Some(1));
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_single_json_object(&stdout);
        assert!(
            stdout.contains("\"reason\": \"dependency_cycle\""),
            "{stdout}"
        );
        assert!(stdout.contains("\"phase\": \"plan\""), "{stdout}");
        assert!(
            stdout.contains("\"crate_id\": \"demo/cyc#a\""),
            "{stdout}"
        );
        assert!(
            stdout.contains("\"kind\": \"break_dependency_cycle\""),
            "{stdout}"
        );
    }
}
