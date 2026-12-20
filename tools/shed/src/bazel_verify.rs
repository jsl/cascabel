//! Locked library verification, with a separate seven-package consumer rehearsal.
//! Library-only mode requires an exact repack from a trusted workspace and approved locks.
//! Only the consumer rehearsal runs an executable.
//!
//! Replays locked archives via `sync_locked` into fresh scratch under `$TMPDIR`, generates fixed
//! `rattle_library` `BUILD.bazel` files strictly from the validated dependency mapping (never from
//! archive build scripts), runs offline Bazel (`--repository_disable_download`) using the trusted
//! verification root's `.bazelversion`, `MODULE.bazel`, `.bazelrc`, and `examples/shed_reports`,
//! executes the smoke test against the built binary, and binds digests into a compact JSON report.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::ShedError;
use crate::format::{json_quote, push_json_string_array};
use crate::manifest::{
    extract_rattle_commit_from_module_bazel, is_valid_bazel_version, ContractLockStatus,
    PackageKind,
};
use crate::pack::{staged_package_rel_dir, sync_locked};
use crate::sha256::sha256_file;

struct PilotSpec {
    id: &'static str,
    crate_name: &'static str,
    dir: &'static str,
    target: &'static str,
    smoke_exercised: bool,
}

const PILOT_SPECS: &[PilotSpec] = &[
    PilotSpec { id: "shed/civil", crate_name: "cascabel_civil", dir: "civil", target: "//civil:cascabel_civil", smoke_exercised: true },
    PilotSpec { id: "shed/csv", crate_name: "cascabel_csv", dir: "csv", target: "//csv:cascabel_csv", smoke_exercised: false },
    PilotSpec { id: "shed/json", crate_name: "cascabel_json", dir: "json", target: "//json:cascabel_json", smoke_exercised: false },
    PilotSpec { id: "shed/money", crate_name: "cascabel_money", dir: "money", target: "//money:cascabel_money", smoke_exercised: true },
    PilotSpec { id: "shed/pdf", crate_name: "cascabel_pdf", dir: "pdf", target: "//pdf:cascabel_pdf", smoke_exercised: true },
    PilotSpec { id: "shed/ws", crate_name: "cascabel_ws", dir: "ws", target: "//ws:cascabel_ws", smoke_exercised: false },
    PilotSpec { id: "shed/xlsx", crate_name: "cascabel_xlsx", dir: "xlsx", target: "//xlsx:cascabel_xlsx", smoke_exercised: true },
];
const ALLOWED_CANDIDATES: &[&str] = &["shed/civil"];
const CONSUMER_TARGET: &str = "//examples/shed_reports:shed_reports";
const CONSUMER_SMOKE_REL: &str = "examples/shed_reports/smoke.sh";
const TRUSTED_FILES: &[&str] = &[
    ".bazelversion",
    "MODULE.bazel",
    ".bazelrc",
    "examples/shed_reports/BUILD.bazel",
    "examples/shed_reports/src/main.rs",
    CONSUMER_SMOKE_REL,
];

static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

pub struct BazelVerifyOptions<'a> {
    pub pack_dir: &'a Path,
    pub lockfile: &'a Path,
    pub cascabel_root: &'a Path,
    pub allow_candidates: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BazelVerificationReport {
    pub lockfile_sha256: String,
    pub rattle_commit: String,
    pub compiler_sha256: String,
    pub bazel_version: String,
    pub allow_candidates: bool,
    pub built: Vec<String>,
    pub libraries_only: bool,
    pub tested_target: String,
    pub smoke_script: String,
    pub binary_sha256: String,
    pub exercised_packages: Vec<String>,
    pub built_only_packages: Vec<String>,
    pub all_contracts_approved: bool,
    pub unapproved_candidates: Vec<String>,
    pub approved_for_release: bool,
    pub authorizes_publish: bool,
    pub signed: bool,
}

struct ScratchGuard {
    root: PathBuf,
    bazel_bin: Option<String>,
    output_base: PathBuf,
    bazel_tmp: PathBuf,
}

