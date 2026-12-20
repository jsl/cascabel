//! M1 offline deterministic packing, source-lock verification, and locked replay/staging.
//!
//! Strictly separates local staging (`pack`, `lock`, `sync --locked`) from verification (`verify`):
//! - Never claims verification or publishing authorization (`claims_verified = false`,
//!   `authorizes_publish = false`, `signed = false`, `proof_verdict = "not-run"`).
//! - Explicitly preserves unapproved contract status (e.g. `shed/civil` stays
//!   `candidate-unreviewed` with `contract_approved = false`).

mod legal;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path};

use crate::archive::{build_canonical_tar, parse_canonical_tar};
use crate::error::ShedError;
use crate::graph::resolve_plan;
use crate::lockfile::{
    compute_source_tree_sha256, expected_review_state, parse_source_lock_toml,
    render_source_lock_toml, LockPolicySnapshot, LockToolchain, LockedFileEntry, LockedPackage,
    SourceLock, LOCK_KIND, LOCK_SCHEMA_VERSION,
};
use crate::manifest::{
    is_valid_bazel_version, is_valid_commit_sha, parse_archived_package_manifest,
    ContractLockStatus, LoadedWorkspace, PackageKind, PackageManifest,
};
use crate::paths::{check_symlink_containment, normalize_relative_path, segments_to_posix};
use crate::sha256::sha256_hex;
use crate::verify::parse_and_check_contracts_lock_content;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackReport {
    pub out_dir: String,
    pub lockfile_written: Option<String>,
    pub staging_only: bool,
    pub proof_verdict: &'static str,
    pub authorizes_publish: bool,
    pub claims_verified: bool,
    pub signed: bool,
    pub unapproved_packages: Vec<String>,
    pub lock: SourceLock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockReport {
    pub pack_dir: String,
    pub lockfile: String,
    pub checked_only: bool,
    pub staging_only: bool,
    pub proof_verdict: &'static str,
    pub authorizes_publish: bool,
    pub claims_verified: bool,
    pub signed: bool,
    pub unapproved_packages: Vec<String>,
    pub lock: SourceLock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub mode: &'static str,
    pub lockfile: String,
    pub pack_dir: String,
    pub stage_dir: Option<String>,
    pub staged_manifest: Option<String>,
    pub staging_only: bool,
    pub proof_verdict: &'static str,
    pub authorizes_publish: bool,
    pub claims_verified: bool,
    pub signed: bool,
    pub expected_rattle_checked: bool,
    pub expected_bazel_checked: bool,
    pub unapproved_packages: Vec<String>,
    pub lock: SourceLock,
}

struct BuiltPackageArchive {
    locked: LockedPackage,
    tar_bytes: Vec<u8>,
    entries: BTreeMap<String, Vec<u8>>,
}

struct BuiltWorkspaceBundle {
    lock: SourceLock,
    archives: Vec<BuiltPackageArchive>,
}

/// Deterministically pack resolved workspace packages into canonical `.shed.tar` archives
/// under `out_dir`, optionally writing an immutable `Shed.lock`.
pub fn pack_workspace(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
    out_dir: &Path,
    lockfile_out: Option<&Path>,
) -> Result<PackReport, ShedError> {
    let bundle = build_workspace_bundle(ws, requested_roots)?;

    fs::create_dir_all(out_dir).map_err(|e| ShedError::Io {
        path: out_dir.display().to_string(),
        message: e.to_string(),
    })?;
    let canon_out = fs::canonicalize(out_dir).map_err(|e| ShedError::Io {
        path: out_dir.display().to_string(),
        message: e.to_string(),
    })?;

    for item in &bundle.archives {
        let arch_segs: Vec<String> = item
            .locked
            .archive
            .split('/')
            .map(|s| s.to_string())
            .collect();
        let target = check_symlink_containment(
            &canon_out,
            &arch_segs,
            &item.locked.archive,
            "package.archive",
            &item.locked.archive,
            "pack-dir",
        )?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| ShedError::Io {
                path: parent.display().to_string(),
                message: e.to_string(),
            })?;
            // Reject ambiguous sibling archives in the same package/version directory.
            check_no_ambiguous_archive_siblings(
                parent,
                target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            )?;
        }
        fs::write(&target, &item.tar_bytes).map_err(|e| ShedError::Io {
            path: target.display().to_string(),
            message: e.to_string(),
        })?;
    }

    let lockfile_written = if let Some(lock_path) = lockfile_out {
        let rendered = render_source_lock_toml(&bundle.lock)?;
        if let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| ShedError::Io {
                path: parent.display().to_string(),
                message: e.to_string(),
            })?;
        }
        fs::write(lock_path, rendered).map_err(|e| ShedError::Io {
            path: lock_path.display().to_string(),
            message: e.to_string(),
        })?;
        Some(lock_path.display().to_string())
    } else {
        None
    };

    let unapproved_packages = bundle.lock.unapproved_packages();
    Ok(PackReport {
        out_dir: canon_out.display().to_string(),
        lockfile_written,
        staging_only: true,
        proof_verdict: "not-run",
        authorizes_publish: false,
        claims_verified: false,
        signed: false,
        unapproved_packages,
        lock: bundle.lock,
    })
}

/// Bind the workspace graph and packed archives into `Shed.lock`, or check (`check_only = true`)
/// that workspace sources, packed archives, and an existing `Shed.lock` agree with zero drift.
pub fn lock_workspace(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
    pack_dir: &Path,
    lockfile_path: &Path,
    check_only: bool,
) -> Result<LockReport, ShedError> {
    if !pack_dir.is_dir() {
        return Err(ShedError::Io {
            path: pack_dir.display().to_string(),
            message: "pack directory does not exist or is not a directory".to_string(),
        });
    }
    let canon_pack = fs::canonicalize(pack_dir).map_err(|e| ShedError::Io {
        path: pack_dir.display().to_string(),
        message: e.to_string(),
    })?;

    let bundle = build_workspace_bundle(ws, requested_roots)?;

    // Verify packed archives on disk match workspace sources with zero drift.
    for item in &bundle.archives {
        verify_packed_archive_against_expected(&canon_pack, item)?;
    }

    let rendered_expected = render_source_lock_toml(&bundle.lock)?;
    let lock_display = lockfile_path.display().to_string();

    if check_only {
        let existing_content = fs::read_to_string(lockfile_path).map_err(|e| ShedError::Io {
            path: lock_display.clone(),
            message: e.to_string(),
        })?;
        let existing_lock = parse_source_lock_toml(&existing_content, &lock_display)?;
        if existing_lock != bundle.lock {
            return Err(ShedError::LockDrift {
                path: lock_display,
                message: describe_lock_drift(&existing_lock, &bundle.lock),
            });
        }
        if existing_content != rendered_expected {
            return Err(ShedError::LockDrift {
                path: lock_display,
                message: "lockfile bytes differ from canonical lock rendering".to_string(),
            });
        }
    } else {
        if let Some(parent) = lockfile_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| ShedError::Io {
                path: parent.display().to_string(),
                message: e.to_string(),
            })?;
        }
        fs::write(lockfile_path, rendered_expected).map_err(|e| ShedError::Io {
            path: lock_display.clone(),
            message: e.to_string(),
        })?;
    }

    let unapproved_packages = bundle.lock.unapproved_packages();
    Ok(LockReport {
        pack_dir: canon_pack.display().to_string(),
        lockfile: lock_display,
        checked_only: check_only,
        staging_only: true,
        proof_verdict: "not-run",
        authorizes_publish: false,
        claims_verified: false,
        signed: false,
        unapproved_packages,
        lock: bundle.lock,
    })
}

