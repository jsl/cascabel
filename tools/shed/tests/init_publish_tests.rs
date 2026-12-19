//! CLI regression tests for `shed init` and `shed publish --dry-run`.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "shed-init-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir under TMPDIR");
        TempDir { path: dir }
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.path.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

const LIB: &str = r#"load("@rattle//bazel:rules.bzl", "rattle_library")
rattle_library(name = "answer", visibility = ["//visibility:public"])
"#;

/// A simple Bazel Rattle library under `dir` ("" for the repository root).
fn fixture(dir: &str) -> TempDir {
    let src = TempDir::new("fixture");
    src.write("LICENSE", "Fixture license");
    src.write(".bazelversion", "9.3.1\n");
    src.write(
        "MODULE.bazel",
        "# module(name = 'ignored')\nmodule(\n    name = \"answer\",\n    version = '0.3.1',\n    compatibility_level = 1,\n)\nbazel_dep(name = \"rattle\", version = \"0.0.0\")\n",
    );
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    src.write(
        &format!("{prefix}src/lib.rt"),
        "pub fn answer() -> i32 { 42 }\n",
    );
    src.write(&format!("{prefix}tests/answer_test.rt"), "// excluded\n");
    src.write(&format!("{prefix}BUILD.bazel"), LIB);
    src
}