// Bazel leaves read-only proof cache directories after shutdown. Change
// only directory owner permissions inside our scratch tree. Files can be
// hard-linked to the shared cache and symlinks can point outside the tree.
#[cfg(unix)]
fn writable_scratch_dirs(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Ok(());
    }
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700))?;
    }
    for child in fs::read_dir(path)? {
        let child = child?;
        if child.file_type()?.is_dir() {
            writable_scratch_dirs(&child.path())?;
        }
    }
    Ok(())
}

fn remove_scratch(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    writable_scratch_dirs(path)?;
    fs::remove_dir_all(path)
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if let Some(ref bazel) = self.bazel_bin {
            let _ = Command::new(bazel)
                .arg(format!("--output_base={}", self.output_base.display()))
                .arg("shutdown")
                .current_dir(self.root.join("ws"))
                .env("TMPDIR", &self.bazel_tmp)
                .output();
        }
        if let Err(err) = remove_scratch(&self.root) {
            eprintln!("warning: could not remove Shed scratch {}: {err}", self.root.display());
        }
    }
}

pub fn verify_bazel_locked(opts: &BazelVerifyOptions<'_>) -> Result<BazelVerificationReport, ShedError> {
    verify_locked(opts, false)
}

pub fn verify_libraries_locked(opts: &BazelVerifyOptions<'_>) -> Result<BazelVerificationReport, ShedError> {
    if opts.allow_candidates {
        return Err(fail("libraries", "--libraries-only requires approved contracts"));
    }
    verify_locked(opts, true)
}