/// Offline locked replay and/or integrity check using only `Shed.lock` and packed archives
/// (no source monorepo required).
#[allow(clippy::too_many_arguments)]
pub fn sync_locked(
    lockfile_path: &Path,
    pack_dir: &Path,
    stage_dir_opt: Option<&Path>,
    check_only: bool,
    expected_rattle: Option<&str>,
    expected_bazel: Option<&str>,
    require_approved_contracts: bool,
) -> Result<SyncReport, ShedError> {
    let lock_display = lockfile_path.display().to_string();
    let lock_content = fs::read_to_string(lockfile_path).map_err(|e| ShedError::Io {
        path: lock_display.clone(),
        message: e.to_string(),
    })?;
    let lock = parse_source_lock_toml(&lock_content, &lock_display)?;

    let mut expected_rattle_checked = false;
    if let Some(exp) = expected_rattle {
        if !is_valid_commit_sha(exp) {
            return Err(ShedError::ToolchainInvalid {
                path: "--expected-rattle".to_string(),
                message: format!(
                    "expected exact 40-character lowercase hex commit SHA, found '{}'",
                    exp
                ),
            });
        }
        if lock.toolchain.rattle_commit != exp {
            return Err(ShedError::ToolchainMismatch {
                field: "rattle_commit",
                declared: lock.toolchain.rattle_commit.clone(),
                expected: exp.to_string(),
                source: "--expected-rattle".to_string(),
            });
        }
        expected_rattle_checked = true;
    }

    let mut expected_bazel_checked = false;
    if let Some(exp) = expected_bazel {
        if !is_valid_bazel_version(exp) {
            return Err(ShedError::ToolchainInvalid {
                path: "--expected-bazel".to_string(),
                message: format!("invalid exact Bazel version '{}'", exp),
            });
        }
        if lock.toolchain.bazel_version != exp {
            return Err(ShedError::ToolchainMismatch {
                field: "bazel_version",
                declared: lock.toolchain.bazel_version.clone(),
                expected: exp.to_string(),
                source: "--expected-bazel".to_string(),
            });
        }
        expected_bazel_checked = true;
    }

    let unapproved_packages = lock.unapproved_packages();
    if require_approved_contracts {
        if let Some(first_unapproved) = unapproved_packages.first() {
            let status = lock
                .packages
                .iter()
                .find(|p| p.id == *first_unapproved)
                .map(|p| p.contract_status)
                .unwrap_or(ContractLockStatus::None);
            return Err(ShedError::MissingRequiredContractLock {
                package_id: first_unapproved.clone(),
                reason: format!(
                    "contract status is '{}' (unapproved; refusing locked sync under --require-approved-contracts)",
                    status
                ),
            });
        }
    }

    if !pack_dir.is_dir() {
        return Err(ShedError::Io {
            path: pack_dir.display().to_string(),
            message: "pack directory does not exist or is not a directory".to_string(),
        });
    }
    let canon_pack = fs::canonicalize(pack_dir).map_err(|e| ShedError::Io {
        path: pack_dir.display().to_string(),
        message: e.to_string(),
    })?;
    let canon_lock = fs::canonicalize(lockfile_path).map_err(|e| ShedError::Io {
        path: lock_display.clone(),
        message: e.to_string(),
    })?;

    // Verify every locked package archive offline.
    let locked_versions: BTreeMap<&str, &crate::manifest::Version> = lock
        .packages
        .iter()
        .map(|p| (p.id.as_str(), &p.version))
        .collect();
    let mut verified_trees: Vec<(&LockedPackage, BTreeMap<String, Vec<u8>>)> =
        Vec::with_capacity(lock.packages.len());
    for pkg in &lock.packages {
        let entries = verify_archive_against_lock_entry(&canon_pack, pkg, &locked_versions)?;
        verified_trees.push((pkg, entries));
    }

    let staged_workspace_toml = render_staged_workspace_manifest(&lock)?;

    if check_only {
        let (stage_dir_str, staged_manifest_str) = if let Some(stage_dir) = stage_dir_opt {
            verify_staged_directory(stage_dir, &verified_trees, &staged_workspace_toml)?;
            let canon_stage = fs::canonicalize(stage_dir).map_err(|e| ShedError::Io {
                path: stage_dir.display().to_string(),
                message: e.to_string(),
            })?;
            (
                Some(canon_stage.display().to_string()),
                Some(canon_stage.join("Shed.toml").display().to_string()),
            )
        } else {
            (None, None)
        };

        return Ok(SyncReport {
            mode: "check",
            lockfile: lock_display,
            pack_dir: canon_pack.display().to_string(),
            stage_dir: stage_dir_str,
            staged_manifest: staged_manifest_str,
            staging_only: true,
            proof_verdict: "not-run",
            authorizes_publish: false,
            claims_verified: false,
            signed: false,
            expected_rattle_checked,
            expected_bazel_checked,
            unapproved_packages,
            lock,
        });
    }

    // Replay/stage mode requires a stage_dir.
    let stage_dir = stage_dir_opt.ok_or_else(|| ShedError::AmbiguousStageDir {
        path: "<missing>".to_string(),
        message: "--stage-dir is required unless --check is specified".to_string(),
    })?;

    prepare_stage_dir(stage_dir, &canon_pack, &canon_lock)?;
    let canon_stage = fs::canonicalize(stage_dir).map_err(|e| ShedError::Io {
        path: stage_dir.display().to_string(),
        message: e.to_string(),
    })?;

    // Write verified package files to <stage-dir>/packages/<publisher>/<name>/<version>/<path>.
    for (pkg, entries) in &verified_trees {
        let pkg_root = canon_stage.join(staged_package_rel_dir(pkg));
        for (rel_path, bytes) in entries {
            let full = pkg_root.join(rel_path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).map_err(|e| ShedError::Io {
                    path: parent.display().to_string(),
                    message: e.to_string(),
                })?;
            }
            fs::write(&full, bytes).map_err(|e| ShedError::Io {
                path: full.display().to_string(),
                message: e.to_string(),
            })?;
        }
    }

    let staged_manifest_path = canon_stage.join("Shed.toml");
    fs::write(&staged_manifest_path, &staged_workspace_toml).map_err(|e| ShedError::Io {
        path: staged_manifest_path.display().to_string(),
        message: e.to_string(),
    })?;

    Ok(SyncReport {
        mode: "stage",
        lockfile: lock_display,
        pack_dir: canon_pack.display().to_string(),
        stage_dir: Some(canon_stage.display().to_string()),
        staged_manifest: Some(staged_manifest_path.display().to_string()),
        staging_only: true,
        proof_verdict: "not-run",
        authorizes_publish: false,
        claims_verified: false,
        signed: false,
        expected_rattle_checked,
        expected_bazel_checked,
        unapproved_packages,
        lock,
    })
}

