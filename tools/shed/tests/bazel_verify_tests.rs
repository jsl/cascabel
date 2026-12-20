use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use shed::manifest::load_workspace;
use shed::pack::pack_workspace;
use shed::sha256::sha256_file;

const PINNED_BAZEL: &str = "9.3.1";
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let base = std::env::var_os("TMPDIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .expect("TMPDIR must be set for offline tests");
        assert!(
            base != Path::new("/tmp") && !base.starts_with("/tmp"),
            "tests must run with TMPDIR outside /tmp"
        );
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!(
            "shed-bverify-{}-{}-{}",
            label,
            std::process::id(),
            seq
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp dir under TMPDIR");
        TempDir { path: dir }
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&full, content).expect("write fixture file");
        full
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

fn shed_bin() -> &'static str {
    env!("CARGO_BIN_EXE_shed")
}

fn sample_lock(crate_name: &str) -> String {
    format!(
        "# contracts-lock 1\n# crate {}\ncrate\tallows\tnone\nitem\tok\t0123456789abcdef\town=0123456789abcdef\tcites=\n",
        crate_name
    )
}

fn init_fake_rattle_checkout(dir: &Path) -> String {
    fs::create_dir_all(dir.join("build")).expect("mkdir build");
    fs::write(
        dir.join("README.md"),
        format!("fake checkout {:?}", dir.file_name()),
    )
    .expect("write readme");
    fs::write(
        dir.join("build/rattle"),
        "#!/usr/bin/env bash\necho fake-rattle\n",
    )
    .expect("write fake compiler");
    fs::write(dir.join(".gitignore"), "build/\n").expect("write gitignore");

    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    run(&["init", "-q"]);
    run(&["add", "README.md", ".gitignore"]);
    run(&["commit", "-q", "-m", "pin"]);
    run(&["rev-parse", "HEAD"]).trim().to_string()
}

fn write_seven_pkg_fixture(
    root: &TempDir,
    rattle_commit: &str,
    civil_status: &str,
    csv_status: &str,
    money_status: &str,
) {
    root.write("LICENSE", "Fixture license");
    root.write(".bazelversion", &format!("{}\n", PINNED_BAZEL));
    // These synthetic packages use a mock lock checker alongside mock Bazel.
    // review_tests exercises the real checker with the Money source.
    root.write("tools/contracts/lock.py", "import sys, pathlib\nassert sys.argv[-1] == '--check'\nassert (pathlib.Path(sys.argv[1]) / 'CONTRACTS.lock').is_file()\n");
    root.write(
        "MODULE.bazel",
        &format!(
            "module(name = \"cascabel\")\nbazel_dep(name = \"rattle\")\ngit_override(\n    module_name = \"rattle\",\n    commit = \"{}\",\n    strip_prefix = \"rattle\",\n)\n",
            rattle_commit
        ),
    );
    root.write(
        ".bazelrc",
        "build --experimental_convenience_symlinks=ignore\n",
    );

    // Copy real trusted examples/shed_reports files from the repository.
    for rel in [
        "examples/shed_reports/BUILD.bazel",
        "examples/shed_reports/src/main.rs",
        "examples/shed_reports/smoke.sh",
    ] {
        let bytes = fs::read(repo_root().join(rel)).expect("read real shed_reports file");
        let dst = root.path.join(rel);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(dst, bytes).unwrap();
    }

    root.write(
        "Shed.toml",
        &format!(
            "schema = 1\n\n[workspace]\nname = \"cascabel\"\nmembers = [\"civil\", \"money\", \"pdf\", \"xlsx\", \"json\", \"ws\", \"csv\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\nmodule_bazel = \"MODULE.bazel\"\nbazelversion_file = \".bazelversion\"\n\n[policy]\nrequire_contract_locks = true\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = [\"pure-rattle\"]\n",
            rattle_commit, PINNED_BAZEL
        ),
    );

    let pkgs = [
        ("civil", "shed/civil", "cascabel_civil", civil_status, ""),
        ("csv", "shed/csv", "cascabel_csv", csv_status, ""),
        ("json", "shed/json", "cascabel_json", "locked", ""),
        ("money", "shed/money", "cascabel_money", money_status, ""),
        ("pdf", "shed/pdf", "cascabel_pdf", "locked", "\"shed/civil\" = { version = \"0.1.0\", source = \"workspace\" }\n"),
        ("ws", "shed/ws", "cascabel_ws", "locked", ""),
        ("xlsx", "shed/xlsx", "cascabel_xlsx", "locked", "\"shed/civil\" = { version = \"0.1.0\", source = \"workspace\" }\n\"shed/money\" = { version = \"0.1.0\", source = \"workspace\" }\n"),
    ];

    for (dir, id, crate_name, status, deps) in pkgs {
        let contract = if status == "locked" {
            root.write(&format!("{}/CONTRACTS.lock", dir), &sample_lock(crate_name));
            "lock = \"CONTRACTS.lock\"\nstatus = \"locked\"\nitems = 1\n"
        } else {
            "status = \"candidate-unreviewed\"\n"
        };
        root.write(
            &format!("{}/Shed.toml", dir),
            &format!(
                "schema = 1\n\n[package]\nid = \"{}\"\ncrate_name = \"{}\"\nversion = \"0.1.0\"\nlicense = \"MIT OR Apache-2.0\"\nkind = \"pure-rattle\"\nsource_root = \"src/lib.rt\"\nbazel_target = \"//{}:{}\"\nrattle_std = true\nexclude = [\"tests\"]\n\n[contracts]\n{}\n[dependencies]\n{}",
                id, crate_name, dir, crate_name, contract, deps
            ),
        );
        root.write(&format!("{}/src/lib.rt", dir), "pub fn ok() -> u32 { 1 }\n");
        root.write(&format!("{}/specs/Lib.antt", dir), "spec ok {}\n");
        root.write(&format!("{}/proofs/Lib.antt", dir), "proof ok {}\n");
    }
}

