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
    validate_crate_name, validate_data_file_path, validate_local_crate_name, validate_package_id,
    ContractLockStatus, CrateExportPolicy, DependencySource, PackageKind, Version,
};
use crate::pack::legal::{is_legal_file, is_license_file};
use crate::paths::{normalize_relative_path, segments_to_posix};
use crate::sha256::{is_valid_sha256_hex, Sha256};

pub const LOCK_SCHEMA_VERSION: u64 = 1;
pub const LOCK_SCHEMA_VERSION_V2: u64 = 2;
pub const LOCK_KIND: &str = "shed-source-lock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedFileEntry {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedLegalFile {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedCrate {
    pub name: String,
    pub crate_name: String,
    pub export: CrateExportPolicy,
    pub kind: PackageKind,
    pub source_root: String,
    pub bazel_target: String,
    pub rattle_std: bool,
    pub const_eval: bool,
    pub deps: Vec<String>,
    pub external_deps: Vec<String>,
    pub data: Vec<String>,
    pub crate_tree_sha256: String,
    pub contract_status: ContractLockStatus,
    pub contract_approved: bool,
    pub contract_lock: Option<String>,
    pub contract_lock_sha256: Option<String>,
    pub contract_items: Option<u64>,
    pub evidence_key_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedPackage {
    pub id: String,
    pub crate_name: String,
    pub version: Version,
    pub license: String,
    pub manifest_schema: u64,
    pub default_export: Option<String>,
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
    pub legal_files: Vec<LockedLegalFile>,
    pub data_files: Vec<LockedFileEntry>,
    pub contract_status: ContractLockStatus,
    pub contract_approved: bool,
    pub review_state: String,
    pub contract_lock: Option<String>,
    pub contract_lock_sha256: Option<String>,
    pub contract_items: Option<u64>,
    pub files: Vec<LockedFileEntry>,
    pub crates: Vec<LockedCrate>,
}

impl LockedPackage {
    pub fn find_crate(&self, local_name: &str) -> Option<&LockedCrate> {
        self.crates.iter().find(|c| c.name == local_name)
    }

