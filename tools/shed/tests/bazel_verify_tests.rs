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

fn write_multicrate_v2_fixture(
    root: &TempDir,
    rattle_commit: &str,
    license: &str,
    helper_kind: &str,
    helper_status: &str,
    helper_const_eval: bool,
) {
    root.write("LICENSE", "Fixture MIT License\n");
    root.write(".bazelversion", &format!("{}\n", PINNED_BAZEL));
    root.write(
        "tools/contracts/lock.py",
        "import sys, pathlib\nassert sys.argv[-1] == '--check'\nlock = pathlib.Path(sys.argv[sys.argv.index('--lock') + 1]) if '--lock' in sys.argv else (pathlib.Path(sys.argv[1]) / 'CONTRACTS.lock')\nassert lock.is_file(), f'missing {lock}'\n",
    );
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
    let allowed_kinds = if helper_kind == "pure-rattle" {
        "[\"pure-rattle\"]"
    } else {
        "[\"pure-rattle\", \"foreign-ffi\"]"
    };
    let require_locks = helper_status == "locked";
    root.write(
        "Shed.toml",
        &format!(
            "schema = 2\n\n[workspace]\nname = \"mc-verify\"\nmembers = [\"report\", \"consumer\"]\n\n[toolchain]\nrattle_commit = \"{}\"\nbazel_version = \"{}\"\nmodule_bazel = \"MODULE.bazel\"\nbazelversion_file = \".bazelversion\"\n\n[policy]\nrequire_contract_locks = {}\nallow_package_axioms = false\nallow_package_unproved_modules = false\nallowed_kinds = {}\n",
            rattle_commit, PINNED_BAZEL, require_locks, allowed_kinds
        ),
    );

    let helper_contract = if helper_status == "locked" {
        root.write(
            "report/crates/shared/CONTRACTS.lock",
            &sample_lock("mc_shared"),
        );
        "contracts = { lock = \"crates/shared/CONTRACTS.lock\", status = \"locked\", items = 1 }"
    } else {
        "contracts = { status = \"candidate-unreviewed\" }"
    };
    root.write(
        "report/Shed.toml",
        &format!(
            r#"schema = 2

[package]
id = "acme/report"
version = "0.1.0"
license = "{license}"
default_export = "api"

[[crates]]
name = "shared"
crate_name = "mc_shared"
export = "private"
kind = "{helper_kind}"
source_root = "crates/shared/src/lib.rt"
bazel_target = "//report/crates/shared:mc_shared"
const_eval = {helper_const_eval}
{helper_contract}

[[crates]]
name = "left"
crate_name = "mc_left"
export = "private"
kind = "pure-rattle"
source_root = "crates/left/src/lib.rt"
bazel_target = "//report/crates/left:mc_left"
deps = ["shared"]
contracts = {{ lock = "crates/left/CONTRACTS.lock", status = "locked", items = 1 }}

[[crates]]
name = "right"
crate_name = "mc_right"
export = "private"
kind = "pure-rattle"
source_root = "crates/right/src/lib.rt"
bazel_target = "//report/crates/right:mc_right"
deps = ["shared"]
contracts = {{ lock = "crates/right/CONTRACTS.lock", status = "locked", items = 1 }}

[[crates]]
name = "unused_helper"
crate_name = "mc_unused"
export = "private"
kind = "pure-rattle"
source_root = "crates/unused_helper/src/lib.rt"
bazel_target = "//report/crates/unused_helper:mc_unused"
contracts = {{ lock = "crates/unused_helper/CONTRACTS.lock", status = "locked", items = 1 }}

[[crates]]
name = "api"
crate_name = "mc_report_api"
export = "public"
kind = "pure-rattle"
source_root = "crates/api/src/lib.rt"
bazel_target = "//report/crates/api:mc_report_api"
deps = ["left", "right"]
contracts = {{ lock = "crates/api/CONTRACTS.lock", status = "locked", items = 1 }}
"#
        ),
    );
    root.write("report/crates/shared/src/lib.rt", "pub fn s() -> u64 { 1 }\n");
    root.write("report/crates/left/src/lib.rt", "pub fn l() -> u64 { 2 }\n");
    root.write("report/crates/left/specs/Left.antt", "spec left_ok {}\n");
    root.write("report/crates/right/src/lib.rt", "pub fn r() -> u64 { 3 }\n");
    root.write("report/crates/right/proofs/Right.antt", "proof right_ok {}\n");
    root.write(
        "report/crates/unused_helper/src/lib.rt",
        "pub fn u() -> u64 { 4 }\n",
    );
    root.write("report/crates/api/src/lib.rt", "pub fn api() -> u64 { 5 }\n");
    root.write("report/crates/left/CONTRACTS.lock", &sample_lock("mc_left"));
    root.write("report/crates/right/CONTRACTS.lock", &sample_lock("mc_right"));
    root.write(
        "report/crates/unused_helper/CONTRACTS.lock",
        &sample_lock("mc_unused"),
    );
    root.write("report/crates/api/CONTRACTS.lock", &sample_lock("mc_report_api"));

    root.write(
        "consumer/Shed.toml",
        r#"schema = 2

[package]
id = "acme/consumer"
version = "0.1.0"
license = "MIT"

[[crates]]
name = "app_lib"
crate_name = "mc_consumer"
export = "public"
kind = "pure-rattle"
source_root = "crates/app_lib/src/lib.rt"
bazel_target = "//consumer/crates/app_lib:mc_consumer"
external_deps = ["acme/report#api"]
contracts = { lock = "crates/app_lib/CONTRACTS.lock", status = "locked", items = 1 }

[dependencies]
"acme/report" = { version = "0.1.0", source = "workspace", exports = ["api"] }
"#,
    );
    root.write(
        "consumer/crates/app_lib/src/lib.rt",
        "pub fn run() -> u64 { 9 }\n",
    );
    root.write(
        "consumer/crates/app_lib/CONTRACTS.lock",
        &sample_lock("mc_consumer"),
    );
}