fn build_workspace_bundle(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
) -> Result<BuiltWorkspaceBundle, ShedError> {
    let (plan, resolved_pkgs) = resolve_plan(ws, requested_roots)?;

    let mut archives = Vec::with_capacity(plan.packages.len());
    let mut locked_packages = Vec::with_capacity(plan.packages.len());

    for planned in &plan.packages {
        let pkg = &resolved_pkgs[&planned.id];
        if pkg.is_multi_crate() || pkg.schema != 1 {
            return Err(ShedError::Refused {
                command: "pack",
                message: format!(
                    "multi-crate / schema = 2 packing is implemented in A5; package '{}' uses schema = {}",
                    pkg.id, pkg.schema
                ),
            });
        }
        if !ws.policy.allowed_kinds.contains(&pkg.kind) {
            return Err(ShedError::PolicyViolation {
                package_id: pkg.id.clone(),
                message: format!(
                    "package kind '{}' is disallowed by consuming workspace policy",
                    pkg.kind
                ),
            });
        }

        let entries = collect_package_sources(pkg)?;
        let archive_rel = canonical_archive_rel_path(&pkg.id, &pkg.crate_name, &pkg.version.to_string());
        let tar_bytes = build_canonical_tar(&entries, &archive_rel)?;
        let archive_sha256 = sha256_hex(&tar_bytes);
        let archive_bytes = tar_bytes.len() as u64;

        let mut files = Vec::with_capacity(entries.len());
        let mut manifest_sha256 = None;
        let mut contract_lock_sha256 = None;

        for (rel_path, bytes) in &entries {
            let digest = sha256_hex(bytes);
            if rel_path == "Shed.toml" {
                manifest_sha256 = Some(digest.clone());
            }
            if let Some(ref ct) = pkg.contracts {
                if ct.status == ContractLockStatus::Locked
                    && ct.lock.as_deref() == Some(rel_path.as_str())
                {
                    contract_lock_sha256 = Some(digest.clone());
                }
            }
            files.push(LockedFileEntry {
                path: rel_path.clone(),
                bytes: bytes.len() as u64,
                sha256: digest,
            });
        }

        let source_tree_sha256 = compute_source_tree_sha256(&files);
        let manifest_sha256 = manifest_sha256.ok_or_else(|| ShedError::Io {
            path: pkg.manifest_rel_path.clone(),
            message: "Shed.toml missing from collected source set".to_string(),
        })?;

        let (contract_status, contract_lock, contract_items) = match &pkg.contracts {
            Some(ct) => (ct.status, ct.lock.clone(), ct.items),
            None => (ContractLockStatus::None, None, None),
        };
        let contract_approved = contract_status == ContractLockStatus::Locked;
        let review_state = expected_review_state(contract_status).to_string();

        let locked = LockedPackage {
            id: pkg.id.clone(),
            crate_name: pkg.crate_name.clone(),
            version: pkg.version.clone(),
            license: pkg.license.clone(),
            kind: pkg.kind,
            source: planned.source.clone(),
            source_root: pkg.source_root.clone(),
            bazel_target: pkg.bazel_target.clone(),
            rattle_std: pkg.rattle_std,
            dependencies: planned.dependencies.clone(),
            exclude: pkg.exclude.clone(),
            archive: archive_rel,
            archive_sha256,
            archive_bytes,
            source_tree_sha256,
            manifest_sha256,
            file_count: files.len() as u64,
            contract_status,
            contract_approved,
            review_state,
            contract_lock,
            contract_lock_sha256,
            contract_items,
            files,
        };

        locked_packages.push(locked.clone());
        archives.push(BuiltPackageArchive {
            locked,
            tar_bytes,
            entries,
        });
    }

    let lock = SourceLock {
        schema: LOCK_SCHEMA_VERSION,
        kind: LOCK_KIND.to_string(),
        authorizes_publish: false,
        claims_verified: false,
        signed: false,
        roots: plan.roots,
        toolchain: LockToolchain {
            rattle_commit: plan.toolchain.rattle_commit,
            bazel_version: plan.toolchain.bazel_version,
        },
        policy_snapshot: LockPolicySnapshot {
            require_contract_locks: ws.policy.require_contract_locks,
            allow_package_axioms: ws.policy.allow_package_axioms,
            allow_package_unproved_modules: ws.policy.allow_package_unproved_modules,
            allowed_kinds: ws.policy.allowed_kinds.clone(),
        },
        packages: locked_packages,
    };

    Ok(BuiltWorkspaceBundle { lock, archives })
}