    pub fn unapproved_crates(&self) -> Vec<String> {
        self.crates
            .iter()
            .filter(|c| !c.contract_approved)
            .map(|c| format!("{}#{}", self.id, c.name))
            .collect()
    }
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

/// Determine a crate's `(source_dir, base_dir)` relative to the package root.
///
/// Layouts supported:
/// - `src/lib.rt` -> `(Some("src"), "")`
/// - `<crate_dir>/src/lib.rt` -> `(Some("<crate_dir>/src"), "<crate_dir>")`
/// - `<crate_dir>/lib.rt` -> `(Some("<crate_dir>"), "<crate_dir>")`
/// - `lib.rt` -> `(None, "")`
pub fn crate_source_and_base_dir(source_root: &str) -> (Option<String>, String) {
    let Some(idx) = source_root.rfind('/') else {
        return (None, String::new());
    };
    let source_dir = &source_root[..idx];
    let base_dir = if source_dir == "src" || source_dir.starts_with("src/") {
        String::new()
    } else if let Some(prefix) = source_dir.strip_suffix("/src") {
        prefix.to_string()
    } else if let Some((prefix, _)) = source_dir.split_once("/src/") {
        prefix.to_string()
    } else {
        source_dir.to_string()
    };
    (Some(source_dir.to_string()), base_dir)
}

fn is_under_dir(rel_path: &str, dir: &str) -> bool {
    if dir.is_empty() {
        return true;
    }
    rel_path
        .strip_prefix(dir)
        .map(|rest| rest.starts_with('/'))
        .unwrap_or(false)
}

pub fn file_belongs_to_crate(
    rel_path: &str,
    source_root: &str,
    contract_lock: Option<&str>,
) -> bool {
    if contract_lock == Some(rel_path) {
        return true;
    }
    let (source_dir, base_dir) = crate_source_and_base_dir(source_root);
    match source_dir {
        None => {
            if rel_path == source_root {
                return true;
            }
        }
        Some(ref sdir) => {
            if rel_path.ends_with(".rt") && is_under_dir(rel_path, sdir) {
                return true;
            }
        }
    }
    for sub in ["specs", "lemmas", "proofs"] {
        let dir = if base_dir.is_empty() {
            sub.to_string()
        } else {
            format!("{}/{}", base_dir, sub)
        };
        if rel_path.ends_with(".antt") && is_under_dir(rel_path, &dir) {
            return true;
        }
    }
    false
}

pub fn compute_crate_tree_sha256(
    files: &[LockedFileEntry],
    source_root: &str,
    contract_lock: Option<&str>,
) -> String {
    let mut h = Sha256::new();
    h.update(b"shed-crate-tree-v2\n");
    for entry in files {
        if file_belongs_to_crate(&entry.path, source_root, contract_lock) {
            h.update(entry.path.as_bytes());
            h.update(b"\0");
            h.update(entry.bytes.to_string().as_bytes());
            h.update(b"\0");
            h.update(entry.sha256.as_bytes());
            h.update(b"\n");
        }
    }
    h.finalize_hex()
}

/// Compute `crate_tree_sha256` including any declared data files owned by or shared with the
/// crate. When `data_paths` is empty this is byte-identical to `compute_crate_tree_sha256`.
pub fn compute_crate_tree_sha256_with_data(
    files: &[LockedFileEntry],
    source_root: &str,
    contract_lock: Option<&str>,
    data_paths: &[String],
) -> String {
    if data_paths.is_empty() {
        return compute_crate_tree_sha256(files, source_root, contract_lock);
    }
    let data_set: BTreeSet<&str> = data_paths.iter().map(String::as_str).collect();
    let mut h = Sha256::new();
    h.update(b"shed-crate-tree-v2\n");
    for entry in files {
        if file_belongs_to_crate(&entry.path, source_root, contract_lock)
            || data_set.contains(entry.path.as_str())
        {
            h.update(entry.path.as_bytes());
            h.update(b"\0");
            h.update(entry.bytes.to_string().as_bytes());
            h.update(b"\0");
            h.update(entry.sha256.as_bytes());
            h.update(b"\n");
        }
    }
    h.finalize_hex()
}

/// Return the sorted set of data file paths effective for a crate: its own declared `data` plus
/// any package-level `data_files` not exclusively claimed by another crate.
pub fn effective_crate_data(
    pkg_data_files: &[LockedFileEntry],
    all_crate_data: &BTreeSet<String>,
    krate_data: &[String],
) -> Vec<String> {
    let mut out = BTreeSet::new();
    for d in krate_data {
        out.insert(d.clone());
    }
    for df in pkg_data_files {
        if !all_crate_data.contains(&df.path) {
            out.insert(df.path.clone());
        }
    }
    out.into_iter().collect()
}

/// Compute the **crate-local** `evidence_key_sha256` recorded in `Shed.lock` v2.
///
/// Scope: binds only this crate's own file tree (`crate_tree_sha256`), metadata, direct
/// dependency edge names (`deps`, `external_deps`), contract lock SHA-256, package `legal_files`,
/// and pinned `rattle_commit` / `bazel_version`. It does **not** fold transitive dependency
/// closure digests, compiler binary hashes, checker flags, target triples, assumptions, or build
/// rules.
///
/// Never accept a bare local `evidence_key_sha256` as a transitive proof-reuse key; use
/// `crate::evidence::compute_transitive_evidence` and `crate::evidence::verify_proof_reuse_key`.
#[allow(clippy::too_many_arguments)]
pub fn compute_crate_evidence_key_sha256(
    crate_tree_sha256: &str,
    name: &str,
    crate_name: &str,
    export: CrateExportPolicy,
    kind: PackageKind,
    rattle_std: bool,
    const_eval: bool,
    contract_lock_sha256: Option<&str>,
    deps: &[String],
    external_deps: &[String],
    legal_files: &[LockedLegalFile],
    toolchain: &LockToolchain,
) -> String {
    let mut h = Sha256::new();
    h.update(b"shed-crate-evidence-v2\n");
    h.update(crate_tree_sha256.as_bytes());
    h.update(b"\n");
    h.update(name.as_bytes());
    h.update(b"\n");
    h.update(crate_name.as_bytes());
    h.update(b"\n");
    h.update(export.as_str().as_bytes());
    h.update(b"\n");
    h.update(kind.as_str().as_bytes());
    h.update(b"\n");
    h.update(if rattle_std { b"true\n" } else { b"false\n" });
    h.update(if const_eval { b"true\n" } else { b"false\n" });
    if let Some(clh) = contract_lock_sha256 {
        h.update(clh.as_bytes());
    }
    h.update(b"\n");
    for d in deps {
        h.update(b"dep:");
        h.update(d.as_bytes());
        h.update(b"\n");
    }
    for ed in external_deps {
        h.update(b"ext:");
        h.update(ed.as_bytes());
        h.update(b"\n");
    }
    for lf in legal_files {
        h.update(b"legal:");
        h.update(lf.path.as_bytes());
        h.update(b"\0");
        h.update(lf.sha256.as_bytes());
        h.update(b"\n");
    }
    h.update(b"rattle_commit:");
    h.update(toolchain.rattle_commit.as_bytes());
    h.update(b"\n");
    h.update(b"bazel_version:");
    h.update(toolchain.bazel_version.as_bytes());
    h.update(b"\n");
    h.finalize_hex()
}

pub fn expected_package_contract_status(crates: &[LockedCrate]) -> ContractLockStatus {
    if crates
        .iter()
        .any(|c| c.contract_status == ContractLockStatus::CandidateUnreviewed)
    {
        return ContractLockStatus::CandidateUnreviewed;
    }
    let pure: Vec<&LockedCrate> = crates
        .iter()
        .filter(|c| c.kind == PackageKind::PureRattle)
        .collect();
    if pure.is_empty() {
        if crates
            .iter()
            .all(|c| c.contract_status == ContractLockStatus::Locked)
        {
            ContractLockStatus::Locked
        } else {
            ContractLockStatus::None
        }
    } else if pure
        .iter()
        .all(|c| c.contract_status == ContractLockStatus::Locked)
    {
        ContractLockStatus::Locked
    } else {
        ContractLockStatus::None
    }
}

pub(crate) fn select_primary_locked_crate<'a>(
    default_export: Option<&str>,
    crates: &'a [LockedCrate],
) -> &'a LockedCrate {
    default_export
        .and_then(|d| crates.iter().find(|c| c.name == d))
        .or_else(|| {
            crates
                .iter()
                .filter(|c| c.export == CrateExportPolicy::Public)
                .min_by(|a, b| a.name.cmp(&b.name))
        })
        .or_else(|| crates.iter().min_by(|a, b| a.name.cmp(&b.name)))
        .expect("crates is non-empty")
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
        let tbl = if lock.schema == LOCK_SCHEMA_VERSION_V2 {
            locked_package_to_toml_v2(pkg)
        } else {
            locked_package_to_toml(pkg)
        };
        pkg_arr.push(toml::Value::Table(tbl));
    }
    root.insert("package".to_string(), toml::Value::Array(pkg_arr));

    toml::to_string_pretty(&root).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn locked_package_to_toml_v2(pkg: &LockedPackage) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("id".to_string(), toml::Value::String(pkg.id.clone()));
    t.insert(
        "version".to_string(),
        toml::Value::String(pkg.version.to_string()),
    );
    t.insert(
        "license".to_string(),
        toml::Value::String(pkg.license.clone()),
    );
    t.insert(
        "manifest_schema".to_string(),
        toml::Value::Integer(pkg.manifest_schema as i64),
    );
    if let Some(ref def_exp) = pkg.default_export {
        t.insert(
            "default_export".to_string(),
            toml::Value::String(def_exp.clone()),
        );
    }
    t.insert(
        "source".to_string(),
        toml::Value::String(pkg.source.to_string()),
    );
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

    let mut legal_arr = Vec::with_capacity(pkg.legal_files.len());
    for lf in &pkg.legal_files {
        let mut lt = toml::Table::new();
        lt.insert("path".to_string(), toml::Value::String(lf.path.clone()));
        lt.insert("sha256".to_string(), toml::Value::String(lf.sha256.clone()));
        legal_arr.push(toml::Value::Table(lt));
    }
    t.insert("legal_files".to_string(), toml::Value::Array(legal_arr));

    if !pkg.data_files.is_empty() {
        let mut data_arr = Vec::with_capacity(pkg.data_files.len());
        for df in &pkg.data_files {
            let mut dt = toml::Table::new();
            dt.insert("path".to_string(), toml::Value::String(df.path.clone()));
            dt.insert("bytes".to_string(), toml::Value::Integer(df.bytes as i64));
            dt.insert("sha256".to_string(), toml::Value::String(df.sha256.clone()));
            data_arr.push(toml::Value::Table(dt));
        }
        t.insert("data_files".to_string(), toml::Value::Array(data_arr));
    }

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

    let mut files_arr = Vec::with_capacity(pkg.files.len());
    for f in &pkg.files {
        let mut ft = toml::Table::new();
        ft.insert("path".to_string(), toml::Value::String(f.path.clone()));
        ft.insert("bytes".to_string(), toml::Value::Integer(f.bytes as i64));
        ft.insert("sha256".to_string(), toml::Value::String(f.sha256.clone()));
        files_arr.push(toml::Value::Table(ft));
    }
    t.insert("files".to_string(), toml::Value::Array(files_arr));

    let mut crates_arr = Vec::with_capacity(pkg.crates.len());
    for c in &pkg.crates {
        let mut ct = toml::Table::new();
        ct.insert("name".to_string(), toml::Value::String(c.name.clone()));
        ct.insert(
            "crate_name".to_string(),
            toml::Value::String(c.crate_name.clone()),
        );
        ct.insert(
            "export".to_string(),
            toml::Value::String(c.export.as_str().to_string()),
        );
        ct.insert(
            "kind".to_string(),
            toml::Value::String(c.kind.as_str().to_string()),
        );
        ct.insert(
            "source_root".to_string(),
            toml::Value::String(c.source_root.clone()),
        );
        ct.insert(
            "bazel_target".to_string(),
            toml::Value::String(c.bazel_target.clone()),
        );
        ct.insert("rattle_std".to_string(), toml::Value::Boolean(c.rattle_std));
        ct.insert("const_eval".to_string(), toml::Value::Boolean(c.const_eval));
        ct.insert(
            "deps".to_string(),
            toml::Value::Array(
                c.deps
                    .iter()
                    .map(|d| toml::Value::String(d.clone()))
                    .collect(),
            ),
        );
        ct.insert(
            "external_deps".to_string(),
            toml::Value::Array(
                c.external_deps
                    .iter()
                    .map(|d| toml::Value::String(d.clone()))
                    .collect(),
            ),
        );
        if !c.data.is_empty() {
            ct.insert(
                "data".to_string(),
                toml::Value::Array(
                    c.data
                        .iter()
                        .map(|d| toml::Value::String(d.clone()))
                        .collect(),
                ),
            );
        }
        ct.insert(
            "crate_tree_sha256".to_string(),
            toml::Value::String(c.crate_tree_sha256.clone()),
        );
        ct.insert(
            "contract_status".to_string(),
            toml::Value::String(c.contract_status.as_str().to_string()),
        );
        ct.insert(
            "contract_approved".to_string(),
            toml::Value::Boolean(c.contract_approved),
        );
        if let Some(ref cl) = c.contract_lock {
            ct.insert("contract_lock".to_string(), toml::Value::String(cl.clone()));
        }
        if let Some(ref clh) = c.contract_lock_sha256 {
            ct.insert(
                "contract_lock_sha256".to_string(),
                toml::Value::String(clh.clone()),
            );
        }
        if let Some(items) = c.contract_items {
            ct.insert(
                "contract_items".to_string(),
                toml::Value::Integer(items as i64),
            );
        }
        ct.insert(
            "evidence_key_sha256".to_string(),
            toml::Value::String(c.evidence_key_sha256.clone()),
        );
        crates_arr.push(toml::Value::Table(ct));
    }
    t.insert("crates".to_string(), toml::Value::Array(crates_arr));
    t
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
    if schema != LOCK_SCHEMA_VERSION && schema != LOCK_SCHEMA_VERSION_V2 {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "unsupported lock schema {} (expected {} or {})",
                schema, LOCK_SCHEMA_VERSION, LOCK_SCHEMA_VERSION_V2
            ),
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
        let pkg = if schema == LOCK_SCHEMA_VERSION_V2 {
            parse_locked_package_v2(pt, &toolchain, display_path, &section)?
        } else {
            parse_locked_package(pt, display_path, &section)?
        };

        if schema == LOCK_SCHEMA_VERSION_V2 {
            for c in &pkg.crates {
                if !policy_snapshot.allowed_kinds.contains(&c.kind) {
                    return Err(ShedError::PolicyViolation {
                        package_id: format!("{}#{}", pkg.id, c.name),
                        message: format!(
                            "locked crate kind '{}' is disallowed by lockfile policy_snapshot",
                            c.kind
                        ),
                    });
                }
            }
        } else if !policy_snapshot.allowed_kinds.contains(&pkg.kind) {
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
        if schema == LOCK_SCHEMA_VERSION_V2 {
            for c in &pkg.crates {
                let owner = format!("{}#{}", pkg.id, c.name);
                if let Some(prev_owner) = seen_crates.get(&c.crate_name) {
                    return Err(ShedError::DuplicateCrateName {
                        crate_name: c.crate_name.clone(),
                        first_id: prev_owner.clone(),
                        second_id: owner,
                    });
                }
                seen_crates.insert(c.crate_name.clone(), owner);
            }
        } else {
            if let Some(prev_id) = seen_crates.get(&pkg.crate_name) {
                return Err(ShedError::DuplicateCrateName {
                    crate_name: pkg.crate_name.clone(),
                    first_id: prev_id.clone(),
                    second_id: pkg.id.clone(),
                });
            }
            seen_crates.insert(pkg.crate_name.clone(), pkg.id.clone());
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

    // Validate cross-package crate references and crate-level acyclicity for v2 locks.
    if schema == LOCK_SCHEMA_VERSION_V2 {
        validate_locked_crate_graph_v2(&packages, &by_id, display_path)?;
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
        manifest_schema: 1,
        default_export: None,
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
        legal_files: Vec::new(),
        data_files: Vec::new(),
        contract_status,
        contract_approved,
        review_state,
        contract_lock,
        contract_lock_sha256,
        contract_items,
        files,
        crates: Vec::new(),
    })
}