fn write_fake_bazel(
    dir: &TempDir,
    reported_version: &str,
    record_file: &Path,
    expected_bin_hash_file: &Path,
    fail_smoke_binary: bool,
) -> PathBuf {
    let self_check_rc = if fail_smoke_binary {
        "exit 1"
    } else {
        "exit 0"
    };
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
echo "ARGS:$*" >> "{record}"
echo "CWD:$PWD" >> "{record}"
echo "TMPDIR:${{TMPDIR:-}}" >> "{record}"
if [ "${{1:-}}" = "--version" ]; then
    echo "bazel {ver}"
    exit 0
fi
out_base=""
if [[ "${{1:-}}" == --output_base=* ]]; then
    out_base="${{1#--output_base=}}"
    shift
fi
sub="${{1:-}}"
shift || true
case "$sub" in
    build)
        if [[ -d lib_cascabel_xlsx ]]; then
            cat lib_cascabel_xlsx/BUILD.bazel >> "{record}"
            exit 0
        fi
        # Snapshot generated BUILD.bazel files from scratch workspace for test assertions.
        for pkg in civil csv json money pdf ws xlsx; do
            echo "BUILD:$pkg:$(tr '\n' '|' < "$PWD/$pkg/BUILD.bazel")" >> "{record}"
        done
        execroot="$out_base/execroot/_main"
        bin="$execroot/bazel-out/k8-fastbuild/bin/examples/shed_reports/shed_reports"
        mkdir -p "$(dirname "$bin")"
        cat > "$bin" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
case "${{1:-}}" in
  --self-check) {self_check_rc} ;;
  pdf) printf '%%PDF-1.4\ndeterministic\n%%%%EOF\n' > "$2" ;;
  xlsx) printf 'PK\x03\x04xl/worksheets/sheet2.xml\n' > "$2" ;;
  *) exit 2 ;;
esac
EOF
        chmod +x "$bin"
        printf '%s' "$bin" > "{bin_out}"
        ;;
    info)
        echo "$out_base/execroot/_main"
        ;;
    cquery)
        echo "bazel-out/k8-fastbuild/bin/examples/shed_reports/shed_reports"
        ;;
    shutdown)
        echo "SHUTDOWN:$out_base" >> "{record}"
        ;;
    *)
        echo "unexpected subcommand: $sub" >&2
        exit 2
        ;;
