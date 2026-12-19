//! Immutable source lock (`Shed.lock`) schema, canonical TOML rendering, and strict parser.
//!
//! Strictly separates the immutable source lock (graph, toolchain, archive/source hashes) from
//! verification verdicts and review approvals (`authorizes_publish = false`, `claims_verified = false`,
//! `signed = false`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::archive::validate_archive_entry_path;
use crate::error::ShedError;
use crate::manifest::{
    is_valid_bazel_version, is_valid_commit_sha, is_valid_registry_id, validate_bazel_target,
    validate_crate_name, validate_package_id, ContractLockStatus, DependencySource, PackageKind,
    Version,
};
use crate::paths::{normalize_relative_path, segments_to_posix};
use crate::sha256::{is_valid_sha256_hex, Sha256};

pub const LOCK_SCHEMA_VERSION: u64 = 1;
pub const LOCK_KIND: &str = "shed-source-lock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedFileEntry {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedPackage {
    pub id: String,
    pub crate_name: String,
    pub version: Version,
    pub license: String,
    pub kind: PackageKind,
    pub source: DependencySource,
    pub source_root: String,
    pub bazel_target: String,
    pub rattle_std: bool,
    pub dependencies: Vec<String>,
    pub exclude: Vec<String>,
    pub archive: String,
    pub archive_sha256: String,
    pub archive_bytes: u64,
    pub source_tree_sha256: String,
    pub manifest_sha256: String,
    pub file_count: u64,
    pub contract_status: ContractLockStatus,
    pub contract_approved: bool,
    pub review_state: String,
    pub contract_lock: Option<String>,
    pub contract_lock_sha256: Option<String>,
    pub contract_items: Option<u64>,
    pub files: Vec<LockedFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockToolchain {
    pub rattle_commit: String,
    pub bazel_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockPolicySnapshot {
    pub require_contract_locks: bool,
    pub allow_package_axioms: bool,
    pub allow_package_unproved_modules: bool,
    pub allowed_kinds: BTreeSet<PackageKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLock {
    pub schema: u64,
    pub kind: String,
    pub authorizes_publish: bool,
    pub claims_verified: bool,
    pub signed: bool,
    pub roots: Vec<String>,
    pub toolchain: LockToolchain,
    pub policy_snapshot: LockPolicySnapshot,
    pub packages: Vec<LockedPackage>,
}

impl SourceLock {
    pub fn unapproved_packages(&self) -> Vec<String> {
        self.packages
            .iter()
            .filter(|p| !p.contract_approved)
            .map(|p| p.id.clone())
            .collect()
    }
}

pub fn expected_review_state(status: ContractLockStatus) -> &'static str {
    match status {
        ContractLockStatus::Locked => "approved-contract-lock",
        ContractLockStatus::CandidateUnreviewed => "unapproved-candidate",
        ContractLockStatus::None => "no-contract-lock",
    }
}

pub fn compute_source_tree_sha256(files: &[LockedFileEntry]) -> String {
    let mut h = Sha256::new();
    h.update(b"shed-source-tree-v1\n");
    for entry in files {
        h.update(entry.path.as_bytes());
        h.update(b"\0");
        h.update(entry.bytes.to_string().as_bytes());
        h.update(b"\0");
        h.update(entry.sha256.as_bytes());
        h.update(b"\n");
    }
    h.finalize_hex()
}

pub fn render_source_lock_toml(lock: &SourceLock) -> Result<String, ShedError> {
    let mut root = toml::Table::new();
    root.insert(
        "schema".to_string(),
        toml::Value::Integer(lock.schema as i64),
    );
    root.insert("kind".to_string(), toml::Value::String(lock.kind.clone()));
    root.insert(
        "authorizes_publish".to_string(),
        toml::Value::Boolean(lock.authorizes_publish),
    );
    root.insert(
        "claims_verified".to_string(),
        toml::Value::Boolean(lock.claims_verified),
    );
    root.insert("signed".to_string(), toml::Value::Boolean(lock.signed));
    root.insert(
        "roots".to_string(),
        toml::Value::Array(
            lock.roots
                .iter()
                .map(|r| toml::Value::String(r.clone()))
                .collect(),
        ),
    );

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
    root.insert("policy_snapshot".to_string(), toml::Value::Table(pol));

    let mut pkg_arr = Vec::with_capacity(lock.packages.len());
    for pkg in &lock.packages {
        pkg_arr.push(toml::Value::Table(locked_package_to_toml(pkg)));
    }
    root.insert("package".to_string(), toml::Value::Array(pkg_arr));

    toml::to_string_pretty(&root).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn locked_package_to_toml(pkg: &LockedPackage) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("id".to_string(), toml::Value::String(pkg.id.clone()));
    t.insert(
        "crate_name".to_string(),
        toml::Value::String(pkg.crate_name.clone()),
    );
    t.insert(
        "version".to_string(),
        toml::Value::String(pkg.version.to_string()),
    );
    t.insert(
        "license".to_string(),
        toml::Value::String(pkg.license.clone()),
    );
    t.insert(
        "kind".to_string(),
        toml::Value::String(pkg.kind.as_str().to_string()),
    );
    t.insert(
        "source".to_string(),
        toml::Value::String(pkg.source.to_string()),
    );
    t.insert(
        "source_root".to_string(),
        toml::Value::String(pkg.source_root.clone()),
    );
    t.insert(
        "bazel_target".to_string(),
        toml::Value::String(pkg.bazel_target.clone()),
    );
    t.insert("rattle_std".to_string(), toml::Value::Boolean(pkg.rattle_std));
    t.insert(
        "dependencies".to_string(),
        toml::Value::Array(
            pkg.dependencies
                .iter()
                .map(|d| toml::Value::String(d.clone()))
                .collect(),
        ),
    );
    t.insert(
        "exclude".to_string(),
        toml::Value::Array(
            pkg.exclude
                .iter()
                .map(|e| toml::Value::String(e.clone()))
                .collect(),
        ),
    );
    t.insert(
        "archive".to_string(),
        toml::Value::String(pkg.archive.clone()),
    );
    t.insert(
        "archive_sha256".to_string(),
        toml::Value::String(pkg.archive_sha256.clone()),
    );
    t.insert(
        "archive_bytes".to_string(),
        toml::Value::Integer(pkg.archive_bytes as i64),
    );
    t.insert(
        "source_tree_sha256".to_string(),
        toml::Value::String(pkg.source_tree_sha256.clone()),
    );
    t.insert(
        "manifest_sha256".to_string(),
        toml::Value::String(pkg.manifest_sha256.clone()),
    );
    t.insert(
        "file_count".to_string(),
        toml::Value::Integer(pkg.file_count as i64),
    );
    t.insert(
        "contract_status".to_string(),
        toml::Value::String(pkg.contract_status.as_str().to_string()),
    );
    t.insert(
        "contract_approved".to_string(),
        toml::Value::Boolean(pkg.contract_approved),
    );
    t.insert(
        "review_state".to_string(),
        toml::Value::String(pkg.review_state.clone()),
    );
    if let Some(ref cl) = pkg.contract_lock {
        t.insert("contract_lock".to_string(), toml::Value::String(cl.clone()));
    }
    if let Some(ref cl_hash) = pkg.contract_lock_sha256 {
        t.insert(
            "contract_lock_sha256".to_string(),
            toml::Value::String(cl_hash.clone()),
        );
    }
    if let Some(items) = pkg.contract_items {
        t.insert(
            "contract_items".to_string(),
            toml::Value::Integer(items as i64),
        );
    }

    let mut files_arr = Vec::with_capacity(pkg.files.len());
    for f in &pkg.files {
        let mut ft = toml::Table::new();
        ft.insert("path".to_string(), toml::Value::String(f.path.clone()));
        ft.insert("bytes".to_string(), toml::Value::Integer(f.bytes as i64));
        ft.insert("sha256".to_string(), toml::Value::String(f.sha256.clone()));
        files_arr.push(toml::Value::Table(ft));
    }
    t.insert("files".to_string(), toml::Value::Array(files_arr));
    t
}

pub fn parse_source_lock_toml(content: &str, display_path: &str) -> Result<SourceLock, ShedError> {
    let table = content
        .parse::<toml::Table>()
        .map_err(|e| ShedError::TomlParse {
            path: display_path.to_string(),
            message: e.to_string(),
        })?;

    reject_unknown(
        &table,
        &[
            "schema",
            "kind",
            "authorizes_publish",
            "claims_verified",
            "signed",
            "roots",
            "toolchain",
            "policy_snapshot",
            "package",
        ],
        display_path,
        "root",
    )?;

    let schema = req_u64(&table, "schema", display_path, "root")?;
    if schema != LOCK_SCHEMA_VERSION {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("unsupported lock schema {} (expected {})", schema, LOCK_SCHEMA_VERSION),
        });
    }

    let kind = req_str(&table, "kind", display_path, "root")?.to_string();
    if kind != LOCK_KIND {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("unexpected lock kind '{}' (expected '{}')", kind, LOCK_KIND),
        });
    }

    let authorizes_publish = req_bool(&table, "authorizes_publish", display_path, "root")?;
    let claims_verified = req_bool(&table, "claims_verified", display_path, "root")?;
    let signed = req_bool(&table, "signed", display_path, "root")?;
    if authorizes_publish || claims_verified || signed {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: "source lock cannot claim authorizes_publish, claims_verified, or signed"
                .to_string(),
        });
    }

    let roots_arr = req_array(&table, "roots", display_path, "root")?;
    if roots_arr.is_empty() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: "roots must not be empty".to_string(),
        });
    }
    let mut roots: Vec<String> = Vec::with_capacity(roots_arr.len());
    let mut seen_roots = BTreeSet::new();
    for item in roots_arr {
        let r = exp_str(item, "roots", display_path, "root")?;
        validate_package_id(r, display_path)?;
        if !seen_roots.insert(r.to_string()) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("duplicate root '{}' in lockfile", r),
            });
        }
        if let Some(prev) = roots.last() {
            if r < prev.as_str() {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: "roots must be in sorted canonical order".to_string(),
                });
            }
        }
        roots.push(r.to_string());
    }

    let tc_table = req_table(&table, "toolchain", display_path, "root")?;
    reject_unknown(
        tc_table,
        &["rattle_commit", "bazel_version"],
        display_path,
        "toolchain",
    )?;
    let rattle_commit = req_str(tc_table, "rattle_commit", display_path, "toolchain")?.to_string();
    if !is_valid_commit_sha(&rattle_commit) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid rattle_commit '{}'", rattle_commit),
        });
    }
    let bazel_version = req_str(tc_table, "bazel_version", display_path, "toolchain")?.to_string();
    if !is_valid_bazel_version(&bazel_version) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid bazel_version '{}'", bazel_version),
        });
    }
    let toolchain = LockToolchain {
        rattle_commit,
        bazel_version,
    };

    let pol_table = req_table(&table, "policy_snapshot", display_path, "root")?;
    reject_unknown(
        pol_table,
        &[
            "require_contract_locks",
            "allow_package_axioms",
            "allow_package_unproved_modules",
            "allowed_kinds",
        ],
        display_path,
        "policy_snapshot",
    )?;
    let require_contract_locks =
        req_bool(pol_table, "require_contract_locks", display_path, "policy_snapshot")?;
    let allow_package_axioms =
        req_bool(pol_table, "allow_package_axioms", display_path, "policy_snapshot")?;
    let allow_package_unproved_modules = req_bool(
        pol_table,
        "allow_package_unproved_modules",
        display_path,
        "policy_snapshot",
    )?;
    let kinds_arr = req_array(pol_table, "allowed_kinds", display_path, "policy_snapshot")?;
    if kinds_arr.is_empty() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: "policy_snapshot.allowed_kinds must not be empty".to_string(),
        });
    }
    let mut allowed_kinds = BTreeSet::new();
    for item in kinds_arr {
        let s = exp_str(item, "allowed_kinds", display_path, "policy_snapshot")?;
        let k = PackageKind::parse(s).ok_or_else(|| ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("unsupported package kind '{}' in policy_snapshot", s),
        })?;
        allowed_kinds.insert(k);
    }
    let policy_snapshot = LockPolicySnapshot {
        require_contract_locks,
        allow_package_axioms,
        allow_package_unproved_modules,
        allowed_kinds,
    };

    let pkg_arr = req_array(&table, "package", display_path, "root")?;
    if pkg_arr.is_empty() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: "lockfile must contain at least one [[package]] entry".to_string(),
        });
    }

    let mut packages = Vec::with_capacity(pkg_arr.len());
    let mut by_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen_crates: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_archives: BTreeMap<String, String> = BTreeMap::new();

    for (idx, item) in pkg_arr.iter().enumerate() {
        let section = format!("package[{}]", idx);
        let pt = exp_table(item, "package", display_path, &section)?;
        let pkg = parse_locked_package(pt, display_path, &section)?;

        if !policy_snapshot.allowed_kinds.contains(&pkg.kind) {
            return Err(ShedError::PolicyViolation {
                package_id: pkg.id.clone(),
                message: format!(
                    "locked package kind '{}' is disallowed by lockfile policy_snapshot",
                    pkg.kind
                ),
            });
        }
        if by_id.contains_key(&pkg.id) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("duplicate locked package id '{}'", pkg.id),
            });
        }
        if let Some(prev_id) = seen_crates.get(&pkg.crate_name) {
            return Err(ShedError::DuplicateCrateName {
                crate_name: pkg.crate_name.clone(),
                first_id: prev_id.clone(),
                second_id: pkg.id.clone(),
            });
        }
        if let Some(prev_id) = seen_archives.get(&pkg.archive) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "duplicate archive path '{}' claimed by both '{}' and '{}'",
                    pkg.archive, prev_id, pkg.id
                ),
            });
        }

        seen_crates.insert(pkg.crate_name.clone(), pkg.id.clone());
        seen_archives.insert(pkg.archive.clone(), pkg.id.clone());
        by_id.insert(pkg.id.clone(), idx);
        packages.push(pkg);
    }

    // Validate roots exist and graph is closed, acyclic, canonical topological order, and has no
    // orphaned/unreachable packages.
    for r in &roots {
        if !by_id.contains_key(r) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("root '{}' is missing from [[package]] entries", r),
            });
        }
    }

    for pkg in &packages {
        for dep in &pkg.dependencies {
            if !by_id.contains_key(dep) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "package '{}' declares missing locked dependency '{}'",
                        pkg.id, dep
                    ),
                });
            }
        }
    }

    // Check reachability from roots (rejects orphaned/ambiguous extra packages).
    let mut reachable = BTreeSet::new();
    let mut queue = VecDeque::new();
    for r in &roots {
        if reachable.insert(r.clone()) {
            queue.push_back(r.clone());
        }
    }
    while let Some(cur) = queue.pop_front() {
        let pkg = &packages[by_id[&cur]];
        for dep in &pkg.dependencies {
            if reachable.insert(dep.clone()) {
                queue.push_back(dep.clone());
            }
        }
    }
    for pkg in &packages {
        if !reachable.contains(&pkg.id) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "orphaned package '{}' in lockfile is not reachable from roots",
                    pkg.id
                ),
            });
        }
    }

    // Verify canonical acyclic topological order.
    let canonical_order = locked_topological_order(&packages, display_path)?;
    let actual_order: Vec<String> = packages.iter().map(|p| p.id.clone()).collect();
    if actual_order != canonical_order {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "locked packages are not in canonical topological order (expected {:?}, found {:?})",
                canonical_order, actual_order
            ),
        });
    }

    Ok(SourceLock {
        schema,
        kind,
        authorizes_publish,
        claims_verified,
        signed,
        roots,
        toolchain,
        policy_snapshot,
        packages,
    })
}

