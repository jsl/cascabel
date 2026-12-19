use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::error::ShedError;
use crate::manifest::{
    load_member_manifest, validate_toolchain, ContractLockStatus, DependencySource, DependencySpec,
    LoadedWorkspace, PackageKind, PackageManifest, ToolchainReport, Version,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphPlan {
    pub roots: Vec<String>,
    pub toolchain: ToolchainReport,
    pub packages: Vec<PlannedPackage>,
    /// A graph plan can never authorize publishing.
    pub authorizes_publish: bool,
    /// A graph plan can never claim verification.
    pub claims_verified: bool,
    /// A graph plan is never a signed attestation.
    pub signed: bool,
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

    // Seed global crate ownership from all declared workspace packages so even an external
    // path/registry dependency cannot collide with a workspace crate name.
    if let Some(ref root_pkg) = ws.root_package {
        crate_owners.insert(root_pkg.crate_name.clone(), root_pkg.id.clone());
    }
    for (id, pkg) in &ws.members {
        crate_owners.insert(pkg.crate_name.clone(), id.clone());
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
            if let Some(owner_id) = crate_owners.get(&loaded.crate_name) {
                if owner_id != &loaded.id {
                    return Err(ShedError::DuplicateCrateName {
                        crate_name: loaded.crate_name.clone(),
                        first_id: owner_id.clone(),
                        second_id: loaded.id.clone(),
                    });
                }
            } else {
                crate_owners.insert(loaded.crate_name.clone(), loaded.id.clone());
            }

            resolved_sources.insert(dep_id.clone(), dep_spec.source.clone());
            resolved_pkgs.insert(dep_id.clone(), loaded);
            queue.push_back(dep_id);
        }
    }

    detect_cycle(&resolved_pkgs)?;
    let order = topological_order(&resolved_pkgs)?;

    let mut packages = Vec::with_capacity(order.len());
    for pkg_id in order {
        let pkg = &resolved_pkgs[&pkg_id];
        let src = resolved_sources[&pkg_id].clone();
        let (contract_status, contract_lock, contract_items) = match &pkg.contracts {
            Some(c) => (c.status, c.lock.clone(), c.items),
            None => (ContractLockStatus::None, None, None),
        };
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
        });
    }

    let plan = GraphPlan {
        roots,
        toolchain,
        packages,
        authorizes_publish: false,
        claims_verified: false,
        signed: false,
    };

    Ok((plan, resolved_pkgs))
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