fn verify_locked(opts: &BazelVerifyOptions<'_>, libraries_only: bool) -> Result<BazelVerificationReport, ShedError> {
    let tmpdir = require_tmpdir_outside_slash_tmp()?;
    let canon_root = fs::canonicalize(opts.cascabel_root).map_err(|e| ShedError::Io {
        path: opts.cascabel_root.display().to_string(),
        message: e.to_string(),
    })?;

    // Read trusted root files (no symlinks) and extract pinned toolchain versions.
    let mut trusted_bytes: BTreeMap<&str, Vec<u8>> = BTreeMap::new();
    for rel in TRUSTED_FILES {
        if libraries_only && rel.starts_with("examples/") { continue; }
        trusted_bytes.insert(*rel, read_regular_no_symlink(&canon_root, rel)?);
    }
    let root_bazel = String::from_utf8(trusted_bytes[".bazelversion"].clone())
        .map_err(|_| fail("root", ".bazelversion is not valid UTF-8"))?
        .trim()
        .to_string();
    if !is_valid_bazel_version(&root_bazel) {
        return Err(ShedError::ToolchainInvalid {
            path: ".bazelversion".to_string(),
            message: format!("invalid Bazel version '{}'", root_bazel),
        });
    }
    let module_str = String::from_utf8(trusted_bytes["MODULE.bazel"].clone())
        .map_err(|_| fail("root", "MODULE.bazel is not valid UTF-8"))?;
    let root_rattle = extract_rattle_commit_from_module_bazel(&module_str, "MODULE.bazel")?;

    let lockfile_sha256 = sha256_file(opts.lockfile)?;

    let scratch = create_unique_scratch(&tmpdir)?;
    let mut guard = ScratchGuard {
        root: scratch.clone(),
        bazel_bin: None,
        output_base: scratch.join("bazel-out"),
        bazel_tmp: scratch.join("bazel-tmp"),
    };
    if scratch.starts_with(&canon_root) {
        return Err(fail("scratch", "TMPDIR must be outside the trusted root"));
    }

    let stage_dir = scratch.join("stage");
    let ws_dir = scratch.join("ws");
    let smoke_tmp = scratch.join("smoke-tmp");
    for d in [&ws_dir, &guard.bazel_tmp, &smoke_tmp] {
        fs::create_dir_all(d).map_err(|e| ShedError::Io {
            path: d.display().to_string(),
            message: e.to_string(),
        })?;
    }

    // Reuse existing sync_locked: validates lockfile, archives, toolchain pins, and contract policy.
    let sync = sync_locked(
        opts.lockfile,
        opts.pack_dir,
        Some(&stage_dir),
        false,
        Some(&root_rattle),
        Some(&root_bazel),
        !opts.allow_candidates,
    )?;
    if sha256_file(opts.lockfile)? != lockfile_sha256 {
        return Err(ShedError::LockDrift {
            path: opts.lockfile.display().to_string(),
            message: "lockfile changed during locked verification".to_string(),
        });
    }

    // Enforce policy snapshot and narrow --allow-candidates allowlist (civil only).
    let pol = &sync.lock.policy_snapshot;
    if !pol.require_contract_locks || pol.allow_package_axioms || pol.allow_package_unproved_modules {
        return Err(ShedError::PolicyViolation {
            package_id: "workspace".to_string(),
            message: "lockfile policy_snapshot relaxes contract locks, axioms, or unproved modules"
                .to_string(),
        });
    }
    for unapproved_id in &sync.unapproved_packages {
        let status = sync
            .lock
            .packages
            .iter()
            .find(|p| &p.id == unapproved_id)
            .map(|p| p.contract_status);
        if !ALLOWED_CANDIDATES.contains(&unapproved_id.as_str())
            || status != Some(ContractLockStatus::CandidateUnreviewed)
        {
            return Err(ShedError::MissingRequiredContractLock {
                package_id: unapproved_id.clone(),
                reason: "--allow-candidates permits only candidate-unreviewed shed/civil".to_string(),
            });
        }
    }

    // Recreate the entire selected graph from a trusted local workspace. A
    // publisher-provided lock or a workspace outside this root cannot vouch for it.
    let packages = &sync.lock.packages;
    if packages.is_empty() {
        return Err(fail("libraries", "empty package graph"));
    }
    let mut dirs = BTreeMap::new();
    if libraries_only {
        let ws = crate::manifest::load_workspace(&canon_root.join("Shed.toml"))?;
        let expected = crate::pack::lock_workspace(
            &ws, &sync.lock.roots, opts.pack_dir, opts.lockfile, true,
        )?;
        if expected.lock != sync.lock || !crate::licenses::report(&sync.lock, false).1 {
            return Err(fail("libraries", "trusted graph or license check failed"));
        }
        for pkg in packages {
            let member = ws.members.get(&pkg.id)
                .ok_or_else(|| fail("libraries", "only trusted workspace members are supported"))?;
            if pkg.contract_status != ContractLockStatus::Locked
                || pkg.kind != PackageKind::PureRattle || pkg.source_root != "src/lib.rt"
            {
                return Err(fail("libraries", "expected a locked pure library rooted at src/lib.rt"));
            }
            // Crate names are validated identifiers. No archive-supplied labels
            // or directory names are interpolated into generated Bazel files.
            crate::manifest::validate_crate_name(&pkg.crate_name, "Shed.lock")?;
            dirs.insert(pkg.id.as_str(), (format!("lib_{}", pkg.crate_name), member.rel_dir.clone()));
        }
    } else {
        if packages.len() != PILOT_SPECS.len() {
            return Err(fail("pilot", format!(
                "expected exactly {} pilot packages in lockfile, found {}",
                PILOT_SPECS.len(), packages.len()
            )));
        }
        for pkg in packages {
            let spec = find_pilot_spec(&pkg.id).ok_or_else(|| {
                fail("pilot", format!("unexpected package '{}' outside seven-package pilot", pkg.id))
            })?;
            if pkg.crate_name != spec.crate_name || pkg.bazel_target != spec.target
                || pkg.kind != PackageKind::PureRattle || pkg.source_root != "src/lib.rt"
            {
                return Err(fail("pilot", format!("package '{}' metadata does not match fixed pilot mapping", pkg.id)));
            }
            dirs.insert(pkg.id.as_str(), (spec.dir.to_string(), spec.dir.to_string()));
        }
    }
    let labels: BTreeMap<_, _> = packages.iter().map(|pkg| {
        (pkg.id.as_str(), format!("//{}:{}", dirs[pkg.id.as_str()].0, pkg.crate_name))
    }).collect();

    // Validate RATTLE_CHECKOUT commit, cleanliness (read-only), and compiler SHA256.
    let (canon_rattle, compiler_sha256) = validate_rattle_checkout(&root_rattle)?;
    if scratch.starts_with(&canon_rattle) {
        return Err(fail("scratch", "TMPDIR must be outside RATTLE_CHECKOUT"));
    }

    // Populate disposable Bazel workspace from trusted root + staged archives + fixed BUILD files.
    for (rel, bytes) in &trusted_bytes {
        write_ws_file(&ws_dir, rel, bytes)?;
    }
    write_ws_file(&ws_dir, "BUILD.bazel", b"# Disposable Shed verification root.\n")?;
    for pkg in packages {
        let (dir, reviewed_dir) = &dirs[pkg.id.as_str()];
        let src_pkg_dir = stage_dir.join(staged_package_rel_dir(pkg));
        copy_staged_pkg_no_build(&src_pkg_dir, &ws_dir.join(dir), &pkg.id)?;
        let dep_targets = pkg.dependencies.iter().map(|id| {
            labels.get(id.as_str()).map(String::as_str)
                .ok_or_else(|| fail("libraries", format!("unknown dependency '{id}'")))
        }).collect::<Result<Vec<_>, _>>()?;
        let build_text = render_fixed_library_build(&pkg.crate_name, &dep_targets, pkg.rattle_std);
        write_ws_file(&ws_dir, &format!("{dir}/BUILD.bazel"), build_text.as_bytes())?;
        if pkg.contract_status == ContractLockStatus::Locked {
            check_reviewed_lock(&canon_root, &ws_dir, dir, reviewed_dir)?;
        }
    }

    let bazel_bin = env::var("BAZEL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bazel".to_string());
    check_bazel_version(&bazel_bin, &ws_dir, &guard.bazel_tmp, &root_bazel)?;

    let mut targets: Vec<String> = labels.values().cloned().collect();
    if !libraries_only { targets.push(CONSUMER_TARGET.to_string()); }
    let override_flag = format!("--override_module=rattle={}", canon_rattle.display());
    let out_base_flag = format!("--output_base={}", guard.output_base.display());
    guard.bazel_bin = Some(bazel_bin.clone());

    let mut build_args = vec![
        out_base_flag.as_str(),
        "build",
        "--repository_disable_download",
        override_flag.as_str(),
        "--output_groups=default",
        "--",
    ];
    for t in &targets {
        build_args.push(t.as_str());
    }
    run_cmd("bazel-build", &bazel_bin, &build_args, &ws_dir, &[("TMPDIR", &guard.bazel_tmp)])?;

    if libraries_only {
        return Ok(BazelVerificationReport {
            lockfile_sha256, rattle_commit: root_rattle, compiler_sha256, bazel_version: root_bazel,
            libraries_only, allow_candidates: false, built: targets, tested_target: String::new(),
            smoke_script: String::new(), binary_sha256: String::new(), exercised_packages: vec![],
            built_only_packages: labels.keys().map(|id| id.to_string()).collect(),
            all_contracts_approved: true, unapproved_candidates: vec![],
            approved_for_release: false, authorizes_publish: false, signed: false,
        });
    }

    let exec_root = run_cmd(
        "bazel-info",
        &bazel_bin,
        &[
            out_base_flag.as_str(),
            "info",
            "--repository_disable_download",
            override_flag.as_str(),
            "execution_root",
        ],
        &ws_dir,
        &[("TMPDIR", &guard.bazel_tmp)],
    )?
    .trim()
    .to_string();

    let cquery_out = run_cmd(
        "bazel-cquery",
        &bazel_bin,
        &[
            out_base_flag.as_str(),
            "cquery",
            "--repository_disable_download",
            override_flag.as_str(),
            "--output=files",
            CONSUMER_TARGET,
        ],
        &ws_dir,
        &[("TMPDIR", &guard.bazel_tmp)],
    )?;
    let bin_lines: Vec<&str> = cquery_out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if bin_lines.len() != 1
        || !(bin_lines[0].ends_with("/examples/shed_reports/shed_reports")
            || bin_lines[0] == "examples/shed_reports/shed_reports")
        || Path::new(bin_lines[0]).is_absolute()
        || Path::new(bin_lines[0]).components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(fail(
            "bazel-cquery",
            format!("expected single shed_reports binary path, got {:?}", bin_lines),
        ));
    }
    let binary_path = Path::new(&exec_root).join(bin_lines[0]);
    if !binary_path.is_file() {
        return Err(fail("binary", format!("built binary missing at '{}'", binary_path.display())));
    }
    let binary_sha256 = sha256_file(&binary_path)?;

    let smoke_path = ws_dir.join(CONSUMER_SMOKE_REL);
    run_cmd(
        "smoke",
        "bash",
        &[
            smoke_path.to_str().ok_or_else(|| fail("smoke", "non-UTF-8 smoke path"))?,
            binary_path.to_str().ok_or_else(|| fail("smoke", "non-UTF-8 binary path"))?,
        ],
        &ws_dir,
        &[("TMPDIR", &smoke_tmp), ("TEST_TMPDIR", &smoke_tmp)],
    )?;

    drop(guard);

    let exercised_packages = PILOT_SPECS
        .iter()
        .filter(|s| s.smoke_exercised)
        .map(|s| s.id.to_string())
        .collect();
    let built_only_packages = PILOT_SPECS
        .iter()
        .filter(|s| !s.smoke_exercised)
        .map(|s| s.id.to_string())
        .collect();

    Ok(BazelVerificationReport {
        lockfile_sha256,
        rattle_commit: root_rattle,
        compiler_sha256,
        bazel_version: root_bazel,
        allow_candidates: opts.allow_candidates,
        built: targets,
        libraries_only,
        tested_target: CONSUMER_TARGET.to_string(),
        smoke_script: CONSUMER_SMOKE_REL.to_string(),
        binary_sha256,
        exercised_packages,
        built_only_packages,
        all_contracts_approved: sync.unapproved_packages.is_empty(),
        unapproved_candidates: sync.unapproved_packages,
        approved_for_release: false,
        authorizes_publish: false,
        signed: false,
    })
}

