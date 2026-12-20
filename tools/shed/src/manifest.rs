mod compact;
pub mod init;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::ShedError;
use crate::paths::{
    check_symlink_containment, join_segments, normalize_relative_path, segments_to_posix,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PackageKind {
    PureRattle,
    RattleBinary,
    RustDialect,
    ForeignFfi,
}

impl PackageKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            PackageKind::PureRattle => "pure-rattle",
            PackageKind::RattleBinary => "rattle-binary",
            PackageKind::RustDialect => "rust-dialect",
            PackageKind::ForeignFfi => "foreign-ffi",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pure-rattle" => Some(PackageKind::PureRattle),
            "rattle-binary" => Some(PackageKind::RattleBinary),
            "rust-dialect" => Some(PackageKind::RustDialect),
            "foreign-ffi" => Some(PackageKind::ForeignFfi),
            _ => None,
        }
    }
}

impl fmt::Display for PackageKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContractLockStatus {
    Locked,
    CandidateUnreviewed,
    None,
}

impl ContractLockStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ContractLockStatus::Locked => "locked",
            ContractLockStatus::CandidateUnreviewed => "candidate-unreviewed",
            ContractLockStatus::None => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "locked" => Some(ContractLockStatus::Locked),
            "candidate-unreviewed" => Some(ContractLockStatus::CandidateUnreviewed),
            "none" => Some(ContractLockStatus::None),
            _ => None,
        }
    }
}

impl fmt::Display for ContractLockStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub fn parse(raw: &str, manifest_display: &str) -> Result<Self, ShedError> {
        let parts: Vec<&str> = raw.split('.').collect();
        if parts.len() != 3 {
            return Err(ShedError::InvalidVersion {
                path: manifest_display.to_string(),
                value: raw.to_string(),
                reason: "must be an exact MAJOR.MINOR.PATCH version with no ranges or comparators",
            });
        }
        let mut nums = [0u64; 3];
        for (idx, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ShedError::InvalidVersion {
                    path: manifest_display.to_string(),
                    value: raw.to_string(),
                    reason: "version components must be non-empty ASCII integers",
                });
            }
            if part.len() > 1 && part.starts_with('0') {
                return Err(ShedError::InvalidVersion {
                    path: manifest_display.to_string(),
                    value: raw.to_string(),
                    reason: "version components must not have leading zeros",
                });
            }
            nums[idx] = part.parse::<u64>().map_err(|_| ShedError::InvalidVersion {
                path: manifest_display.to_string(),
                value: raw.to_string(),
                reason: "version component out of range",
            })?;
        }
        Ok(Version {
            major: nums[0],
            minor: nums[1],
            patch: nums[2],
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum DependencySource {
    Workspace,
    Path(String),
    Registry(String),
}

impl fmt::Display for DependencySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DependencySource::Workspace => f.write_str("workspace"),
            DependencySource::Path(p) => write!(f, "path:{}", p),
            DependencySource::Registry(r) => write!(f, "registry:{}", r),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CrateExportPolicy {
    Public,
    Private,
}

impl CrateExportPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            CrateExportPolicy::Public => "public",
            CrateExportPolicy::Private => "private",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "public" => Some(CrateExportPolicy::Public),
            "private" => Some(CrateExportPolicy::Private),
            _ => None,
        }
    }
}

impl fmt::Display for CrateExportPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExternalCrateRef {
    pub package_id: String,
    pub export: Option<String>,
}

