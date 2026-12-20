//! Versioned transitive closure evidence and proof-action key computation.
//!
//! `Shed.lock` v2 records `evidence_key_sha256` strictly **local** to a single crate (its own
//! tree, metadata, direct edge names, contract lock digest, package legal files, and pinned
//! `rattle_commit` / `bazel_version`). A local key alone cannot tell whether a transitive
//! dependency changed while keeping its public contract intact, nor whether the exact compiler
//! binary, checker, target triple, flags, assumptions, or build rules changed.
//!
//! This module recomputes, from trusted inputs only:
//! 1. `ToolchainEvidenceBinding` -> exact compiler, checker, host/target, flags, assumptions,
//!    and build-rule identity.
//! 2. `CrateTransitiveEvidence` -> canonical topological `transitive_closure_sha256` folding
//!    every resolved dependency edge's transitive closure digest, plus `proof_action_key_sha256`
//!    binding that closure to the exact `ToolchainEvidenceBinding`.
//! 3. `PackageAdmissionBinding` -> full-archive admission identity (including unused private
//!    helpers, legal/notice digests, optional recipe digest, and policy snapshot digest), kept
//!    separate from compiler proof outputs.
//! 4. `AdmissionEvidenceDecision` -> explicit separation between compiler verdict and policy
//!    decision (`authorizes_publish = false`, `signed = false`).

use std::collections::{BTreeMap, BTreeSet};

use crate::error::ShedError;
use crate::lockfile::{
    compute_crate_evidence_key_sha256, compute_crate_tree_sha256, LockPolicySnapshot,
    LockedLegalFile, LockedPackage, SourceLock,
};
use crate::manifest::{CrateExportPolicy, PackageKind};
use crate::pack::legal::is_legal_file;
use crate::sha256::{is_valid_sha256_hex, Sha256};

pub const TRANSITIVE_EVIDENCE_SCHEMA: u64 = 1;
pub const TRANSITIVE_EVIDENCE_KIND: &str = "shed-transitive-evidence-v1";

fn hash_field(h: &mut Sha256, label: &[u8], value: &[u8]) {
    h.update(label);
    h.update(b":");
    h.update(&(value.len() as u64).to_be_bytes());
    h.update(b":");
    h.update(value);
    h.update(b"\n");
}

/// Exact trusted toolchain, checker, platform, assumption, and build-rule identity used to bind
/// proof reuse (`proof_action_key_sha256`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainEvidenceBinding {
    pub impl_id: String,
    pub rattle_commit: String,
    pub compiler_sha256: String,
    pub bazel_version: String,
    pub checker_id: String,
    pub checker_flags: Vec<String>,
    pub host_triple: String,
    pub target_triple: String,
    pub assumptions_sha256: String,
    pub build_rules_sha256: String,
}

impl ToolchainEvidenceBinding {
    /// Validate that all identifiers are non-empty and all digests are canonical lowercase hex
    /// SHA-256 values.
    pub fn validate(&self) -> Result<(), ShedError> {
        for (field, val) in [
            ("impl_id", self.impl_id.as_str()),
            ("rattle_commit", self.rattle_commit.as_str()),
            ("bazel_version", self.bazel_version.as_str()),
            ("checker_id", self.checker_id.as_str()),
            ("host_triple", self.host_triple.as_str()),
            ("target_triple", self.target_triple.as_str()),
        ] {
            if val.trim().is_empty() {
                return Err(ShedError::ToolchainInvalid {
                    path: field.to_string(),
                    message: format!("toolchain binding field '{}' must not be empty", field),
                });
            }
        }
        for (field, digest) in [
            ("compiler_sha256", self.compiler_sha256.as_str()),
            ("assumptions_sha256", self.assumptions_sha256.as_str()),
            ("build_rules_sha256", self.build_rules_sha256.as_str()),
        ] {
            if !is_valid_sha256_hex(digest) {
                return Err(ShedError::ToolchainInvalid {
                    path: field.to_string(),
                    message: format!(
                        "toolchain binding field '{}' must be a 64-character lowercase hex SHA-256 digest",
                        field
                    ),
                });
            }
        }
        Ok(())
    }