pub fn render_bazel_verification_json(r: &BazelVerificationReport) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"schema\": 1,\n");
    out.push_str("  \"kind\": \"shed-bazel-verification\",\n");
    let mode = if r.libraries_only { "bazel-libraries" } else { "bazel-locked" };
    out.push_str(&format!("  \"mode\": \"{mode}\",\n"));
    out.push_str(&format!("  \"lockfile_sha256\": {},\n", json_quote(&r.lockfile_sha256)));
    out.push_str(&format!("  \"rattle_commit\": {},\n", json_quote(&r.rattle_commit)));
    out.push_str(&format!("  \"compiler_sha256\": {},\n", json_quote(&r.compiler_sha256)));
    out.push_str(&format!("  \"bazel_version\": {},\n", json_quote(&r.bazel_version)));
    out.push_str("  \"repository_disable_download\": true,\n");
    out.push_str(&format!("  \"allow_candidates\": {},\n", r.allow_candidates));
    out.push_str("  \"built\": ");
    push_json_string_array(&mut out, &r.built);
    out.push_str(",\n  \"tested\": {\n");
    if r.libraries_only {
        out.push_str("    \"target\": null, \"passed\": null,\n");
    } else {
        out.push_str(&format!("    \"target\": {},\n", json_quote(&r.tested_target)));
        out.push_str(&format!("    \"smoke_script\": {},\n", json_quote(&r.smoke_script)));
        out.push_str(&format!("    \"binary_sha256\": {},\n", json_quote(&r.binary_sha256)));
        out.push_str("    \"passed\": true,\n");
    }
    out.push_str("    \"exercised_packages\": ");
    push_json_string_array(&mut out, &r.exercised_packages);
    out.push_str(",\n    \"built_only_packages\": ");
    push_json_string_array(&mut out, &r.built_only_packages);
    out.push_str("\n  },\n  \"approval\": {\n");
    out.push_str(&format!("    \"all_contracts_approved\": {},\n", r.all_contracts_approved));
    out.push_str("    \"unapproved_candidates\": ");
    push_json_string_array(&mut out, &r.unapproved_candidates);
    out.push_str(&format!(",\n    \"approved_for_release\": {}\n", r.approved_for_release));
    out.push_str("  },\n  \"publication\": {\n");
    out.push_str(&format!("    \"authorizes_publish\": {},\n", r.authorizes_publish));
    out.push_str(&format!("    \"signed\": {}\n", r.signed));
    out.push_str("  }\n}\n");
    out
}