impl fmt::Display for ExternalCrateRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.export {
            Some(export) => write!(f, "{}#{}", self.package_id, export),
            None => f.write_str(&self.package_id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateSpec {
    pub name: String,
    pub crate_name: String,
    pub export: CrateExportPolicy,
    pub kind: PackageKind,
    pub source_root: String,
    pub bazel_target: String,
    pub rattle_std: bool,
    pub const_eval: bool,
    pub deps: Vec<String>,
    pub external_deps: Vec<ExternalCrateRef>,
    pub data: Vec<String>,
    pub contracts: Option<ContractsSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencySpec {
    pub version: Version,
    pub source: DependencySource,
    /// Optional explicit export selection for multi-crate dependencies.
    /// Empty means unqualified selection (single public export or `default_export`).
    pub exports: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractsSpec {
    pub lock: Option<String>,
    pub status: ContractLockStatus,
    pub items: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageManifest {
    pub schema: u64,
    pub id: String,
    pub crate_name: String,
    pub version: Version,
    pub license: String,
    pub kind: PackageKind,
    pub source_root: String,
    pub bazel_target: String,
    pub rattle_std: bool,
    pub exclude: Vec<String>,
    pub data: Vec<String>,
    pub contracts: Option<ContractsSpec>,
    pub dependencies: BTreeMap<String, DependencySpec>,
    pub multi_crate: bool,
    pub default_export: Option<String>,
    pub crates: Vec<CrateSpec>,
    pub rel_dir: String,
    pub abs_dir: PathBuf,
    pub manifest_rel_path: String,
    pub(crate) expanded: Option<Vec<u8>>,
    // Only actual workspace members inherit root license and attribution files.
    // A path or registry dependency must never borrow its consumer's terms.
    pub(crate) legal_root: Option<PathBuf>,
}

impl PackageManifest {
    pub fn is_multi_crate(&self) -> bool {
        self.multi_crate
    }

    pub fn all_declared_data_files(&self) -> Vec<String> {
        let mut all = BTreeSet::new();
        for p in &self.data {
            all.insert(p.clone());
        }
        for c in &self.crates {
            for p in &c.data {
                all.insert(p.clone());
            }
        }
        all.into_iter().collect()
    }

    pub fn crate_owner_label(&self, krate: &CrateSpec) -> String {
        if self.multi_crate {
            format!("{}#{}", self.id, krate.name)
        } else {
            self.id.clone()
        }
    }

    pub fn public_exports(&self) -> Vec<&CrateSpec> {
        self.crates
            .iter()
            .filter(|c| c.export == CrateExportPolicy::Public)
            .collect()
    }

    pub fn private_helpers(&self) -> Vec<&CrateSpec> {
        self.crates
            .iter()
            .filter(|c| c.export == CrateExportPolicy::Private)
            .collect()
    }

    pub fn find_crate(&self, local_name: &str) -> Option<&CrateSpec> {
        self.crates.iter().find(|c| c.name == local_name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainConfig {
    pub rattle_commit: String,
    pub bazel_version: String,
    pub module_bazel: Option<String>,
    pub bazelversion_file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustPolicy {
    pub require_contract_locks: bool,
    pub allow_package_axioms: bool,
    pub allow_package_unproved_modules: bool,
    pub allowed_kinds: BTreeSet<PackageKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryConfig {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceConfig {
    pub name: Option<String>,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedWorkspace {
    pub schema: u64,
    pub root_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub workspace: Option<WorkspaceConfig>,
    pub root_package: Option<PackageManifest>,
    pub members: BTreeMap<String, PackageManifest>,
    pub toolchain: ToolchainConfig,
    pub policy: TrustPolicy,
    pub registries: BTreeMap<String, RegistryConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainReport {
    pub rattle_commit: String,
    pub bazel_version: String,
    pub module_bazel_checked: Option<String>,
    pub bazelversion_checked: Option<String>,
    pub expected_rattle_checked: bool,
    pub expected_bazel_checked: bool,
}

pub fn load_workspace(manifest_or_dir: &Path) -> Result<LoadedWorkspace, ShedError> {
    let manifest_path = if manifest_or_dir.is_dir() {
        manifest_or_dir.join("Shed.toml")
    } else {
        manifest_or_dir.to_path_buf()
    };

    let root_dir = manifest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let root_dir = fs::canonicalize(&root_dir).map_err(|e| ShedError::Io {
        path: root_dir.display().to_string(),
        message: e.to_string(),
    })?;

    let manifest_file_name = manifest_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Shed.toml");
    let canonical_manifest_path = root_dir.join(manifest_file_name);
    let content = fs::read_to_string(&canonical_manifest_path).map_err(|e| ShedError::Io {
        path: canonical_manifest_path.display().to_string(),
        message: e.to_string(),
    })?;
    load_workspace_content(root_dir, manifest_file_name, &content, true)
}

/// Validate manifest text as if it were `root_dir/<manifest_file_name>`. `on_disk = false` lets
/// `shed init` check a manifest before it creates the file; every other check is identical.
pub(crate) fn load_workspace_content(
    root_dir: PathBuf,
    manifest_file_name: &str,
    content: &str,
    on_disk: bool,
) -> Result<LoadedWorkspace, ShedError> {
    let canonical_manifest_path = root_dir.join(manifest_file_name);
    let manifest_display = manifest_file_name.to_string();

    let mut table = parse_toml_table(content, &manifest_display)?;
    let short = manifest_file_name == "Shed.toml" && !table.contains_key("schema")
        && table.len() == 1 && table.contains_key("package");
    let segments = if short {
        compact::expand(&mut table, &root_dir, on_disk)?
    } else {
        Vec::new()
    };

    reject_unknown_keys(
        &table,
        &[
            "schema",
            "workspace",
            "package",
            "crates",
            "contracts",
            "dependencies",
            "toolchain",
            "policy",
            "registries",
        ],
        &manifest_display,
        "root",
    )?;

    let schema = validate_schema_version(&table, &manifest_display)?;

    let has_workspace = table.contains_key("workspace");
    let has_package = table.contains_key("package");
    let has_crates = table.contains_key("crates");
    if !has_workspace && !has_package {
        return Err(ShedError::MissingField {
            path: manifest_display,
            section: "root".to_string(),
            field: "workspace or package".to_string(),
        });
    }
    if !has_package {
        if has_crates {
            return Err(ShedError::UnknownKey {
                path: manifest_display,
                section: "root".to_string(),
                key: "crates".to_string(),
            });
        }
        if table.contains_key("contracts") {
            return Err(ShedError::UnknownKey {
                path: manifest_display,
                section: "root".to_string(),
                key: "contracts".to_string(),
            });
        }
        if table.contains_key("dependencies") {
            return Err(ShedError::UnknownKey {
                path: manifest_display,
                section: "root".to_string(),
                key: "dependencies".to_string(),
            });
        }
    }
    if has_crates && schema != 2 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display,
            section: "root".to_string(),
            field: "crates".to_string(),
            message: "[[crates]] requires schema = 2".to_string(),
        });
    }

    let toolchain_table = require_table(&table, "toolchain", &manifest_display, "root")?;
    let toolchain = parse_toolchain(toolchain_table, &root_dir, &manifest_display)?;

    let policy_table = require_table(&table, "policy", &manifest_display, "root")?;
    let policy = parse_policy(policy_table, &manifest_display)?;

    let registries = match table.get("registries") {
        Some(v) => {
            let reg_table = expect_table(v, "registries", &manifest_display, "root")?;
            parse_registries(reg_table, &root_dir, &manifest_display)?
        }
        None => BTreeMap::new(),
    };

    let mut crate_owners: BTreeMap<String, String> = BTreeMap::new();
    let mut id_dirs: BTreeMap<String, String> = BTreeMap::new();

    let root_package = if has_package {
        let mut pkg = parse_package_sections(schema, &table, &root_dir, &segments, &manifest_display)?;
        if !segments.is_empty() {
            pkg.legal_root = Some(root_dir.clone());
        }
        if short {
            pkg.expanded = Some(toml::to_string(&table)
                .map_err(|err| ShedError::Serialize { message: err.to_string() })?.into_bytes());
        }
        id_dirs.insert(pkg.id.clone(), ".".to_string());
        for krate in &pkg.crates {
            let owner = pkg.crate_owner_label(krate);
            if let Some(first_id) = crate_owners.get(&krate.crate_name) {
                return Err(ShedError::DuplicateCrateName {
                    crate_name: krate.crate_name.clone(),
                    first_id: first_id.clone(),
                    second_id: owner,
                });
            }
            crate_owners.insert(krate.crate_name.clone(), owner);
        }
        Some(pkg)
    } else {
        None
    };

    let mut members = BTreeMap::new();
    let workspace = if has_workspace {
        let ws_table = require_table(&table, "workspace", &manifest_display, "root")?;
        reject_unknown_keys(ws_table, &["name", "members"], &manifest_display, "workspace")?;

        let name = match ws_table.get("name") {
            Some(v) => {
                let s = expect_str(v, "name", &manifest_display, "workspace")?;
                if s.trim().is_empty() {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display,
                        section: "workspace".to_string(),
                        field: "name".to_string(),
                        message: "workspace name must not be empty".to_string(),
                    });
                }
                Some(s.to_string())
            }
            None => None,
        };

        let members_arr = require_array(ws_table, "members", &manifest_display, "workspace")?;
        let mut seen_member_paths = BTreeSet::new();
        let mut normalized_members = Vec::with_capacity(members_arr.len());

        for item in members_arr {
            let raw_member = expect_str(item, "members", &manifest_display, "workspace")?;
            let segs = normalize_relative_path(
                &[],
                raw_member,
                &manifest_display,
                "workspace.members",
                "workspace",
                false,
            )?;
            check_symlink_containment(
                &root_dir,
                &segs,
                &manifest_display,
                "workspace.members",
                raw_member,
                "workspace",
            )?;
            let posix = segments_to_posix(&segs);
            if !seen_member_paths.insert(posix.clone()) {
                return Err(ShedError::DuplicateMember {
                    path: manifest_display,
                    member: posix,
                });
            }
            normalized_members.push(posix);

            let mut pkg = load_member_manifest(&root_dir, &segs)?;
            pkg.legal_root = Some(root_dir.clone());
            if let Some(first_dir) = id_dirs.get(&pkg.id) {
                return Err(ShedError::DuplicatePackageId {
                    id: pkg.id.clone(),
                    first_dir: first_dir.clone(),
                    second_dir: pkg.rel_dir.clone(),
                });
            }
            for krate in &pkg.crates {
                let owner = pkg.crate_owner_label(krate);
                if let Some(first_id) = crate_owners.get(&krate.crate_name) {
                    return Err(ShedError::DuplicateCrateName {
                        crate_name: krate.crate_name.clone(),
                        first_id: first_id.clone(),
                        second_id: owner,
                    });
                }
                crate_owners.insert(krate.crate_name.clone(), owner);
            }
            id_dirs.insert(pkg.id.clone(), pkg.rel_dir.clone());
            members.insert(pkg.id.clone(), pkg);
        }

        Some(WorkspaceConfig {
            name,
            members: normalized_members,
        })
    } else {
        None
    };

    Ok(LoadedWorkspace {
        schema,
        root_dir,
        manifest_path: canonical_manifest_path,
        workspace,
        root_package,
        members,
        toolchain,
        policy,
        registries,
    })
}

pub fn load_member_manifest(
    workspace_root: &Path,
    member_segments: &[String],
) -> Result<PackageManifest, ShedError> {
    let mut manifest_segments = member_segments.to_vec();
    manifest_segments.push("Shed.toml".to_string());
    let manifest_rel = segments_to_posix(&manifest_segments);

    let abs_manifest = check_symlink_containment(
        workspace_root,
        &manifest_segments,
        &manifest_rel,
        "manifest",
        &manifest_rel,
        "workspace",
    )?;

    let content = fs::read_to_string(&abs_manifest).map_err(|e| ShedError::Io {
        path: manifest_rel.clone(),
        message: e.to_string(),
    })?;

    let table = parse_toml_table(&content, &manifest_rel)?;

    // Dependencies and workspace members cannot declare [policy], [toolchain], [workspace],
    // or [registries]; those belong strictly to the consuming workspace root.
    reject_unknown_keys(
        &table,
        &["schema", "package", "crates", "contracts", "dependencies"],
        &manifest_rel,
        "root",
    )?;

    let schema = validate_schema_version(&table, &manifest_rel)?;
    if table.contains_key("crates") && schema != 2 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_rel,
            section: "root".to_string(),
            field: "crates".to_string(),
            message: "[[crates]] requires schema = 2".to_string(),
        });
    }
    parse_package_sections(schema, &table, workspace_root, member_segments, &manifest_rel)
}

fn parse_package_sections(
    schema: u64,
    table: &toml::Table,
    workspace_root: &Path,
    pkg_dir_segments: &[String],
    manifest_display: &str,
) -> Result<PackageManifest, ShedError> {
    if table.contains_key("crates") {
        return parse_multi_crate_sections(
            schema,
            table,
            workspace_root,
            pkg_dir_segments,
            manifest_display,
        );
    }

    let pkg_table = require_table(table, "package", manifest_display, "root")?;
    reject_unknown_keys(
        pkg_table,
        &[
            "id",
            "crate_name",
            "version",
            "license",
            "kind",
            "source_root",
            "bazel_target",
            "rattle_std",
            "exclude",
            "data",
        ],
        manifest_display,
        "package",
    )?;
    if pkg_table.contains_key("data") && schema != 2 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "package".to_string(),
            field: "data".to_string(),
            message: "package.data requires schema = 2".to_string(),
        });
    }

    let id = require_str(pkg_table, "id", manifest_display, "package")?;
    validate_package_id(id, manifest_display)?;

    let crate_name = require_str(pkg_table, "crate_name", manifest_display, "package")?;
    validate_crate_name(crate_name, manifest_display)?;

    let raw_version = require_str(pkg_table, "version", manifest_display, "package")?;
    let version = Version::parse(raw_version, manifest_display)?;

    let license = require_str(pkg_table, "license", manifest_display, "package")?;
    if license.trim().is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "package".to_string(),
            field: "license".to_string(),
            message: "license must not be empty".to_string(),
        });
    }

    let kind_str = require_str(pkg_table, "kind", manifest_display, "package")?;
    let kind = PackageKind::parse(kind_str).ok_or_else(|| ShedError::InvalidFieldValue {
        path: manifest_display.to_string(),
        section: "package".to_string(),
        field: "kind".to_string(),
        message: format!(
            "unsupported package kind '{}' (expected one of: pure-rattle, rattle-binary, rust-dialect, foreign-ffi)",
            kind_str
        ),
    })?;

    let abs_dir = join_segments(workspace_root, pkg_dir_segments);

    let raw_source_root = require_str(pkg_table, "source_root", manifest_display, "package")?;
    let source_segs = normalize_relative_path(
        &[],
        raw_source_root,
        manifest_display,
        "package.source_root",
        "package",
        false,
    )?;
    check_symlink_containment(
        &abs_dir,
        &source_segs,
        manifest_display,
        "package.source_root",
        raw_source_root,
        "package",
    )?;
    let source_root = segments_to_posix(&source_segs);

    let bazel_target = require_str(pkg_table, "bazel_target", manifest_display, "package")?;
    validate_bazel_target(bazel_target, crate_name, manifest_display)?;

    let rattle_std = match pkg_table.get("rattle_std") {
        Some(v) => expect_bool(v, "rattle_std", manifest_display, "package")?,
        None => true,
    };

    let mut exclude_set = BTreeSet::new();
    let mut exclude_segs_list: Vec<Vec<String>> = Vec::new();
    if let Some(exc_val) = pkg_table.get("exclude") {
        let exc_arr = expect_array(exc_val, "exclude", manifest_display, "package")?;
        for item in exc_arr {
            let raw_exc = expect_str(item, "exclude", manifest_display, "package")?;
            let exc_segs = normalize_relative_path(
                &[],
                raw_exc,
                manifest_display,
                "package.exclude",
                "package",
                false,
            )?;
            check_symlink_containment(
                &abs_dir,
                &exc_segs,
                manifest_display,
                "package.exclude",
                raw_exc,
                "package",
            )?;
            exclude_set.insert(segments_to_posix(&exc_segs));
            exclude_segs_list.push(exc_segs);
        }
    }

    let data = parse_data_list(
        pkg_table.get("data"),
        id,
        Some(&abs_dir),
        &exclude_segs_list,
        manifest_display,
        "package",
    )?;

    let contracts = match table.get("contracts") {
        Some(v) => {
            let ct_table = expect_table(v, "contracts", manifest_display, "root")?;
            Some(parse_contracts(ct_table, &abs_dir, manifest_display)?)
        }
        None => None,
    };

    for d in &data {
        if d == &source_root || contracts.as_ref().and_then(|c| c.lock.as_deref()) == Some(d.as_str()) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: "package".to_string(),
                field: "data".to_string(),
                message: format!(
                    "data file '{}' collides with package source_root or contracts.lock",
                    d
                ),
            });
        }
    }

    let dependencies = match table.get("dependencies") {
        Some(v) => {
            let deps_table = expect_table(v, "dependencies", manifest_display, "root")?;
            parse_dependencies(deps_table, workspace_root, pkg_dir_segments, manifest_display)?
        }
        None => BTreeMap::new(),
    };

    let single_export = if kind == PackageKind::RattleBinary {
        CrateExportPolicy::Private
    } else {
        CrateExportPolicy::Public
    };
    let single_external_deps = synthesize_single_crate_external_deps(&dependencies);
    let single_crate = CrateSpec {
        name: crate_name.to_string(),
        crate_name: crate_name.to_string(),
        export: single_export,
        kind,
        source_root: source_root.clone(),
        bazel_target: bazel_target.to_string(),
        rattle_std,
        const_eval: false,
        deps: Vec::new(),
        external_deps: single_external_deps,
        data: Vec::new(),
        contracts: contracts.clone(),
    };

    Ok(PackageManifest {
        schema,
        id: id.to_string(),
        crate_name: crate_name.to_string(),
        version,
        license: license.to_string(),
        kind,
        source_root,
        bazel_target: bazel_target.to_string(),
        rattle_std,
        exclude: exclude_set.into_iter().collect(),
        data,
        contracts,
        dependencies,
        multi_crate: false,
        default_export: None,
        crates: vec![single_crate],
        rel_dir: segments_to_posix(pkg_dir_segments),
        abs_dir,
        manifest_rel_path: manifest_display.to_string(),
        expanded: None,
        legal_root: None,
    })
}

fn synthesize_single_crate_external_deps(
    dependencies: &BTreeMap<String, DependencySpec>,
) -> Vec<ExternalCrateRef> {
    let mut out = Vec::new();
    for (dep_id, spec) in dependencies {
        if spec.exports.is_empty() {
            out.push(ExternalCrateRef {
                package_id: dep_id.clone(),
                export: None,
            });
        } else {
            for exp in &spec.exports {
                out.push(ExternalCrateRef {
                    package_id: dep_id.clone(),
                    export: Some(exp.clone()),
                });
            }
        }
    }
    out
}