esac
"#,
        record = record_file.display(),
        ver = reported_version,
        self_check_rc = self_check_rc,
        bin_out = expected_bin_hash_file.display(),
    );
    let path = dir.write("fake-bazel.sh", &script);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn parse_json_via_python(json: &str) -> String {
    let out = Command::new("python3")
        .args([
            "-c",
            "import json,sys; d=json.load(sys.stdin); print(json.dumps(d, sort_keys=True))",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(json.as_bytes())?;
            c.wait_with_output()
        })
        .expect("run python3 json check");
    assert!(
        out.status.success(),
        "invalid JSON: {}\n{}",
        json,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn verify_bazel_locked_end_to_end_candidates_and_real_smoke() {
    let td = TempDir::new("e2e-cand");
    let rattle_dir = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&rattle_dir);
    let compiler_sha = sha256_file(&rattle_dir.join("build/rattle")).unwrap();

    let fake_root = TempDir::new("root-cand");
    write_seven_pkg_fixture(
        &fake_root,
        &commit,
        "candidate-unreviewed",
        "locked",
        "locked",
    );

    let pack_dir = td.path.join("pack");
    let lockfile = pack_dir.join("Shed.lock");
    let ws = load_workspace(&fake_root.path.join("Shed.toml")).unwrap();
    pack_workspace(&ws, &[], &pack_dir, Some(&lockfile)).unwrap();
    let lock_sha = sha256_file(&lockfile).unwrap();

    let scratch_tmp = td.path.join("scratch-tmp");
    fs::create_dir_all(&scratch_tmp).unwrap();
    let record = td.path.join("bazel.log");
    let bin_path_file = td.path.join("bin.path");
    let fake_bazel = write_fake_bazel(&td, PINNED_BAZEL, &record, &bin_path_file, false);

    // 1. Default refuses the unapproved Civil candidate.
    let refused = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--trusted-root",
            fake_root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &scratch_tmp)
        .env("RATTLE_CHECKOUT", &rattle_dir)
        .env("BAZEL", &fake_bazel)
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("shed/civil"));

    // 2. Explicit --allow-candidates succeeds, runs real smoke.sh, emits compact JSON report.
    let ok = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--cascabel-root",
            fake_root.path.to_str().unwrap(),
            "--allow-candidates",
        ])
        .env("TMPDIR", &scratch_tmp)
        .env("RATTLE_CHECKOUT", &rattle_dir)
        .env("BAZEL", &fake_bazel)
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8(ok.stdout).unwrap();
    let _canonical = parse_json_via_python(&stdout);

    assert!(stdout.contains(&format!("\"lockfile_sha256\": \"{}\"", lock_sha)));
    assert!(stdout.contains(&format!("\"rattle_commit\": \"{}\"", commit)));
    assert!(stdout.contains(&format!("\"compiler_sha256\": \"{}\"", compiler_sha)));
    assert!(stdout.contains("\"bazel_version\": \"9.3.1\""));
    assert!(stdout.contains("\"repository_disable_download\": true"));
    assert!(stdout.contains("\"allow_candidates\": true"));
    assert!(stdout.contains("\"//examples/shed_reports:shed_reports\""));
    assert!(stdout.contains("\"exercised_packages\": [\"shed/civil\", \"shed/money\", \"shed/pdf\", \"shed/xlsx\"]"));
    assert!(stdout.contains(
        "\"built_only_packages\": [\"shed/csv\", \"shed/json\", \"shed/ws\"]"
    ));
    assert!(stdout.contains("\"all_contracts_approved\": false"));
    assert!(stdout.contains("\"unapproved_candidates\": [\"shed/civil\"]"));
    assert!(stdout.contains("\"approved_for_release\": false"));
    assert!(stdout.contains("\"authorizes_publish\": false"));
    assert!(stdout.contains("\"signed\": false"));

    // Verify Bazel flags, fixed generated BUILD files, shutdown, and scratch cleanup.
    let log = fs::read_to_string(&record).unwrap();
    assert!(log.contains("--repository_disable_download"));
    assert!(log.contains(&format!(
        "--override_module=rattle={}",
        fs::canonicalize(&rattle_dir).unwrap().display()
    )));
    assert!(log.contains("--output_groups=default"));
    assert!(log.contains("//civil:cascabel_civil //csv:cascabel_csv //json:cascabel_json //money:cascabel_money //pdf:cascabel_pdf //ws:cascabel_ws //xlsx:cascabel_xlsx //examples/shed_reports:shed_reports"));
    assert!(log.contains("BUILD:pdf:load(\"@rattle//bazel:rules.bzl\", \"rattle_library\")||rattle_library(|    name = \"cascabel_pdf\",|    deps = [|        \"//civil:cascabel_civil\",|        \"@rattle//library/std\",|    ],|    visibility = [\"//visibility:public\"],|)|"));
    assert!(log.contains("BUILD:xlsx:load(\"@rattle//bazel:rules.bzl\", \"rattle_library\")||rattle_library(|    name = \"cascabel_xlsx\",|    deps = [|        \"//civil:cascabel_civil\",|        \"//money:cascabel_money\",|        \"@rattle//library/std\",|    ],|    visibility = [\"//visibility:public\"],|)|"));
    assert!(log.contains("SHUTDOWN:"));
    assert!(
        fs::read_dir(&scratch_tmp).unwrap().next().is_none(),
        "scratch dir must be cleaned up"
    );
}