// A publisher's declaration alone cannot establish review. Compare with the
// trusted pilot copy, then recompute the contract hashes over the staged tree.
fn check_reviewed_lock(root: &Path, staged: &Path, dir: &str, reviewed_dir: &str) -> Result<(), ShedError> {
    let rel = format!("{dir}/CONTRACTS.lock");
    if read_regular_no_symlink(root, &format!("{reviewed_dir}/CONTRACTS.lock"))? != read_regular_no_symlink(staged, &rel)? {
        return Err(fail("contracts", format!("{dir} differs from the reviewed contract lock")));
    }
    let package = staged.join(dir);
    run_cmd(
        "contracts",
        "python3",
        &["-I", "-B", "tools/contracts/lock.py",
          package.to_str().ok_or_else(|| fail("contracts", "non-UTF-8 package path"))?, "--check"],
        root,
        &[],
    )?;
    Ok(())
}

fn find_pilot_spec(id: &str) -> Option<&'static PilotSpec> {
    PILOT_SPECS.iter().find(|s| s.id == id)
}

fn render_fixed_library_build(crate_name: &str, deps: &[&str], rattle_std: bool) -> String {
    let mut out = String::from("load(\"@rattle//bazel:rules.bzl\", \"rattle_library\")\n\nrattle_library(\n");
    out.push_str(&format!("    name = \"{}\",\n    deps = [\n", crate_name));
    for dep in deps {
        out.push_str(&format!("        \"{}\",\n", dep));
    }
    if rattle_std {
        out.push_str("        \"@rattle//library/std\",\n");
    }
    out.push_str("    ],\n    visibility = [\"//visibility:public\"],\n)\n");
    out
}

