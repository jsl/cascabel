use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::error::ShedError;
use crate::manifest::{
    load_member_manifest, validate_toolchain, ContractLockStatus, CrateExportPolicy,
    DependencySource, DependencySpec, LoadedWorkspace, PackageKind, PackageManifest,
    ToolchainReport, Version,
};
use crate::paths::{check_symlink_containment, segments_to_posix};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPackage {
    pub id: String,
    pub crate_name: String,
    pub version: Version,
    pub license: String,
    pub kind: PackageKind,
    pub rel_dir: String,
    pub source_root: String,
    pub bazel_target: String,
    pub rattle_std: bool,
    pub source: DependencySource,
    pub dependencies: Vec<String>,
    pub contract_status: ContractLockStatus,
    pub contract_lock: Option<String>,
    pub contract_items: Option<u64>,
    pub multi_crate: bool,
    pub default_export: Option<String>,
    pub public_exports: Vec<String>,
    pub private_helpers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCrate {
    pub package_id: String,
    pub name: String,
    pub crate_name: String,
    pub export: CrateExportPolicy,
    pub kind: PackageKind,
    pub source_root: String,
    pub bazel_target: String,
    pub rattle_std: bool,
    pub const_eval: bool,
    /// Same-package crate dependencies (local names).
    pub local_deps: Vec<String>,
    /// Resolved cross-package crate dependencies (`<pkg>#<export>`).
    pub external_deps: Vec<String>,
    /// All resolved crate dependencies (`<pkg>#<name>`), sorted.
    pub resolved_deps: Vec<String>,
    pub contract_status: ContractLockStatus,
    pub contract_lock: Option<String>,
    pub contract_items: Option<u64>,
}

impl PlannedCrate {
    pub fn canonical_id(&self) -> String {
        format!("{}#{}", self.package_id, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphPlan {
    pub roots: Vec<String>,
    pub toolchain: ToolchainReport,
    pub packages: Vec<PlannedPackage>,
    /// Deterministic crate-level topological build order across all shipped crates.
    pub crates: Vec<PlannedCrate>,
    /// A graph plan can never authorize publishing.
    pub authorizes_publish: bool,
    /// A graph plan can never claim verification.
    pub claims_verified: bool,
    /// A graph plan is never a signed attestation.
    pub signed: bool,
}

impl GraphPlan {
    pub fn has_multi_crate(&self) -> bool {
        self.packages.iter().any(|p| p.multi_crate)
    }
}

pub fn build_plan(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
) -> Result<GraphPlan, ShedError> {
    let (plan, _) = resolve_plan(ws, requested_roots)?;
    Ok(plan)
}

pub(crate) fn resolve_plan(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
) -> Result<(GraphPlan, BTreeMap<String, PackageManifest>), ShedError> {
    let toolchain = validate_toolchain(ws, None, None)?;

    let roots = select_roots(ws, requested_roots)?;

    let mut resolved_pkgs: BTreeMap<String, PackageManifest> = BTreeMap::new();
    let mut resolved_sources: BTreeMap<String, DependencySource> = BTreeMap::new();
    let mut first_req: BTreeMap<String, (String, DependencySpec)> = BTreeMap::new();
    let mut crate_owners: BTreeMap<String, String> = BTreeMap::new();

    // Seed global crate ownership from all declared workspace packages (including private helpers)
    // so even an external path/registry dependency cannot collide with any workspace crate name.
    if let Some(ref root_pkg) = ws.root_package {
        for krate in &root_pkg.crates {
            crate_owners.insert(krate.crate_name.clone(), root_pkg.crate_owner_label(krate));
        }
    }
    for pkg in ws.members.values() {
        for krate in &pkg.crates {
            crate_owners.insert(krate.crate_name.clone(), pkg.crate_owner_label(krate));
        }
    }

    let mut queue: VecDeque<String> = VecDeque::new();
    for root_id in &roots {
        let pkg = find_workspace_package(ws, root_id)
            .ok_or_else(|| ShedError::UnknownRoot {
                root: root_id.clone(),
            })?
            .clone();
        resolved_pkgs.insert(root_id.clone(), pkg);
        resolved_sources.insert(root_id.clone(), DependencySource::Workspace);
        queue.push_back(root_id.clone());
    }

    while let Some(current_id) = queue.pop_front() {
        let deps = resolved_pkgs[&current_id].dependencies.clone();
        for (dep_id, dep_spec) in deps {
            if let Some((prev_req, prev_spec)) = first_req.get(&dep_id) {
                if prev_spec.version != dep_spec.version {
                    return Err(ShedError::VersionConflict {
                        dependency: dep_id,
                        first_requester: prev_req.clone(),
                        first_version: prev_spec.version.to_string(),
                        second_requester: current_id,
                        second_version: dep_spec.version.to_string(),
                    });
                }
                if prev_spec.source != dep_spec.source {
                    return Err(conflict_for_sources(
                        dep_id,
                        prev_req.clone(),
                        &prev_spec.source,
                        current_id,
                        &dep_spec.source,
                    ));
                }
            } else {
                first_req.insert(dep_id.clone(), (current_id.clone(), dep_spec.clone()));
            }

            if let Some(existing_pkg) = resolved_pkgs.get(&dep_id) {
                let existing_src = &resolved_sources[&dep_id];
                if existing_src != &dep_spec.source {
                    return Err(conflict_for_sources(
                        dep_id,
                        "workspace-root".to_string(),
                        existing_src,
                        current_id,
                        &dep_spec.source,
                    ));
                }
                if existing_pkg.version != dep_spec.version {
                    return Err(ShedError::VersionMismatch {
                        requester: current_id,
                        dependency: dep_id,
                        requested: dep_spec.version.to_string(),
                        actual: existing_pkg.version.to_string(),
                    });
                }
                continue;
            }

            let loaded = resolve_single_dependency(ws, &current_id, &dep_id, &dep_spec)?;
            if loaded.id != dep_id {
                return Err(ShedError::DependencyIdentityMismatch {
                    requester: current_id,
                    expected_id: dep_id,
                    found_id: loaded.id,
                    path: loaded.manifest_rel_path,
                });
            }
            if loaded.version != dep_spec.version {
                return Err(ShedError::VersionMismatch {
                    requester: current_id,
                    dependency: dep_id,
                    requested: dep_spec.version.to_string(),
                    actual: loaded.version.to_string(),
                });
            }
            for krate in &loaded.crates {
                let this_owner = loaded.crate_owner_label(krate);
                if let Some(owner_id) = crate_owners.get(&krate.crate_name) {
                    if owner_id != &this_owner {
                        return Err(ShedError::DuplicateCrateName {
                            crate_name: krate.crate_name.clone(),
                            first_id: owner_id.clone(),
                            second_id: this_owner,
                        });
                    }
                } else {
                    crate_owners.insert(krate.crate_name.clone(), this_owner);
                }
            }

            resolved_sources.insert(dep_id.clone(), dep_spec.source.clone());
            resolved_pkgs.insert(dep_id.clone(), loaded);
            queue.push_back(dep_id);
        }
    }

    detect_cycle(&resolved_pkgs)?;
    let order = topological_order(&resolved_pkgs)?;
    let crates = resolve_crate_graph(&resolved_pkgs)?;

    let mut packages = Vec::with_capacity(order.len());
    for pkg_id in order {
        let pkg = &resolved_pkgs[&pkg_id];
        let src = resolved_sources[&pkg_id].clone();
        let (contract_status, contract_lock, contract_items) = match &pkg.contracts {
            Some(c) => (c.status, c.lock.clone(), c.items),
            None => (ContractLockStatus::None, None, None),
        };
        let mut public_exports: Vec<String> = pkg
            .public_exports()
            .into_iter()
            .map(|c| c.name.clone())
            .collect();
        public_exports.sort();
        let mut private_helpers: Vec<String> = pkg
            .private_helpers()
            .into_iter()
            .map(|c| c.name.clone())
            .collect();
        private_helpers.sort();
        packages.push(PlannedPackage {
            id: pkg.id.clone(),
            crate_name: pkg.crate_name.clone(),
            version: pkg.version.clone(),
            license: pkg.license.clone(),
            kind: pkg.kind,
            rel_dir: pkg.rel_dir.clone(),
            source_root: pkg.source_root.clone(),
            bazel_target: pkg.bazel_target.clone(),
            rattle_std: pkg.rattle_std,
            source: src,
            dependencies: pkg.dependencies.keys().cloned().collect(),
            contract_status,
            contract_lock,
            contract_items,
            multi_crate: pkg.is_multi_crate(),
            default_export: pkg.default_export.clone(),
            public_exports,
            private_helpers,
        });
    }

    let plan = GraphPlan {
        roots,
        toolchain,
        packages,
        crates,
        authorizes_publish: false,
        claims_verified: false,
        signed: false,
    };

    Ok((plan, resolved_pkgs))
}

type CrateKey = (String, String);

fn format_crate_key(key: &CrateKey) -> String {
    format!("{}#{}", key.0, key.1)
}

fn resolve_explicit_export(
    requester: &str,
    target_pkg: &PackageManifest,
    export_name: &str,
) -> Result<String, ShedError> {
    match target_pkg.find_crate(export_name) {
        Some(c) if c.export == CrateExportPolicy::Public => Ok(c.name.clone()),
        Some(c) => Err(ShedError::PrivateCrateDependency {
            requester: requester.to_string(),
            package_id: target_pkg.id.clone(),
            crate_name: c.name.clone(),
        }),
        None => Err(ShedError::MissingCrateTarget {
            requester: requester.to_string(),
            package_id: target_pkg.id.clone(),
            export: export_name.to_string(),
        }),
    }
}

fn resolve_unqualified_export(
    requester: &str,
    target_pkg: &PackageManifest,
) -> Result<String, ShedError> {
    let mut public_names: Vec<String> = target_pkg
        .public_exports()
        .into_iter()
        .map(|c| c.name.clone())
        .collect();
    public_names.sort();

    match public_names.len() {
        0 => Err(ShedError::NoPublicExports {
            requester: requester.to_string(),
            package_id: target_pkg.id.clone(),
        }),
        1 => Ok(public_names.remove(0)),
        _ => {
            if let Some(ref def_exp) = target_pkg.default_export {
                if public_names.iter().any(|n| n == def_exp) {
                    return Ok(def_exp.clone());
                }
            }
            Err(ShedError::AmbiguousPackageExport {
                requester: requester.to_string(),
                package_id: target_pkg.id.clone(),
                available: public_names,
            })
        }
    }
}

fn resolve_crate_graph(
    pkgs: &BTreeMap<String, PackageManifest>,
) -> Result<Vec<PlannedCrate>, ShedError> {
    let mut nodes: BTreeMap<CrateKey, PlannedCrate> = BTreeMap::new();
    let mut edges: BTreeMap<CrateKey, BTreeSet<CrateKey>> = BTreeMap::new();

    // Validate all explicit `[dependencies."pkg"].exports` selections first.
    for pkg in pkgs.values() {
        for (dep_id, dep_spec) in &pkg.dependencies {
            if !dep_spec.exports.is_empty() {
                let target_pkg = &pkgs[dep_id];
                for exp in &dep_spec.exports {
                    let _ = resolve_explicit_export(&pkg.id, target_pkg, exp)?;
                }
            }
        }
    }

    // Build all crate nodes and resolve both intra-package and cross-package edges.
    for pkg in pkgs.values() {
        for krate in &pkg.crates {
            let key = (pkg.id.clone(), krate.name.clone());
            let requester_label = format_crate_key(&key);
            let mut dep_keys: BTreeSet<CrateKey> = BTreeSet::new();
            let mut external_dep_labels: BTreeSet<String> = BTreeSet::new();

            // Local same-package dependencies (public or private allowed).
            for local_dep in &krate.deps {
                if pkg.find_crate(local_dep).is_none() {
                    return Err(ShedError::MissingLocalCrateDependency {
                        package_id: pkg.id.clone(),
                        crate_name: krate.name.clone(),
                        dependency: local_dep.clone(),
                    });
                }
                dep_keys.insert((pkg.id.clone(), local_dep.clone()));
            }

            // Cross-package dependencies (public exports only).
            for ext_ref in &krate.external_deps {
                let dep_spec = pkg.dependencies.get(&ext_ref.package_id).ok_or_else(|| {
                    ShedError::UndeclaredExternalDependency {
                        package_id: pkg.id.clone(),
                        crate_name: krate.name.clone(),
                        external_package: ext_ref.package_id.clone(),
                    }
                })?;
                let target_pkg = &pkgs[&ext_ref.package_id];
                let chosen = match &ext_ref.export {
                    Some(exp) => resolve_explicit_export(&requester_label, target_pkg, exp)?,
                    None => resolve_unqualified_export(&requester_label, target_pkg)?,
                };
                if !dep_spec.exports.is_empty() && !dep_spec.exports.iter().any(|e| e == &chosen) {
                    return Err(ShedError::CrateExportNotSelected {
                        requester: requester_label,
                        package_id: target_pkg.id.clone(),
                        export: chosen,
                        selected: dep_spec.exports.clone(),
                    });
                }
                let target_key = (target_pkg.id.clone(), chosen);
                external_dep_labels.insert(format_crate_key(&target_key));
                dep_keys.insert(target_key);
            }

            let (contract_status, contract_lock, contract_items) = match &krate.contracts {
                Some(c) => (c.status, c.lock.clone(), c.items),
                None => (ContractLockStatus::None, None, None),
            };
            let resolved_deps: Vec<String> = dep_keys.iter().map(format_crate_key).collect();
            let mut local_deps = krate.deps.clone();
            local_deps.sort();

            edges.insert(key.clone(), dep_keys);
            nodes.insert(
                key,
                PlannedCrate {
                    package_id: pkg.id.clone(),
                    name: krate.name.clone(),
                    crate_name: krate.crate_name.clone(),
                    export: krate.export,
                    kind: krate.kind,
                    source_root: krate.source_root.clone(),
                    bazel_target: krate.bazel_target.clone(),
                    rattle_std: krate.rattle_std,
                    const_eval: krate.const_eval,
                    local_deps,
                    external_deps: external_dep_labels.into_iter().collect(),
                    resolved_deps,
                    contract_status,
                    contract_lock,
                    contract_items,
                },
            );
        }
    }

    detect_crate_cycle(&edges)?;
    let order = crate_topological_order(&edges)?;
    Ok(order.into_iter().filter_map(|k| nodes.remove(&k)).collect())
}

fn detect_crate_cycle(edges: &BTreeMap<CrateKey, BTreeSet<CrateKey>>) -> Result<(), ShedError> {
    let mut color: BTreeMap<CrateKey, u8> = BTreeMap::new();
    let mut stack: Vec<CrateKey> = Vec::new();

    for key in edges.keys() {
        if *color.get(key).unwrap_or(&0) == 0 {
            dfs_crate_cycle(key, edges, &mut color, &mut stack)?;
        }
    }
    Ok(())
}

fn dfs_crate_cycle(
    node: &CrateKey,
    edges: &BTreeMap<CrateKey, BTreeSet<CrateKey>>,
    color: &mut BTreeMap<CrateKey, u8>,
    stack: &mut Vec<CrateKey>,
) -> Result<(), ShedError> {
    color.insert(node.clone(), 1);
    stack.push(node.clone());

    if let Some(deps) = edges.get(node) {
        for dep in deps {
            match *color.get(dep).unwrap_or(&0) {
                0 => dfs_crate_cycle(dep, edges, color, stack)?,
                1 => {
                    let start = stack.iter().position(|x| x == dep).unwrap_or(0);
                    let mut cycle: Vec<String> =
                        stack[start..].iter().map(format_crate_key).collect();
                    cycle.push(format_crate_key(dep));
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

fn crate_topological_order(
    edges: &BTreeMap<CrateKey, BTreeSet<CrateKey>>,
) -> Result<Vec<CrateKey>, ShedError> {
    let mut in_degree: BTreeMap<CrateKey, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<CrateKey, Vec<CrateKey>> = BTreeMap::new();

    for (key, deps) in edges {
        in_degree.insert(key.clone(), deps.len());
        dependents.entry(key.clone()).or_default();
        for dep in deps {
            dependents.entry(dep.clone()).or_default().push(key.clone());
        }
    }

    let mut ready: BTreeSet<CrateKey> = BTreeSet::new();
    for (key, deg) in &in_degree {
        if *deg == 0 {
            ready.insert(key.clone());
        }
    }

    let mut order = Vec::with_capacity(edges.len());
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

    if order.len() != edges.len() {
        return Err(ShedError::CrateCycleDetected {
            cycle: edges.keys().map(format_crate_key).collect(),
        });
    }

    Ok(order)
}

fn select_roots(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
) -> Result<Vec<String>, ShedError> {
    if !requested_roots.is_empty() {
        let mut selected = BTreeSet::new();
        for r in requested_roots {
            if find_workspace_package(ws, r).is_none() {
                return Err(ShedError::UnknownRoot { root: r.clone() });
            }
            selected.insert(r.clone());
        }
        return Ok(selected.into_iter().collect());
    }

    let mut all = BTreeSet::new();
    if let Some(ref root_pkg) = ws.root_package {
        all.insert(root_pkg.id.clone());
    }
    for id in ws.members.keys() {
        all.insert(id.clone());
    }
    if all.is_empty() {
        return Err(ShedError::NoRoots);
    }
    Ok(all.into_iter().collect())
}

fn find_workspace_package<'a>(ws: &'a LoadedWorkspace, id: &str) -> Option<&'a PackageManifest> {
    if let Some(ref root_pkg) = ws.root_package {
        if root_pkg.id == id {
            return Some(root_pkg);
        }
    }
    ws.members.get(id)
}

fn resolve_single_dependency(
    ws: &LoadedWorkspace,
    requester: &str,
    dep_id: &str,
    spec: &DependencySpec,
) -> Result<PackageManifest, ShedError> {
    match &spec.source {
        DependencySource::Workspace => find_workspace_package(ws, dep_id)
            .cloned()
            .ok_or_else(|| ShedError::MissingDependency {
                requester: requester.to_string(),
                dependency: dep_id.to_string(),
                source: "workspace".to_string(),
            }),
        DependencySource::Path(rel_path) => {
            let segs: Vec<String> = rel_path.split('/').map(|s| s.to_string()).collect();
            let mut manifest_segs = segs.clone();
            manifest_segs.push("Shed.toml".to_string());
            let manifest_rel = segments_to_posix(&manifest_segs);
            let abs_manifest = check_symlink_containment(
                &ws.root_dir,
                &manifest_segs,
                &manifest_rel,
                "dependencies.path",
                rel_path,
                "workspace",
            )?;
            if !abs_manifest.is_file() {
                return Err(ShedError::MissingDependency {
                    requester: requester.to_string(),
                    dependency: dep_id.to_string(),
                    source: format!("path:{}", rel_path),
                });
            }
            load_member_manifest(&ws.root_dir, &segs)
        }
        DependencySource::Registry(reg_id) => {
            let reg = ws
                .registries
                .get(reg_id)
                .ok_or_else(|| ShedError::UnknownRegistry {
                    package_id: requester.to_string(),
                    dependency: dep_id.to_string(),
                    registry: reg_id.clone(),
                })?;
            let mut segs: Vec<String> = reg.path.split('/').map(|s| s.to_string()).collect();
            for part in dep_id.split('/') {
                segs.push(part.to_string());
            }
            segs.push(spec.version.to_string());

            let mut manifest_segs = segs.clone();
            manifest_segs.push("Shed.toml".to_string());
            let manifest_rel = segments_to_posix(&manifest_segs);
            let abs_manifest = check_symlink_containment(
                &ws.root_dir,
                &manifest_segs,
                &manifest_rel,
                "dependencies.registry",
                &manifest_rel,
                "workspace",
            )?;
            if !abs_manifest.is_file() {
                return Err(ShedError::MissingDependency {
                    requester: requester.to_string(),
                    dependency: dep_id.to_string(),
                    source: format!("registry:{}", reg_id),
                });
            }
            load_member_manifest(&ws.root_dir, &segs)
        }
    }
}

fn conflict_for_sources(
    dependency: String,
    first_requester: String,
    first: &DependencySource,
    second_requester: String,
    second: &DependencySource,
) -> ShedError {
    if let (DependencySource::Registry(r1), DependencySource::Registry(r2)) = (first, second) {
        ShedError::RegistryConflict {
            dependency,
            first_requester,
            first_registry: r1.clone(),
            second_requester,
            second_registry: r2.clone(),
        }
    } else {
        ShedError::SourceConflict {
            dependency,
            first_requester,
            first_source: first.to_string(),
            second_requester,
            second_source: second.to_string(),
        }
    }
}

fn detect_cycle(pkgs: &BTreeMap<String, PackageManifest>) -> Result<(), ShedError> {
    let mut color: BTreeMap<String, u8> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();

    for id in pkgs.keys() {
        if *color.get(id).unwrap_or(&0) == 0 {
            dfs_cycle(id, pkgs, &mut color, &mut stack)?;
        }
    }
    Ok(())
}

fn dfs_cycle(
    node: &str,
    pkgs: &BTreeMap<String, PackageManifest>,
    color: &mut BTreeMap<String, u8>,
    stack: &mut Vec<String>,
) -> Result<(), ShedError> {
    color.insert(node.to_string(), 1);
    stack.push(node.to_string());

    if let Some(pkg) = pkgs.get(node) {
        for dep in pkg.dependencies.keys() {
            match *color.get(dep).unwrap_or(&0) {
                0 => dfs_cycle(dep, pkgs, color, stack)?,
                1 => {
                    let start = stack.iter().position(|x| x == dep).unwrap_or(0);
                    let mut cycle = stack[start..].to_vec();
                    cycle.push(dep.clone());
                    return Err(ShedError::CycleDetected { cycle });
                }
                _ => {}
            }
        }
    }

    stack.pop();
    color.insert(node.to_string(), 2);
    Ok(())
}

fn topological_order(pkgs: &BTreeMap<String, PackageManifest>) -> Result<Vec<String>, ShedError> {
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (id, pkg) in pkgs {
        in_degree.insert(id.clone(), pkg.dependencies.len());
        dependents.entry(id.clone()).or_default();
        for dep_id in pkg.dependencies.keys() {
            dependents
                .entry(dep_id.clone())
                .or_default()
                .push(id.clone());
        }
    }

    let mut ready: BTreeSet<String> = BTreeSet::new();
    for (id, deg) in &in_degree {
        if *deg == 0 {
            ready.insert(id.clone());
        }
    }

    let mut order = Vec::with_capacity(pkgs.len());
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

    if order.len() != pkgs.len() {
        // Fallback guard; detect_cycle already catches cycles before topological_order runs.
        return Err(ShedError::CycleDetected {
            cycle: pkgs.keys().cloned().collect(),
        });
    }

    Ok(order)
}