fn parse_multi_crate_sections(
    schema: u64,
    table: &toml::Table,
    workspace_root: &Path,
    pkg_dir_segments: &[String],
    manifest_display: &str,
) -> Result<PackageManifest, ShedError> {
    if schema != 2 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "root".to_string(),
            field: "crates".to_string(),
            message: "[[crates]] requires schema = 2".to_string(),
        });
    }

    if table.contains_key("contracts") {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "root".to_string(),
            field: "contracts".to_string(),
            message: "top-level [contracts] is not allowed when [[crates]] is present; declare [crates.contracts] per crate".to_string(),
        });
    }

    let pkg_table = require_table(table, "package", manifest_display, "root")?;
    for forbidden in ["crate_name", "kind", "source_root", "bazel_target", "rattle_std"] {
        if pkg_table.contains_key(forbidden) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: "package".to_string(),
                field: forbidden.to_string(),
                message: format!(
                    "package.{} is not allowed when [[crates]] is present; declare it on each [[crates]] entry",
                    forbidden
                ),
            });
        }
    }
    reject_unknown_keys(
        pkg_table,
        &["id", "version", "license", "exclude", "default_export", "data"],
        manifest_display,
        "package",
    )?;

    let id = require_str(pkg_table, "id", manifest_display, "package")?;
    validate_package_id(id, manifest_display)?;

    let raw_version = require_str(pkg_table, "version", manifest_display, "package")?;
    let version = Version::parse(raw_version, manifest_display)?;

    let license = require_str(pkg_table, "license", manifest_display, "package")?;
    if license.trim().is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "package".to_string(),
            field: "license".to_string(),
            message: "license must not be empty".to_string(),
        });
    }

    let default_export = match pkg_table.get("default_export") {
        Some(v) => {
            let s = expect_str(v, "default_export", manifest_display, "package")?;
            validate_local_crate_name(s, manifest_display, "package", "default_export")?;
            Some(s.to_string())
        }
        None => None,
    };

    let abs_dir = join_segments(workspace_root, pkg_dir_segments);

    let mut exclude_set = BTreeSet::new();
    let mut exclude_segs_list: Vec<Vec<String>> = Vec::new();
    if let Some(exc_val) = pkg_table.get("exclude") {
        let exc_arr = expect_array(exc_val, "exclude", manifest_display, "package")?;
        for item in exc_arr {
            let raw_exc = expect_str(item, "exclude", manifest_display, "package")?;
            let exc_segs = normalize_relative_path(
                &[],
                raw_exc,
                manifest_display,
                "package.exclude",
                "package",
                false,
            )?;
            check_symlink_containment(
                &abs_dir,
                &exc_segs,
                manifest_display,
                "package.exclude",
                raw_exc,
                "package",
            )?;
            exclude_set.insert(segments_to_posix(&exc_segs));
            exclude_segs_list.push(exc_segs);
        }
    }

    let pkg_data = parse_data_list(
        pkg_table.get("data"),
        id,
        Some(&abs_dir),
        &exclude_segs_list,
        manifest_display,
        "package",
    )?;
    let mut claimed_data_owners: BTreeMap<String, String> = BTreeMap::new();
    for d in &pkg_data {
        claimed_data_owners.insert(d.clone(), "package".to_string());
    }

    let dependencies = match table.get("dependencies") {
        Some(v) => {
            let deps_table = expect_table(v, "dependencies", manifest_display, "root")?;
            parse_dependencies(deps_table, workspace_root, pkg_dir_segments, manifest_display)?
        }
        None => BTreeMap::new(),
    };

    let crates_arr = require_array(table, "crates", manifest_display, "root")?;
    if crates_arr.is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "root".to_string(),
            field: "crates".to_string(),
            message: "[[crates]] must contain at least one crate entry".to_string(),
        });
    }

    let mut crates = Vec::with_capacity(crates_arr.len());
    let mut seen_local_names: BTreeSet<String> = BTreeSet::new();
    let mut seen_crate_names: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_targets: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_locks: BTreeMap<String, String> = BTreeMap::new();
    let mut source_roots_info: Vec<(String, String, Vec<String>)> = Vec::new();

    for (idx, item) in crates_arr.iter().enumerate() {
        let section = format!("crates[{}]", idx);
        let ct_table = expect_table(item, &section, manifest_display, "root")?;
        reject_unknown_keys(
            ct_table,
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
                "contracts",
            ],
            manifest_display,
            &section,
        )?;

        let name = require_str(ct_table, "name", manifest_display, &section)?;
        validate_local_crate_name(name, manifest_display, &section, "name")?;
        if !seen_local_names.insert(name.to_string()) {
            return Err(ShedError::DuplicateLocalCrateName {
                path: manifest_display.to_string(),
                name: name.to_string(),
            });
        }

        let crate_name = require_str(ct_table, "crate_name", manifest_display, &section)?;
        validate_crate_name(crate_name, manifest_display)?;
        if let Some(first_local) = seen_crate_names.get(crate_name) {
            return Err(ShedError::DuplicateCrateName {
                crate_name: crate_name.to_string(),
                first_id: format!("{}#{}", id, first_local),
                second_id: format!("{}#{}", id, name),
            });
        }
        seen_crate_names.insert(crate_name.to_string(), name.to_string());

        let export = match ct_table.get("export") {
            Some(v) => {
                let s = expect_str(v, "export", manifest_display, &section)?;
                CrateExportPolicy::parse(s).ok_or_else(|| ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: section.clone(),
                    field: "export".to_string(),
                    message: format!(
                        "unsupported export policy '{}' (expected 'public' or 'private')",
                        s
                    ),
                })?
            }
            None => CrateExportPolicy::Private,
        };

        let kind_str = require_str(ct_table, "kind", manifest_display, &section)?;
        let kind = PackageKind::parse(kind_str).ok_or_else(|| ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.clone(),
            field: "kind".to_string(),
            message: format!(
                "unsupported crate kind '{}' (expected one of: pure-rattle, rattle-binary, rust-dialect, foreign-ffi)",
                kind_str
            ),
        })?;

        if kind == PackageKind::RattleBinary && export == CrateExportPolicy::Public {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: section.clone(),
                field: "export".to_string(),
                message: format!(
                    "rattle-binary crate '{}' cannot have export = \"public\"",
                    name
                ),
            });
        }

        let raw_source_root = require_str(ct_table, "source_root", manifest_display, &section)?;
        let field_label = format!("{}.source_root", section);
        let source_segs = normalize_relative_path(
            &[],
            raw_source_root,
            manifest_display,
            &field_label,
            "package",
            false,
        )?;
        check_symlink_containment(
            &abs_dir,
            &source_segs,
            manifest_display,
            &field_label,
            raw_source_root,
            "package",
        )?;
        let source_root = segments_to_posix(&source_segs);
        if is_path_excluded(&source_segs, &exclude_segs_list) {
            return Err(ShedError::ExcludedRequiredFile {
                package_id: id.to_string(),
                field: "source_root",
                path: source_root,
            });
        }
        source_roots_info.push((name.to_string(), source_root.clone(), source_segs));

        let bazel_target = require_str(ct_table, "bazel_target", manifest_display, &section)?;
        validate_bazel_target(bazel_target, crate_name, manifest_display)?;
        if let Some(first_local) = seen_targets.get(bazel_target) {
            return Err(ShedError::DuplicateCrateTarget {
                path: manifest_display.to_string(),
                first_crate: first_local.clone(),
                second_crate: name.to_string(),
                target: bazel_target.to_string(),
            });
        }
        seen_targets.insert(bazel_target.to_string(), name.to_string());

        let rattle_std = match ct_table.get("rattle_std") {
            Some(v) => expect_bool(v, "rattle_std", manifest_display, &section)?,
            None => true,
        };

        let const_eval = match ct_table.get("const_eval") {
            Some(v) => expect_bool(v, "const_eval", manifest_display, &section)?,
            None => false,
        };

        let mut local_deps_set = BTreeSet::new();
        if let Some(deps_val) = ct_table.get("deps") {
            let deps_arr = expect_array(deps_val, "deps", manifest_display, &section)?;
            for d in deps_arr {
                let d_name = expect_str(d, "deps", manifest_display, &section)?;
                validate_local_crate_name(d_name, manifest_display, &section, "deps")?;
                if d_name == name {
                    return Err(ShedError::CrateCycleDetected {
                        cycle: vec![format!("{}#{}", id, name), format!("{}#{}", id, name)],
                    });
                }
                if !local_deps_set.insert(d_name.to_string()) {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section: section.clone(),
                        field: "deps".to_string(),
                        message: format!("duplicate local crate dependency '{}'", d_name),
                    });
                }
            }
        }

        let mut ext_deps_set = BTreeSet::new();
        if let Some(ext_val) = ct_table.get("external_deps") {
            let ext_arr = expect_array(ext_val, "external_deps", manifest_display, &section)?;
            for e in ext_arr {
                let raw_ref = expect_str(e, "external_deps", manifest_display, &section)?;
                let parsed_ref =
                    parse_external_crate_ref(raw_ref, manifest_display, &section, "external_deps")?;
                if !dependencies.contains_key(&parsed_ref.package_id) {
                    return Err(ShedError::UndeclaredExternalDependency {
                        package_id: id.to_string(),
                        crate_name: name.to_string(),
                        external_package: parsed_ref.package_id,
                    });
                }
                if !ext_deps_set.insert(parsed_ref.clone()) {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section: section.clone(),
                        field: "external_deps".to_string(),
                        message: format!("duplicate external crate dependency '{}'", parsed_ref),
                    });
                }
            }
        }

        let crate_data = parse_data_list(
            ct_table.get("data"),
            id,
            Some(&abs_dir),
            &exclude_segs_list,
            manifest_display,
            &section,
        )?;
        for d in &crate_data {
            if let Some(prev_owner) = claimed_data_owners.insert(d.clone(), format!("crate '{}'", name)) {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: section.clone(),
                    field: "data".to_string(),
                    message: format!(
                        "duplicate or conflicting data file '{}' (already declared by {})",
                        d, prev_owner
                    ),
                });
            }
        }

        let contracts = match ct_table.get("contracts") {
            Some(v) => {
                let sub = expect_table(v, "contracts", manifest_display, &section)?;
                let parsed = parse_contracts(sub, &abs_dir, manifest_display)?;
                if let Some(ref lock_rel) = parsed.lock {
                    let lock_segs: Vec<String> =
                        lock_rel.split('/').map(|s| s.to_string()).collect();
                    if is_path_excluded(&lock_segs, &exclude_segs_list) {
                        return Err(ShedError::ExcludedRequiredFile {
                            package_id: id.to_string(),
                            field: "contracts.lock",
                            path: lock_rel.clone(),
                        });
                    }
                    if let Some(prev_crate) = seen_locks.get(lock_rel) {
                        return Err(ShedError::InvalidFieldValue {
                            path: manifest_display.to_string(),
                            section: section.clone(),
                            field: "contracts.lock".to_string(),
                            message: format!(
                                "contract lock '{}' cannot be shared between crate '{}' and crate '{}'",
                                lock_rel, prev_crate, name
                            ),
                        });
                    }
                    seen_locks.insert(lock_rel.clone(), name.to_string());
                }
                Some(parsed)
            }
            None => None,
        };

        crates.push(CrateSpec {
            name: name.to_string(),
            crate_name: crate_name.to_string(),
            export,
            kind,
            source_root,
            bazel_target: bazel_target.to_string(),
            rattle_std,
            const_eval,
            deps: local_deps_set.into_iter().collect(),
            external_deps: ext_deps_set.into_iter().collect(),
            data: crate_data,
            contracts,
        });
    }

    // Reject data paths colliding with any crate source_root or contracts.lock.
    for (data_path, owner) in &claimed_data_owners {
        if source_roots_info.iter().any(|(_, sr, _)| sr == data_path)
            || seen_locks.contains_key(data_path)
        {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: owner.clone(),
                field: "data".to_string(),
                message: format!(
                    "data file '{}' collides with a crate source_root or contracts.lock",
                    data_path
                ),
            });
        }
    }

    // Reject overlapping files or nested/shared crate source directories.
    for i in 0..source_roots_info.len() {
        let (name_a, root_a, segs_a) = &source_roots_info[i];
        let parent_a = &segs_a[..segs_a.len().saturating_sub(1)];
        for (name_b, root_b, segs_b) in &source_roots_info[i + 1..] {
            let parent_b = &segs_b[..segs_b.len().saturating_sub(1)];
            if segs_a == segs_b
                || parent_a.starts_with(parent_b)
                || parent_b.starts_with(parent_a)
            {
                return Err(ShedError::OverlappingCrateRoots {
                    path: manifest_display.to_string(),
                    first_crate: name_a.clone(),
                    first_root: root_a.clone(),
                    second_crate: name_b.clone(),
                    second_root: root_b.clone(),
                });
            }
        }
    }

    // Validate all local deps exist.
    for krate in &crates {
        for dep in &krate.deps {
            if !seen_local_names.contains(dep) {
                return Err(ShedError::MissingLocalCrateDependency {
                    package_id: id.to_string(),
                    crate_name: krate.name.clone(),
                    dependency: dep.clone(),
                });
            }
        }
    }

    // Validate default_export references a public crate.
    if let Some(ref def_exp) = default_export {
        let target = crates.iter().find(|c| c.name == *def_exp);
        match target {
            Some(c) if c.export == CrateExportPolicy::Public => {}
            Some(_) => {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: "package".to_string(),
                    field: "default_export".to_string(),
                    message: format!(
                        "default_export '{}' must refer to a crate with export = \"public\"",
                        def_exp
                    ),
                });
            }
            None => {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: "package".to_string(),
                    field: "default_export".to_string(),
                    message: format!(
                        "default_export '{}' does not match any crate in [[crates]]",
                        def_exp
                    ),
                });
            }
        }
    }

    // Detect intra-package crate dependency cycles immediately.
    detect_local_crate_cycle(id, &crates)?;

    let primary = default_export
        .as_deref()
        .and_then(|d| crates.iter().find(|c| c.name == d))
        .or_else(|| {
            crates
                .iter()
                .filter(|c| c.export == CrateExportPolicy::Public)
                .min_by(|a, b| a.name.cmp(&b.name))
        })
        .or_else(|| crates.iter().min_by(|a, b| a.name.cmp(&b.name)))
        .expect("crates is non-empty")
        .clone();

    Ok(PackageManifest {
        schema,
        id: id.to_string(),
        crate_name: primary.crate_name,
        version,
        license: license.to_string(),
        kind: primary.kind,
        source_root: primary.source_root,
        bazel_target: primary.bazel_target,
        rattle_std: primary.rattle_std,
        exclude: exclude_set.into_iter().collect(),
        data: pkg_data,
        contracts: primary.contracts,
        dependencies,
        multi_crate: true,
        default_export,
        crates,
        rel_dir: segments_to_posix(pkg_dir_segments),
        abs_dir,
        manifest_rel_path: manifest_display.to_string(),
        expanded: None,
        legal_root: None,
    })
}