fn require_tmpdir_outside_slash_tmp() -> Result<PathBuf, ShedError> {
    let raw = env::var_os("TMPDIR").filter(|v| !v.is_empty()).ok_or_else(|| {
        fail("tmpdir", "TMPDIR must be set to a writable scratch directory outside /tmp")
    })?;
    let p = PathBuf::from(&raw);
    if is_slash_tmp(&p) {
        return Err(fail("tmpdir", "TMPDIR must not be /tmp or under /tmp"));
    }
    let canon = fs::canonicalize(&p).map_err(|e| ShedError::Io {
        path: p.display().to_string(),
        message: e.to_string(),
    })?;
    if !canon.is_dir() || is_slash_tmp(&canon) {
        return Err(fail("tmpdir", "canonical TMPDIR must be a directory outside /tmp"));
    }
    Ok(canon)
}

fn is_slash_tmp(p: &Path) -> bool {
    p == Path::new("/tmp") || p.starts_with(Path::new("/tmp"))
}

fn create_unique_scratch(tmpdir: &Path) -> Result<PathBuf, ShedError> {
    loop {
        let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = tmpdir.join(format!("shed-verify-{}-{}", std::process::id(), seq));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(ShedError::Io {
                    path: dir.display().to_string(),
                    message: e.to_string(),
                });
            }
        }
    }
}