#[test]
fn verify_bazel_locked_all_approved_without_allow_candidates_still_separates_approval_and_publish()
{
    let td = TempDir::new("e2e-approved");
    let rattle_dir = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&rattle_dir);

    let fake_root = TempDir::new("root-approved");
    write_seven_pkg_fixture(&fake_root, &commit, "locked", "locked", "locked");

    let pack_dir = td.path.join("pack");
    let lockfile = pack_dir.join("Shed.lock");
    let ws = load_workspace(&fake_root.path.join("Shed.toml")).unwrap();
    pack_workspace(&ws, &[], &pack_dir, Some(&lockfile)).unwrap();

    let scratch_tmp = td.path.join("scratch-tmp");
    fs::create_dir_all(&scratch_tmp).unwrap();
    let record = td.path.join("bazel.log");
    let bin_path_file = td.path.join("bin.path");
    let fake_bazel = write_fake_bazel(&td, PINNED_BAZEL, &record, &bin_path_file, false);

    let ok = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--cascabel-root",
            fake_root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &scratch_tmp)
        .env("RATTLE_CHECKOUT", &rattle_dir)
        .env("BAZEL", &fake_bazel)
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8(ok.stdout).unwrap();
    let _ = parse_json_via_python(&stdout);
    assert!(stdout.contains("\"allow_candidates\": false"));
    assert!(stdout.contains("\"all_contracts_approved\": true"));
    assert!(stdout.contains("\"unapproved_candidates\": []"));
    assert!(stdout.contains("\"approved_for_release\": false"));
    assert!(stdout.contains("\"authorizes_publish\": false"));
    assert!(stdout.contains("\"signed\": false"));
}