fn is_path_excluded(segs: &[String], excludes: &[Vec<String>]) -> bool {
    excludes.iter().any(|exc| segs.starts_with(exc.as_slice()))
}

fn detect_local_crate_cycle(package_id: &str, crates: &[CrateSpec]) -> Result<(), ShedError> {
    let by_name: BTreeMap<&str, &CrateSpec> =
        crates.iter().map(|c| (c.name.as_str(), c)).collect();
    let mut color: BTreeMap<&str, u8> = BTreeMap::new();
    let mut stack: Vec<&str> = Vec::new();

    for name in by_name.keys().copied() {
        if *color.get(name).unwrap_or(&0) == 0 {
            dfs_local_cycle(package_id, name, &by_name, &mut color, &mut stack)?;
        }
    }
    Ok(())
}

fn dfs_local_cycle<'a>(
    package_id: &str,
    node: &'a str,
    by_name: &BTreeMap<&'a str, &'a CrateSpec>,
    color: &mut BTreeMap<&'a str, u8>,
    stack: &mut Vec<&'a str>,
) -> Result<(), ShedError> {
    color.insert(node, 1);
    stack.push(node);

    if let Some(krate) = by_name.get(node) {
        for dep in &krate.deps {
            let dep_key = dep.as_str();
            match *color.get(dep_key).unwrap_or(&0) {
                0 => dfs_local_cycle(package_id, dep_key, by_name, color, stack)?,
                1 => {
                    let start = stack.iter().position(|x| *x == dep_key).unwrap_or(0);
                    let mut cycle: Vec<String> = stack[start..]
                        .iter()
                        .map(|n| format!("{}#{}", package_id, n))
                        .collect();
                    cycle.push(format!("{}#{}", package_id, dep_key));
                    return Err(ShedError::CrateCycleDetected { cycle });
                }
                _ => {}
            }
        }
    }

    stack.pop();
    color.insert(node, 2);
    Ok(())
}

fn parse_contracts(
    table: &toml::Table,
    pkg_abs_dir: &Path,
    manifest_display: &str,
) -> Result<ContractsSpec, ShedError> {
    reject_unknown_keys(
        table,
        &["lock", "status", "items"],
        manifest_display,
        "contracts",
    )?;

    let status_str = require_str(table, "status", manifest_display, "contracts")?;
    let status = ContractLockStatus::parse(status_str).ok_or_else(|| {
        ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "contracts".to_string(),
            field: "status".to_string(),
            message: format!(
                "unsupported contract status '{}' (expected one of: locked, candidate-unreviewed, none)",
                status_str
            ),
        }
    })?;

    let lock = match table.get("lock") {
        Some(v) => {
            let raw_lock = expect_str(v, "lock", manifest_display, "contracts")?;
            let lock_segs = normalize_relative_path(
                &[],
                raw_lock,
                manifest_display,
                "contracts.lock",
                "package",
                false,
            )?;
            check_symlink_containment(
                pkg_abs_dir,
                &lock_segs,
                manifest_display,
                "contracts.lock",
                raw_lock,
                "package",
            )?;
            Some(segments_to_posix(&lock_segs))
        }
        None => None,
    };

    if status == ContractLockStatus::Locked && lock.is_none() {
        return Err(ShedError::MissingField {
            path: manifest_display.to_string(),
            section: "contracts".to_string(),
            field: "lock".to_string(),
        });
    }

    let items = match table.get("items") {
        Some(v) => {
            let n = expect_int(v, "items", manifest_display, "contracts")?;
            if n < 0 {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: "contracts".to_string(),
                    field: "items".to_string(),
                    message: "items must be non-negative".to_string(),
                });
            }
            Some(n as u64)
        }
        None => None,
    };

    Ok(ContractsSpec {
        lock,
        status,
        items,
    })
}

fn parse_dependencies(
    table: &toml::Table,
    workspace_root: &Path,
    pkg_dir_segments: &[String],
    manifest_display: &str,
) -> Result<BTreeMap<String, DependencySpec>, ShedError> {
    let mut deps = BTreeMap::new();
    for (dep_id, val) in table {
        validate_package_id(dep_id, manifest_display)?;
        let section = format!("dependencies.{}", dep_id);
        let dep_table = expect_table(val, dep_id, manifest_display, "dependencies")?;
        reject_unknown_keys(
            dep_table,
            &["version", "source", "path", "registry", "exports"],
            manifest_display,
            &section,
        )?;

        let raw_version = require_str(dep_table, "version", manifest_display, &section)?;
        let version = Version::parse(raw_version, manifest_display)?;

        let source_kind = require_str(dep_table, "source", manifest_display, &section)?;
        let source = match source_kind {
            "workspace" => {
                if dep_table.contains_key("path") {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section,
                        field: "path".to_string(),
                        message: "path is not allowed when source = \"workspace\"".to_string(),
                    });
                }
                if dep_table.contains_key("registry") {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section,
                        field: "registry".to_string(),
                        message: "registry is not allowed when source = \"workspace\"".to_string(),
                    });
                }
                DependencySource::Workspace
            }
            "path" => {
                if dep_table.contains_key("registry") {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section: section.clone(),
                        field: "registry".to_string(),
                        message: "registry is not allowed when source = \"path\"".to_string(),
                    });
                }
                let raw_path = require_str(dep_table, "path", manifest_display, &section)?;
                let field_label = format!("{}.path", section);
                let norm_segs = normalize_relative_path(
                    pkg_dir_segments,
                    raw_path,
                    manifest_display,
                    &field_label,
                    "workspace",
                    false,
                )?;
                check_symlink_containment(
                    workspace_root,
                    &norm_segs,
                    manifest_display,
                    &field_label,
                    raw_path,
                    "workspace",
                )?;
                DependencySource::Path(segments_to_posix(&norm_segs))
            }
            "registry" => {
                if dep_table.contains_key("path") {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section: section.clone(),
                        field: "path".to_string(),
                        message: "path is not allowed when source = \"registry\"".to_string(),
                    });
                }
                let reg_id = require_str(dep_table, "registry", manifest_display, &section)?;
                if !is_valid_registry_id(reg_id) {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section,
                        field: "registry".to_string(),
                        message: format!("invalid registry identifier '{}'", reg_id),
                    });
                }
                DependencySource::Registry(reg_id.to_string())
            }
            other => {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section,
                    field: "source".to_string(),
                    message: format!(
                        "unsupported dependency source '{}' (expected one of: workspace, path, registry)",
                        other
                    ),
                });
            }
        };

        let exports = parse_dependency_exports(dep_table, manifest_display, &section)?;
        deps.insert(
            dep_id.clone(),
            DependencySpec {
                version,
                source,
                exports,
            },
        );
    }
    Ok(deps)
}

fn parse_dependency_exports(
    dep_table: &toml::Table,
    manifest_display: &str,
    section: &str,
) -> Result<Vec<String>, ShedError> {
    let Some(exp_val) = dep_table.get("exports") else {
        return Ok(Vec::new());
    };
    let arr = expect_array(exp_val, "exports", manifest_display, section)?;
    if arr.is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: "exports".to_string(),
            message: "exports must not be empty when specified".to_string(),
        });
    }
    let mut set = BTreeSet::new();
    for item in arr {
        let name = expect_str(item, "exports", manifest_display, section)?;
        validate_local_crate_name(name, manifest_display, section, "exports")?;
        if !set.insert(name.to_string()) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: section.to_string(),
                field: "exports".to_string(),
                message: format!("duplicate export '{}' in exports list", name),
            });
        }
    }
    Ok(set.into_iter().collect())
}

fn parse_external_crate_ref(
    raw: &str,
    manifest_display: &str,
    section: &str,
    field: &str,
) -> Result<ExternalCrateRef, ShedError> {
    if raw.is_empty() {
        return Err(ShedError::InvalidExportRef {
            path: manifest_display.to_string(),
            section: section.to_string(),
            value: raw.to_string(),
            reason: "external crate reference must not be empty",
        });
    }
    let (pkg_id, export) = match raw.split_once('#') {
        Some((pkg, exp)) => {
            if exp.contains('#') || exp.is_empty() {
                return Err(ShedError::InvalidExportRef {
                    path: manifest_display.to_string(),
                    section: section.to_string(),
                    value: raw.to_string(),
                    reason: "expected '<publisher>/<pkg>' or '<publisher>/<pkg>#<export_name>'",
                });
            }
            validate_local_crate_name(exp, manifest_display, section, field)?;
            (pkg, Some(exp.to_string()))
        }
        None => (raw, None),
    };
    validate_package_id(pkg_id, manifest_display)?;
    Ok(ExternalCrateRef {
        package_id: pkg_id.to_string(),
        export,
    })
}

pub fn validate_local_crate_name(
    raw: &str,
    manifest_display: &str,
    section: &str,
    field: &str,
) -> Result<(), ShedError> {
    if raw.is_empty() || raw.len() > 64 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!("local crate name '{}' must be 1..=64 characters", raw),
        });
    }
    let bytes = raw.as_bytes();
    if !matches!(bytes[0], b'a'..=b'z')
        || !bytes
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "local crate name '{}' must match [a-z][a-z0-9_-]*",
                raw
            ),
        });
    }
    Ok(())
}

fn parse_toolchain(
    table: &toml::Table,
    workspace_root: &Path,
    manifest_display: &str,
) -> Result<ToolchainConfig, ShedError> {
    reject_unknown_keys(
        table,
        &[
            "rattle_commit",
            "bazel_version",
            "module_bazel",
            "bazelversion_file",
        ],
        manifest_display,
        "toolchain",
    )?;

    let rattle_commit = require_str(table, "rattle_commit", manifest_display, "toolchain")?;
    if !is_valid_commit_sha(rattle_commit) {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "toolchain".to_string(),
            field: "rattle_commit".to_string(),
            message: format!(
                "expected exact 40-character lowercase hex commit SHA, found '{}'",
                rattle_commit
            ),
        });
    }

    let bazel_version = require_str(table, "bazel_version", manifest_display, "toolchain")?;
    if !is_valid_bazel_version(bazel_version) {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "toolchain".to_string(),
            field: "bazel_version".to_string(),
            message: format!("invalid exact Bazel version '{}'", bazel_version),
        });
    }

    let module_bazel = match table.get("module_bazel") {
        Some(v) => {
            let raw = expect_str(v, "module_bazel", manifest_display, "toolchain")?;
            let segs = normalize_relative_path(
                &[],
                raw,
                manifest_display,
                "toolchain.module_bazel",
                "workspace",
                false,
            )?;
            check_symlink_containment(
                workspace_root,
                &segs,
                manifest_display,
                "toolchain.module_bazel",
                raw,
                "workspace",
            )?;
            Some(segments_to_posix(&segs))
        }
        None => None,
    };

    let bazelversion_file = match table.get("bazelversion_file") {
        Some(v) => {
            let raw = expect_str(v, "bazelversion_file", manifest_display, "toolchain")?;
            let segs = normalize_relative_path(
                &[],
                raw,
                manifest_display,
                "toolchain.bazelversion_file",
                "workspace",
                false,
            )?;
            check_symlink_containment(
                workspace_root,
                &segs,
                manifest_display,
                "toolchain.bazelversion_file",
                raw,
                "workspace",
            )?;
            Some(segments_to_posix(&segs))
        }
        None => None,
    };

    Ok(ToolchainConfig {
        rattle_commit: rattle_commit.to_string(),
        bazel_version: bazel_version.to_string(),
        module_bazel,
        bazelversion_file,
    })
}