    /// Compute canonical SHA-256 digest of this toolchain binding. `checker_flags` are sorted
    /// before hashing so equivalent flag sets produce identical digests.
    pub fn digest_sha256(&self) -> String {
        let mut sorted_flags = self.checker_flags.clone();
        sorted_flags.sort();

        let mut h = Sha256::new();
        h.update(b"shed-toolchain-evidence-v1\n");
        hash_field(&mut h, b"impl_id", self.impl_id.as_bytes());
        hash_field(&mut h, b"rattle_commit", self.rattle_commit.as_bytes());
        hash_field(&mut h, b"compiler_sha256", self.compiler_sha256.as_bytes());
        hash_field(&mut h, b"bazel_version", self.bazel_version.as_bytes());
        hash_field(&mut h, b"checker_id", self.checker_id.as_bytes());
        for flag in &sorted_flags {
            hash_field(&mut h, b"checker_flag", flag.as_bytes());
        }
        hash_field(&mut h, b"host_triple", self.host_triple.as_bytes());
        hash_field(&mut h, b"target_triple", self.target_triple.as_bytes());
        hash_field(
            &mut h,
            b"assumptions_sha256",
            self.assumptions_sha256.as_bytes(),
        );
        hash_field(
            &mut h,
            b"build_rules_sha256",
            self.build_rules_sha256.as_bytes(),
        );
        h.finalize_hex()
    }
}

/// Canonical resolved dependency edge folded into a crate's `transitive_closure_sha256`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ResolvedDepEdge {
    pub dep_package_id: String,
    pub dep_local_name: String,
    pub dep_crate_name: String,
    pub dep_transitive_closure_sha256: String,
}

/// Transitive closure and proof-action identity for a single crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateTransitiveEvidence {
    pub package_id: String,
    pub crate_name: String,
    pub local_name: String,
    pub export: CrateExportPolicy,
    pub local_evidence_key_sha256: String,
    pub resolved_dep_edges: Vec<ResolvedDepEdge>,
    pub transitive_closure_sha256: String,
    pub toolchain_binding_sha256: String,
    pub proof_action_key_sha256: String,
}

/// Package-level admission identity covering the entire distributed archive (including unused
/// private helpers), legal/notice files, optional recipe digest, and policy snapshot.
///
/// Kept strictly separate from compiler proof output (`CrateTransitiveEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageAdmissionBinding {
    pub package_id: String,
    pub version: String,
    pub archive_sha256: String,
    pub source_tree_sha256: String,
    pub manifest_sha256: String,
    pub legal_files_sha256: String,
    pub unused_helpers_included: Vec<String>,
    pub recipe_sha256: Option<String>,
    pub policy_snapshot_sha256: String,
    pub binding_sha256: String,
}

/// Explicit separation between compiler output and policy/admission decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionEvidenceDecision {
    pub compiler_verdict: String,
    pub policy_decision: String,
    pub policy_reasons: Vec<String>,
    pub authorizes_publish: bool,
    pub signed: bool,
}

impl AdmissionEvidenceDecision {
    pub fn new(
        compiler_verdict: impl Into<String>,
        policy_decision: impl Into<String>,
        policy_reasons: Vec<String>,
    ) -> Self {
        Self {
            compiler_verdict: compiler_verdict.into(),
            policy_decision: policy_decision.into(),
            policy_reasons,
            authorizes_publish: false,
            signed: false,
        }
    }
}

/// Complete recomputed transitive evidence report for a locked dependency graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitiveEvidenceReport {
    pub schema: u64,
    pub kind: &'static str,
    pub toolchain_binding_sha256: String,
    pub policy_snapshot_sha256: String,
    pub crates: Vec<CrateTransitiveEvidence>,
    pub packages: Vec<PackageAdmissionBinding>,
    pub authorizes_publish: bool,
    pub signed: bool,
}

impl TransitiveEvidenceReport {
    pub fn find_crate(
        &self,
        package_id: &str,
        local_name: &str,
    ) -> Option<&CrateTransitiveEvidence> {
        self.crates
            .iter()
            .find(|c| c.package_id == package_id && c.local_name == local_name)
    }