fn parse_locked_package_v2(
    pt: &toml::Table,
    toolchain: &LockToolchain,
    display_path: &str,
    section: &str,
) -> Result<LockedPackage, ShedError> {
    reject_unknown(
        pt,
        &[
            "id",
            "version",
            "license",
            "manifest_schema",
            "default_export",
            "source",
            "dependencies",
            "exclude",
            "archive",
            "archive_sha256",
            "archive_bytes",
            "source_tree_sha256",
            "manifest_sha256",
            "file_count",
            "legal_files",
            "data_files",
            "contract_status",
            "contract_approved",
            "review_state",
            "files",
            "crates",
        ],
        display_path,
        section,
    )?;

    let id = req_str(pt, "id", display_path, section)?.to_string();
    validate_package_id(&id, display_path)?;

    let raw_version = req_str(pt, "version", display_path, section)?;
    let version = Version::parse(raw_version, display_path)?;

    let license = req_str(pt, "license", display_path, section)?.to_string();
    if license.trim().is_empty() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("package '{}' has empty license", id),
        });
    }

    let manifest_schema = req_u64(pt, "manifest_schema", display_path, section)?;
    if manifest_schema != 1 && manifest_schema != 2 {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "package '{}' has invalid manifest_schema {} (expected 1 or 2)",
                id, manifest_schema
            ),
        });
    }

    let default_export = match pt.get("default_export") {
        Some(v) => {
            let s = exp_str(v, "default_export", display_path, section)?;
            validate_local_crate_name(s, display_path, section, "default_export")?;
            if manifest_schema == 1 {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "package '{}' with manifest_schema = 1 cannot declare default_export",
                        id
                    ),
                });
            }
            Some(s.to_string())
        }
        None => None,
    };

    let source_str = req_str(pt, "source", display_path, section)?;
    let source = parse_locked_source(source_str, display_path, &id)?;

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

    // Validate legal_files: non-empty, strictly sorted, 1-to-1 with root legal files in `files`.
    let legal_arr = req_array(pt, "legal_files", display_path, section)?;
    if legal_arr.is_empty() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("legal_files must not be empty in '{}'", id),
        });
    }
    let mut legal_files: Vec<LockedLegalFile> = Vec::with_capacity(legal_arr.len());
    let mut has_license = false;
    let mut legal_paths = BTreeSet::new();
    for (lidx, lval) in legal_arr.iter().enumerate() {
        let lsec = format!("{}.legal_files[{}]", section, lidx);
        let lt = exp_table(lval, "legal_files", display_path, &lsec)?;
        reject_unknown(lt, &["path", "sha256"], display_path, &lsec)?;
        let path = req_str(lt, "path", display_path, &lsec)?.to_string();
        let sha256 = req_str(lt, "sha256", display_path, &lsec)?.to_string();
        if !is_valid_sha256_hex(&sha256) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!("invalid legal_files sha256 for '{}' in '{}'", path, id),
            });
        }
        if !is_legal_file(&path) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "entry '{}' in legal_files of '{}' is not a recognized root license/notice file",
                    path, id
                ),
            });
        }
        if let Some(prev) = legal_files.last() {
            if path <= prev.path {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "legal_files in '{}' must be strictly sorted with no duplicates",
                        id
                    ),
                });
            }
        }
        match file_map.get(path.as_str()) {
            Some(&fh) if fh == sha256.as_str() => {}
            _ => {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "legal_files entry '{}' in '{}' does not match files hash",
                        path, id
                    ),
                });
            }
        }
        has_license |= is_license_file(&path);
        legal_paths.insert(path.clone());
        legal_files.push(LockedLegalFile { path, sha256 });
    }
    if !has_license {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("legal_files in '{}' must include a license file", id),
        });
    }
    for f in &files {
        if is_legal_file(&f.path) && !legal_paths.contains(&f.path) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "root legal/notice file '{}' in '{}' is missing from legal_files",
                    f.path, id
                ),
            });
        }
    }

    // Parse optional data_files: strictly sorted, valid static data paths, matching `files`.
    let mut data_files: Vec<LockedFileEntry> = Vec::new();
    let mut data_paths: BTreeSet<String> = BTreeSet::new();
    if let Some(data_val) = pt.get("data_files") {
        let data_arr = data_val.as_array().ok_or_else(|| ShedError::InvalidFieldType {
            path: display_path.to_string(),
            section: section.to_string(),
            field: "data_files".to_string(),
            expected: "array",
            found: data_val.type_str().to_string(),
        })?;
        if data_arr.is_empty() {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "data_files in '{}' must be omitted when empty (non-canonical empty array)",
                    id
                ),
            });
        }
        for (didx, dval) in data_arr.iter().enumerate() {
            let dsec = format!("{}.data_files[{}]", section, didx);
            let dt = exp_table(dval, "data_files", display_path, &dsec)?;
            reject_unknown(dt, &["path", "bytes", "sha256"], display_path, &dsec)?;
            let path = req_str(dt, "path", display_path, &dsec)?.to_string();
            let segs = validate_data_file_path(&path, display_path, &dsec, "path")?;
            if exclude.iter().any(|exc| {
                let exc_segs: Vec<&str> = exc.split('/').collect();
                segs.len() >= exc_segs.len()
                    && segs
                        .iter()
                        .zip(exc_segs.iter())
                        .all(|(a, b)| a.as_str() == *b)
            }) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("data_files entry '{}' in '{}' falls under exclude", path, id),
                });
            }
            let bytes = req_u64(dt, "bytes", display_path, &dsec)?;
            let sha256 = req_str(dt, "sha256", display_path, &dsec)?.to_string();
            if !is_valid_sha256_hex(&sha256) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("invalid data_files sha256 for '{}' in '{}'", path, id),
                });
            }
            if let Some(prev) = data_files.last() {
                if path <= prev.path {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "data_files in '{}' must be strictly sorted with no duplicates",
                            id
                        ),
                    });
                }
            }
            let Some(file_entry) = files.iter().find(|f| f.path == path) else {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "data_files entry '{}' in '{}' is missing from files",
                        path, id
                    ),
                });
            };
            if file_entry.bytes != bytes || file_entry.sha256 != sha256 {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "data_files entry '{}' in '{}' does not match files entry bytes/sha256",
                        path, id
                    ),
                });
            }
            data_paths.insert(path.clone());
            data_files.push(LockedFileEntry {
                path,
                bytes,
                sha256,
            });
        }
    }

    // Parse and validate [[package.crates]] (sorted canonically by `name`).
    let crates_arr = req_array(pt, "crates", display_path, section)?;
    if crates_arr.is_empty() {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("package '{}' must contain at least one crate entry", id),
        });
    }
    if manifest_schema == 1 && crates_arr.len() != 1 {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "package '{}' with manifest_schema = 1 must contain exactly one crate",
                id
            ),
        });
    }

    let mut crates: Vec<LockedCrate> = Vec::with_capacity(crates_arr.len());
    let mut seen_local: BTreeSet<String> = BTreeSet::new();
    let mut seen_phys: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_targets: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_locks: BTreeMap<String, String> = BTreeMap::new();
    let mut locked_contract_paths: BTreeSet<String> = BTreeSet::new();

    for (cidx, cval) in crates_arr.iter().enumerate() {
        let csec = format!("{}.crates[{}]", section, cidx);
        let ct = exp_table(cval, "crates", display_path, &csec)?;
        let krate = parse_locked_crate_v2(
            ct,
            &id,
            &file_map,
            &data_paths,
            display_path,
            &csec,
        )?;
        if let Some(prev) = crates.last() {
            if krate.name <= prev.name {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "crates in '{}' must be strictly sorted by name with no duplicates ('{}' after '{}')",
                        id, krate.name, prev.name
                    ),
                });
            }
        }
        if let Some(prev_local) = seen_phys.get(&krate.crate_name) {
            return Err(ShedError::DuplicateCrateName {
                crate_name: krate.crate_name.clone(),
                first_id: format!("{}#{}", id, prev_local),
                second_id: format!("{}#{}", id, krate.name),
            });
        }
        if let Some(prev_local) = seen_targets.get(&krate.bazel_target) {
            return Err(ShedError::DuplicateCrateTarget {
                path: display_path.to_string(),
                first_crate: prev_local.clone(),
                second_crate: krate.name.clone(),
                target: krate.bazel_target.clone(),
            });
        }
        if let Some(ref lock_rel) = krate.contract_lock {
            if let Some(prev_local) = seen_locks.get(lock_rel) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "contract_lock '{}' cannot be shared between '{}#{}' and '{}#{}'",
                        lock_rel, id, prev_local, id, krate.name
                    ),
                });
            }
            seen_locks.insert(lock_rel.clone(), krate.name.clone());
            if krate.contract_status == ContractLockStatus::Locked {
                locked_contract_paths.insert(lock_rel.clone());
            }
        }
        seen_local.insert(krate.name.clone());
        seen_phys.insert(krate.crate_name.clone(), krate.name.clone());
        seen_targets.insert(krate.bazel_target.clone(), krate.name.clone());
        crates.push(krate);
    }

    // Reject any stray CONTRACTS.lock in files that does not belong to a Locked crate.
    for f in &files {
        let is_lock_file = f.path == "CONTRACTS.lock" || f.path.ends_with("/CONTRACTS.lock");
        if is_lock_file && !locked_contract_paths.contains(&f.path) {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "package '{}' unexpectedly includes '{}' in files without a locked crate owner",
                    id, f.path
                ),
            });
        }
    }

    // Verify every crate's declared data files are disjoint and recompute crate_tree_sha256 and
    // local evidence_key_sha256 including effective (crate-owned + shared package-level) data.
    let mut all_crate_data: BTreeSet<String> = BTreeSet::new();
    for krate in &crates {
        for d in &krate.data {
            if !all_crate_data.insert(d.clone()) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "data file '{}' is claimed by multiple crates in '{}'",
                        d, id
                    ),
                });
            }
        }
    }
    for krate in &crates {
        let eff_data = effective_crate_data(&data_files, &all_crate_data, &krate.data);
        let computed_crate_tree = compute_crate_tree_sha256_with_data(
            &files,
            &krate.source_root,
            krate.contract_lock.as_deref(),
            &eff_data,
        );
        if computed_crate_tree != krate.crate_tree_sha256 {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "crate_tree_sha256 mismatch in '{}#{}': declared {}, computed {}",
                    id, krate.name, krate.crate_tree_sha256, computed_crate_tree
                ),
            });
        }
        let computed_evidence = compute_crate_evidence_key_sha256(
            &krate.crate_tree_sha256,
            &krate.name,
            &krate.crate_name,
            krate.export,
            krate.kind,
            krate.rattle_std,
            krate.const_eval,
            krate.contract_lock_sha256.as_deref(),
            &krate.deps,
            &krate.external_deps,
            &legal_files,
            toolchain,
        );
        if computed_evidence != krate.evidence_key_sha256 {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "evidence_key_sha256 mismatch in '{}#{}': declared {}, computed {}",
                    id, krate.name, krate.evidence_key_sha256, computed_evidence
                ),
            });
        }
    }

    // Reject any undeclared file in `files` that is not Shed.toml, a declared legal/notice file,
    // a declared static data file, or owned by a declared crate in this package.
    for f in &files {
        if f.path != "Shed.toml"
            && !legal_paths.contains(&f.path)
            && !data_paths.contains(&f.path)
            && !crates.iter().any(|c| {
                file_belongs_to_crate(&f.path, &c.source_root, c.contract_lock.as_deref())
            })
        {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "package '{}' includes undeclared file '{}' not owned by Shed.toml, legal_files, data_files, or any declared crate",
                    id, f.path
                ),
            });
        }
    }

    // Validate pairwise non-overlapping crate source roots and base dirs.
    for i in 0..crates.len() {
        let a = &crates[i];
        let segs_a: Vec<&str> = a.source_root.split('/').collect();
        let parent_a = &segs_a[..segs_a.len().saturating_sub(1)];
        let (_, base_a) = crate_source_and_base_dir(&a.source_root);
        for b in &crates[i + 1..] {
            let segs_b: Vec<&str> = b.source_root.split('/').collect();
            let parent_b = &segs_b[..segs_b.len().saturating_sub(1)];
            let (_, base_b) = crate_source_and_base_dir(&b.source_root);
            let base_overlap = base_a == base_b
                || base_a.is_empty()
                || base_b.is_empty()
                || is_under_dir(&base_a, &base_b)
                || is_under_dir(&base_b, &base_a);
            if segs_a == segs_b
                || parent_a.starts_with(parent_b)
                || parent_b.starts_with(parent_a)
                || base_overlap
            {
                return Err(ShedError::OverlappingCrateRoots {
                    path: display_path.to_string(),
                    first_crate: a.name.clone(),
                    first_root: a.source_root.clone(),
                    second_crate: b.name.clone(),
                    second_root: b.source_root.clone(),
                });
            }
        }
    }

    // Validate local deps exist and are acyclic within package.
    for krate in &crates {
        for dep in &krate.deps {
            if !seen_local.contains(dep) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "crate '{}#{}' depends on missing local crate '{}'",
                        id, krate.name, dep
                    ),
                });
            }
        }
    }

    // Validate default_export references a public crate.
    if let Some(ref def_exp) = default_export {
        match crates.iter().find(|c| c.name == *def_exp) {
            Some(c) if c.export == CrateExportPolicy::Public => {}
            Some(_) => {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "default_export '{}' in '{}' must refer to a public crate",
                        def_exp, id
                    ),
                });
            }
            None => {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "default_export '{}' in '{}' does not match any crate",
                        def_exp, id
                    ),
                });
            }
        }
    }

    // Validate package-level contract honesty against ALL crates.
    let status_str = req_str(pt, "contract_status", display_path, section)?;
    let contract_status =
        ContractLockStatus::parse(status_str).ok_or_else(|| ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid contract_status '{}' in '{}'", status_str, id),
        })?;
    let contract_approved = req_bool(pt, "contract_approved", display_path, section)?;
    let review_state = req_str(pt, "review_state", display_path, section)?.to_string();

    let expected_status = expected_package_contract_status(&crates);
    if contract_status != expected_status {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "inconsistent package contract_status '{}' in '{}' (expected '{}' from crates)",
                contract_status, id, expected_status
            ),
        });
    }
    let expected_approved = expected_status == ContractLockStatus::Locked;
    if contract_approved != expected_approved {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "inconsistent package contract_approved={} in '{}' (expected {} from crates)",
                contract_approved, id, expected_approved
            ),
        });
    }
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

    let primary = select_primary_locked_crate(default_export.as_deref(), &crates).clone();

    Ok(LockedPackage {
        id,
        crate_name: primary.crate_name,
        version,
        license,
        manifest_schema,
        default_export,
        kind: primary.kind,
        source,
        source_root: primary.source_root,
        bazel_target: primary.bazel_target,
        rattle_std: primary.rattle_std,
        dependencies,
        exclude,
        archive,
        archive_sha256,
        archive_bytes,
        source_tree_sha256,
        manifest_sha256,
        file_count,
        legal_files,
        data_files,
        contract_status,
        contract_approved,
        review_state,
        contract_lock: primary.contract_lock,
        contract_lock_sha256: primary.contract_lock_sha256,
        contract_items: primary.contract_items,
        files,
        crates,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_locked_crate_v2(
    ct: &toml::Table,
    pkg_id: &str,
    file_map: &BTreeMap<String, &str>,
    data_paths: &BTreeSet<String>,
    display_path: &str,
    section: &str,
) -> Result<LockedCrate, ShedError> {
    reject_unknown(
        ct,
        &[
            "name",
            "crate_name",
            "export",
            "kind",
            "source_root",
            "bazel_target",
            "rattle_std",
            "const_eval",
            "deps",
            "external_deps",
            "data",
            "crate_tree_sha256",
            "contract_status",
            "contract_approved",
            "contract_lock",
            "contract_lock_sha256",
            "contract_items",
            "evidence_key_sha256",
        ],
        display_path,
        section,
    )?;

    let name = req_str(ct, "name", display_path, section)?.to_string();
    validate_local_crate_name(&name, display_path, section, "name")?;

    let crate_name = req_str(ct, "crate_name", display_path, section)?.to_string();
    validate_crate_name(&crate_name, display_path)?;

    let export_str = req_str(ct, "export", display_path, section)?;
    let export = CrateExportPolicy::parse(export_str).ok_or_else(|| ShedError::InvalidLockfile {
        path: display_path.to_string(),
        message: format!(
            "invalid export '{}' for '{}#{}' (expected 'public' or 'private')",
            export_str, pkg_id, name
        ),
    })?;

    let kind_str = req_str(ct, "kind", display_path, section)?;
    let kind = PackageKind::parse(kind_str).ok_or_else(|| ShedError::InvalidLockfile {
        path: display_path.to_string(),
        message: format!("invalid kind '{}' for '{}#{}'", kind_str, pkg_id, name),
    })?;
    if kind == PackageKind::RattleBinary && export == CrateExportPolicy::Public {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "rattle-binary crate '{}#{}' cannot have export = \"public\"",
                pkg_id, name
            ),
        });
    }

    let raw_source_root = req_str(ct, "source_root", display_path, section)?;
    let sr_segs = normalize_relative_path(
        &[],
        raw_source_root,
        display_path,
        "crates.source_root",
        "package",
        false,
    )?;
    let source_root = segments_to_posix(&sr_segs);
    if source_root != raw_source_root {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "non-canonical source_root '{}' in '{}#{}'",
                raw_source_root, pkg_id, name
            ),
        });
    }
    if !file_map.contains_key(&source_root) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "source_root '{}' is missing from locked files of '{}#{}'",
                source_root, pkg_id, name
            ),
        });
    }

    let bazel_target = req_str(ct, "bazel_target", display_path, section)?.to_string();
    validate_bazel_target(&bazel_target, &crate_name, display_path)?;

    let rattle_std = req_bool(ct, "rattle_std", display_path, section)?;
    let const_eval = req_bool(ct, "const_eval", display_path, section)?;

    let deps_arr = req_array(ct, "deps", display_path, section)?;
    let mut deps: Vec<String> = Vec::with_capacity(deps_arr.len());
    for item in deps_arr {
        let d = exp_str(item, "deps", display_path, section)?;
        validate_local_crate_name(d, display_path, section, "deps")?;
        if d == name {
            return Err(ShedError::CrateCycleDetected {
                cycle: vec![format!("{}#{}", pkg_id, name), format!("{}#{}", pkg_id, name)],
            });
        }
        if let Some(prev) = deps.last() {
            if d <= prev.as_str() {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("deps in '{}#{}' must be strictly sorted", pkg_id, name),
                });
            }
        }
        deps.push(d.to_string());
    }

    let ext_arr = req_array(ct, "external_deps", display_path, section)?;
    let mut external_deps: Vec<String> = Vec::with_capacity(ext_arr.len());
    for item in ext_arr {
        let raw = exp_str(item, "external_deps", display_path, section)?;
        let Some((ext_pkg, ext_exp)) = raw.split_once('#') else {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "external_deps entry '{}' in '{}#{}' must have canonical 'pkg_id#export_name' form",
                    raw, pkg_id, name
                ),
            });
        };
        if ext_exp.contains('#') || ext_exp.is_empty() {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "external_deps entry '{}' in '{}#{}' is malformed",
                    raw, pkg_id, name
                ),
            });
        }
        validate_package_id(ext_pkg, display_path)?;
        validate_local_crate_name(ext_exp, display_path, section, "external_deps")?;
        if let Some(prev) = external_deps.last() {
            if raw <= prev.as_str() {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "external_deps in '{}#{}' must be strictly sorted",
                        pkg_id, name
                    ),
                });
            }
        }
        external_deps.push(raw.to_string());
    }

    let mut crate_data: Vec<String> = Vec::new();
    if let Some(dval) = ct.get("data") {
        let darr = dval.as_array().ok_or_else(|| ShedError::InvalidFieldType {
            path: display_path.to_string(),
            section: section.to_string(),
            field: "data".to_string(),
            expected: "array",
            found: dval.type_str().to_string(),
        })?;
        if darr.is_empty() {
            return Err(ShedError::InvalidLockfile {
                path: display_path.to_string(),
                message: format!(
                    "data in '{}#{}' must be omitted when empty",
                    pkg_id, name
                ),
            });
        }
        for item in darr {
            let p = exp_str(item, "data", display_path, section)?;
            let _ = validate_data_file_path(p, display_path, section, "data")?;
            if let Some(prev) = crate_data.last() {
                if p <= prev.as_str() {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "data in '{}#{}' must be strictly sorted with no duplicates",
                            pkg_id, name
                        ),
                    });
                }
            }
            if !data_paths.contains(p) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "crate '{}#{}' references data file '{}' not listed in package data_files",
                        pkg_id, name, p
                    ),
                });
            }
            crate_data.push(p.to_string());
        }
    }

    let crate_tree_sha256 = req_str(ct, "crate_tree_sha256", display_path, section)?.to_string();
    if !is_valid_sha256_hex(&crate_tree_sha256) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid crate_tree_sha256 in '{}#{}'", pkg_id, name),
        });
    }

    let status_str = req_str(ct, "contract_status", display_path, section)?;
    let contract_status =
        ContractLockStatus::parse(status_str).ok_or_else(|| ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!(
                "invalid contract_status '{}' in '{}#{}'",
                status_str, pkg_id, name
            ),
        })?;
    let contract_approved = req_bool(ct, "contract_approved", display_path, section)?;

    let contract_lock = match ct.get("contract_lock") {
        Some(v) => {
            let raw = exp_str(v, "contract_lock", display_path, section)?;
            let segs = normalize_relative_path(
                &[],
                raw,
                display_path,
                "crates.contract_lock",
                "package",
                false,
            )?;
            let norm = segments_to_posix(&segs);
            if norm != raw {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "non-canonical contract_lock '{}' in '{}#{}'",
                        raw, pkg_id, name
                    ),
                });
            }
            Some(norm)
        }
        None => None,
    };

    let contract_lock_sha256 = match ct.get("contract_lock_sha256") {
        Some(v) => {
            let s = exp_str(v, "contract_lock_sha256", display_path, section)?.to_string();
            if !is_valid_sha256_hex(&s) {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!("invalid contract_lock_sha256 in '{}#{}'", pkg_id, name),
                });
            }
            Some(s)
        }
        None => None,
    };

    let contract_items = match ct.get("contract_items") {
        Some(v) => Some(exp_u64(v, "contract_items", display_path, section)?),
        None => None,
    };

    match contract_status {
        ContractLockStatus::Locked => {
            if !contract_approved {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "locked crate '{}#{}' must have contract_approved = true",
                        pkg_id, name
                    ),
                });
            }
            let Some(ref lock_rel) = contract_lock else {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "locked crate '{}#{}' is missing contract_lock path",
                        pkg_id, name
                    ),
                });
            };
            let Some(ref lock_hash) = contract_lock_sha256 else {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "locked crate '{}#{}' is missing contract_lock_sha256",
                        pkg_id, name
                    ),
                });
            };
            match file_map.get(lock_rel.as_str()) {
                Some(&fh) if fh == lock_hash.as_str() => {}
                _ => {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "contract_lock_sha256 for '{}#{}' does not match '{}' in files",
                            pkg_id, name, lock_rel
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
                        "unapproved crate '{}#{}' (status '{}') cannot set contract_approved = true",
                        pkg_id, name, contract_status
                    ),
                });
            }
            if contract_lock_sha256.is_some() {
                return Err(ShedError::InvalidLockfile {
                    path: display_path.to_string(),
                    message: format!(
                        "unapproved crate '{}#{}' cannot declare contract_lock_sha256",
                        pkg_id, name
                    ),
                });
            }
            if let Some(ref lock_rel) = contract_lock {
                if file_map.contains_key(lock_rel.as_str()) {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "unapproved crate '{}#{}' unexpectedly includes '{}' in files",
                            pkg_id, name, lock_rel
                        ),
                    });
                }
            }
        }
    }

    let evidence_key_sha256 =
        req_str(ct, "evidence_key_sha256", display_path, section)?.to_string();
    if !is_valid_sha256_hex(&evidence_key_sha256) {
        return Err(ShedError::InvalidLockfile {
            path: display_path.to_string(),
            message: format!("invalid evidence_key_sha256 in '{}#{}'", pkg_id, name),
        });
    }

    Ok(LockedCrate {
        name,
        crate_name,
        export,
        kind,
        source_root,
        bazel_target,
        rattle_std,
        const_eval,
        deps,
        external_deps,
        data: crate_data,
        crate_tree_sha256,
        contract_status,
        contract_approved,
        contract_lock,
        contract_lock_sha256,
        contract_items,
        evidence_key_sha256,
    })
}