fn parse_policy(table: &toml::Table, manifest_display: &str) -> Result<TrustPolicy, ShedError> {
    reject_unknown_keys(
        table,
        &[
            "require_contract_locks",
            "allow_package_axioms",
            "allow_package_unproved_modules",
            "allowed_kinds",
        ],
        manifest_display,
        "policy",
    )?;

    let require_contract_locks =
        require_bool(table, "require_contract_locks", manifest_display, "policy")?;
    let allow_package_axioms = match table.get("allow_package_axioms") {
        Some(v) => expect_bool(v, "allow_package_axioms", manifest_display, "policy")?,
        None => false,
    };
    let allow_package_unproved_modules = match table.get("allow_package_unproved_modules") {
        Some(v) => expect_bool(
            v,
            "allow_package_unproved_modules",
            manifest_display,
            "policy",
        )?,
        None => false,
    };

    let kinds_arr = require_array(table, "allowed_kinds", manifest_display, "policy")?;
    if kinds_arr.is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "policy".to_string(),
            field: "allowed_kinds".to_string(),
            message: "allowed_kinds must not be empty".to_string(),
        });
    }
    let mut allowed_kinds = BTreeSet::new();
    for item in kinds_arr {
        let s = expect_str(item, "allowed_kinds", manifest_display, "policy")?;
        let kind = PackageKind::parse(s).ok_or_else(|| ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "policy".to_string(),
            field: "allowed_kinds".to_string(),
            message: format!("unsupported package kind '{}'", s),
        })?;
        allowed_kinds.insert(kind);
    }

    Ok(TrustPolicy {
        require_contract_locks,
        allow_package_axioms,
        allow_package_unproved_modules,
        allowed_kinds,
    })
}

fn parse_registries(
    table: &toml::Table,
    workspace_root: &Path,
    manifest_display: &str,
) -> Result<BTreeMap<String, RegistryConfig>, ShedError> {
    let mut registries = BTreeMap::new();
    for (key, val) in table {
        let section = format!("registries.{}", key);
        let reg_table = expect_table(val, key, manifest_display, "registries")?;
        reject_unknown_keys(reg_table, &["id", "path"], manifest_display, &section)?;

        let id = match reg_table.get("id") {
            Some(v) => expect_str(v, "id", manifest_display, &section)?,
            None => key.as_str(),
        };
        if !is_valid_registry_id(id) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section,
                field: "id".to_string(),
                message: format!("invalid registry identifier '{}'", id),
            });
        }
        let raw_path = require_str(reg_table, "path", manifest_display, &section)?;
        let field_label = format!("{}.path", section);
        let segs = normalize_relative_path(
            &[],
            raw_path,
            manifest_display,
            &field_label,
            "workspace",
            false,
        )?;
        check_symlink_containment(
            workspace_root,
            &segs,
            manifest_display,
            &field_label,
            raw_path,
            "workspace",
        )?;
        let posix = segments_to_posix(&segs);

        if registries.contains_key(id) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section,
                field: "id".to_string(),
                message: format!("duplicate logical registry id '{}'", id),
            });
        }

        registries.insert(
            id.to_string(),
            RegistryConfig {
                id: id.to_string(),
                path: posix,
            },
        );
    }
    Ok(registries)
}