    pub fn find_package(&self, package_id: &str) -> Option<&PackageAdmissionBinding> {
        self.packages.iter().find(|p| p.package_id == package_id)
    }
}

/// Compute canonical SHA-256 digest of a lockfile `policy_snapshot`.
pub fn compute_policy_snapshot_sha256(policy: &LockPolicySnapshot) -> String {
    let mut h = Sha256::new();
    h.update(b"shed-policy-snapshot-v1\n");
    hash_field(
        &mut h,
        b"require_contract_locks",
        if policy.require_contract_locks {
            b"true"
        } else {
            b"false"
        },
    );
    hash_field(
        &mut h,
        b"allow_package_axioms",
        if policy.allow_package_axioms {
            b"true"
        } else {
            b"false"
        },
    );
    hash_field(
        &mut h,
        b"allow_package_unproved_modules",
        if policy.allow_package_unproved_modules {
            b"true"
        } else {
            b"false"
        },
    );
    for kind in &policy.allowed_kinds {
        hash_field(&mut h, b"allowed_kind", kind.as_str().as_bytes());
    }
    h.finalize_hex()
}

/// Compute canonical SHA-256 digest of a package's root legal/notice inventory.
pub fn compute_legal_files_sha256(legal_files: &[LockedLegalFile]) -> String {
    let mut sorted: Vec<(&str, &str)> = legal_files
        .iter()
        .map(|lf| (lf.path.as_str(), lf.sha256.as_str()))
        .collect();
    sorted.sort();

    let mut h = Sha256::new();
    h.update(b"shed-legal-files-v1\n");
    for (path, sha) in sorted {
        hash_field(&mut h, b"path", path.as_bytes());
        hash_field(&mut h, b"sha256", sha.as_bytes());
    }
    h.finalize_hex()
}

/// Compute canonical `transitive_closure_sha256` for a single crate from its identity, local
/// evidence key, and canonically sorted resolved dependency edges.
pub fn compute_transitive_closure_sha256(
    package_id: &str,
    version: &str,
    local_name: &str,
    crate_name: &str,
    local_evidence_key_sha256: &str,
    resolved_dep_edges: &[ResolvedDepEdge],
) -> String {
    let mut edges = resolved_dep_edges.to_vec();
    edges.sort();

    let mut h = Sha256::new();
    h.update(b"shed-transitive-closure-v1\n");
    hash_field(&mut h, b"package_id", package_id.as_bytes());
    hash_field(&mut h, b"version", version.as_bytes());
    hash_field(&mut h, b"local_name", local_name.as_bytes());
    hash_field(&mut h, b"crate_name", crate_name.as_bytes());
    hash_field(
        &mut h,
        b"local_evidence_key_sha256",
        local_evidence_key_sha256.as_bytes(),
    );
    for edge in &edges {
        h.update(b"edge:");
        hash_field(&mut h, b"dep_package_id", edge.dep_package_id.as_bytes());
        hash_field(&mut h, b"dep_local_name", edge.dep_local_name.as_bytes());
        hash_field(&mut h, b"dep_crate_name", edge.dep_crate_name.as_bytes());
        hash_field(
            &mut h,
            b"dep_transitive_closure_sha256",
            edge.dep_transitive_closure_sha256.as_bytes(),
        );
    }
    h.finalize_hex()
}

/// Compute `proof_action_key_sha256` binding a crate's transitive closure digest to the exact
/// toolchain/checker/platform/flags/assumptions/build-rules binding digest.
pub fn compute_proof_action_key_sha256(
    transitive_closure_sha256: &str,
    toolchain_binding_sha256: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"shed-proof-action-key-v1\n");
    hash_field(
        &mut h,
        b"transitive_closure_sha256",
        transitive_closure_sha256.as_bytes(),
    );
    hash_field(
        &mut h,
        b"toolchain_binding_sha256",
        toolchain_binding_sha256.as_bytes(),
    );
    h.finalize_hex()
}