/// Collect the deterministic real Rattle source set for a package:
/// - license and attribution files from the package and its declaring workspace
/// - `Shed.toml`
/// - `CONTRACTS.lock` (only when `contracts.status = "locked"`, validated strictly)
/// - `src/**/*.rt` (or `source_root`'s parent dir `.rt` files)
/// - `specs/**/*.antt` (if present and not excluded)
/// - `proofs/**/*.antt` (if present and not excluded)
///
/// Explicitly excludes shells (`exclude`), rejects undeclared nested subpackages (`BUILD.bazel` /
/// `Shed.toml` in unexcluded child directories), rejects symlinks inside packed trees, rejects
/// unexpected non-Rattle/non-spec files inside source/spec/proof dirs, and rejects stray contract
/// locks when status is unapproved.
pub fn collect_package_sources(
    pkg: &PackageManifest,
) -> Result<BTreeMap<String, Vec<u8>>, ShedError> {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    if is_path_excluded("Shed.toml", &pkg.exclude) {
        return Err(ShedError::ExcludedRequiredFile {
            package_id: pkg.id.clone(),
            field: "manifest",
            path: "Shed.toml".to_string(),
        });
    }
    if is_path_excluded(&pkg.source_root, &pkg.exclude) {
        return Err(ShedError::ExcludedRequiredFile {
            package_id: pkg.id.clone(),
            field: "source_root",
            path: pkg.source_root.clone(),
        });
    }

    // Check immediate child directories for undeclared subpackages / shells.
    let source_top_dir = top_level_segment(&pkg.source_root);
    let read_root = fs::read_dir(&pkg.abs_dir).map_err(|e| ShedError::Io {
        path: pkg.abs_dir.display().to_string(),
        message: e.to_string(),
    })?;
    let mut child_names = Vec::new();
    for entry in read_root {
        let entry = entry.map_err(|e| ShedError::Io {
            path: pkg.abs_dir.display().to_string(),
            message: e.to_string(),
        })?;
        if let Some(name) = entry.file_name().to_str() {
            child_names.push(name.to_string());
        }
    }
    child_names.sort();

    for name in &child_names {
        if is_path_excluded(name, &pkg.exclude) {
            continue;
        }
        if name == "src"
            || name == "specs"
            || name == "proofs"
            || source_top_dir == Some(name.as_str())
        {
            continue;
        }
        let child_path = pkg.abs_dir.join(name);
        let meta = fs::symlink_metadata(&child_path).map_err(|e| ShedError::Io {
            path: child_path.display().to_string(),
            message: e.to_string(),
        })?;
        if meta.file_type().is_dir() {
            if child_path.join("BUILD.bazel").exists() || child_path.join("Shed.toml").exists() {
                return Err(ShedError::UndeclaredSubpackage {
                    package_id: pkg.id.clone(),
                    subpackage: name.clone(),
                });
            }
        }
    }

    // 1. Shed.toml
    let manifest_bytes = match &pkg.expanded {
        Some(bytes) => bytes.clone(),
        None => read_regular_no_symlink(&pkg.abs_dir, "Shed.toml", &pkg.id)?,
    };
    // Replay always installs a member. The root's policy and toolchain are
    // already bound to the source lock and belong only to the staged workspace.
    // Preserve ordinary member manifests byte for byte.
    let manifest_bytes = if pkg.rel_dir.is_empty() || pkg.expanded.is_some() {
        let mut table: toml::Table = toml::from_slice(&manifest_bytes).map_err(
            |err| ShedError::Serialize { message: err.to_string() },
        )?;
        for key in ["workspace", "toolchain", "policy", "registries"] {
            table.remove(key);
        }
        toml::to_string(&table)
            .map_err(|err| ShedError::Serialize { message: err.to_string() })?
            .into_bytes()
    } else {
        manifest_bytes
    };
    files.insert("Shed.toml".to_string(), manifest_bytes);

    // 2. Contract lock handling (strictly honest: locked must exist and validate; unapproved must
    //    NOT have a stray lock file on disk).
    match &pkg.contracts {
        Some(ct) => match ct.status {
            ContractLockStatus::Locked => {
                let lock_rel = ct.lock.as_deref().ok_or_else(|| {
                    ShedError::MissingRequiredContractLock {
                        package_id: pkg.id.clone(),
                        reason: "contracts.status is 'locked' without a lock file path".to_string(),
                    }
                })?;
                if is_path_excluded(lock_rel, &pkg.exclude) {
                    return Err(ShedError::ExcludedRequiredFile {
                        package_id: pkg.id.clone(),
                        field: "contracts.lock",
                        path: lock_rel.to_string(),
                    });
                }
                let lock_abs = pkg.abs_dir.join(lock_rel);
                if !lock_abs.exists() {
                    return Err(ShedError::MissingRequiredContractLock {
                        package_id: pkg.id.clone(),
                        reason: format!("declared contract lock '{}' does not exist", lock_rel),
                    });
                }
                let lock_bytes = read_regular_no_symlink(&pkg.abs_dir, lock_rel, &pkg.id)?;
                let lock_str = std::str::from_utf8(&lock_bytes).map_err(|_| {
                    ShedError::InvalidContractLock {
                        package_id: pkg.id.clone(),
                        lock_path: lock_rel.to_string(),
                        message: "contract lock is not valid UTF-8".to_string(),
                    }
                })?;
                let _ = parse_and_check_contracts_lock_content(
                    lock_str,
                    &pkg.id,
                    &pkg.crate_name,
                    lock_rel,
                    ct.items,
                )?;
                files.insert(lock_rel.to_string(), lock_bytes);
            }
            ContractLockStatus::CandidateUnreviewed | ContractLockStatus::None => {
                if let Some(ref lock_rel) = ct.lock {
                    let lock_abs = pkg.abs_dir.join(lock_rel);
                    if fs::symlink_metadata(&lock_abs).is_ok() {
                        return Err(ShedError::UnexpectedSourceFile {
                            package_id: pkg.id.clone(),
                            path: lock_rel.clone(),
                            reason: format!(
                                "contract lock file '{}' exists on disk while manifest contracts.status is '{}' (drift/ambiguity)",
                                lock_rel, ct.status
                            ),
                        });
                    }
                }
            }
        },
        None => {
            if fs::symlink_metadata(pkg.abs_dir.join("CONTRACTS.lock")).is_ok() {
                return Err(ShedError::UnexpectedSourceFile {
                    package_id: pkg.id.clone(),
                    path: "CONTRACTS.lock".to_string(),
                    reason: "CONTRACTS.lock exists on disk while manifest omits [contracts]"
                        .to_string(),
                });
            }
        }
    }

    // 3. Rattle crate sources (source_root + sibling/nested `.rt` files in its directory).
    let sr_abs = pkg.abs_dir.join(&pkg.source_root);
    if !sr_abs.exists() {
        return Err(ShedError::MissingSourceRoot {
            package_id: pkg.id.clone(),
            source_root: pkg.source_root.clone(),
        });
    }
    if !pkg.source_root.ends_with(".rt") {
        return Err(ShedError::UnexpectedSourceFile {
            package_id: pkg.id.clone(),
            path: pkg.source_root.clone(),
            reason: "source_root must be a '.rt' Rattle source file".to_string(),
        });
    }
    // Check source_root itself is a regular non-symlink file.
    let _ = read_regular_no_symlink(&pkg.abs_dir, &pkg.source_root, &pkg.id)?;

    if let Some(parent_rel) = parent_posix(&pkg.source_root) {
        collect_typed_dir(
            &pkg.abs_dir,
            &parent_rel,
            ".rt",
            &pkg.exclude,
            &pkg.id,
            &mut files,
        )?;
    } else {
        let bytes = read_regular_no_symlink(&pkg.abs_dir, &pkg.source_root, &pkg.id)?;
        files.insert(pkg.source_root.clone(), bytes);
    }

    // 4. Optional `specs/` (`.antt` only) and `proofs/` (`.antt` only).
    for dir_name in ["specs", "proofs"] {
        if is_path_excluded(dir_name, &pkg.exclude) {
            continue;
        }
        let dir_abs = pkg.abs_dir.join(dir_name);
        if let Ok(meta) = fs::symlink_metadata(&dir_abs) {
            if meta.file_type().is_symlink() {
                return Err(ShedError::SymlinkNotAllowed {
                    package_id: pkg.id.clone(),
                    path: dir_name.to_string(),
                });
            }
            if meta.file_type().is_dir() {
                collect_typed_dir(
                    &pkg.abs_dir,
                    dir_name,
                    ".antt",
                    &pkg.exclude,
                    &pkg.id,
                    &mut files,
                )?;
            }
        }
    }

    legal::collect(pkg, &mut files)?;
    Ok(files)
}