pub fn validate_toolchain(
    ws: &LoadedWorkspace,
    expected_rattle: Option<&str>,
    expected_bazel: Option<&str>,
) -> Result<ToolchainReport, ShedError> {
    let mut module_bazel_checked = None;
    if let Some(ref rel_path) = ws.toolchain.module_bazel {
        let abs_path = ws.root_dir.join(rel_path);
        let content = fs::read_to_string(&abs_path).map_err(|e| ShedError::Io {
            path: rel_path.clone(),
            message: e.to_string(),
        })?;
        let pinned_commit = extract_rattle_commit_from_module_bazel(&content, rel_path)?;
        if pinned_commit != ws.toolchain.rattle_commit {
            return Err(ShedError::ToolchainMismatch {
                field: "rattle_commit",
                declared: ws.toolchain.rattle_commit.clone(),
                expected: pinned_commit,
                source: rel_path.clone(),
            });
        }
        module_bazel_checked = Some(rel_path.clone());
    }

    let mut bazelversion_checked = None;
    if let Some(ref rel_path) = ws.toolchain.bazelversion_file {
        let abs_path = ws.root_dir.join(rel_path);
        let content = fs::read_to_string(&abs_path).map_err(|e| ShedError::Io {
            path: rel_path.clone(),
            message: e.to_string(),
        })?;
        let pinned_ver = content.trim();
        if pinned_ver.is_empty() || !is_valid_bazel_version(pinned_ver) {
            return Err(ShedError::ToolchainInvalid {
                path: rel_path.clone(),
                message: format!("invalid Bazel version '{}'", pinned_ver),
            });
        }
        if pinned_ver != ws.toolchain.bazel_version {
            return Err(ShedError::ToolchainMismatch {
                field: "bazel_version",
                declared: ws.toolchain.bazel_version.clone(),
                expected: pinned_ver.to_string(),
                source: rel_path.clone(),
            });
        }
        bazelversion_checked = Some(rel_path.clone());
    }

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
        if ws.toolchain.rattle_commit != exp {
            return Err(ShedError::ToolchainMismatch {
                field: "rattle_commit",
                declared: ws.toolchain.rattle_commit.clone(),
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
        if ws.toolchain.bazel_version != exp {
            return Err(ShedError::ToolchainMismatch {
                field: "bazel_version",
                declared: ws.toolchain.bazel_version.clone(),
                expected: exp.to_string(),
                source: "--expected-bazel".to_string(),
            });
        }
        expected_bazel_checked = true;
    }

    Ok(ToolchainReport {
        rattle_commit: ws.toolchain.rattle_commit.clone(),
        bazel_version: ws.toolchain.bazel_version.clone(),
        module_bazel_checked,
        bazelversion_checked,
        expected_rattle_checked,
        expected_bazel_checked,
    })
}

/// Extract the exact pinned `commit` from `git_override(module_name = "rattle", ...)` in a
/// `MODULE.bazel` file, ignoring comments and string literals outside the call.
pub fn extract_rattle_commit_from_module_bazel(
    content: &str,
    display_path: &str,
) -> Result<String, ShedError> {
    module_pin(content, display_path, false)?.ok_or_else(|| ShedError::ToolchainInvalid {
        path: display_path.to_string(),
        message: "no git_override(module_name = \"rattle\", commit = ...) found".to_string(),
    })
}

fn module_pin(content: &str, display_path: &str, compact: bool) -> Result<Option<String>, ShedError> {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    let mut found_commits: Vec<String> = Vec::new();

    while i < bytes.len() {
        skip_ws_and_comments(bytes, &mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let _ = parse_starlark_string(bytes, &mut i).map_err(|msg| {
                ShedError::ToolchainInvalid {
                    path: display_path.to_string(),
                    message: msg,
                }
            })?;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let ident = &content[start..i];
            if compact && ident.ends_with("_override") && ident != "git_override" {
                return Err(ShedError::ToolchainInvalid {
                    path: display_path.to_string(),
                    message: "use a full manifest for non-Git module overrides".to_string(),
                });
            }
            if ident == "git_override" {
                skip_ws_and_comments(bytes, &mut i);
                if i < bytes.len() && bytes[i] == b'(' {
                    i += 1; // consume '('
                    let (module_name, commit) =
                        parse_git_override_args(content, bytes, &mut i, display_path)?;
                    if module_name.as_deref() == Some("rattle") {
                        let c = commit.ok_or_else(|| ShedError::ToolchainInvalid {
                            path: display_path.to_string(),
                            message: "git_override for module_name = \"rattle\" is missing commit"
                                .to_string(),
                        })?;
                        if !is_valid_commit_sha(&c) {
                            return Err(ShedError::ToolchainInvalid {
                                path: display_path.to_string(),
                                message: format!(
                                    "git_override for rattle has invalid commit SHA '{}'",
                                    c
                                ),
                            });
                        }
                        found_commits.push(c);
                    }
                }
            }
            continue;
        }
        i += 1;
    }

    match found_commits.len() {
        0 => Ok(None),
        1 => Ok(found_commits.pop()),
        _ => Err(ShedError::ToolchainInvalid {
            path: display_path.to_string(),
            message: "multiple git_override entries for module_name = \"rattle\" found".to_string(),
        }),
    }
}

fn parse_git_override_args(
    content: &str,
    bytes: &[u8],
    i: &mut usize,
    display_path: &str,
) -> Result<(Option<String>, Option<String>), ShedError> {
    let mut module_name = None;
    let mut commit = None;

    while *i < bytes.len() {
        skip_ws_and_comments(bytes, i);
        if *i >= bytes.len() {
            return Err(ShedError::ToolchainInvalid {
                path: display_path.to_string(),
                message: "unterminated git_override(...) call".to_string(),
            });
        }
        if bytes[*i] == b')' {
            *i += 1;
            return Ok((module_name, commit));
        }
        if bytes[*i] == b',' {
            *i += 1;
            continue;
        }
        if is_ident_start(bytes[*i]) {
            let start = *i;
            *i += 1;
            while *i < bytes.len() && is_ident_continue(bytes[*i]) {
                *i += 1;
            }
            let key = &content[start..*i];
            skip_ws_and_comments(bytes, i);
            if *i < bytes.len() && bytes[*i] == b'=' {
                *i += 1;
                skip_ws_and_comments(bytes, i);
                if *i < bytes.len() && (bytes[*i] == b'"' || bytes[*i] == b'\'') {
                    let val = parse_starlark_string(bytes, i).map_err(|msg| {
                        ShedError::ToolchainInvalid {
                            path: display_path.to_string(),
                            message: msg,
                        }
                    })?;
                    if key == "module_name" {
                        module_name = Some(val);
                    } else if key == "commit" {
                        commit = Some(val);
                    }
                    continue;
                }
            }
        }
        skip_balanced_arg_tail(bytes, i, display_path)?;
    }

    Err(ShedError::ToolchainInvalid {
        path: display_path.to_string(),
        message: "unterminated git_override(...) call".to_string(),
    })
}

fn skip_balanced_arg_tail(
    bytes: &[u8],
    i: &mut usize,
    display_path: &str,
) -> Result<(), ShedError> {
    let mut depth = 0usize;
    while *i < bytes.len() {
        skip_ws_and_comments(bytes, i);
        if *i >= bytes.len() {
            break;
        }
        match bytes[*i] {
            b'"' | b'\'' => {
                let _ = parse_starlark_string(bytes, i).map_err(|msg| {
                    ShedError::ToolchainInvalid {
                        path: display_path.to_string(),
                        message: msg,
                    }
                })?;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                *i += 1;
            }
            b')' => {
                if depth == 0 {
                    return Ok(());
                }
                depth -= 1;
                *i += 1;
            }
            b']' | b'}' => {
                if depth > 0 {
                    depth -= 1;
                }
                *i += 1;
            }
            b',' if depth == 0 => {
                return Ok(());
            }
            _ => {
                *i += 1;
            }
        }
    }
    Ok(())
}

fn skip_ws_and_comments(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() {
        if bytes[*i].is_ascii_whitespace() {
            *i += 1;
        } else if bytes[*i] == b'#' {
            while *i < bytes.len() && bytes[*i] != b'\n' {
                *i += 1;
            }
        } else {
            break;
        }
    }
}

fn parse_starlark_string(bytes: &[u8], i: &mut usize) -> Result<String, String> {
    let quote = bytes[*i];
    if *i + 2 < bytes.len() && bytes[*i + 1] == quote && bytes[*i + 2] == quote {
        *i += 3;
        let mut out = String::new();
        while *i < bytes.len() {
            if *i + 2 < bytes.len()
                && bytes[*i] == quote
                && bytes[*i + 1] == quote
                && bytes[*i + 2] == quote
            {
                *i += 3;
                return Ok(out);
            }
            if bytes[*i] == b'\\' && *i + 1 < bytes.len() {
                out.push(bytes[*i + 1] as char);
                *i += 2;
            } else {
                out.push(bytes[*i] as char);
                *i += 1;
            }
        }
        return Err("unterminated triple-quoted string in MODULE.bazel".to_string());
    }

    *i += 1;
    let mut out = String::new();
    while *i < bytes.len() {
        let b = bytes[*i];
        if b == quote {
            *i += 1;
            return Ok(out);
        }
        if b == b'\n' {
            return Err("unterminated string literal in MODULE.bazel".to_string());
        }
        if b == b'\\' && *i + 1 < bytes.len() {
            let escaped = bytes[*i + 1];
            match escaped {
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                other => out.push(other as char),
            }
            *i += 2;
        } else {
            out.push(b as char);
            *i += 1;
        }
    }
    Err("unterminated string literal in MODULE.bazel".to_string())
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn parse_toml_table(content: &str, manifest_display: &str) -> Result<toml::Table, ShedError> {
    content
        .parse::<toml::Table>()
        .map_err(|e| ShedError::TomlParse {
            path: manifest_display.to_string(),
            message: e.to_string(),
        })
}

fn validate_schema_version(table: &toml::Table, manifest_display: &str) -> Result<u64, ShedError> {
    let val = table.get("schema").ok_or_else(|| ShedError::MissingField {
        path: manifest_display.to_string(),
        section: "root".to_string(),
        field: "schema".to_string(),
    })?;
    let Some(n) = val.as_integer() else {
        return Err(ShedError::InvalidSchema {
            path: manifest_display.to_string(),
            found: val.type_str().to_string(),
        });
    };
    if n != 1 && n != 2 {
        return Err(ShedError::InvalidSchema {
            path: manifest_display.to_string(),
            found: n.to_string(),
        });
    }
    Ok(n as u64)
}

fn reject_unknown_keys(
    table: &toml::Table,
    allowed: &[&str],
    manifest_display: &str,
    section: &str,
) -> Result<(), ShedError> {
    for key in table.keys() {
        if !allowed.iter().any(|k| *k == key.as_str()) {
            return Err(ShedError::UnknownKey {
                path: manifest_display.to_string(),
                section: section.to_string(),
                key: key.clone(),
            });
        }
    }
    Ok(())
}

fn require_table<'a>(
    table: &'a toml::Table,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<&'a toml::Table, ShedError> {
    let val = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    expect_table(val, field, manifest_display, section)
}

fn expect_table<'a>(
    val: &'a toml::Value,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<&'a toml::Table, ShedError> {
    val.as_table().ok_or_else(|| ShedError::InvalidFieldType {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "table",
        found: val.type_str().to_string(),
    })
}

fn require_str<'a>(
    table: &'a toml::Table,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<&'a str, ShedError> {
    let val = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    expect_str(val, field, manifest_display, section)
}

fn expect_str<'a>(
    val: &'a toml::Value,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<&'a str, ShedError> {
    val.as_str().ok_or_else(|| ShedError::InvalidFieldType {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "string",
        found: val.type_str().to_string(),
    })
}

fn require_bool(
    table: &toml::Table,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<bool, ShedError> {
    let val = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    expect_bool(val, field, manifest_display, section)
}

fn expect_bool(
    val: &toml::Value,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<bool, ShedError> {
    val.as_bool().ok_or_else(|| ShedError::InvalidFieldType {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "boolean",
        found: val.type_str().to_string(),
    })
}

fn expect_int(
    val: &toml::Value,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<i64, ShedError> {
    val.as_integer().ok_or_else(|| ShedError::InvalidFieldType {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "integer",
        found: val.type_str().to_string(),
    })
}

fn require_array<'a>(
    table: &'a toml::Table,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<&'a Vec<toml::Value>, ShedError> {
    let val = table.get(field).ok_or_else(|| ShedError::MissingField {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
    })?;
    expect_array(val, field, manifest_display, section)
}

fn expect_array<'a>(
    val: &'a toml::Value,
    field: &str,
    manifest_display: &str,
    section: &str,
) -> Result<&'a Vec<toml::Value>, ShedError> {
    val.as_array().ok_or_else(|| ShedError::InvalidFieldType {
        path: manifest_display.to_string(),
        section: section.to_string(),
        field: field.to_string(),
        expected: "array",
        found: val.type_str().to_string(),
    })
}

pub fn validate_package_id(raw: &str, manifest_display: &str) -> Result<(), ShedError> {
    let parts: Vec<&str> = raw.split('/').collect();
    if parts.len() != 2 {
        return Err(ShedError::InvalidPackageId {
            path: manifest_display.to_string(),
            value: raw.to_string(),
            reason: "must be publisher-scoped as '<publisher>/<name>'",
        });
    }
    for segment in parts {
        if segment.is_empty() || segment.len() > 64 {
            return Err(ShedError::InvalidPackageId {
                path: manifest_display.to_string(),
                value: raw.to_string(),
                reason: "publisher and package name segments must be 1..=64 characters",
            });
        }
        let bytes = segment.as_bytes();
        if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
            return Err(ShedError::InvalidPackageId {
                path: manifest_display.to_string(),
                value: raw.to_string(),
                reason: "segments must start with lowercase ASCII letter or digit",
            });
        }
        if !bytes
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
        {
            return Err(ShedError::InvalidPackageId {
                path: manifest_display.to_string(),
                value: raw.to_string(),
                reason: "segments may contain only lowercase ASCII letters, digits, '-' or '_'",
            });
        }
    }
    Ok(())
}

pub fn validate_crate_name(raw: &str, manifest_display: &str) -> Result<(), ShedError> {
    if raw.is_empty() || raw.len() > 64 {
        return Err(ShedError::InvalidCrateName {
            path: manifest_display.to_string(),
            value: raw.to_string(),
            reason: "crate_name must be 1..=64 characters",
        });
    }
    let bytes = raw.as_bytes();
    if !matches!(bytes[0], b'a'..=b'z') {
        return Err(ShedError::InvalidCrateName {
            path: manifest_display.to_string(),
            value: raw.to_string(),
            reason: "crate_name must start with a lowercase ASCII letter",
        });
    }
    if !bytes
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
    {
        return Err(ShedError::InvalidCrateName {
            path: manifest_display.to_string(),
            value: raw.to_string(),
            reason: "crate_name may contain only lowercase ASCII letters, digits, or '_'",
        });
    }
    Ok(())
}

pub(crate) fn parse_archived_package_manifest(
    content: &str,
    manifest_display: &str,
) -> Result<PackageManifest, ShedError> {
    let table = parse_toml_table(content, manifest_display)?;
    reject_unknown_keys(
        &table,
        &["schema", "package", "crates", "contracts", "dependencies"],
        manifest_display,
        "root",
    )?;
    let schema = validate_schema_version(&table, manifest_display)?;
    if table.contains_key("crates") && schema != 2 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "root".to_string(),
            field: "crates".to_string(),
            message: "[[crates]] requires schema = 2".to_string(),
        });
    }
    if table.contains_key("crates") {
        return parse_archived_multi_crate_manifest(schema, &table, manifest_display);
    }

    let pkg_table = require_table(&table, "package", manifest_display, "root")?;
    reject_unknown_keys(
        pkg_table,
        &[
            "id",
            "crate_name",
            "version",
            "license",
            "kind",
            "source_root",
            "bazel_target",
            "rattle_std",
            "exclude",
            "data",
        ],
        manifest_display,
        "package",
    )?;
    if pkg_table.contains_key("data") && schema != 2 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "package".to_string(),
            field: "data".to_string(),
            message: "package.data requires schema = 2".to_string(),
        });
    }

    let id = require_str(pkg_table, "id", manifest_display, "package")?;
    validate_package_id(id, manifest_display)?;

    let crate_name = require_str(pkg_table, "crate_name", manifest_display, "package")?;
    validate_crate_name(crate_name, manifest_display)?;

    let raw_version = require_str(pkg_table, "version", manifest_display, "package")?;
    let version = Version::parse(raw_version, manifest_display)?;

    let license = require_str(pkg_table, "license", manifest_display, "package")?;
    if license.trim().is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "package".to_string(),
            field: "license".to_string(),
            message: "license must not be empty".to_string(),
        });
    }

    let kind_str = require_str(pkg_table, "kind", manifest_display, "package")?;
    let kind = PackageKind::parse(kind_str).ok_or_else(|| ShedError::InvalidFieldValue {
        path: manifest_display.to_string(),
        section: "package".to_string(),
        field: "kind".to_string(),
        message: format!(
            "unsupported package kind '{}' (expected one of: pure-rattle, rattle-binary, rust-dialect, foreign-ffi)",
            kind_str
        ),
    })?;

    let raw_source_root = require_str(pkg_table, "source_root", manifest_display, "package")?;
    let source_segs = normalize_relative_path(
        &[],
        raw_source_root,
        manifest_display,
        "package.source_root",
        "package",
        false,
    )?;
    let source_root = segments_to_posix(&source_segs);

    let bazel_target = require_str(pkg_table, "bazel_target", manifest_display, "package")?;
    validate_bazel_target(bazel_target, crate_name, manifest_display)?;

    let rattle_std = match pkg_table.get("rattle_std") {
        Some(v) => expect_bool(v, "rattle_std", manifest_display, "package")?,
        None => true,
    };

    let mut exclude_set = BTreeSet::new();
    let mut exclude_segs_list: Vec<Vec<String>> = Vec::new();
    if let Some(exc_val) = pkg_table.get("exclude") {
        let exc_arr = expect_array(exc_val, "exclude", manifest_display, "package")?;
        for item in exc_arr {
            let raw_exc = expect_str(item, "exclude", manifest_display, "package")?;
            let exc_segs = normalize_relative_path(
                &[],
                raw_exc,
                manifest_display,
                "package.exclude",
                "package",
                false,
            )?;
            exclude_set.insert(segments_to_posix(&exc_segs));
            exclude_segs_list.push(exc_segs);
        }
    }

    let data = parse_data_list(
        pkg_table.get("data"),
        id,
        None,
        &exclude_segs_list,
        manifest_display,
        "package",
    )?;

    let contracts = match table.get("contracts") {
        Some(v) => {
            let ct_table = expect_table(v, "contracts", manifest_display, "root")?;
            Some(parse_archived_contracts(ct_table, manifest_display)?)
        }
        None => None,
    };

    for d in &data {
        if d == &source_root || contracts.as_ref().and_then(|c| c.lock.as_deref()) == Some(d.as_str()) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: "package".to_string(),
                field: "data".to_string(),
                message: format!(
                    "data file '{}' collides with package source_root or contracts.lock",
                    d
                ),
            });
        }
    }

    let dependencies = parse_archived_dependencies(&table, manifest_display)?;

    let single_export = if kind == PackageKind::RattleBinary {
        CrateExportPolicy::Private
    } else {
        CrateExportPolicy::Public
    };
    let single_external_deps = synthesize_single_crate_external_deps(&dependencies);
    let single_crate = CrateSpec {
        name: crate_name.to_string(),
        crate_name: crate_name.to_string(),
        export: single_export,
        kind,
        source_root: source_root.clone(),
        bazel_target: bazel_target.to_string(),
        rattle_std,
        const_eval: false,
        deps: Vec::new(),
        external_deps: single_external_deps,
        data: Vec::new(),
        contracts: contracts.clone(),
    };

    Ok(PackageManifest {
        schema,
        id: id.to_string(),
        crate_name: crate_name.to_string(),
        version,
        license: license.to_string(),
        kind,
        source_root,
        bazel_target: bazel_target.to_string(),
        rattle_std,
        exclude: exclude_set.into_iter().collect(),
        data,
        contracts,
        dependencies,
        multi_crate: false,
        default_export: None,
        crates: vec![single_crate],
        rel_dir: String::new(),
        abs_dir: PathBuf::new(),
        manifest_rel_path: manifest_display.to_string(),
        expanded: None,
        legal_root: None,
    })
}