fn validate_rattle_checkout(expected_commit: &str) -> Result<(PathBuf, String), ShedError> {
    let raw = env::var_os("RATTLE_CHECKOUT")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| fail("rattle", "RATTLE_CHECKOUT must be set to the pinned Rattle checkout"))?;
    let canon = fs::canonicalize(&raw).map_err(|e| ShedError::Io {
        path: PathBuf::from(&raw).display().to_string(),
        message: e.to_string(),
    })?;
    if !canon.is_dir() {
        return Err(fail("rattle", "RATTLE_CHECKOUT is not a directory"));
    }
    let canon_str = canon.to_str().ok_or_else(|| fail("rattle", "non-UTF-8 RATTLE_CHECKOUT"))?;
    let head = run_cmd(
        "rattle-git",
        "git",
        &["--no-optional-locks", "-C", canon_str, "rev-parse", "HEAD"],
        &canon,
        &[],
    )?
    .trim()
    .to_string();
    if head != expected_commit {
        return Err(ShedError::ToolchainMismatch {
            field: "rattle_commit",
            declared: expected_commit.to_string(),
            expected: head,
            source: "RATTLE_CHECKOUT".to_string(),
        });
    }
    let dirty = run_cmd(
        "rattle-git",
        "git",
        &["--no-optional-locks", "-C", canon_str, "status", "--porcelain", "--untracked-files=no"],
        &canon,
        &[],
    )?;
    if !dirty.trim().is_empty() {
        return Err(fail("rattle", "RATTLE_CHECKOUT has uncommitted tracked modifications"));
    }
    let compiler = canon.join("build/rattle");
    if !compiler.is_file() {
        return Err(fail("rattle", format!("missing compiler binary '{}'", compiler.display())));
    }
    let compiler_sha256 = sha256_file(&compiler)?;
    Ok((canon, compiler_sha256))
}

fn check_bazel_version(
    bazel_bin: &str,
    ws_dir: &Path,
    bazel_tmp: &Path,
    expected: &str,
) -> Result<(), ShedError> {
    let stdout = run_cmd("bazel-version", bazel_bin, &["--version"], ws_dir, &[("TMPDIR", bazel_tmp)])?;
    let actual = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("bazel "))
        .and_then(|rest| rest.split_whitespace().next())
        .ok_or_else(|| fail("bazel-version", format!("could not parse bazel --version: '{}'", stdout.trim())))?;
    if actual != expected {
        return Err(ShedError::ToolchainMismatch {
            field: "bazel_version",
            declared: expected.to_string(),
            expected: actual.to_string(),
            source: "bazel --version".to_string(),
        });
    }
    Ok(())
}

fn read_regular_no_symlink(root: &Path, rel: &str) -> Result<Vec<u8>, ShedError> {
    let mut cur = root.to_path_buf();
    for seg in rel.split('/') {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).map_err(|e| ShedError::Io {
            path: cur.display().to_string(),
            message: e.to_string(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(fail("root", format!("symlink not allowed at trusted path '{}'", rel)));
        }
    }
    let meta = fs::symlink_metadata(&cur).map_err(|e| ShedError::Io {
        path: cur.display().to_string(),
        message: e.to_string(),
    })?;
    if !meta.file_type().is_file() {
        return Err(fail("root", format!("trusted path '{}' is not a regular file", rel)));
    }
    fs::read(&cur).map_err(|e| ShedError::Io {
        path: cur.display().to_string(),
        message: e.to_string(),
    })
}

fn copy_staged_pkg_no_build(src: &Path, dst: &Path, pkg_id: &str) -> Result<(), ShedError> {
    fs::create_dir_all(dst).map_err(|e| ShedError::Io {
        path: dst.display().to_string(),
        message: e.to_string(),
    })?;
    for entry in fs::read_dir(src).map_err(|e| ShedError::Io {
        path: src.display().to_string(),
        message: e.to_string(),
    })? {
        let entry = entry.map_err(|e| ShedError::Io {
            path: src.display().to_string(),
            message: e.to_string(),
        })?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let s_path = entry.path();
        let d_path = dst.join(&name);
        let meta = fs::symlink_metadata(&s_path).map_err(|e| ShedError::Io {
            path: s_path.display().to_string(),
            message: e.to_string(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(ShedError::SymlinkNotAllowed {
                package_id: pkg_id.to_string(),
                path: name_str.into_owned(),
            });
        }
        if meta.file_type().is_dir() {
            copy_staged_pkg_no_build(&s_path, &d_path, pkg_id)?;
        } else if meta.file_type().is_file() {
            if matches!(name_str.as_ref(), "BUILD" | "BUILD.bazel")
                || name_str.ends_with(".bzl")
                || name_str.ends_with(".sh")
                || name_str.ends_with(".rs")
            {
                return Err(fail(
                    "stage",
                    format!("refusing build/script file '{}' in staged package '{}'", name_str, pkg_id),
                ));
            }
            fs::copy(&s_path, &d_path).map_err(|e| ShedError::Io {
                path: d_path.display().to_string(),
                message: e.to_string(),
            })?;
        }
    }
    Ok(())
}

fn write_ws_file(ws_dir: &Path, rel: &str, bytes: &[u8]) -> Result<(), ShedError> {
    let full = ws_dir.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| ShedError::Io {
            path: parent.display().to_string(),
            message: e.to_string(),
        })?;
    }
    fs::write(&full, bytes).map_err(|e| ShedError::Io {
        path: full.display().to_string(),
        message: e.to_string(),
    })
}

fn run_cmd(
    stage: &'static str,
    program: &str,
    args: &[&str],
    cwd: &Path,
    envs: &[(&str, &Path)],
) -> Result<String, ShedError> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| fail(stage, format!("failed to run '{}': {}", program, e)))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
        return Err(fail(
            stage,
            format!("'{}' exited with {}: {}", program, out.status, detail),
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| fail(stage, format!("non-UTF-8 output from '{}'", program)))
}