#[test]
fn allow_candidates_refuses_non_civil_candidates_and_real_repo_default_refuses() {
    let td = TempDir::new("narrow-cand");
    let rattle_dir = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&rattle_dir);
    let scratch_tmp = td.path.join("scratch-tmp");
    fs::create_dir_all(&scratch_tmp).unwrap();

    // The rehearsal exception is limited to Civil, including for old CSV archives.
    for (rejected, csv_status, money_status) in [
        ("money", "locked", "candidate-unreviewed"),
        ("csv", "candidate-unreviewed", "locked"),
    ] {
        let fake_root = TempDir::new("root-bad-cand");
        write_seven_pkg_fixture(
            &fake_root,
            &commit,
            "candidate-unreviewed",
            csv_status,
            money_status,
        );
        let pack_dir = td.path.join(format!("pack-{rejected}"));
        let lockfile = pack_dir.join("Shed.lock");
        let ws = load_workspace(&fake_root.path.join("Shed.toml")).unwrap();
        pack_workspace(&ws, &[], &pack_dir, Some(&lockfile)).unwrap();

        let out = Command::new(shed_bin())
            .args([
                "verify",
                "--bazel",
                "--locked",
                "--pack-dir",
                pack_dir.to_str().unwrap(),
                "--lockfile",
                lockfile.to_str().unwrap(),
                "--cascabel-root",
                fake_root.path.to_str().unwrap(),
                "--allow-candidates",
            ])
            .env("TMPDIR", &scratch_tmp)
            .env("RATTLE_CHECKOUT", &rattle_dir)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains(&format!("shed/{rejected}")));
    }

    // Real Cascabel 7-package pack: default refuses civil, and plain verify remains preflight.
    let real_pack = td.path.join("real-pack");
    let real_lock = real_pack.join("Shed.lock");
    let real_ws = load_workspace(&repo_root().join("Shed.toml")).unwrap();
    pack_workspace(&real_ws, &[], &real_pack, Some(&real_lock)).unwrap();

    let real_refused = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            real_pack.to_str().unwrap(),
            "--lockfile",
            real_lock.to_str().unwrap(),
        ])
        .current_dir(repo_root())
        .env("TMPDIR", &scratch_tmp)
        .output()
        .unwrap();
    assert_eq!(real_refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&real_refused.stderr).contains("shed/civil"));

    // Plain verify explicitly reports preflight mode and refuses --allow-candidates.
    let preflight = Command::new(shed_bin())
        .args([
            "verify",
            "--manifest-path",
            repo_root().join("Shed.toml").to_str().unwrap(),
            "--root",
            "shed/money",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(preflight.status.success());
    let pre_out = String::from_utf8(preflight.stdout).unwrap();
    assert!(pre_out.contains("\"mode\": \"preflight\""));
    assert!(pre_out.contains("\"proof_verdict\": \"not-run-in-m0\""));

    let bad_flag = Command::new(shed_bin())
        .args(["verify", "--allow-candidates"])
        .output()
        .unwrap();
    assert_eq!(bad_flag.status.code(), Some(2));
}

#[test]
fn rejects_slash_tmp_wrong_rattle_commit_dirty_rattle_wrong_bazel_version_and_smoke_failure() {
    let td = TempDir::new("neg");
    let rattle_dir = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&rattle_dir);
    let fake_root = TempDir::new("root-neg");
    write_seven_pkg_fixture(&fake_root, &commit, "locked", "locked", "locked");

    let pack_dir = td.path.join("pack");
    let lockfile = pack_dir.join("Shed.lock");
    let ws = load_workspace(&fake_root.path.join("Shed.toml")).unwrap();
    pack_workspace(&ws, &[], &pack_dir, Some(&lockfile)).unwrap();

    let scratch_tmp = td.path.join("scratch-tmp");
    fs::create_dir_all(&scratch_tmp).unwrap();
    let record = td.path.join("bazel.log");
    let bin_file = td.path.join("bin.path");

    // 1. Refuse TMPDIR=/tmp.
    let slash_tmp = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--cascabel-root",
            fake_root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", "/tmp")
        .env("RATTLE_CHECKOUT", &rattle_dir)
        .output()
        .unwrap();
    assert_eq!(slash_tmp.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&slash_tmp.stderr).contains("/tmp"));

    // 2. Refuse missing --locked.
    let unlocked = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(unlocked.status.code(), Some(2));

    // 3. Refuse wrong Bazel version.
    let bad_bazel = write_fake_bazel(&td, "8.0.0", &record, &bin_file, false);
    let ver_err = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--cascabel-root",
            fake_root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &scratch_tmp)
        .env("RATTLE_CHECKOUT", &rattle_dir)
        .env("BAZEL", &bad_bazel)
        .output()
        .unwrap();
    assert_eq!(ver_err.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&ver_err.stderr).contains("bazel_version"));

    // 4. Refuse smoke test failure (no JSON emitted).
    let fail_smoke_bazel = write_fake_bazel(&td, PINNED_BAZEL, &record, &bin_file, true);
    let smoke_err = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--cascabel-root",
            fake_root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &scratch_tmp)
        .env("RATTLE_CHECKOUT", &rattle_dir)
        .env("BAZEL", &fail_smoke_bazel)
        .output()
        .unwrap();
    assert_eq!(smoke_err.status.code(), Some(1));
    assert!(smoke_err.stdout.is_empty());
    assert!(String::from_utf8_lossy(&smoke_err.stderr).contains("smoke"));

    // 5. Refuse dirty RATTLE_CHECKOUT.
    fs::write(rattle_dir.join("README.md"), "modified!\n").unwrap();
    let dirty_err = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--cascabel-root",
            fake_root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &scratch_tmp)
        .env("RATTLE_CHECKOUT", &rattle_dir)
        .output()
        .unwrap();
    assert_eq!(dirty_err.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&dirty_err.stderr).contains("uncommitted"));

    // 6. Refuse wrong RATTLE_CHECKOUT commit SHA.
    let other_rattle = td.path.join("other-rattle");
    let _other_commit = init_fake_rattle_checkout(&other_rattle);
    let commit_err = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--pack-dir",
            pack_dir.to_str().unwrap(),
            "--lockfile",
            lockfile.to_str().unwrap(),
            "--cascabel-root",
            fake_root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &scratch_tmp)
        .env("RATTLE_CHECKOUT", &other_rattle)
        .output()
        .unwrap();
    assert_eq!(commit_err.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&commit_err.stderr).contains("rattle_commit"));
}