fn parse_archived_multi_crate_manifest(
    schema: u64,
    table: &toml::Table,
    manifest_display: &str,
) -> Result<PackageManifest, ShedError> {
    if table.contains_key("contracts") {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "root".to_string(),
            field: "contracts".to_string(),
            message: "top-level [contracts] is not allowed when [[crates]] is present; declare [crates.contracts] per crate".to_string(),
        });
    }

    let pkg_table = require_table(table, "package", manifest_display, "root")?;
    for forbidden in ["crate_name", "kind", "source_root", "bazel_target", "rattle_std"] {
        if pkg_table.contains_key(forbidden) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: "package".to_string(),
                field: forbidden.to_string(),
                message: format!(
                    "package.{} is not allowed when [[crates]] is present; declare it on each [[crates]] entry",
                    forbidden
                ),
            });
        }
    }
    reject_unknown_keys(
        pkg_table,
        &["id", "version", "license", "exclude", "default_export", "data"],
        manifest_display,
        "package",
    )?;

    let id = require_str(pkg_table, "id", manifest_display, "package")?;
    validate_package_id(id, manifest_display)?;

    let raw_version = require_str(pkg_table, "version", manifest_display, "package")?;
    let version = Version::parse(raw_version, manifest_display)?;

    let license = require_str(pkg_table, "license", manifest_display, "package")?;
    if license.trim().is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "package".to_string(),
            field: "license".to_string(),
            message: "license must not be empty".to_string(),
        });
    }

    let default_export = match pkg_table.get("default_export") {
        Some(v) => {
            let s = expect_str(v, "default_export", manifest_display, "package")?;
            validate_local_crate_name(s, manifest_display, "package", "default_export")?;
            Some(s.to_string())
        }
        None => None,
    };

    let mut exclude_set = BTreeSet::new();
    let mut exclude_segs_list: Vec<Vec<String>> = Vec::new();
    if let Some(exc_val) = pkg_table.get("exclude") {
        let exc_arr = expect_array(exc_val, "exclude", manifest_display, "package")?;
        for item in exc_arr {
            let raw_exc = expect_str(item, "exclude", manifest_display, "package")?;
            let exc_segs = normalize_relative_path(
                &[],
                raw_exc,
                manifest_display,
                "package.exclude",
                "package",
                false,
            )?;
            exclude_set.insert(segments_to_posix(&exc_segs));
            exclude_segs_list.push(exc_segs);
        }
    }

    let pkg_data = parse_data_list(
        pkg_table.get("data"),
        id,
        None,
        &exclude_segs_list,
        manifest_display,
        "package",
    )?;
    let mut claimed_data_owners: BTreeMap<String, String> = BTreeMap::new();
    for d in &pkg_data {
        claimed_data_owners.insert(d.clone(), "package".to_string());
    }

    let dependencies = parse_archived_dependencies(table, manifest_display)?;

    let crates_arr = require_array(table, "crates", manifest_display, "root")?;
    if crates_arr.is_empty() {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "root".to_string(),
            field: "crates".to_string(),
            message: "[[crates]] must contain at least one crate entry".to_string(),
        });
    }

    let mut crates = Vec::with_capacity(crates_arr.len());
    let mut seen_local_names: BTreeSet<String> = BTreeSet::new();
    let mut seen_crate_names: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_targets: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_locks: BTreeMap<String, String> = BTreeMap::new();
    let mut source_roots_info: Vec<(String, String, Vec<String>)> = Vec::new();

    for (idx, item) in crates_arr.iter().enumerate() {
        let section = format!("crates[{}]", idx);
        let ct_table = expect_table(item, &section, manifest_display, "root")?;
        reject_unknown_keys(
            ct_table,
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
                "contracts",
            ],
            manifest_display,
            &section,
        )?;

        let name = require_str(ct_table, "name", manifest_display, &section)?;
        validate_local_crate_name(name, manifest_display, &section, "name")?;
        if !seen_local_names.insert(name.to_string()) {
            return Err(ShedError::DuplicateLocalCrateName {
                path: manifest_display.to_string(),
                name: name.to_string(),
            });
        }

        let crate_name = require_str(ct_table, "crate_name", manifest_display, &section)?;
        validate_crate_name(crate_name, manifest_display)?;
        if let Some(first_local) = seen_crate_names.get(crate_name) {
            return Err(ShedError::DuplicateCrateName {
                crate_name: crate_name.to_string(),
                first_id: format!("{}#{}", id, first_local),
                second_id: format!("{}#{}", id, name),
            });
        }
        seen_crate_names.insert(crate_name.to_string(), name.to_string());

        let export = match ct_table.get("export") {
            Some(v) => {
                let s = expect_str(v, "export", manifest_display, &section)?;
                CrateExportPolicy::parse(s).ok_or_else(|| ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: section.clone(),
                    field: "export".to_string(),
                    message: format!(
                        "unsupported export policy '{}' (expected 'public' or 'private')",
                        s
                    ),
                })?
            }
            None => CrateExportPolicy::Private,
        };

        let kind_str = require_str(ct_table, "kind", manifest_display, &section)?;
        let kind = PackageKind::parse(kind_str).ok_or_else(|| ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.clone(),
            field: "kind".to_string(),
            message: format!("unsupported crate kind '{}'", kind_str),
        })?;
        if kind == PackageKind::RattleBinary && export == CrateExportPolicy::Public {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: section.clone(),
                field: "export".to_string(),
                message: format!(
                    "rattle-binary crate '{}' cannot have export = \"public\"",
                    name
                ),
            });
        }

        let raw_source_root = require_str(ct_table, "source_root", manifest_display, &section)?;
        let field_label = format!("{}.source_root", section);
        let source_segs = normalize_relative_path(
            &[],
            raw_source_root,
            manifest_display,
            &field_label,
            "package",
            false,
        )?;
        let source_root = segments_to_posix(&source_segs);
        if is_path_excluded(&source_segs, &exclude_segs_list) {
            return Err(ShedError::ExcludedRequiredFile {
                package_id: id.to_string(),
                field: "source_root",
                path: source_root,
            });
        }
        source_roots_info.push((name.to_string(), source_root.clone(), source_segs));

        let bazel_target = require_str(ct_table, "bazel_target", manifest_display, &section)?;
        validate_bazel_target(bazel_target, crate_name, manifest_display)?;
        if let Some(first_local) = seen_targets.get(bazel_target) {
            return Err(ShedError::DuplicateCrateTarget {
                path: manifest_display.to_string(),
                first_crate: first_local.clone(),
                second_crate: name.to_string(),
                target: bazel_target.to_string(),
            });
        }
        seen_targets.insert(bazel_target.to_string(), name.to_string());

        let rattle_std = match ct_table.get("rattle_std") {
            Some(v) => expect_bool(v, "rattle_std", manifest_display, &section)?,
            None => true,
        };
        let const_eval = match ct_table.get("const_eval") {
            Some(v) => expect_bool(v, "const_eval", manifest_display, &section)?,
            None => false,
        };

        let mut local_deps_set = BTreeSet::new();
        if let Some(deps_val) = ct_table.get("deps") {
            let deps_arr = expect_array(deps_val, "deps", manifest_display, &section)?;
            for d in deps_arr {
                let d_name = expect_str(d, "deps", manifest_display, &section)?;
                validate_local_crate_name(d_name, manifest_display, &section, "deps")?;
                if d_name == name {
                    return Err(ShedError::CrateCycleDetected {
                        cycle: vec![format!("{}#{}", id, name), format!("{}#{}", id, name)],
                    });
                }
                if !local_deps_set.insert(d_name.to_string()) {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section: section.clone(),
                        field: "deps".to_string(),
                        message: format!("duplicate local crate dependency '{}'", d_name),
                    });
                }
            }
        }

        let mut ext_deps_set = BTreeSet::new();
        if let Some(ext_val) = ct_table.get("external_deps") {
            let ext_arr = expect_array(ext_val, "external_deps", manifest_display, &section)?;
            for e in ext_arr {
                let raw_ref = expect_str(e, "external_deps", manifest_display, &section)?;
                let parsed_ref =
                    parse_external_crate_ref(raw_ref, manifest_display, &section, "external_deps")?;
                if !dependencies.contains_key(&parsed_ref.package_id) {
                    return Err(ShedError::UndeclaredExternalDependency {
                        package_id: id.to_string(),
                        crate_name: name.to_string(),
                        external_package: parsed_ref.package_id,
                    });
                }
                if !ext_deps_set.insert(parsed_ref.clone()) {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section: section.clone(),
                        field: "external_deps".to_string(),
                        message: format!("duplicate external crate dependency '{}'", parsed_ref),
                    });
                }
            }
        }

        let crate_data = parse_data_list(
            ct_table.get("data"),
            id,
            None,
            &exclude_segs_list,
            manifest_display,
            &section,
        )?;
        for d in &crate_data {
            if let Some(prev_owner) = claimed_data_owners.insert(d.clone(), format!("crate '{}'", name)) {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: section.clone(),
                    field: "data".to_string(),
                    message: format!(
                        "duplicate or conflicting data file '{}' (already declared by {})",
                        d, prev_owner
                    ),
                });
            }
        }

        let contracts = match ct_table.get("contracts") {
            Some(v) => {
                let sub = expect_table(v, "contracts", manifest_display, &section)?;
                let parsed = parse_archived_contracts(sub, manifest_display)?;
                if let Some(ref lock_rel) = parsed.lock {
                    let lock_segs: Vec<String> =
                        lock_rel.split('/').map(|s| s.to_string()).collect();
                    if is_path_excluded(&lock_segs, &exclude_segs_list) {
                        return Err(ShedError::ExcludedRequiredFile {
                            package_id: id.to_string(),
                            field: "contracts.lock",
                            path: lock_rel.clone(),
                        });
                    }
                    if let Some(prev_crate) = seen_locks.get(lock_rel) {
                        return Err(ShedError::InvalidFieldValue {
                            path: manifest_display.to_string(),
                            section: section.clone(),
                            field: "contracts.lock".to_string(),
                            message: format!(
                                "contract lock '{}' cannot be shared between crate '{}' and crate '{}'",
                                lock_rel, prev_crate, name
                            ),
                        });
                    }
                    seen_locks.insert(lock_rel.clone(), name.to_string());
                }
                Some(parsed)
            }
            None => None,
        };

        crates.push(CrateSpec {
            name: name.to_string(),
            crate_name: crate_name.to_string(),
            export,
            kind,
            source_root,
            bazel_target: bazel_target.to_string(),
            rattle_std,
            const_eval,
            deps: local_deps_set.into_iter().collect(),
            external_deps: ext_deps_set.into_iter().collect(),
            data: crate_data,
            contracts,
        });
    }

    for (data_path, owner) in &claimed_data_owners {
        if source_roots_info.iter().any(|(_, sr, _)| sr == data_path)
            || seen_locks.contains_key(data_path)
        {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: owner.clone(),
                field: "data".to_string(),
                message: format!(
                    "data file '{}' collides with a crate source_root or contracts.lock",
                    data_path
                ),
            });
        }
    }

    for i in 0..source_roots_info.len() {
        let (name_a, root_a, segs_a) = &source_roots_info[i];
        let parent_a = &segs_a[..segs_a.len().saturating_sub(1)];
        for (name_b, root_b, segs_b) in &source_roots_info[i + 1..] {
            let parent_b = &segs_b[..segs_b.len().saturating_sub(1)];
            if segs_a == segs_b
                || parent_a.starts_with(parent_b)
                || parent_b.starts_with(parent_a)
            {
                return Err(ShedError::OverlappingCrateRoots {
                    path: manifest_display.to_string(),
                    first_crate: name_a.clone(),
                    first_root: root_a.clone(),
                    second_crate: name_b.clone(),
                    second_root: root_b.clone(),
                });
            }
        }
    }

    for krate in &crates {
        for dep in &krate.deps {
            if !seen_local_names.contains(dep) {
                return Err(ShedError::MissingLocalCrateDependency {
                    package_id: id.to_string(),
                    crate_name: krate.name.clone(),
                    dependency: dep.clone(),
                });
            }
        }
    }

    if let Some(ref def_exp) = default_export {
        match crates.iter().find(|c| c.name == *def_exp) {
            Some(c) if c.export == CrateExportPolicy::Public => {}
            Some(_) => {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: "package".to_string(),
                    field: "default_export".to_string(),
                    message: format!(
                        "default_export '{}' must refer to a crate with export = \"public\"",
                        def_exp
                    ),
                });
            }
            None => {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: "package".to_string(),
                    field: "default_export".to_string(),
                    message: format!(
                        "default_export '{}' does not match any crate in [[crates]]",
                        def_exp
                    ),
                });
            }
        }
    }

    detect_local_crate_cycle(id, &crates)?;

    let primary = default_export
        .as_deref()
        .and_then(|d| crates.iter().find(|c| c.name == d))
        .or_else(|| {
            crates
                .iter()
                .filter(|c| c.export == CrateExportPolicy::Public)
                .min_by(|a, b| a.name.cmp(&b.name))
        })
        .or_else(|| crates.iter().min_by(|a, b| a.name.cmp(&b.name)))
        .expect("crates is non-empty")
        .clone();

    Ok(PackageManifest {
        schema,
        id: id.to_string(),
        crate_name: primary.crate_name,
        version,
        license: license.to_string(),
        kind: primary.kind,
        source_root: primary.source_root,
        bazel_target: primary.bazel_target,
        rattle_std: primary.rattle_std,
        exclude: exclude_set.into_iter().collect(),
        data: pkg_data,
        contracts: primary.contracts,
        dependencies,
        multi_crate: true,
        default_export,
        crates,
        rel_dir: String::new(),
        abs_dir: PathBuf::new(),
        manifest_rel_path: manifest_display.to_string(),
        expanded: None,
        legal_root: None,
    })
}