fn write_mc_fake_bazel(dir: &TempDir, record_file: &Path) -> PathBuf {
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
echo "ARGS:$*" >> "{record}"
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
        find lib_* -name BUILD.bazel | sort | while read -r bf; do
            echo "=== $bf ===" >> "{record}"
            cat "$bf" >> "{record}"
        done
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
        ver = PINNED_BAZEL,
    );
    let path = dir.write("fake-mc-bazel.sh", &script);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn multicrate_v2_libraries_only_generates_explicit_visibility_and_builds_all_helpers() {
    let td = TempDir::new("mc-libs-ok");
    let checkout = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&checkout);
    let root = TempDir::new("mc-libs-root");
    write_multicrate_v2_fixture(&root, &commit, "MIT OR Apache-2.0", "pure-rattle", "locked", false);

    let pack = td.path.join("pack");
    let lock = pack.join("Shed.lock");
    let ws = load_workspace(&root.path.join("Shed.toml")).unwrap();
    let packed = pack_workspace(&ws, &["acme/consumer".into()], &pack, Some(&lock)).unwrap();
    assert_eq!(packed.lock.schema, 2);

    // Direct API test: render_trusted_workspace_builds emits per-crate subpackage BUILD.bazel
    // files with crate-relative specs/proofs and strict sibling-only private visibility.
    let rendered = shed::bazel_verify::render_trusted_workspace_builds(&packed.lock, true).unwrap();
    let shared_build = &rendered["lib_mc_report_api/crates/shared"];
    assert!(shared_build.contains("name = \"mc_shared\""));
    assert!(shared_build.contains("root = \"src/lib.rt\""));
    assert!(shared_build.contains("visibility = [\"//lib_mc_report_api/crates/left:__pkg__\", \"//lib_mc_report_api/crates/right:__pkg__\"]"));
    let api_build = &rendered["lib_mc_report_api/crates/api"];
    assert!(api_build.contains("name = \"mc_report_api\""));
    assert!(api_build.contains("visibility = [\"//visibility:public\"]"));
    assert!(api_build.contains("\"//lib_mc_report_api/crates/left:mc_left\""));
    assert!(api_build.contains("\"//lib_mc_report_api/crates/right:mc_right\""));
    let unused_build = &rendered["lib_mc_report_api/crates/unused_helper"];
    assert!(unused_build.contains("name = \"mc_unused\""));
    assert!(unused_build.contains("visibility = [\"//lib_mc_report_api/crates/unused_helper:__pkg__\"]"));
    let left_build = &rendered["lib_mc_report_api/crates/left"];
    assert!(left_build.contains("specs = [\n        \"specs/Left.antt\",\n    ],"));
    let right_build = &rendered["lib_mc_report_api/crates/right"];
    assert!(right_build.contains("proofs = [\n        \"proofs/Right.antt\",\n    ],"));
    assert!(!api_build.contains("proved = False"));
    let consumer_build = &rendered["lib_mc_consumer/crates/app_lib"];
    assert!(consumer_build.contains("\"//lib_mc_report_api/crates/api:mc_report_api\""));
    assert!(rendered["lib_mc_report_api"].contains("crates live in subpackages"));

    // End-to-end CLI `verify --bazel --locked --libraries-only` on v2 lock.
    let record = td.path.join("bazel.log");
    let bazel = write_mc_fake_bazel(&td, &record);
    let out = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--libraries-only",
            "--pack-dir",
            pack.to_str().unwrap(),
            "--lockfile",
            lock.to_str().unwrap(),
            "--trusted-root",
            root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &td.path)
        .env("RATTLE_CHECKOUT", &checkout)
        .env("BAZEL", &bazel)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let _ = parse_json_via_python(&stdout);
    assert!(stdout.contains("\"mode\": \"bazel-libraries\""));
    assert!(stdout.contains("\"passed\": null"));
    assert!(stdout.contains("\"approved_for_release\": false"));
    assert!(stdout.contains("\"authorizes_publish\": false"));
    assert!(stdout.contains("\"signed\": false"));
    // Every shipped crate (public + all private helpers including unused) must be built!
    for tgt in [
        "//lib_mc_report_api/crates/shared:mc_shared",
        "//lib_mc_report_api/crates/left:mc_left",
        "//lib_mc_report_api/crates/right:mc_right",
        "//lib_mc_report_api/crates/unused_helper:mc_unused",
        "//lib_mc_report_api/crates/api:mc_report_api",
        "//lib_mc_consumer/crates/app_lib:mc_consumer",
    ] {
        assert!(stdout.contains(&format!("\"{}\"", tgt)), "missing target {tgt} in {stdout}");
    }

    let log = fs::read_to_string(&record).unwrap();
    assert!(log.contains("--output_groups=default"));
    assert!(log.contains("--repository_disable_download"));
    assert!(log.contains("visibility = [\"//lib_mc_report_api/crates/left:__pkg__\", \"//lib_mc_report_api/crates/right:__pkg__\"]"));
    assert!(log.contains("visibility = [\"//lib_mc_report_api/crates/unused_helper:__pkg__\"]"));
    assert!(log.contains("visibility = [\"//visibility:public\"]"));
    assert!(log.contains("\"//lib_mc_report_api/crates/shared:mc_shared\""));
    assert!(log.contains("\"//lib_mc_report_api/crates/left:mc_left\""));
    assert!(log.contains("\"//lib_mc_report_api/crates/right:mc_right\""));
    assert!(log.contains("\"//lib_mc_report_api/crates/api:mc_report_api\""));
    assert!(log.contains("SHUTDOWN:"));

    // Altered helper CONTRACTS.lock (same source, mismatched lock vs trusted root) must fail.
    let mut altered = fs::read_to_string(root.path.join("report/crates/shared/CONTRACTS.lock")).unwrap();
    altered.push_str("# tampered\n");
    root.write("report/crates/shared/CONTRACTS.lock", &altered);
    let bad_lock = Command::new(shed_bin())
        .args([
            "verify",
            "--bazel",
            "--locked",
            "--libraries-only",
            "--pack-dir",
            pack.to_str().unwrap(),
            "--lockfile",
            lock.to_str().unwrap(),
            "--trusted-root",
            root.path.to_str().unwrap(),
        ])
        .env("TMPDIR", &td.path)
        .env("RATTLE_CHECKOUT", &checkout)
        .env("BAZEL", &bazel)
        .output()
        .unwrap();
    assert_eq!(bad_lock.status.code(), Some(1));
}