fn parse_locked_package(
    pt: &toml::Table,
    display_path: &str,
    section: &str,
) -> Result<LockedPackage, ShedError> {
    reject_unknown(
        pt,
        &[
            "id",
            "crate_name",
            "version",
            "license",
            "kind",
            "source",
            "source_root",
            "bazel_target",
            "rattle_std",
            "dependencies",
            "exclude",
            "archive",
            "archive_sha256",
            "archive_bytes",
            "source_tree_sha256",
            "manifest_sha256",
            "file_count",
            "contract_status",
            "contract_approved",
            "review_state",
            "contract_lock",
            "contract_lock_sha256",
            "contract_items",
            "files",
        ],
        display_path,
        section,
    )?;

    let id = req_str(pt, "id", display_path, section)?.to_string();
    validate_package_id(&id, display_path)?;

    let crate_name = req_str(pt, "crate_name", display_path, section)?.to_string();
    validate_crate_name(&crate_name, display_path)?;

    let raw_version = req_str(pt, "version", display_path, section)?;
    let version = Version::parse(raw_version, display_path)?;

    let license = req_str(pt, "license", display_path, section)?.to_string();
    if license.trim().is_empty() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("package '{}' has empty license", id),
        });
    }

    let kind_str = req_str(pt, "kind", display_path, section)?;
    let kind = PackageKind::parse(kind_str).ok_or_else(|| ShedError::InvalidLockfile {
        path: display_path.to_string(),
        message: format!("package '{}' has invalid kind '{}'", id, kind_str),
    })?;

    let source_str = req_str(pt, "source", display_path, section)?;
    let source = parse_locked_source(source_str, display_path, &id)?;

    let raw_source_root = req_str(pt, "source_root", display_path, section)?;
    let sr_segs = normalize_relative_path(
        &[],
        raw_source_root,
        display_path,
        "package.source_root",
        "package",
        false,
    )?;
    let source_root = segments_to_posix(&sr_segs);
    if source_root != raw_source_root {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("non-canonical source_root '{}' in '{}'", raw_source_root, id),
        });
    }

    let bazel_target = req_str(pt, "bazel_target", display_path, section)?.to_string();
    validate_bazel_target(&bazel_target, &crate_name, display_path)?;

    let rattle_std = req_bool(pt, "rattle_std", display_path, section)?;

    let deps_arr = req_array(pt, "dependencies", display_path, section)?;
    let mut dependencies: Vec<String> = Vec::with_capacity(deps_arr.len());
    let mut seen_deps = BTreeSet::new();
    for item in deps_arr {
        let d = exp_str(item, "dependencies", display_path, section)?;
        validate_package_id(d, display_path)?;
        if !seen_deps.insert(d.to_string()) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("duplicate dependency '{}' in '{}'", d, id),
            });
        }
        if let Some(prev) = dependencies.last() {
            if d < prev.as_str() {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("dependencies in '{}' must be sorted", id),
                });
            }
        }
        dependencies.push(d.to_string());
    }

    let exc_arr = req_array(pt, "exclude", display_path, section)?;
    let mut exclude: Vec<String> = Vec::with_capacity(exc_arr.len());
    let mut seen_exc = BTreeSet::new();
    for item in exc_arr {
        let raw_exc = exp_str(item, "exclude", display_path, section)?;
        let segs = normalize_relative_path(
            &[],
            raw_exc,
            display_path,
            "package.exclude",
            "package",
            false,
        )?;
        let norm = segments_to_posix(&segs);
        if norm != raw_exc || !seen_exc.insert(norm.clone()) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("non-canonical or duplicate exclude '{}' in '{}'", raw_exc, id),
            });
        }
        if let Some(prev) = exclude.last() {
            if norm < *prev {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("exclude list in '{}' must be sorted", id),
                });
            }
        }
        exclude.push(norm);
    }

    let archive = req_str(pt, "archive", display_path, section)?.to_string();
    let arch_segs = normalize_relative_path(
        &[],
        &archive,
        display_path,
        "package.archive",
        "pack-dir",
        false,
    )?;
    if segments_to_posix(&arch_segs) != archive {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("non-canonical archive path '{}' in '{}'", archive, id),
        });
    }

    let archive_sha256 = req_str(pt, "archive_sha256", display_path, section)?.to_string();
    if !is_valid_sha256_hex(&archive_sha256) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid archive_sha256 in '{}'", id),
        });
    }

    let archive_bytes = req_u64(pt, "archive_bytes", display_path, section)?;
    if archive_bytes < 1024 || archive_bytes % 512 != 0 {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid archive_bytes {} in '{}'", archive_bytes, id),
        });
    }

    let source_tree_sha256 = req_str(pt, "source_tree_sha256", display_path, section)?.to_string();
    if !is_valid_sha256_hex(&source_tree_sha256) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid source_tree_sha256 in '{}'", id),
        });
    }

    let manifest_sha256 = req_str(pt, "manifest_sha256", display_path, section)?.to_string();
    if !is_valid_sha256_hex(&manifest_sha256) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid manifest_sha256 in '{}'", id),
        });
    }

    let file_count = req_u64(pt, "file_count", display_path, section)?;

    let status_str = req_str(pt, "contract_status", display_path, section)?;
    let contract_status =
        ContractLockStatus::parse(status_str).ok_or_else(|| ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid contract_status '{}' in '{}'", status_str, id),
        })?;
    let contract_approved = req_bool(pt, "contract_approved", display_path, section)?;
    let review_state = req_str(pt, "review_state", display_path, section)?.to_string();

    let contract_lock = match pt.get("contract_lock") {
        Some(v) => {
            let raw = exp_str(v, "contract_lock", display_path, section)?;
            let segs = normalize_relative_path(
                &[],
                raw,
                display_path,
                "package.contract_lock",
                "package",
                false,
            )?;
            let norm = segments_to_posix(&segs);
            if norm != raw {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("non-canonical contract_lock '{}' in '{}'", raw, id),
                });
            }
            Some(norm)
        }
        None => None,
    };

    let contract_lock_sha256 = match pt.get("contract_lock_sha256") {
        Some(v) => {
            let s = exp_str(v, "contract_lock_sha256", display_path, section)?.to_string();
            if !is_valid_sha256_hex(&s) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("invalid contract_lock_sha256 in '{}'", id),
                });
            }
            Some(s)
        }
        None => None,
    };

    let contract_items = match pt.get("contract_items") {
        Some(v) => Some(exp_u64(v, "contract_items", display_path, section)?),
        None => None,
    };

    let files_arr = req_array(pt, "files", display_path, section)?;
    if files_arr.is_empty() || files_arr.len() as u64 != file_count {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "file_count ({}) does not match files array length ({}) in '{}'",
                file_count,
                files_arr.len(),
                id
            ),
        });
    }

    let mut files: Vec<LockedFileEntry> = Vec::with_capacity(files_arr.len());
    let mut file_map: BTreeMap<String, &str> = BTreeMap::new();
    for (fidx, fval) in files_arr.iter().enumerate() {
        let fsec = format!("{}.files[{}]", section, fidx);
        let ft = exp_table(fval, "files", display_path, &fsec)?;
        reject_unknown(ft, &["path", "bytes", "sha256"], display_path, &fsec)?;
        let path = req_str(ft, "path", display_path, &fsec)?.to_string();
        validate_archive_entry_path(&path, display_path)?;
        let bytes = req_u64(ft, "bytes", display_path, &fsec)?;
        let sha256 = req_str(ft, "sha256", display_path, &fsec)?.to_string();
        if !is_valid_sha256_hex(&sha256) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("invalid file sha256 for '{}' in '{}'", path, id),
            });
        }
        if let Some(prev) = files.last() {
            if path <= prev.path {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "files in '{}' must be strictly sorted with no duplicates ('{}' after '{}')",
                        id, path, prev.path
                    ),
                });
            }
        }
        files.push(LockedFileEntry {
            path,
            bytes,
            sha256,
        });
    }
    for f in &files {
        file_map.insert(f.path.clone(), f.sha256.as_str());
    }

    // Internal self-consistency of hashes.
    let computed_tree = compute_source_tree_sha256(&files);
    if computed_tree != source_tree_sha256 {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "source_tree_sha256 mismatch in '{}': declared {}, computed {}",
                id, source_tree_sha256, computed_tree
            ),
        });
    }
    match file_map.get("Shed.toml") {
        Some(&h) if h == manifest_sha256 => {}
        _ => {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "manifest_sha256 in '{}' does not match Shed.toml entry in files",
                    id
                ),
            });
        }
    }
    if !file_map.contains_key(&source_root) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "source_root '{}' is missing from locked files of '{}'",
                source_root, id
            ),
        });
    }

    // Contract approval honesty checks: unreviewed/none candidates can never claim approval.
    let exp_review = expected_review_state(contract_status);
    if review_state != exp_review {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "inconsistent review_state '{}' for contract_status '{}' in '{}' (expected '{}')",
                review_state, contract_status, id, exp_review
            ),
        });
    }
    match contract_status {
        ContractLockStatus::Locked => {
            if !contract_approved {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "locked package '{}' must have contract_approved = true",
                        id
                    ),
                });
            }
            let Some(ref lock_rel) = contract_lock else {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("locked package '{}' is missing contract_lock path", id),
                });
            };
            let Some(ref lock_hash) = contract_lock_sha256 else {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("locked package '{}' is missing contract_lock_sha256", id),
                });
            };
            match file_map.get(lock_rel.as_str()) {
                Some(&fh) if fh == lock_hash.as_str() => {}
                _ => {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "contract_lock_sha256 for '{}' does not match '{}' in files",
                            id, lock_rel
                        ),
                    });
                }
            }
        }
        ContractLockStatus::CandidateUnreviewed | ContractLockStatus::None => {
            if contract_approved {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "unapproved package '{}' (status '{}') cannot set contract_approved = true",
                        id, contract_status
                    ),
                });
            }
            if contract_lock_sha256.is_some() {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "unapproved package '{}' cannot declare contract_lock_sha256",
                        id
                    ),
                });
            }
            if let Some(ref lock_rel) = contract_lock {
                if file_map.contains_key(lock_rel.as_str()) {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "unapproved package '{}' unexpectedly includes '{}' in files",
                            id, lock_rel
                        ),
                    });
                }
            }
            if file_map.contains_key("CONTRACTS.lock") {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "unapproved package '{}' unexpectedly includes CONTRACTS.lock in files",
                        id
                    ),
                });
            }
        }
    }

    Ok(LockedPackage {
        id,
        crate_name,
        version,
        license,
        kind,
        source,
        source_root,
        bazel_target,
        rattle_std,
        dependencies,
        exclude,
        archive,
        archive_sha256,
        archive_bytes,
        source_tree_sha256,
        manifest_sha256,
        file_count,
        contract_status,
        contract_approved,
        review_state,
        contract_lock,
        contract_lock_sha256,
        contract_items,
        files,
    })
}