fn validate_locked_crate_graph_v2(
    packages: &[LockedPackage],
    by_id: &BTreeMap<String, usize>,
    display_path: &str,
) -> Result<(), ShedError> {
    let mut edges: BTreeMap<(String, String), BTreeSet<(String, String)>> = BTreeMap::new();

    for pkg in packages {
        let pkg_deps: BTreeSet<&str> = pkg.dependencies.iter().map(|s| s.as_str()).collect();
        for krate in &pkg.crates {
            let key = (pkg.id.clone(), krate.name.clone());
            let mut node_deps = BTreeSet::new();

            for local_dep in &krate.deps {
                node_deps.insert((pkg.id.clone(), local_dep.clone()));
            }

            for ext_ref in &krate.external_deps {
                let (ext_pkg_id, ext_exp) = ext_ref.split_once('#').expect("validated above");
                if !pkg_deps.contains(ext_pkg_id) {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "crate '{}#{}' references external package '{}' not listed in package.dependencies",
                            pkg.id, krate.name, ext_pkg_id
                        ),
                    });
                }
                let target_pkg = &packages[by_id[ext_pkg_id]];
                let Some(target_crate) = target_pkg.find_crate(ext_exp) else {
                    return Err(ShedError::InvalidLockfile {
                        path: display_path.to_string(),
                        message: format!(
                            "crate '{}#{}' references missing export '{}#{}'",
                            pkg.id, krate.name, ext_pkg_id, ext_exp
                        ),
                    });
                };
                if target_crate.export != CrateExportPolicy::Public {
                    return Err(ShedError::PrivateCrateDependency {
                        requester: format!("{}#{}", pkg.id, krate.name),
                        package_id: ext_pkg_id.to_string(),
                        crate_name: ext_exp.to_string(),
                    });
                }
                node_deps.insert((ext_pkg_id.to_string(), ext_exp.to_string()));
            }

            edges.insert(key, node_deps);
        }
    }

    // Cycle check (DFS with 3-color marking).
    let mut color: BTreeMap<(String, String), u8> = BTreeMap::new();
    let mut stack: Vec<(String, String)> = Vec::new();
    for key in edges.keys() {
        if *color.get(key).unwrap_or(&0) == 0 {
            dfs_locked_crate_cycle(key, &edges, &mut color, &mut stack)?;
        }
    }

    Ok(())
}

fn dfs_locked_crate_cycle(
    node: &(String, String),
    edges: &BTreeMap<(String, String), BTreeSet<(String, String)>>,
    color: &mut BTreeMap<(String, String), u8>,
    stack: &mut Vec<(String, String)>,
) -> Result<(), ShedError> {
    color.insert(node.clone(), 1);
    stack.push(node.clone());
    if let Some(deps) = edges.get(node) {
        for dep in deps {
            match *color.get(dep).unwrap_or(&0) {
                0 => dfs_locked_crate_cycle(dep, edges, color, stack)?,
                1 => {
                    let start = stack.iter().position(|x| x == dep).unwrap_or(0);
                    let mut cycle: Vec<String> = stack[start..]
                        .iter()
                        .map(|(p, c)| format!("{}#{}", p, c))
                        .collect();
                    cycle.push(format!("{}#{}", dep.0, dep.1));
                    return Err(ShedError::CrateCycleDetected { cycle });
                }
                _ => {}
            }
        }
    }
    stack.pop();
    color.insert(node.clone(), 2);
    Ok(())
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