fn collect_typed_dir(
    pkg_abs: &Path,
    rel_dir: &str,
    required_ext: &str,
    exclude: &[String],
    package_id: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ShedError> {
    if is_path_excluded(rel_dir, exclude) {
        return Ok(());
    }
    let abs_dir = pkg_abs.join(rel_dir);
    let meta = fs::symlink_metadata(&abs_dir).map_err(|e| ShedError::Io {
        path: abs_dir.display().to_string(),
        message: e.to_string(),
    })?;
    if meta.file_type().is_symlink() {
        return Err(ShedError::SymlinkNotAllowed {
            package_id: package_id.to_string(),
            path: rel_dir.to_string(),
        });
    }
    if !meta.file_type().is_dir() {
        return Err(ShedError::UnexpectedSourceFile {
            package_id: package_id.to_string(),
            path: rel_dir.to_string(),
            reason: "expected directory".to_string(),
        });
    }

    let mut names = Vec::new();
    for entry in fs::read_dir(&abs_dir).map_err(|e| ShedError::Io {
        path: abs_dir.display().to_string(),
        message: e.to_string(),
    })? {
        let entry = entry.map_err(|e| ShedError::Io {
            path: abs_dir.display().to_string(),
            message: e.to_string(),
        })?;
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            return Err(ShedError::UnexpectedSourceFile {
                package_id: package_id.to_string(),
                path: rel_dir.to_string(),
                reason: "non-UTF-8 filename in source directory".to_string(),
            });
        };
        names.push(name);
    }
    names.sort();

    for name in names {
        let child_rel = format!("{}/{}", rel_dir, name);
        if is_path_excluded(&child_rel, exclude) {
            continue;
        }
        let child_abs = pkg_abs.join(&child_rel);
        let child_meta = fs::symlink_metadata(&child_abs).map_err(|e| ShedError::Io {
            path: child_abs.display().to_string(),
            message: e.to_string(),
        })?;
        if child_meta.file_type().is_symlink() {
            return Err(ShedError::SymlinkNotAllowed {
                package_id: package_id.to_string(),
                path: child_rel,
            });
        }
        if child_meta.file_type().is_dir() {
            collect_typed_dir(pkg_abs, &child_rel, required_ext, exclude, package_id, out)?;
        } else if child_meta.file_type().is_file() {
            if !name.ends_with(required_ext) {
                return Err(ShedError::UnexpectedSourceFile {
                    package_id: package_id.to_string(),
                    path: child_rel,
                    reason: format!(
                        "only '{}' files are permitted inside '{}' (unexpected shell/script/non-crate file)",
                        required_ext, rel_dir
                    ),
                });
            }
            let bytes = fs::read(&child_abs).map_err(|e| ShedError::Io {
                path: child_abs.display().to_string(),
                message: e.to_string(),
            })?;
            out.insert(child_rel, bytes);
        } else {
            return Err(ShedError::UnexpectedSourceFile {
                package_id: package_id.to_string(),
                path: child_rel,
                reason: "special non-regular file is not allowed in packed archive".to_string(),
            });
        }
    }
    Ok(())
}