fn parse_locked_source(
    raw: &str,
    display_path: &str,
    pkg_id: &str,
) -> Result<DependencySource, ShedError> {
    if raw == "workspace" {
        return Ok(DependencySource::Workspace);
    }
    if let Some(path) = raw.strip_prefix("path:") {
        let segs = normalize_relative_path(
            &[],
            path,
            display_path,
            "package.source",
            "workspace",
            false,
        )?;
        let norm = segments_to_posix(&segs);
        if norm != path {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("non-canonical path source '{}' in '{}'", raw, pkg_id),
            });
        }
        return Ok(DependencySource::Path(norm));
    }
    if let Some(reg) = raw.strip_prefix("registry:") {
        if !is_valid_registry_id(reg) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("invalid registry source '{}' in '{}'", raw, pkg_id),
            });
        }
        return Ok(DependencySource::Registry(reg.to_string()));
    }
    Err(ShedError::InvalidLockfile {
        path: display_path.to_string(),
        message: format!("unsupported source '{}' in '{}'", raw, pkg_id),
    })
}

fn locked_topological_order(
    packages: &[LockedPackage],
    display_path: &str,
) -> Result<Vec<String>, ShedError> {
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for pkg in packages {
        in_degree.insert(pkg.id.clone(), pkg.dependencies.len());
        dependents.entry(pkg.id.clone()).or_default();
        for dep in &pkg.dependencies {
            dependents
                .entry(dep.clone())
                .or_default()
                .push(pkg.id.clone());
        }
    }

    let mut ready: BTreeSet<String> = BTreeSet::new();
    for (id, deg) in &in_degree {
        if *deg == 0 {
            ready.insert(id.clone());
        }
    }

    let mut order = Vec::with_capacity(packages.len());
    while let Some(next) = ready.iter().next().cloned() {
        ready.remove(&next);
        order.push(next.clone());
        if let Some(children) = dependents.get(&next) {
            for child in children {
                if let Some(deg) = in_degree.get_mut(child) {
                    *deg -= 1;
                    if *deg == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }

    if order.len() != packages.len() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: "dependency cycle detected in lockfile".to_string(),
        });
    }
    Ok(order)
}