fn parse_archived_contracts(
    ct_table: &toml::Table,
    manifest_display: &str,
) -> Result<ContractsSpec, ShedError> {
    reject_unknown_keys(
        ct_table,
        &["lock", "status", "items"],
        manifest_display,
        "contracts",
    )?;
    let status_str = require_str(ct_table, "status", manifest_display, "contracts")?;
    let status = ContractLockStatus::parse(status_str).ok_or_else(|| {
        ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: "contracts".to_string(),
            field: "status".to_string(),
            message: format!("unsupported contract status '{}'", status_str),
        }
    })?;
    let lock = match ct_table.get("lock") {
        Some(lv) => {
            let raw_lock = expect_str(lv, "lock", manifest_display, "contracts")?;
            let lock_segs = normalize_relative_path(
                &[],
                raw_lock,
                manifest_display,
                "contracts.lock",
                "package",
                false,
            )?;
            Some(segments_to_posix(&lock_segs))
        }
        None => None,
    };
    if status == ContractLockStatus::Locked && lock.is_none() {
        return Err(ShedError::MissingField {
            path: manifest_display.to_string(),
            section: "contracts".to_string(),
            field: "lock".to_string(),
        });
    }
    let items = match ct_table.get("items") {
        Some(iv) => {
            let n = expect_int(iv, "items", manifest_display, "contracts")?;
            if n < 0 {
                return Err(ShedError::InvalidFieldValue {
                    path: manifest_display.to_string(),
                    section: "contracts".to_string(),
                    field: "items".to_string(),
                    message: "items must be non-negative".to_string(),
                });
            }
            Some(n as u64)
        }
        None => None,
    };
    Ok(ContractsSpec {
        lock,
        status,
        items,
    })
}

fn parse_archived_dependencies(
    table: &toml::Table,
    manifest_display: &str,
) -> Result<BTreeMap<String, DependencySpec>, ShedError> {
    let mut dependencies = BTreeMap::new();
    if let Some(v) = table.get("dependencies") {
        let deps_table = expect_table(v, "dependencies", manifest_display, "root")?;
        for (dep_id, dv) in deps_table {
            validate_package_id(dep_id, manifest_display)?;
            let section = format!("dependencies.{}", dep_id);
            let dep_table = expect_table(dv, dep_id, manifest_display, "dependencies")?;
            reject_unknown_keys(
                dep_table,
                &["version", "source", "path", "registry", "exports"],
                manifest_display,
                &section,
            )?;
            let raw_dep_ver = require_str(dep_table, "version", manifest_display, &section)?;
            let dep_ver = Version::parse(raw_dep_ver, manifest_display)?;
            let source_kind = require_str(dep_table, "source", manifest_display, &section)?;
            let source = match source_kind {
                "workspace" => {
                    if dep_table.contains_key("path") || dep_table.contains_key("registry") {
                        return Err(ShedError::InvalidFieldValue {
                            path: manifest_display.to_string(),
                            section,
                            field: "source".to_string(),
                            message: "workspace dependency cannot specify path or registry"
                                .to_string(),
                        });
                    }
                    DependencySource::Workspace
                }
                "path" => {
                    if dep_table.contains_key("registry") {
                        return Err(ShedError::InvalidFieldValue {
                            path: manifest_display.to_string(),
                            section,
                            field: "registry".to_string(),
                            message: "registry is not allowed when source = \"path\"".to_string(),
                        });
                    }
                    let raw_path = require_str(dep_table, "path", manifest_display, &section)?;
                    if raw_path.trim().is_empty()
                        || raw_path.contains('\0')
                        || raw_path.contains('\\')
                        || raw_path.starts_with('/')
                    {
                        return Err(ShedError::PathEscapesBoundary {
                            path: manifest_display.to_string(),
                            field: format!("{}.path", section),
                            value: raw_path.to_string(),
                            boundary: "workspace",
                        });
                    }
                    DependencySource::Path(raw_path.to_string())
                }
                "registry" => {
                    if dep_table.contains_key("path") {
                        return Err(ShedError::InvalidFieldValue {
                            path: manifest_display.to_string(),
                            section,
                            field: "path".to_string(),
                            message: "path is not allowed when source = \"registry\"".to_string(),
                        });
                    }
                    let reg_id = require_str(dep_table, "registry", manifest_display, &section)?;
                    if !is_valid_registry_id(reg_id) {
                        return Err(ShedError::InvalidFieldValue {
                            path: manifest_display.to_string(),
                            section,
                            field: "registry".to_string(),
                            message: format!("invalid registry identifier '{}'", reg_id),
                        });
                    }
                    DependencySource::Registry(reg_id.to_string())
                }
                other => {
                    return Err(ShedError::InvalidFieldValue {
                        path: manifest_display.to_string(),
                        section,
                        field: "source".to_string(),
                        message: format!("unsupported dependency source '{}'", other),
                    });
                }
            };
            let exports = parse_dependency_exports(dep_table, manifest_display, &section)?;
            dependencies.insert(
                dep_id.clone(),
                DependencySpec {
                    version: dep_ver,
                    source,
                    exports,
                },
            );
        }
    }
    Ok(dependencies)
}

pub(crate) fn validate_bazel_target(
    raw: &str,
    crate_name: &str,
    manifest_display: &str,
) -> Result<(), ShedError> {
    let Some(rest) = raw.strip_prefix("//") else {
        return Err(ShedError::InvalidBazelTarget {
            path: manifest_display.to_string(),
            value: raw.to_string(),
        });
    };
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 2 {
        return Err(ShedError::InvalidBazelTarget {
            path: manifest_display.to_string(),
            value: raw.to_string(),
        });
    }
    let pkg_part = parts[0];
    let target_part = parts[1];

    if !pkg_part.is_empty() {
        for seg in pkg_part.split('/') {
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || !seg
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
            {
                return Err(ShedError::InvalidBazelTarget {
                    path: manifest_display.to_string(),
                    value: raw.to_string(),
                });
            }
        }
    }

    if target_part.is_empty()
        || target_part != crate_name
        || !target_part
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'))
    {
        return Err(ShedError::InvalidBazelTarget {
            path: manifest_display.to_string(),
            value: raw.to_string(),
        });
    }

    Ok(())
}

pub fn is_valid_commit_sha(raw: &str) -> bool {
    raw.len() == 40
        && raw
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_valid_bazel_version(raw: &str) -> bool {
    !raw.is_empty()
        && raw
            .bytes()
            .next()
            .map(|b| b.is_ascii_digit())
            .unwrap_or(false)
        && raw.bytes().all(|b| {
            matches!(
                b,
                b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'.' | b'_' | b'+' | b'-'
            )
        })
}

const FORBIDDEN_DATA_FILENAMES: &[&str] = &[
    "build",
    "build.bazel",
    "workspace",
    "workspace.bazel",
    "module.bazel",
    "shed.toml",
    "contracts.lock",
];

const FORBIDDEN_DATA_EXTENSIONS: &[&str] = &[
    ".rs", ".rt", ".antt", ".c", ".cc", ".cpp", ".cxx", ".h", ".hh", ".hpp", ".hxx", ".sh", ".bash",
    ".py", ".pyw", ".bzl", ".so", ".a", ".o", ".lo", ".la", ".dll", ".dylib", ".exe", ".wasm",
    ".js", ".mjs", ".ts", ".pl", ".rb",
];

const ALLOWED_STATIC_DATA_EXTENSIONS: &[&str] = &[
    ".txt", ".dat", ".bin", ".json", ".csv", ".tsv", ".toml",
];

/// Validate a single declared relative static data file path. Rejects escapes, quotes, control
/// characters, build/manifest/lock/legal names, executable/native/script/source extensions, and
/// non-allowlisted file types.
pub(crate) fn validate_data_file_path(
    raw: &str,
    manifest_display: &str,
    section: &str,
    field: &str,
) -> Result<Vec<String>, ShedError> {
    if raw.contains('\0')
        || raw.contains('"')
        || raw.contains('\'')
        || raw.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "data path '{}' must not contain quotes or control characters",
                raw
            ),
        });
    }
    let segs = normalize_relative_path(&[], raw, manifest_display, field, "package", false)?;
    let norm = segments_to_posix(&segs);
    if norm != raw {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "data path '{}' must be in canonical relative POSIX form '{}'",
                raw, norm
            ),
        });
    }
    if segs.len() < 2 {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "data path '{}' must live inside a dedicated subdirectory (e.g. 'data/...' or 'tables/...'), not at the package root",
                norm
            ),
        });
    }
    if segs[..segs.len() - 1]
        .iter()
        .any(|s| matches!(s.as_str(), "src" | "specs" | "lemmas" | "proofs"))
    {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "data path '{}' must not live inside reserved source/spec/lemma/proof directories ('src/', 'specs/', 'lemmas/', 'proofs/')",
                norm
            ),
        });
    }
    let base = segs.last().map(String::as_str).unwrap_or("");
    let lower_base = base.to_ascii_lowercase();
    if FORBIDDEN_DATA_FILENAMES.contains(&lower_base.as_str()) {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "forbidden manifest, lock, or build file '{}' cannot be declared as data",
                norm
            ),
        });
    }
    if segs.len() == 1 && crate::pack::legal::is_legal_file(base) {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "license/notice file '{}' is managed separately and cannot be declared as data",
                norm
            ),
        });
    }
    if FORBIDDEN_DATA_EXTENSIONS
        .iter()
        .any(|ext| lower_base.ends_with(ext))
    {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "forbidden executable, native code, script, build, or source file '{}' cannot be declared as data",
                norm
            ),
        });
    }
    if !ALLOWED_STATIC_DATA_EXTENSIONS
        .iter()
        .any(|ext| lower_base.ends_with(ext))
    {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: section.to_string(),
            field: field.to_string(),
            message: format!(
                "unsupported data file extension for '{}' (allowed static data extensions: {})",
                norm,
                ALLOWED_STATIC_DATA_EXTENSIONS.join(", ")
            ),
        });
    }
    Ok(segs)
}

fn parse_data_list(
    val_opt: Option<&toml::Value>,
    pkg_id: &str,
    pkg_abs_dir: Option<&Path>,
    exclude_segs_list: &[Vec<String>],
    manifest_display: &str,
    section: &str,
) -> Result<Vec<String>, ShedError> {
    let Some(val) = val_opt else {
        return Ok(Vec::new());
    };
    let arr = expect_array(val, "data", manifest_display, section)?;
    let field_label = format!("{}.data", section);
    let mut out = BTreeSet::new();
    for item in arr {
        let raw = expect_str(item, "data", manifest_display, section)?;
        let segs = validate_data_file_path(raw, manifest_display, section, &field_label)?;
        if let Some(abs_dir) = pkg_abs_dir {
            check_symlink_containment(abs_dir, &segs, manifest_display, &field_label, raw, "package")?;
        }
        if is_path_excluded(&segs, exclude_segs_list) {
            return Err(ShedError::ExcludedRequiredFile {
                package_id: pkg_id.to_string(),
                field: "data",
                path: raw.to_string(),
            });
        }
        if !out.insert(raw.to_string()) {
            return Err(ShedError::InvalidFieldValue {
                path: manifest_display.to_string(),
                section: section.to_string(),
                field: "data".to_string(),
                message: format!("duplicate data file '{}'", raw),
            });
        }
    }
    Ok(out.into_iter().collect())
}

pub(crate) fn is_valid_registry_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && !raw.contains("..")
        && !raw.starts_with('/')
        && !raw.ends_with('/')
        && raw.bytes().all(|b| {
            matches!(
                b,
                b'0'..=b'9' | b'a'..=b'z' | b'.' | b'_' | b'-' | b':' | b'/'
            )
        })
}