fn shed(cwd: &Path, tmp: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shed"))
        .args(args)
        .current_dir(cwd)
        .env("TMPDIR", tmp)
        .output()
        .expect("run shed")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Every path under `root` with its contents (symlink targets for links).
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut map = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if kind.is_dir() {
                map.insert(rel, b"<dir>".to_vec());
                stack.push(path);
            } else if kind.is_symlink() {
                map.insert(
                    rel,
                    fs::read_link(&path)
                        .unwrap()
                        .into_os_string()
                        .into_encoded_bytes(),
                );
            } else {
                map.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    map
}

#[test]
fn init_writes_five_line_manifest_for_root_and_nested_libraries() {
    for (dir, target) in [
        ("", "//:answer"),
        ("encoding/answer", "//encoding/answer:answer"),
    ] {
        let src = fixture(dir);
        let tmp = TempDir::new("tmp");
        let out = shed(
            &src.path,
            &tmp.path,
            &[
                "init",
                "--publisher",
                "author",
                "--license",
                "MIT OR Apache-2.0",
            ],
        );
        assert!(out.status.success(), "{}", stderr(&out));
        let written = fs::read_to_string(src.path.join("Shed.toml")).unwrap();
        assert_eq!(
            written,
            format!(
                "[package]\nid = \"author/answer\"\nversion = \"0.3.1\"\nlicense = \"MIT OR Apache-2.0\"\nbazel_target = \"{target}\"\n"
            )
        );
        assert_eq!(written.lines().count(), 5);
        assert!(String::from_utf8_lossy(&out.stdout).contains(&written));

        let plan = shed(&src.path, &tmp.path, &["plan", "--format", "json"]);
        assert!(plan.status.success(), "{}", stderr(&plan));
        let plan = String::from_utf8_lossy(&plan.stdout);
        assert!(plan.contains("\"author/answer\""), "{plan}");
        assert!(plan.contains("candidate-unreviewed"), "{plan}");
    }
}

#[test]
fn init_accepts_explicit_id_version_and_package_dir() {
    let src = fixture("lib");
    src.write("MODULE.bazel", "module(name = \"my.module\")\n");
    src.write("other/BUILD.bazel", "rattle_library(name = select({}))\n");
    let tmp = TempDir::new("tmp");
    // Bazel module names may contain '.', which is not a Shed package name.
    let out = shed(
        &src.path,
        &tmp.path,
        &[
            "init",
            "--publisher",
            "author",
            "--license",
            "MIT",
            "--version",
            "1.0.0",
        ],
    );
    assert!(
        stderr(&out).contains("'author/my.module'"),
        "{}",
        stderr(&out)
    );
    let out = shed(
        &src.path,
        &tmp.path,
        &[
            "init",
            "--id",
            "author/answer",
            "--license",
            "MIT",
            "--version",
            "1.0.0",
        ],
    );
    assert!(stderr(&out).contains("lib, other"), "{}", stderr(&out));
    assert!(!src.path.join("Shed.toml").exists());

    let out = shed(
        &tmp.path,
        &tmp.path,
        &[
            "init",
            "--dir",
            src.path.to_str().unwrap(),
            "--id",
            "author/answer",
            "--license",
            "MIT",
            "--version",
            "1.0.0",
            "--package-dir",
            "lib",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let written = fs::read_to_string(src.path.join("Shed.toml")).unwrap();
    assert!(
        written.contains("version = \"1.0.0\"\n") && written.contains("\"//lib:answer\""),
        "{written}"
    );
}

#[test]
fn init_requires_explicit_identity_license_and_unambiguous_metadata() {
    let tmp = TempDir::new("tmp");
    // (arguments, expected error text, optional file override)
    type Case<'a> = (&'a [&'a str], &'a str, Option<(&'a str, &'a str)>);
    let cases: &[Case] = &[
        (&["--publisher", "author"], "--license", None),
        (&["--license", "MIT"], "explicit identity", None),
        (&["--license", "MIT", "--id", "a/answer", "--publisher", "a"], "either --id or --publisher", None),
        (&["--license", "", "--id", "a/answer"], "non-empty", None),
        (&["--license", "MIT", "--id", "Bad/Name"], "lowercase", None),
        (&["--license", "MIT", "--id", "a/answer", "--version", "9.9.9"], "conflicts", None),
        (&["--license", "MIT", "--id", "a/answer", "--version", "1.0"], "MAJOR.MINOR.PATCH", Some(("MODULE.bazel", "module(name = 'answer')\n"))),
        (&["--license", "MIT", "--publisher", "a"], "no literal module(name", Some(("MODULE.bazel", "module(version = '1.0.0')\n"))),
        (&["--license", "MIT", "--id", "a/answer"], "plain string literal", Some(("MODULE.bazel", "V = '1.0.0'\nmodule(name = 'answer', version = V)\n"))),
        (&["--license", "MIT", "--id", "a/answer"], "more than one module", Some(("MODULE.bazel", "module(name='a')\nmodule(name='b')\n"))),
        (&["--license", "MIT", "--id", "a/answer"], "--version", Some(("MODULE.bazel", "bazel_dep(name = 'rattle')\n"))),
        (&["--license", "MIT", "--id", "a/answer"], "literal rattle_library", Some(("BUILD.bazel", "load('@rattle//bazel:rules.bzl', 'rattle_library')\nrattle_library(name = 'answer', deps = ['//x'])\n"))),
        (&["--license", "MIT", "--id", "a/answer"], "no BUILD.bazel", Some(("BUILD.bazel", "filegroup(name = 'x')\n"))),
        (&["--license", "MIT", "--id", "a/answer", "--package-dir", "../x"], "", None),
        (&["--license", "MIT", "--id", "a/answer"], "revisions", Some(("toolchain/pin.env", "RATTLE_REV=nope\n"))),
    ];
    for (args, needle, edit) in cases {
        let src = fixture("");
        if let Some((rel, body)) = edit {
            src.write(rel, body);
        }
        let before = snapshot(&src.path);
        let mut full = vec!["init"];
        full.extend_from_slice(args);
        let out = shed(&src.path, &tmp.path, &full);
        assert!(!out.status.success(), "{args:?} unexpectedly succeeded");
        let err = stderr(&out);
        assert!(
            err.contains(needle),
            "{args:?}: expected '{needle}' in: {err}"
        );
        assert_eq!(snapshot(&src.path), before, "{args:?} changed the project");
    }
}

#[cfg(unix)]
#[test]
fn init_never_overwrites_or_follows_symlinks() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new("tmp");
    let args = ["init", "--id", "author/answer", "--license", "MIT"];

    let src = fixture("");
    src.write("Shed.toml", "# keep me\n");
    let out = shed(&src.path, &tmp.path, &args);
    assert!(
        stderr(&out).contains("never overwrites"),
        "{}",
        stderr(&out)
    );
    assert_eq!(
        fs::read_to_string(src.path.join("Shed.toml")).unwrap(),
        "# keep me\n"
    );

    // A dangling symlink must not be followed to create its target.
    let src = fixture("");
    let outside = tmp.path.join("outside.toml");
    symlink(&outside, src.path.join("Shed.toml")).unwrap();
    let out = shed(&src.path, &tmp.path, &args);
    assert!(
        stderr(&out).contains("never overwrites"),
        "{}",
        stderr(&out)
    );
    assert!(!outside.exists());

    // Symlinked BUILD.bazel, package directory or repository directory are refused.
    let src = fixture("");
    fs::rename(src.path.join("BUILD.bazel"), src.path.join("REAL")).unwrap();
    symlink("REAL", src.path.join("BUILD.bazel")).unwrap();
    assert!(!shed(&src.path, &tmp.path, &args).status.success());
    assert!(!src.path.join("Shed.toml").exists());

    let src = fixture("real");
    symlink("real", src.path.join("link")).unwrap();
    let mut with_dir = args.to_vec();
    with_dir.extend(["--package-dir", "link"]);
    assert!(!shed(&src.path, &tmp.path, &with_dir).status.success());
    assert!(!src.path.join("Shed.toml").exists());

    let src = fixture("");
    let link = tmp.path.join("repo-link");
    symlink(&src.path, &link).unwrap();
    let mut with_root = args.to_vec();
    with_root.extend(["--dir", link.to_str().unwrap()]);
    let out = shed(&tmp.path, &tmp.path, &with_root);
    assert!(
        stderr(&out).contains("symlinks are not followed"),
        "{}",
        stderr(&out)
    );
    assert!(!src.path.join("Shed.toml").exists());
}

#[test]
fn init_rejects_flags_from_other_commands() {
    let tmp = TempDir::new("tmp");
    for args in [
        &["init", "--manifest-path", "x"][..],
        &["init", "--format", "json"],
        &["plan", "--license", "MIT"],
        &["init", "--id", "a/b", "--id", "a/c"],
    ] {
        let out = shed(&tmp.path, &tmp.path, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn publish_dry_run_previews_without_writing_and_real_publish_is_refused() {
    let src = fixture("pkg");
    let tmp = TempDir::new("tmp");
    let init = shed(
        &src.path,
        &tmp.path,
        &["init", "--publisher", "author", "--license", "MIT"],
    );
    assert!(init.status.success(), "{}", stderr(&init));
    let before = snapshot(&src.path);

    let out = shed(&src.path, &tmp.path, &["publish"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--dry-run"), "{}", stderr(&out));

    let out = shed(
        &src.path,
        &tmp.path,
        &["publish", "--dry-run", "--format", "json"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let json = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "\"dry_run\": true",
        "\"published\": false",
        "\"would_publish\": false",
        "\"authorizes_publish\": false",
        "\"rattle_commit\": \"3237c1496bb7566637d2bacf51c67d8c984d4e56\"",
        "\"bazel_version\": \"9.3.1\"",
        "\"verify_preflight\": {\"passed\": false",
        "\"id\": \"author/answer\"",
        "\"version\": \"0.3.1\"",
        "\"contract_status\": \"candidate-unreviewed\"",
        "\"contract_approved\": false",
        "\"path\": \"src/lib.rt\"",
        "\"path\": \"Shed.toml\"",
        "\"archive_sha256\": \"",
        "\"lock_sha256\": \"",
    ] {
        assert!(json.contains(needle), "missing {needle} in {json}");
    }
    assert!(
        !json.contains("tests/"),
        "tests subtree must be excluded: {json}"
    );

    let text = shed(&src.path, &tmp.path, &["publish", "--dry-run"]);
    assert!(text.status.success(), "{}", stderr(&text));
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains("approval: contracts=candidate-unreviewed approved=false"),
        "{text}"
    );
    assert!(text.contains("verify_preflight: refused"), "{text}");

    // Deterministic, nothing written to the project, staging removed from TMPDIR.
    let again = shed(
        &src.path,
        &tmp.path,
        &["publish", "--dry-run", "--format", "json"],
    );
    assert_eq!(again.stdout, out.stdout);
    assert_eq!(snapshot(&src.path), before);
    assert_eq!(
        fs::read_dir(&tmp.path).unwrap().count(),
        0,
        "staging left behind"
    );

    let toml = shed(
        &src.path,
        &tmp.path,
        &["publish", "--dry-run", "--format", "toml"],
    );
    assert!(!toml.status.success());
}

#[test]
fn publish_dry_run_refuses_staging_inside_the_project() {
    let src = fixture("");
    let tmp = TempDir::new("tmp");
    let init = shed(
        &src.path,
        &tmp.path,
        &["init", "--id", "author/answer", "--license", "MIT"],
    );
    assert!(init.status.success(), "{}", stderr(&init));
    let inner = src.path.join("scratch");
    fs::create_dir(&inner).unwrap();
    let before = snapshot(&src.path);
    let out = shed(&src.path, &inner, &["publish", "--dry-run"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("inside the project"),
        "{}",
        stderr(&out)
    );
    assert_eq!(snapshot(&src.path), before);
}

#[test]
fn publish_dry_run_reports_unapproved_pilot_packages() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = TempDir::new("tmp");
    let out = shed(
        &repo,
        &tmp.path,
        &[
            "publish",
            "--dry-run",
            "--root",
            "shed/money",
            "--format",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(
        json.contains("\"verify_preflight\": {\"passed\": true"),
        "{json}"
    );
    assert!(json.contains("\"would_publish\": false"), "{json}");

    let out = shed(
        &repo,
        &tmp.path,
        &[
            "publish",
            "--dry-run",
            "--root",
            "shed/pdf",
            "--format",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(
        json.contains("\"unapproved_packages\": [\"shed/civil\"]"),
        "{json}"
    );
    assert!(
        json.contains("\"verify_preflight\": {\"passed\": false"),
        "{json}"
    );
    assert_eq!(fs::read_dir(&tmp.path).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn init_checks_parent_directories_and_unreadable_build_metadata() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new("tmp");
    let src = fixture("lib");
    let args = ["init", "--id", "author/answer", "--license", "MIT"];
    symlink(src.path.parent().unwrap(), tmp.path.join("alias")).unwrap();
    let alias = tmp.path.join("alias").join(src.path.file_name().unwrap());
    let mut via_link = args.to_vec();
    via_link.extend(["--dir", alias.to_str().unwrap()]);
    assert!(!shed(&src.path, &tmp.path, &via_link).status.success());
    fs::create_dir(src.path.join("other")).unwrap();
    fs::write(src.path.join("other/BUILD.bazel"), [0xff]).unwrap();
    assert!(!shed(&src.path, &tmp.path, &args).status.success());
    assert!(!src.path.join("Shed.toml").exists());
}