#[test]
fn multicrate_v2_libraries_only_refuses_hidden_foreign_unreviewed_licensed_and_allow_candidates() {
    let td = TempDir::new("mc-libs-refuse");
    let checkout = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&checkout);
    let record = td.path.join("bazel.log");
    let bazel = write_mc_fake_bazel(&td, &record);

    let run_verify = |root: &Path, pack: &Path, lock: &Path, extra: &[&str]| {
        Command::new(shed_bin())
            .args(["verify", "--bazel", "--locked", "--libraries-only"])
            .args(extra)
            .args([
                "--pack-dir",
                pack.to_str().unwrap(),
                "--lockfile",
                lock.to_str().unwrap(),
                "--trusted-root",
                root.to_str().unwrap(),
            ])
            .env("TMPDIR", &td.path)
            .env("RATTLE_CHECKOUT", &checkout)
            .env("BAZEL", &bazel)
            .output()
            .unwrap()
    };

    // (a) Hidden foreign-ffi private helper under a pure-rattle public crate.
    let r_ffi = TempDir::new("mc-ffi");
    write_multicrate_v2_fixture(&r_ffi, &commit, "MIT", "foreign-ffi", "locked", false);
    let p_ffi = td.path.join("pack-ffi");
    let l_ffi = p_ffi.join("Shed.lock");
    let ws_ffi = load_workspace(&r_ffi.path.join("Shed.toml")).unwrap();
    pack_workspace(&ws_ffi, &["acme/consumer".into()], &p_ffi, Some(&l_ffi)).unwrap();
    let out_ffi = run_verify(&r_ffi.path, &p_ffi, &l_ffi, &[]);
    assert_eq!(out_ffi.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out_ffi.stderr).contains("foreign-ffi"),
        "stderr: {}",
        String::from_utf8_lossy(&out_ffi.stderr)
    );

    // (b) Unreviewed private helper under a locked public crate (and --allow-candidates refused!).
    let r_unrev = TempDir::new("mc-unrev");
    write_multicrate_v2_fixture(&r_unrev, &commit, "MIT", "pure-rattle", "candidate-unreviewed", false);
    let p_unrev = td.path.join("pack-unrev");
    let l_unrev = p_unrev.join("Shed.lock");
    let ws_unrev = load_workspace(&r_unrev.path.join("Shed.toml")).unwrap();
    pack_workspace(&ws_unrev, &["acme/consumer".into()], &p_unrev, Some(&l_unrev)).unwrap();
    let out_unrev = run_verify(&r_unrev.path, &p_unrev, &l_unrev, &[]);
    assert_eq!(out_unrev.status.code(), Some(1));
    let out_unrev_cand = run_verify(&r_unrev.path, &p_unrev, &l_unrev, &["--allow-candidates"]);
    assert_eq!(out_unrev_cand.status.code(), Some(1));

    // (c) License-blocked (GPL-3.0-only and MPL-2.0) packages.
    for bad_lic in ["GPL-3.0-only", "MPL-2.0"] {
        let r_lic = TempDir::new("mc-lic");
        write_multicrate_v2_fixture(&r_lic, &commit, bad_lic, "pure-rattle", "locked", false);
        let p_lic = td.path.join(format!("pack-{}", bad_lic.replace('.', "_")));
        let l_lic = p_lic.join("Shed.lock");
        let ws_lic = load_workspace(&r_lic.path.join("Shed.toml")).unwrap();
        pack_workspace(&ws_lic, &["acme/consumer".into()], &p_lic, Some(&l_lic)).unwrap();
        let out_lic = run_verify(&r_lic.path, &p_lic, &l_lic, &[]);
        assert_eq!(out_lic.status.code(), Some(1), "license {bad_lic} should be refused");
    }

    // (d) const_eval = true helper refused in --libraries-only.
    let r_ce = TempDir::new("mc-ce");
    write_multicrate_v2_fixture(&r_ce, &commit, "MIT", "pure-rattle", "locked", true);
    let p_ce = td.path.join("pack-ce");
    let l_ce = p_ce.join("Shed.lock");
    let ws_ce = load_workspace(&r_ce.path.join("Shed.toml")).unwrap();
    pack_workspace(&ws_ce, &["acme/consumer".into()], &p_ce, Some(&l_ce)).unwrap();
    let out_ce = run_verify(&r_ce.path, &p_ce, &l_ce, &[]);
    assert_eq!(out_ce.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out_ce.stderr).contains("const_eval"));

    // Bazel must NEVER have been invoked for any of the refused cases!
    assert!(!record.exists(), "fake Bazel should not have been called");
}