fn fail(stage: &'static str, message: impl Into<String>) -> ShedError {
    ShedError::VerificationFailed { stage, message: message.into() }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn cleanup_handles_read_only_cache_without_changing_link_targets() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let base = create_unique_scratch(&env::temp_dir()).unwrap();
        let root = base.join("scratch");
        let cache = root.join("proof.cache");
        let external = base.join("external");
        fs::create_dir_all(&cache).unwrap();
        fs::create_dir(&external).unwrap();
        let file = external.join("shared");
        fs::write(&file, b"keep").unwrap();
        fs::hard_link(&file, cache.join("artifact")).unwrap();
        symlink(&external, cache.join("link")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        for dir in [&external, &cache] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        remove_scratch(&root).unwrap();
        assert!(!root.exists());
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o444);
        assert_eq!(fs::metadata(&external).unwrap().permissions().mode() & 0o777, 0o555);
        remove_scratch(&base).unwrap();
    }

    #[test]
    fn lock_must_match_trusted_copy_and_recomputed_contracts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
        let scratch = create_unique_scratch(&env::temp_dir()).unwrap();
        let pkg = scratch.join("money");
        copy_staged_pkg_no_build(&root.join("money/src"), &pkg.join("src"), "shed/money").unwrap();
        copy_staged_pkg_no_build(&root.join("money/specs"), &pkg.join("specs"), "shed/money").unwrap();
        let spec = find_pilot_spec("shed/money").unwrap();
        let lock = pkg.join("CONTRACTS.lock");
        fs::copy(root.join("money/CONTRACTS.lock"), &lock).unwrap();
        // A missing BUILD file changes the trust inputs.
        assert!(check_reviewed_lock(root, &scratch, "money", "money").is_err());
        fs::write(pkg.join("BUILD.bazel"), render_fixed_library_build(spec.crate_name, &[], true)).unwrap();
        check_reviewed_lock(root, &scratch, "money", "money").unwrap();
        let source = pkg.join("src/decimal.rt");
        let original = fs::read_to_string(&source).unwrap();
        let changed = original.replacen("result.scale ≡ 0", "result.scale ≡ 1", 1);
        assert_ne!(original, changed);
        fs::write(&source, changed).unwrap();
        assert!(check_reviewed_lock(root, &scratch, "money", "money").is_err());
        fs::write(&source, original).unwrap();
        fs::write(lock, "unreviewed").unwrap();
        assert!(check_reviewed_lock(root, &scratch, "money", "money").is_err());
        fs::remove_dir_all(scratch).unwrap();
    }
}
