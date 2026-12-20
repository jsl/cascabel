use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShedError {
    Io {
        path: String,
        message: String,
    },
    TomlParse {
        path: String,
        message: String,
    },
    InvalidSchema {
        path: String,
        found: String,
    },
    UnknownKey {
        path: String,
        section: String,
        key: String,
    },
    MissingField {
        path: String,
        section: String,
        field: String,
    },
    InvalidFieldType {
        path: String,
        section: String,
        field: String,
        expected: &'static str,
        found: String,
    },
    InvalidFieldValue {
        path: String,
        section: String,
        field: String,
        message: String,
    },
    InvalidPackageId {
        path: String,
        value: String,
        reason: &'static str,
    },
    InvalidCrateName {
        path: String,
        value: String,
        reason: &'static str,
    },
    InvalidVersion {
        path: String,
        value: String,
        reason: &'static str,
    },
    InvalidBazelTarget {
        path: String,
        value: String,
    },
    PathEscapesBoundary {
        path: String,
        field: String,
        value: String,
        boundary: &'static str,
    },
    DuplicateMember {
        path: String,
        member: String,
    },
    DuplicatePackageId {
        id: String,
        first_dir: String,
        second_dir: String,
    },
    DuplicateCrateName {
        crate_name: String,
        first_id: String,
        second_id: String,
    },
    UnknownRegistry {
        package_id: String,
        dependency: String,
        registry: String,
    },
    MissingDependency {
        requester: String,
        dependency: String,
        source: String,
    },
    DependencyIdentityMismatch {
        requester: String,
        expected_id: String,
        found_id: String,
        path: String,
    },
    VersionMismatch {
        requester: String,
        dependency: String,
        requested: String,
        actual: String,
    },
    VersionConflict {
        dependency: String,
        first_requester: String,
        first_version: String,
        second_requester: String,
        second_version: String,
    },
    SourceConflict {
        dependency: String,
        first_requester: String,
        first_source: String,
        second_requester: String,
        second_source: String,
    },
    RegistryConflict {
        dependency: String,
        first_requester: String,
        first_registry: String,
        second_requester: String,
        second_registry: String,
    },
    CycleDetected {
        cycle: Vec<String>,
    },
    UnknownRoot {
        root: String,
    },
    NoRoots,
    ToolchainMismatch {
        field: &'static str,
        declared: String,
        expected: String,
        source: String,
    },
    ToolchainInvalid {
        path: String,
        message: String,
    },
    PolicyViolation {
        package_id: String,
        message: String,
    },
    MissingSourceRoot {
        package_id: String,
        source_root: String,
    },
    MissingRequiredContractLock {
        package_id: String,
        reason: String,
    },
    InvalidContractLock {
        package_id: String,
        lock_path: String,
        message: String,
    },
    Serialize {
        message: String,
    },
    InvalidArchive {
        path: String,
        message: String,
    },
    InvalidLockfile {
        path: String,
        message: String,
    },
    LockDrift {
        path: String,
        message: String,
    },
    ArchiveDigestMismatch {
        package_id: String,
        archive: String,
        expected: String,
        actual: String,
    },
    ArchiveDrift {
        package_id: String,
        archive: String,
        message: String,
    },
    StageDrift {
        path: String,
        message: String,
    },
    AmbiguousStageDir {
        path: String,
        message: String,
    },
    UndeclaredSubpackage {
        package_id: String,
        subpackage: String,
    },
    UnexpectedSourceFile {
        package_id: String,
        path: String,
        reason: String,
    },
    SymlinkNotAllowed {
        package_id: String,
        path: String,
    },
    AmbiguousArchiveDir {
        path: String,
        message: String,
    },
    ExcludedRequiredFile {
        package_id: String,
        field: &'static str,
        path: String,
    },
    /// `shed init` or `shed publish` declined to act. Nothing was written.
    Refused {
        command: &'static str,
        message: String,
    },
    OverlappingCrateRoots {
        path: String,
        first_crate: String,
        first_root: String,
        second_crate: String,
        second_root: String,
    },
    DuplicateCrateTarget {
        path: String,
        first_crate: String,
        second_crate: String,
        target: String,
    },
    DuplicateLocalCrateName {
        path: String,
        name: String,
    },
    MissingLocalCrateDependency {
        package_id: String,
        crate_name: String,
        dependency: String,
    },
    UndeclaredExternalDependency {
        package_id: String,
        crate_name: String,
        external_package: String,
    },
    MissingCrateTarget {
        requester: String,
        package_id: String,
        export: String,
    },
    PrivateCrateDependency {
        requester: String,
        package_id: String,
        crate_name: String,
    },
    NoPublicExports {
        requester: String,
        package_id: String,
    },
    AmbiguousPackageExport {
        requester: String,
        package_id: String,
        available: Vec<String>,
    },
    CrateExportNotSelected {
        requester: String,
        package_id: String,
        export: String,
        selected: Vec<String>,
    },
    CrateCycleDetected {
        cycle: Vec<String>,
    },
    InvalidExportRef {
        path: String,
        section: String,
        value: String,
        reason: &'static str,
    },
    VerificationFailed {
        stage: &'static str,
        message: String,
    },
}