#[test]
fn multicrate_v2_refuses_publisher_build_and_script_files_in_stage() {
    let td = TempDir::new("mc-build-refuse");
    let checkout = td.path.join("rattle");
    let commit = init_fake_rattle_checkout(&checkout);
    let root = TempDir::new("mc-build-root");
    write_multicrate_v2_fixture(&root, &commit, "MIT", "pure-rattle", "locked", false);
    let pack = td.path.join("pack");
    let lock = pack.join("Shed.lock");
    let ws = load_workspace(&root.path.join("Shed.toml")).unwrap();
    let rep = pack_workspace(&ws, &["acme/consumer".into()], &pack, Some(&lock)).unwrap();

    // Inject forbidden files into forged archive + lock and confirm sync_locked / verify refuse.
    for forbidden in [
        "crates/shared/src/BUILD.bazel",
        "crates/shared/src/helper.bzl",
        "crates/shared/src/run.sh",
        "crates/shared/src/gen.py",
        "crates/shared/src/shim.c",
        "crates/shared/src/shim.cc",
        "crates/shared/src/shim.h",
    ] {
        let forged_pack = TempDir::new("mc-forged");
        let mut l = rep.lock.clone();
        for pkg in &l.packages {
            if pkg.id != "acme/report" {
                let dst = forged_pack.path.join(&pkg.archive);
                fs::create_dir_all(dst.parent().unwrap()).unwrap();
                fs::copy(pack.join(&pkg.archive), &dst).unwrap();
            }
        }
        let report_pkg = l.packages.iter_mut().find(|p| p.id == "acme/report").unwrap();
        let orig_tar = fs::read(pack.join(&report_pkg.archive)).unwrap();
        let mut entries = shed::archive::parse_canonical_tar(&orig_tar, &report_pkg.archive).unwrap();
        let payload = b"# injected\n";
        entries.insert(forbidden.to_string(), payload.to_vec());
        let forged_tar = shed::archive::build_canonical_tar(&entries, &report_pkg.archive).unwrap();
        let dst = forged_pack.path.join(&report_pkg.archive);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(&dst, &forged_tar).unwrap();
        report_pkg.archive_bytes = forged_tar.len() as u64;
        report_pkg.archive_sha256 = shed::sha256::sha256_hex(&forged_tar);
        report_pkg.files.push(shed::lockfile::LockedFileEntry {
            path: forbidden.to_string(),
            bytes: payload.len() as u64,
            sha256: shed::sha256::sha256_hex(payload),
        });
        report_pkg.files.sort_by(|a, b| a.path.cmp(&b.path));
        report_pkg.file_count = report_pkg.files.len() as u64;
        report_pkg.source_tree_sha256 = shed::lockfile::compute_source_tree_sha256(&report_pkg.files);
        let forged_lock = forged_pack.path.join("Shed.lock");
        fs::write(&forged_lock, shed::lockfile::render_source_lock_toml(&l).unwrap()).unwrap();

        let err = shed::pack::sync_locked(
            &forged_lock,
            &forged_pack.path,
            None,
            true,
            Some(&commit),
            Some(PINNED_BAZEL),
            true,
        );
        assert!(err.is_err(), "expected refusal for forged file '{forbidden}'");
    }
}