fn reject_unknown(
    table: &toml::Table,
    allowed: &[&str],
    display_path: &str,
    section: &str,
) -> Result<(), ShedError> {
    for key in table.keys() {
        if !allowed.iter().any(|k| *k == key.as_str()) {
            return Err(ShedError::UnknownKey {
                path: display_path.to_string(),
                section: section.to_string(),
                key: key.clone(),
            });
        }
    }
    Ok(())
}

fn req_table<'a>(
    table: &'a toml::Table,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<&'a toml::Table, ShedError> {
    let v = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    exp_table(v, field, display_path, section)
}

fn exp_table<'a>(
    val: &'a toml::Value,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<&'a toml::Table, ShedError> {
    val.as_table().ok_or_else(|| ShedError::InvalidFieldType {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "table",
        found: val.type_str().to_string(),
    })
}

fn req_str<'a>(
    table: &'a toml::Table,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<&'a str, ShedError> {
    let v = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    exp_str(v, field, display_path, section)
}

fn exp_str<'a>(
    val: &'a toml::Value,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<&'a str, ShedError> {
    val.as_str().ok_or_else(|| ShedError::InvalidFieldType {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "string",
        found: val.type_str().to_string(),
    })
}

fn req_bool(
    table: &toml::Table,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<bool, ShedError> {
    let v = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    v.as_bool().ok_or_else(|| ShedError::InvalidFieldType {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "boolean",
        found: v.type_str().to_string(),
    })
}

fn req_u64(
    table: &toml::Table,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<u64, ShedError> {
    let v = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    exp_u64(v, field, display_path, section)
}

fn exp_u64(
    val: &toml::Value,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<u64, ShedError> {
    let n = val.as_integer().ok_or_else(|| ShedError::InvalidFieldType {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "non-negative integer",
        found: val.type_str().to_string(),
    })?;
    if n < 0 {
        return Err(ShedError::InvalidFieldValue {
            path: display_path.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: "must be non-negative".to_string(),
        });
    }
    Ok(n as u64)
}

fn req_array<'a>(
    table: &'a toml::Table,
    field: &str,
    display_path: &str,
    section: &str,
) -> Result<&'a Vec<toml::Value>, ShedError> {
    let v = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    v.as_array().ok_or_else(|| ShedError::InvalidFieldType {
        path: display_path.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "array",
        found: v.type_str().to_string(),
    })
}