impl fmt::Display for ShedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShedError::Io { path, message } => {
                write!(f, "I/O error for '{}': {}", path, message)
            }
            ShedError::TomlParse { path, message } => {
                write!(f, "TOML parse error in '{}': {}", path, message)
            }
            ShedError::InvalidSchema { path, found } => {
                write!(
                    f,
                    "unsupported manifest schema in '{}': expected 1 or 2, found {}",
                    path, found
                )
            }
            ShedError::UnknownKey { path, section, key } => {
                write!(
                    f,
                    "unknown key '{}' in section '{}' of '{}'",
                    key, section, path
                )
            }
            ShedError::MissingField {
                path,
                section,
                field,
            } => {
                write!(
                    f,
                    "missing required field '{}' in section '{}' of '{}'",
                    field, section, path
                )
            }
            ShedError::InvalidFieldType {
                path,
                section,
                field,
                expected,
                found,
            } => {
                write!(
                    f,
                    "invalid type for '{}' in section '{}' of '{}': expected {}, found {}",
                    field, section, path, expected, found
                )
            }
            ShedError::InvalidFieldValue {
                path,
                section,
                field,
                message,
            } => {
                write!(
                    f,
                    "invalid value for '{}' in section '{}' of '{}': {}",
                    field, section, path, message
                )
            }
            ShedError::InvalidPackageId {
                path,
                value,
                reason,
            } => {
                write!(
                    f,
                    "invalid package id '{}' in '{}': {}",
                    value, path, reason
                )
            }
            ShedError::InvalidCrateName {
                path,
                value,
                reason,
            } => {
                write!(
                    f,
                    "invalid crate_name '{}' in '{}': {}",
                    value, path, reason
                )
            }
            ShedError::InvalidVersion {
                path,
                value,
                reason,
            } => {
                write!(
                    f,
                    "invalid exact version '{}' in '{}': {}",
                    value, path, reason
                )
            }
            ShedError::InvalidBazelTarget { path, value } => {
                write!(f, "invalid Bazel target '{}' in '{}'", value, path)
            }
            ShedError::PathEscapesBoundary {
                path,
                field,
                value,
                boundary,
            } => {
                write!(
                    f,
                    "path '{}' in field '{}' of '{}' escapes {} boundary",
                    value, field, path, boundary
                )
            }
            ShedError::DuplicateMember { path, member } => {
                write!(
                    f,
                    "duplicate workspace member '{}' in '{}'",
                    member, path
                )
            }
            ShedError::DuplicatePackageId {
                id,
                first_dir,
                second_dir,
            } => {
                write!(
                    f,
                    "duplicate package id '{}': declared in both '{}' and '{}'",
                    id, first_dir, second_dir
                )
            }
            ShedError::DuplicateCrateName {
                crate_name,
                first_id,
                second_id,
            } => {
                write!(
                    f,
                    "duplicate Rattle crate name '{}': claimed by both '{}' and '{}'",
                    crate_name, first_id, second_id
                )
            }
            ShedError::UnknownRegistry {
                package_id,
                dependency,
                registry,
            } => {
                write!(
                    f,
                    "package '{}' requests dependency '{}' from undeclared registry '{}'",
                    package_id, dependency, registry
                )
            }
            ShedError::MissingDependency {
                requester,
                dependency,
                source,
            } => {
                write!(
                    f,
                    "missing dependency '{}' required by '{}' (source: {})",
                    dependency, requester, source
                )
            }
            ShedError::DependencyIdentityMismatch {
                requester,
                expected_id,
                found_id,
                path,
            } => {
                write!(
                    f,
                    "dependency identity mismatch for '{}': '{}' expected '{}', but '{}' declares '{}'",
                    expected_id, requester, expected_id, path, found_id
                )
            }
            ShedError::VersionMismatch {
                requester,
                dependency,
                requested,
                actual,
            } => {
                write!(
                    f,
                    "version mismatch for '{}': '{}' requires {}, but resolved package declares {}",
                    dependency, requester, requested, actual
                )
            }
            ShedError::VersionConflict {
                dependency,
                first_requester,
                first_version,
                second_requester,
                second_version,
            } => {
                write!(
                    f,
                    "conflicting versions for '{}': '{}' requires {}, while '{}' requires {}",
                    dependency, first_requester, first_version, second_requester, second_version
                )
            }
            ShedError::SourceConflict {
                dependency,
                first_requester,
                first_source,
                second_requester,
                second_source,
            } => {
                write!(
                    f,
                    "conflicting sources for '{}': '{}' uses {}, while '{}' uses {}",
                    dependency, first_requester, first_source, second_requester, second_source
                )
            }
            ShedError::RegistryConflict {
                dependency,
                first_requester,
                first_registry,
                second_requester,
                second_registry,
            } => {
                write!(
                    f,
                    "conflicting registries for '{}': '{}' uses '{}', while '{}' uses '{}'",
                    dependency,
                    first_requester,
                    first_registry,
                    second_requester,
                    second_registry
                )
            }
            ShedError::CycleDetected { cycle } => {
                write!(f, "dependency cycle detected: {}", cycle.join(" -> "))
            }
            ShedError::UnknownRoot { root } => {
                write!(f, "requested root package '{}' does not exist in workspace", root)
            }
            ShedError::NoRoots => {
                write!(f, "workspace has no root package and no members to plan")
            }
            ShedError::ToolchainMismatch {
                field,
                declared,
                expected,
                source,
            } => {
                write!(
                    f,
                    "toolchain mismatch for '{}': manifest declares '{}', but {} pins '{}'",
                    field, declared, source, expected
                )
            }
            ShedError::ToolchainInvalid { path, message } => {
                write!(f, "invalid toolchain specification in '{}': {}", path, message)
            }
            ShedError::PolicyViolation {
                package_id,
                message,
            } => {
                write!(f, "policy violation for '{}': {}", package_id, message)
            }
            ShedError::MissingSourceRoot {
                package_id,
                source_root,
            } => {
                write!(
                    f,
                    "missing source_root '{}' for package '{}'",
                    source_root, package_id
                )
            }
            ShedError::MissingRequiredContractLock { package_id, reason } => {
                write!(
                    f,
                    "missing required contract lock for '{}': {}",
                    package_id, reason
                )
            }
            ShedError::InvalidContractLock {
                package_id,
                lock_path,
                message,
            } => {
                write!(
                    f,
                    "invalid contract lock '{}' for '{}': {}",
                    lock_path, package_id, message
                )
            }
            ShedError::Serialize { message } => {
                write!(f, "serialization error: {}", message)
            }
            ShedError::InvalidArchive { path, message } => {
                write!(f, "invalid archive '{}': {}", path, message)
            }
            ShedError::InvalidLockfile { path, message } => {
                write!(f, "invalid lockfile '{}': {}", path, message)
            }
            ShedError::LockDrift { path, message } => {
                write!(f, "lockfile drift in '{}': {}", path, message)
            }
            ShedError::ArchiveDigestMismatch {
                package_id,
                archive,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "archive digest mismatch for '{}' ({}): expected sha256:{}, got sha256:{}",
                    package_id, archive, expected, actual
                )
            }
            ShedError::ArchiveDrift {
                package_id,
                archive,
                message,
            } => {
                write!(
                    f,
                    "archive drift for '{}' ({}): {}",
                    package_id, archive, message
                )
            }
            ShedError::StageDrift { path, message } => {
                write!(f, "staged replay drift in '{}': {}", path, message)
            }
            ShedError::AmbiguousStageDir { path, message } => {
                write!(f, "ambiguous staging directory '{}': {}", path, message)
            }
            ShedError::UndeclaredSubpackage {
                package_id,
                subpackage,
            } => {
                write!(
                    f,
                    "undeclared subpackage/shell '{}' inside '{}' (must be listed in package.exclude)",
                    subpackage, package_id
                )
            }
            ShedError::UnexpectedSourceFile {
                package_id,
                path,
                reason,
            } => {
                write!(
                    f,
                    "unexpected source file '{}' in '{}': {}",
                    path, package_id, reason
                )
            }
            ShedError::SymlinkNotAllowed { package_id, path } => {
                write!(
                    f,
                    "symlink '{}' is not allowed inside packed source tree of '{}'",
                    path, package_id
                )
            }
            ShedError::AmbiguousArchiveDir { path, message } => {
                write!(f, "ambiguous archive directory '{}': {}", path, message)
            }
            ShedError::ExcludedRequiredFile {
                package_id,
                field,
                path,
            } => {
                write!(
                    f,
                    "required {} '{}' of '{}' falls under package.exclude",
                    field, path, package_id
                )
            }
            ShedError::Refused { command, message } => {
                write!(f, "{} refused: {}", command, message)
            }
            ShedError::OverlappingCrateRoots {
                path,
                first_crate,
                first_root,
                second_crate,
                second_root,
            } => {
                write!(
                    f,
                    "overlapping crate source roots in '{}': crate '{}' ('{}') overlaps crate '{}' ('{}')",
                    path, first_crate, first_root, second_crate, second_root
                )
            }
            ShedError::DuplicateCrateTarget {
                path,
                first_crate,
                second_crate,
                target,
            } => {
                write!(
                    f,
                    "duplicate bazel_target '{}' in '{}': claimed by both crate '{}' and crate '{}'",
                    target, path, first_crate, second_crate
                )
            }
            ShedError::DuplicateLocalCrateName { path, name } => {
                write!(
                    f,
                    "duplicate local crate name '{}' in [[crates]] of '{}'",
                    name, path
                )
            }
            ShedError::MissingLocalCrateDependency {
                package_id,
                crate_name,
                dependency,
            } => {
                write!(
                    f,
                    "missing local crate dependency '{}' required by '{}#{}'",
                    dependency, package_id, crate_name
                )
            }
            ShedError::UndeclaredExternalDependency {
                package_id,
                crate_name,
                external_package,
            } => {
                write!(
                    f,
                    "crate '{}#{}' references external package '{}' which is not declared in [dependencies]",
                    package_id, crate_name, external_package
                )
            }
            ShedError::MissingCrateTarget {
                requester,
                package_id,
                export,
            } => {
                write!(
                    f,
                    "missing exported crate target '{}#{}' requested by '{}'",
                    package_id, export, requester
                )
            }
            ShedError::PrivateCrateDependency {
                requester,
                package_id,
                crate_name,
            } => {
                write!(
                    f,
                    "cannot depend on private crate '{}#{}' from external crate '{}'",
                    package_id, crate_name, requester
                )
            }
            ShedError::NoPublicExports {
                requester,
                package_id,
            } => {
                write!(
                    f,
                    "package '{}' requested by '{}' has no public crate exports",
                    package_id, requester
                )
            }
            ShedError::AmbiguousPackageExport {
                requester,
                package_id,
                available,
            } => {
                write!(
                    f,
                    "ambiguous unqualified dependency on '{}' from '{}': specify '#<export>' or set package.default_export (available public exports: {})",
                    package_id,
                    requester,
                    available.join(", ")
                )
            }
            ShedError::CrateExportNotSelected {
                requester,
                package_id,
                export,
                selected,
            } => {
                write!(
                    f,
                    "crate '{}' requests export '{}#{}', which is not listed in [dependencies.\"{}\"].exports ({})",
                    requester,
                    package_id,
                    export,
                    package_id,
                    selected.join(", ")
                )
            }
            ShedError::CrateCycleDetected { cycle } => {
                write!(f, "crate dependency cycle detected: {}", cycle.join(" -> "))
            }
            ShedError::InvalidExportRef {
                path,
                section,
                value,
                reason,
            } => {
                write!(
                    f,
                    "invalid external crate reference '{}' in '{}' of '{}': {}",
                    value, section, path, reason
                )
            }
            ShedError::VerificationFailed { stage, message } => {
                write!(f, "verification failed ({}): {}", stage, message)
            }
        }
    }
}

impl std::error::Error for ShedError {}