/// Compute package-level admission binding digest (covers the full archive including unused
/// helpers, legal notices, optional recipe digest, and policy snapshot).
pub fn compute_package_admission_binding(
    pkg: &LockedPackage,
    legal_files_sha256: String,
    unused_helpers_included: Vec<String>,
    recipe_sha256: Option<String>,
    policy_snapshot_sha256: String,
) -> PackageAdmissionBinding {
    let mut helpers = unused_helpers_included;
    helpers.sort();
    helpers.dedup();
    let version = pkg.version.to_string();

    let mut h = Sha256::new();
    h.update(b"shed-package-admission-v1\n");
    hash_field(&mut h, b"package_id", pkg.id.as_bytes());
    hash_field(&mut h, b"version", version.as_bytes());
    hash_field(&mut h, b"archive_sha256", pkg.archive_sha256.as_bytes());
    hash_field(
        &mut h,
        b"source_tree_sha256",
        pkg.source_tree_sha256.as_bytes(),
    );
    hash_field(&mut h, b"manifest_sha256", pkg.manifest_sha256.as_bytes());
    hash_field(&mut h, b"legal_files_sha256", legal_files_sha256.as_bytes());
    for helper in &helpers {
        hash_field(&mut h, b"unused_helper", helper.as_bytes());
    }
    match &recipe_sha256 {
        Some(r) => hash_field(&mut h, b"recipe_sha256", r.as_bytes()),
        None => h.update(b"recipe_sha256:none\n"),
    }
    hash_field(
        &mut h,
        b"policy_snapshot_sha256",
        policy_snapshot_sha256.as_bytes(),
    );
    let binding_sha256 = h.finalize_hex();

    PackageAdmissionBinding {
        package_id: pkg.id.clone(),
        version,
        archive_sha256: pkg.archive_sha256.clone(),
        source_tree_sha256: pkg.source_tree_sha256.clone(),
        manifest_sha256: pkg.manifest_sha256.clone(),
        legal_files_sha256,
        unused_helpers_included: helpers,
        recipe_sha256,
        policy_snapshot_sha256,
        binding_sha256,
    }
}

struct CrateNode {
    package_id: String,
    version: String,
    local_name: String,
    crate_name: String,
    export: CrateExportPolicy,
    local_evidence_key_sha256: String,
    raw_deps: Vec<(String, String)>,
}

fn package_legal_files(pkg: &LockedPackage) -> Vec<LockedLegalFile> {
    if !pkg.legal_files.is_empty() {
        return pkg.legal_files.clone();
    }
    pkg.files
        .iter()
        .filter(|f| is_legal_file(&f.path))
        .map(|f| LockedLegalFile {
            path: f.path.clone(),
            sha256: f.sha256.clone(),
        })
        .collect()
}