fn read_regular_no_symlink(
    pkg_abs: &Path,
    rel_path: &str,
    package_id: &str,
) -> Result<Vec<u8>, ShedError> {
    let mut cur = pkg_abs.to_path_buf();
    for seg in rel_path.split('/') {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).map_err(|e| ShedError::Io {
            path: cur.display().to_string(),
            message: e.to_string(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(ShedError::SymlinkNotAllowed {
                package_id: package_id.to_string(),
                path: rel_path.to_string(),
            });
        }
    }
    let meta = fs::symlink_metadata(&cur).map_err(|e| ShedError::Io {
        path: cur.display().to_string(),
        message: e.to_string(),
    })?;
    if !meta.file_type().is_file() {
        return Err(ShedError::UnexpectedSourceFile {
            package_id: package_id.to_string(),
            path: rel_path.to_string(),
            reason: "expected regular file".to_string(),
        });
    }
    fs::read(&cur).map_err(|e| ShedError::Io {
        path: cur.display().to_string(),
        message: e.to_string(),
    })
}

fn verify_packed_archive_against_expected(
    canon_pack: &Path,
    expected: &BuiltPackageArchive,
) -> Result<(), ShedError> {
    let arch_segs: Vec<String> = expected
        .locked
        .archive
        .split('/')
        .map(|s| s.to_string())
        .collect();
    let abs_archive = check_symlink_containment(
        canon_pack,
        &arch_segs,
        &expected.locked.archive,
        "package.archive",
        &expected.locked.archive,
        "pack-dir",
    )?;
    if !abs_archive.is_file() {
        return Err(ShedError::ArchiveDrift {
            package_id: expected.locked.id.clone(),
            archive: expected.locked.archive.clone(),
            message: "packed archive is missing on disk (run `shed pack` first)".to_string(),
        });
    }
    if let Some(parent) = abs_archive.parent() {
        check_no_ambiguous_archive_siblings(
            parent,
            abs_archive
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        )?;
    }
    let actual_bytes = fs::read(&abs_archive).map_err(|e| ShedError::Io {
        path: abs_archive.display().to_string(),
        message: e.to_string(),
    })?;
    let actual_sha = sha256_hex(&actual_bytes);
    if actual_sha != expected.locked.archive_sha256 {
        return Err(ShedError::ArchiveDigestMismatch {
            package_id: expected.locked.id.clone(),
            archive: expected.locked.archive.clone(),
            expected: expected.locked.archive_sha256.clone(),
            actual: actual_sha,
        });
    }
    if actual_bytes != expected.tar_bytes {
        return Err(ShedError::ArchiveDrift {
            package_id: expected.locked.id.clone(),
            archive: expected.locked.archive.clone(),
            message: "packed archive bytes differ from deterministic workspace pack".to_string(),
        });
    }
    let parsed = parse_canonical_tar(&actual_bytes, &expected.locked.archive)?;
    if parsed != expected.entries {
        return Err(ShedError::ArchiveDrift {
            package_id: expected.locked.id.clone(),
            archive: expected.locked.archive.clone(),
            message: "parsed archive entries differ from workspace sources".to_string(),
        });
    }
    Ok(())
}

fn verify_archive_against_lock_entry(
    canon_pack: &Path,
    pkg: &LockedPackage,
    locked_versions: &BTreeMap<&str, &crate::manifest::Version>,
) -> Result<BTreeMap<String, Vec<u8>>, ShedError> {
    let arch_segs = normalize_relative_path(
        &[],
        &pkg.archive,
        &pkg.archive,
        "package.archive",
        "pack-dir",
        false,
    )?;
    let abs_archive = check_symlink_containment(
        canon_pack,
        &arch_segs,
        &pkg.archive,
        "package.archive",
        &pkg.archive,
        "pack-dir",
    )?;
    if !abs_archive.is_file() {
        return Err(ShedError::ArchiveDrift {
            package_id: pkg.id.clone(),
            archive: pkg.archive.clone(),
            message: "locked archive file is missing in pack directory".to_string(),
        });
    }
    // Reject symlink directly on the archive file as well.
    let meta = fs::symlink_metadata(&abs_archive).map_err(|e| ShedError::Io {
        path: abs_archive.display().to_string(),
        message: e.to_string(),
    })?;
    if meta.file_type().is_symlink() {
        return Err(ShedError::SymlinkNotAllowed {
            package_id: pkg.id.clone(),
            path: pkg.archive.clone(),
        });
    }
    if let Some(parent) = abs_archive.parent() {
        check_no_ambiguous_archive_siblings(
            parent,
            abs_archive
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        )?;
    }

    let raw_bytes = fs::read(&abs_archive).map_err(|e| ShedError::Io {
        path: abs_archive.display().to_string(),
        message: e.to_string(),
    })?;
    if raw_bytes.len() as u64 != pkg.archive_bytes {
        return Err(ShedError::ArchiveDrift {
            package_id: pkg.id.clone(),
            archive: pkg.archive.clone(),
            message: format!(
                "archive byte length mismatch: lock expects {}, found {}",
                pkg.archive_bytes,
                raw_bytes.len()
            ),
        });
    }
    let actual_sha = sha256_hex(&raw_bytes);
    if actual_sha != pkg.archive_sha256 {
        return Err(ShedError::ArchiveDigestMismatch {
            package_id: pkg.id.clone(),
            archive: pkg.archive.clone(),
            expected: pkg.archive_sha256.clone(),
            actual: actual_sha,
        });
    }

    let entries = parse_canonical_tar(&raw_bytes, &pkg.archive)?;

    // Exact 1-to-1 file list, size, and SHA-256 verification.
    if entries.len() != pkg.files.len() {
        return Err(ShedError::ArchiveDrift {
            package_id: pkg.id.clone(),
            archive: pkg.archive.clone(),
            message: format!(
                "archive file count mismatch: lock expects {}, found {}",
                pkg.files.len(),
                entries.len()
            ),
        });
    }
    for locked_file in &pkg.files {
        let Some(data) = entries.get(&locked_file.path) else {
            return Err(ShedError::ArchiveDrift {
                package_id: pkg.id.clone(),
                archive: pkg.archive.clone(),
                message: format!("locked file '{}' is missing from archive", locked_file.path),
            });
        };
        if data.len() as u64 != locked_file.bytes {
            return Err(ShedError::ArchiveDrift {
                package_id: pkg.id.clone(),
                archive: pkg.archive.clone(),
                message: format!(
                    "file '{}' length mismatch: lock expects {}, found {}",
                    locked_file.path,
                    locked_file.bytes,
                    data.len()
                ),
            });
        }
        let file_sha = sha256_hex(data);
        if file_sha != locked_file.sha256 {
            return Err(ShedError::ArchiveDrift {
                package_id: pkg.id.clone(),
                archive: pkg.archive.clone(),
                message: format!(
                    "file '{}' digest mismatch: lock expects {}, found {}",
                    locked_file.path, locked_file.sha256, file_sha
                ),
            });
        }
        if is_path_excluded(&locked_file.path, &pkg.exclude) {
            return Err(ShedError::ArchiveDrift {
                package_id: pkg.id.clone(),
                archive: pkg.archive.clone(),
                message: format!(
                    "archive contains excluded path '{}'",
                    locked_file.path
                ),
            });
        }
        if locked_file.path == "BUILD.bazel"
            || locked_file.path.ends_with("/BUILD.bazel")
            || locked_file.path.ends_with(".sh")
            || (pkg.kind == PackageKind::PureRattle && locked_file.path.ends_with(".rs"))
        {
            return Err(ShedError::ArchiveDrift {
                package_id: pkg.id.clone(),
                archive: pkg.archive.clone(),
                message: format!(
                    "archive contains forbidden build/shell file '{}'",
                    locked_file.path
                ),
            });
        }
    }

    // Parse internal Shed.toml and verify zero drift between archive manifest and lock entry.
    let manifest_bytes = entries.get("Shed.toml").ok_or_else(|| ShedError::ArchiveDrift {
        package_id: pkg.id.clone(),
        archive: pkg.archive.clone(),
        message: "archive is missing Shed.toml".to_string(),
    })?;
    let manifest_str = std::str::from_utf8(manifest_bytes).map_err(|_| ShedError::ArchiveDrift {
        package_id: pkg.id.clone(),
        archive: pkg.archive.clone(),
        message: "Shed.toml inside archive is not valid UTF-8".to_string(),
    })?;
    let parsed_manifest =
        parse_archived_package_manifest(manifest_str, &format!("{}:Shed.toml", pkg.archive))?;
    verify_manifest_matches_locked(&parsed_manifest, pkg, locked_versions)?;

    // Verify locked CONTRACTS.lock integrity inside the archive when status = "locked".
    if pkg.contract_status == ContractLockStatus::Locked {
        let lock_rel = pkg
            .contract_lock
            .as_deref()
            .ok_or_else(|| ShedError::ArchiveDrift {
                package_id: pkg.id.clone(),
                archive: pkg.archive.clone(),
                message: "locked package missing contract_lock path".to_string(),
            })?;
        let lock_bytes = entries.get(lock_rel).ok_or_else(|| ShedError::ArchiveDrift {
            package_id: pkg.id.clone(),
            archive: pkg.archive.clone(),
            message: format!("locked archive missing contract lock '{}'", lock_rel),
        })?;
        let lock_str = std::str::from_utf8(lock_bytes).map_err(|_| ShedError::ArchiveDrift {
            package_id: pkg.id.clone(),
            archive: pkg.archive.clone(),
            message: format!("contract lock '{}' inside archive is not valid UTF-8", lock_rel),
        })?;
        let _ = parse_and_check_contracts_lock_content(
            lock_str,
            &pkg.id,
            &pkg.crate_name,
            lock_rel,
            pkg.contract_items,
        )?;
    }

    Ok(entries)
}

fn verify_manifest_matches_locked(
    manifest: &PackageManifest,
    locked: &LockedPackage,
    locked_versions: &BTreeMap<&str, &crate::manifest::Version>,
) -> Result<(), ShedError> {
    let mismatch = |field: &str| ShedError::ArchiveDrift {
        package_id: locked.id.clone(),
        archive: locked.archive.clone(),
        message: format!(
            "archived Shed.toml disagrees with lockfile on field '{}'",
            field
        ),
    };

    if manifest.id != locked.id {
        return Err(mismatch("package.id"));
    }
    if manifest.crate_name != locked.crate_name {
        return Err(mismatch("package.crate_name"));
    }
    if manifest.version != locked.version {
        return Err(mismatch("package.version"));
    }
    if manifest.license != locked.license {
        return Err(mismatch("package.license"));
    }
    if manifest.kind != locked.kind {
        return Err(mismatch("package.kind"));
    }
    if manifest.source_root != locked.source_root {
        return Err(mismatch("package.source_root"));
    }
    if manifest.bazel_target != locked.bazel_target {
        return Err(mismatch("package.bazel_target"));
    }
    if manifest.rattle_std != locked.rattle_std {
        return Err(mismatch("package.rattle_std"));
    }
    if manifest.exclude != locked.exclude {
        return Err(mismatch("package.exclude"));
    }

    let manifest_deps: Vec<String> = manifest.dependencies.keys().cloned().collect();
    if manifest_deps != locked.dependencies {
        return Err(mismatch("dependencies"));
    }
    for (dep_id, dep_spec) in &manifest.dependencies {
        let Some(&locked_dep_ver) = locked_versions.get(dep_id.as_str()) else {
            return Err(mismatch("dependencies"));
        };
        if dep_spec.version != *locked_dep_ver {
            return Err(ShedError::ArchiveDrift {
                package_id: locked.id.clone(),
                archive: locked.archive.clone(),
                message: format!(
                    "archived Shed.toml requires '{} {}', but lockfile resolves '{} {}'",
                    dep_id, dep_spec.version, dep_id, locked_dep_ver
                ),
            });
        }
    }

    let (m_status, m_lock, m_items) = match &manifest.contracts {
        Some(c) => (c.status, c.lock.clone(), c.items),
        None => (ContractLockStatus::None, None, None),
    };
    if m_status != locked.contract_status
        || m_lock != locked.contract_lock
        || m_items != locked.contract_items
    {
        return Err(mismatch("contracts"));
    }

    Ok(())
}

fn check_no_ambiguous_archive_siblings(
    ver_dir: &Path,
    expected_filename: &str,
) -> Result<(), ShedError> {
    let entries = fs::read_dir(ver_dir).map_err(|e| ShedError::Io {
        path: ver_dir.display().to_string(),
        message: e.to_string(),
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| ShedError::Io {
            path: ver_dir.display().to_string(),
            message: e.to_string(),
        })?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str != expected_filename {
            return Err(ShedError::AmbiguousArchiveDir {
                path: ver_dir.display().to_string(),
                message: format!(
                    "unexpected sibling entry '{}' alongside expected archive '{}'",
                    name_str, expected_filename
                ),
            });
        }
    }
    Ok(())
}

fn prepare_stage_dir(
    stage_dir: &Path,
    canon_pack: &Path,
    canon_lock: &Path,
) -> Result<(), ShedError> {
    if stage_dir.exists() {
        let meta = fs::symlink_metadata(stage_dir).map_err(|e| ShedError::Io {
            path: stage_dir.display().to_string(),
            message: e.to_string(),
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(ShedError::AmbiguousStageDir {
                path: stage_dir.display().to_string(),
                message: "stage-dir must be a regular directory (not a symlink or file)".to_string(),
            });
        }
        let canon_stage = fs::canonicalize(stage_dir).map_err(|e| ShedError::Io {
            path: stage_dir.display().to_string(),
            message: e.to_string(),
        })?;
        ensure_no_path_overlap(&canon_stage, canon_pack, canon_lock)?;

        let mut entries = fs::read_dir(&canon_stage).map_err(|e| ShedError::Io {
            path: canon_stage.display().to_string(),
            message: e.to_string(),
        })?;
        if entries.next().is_some() {
            return Err(ShedError::AmbiguousStageDir {
                path: stage_dir.display().to_string(),
                message: "staging directory is non-empty (use a fresh directory)".to_string(),
            });
        }
    } else {
        fs::create_dir_all(stage_dir).map_err(|e| ShedError::Io {
            path: stage_dir.display().to_string(),
            message: e.to_string(),
        })?;
        let canon_stage = fs::canonicalize(stage_dir).map_err(|e| ShedError::Io {
            path: stage_dir.display().to_string(),
            message: e.to_string(),
        })?;
        ensure_no_path_overlap(&canon_stage, canon_pack, canon_lock)?;
    }
    Ok(())
}

fn ensure_no_path_overlap(
    canon_stage: &Path,
    canon_pack: &Path,
    canon_lock: &Path,
) -> Result<(), ShedError> {
    if canon_stage == canon_pack
        || canon_stage.starts_with(canon_pack)
        || canon_pack.starts_with(canon_stage)
    {
        return Err(ShedError::AmbiguousStageDir {
            path: canon_stage.display().to_string(),
            message: "stage-dir must not overlap with pack-dir".to_string(),
        });
    }
    if canon_lock.starts_with(canon_stage) {
        return Err(ShedError::AmbiguousStageDir {
            path: canon_stage.display().to_string(),
            message: "stage-dir must not contain the input lockfile".to_string(),
        });
    }
    Ok(())
}

fn verify_staged_directory(
    stage_dir: &Path,
    verified_trees: &[(&LockedPackage, BTreeMap<String, Vec<u8>>)],
    expected_workspace_toml: &str,
) -> Result<(), ShedError> {
    if !stage_dir.is_dir() {
        return Err(ShedError::StageDrift {
            path: stage_dir.display().to_string(),
            message: "staged directory does not exist".to_string(),
        });
    }

    let mut expected_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    expected_files.insert(
        "Shed.toml".to_string(),
        expected_workspace_toml.as_bytes().to_vec(),
    );
    for (pkg, entries) in verified_trees {
        let prefix = staged_package_rel_dir(pkg);
        for (rel, bytes) in entries {
            expected_files.insert(format!("{}/{}", prefix, rel), bytes.clone());
        }
    }

    let mut actual_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    collect_all_stage_files(stage_dir, &[], &mut actual_files)?;

    for (path, exp_bytes) in &expected_files {
        match actual_files.get(path) {
            None => {
                return Err(ShedError::StageDrift {
                    path: stage_dir.display().to_string(),
                    message: format!("missing staged file '{}'", path),
                });
            }
            Some(act_bytes) if act_bytes != exp_bytes => {
                return Err(ShedError::StageDrift {
                    path: stage_dir.display().to_string(),
                    message: format!("staged file '{}' differs from locked archive contents", path),
                });
            }
            Some(_) => {}
        }
    }
    for path in actual_files.keys() {
        if !expected_files.contains_key(path) {
            return Err(ShedError::StageDrift {
                path: stage_dir.display().to_string(),
                message: format!("unexpected untracked file '{}' in staged directory", path),
            });
        }
    }

    Ok(())
}

fn collect_all_stage_files(
    stage_root: &Path,
    prefix: &[String],
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ShedError> {
    let mut cur = stage_root.to_path_buf();
    for seg in prefix {
        cur.push(seg);
    }

    let mut names = Vec::new();
    for entry in fs::read_dir(&cur).map_err(|e| ShedError::Io {
        path: cur.display().to_string(),
        message: e.to_string(),
    })? {
        let entry = entry.map_err(|e| ShedError::Io {
            path: cur.display().to_string(),
            message: e.to_string(),
        })?;
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            return Err(ShedError::StageDrift {
                path: cur.display().to_string(),
                message: "non-UTF-8 filename in staged directory".to_string(),
            });
        };
        names.push(name);
    }
    names.sort();

    for name in names {
        let mut child_segs = prefix.to_vec();
        child_segs.push(name);
        let rel = segments_to_posix(&child_segs);
        let child_abs = cur.join(child_segs.last().unwrap());
        let meta = fs::symlink_metadata(&child_abs).map_err(|e| ShedError::Io {
            path: child_abs.display().to_string(),
            message: e.to_string(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(ShedError::StageDrift {
                path: stage_root.display().to_string(),
                message: format!("unexpected symlink '{}' in staged directory", rel),
            });
        }
        if meta.file_type().is_dir() {
            collect_all_stage_files(stage_root, &child_segs, out)?;
        } else if meta.file_type().is_file() {
            let bytes = fs::read(&child_abs).map_err(|e| ShedError::Io {
                path: child_abs.display().to_string(),
                message: e.to_string(),
            })?;
            out.insert(rel, bytes);
        } else {
            return Err(ShedError::StageDrift {
                path: stage_root.display().to_string(),
                message: format!("unexpected non-regular entry '{}' in staged directory", rel),
            });
        }
    }
    Ok(())
}

pub fn staged_package_rel_dir(pkg: &LockedPackage) -> String {
    format!("packages/{}/{}", pkg.id, pkg.version)
}

pub fn render_staged_workspace_manifest(lock: &SourceLock) -> Result<String, ShedError> {
    let mut root = toml::Table::new();
    root.insert("schema".to_string(), toml::Value::Integer(1));

    let mut ws = toml::Table::new();
    ws.insert(
        "name".to_string(),
        toml::Value::String("shed-staged-replay".to_string()),
    );
    let members: Vec<toml::Value> = lock
        .packages
        .iter()
        .map(|p| toml::Value::String(staged_package_rel_dir(p)))
        .collect();
    ws.insert("members".to_string(), toml::Value::Array(members));
    root.insert("workspace".to_string(), toml::Value::Table(ws));

    let mut tc = toml::Table::new();
    tc.insert(
        "rattle_commit".to_string(),
        toml::Value::String(lock.toolchain.rattle_commit.clone()),
    );
    tc.insert(
        "bazel_version".to_string(),
        toml::Value::String(lock.toolchain.bazel_version.clone()),
    );
    root.insert("toolchain".to_string(), toml::Value::Table(tc));

    let mut pol = toml::Table::new();
    pol.insert(
        "require_contract_locks".to_string(),
        toml::Value::Boolean(lock.policy_snapshot.require_contract_locks),
    );
    pol.insert(
        "allow_package_axioms".to_string(),
        toml::Value::Boolean(lock.policy_snapshot.allow_package_axioms),
    );
    pol.insert(
        "allow_package_unproved_modules".to_string(),
        toml::Value::Boolean(lock.policy_snapshot.allow_package_unproved_modules),
    );
    pol.insert(
        "allowed_kinds".to_string(),
        toml::Value::Array(
            lock.policy_snapshot
                .allowed_kinds
                .iter()
                .map(|k| toml::Value::String(k.as_str().to_string()))
                .collect(),
        ),
    );
    root.insert("policy".to_string(), toml::Value::Table(pol));

    toml::to_string_pretty(&root).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn canonical_archive_rel_path(pkg_id: &str, crate_name: &str, version: &str) -> String {
    format!("archives/{}/{}/{}-{}.shed.tar", pkg_id, version, crate_name, version)
}

fn is_path_excluded(rel_path: &str, exclude: &[String]) -> bool {
    for ex in exclude {
        if rel_path == ex {
            return true;
        }
        if let Some(rest) = rel_path.strip_prefix(ex.as_str()) {
            if rest.starts_with('/') {
                return true;
            }
        }
    }
    false
}

fn parent_posix(rel_path: &str) -> Option<String> {
    let idx = rel_path.rfind('/')?;
    if idx == 0 {
        None
    } else {
        Some(rel_path[..idx].to_string())
    }
}

fn top_level_segment(rel_path: &str) -> Option<&str> {
    let mut comps = Path::new(rel_path).components();
    match comps.next() {
        Some(Component::Normal(s)) => s.to_str(),
        _ => None,
    }
}

fn describe_lock_drift(existing: &SourceLock, expected: &SourceLock) -> String {
    if existing.toolchain != expected.toolchain {
        return format!(
            "toolchain drifted (lock: rattle={} bazel={}, workspace: rattle={} bazel={})",
            existing.toolchain.rattle_commit,
            existing.toolchain.bazel_version,
            expected.toolchain.rattle_commit,
            expected.toolchain.bazel_version
        );
    }
    if existing.roots != expected.roots {
        return format!(
            "roots drifted (lock: {:?}, workspace: {:?})",
            existing.roots, expected.roots
        );
    }
    if existing.policy_snapshot != expected.policy_snapshot {
        return "policy_snapshot drifted from workspace [policy]".to_string();
    }
    let existing_ids: BTreeSet<&str> = existing.packages.iter().map(|p| p.id.as_str()).collect();
    let expected_ids: BTreeSet<&str> = expected.packages.iter().map(|p| p.id.as_str()).collect();
    if existing_ids != expected_ids {
        return format!(
            "package set drifted (lock: {:?}, workspace: {:?})",
            existing_ids, expected_ids
        );
    }
    for (a, b) in existing.packages.iter().zip(expected.packages.iter()) {
        if a != b {
            return format!(
                "package '{}' drifted (archive_sha256 lock={} vs workspace={}, source_tree_sha256 lock={} vs workspace={})",
                b.id, a.archive_sha256, b.archive_sha256, a.source_tree_sha256, b.source_tree_sha256
            );
        }
    }
    "lockfile differs from current workspace".to_string()
}