#[test]
fn libraries_only_replays_a_trusted_transitive_subset_and_detects_drift() {
    let td = TempDir::new("libs");
    let checkout = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&checkout);
    let root = TempDir::new("libs-root");
    write_seven_pkg_fixture(&root, &commit, "locked", "locked", "locked");
    for rel in ["money/Shed.toml", "xlsx/Shed.toml"] {
        let contents = fs::read_to_string(root.path.join(rel)).unwrap();
        root.write(rel, &contents.replace("shed/money", "curated/sample")
            .replace("cascabel_money", "neutral_money"));
    }
    root.write("money/CONTRACTS.lock", &sample_lock("neutral_money"));
    let pack = td.path.join("pack");
    let lock = pack.join("Shed.lock");
    let ws = load_workspace(&root.path.join("Shed.toml")).unwrap();
    pack_workspace(&ws, &["shed/xlsx".into()], &pack, Some(&lock)).unwrap();
    let record = td.path.join("bazel.log");
    let bazel = write_fake_bazel(&td, PINNED_BAZEL, &record, &td.path.join("bin"), false);
    let run = |flags: &[&str]| {
        Command::new(shed_bin())
            .args(["verify", "--bazel", "--locked"])
            .args(flags)
            .arg("--pack-dir").arg(&pack)
            .arg("--lockfile").arg(&lock)
            .arg("--trusted-root").arg(&root.path)
            .env("TMPDIR", &td.path)
            .env("RATTLE_CHECKOUT", &checkout)
            .env("BAZEL", &bazel)
            .output().unwrap()
    };
    assert!(!run(&[]).status.success());
    assert!(!run(&["--libraries-only", "--allow-candidates"]).status.success());
    let result = run(&["--libraries-only"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let output = String::from_utf8(result.stdout).unwrap();
    let _ = parse_json_via_python(&output);
    assert!(output.contains("\"passed\": null"));
    assert!(output.contains("\"exercised_packages\": []"));
    assert!(output.contains("\"authorizes_publish\": false"));
    let calls = fs::read_to_string(&record).unwrap();
    assert!(calls.contains("\"//lib_neutral_money:neutral_money\""));
    assert!(!calls.contains("shed_reports"));
    root.write("money/src/lib.rt", "pub fn ok() -> u32 { 2 }\n");
    assert!(!run(&["--libraries-only"]).status.success());
    assert_eq!(calls, fs::read_to_string(record).unwrap());
}