/// Recompute transitive closure digests, proof action keys, and package admission bindings from
/// a trusted `SourceLock` (v1 or v2), exact `ToolchainEvidenceBinding`, and optional per-package
/// recipe SHA-256 digests.
pub fn compute_transitive_evidence(
    lock: &SourceLock,
    toolchain: &ToolchainEvidenceBinding,
    recipe_hashes: &BTreeMap<String, String>,
) -> Result<TransitiveEvidenceReport, ShedError> {
    toolchain.validate()?;

    if toolchain.rattle_commit != lock.toolchain.rattle_commit {
        return Err(ShedError::ToolchainMismatch {
            field: "rattle_commit",
            declared: lock.toolchain.rattle_commit.clone(),
            expected: toolchain.rattle_commit.clone(),
            source: "ToolchainEvidenceBinding".to_string(),
        });
    }
    if toolchain.bazel_version != lock.toolchain.bazel_version {
        return Err(ShedError::ToolchainMismatch {
            field: "bazel_version",
            declared: lock.toolchain.bazel_version.clone(),
            expected: toolchain.bazel_version.clone(),
            source: "ToolchainEvidenceBinding".to_string(),
        });
    }

    for (pkg_id, digest) in recipe_hashes {
        if !is_valid_sha256_hex(digest) {
            return Err(ShedError::InvalidLockfile {
                path: pkg_id.clone(),
                message: format!(
                    "recipe_sha256 for '{}' must be a 64-character lowercase hex SHA-256 digest",
                    pkg_id
                ),
            });
        }
    }

    let pkgs_by_id: BTreeMap<&str, &LockedPackage> =
        lock.packages.iter().map(|p| (p.id.as_str(), p)).collect();

    // Synthesize a uniform crate graph view covering both v1 (single-crate) and v2 locks.
    let mut nodes: BTreeMap<(String, String), CrateNode> = BTreeMap::new();
    let mut referenced_crates: BTreeSet<(String, String)> = BTreeSet::new();

    for pkg in &lock.packages {
        let version_str = pkg.version.to_string();
        if pkg.crates.is_empty() {
            // v1 single-crate lock entry: compute its local evidence key deterministically.
            let export = if pkg.kind == PackageKind::RattleBinary {
                CrateExportPolicy::Private
            } else {
                CrateExportPolicy::Public
            };
            let crate_tree =
                compute_crate_tree_sha256(&pkg.files, &pkg.source_root, pkg.contract_lock.as_deref());
            let legal_files = package_legal_files(pkg);
            let mut ext_refs = Vec::with_capacity(pkg.dependencies.len());
            let mut raw_deps = Vec::with_capacity(pkg.dependencies.len());
            for dep_id in &pkg.dependencies {
                let dep_pkg = pkgs_by_id.get(dep_id.as_str()).ok_or_else(|| {
                    ShedError::InvalidLockfile {
                        path: "Shed.lock".to_string(),
                        message: format!(
                            "package '{}' references missing dependency '{}'",
                            pkg.id, dep_id
                        ),
                    }
                })?;
                let dep_local = if dep_pkg.crates.is_empty() {
                    dep_pkg.crate_name.clone()
                } else {
                    select_default_public_export(dep_pkg, &pkg.id)?
                };
                ext_refs.push(format!("{}#{}", dep_id, dep_local));
                raw_deps.push((dep_id.clone(), dep_local));
            }
            ext_refs.sort();
            let local_key = compute_crate_evidence_key_sha256(
                &crate_tree,
                &pkg.crate_name,
                &pkg.crate_name,
                export,
                pkg.kind,
                pkg.rattle_std,
                false,
                pkg.contract_lock_sha256.as_deref(),
                &[],
                &ext_refs,
                &legal_files,
                &lock.toolchain,
            );
            for d in &raw_deps {
                referenced_crates.insert(d.clone());
            }
            let key = (pkg.id.clone(), pkg.crate_name.clone());
            if nodes.contains_key(&key) {
                return Err(ShedError::InvalidLockfile {
                    path: "Shed.lock".to_string(),
                    message: format!("duplicate crate '{}#{}'", key.0, key.1),
                });
            }
            nodes.insert(
                key,
                CrateNode {
                    package_id: pkg.id.clone(),
                    version: version_str,
                    local_name: pkg.crate_name.clone(),
                    crate_name: pkg.crate_name.clone(),
                    export,
                    local_evidence_key_sha256: local_key,
                    raw_deps,
                },
            );
        } else {
            for krate in &pkg.crates {
                let mut raw_deps = Vec::with_capacity(krate.deps.len() + krate.external_deps.len());
                for local_dep in &krate.deps {
                    raw_deps.push((pkg.id.clone(), local_dep.clone()));
                }
                for ext_ref in &krate.external_deps {
                    let (dep_pkg_id, dep_exp) = ext_ref.split_once('#').ok_or_else(|| {
                        ShedError::InvalidLockfile {
                            path: "Shed.lock".to_string(),
                            message: format!(
                                "invalid external_deps reference '{}' on '{}#{}'",
                                ext_ref, pkg.id, krate.name
                            ),
                        }
                    })?;
                    raw_deps.push((dep_pkg_id.to_string(), dep_exp.to_string()));
                }
                for d in &raw_deps {
                    referenced_crates.insert(d.clone());
                }
                let key = (pkg.id.clone(), krate.name.clone());
                if nodes.contains_key(&key) {
                    return Err(ShedError::InvalidLockfile {
                        path: "Shed.lock".to_string(),
                        message: format!("duplicate crate '{}#{}'", key.0, key.1),
                    });
                }
                nodes.insert(
                    key,
                    CrateNode {
                        package_id: pkg.id.clone(),
                        version: version_str.clone(),
                        local_name: krate.name.clone(),
                        crate_name: krate.crate_name.clone(),
                        export: krate.export,
                        local_evidence_key_sha256: krate.evidence_key_sha256.clone(),
                        raw_deps,
                    },
                );
            }
        }
    }

    // Validate every dependency edge resolves to a known node.
    for (key, node) in &nodes {
        for dep in &node.raw_deps {
            if !nodes.contains_key(dep) {
                return Err(ShedError::InvalidLockfile {
                    path: "Shed.lock".to_string(),
                    message: format!(
                        "crate '{}#{}' references missing dependency '{}#{}'",
                        key.0, key.1, dep.0, dep.1
                    ),
                });
            }
        }
    }

    // Canonical topological order (Kahn's algorithm with BTreeSet tie-breaking).
    let mut in_degree: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut dependents: BTreeMap<(String, String), Vec<(String, String)>> = BTreeMap::new();
    for (key, node) in &nodes {
        let unique_deps: BTreeSet<&(String, String)> = node.raw_deps.iter().collect();
        in_degree.insert(key.clone(), unique_deps.len());
        dependents.entry(key.clone()).or_default();
        for dep in unique_deps {
            dependents.entry(dep.clone()).or_default().push(key.clone());
        }
    }

    let mut ready: BTreeSet<(String, String)> = in_degree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut topo_order: Vec<(String, String)> = Vec::with_capacity(nodes.len());
    while let Some(next) = ready.iter().next().cloned() {
        ready.remove(&next);
        topo_order.push(next.clone());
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
    if topo_order.len() != nodes.len() {
        let cycle: Vec<String> = in_degree
            .into_iter()
            .filter(|(_, deg)| *deg > 0)
            .map(|((p, c), _)| format!("{}#{}", p, c))
            .collect();
        return Err(ShedError::CrateCycleDetected { cycle });
    }

    let toolchain_binding_sha256 = toolchain.digest_sha256();
    let policy_snapshot_sha256 = compute_policy_snapshot_sha256(&lock.policy_snapshot);

    let mut computed_closures: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    let mut crate_reports: Vec<CrateTransitiveEvidence> = Vec::with_capacity(topo_order.len());

    for key in &topo_order {
        let node = &nodes[key];
        let mut edges: Vec<ResolvedDepEdge> = Vec::with_capacity(node.raw_deps.len());
        for dep in &node.raw_deps {
            let (dep_crate_name, dep_closure) = &computed_closures[dep];
            edges.push(ResolvedDepEdge {
                dep_package_id: dep.0.clone(),
                dep_local_name: dep.1.clone(),
                dep_crate_name: dep_crate_name.clone(),
                dep_transitive_closure_sha256: dep_closure.clone(),
            });
        }
        edges.sort();
        edges.dedup();

        let transitive_closure_sha256 = compute_transitive_closure_sha256(
            &node.package_id,
            &node.version,
            &node.local_name,
            &node.crate_name,
            &node.local_evidence_key_sha256,
            &edges,
        );
        let proof_action_key_sha256 =
            compute_proof_action_key_sha256(&transitive_closure_sha256, &toolchain_binding_sha256);

        computed_closures.insert(
            key.clone(),
            (node.crate_name.clone(), transitive_closure_sha256.clone()),
        );
        crate_reports.push(CrateTransitiveEvidence {
            package_id: node.package_id.clone(),
            crate_name: node.crate_name.clone(),
            local_name: node.local_name.clone(),
            export: node.export,
            local_evidence_key_sha256: node.local_evidence_key_sha256.clone(),
            resolved_dep_edges: edges,
            transitive_closure_sha256,
            toolchain_binding_sha256: toolchain_binding_sha256.clone(),
            proof_action_key_sha256,
        });
    }

    let mut package_reports: Vec<PackageAdmissionBinding> =
        Vec::with_capacity(lock.packages.len());
    for pkg in &lock.packages {
        let legal_files_sha256 = compute_legal_files_sha256(&package_legal_files(pkg));
        let mut unused_helpers: Vec<String> = Vec::new();
        for krate in &pkg.crates {
            if krate.export == CrateExportPolicy::Private
                && !referenced_crates.contains(&(pkg.id.clone(), krate.name.clone()))
            {
                unused_helpers.push(krate.name.clone());
            }
        }
        unused_helpers.sort();
        let recipe_sha256 = recipe_hashes.get(&pkg.id).cloned();
        package_reports.push(compute_package_admission_binding(
            pkg,
            legal_files_sha256,
            unused_helpers,
            recipe_sha256,
            policy_snapshot_sha256.clone(),
        ));
    }

    Ok(TransitiveEvidenceReport {
        schema: TRANSITIVE_EVIDENCE_SCHEMA,
        kind: TRANSITIVE_EVIDENCE_KIND,
        toolchain_binding_sha256,
        policy_snapshot_sha256,
        crates: crate_reports,
        packages: package_reports,
        authorizes_publish: false,
        signed: false,
    })
}

fn select_default_public_export(pkg: &LockedPackage, requester: &str) -> Result<String, ShedError> {
    let mut pubs: Vec<&str> = pkg
        .crates
        .iter()
        .filter(|c| c.export == CrateExportPolicy::Public)
        .map(|c| c.name.as_str())
        .collect();
    pubs.sort();
    match pubs.len() {
        0 => Err(ShedError::NoPublicExports {
            requester: requester.to_string(),
            package_id: pkg.id.clone(),
        }),
        1 => Ok(pubs[0].to_string()),
        _ => match &pkg.default_export {
            Some(def_exp) if pubs.iter().any(|p| *p == def_exp.as_str()) => Ok(def_exp.clone()),
            _ => Err(ShedError::AmbiguousPackageExport {
                requester: requester.to_string(),
                package_id: pkg.id.clone(),
                available: pubs.into_iter().map(str::to_string).collect(),
            }),
        },
    }
}

/// Explicitly verify that `candidate_key` is a valid transitive `proof_action_key_sha256` bound
/// to `expected` and `current_toolchain`.
///
/// Always rejects a bare local `evidence_key_sha256` or any mismatched toolchain/closure binding.
pub fn verify_proof_reuse_key(
    candidate_key: &str,
    expected: &CrateTransitiveEvidence,
    current_toolchain: &ToolchainEvidenceBinding,
) -> Result<(), ShedError> {
    current_toolchain.validate()?;
    if !is_valid_sha256_hex(candidate_key) {
        return Err(ShedError::VerificationFailed {
            stage: "proof-reuse",
            message: format!(
                "invalid proof action key '{}' for '{}#{}' (expected 64-char lowercase hex SHA-256)",
                candidate_key, expected.package_id, expected.local_name
            ),
        });
    }
    if candidate_key == expected.local_evidence_key_sha256 {
        return Err(ShedError::VerificationFailed {
            stage: "proof-reuse",
            message: format!(
                "refusing local evidence_key_sha256 where transitive proof_action_key_sha256 is required for '{}#{}'",
                expected.package_id, expected.local_name
            ),
        });
    }
    let current_tc_digest = current_toolchain.digest_sha256();
    if current_tc_digest != expected.toolchain_binding_sha256 {
        return Err(ShedError::VerificationFailed {
            stage: "proof-reuse",
            message: format!(
                "toolchain binding mismatch for '{}#{}': proof bound to {}, current toolchain is {}",
                expected.package_id, expected.local_name, expected.toolchain_binding_sha256, current_tc_digest
            ),
        });
    }
    let recomputed_action_key = compute_proof_action_key_sha256(
        &expected.transitive_closure_sha256,
        &current_tc_digest,
    );
    if expected.proof_action_key_sha256 != recomputed_action_key {
        return Err(ShedError::VerificationFailed {
            stage: "proof-reuse",
            message: format!(
                "expected proof_action_key_sha256 for '{}#{}' is inconsistent with recomputed binding",
                expected.package_id, expected.local_name
            ),
        });
    }
    if candidate_key != recomputed_action_key {
        return Err(ShedError::VerificationFailed {
            stage: "proof-reuse",
            message: format!(
                "proof action key mismatch for '{}#{}': candidate {}, expected {}",
                expected.package_id, expected.local_name, candidate_key, recomputed_action_key
            ),
        });
    }
    Ok(())
}
