//! Opt-in versioned JSON outcome (`--format json-v2`) for `shed plan` and `shed verify`.
//!
//! Preserves all legacy text/TOML/JSON v1 behavior untouched. When `--format json-v2` is selected:
//! - Exactly one JSON object is written to stdout (including on expected operational failures).
//! - Process exit code matches `exit_code` (`0` for `ok`, `1` for `blocked` or `failed`).
//! - On failure, stderr carries a single bounded, sanitized summary line (`<= 512` bytes).
//! - Planning and verification preflight never infer approval (`approved_for_use: false`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

use crate::error::ShedError;
use crate::format::{json_quote, push_json_string_array};
use crate::graph::{resolve_plan, GraphPlan, PlannedCrate, PlannedPackage};
use crate::manifest::{
    load_workspace, validate_toolchain, ContractLockStatus, LoadedWorkspace, PackageKind,
    ToolchainReport,
};
use crate::verify::{parse_and_check_contracts_lock_content, VerifiedLockInfo};

pub const OUTCOME_SCHEMA: u32 = 2;
pub const OUTCOME_KIND: &str = "shed-outcome";
pub const MAX_MESSAGE_BYTES: usize = 384;
pub const MAX_STDERR_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeCommand {
    Plan,
    Verify,
}

impl OutcomeCommand {
    pub fn as_str(&self) -> &'static str {
        match self {
            OutcomeCommand::Plan => "plan",
            OutcomeCommand::Verify => "verify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomePhase {
    Manifest,
    Toolchain,
    Plan,
    VerifyPreflight,
}

impl OutcomePhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            OutcomePhase::Manifest => "manifest",
            OutcomePhase::Toolchain => "toolchain",
            OutcomePhase::Plan => "plan",
            OutcomePhase::VerifyPreflight => "verify-preflight",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockerPhase {
    Contracts,
    Manifest,
    Plan,
    Policy,
    Source,
    Toolchain,
    Verify,
}

impl BlockerPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            BlockerPhase::Contracts => "contracts",
            BlockerPhase::Manifest => "manifest",
            BlockerPhase::Plan => "plan",
            BlockerPhase::Policy => "policy",
            BlockerPhase::Source => "source",
            BlockerPhase::Toolchain => "toolchain",
            BlockerPhase::Verify => "verify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeStatus {
    Ok,
    Blocked,
    Failed,
}

impl OutcomeStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            OutcomeStatus::Ok => "ok",
            OutcomeStatus::Blocked => "blocked",
            OutcomeStatus::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OutcomeReason {
    Ok,
    MissingPackage,
    UnsupportedCapability,
    MissingEvidence,
    StaleInputs,
    HumanReviewRequired,
    ToolUnavailable,
    ProofFailure,
    InvalidManifest,
    DependencyCycle,
    DependencyConflict,
    IoError,
}

impl OutcomeReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            OutcomeReason::Ok => "ok",
            OutcomeReason::MissingPackage => "missing_package",
            OutcomeReason::UnsupportedCapability => "unsupported_capability",
            OutcomeReason::MissingEvidence => "missing_evidence",
            OutcomeReason::StaleInputs => "stale_inputs",
            OutcomeReason::HumanReviewRequired => "human_review_required",
            OutcomeReason::ToolUnavailable => "tool_unavailable",
            OutcomeReason::ProofFailure => "proof_failure",
            OutcomeReason::InvalidManifest => "invalid_manifest",
            OutcomeReason::DependencyCycle => "dependency_cycle",
            OutcomeReason::DependencyConflict => "dependency_conflict",
            OutcomeReason::IoError => "io_error",
        }
    }

    pub fn outcome_status(&self) -> OutcomeStatus {
        match self {
            OutcomeReason::Ok => OutcomeStatus::Ok,
            OutcomeReason::MissingPackage
            | OutcomeReason::UnsupportedCapability
            | OutcomeReason::MissingEvidence
            | OutcomeReason::StaleInputs
            | OutcomeReason::HumanReviewRequired
            | OutcomeReason::ToolUnavailable
            | OutcomeReason::DependencyCycle
            | OutcomeReason::DependencyConflict => OutcomeStatus::Blocked,
            OutcomeReason::ProofFailure
            | OutcomeReason::InvalidManifest
            | OutcomeReason::IoError => OutcomeStatus::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextAction {
    pub kind: &'static str,
    pub target: Option<String>,
    pub requires_human: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub phase: BlockerPhase,
    pub reason: OutcomeReason,
    pub package_id: Option<String>,
    pub crate_id: Option<String>,
    pub shortest_path: Vec<String>,
    pub message: String,
    pub next_action: NextAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofScope {
    pub mode: &'static str,
    pub proof_verdict: &'static str,
    pub claims_verified: bool,
    pub authorizes_publish: bool,
    pub signed: bool,
    pub approved_for_use: bool,
    pub platform_evidence: Vec<String>,
    pub contract_locks_checked: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeData {
    Plan {
        packages: Vec<PlannedPackage>,
        crates: Vec<PlannedCrate>,
    },
    Verify {
        contract_locks_checked: BTreeMap<String, VerifiedLockInfo>,
        packages: Vec<PlannedPackage>,
        crates: Vec<PlannedCrate>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeReport {
    pub schema: u32,
    pub kind: &'static str,
    pub command: OutcomeCommand,
    pub phase: OutcomePhase,
    pub outcome: OutcomeStatus,
    pub ok: bool,
    pub exit_code: i32,
    pub reason: OutcomeReason,
    pub shortest_path: Vec<String>,
    pub blockers: Vec<Blocker>,
    pub proof_scope: ProofScope,
    pub next_action: NextAction,
    pub roots: Vec<String>,
    pub toolchain: Option<ToolchainReport>,
    pub data: Option<OutcomeData>,
}

/// Execute `shed plan --format json-v2` from a manifest path.
pub fn plan_outcome_from_path(manifest_path: &Path, requested_roots: &[String]) -> OutcomeReport {
    let sorted_roots = sorted_unique(requested_roots);
    let ws = match load_workspace(manifest_path) {
        Ok(ws) => ws,
        Err(err) => {
            return failure_report(
                OutcomeCommand::Plan,
                OutcomePhase::Manifest,
                sorted_roots,
                None,
                manifest_load_blocker(&err),
                0,
            );
        }
    };
    plan_outcome(&ws, requested_roots)
}

/// Execute `shed plan --format json-v2` on an already-loaded workspace.
pub fn plan_outcome(ws: &LoadedWorkspace, requested_roots: &[String]) -> OutcomeReport {
    let sorted_roots = sorted_unique(requested_roots);
    let toolchain = match validate_toolchain(ws, None, None) {
        Ok(tc) => tc,
        Err(err) => {
            return failure_report(
                OutcomeCommand::Plan,
                OutcomePhase::Toolchain,
                sorted_roots,
                None,
                blocker_from_error(&err, Vec::new()),
                0,
            );
        }
    };
    let (plan, _) = match resolve_plan(ws, requested_roots) {
        Ok(res) => res,
        Err(err) => {
            return failure_report(
                OutcomeCommand::Plan,
                OutcomePhase::Plan,
                sorted_roots,
                Some(toolchain),
                blocker_from_error(&err, Vec::new()),
                0,
            );
        }
    };
    let roots = plan.roots.clone();
    let tc = plan.toolchain.clone();
    OutcomeReport {
        schema: OUTCOME_SCHEMA,
        kind: OUTCOME_KIND,
        command: OutcomeCommand::Plan,
        phase: OutcomePhase::Plan,
        outcome: OutcomeStatus::Ok,
        ok: true,
        exit_code: 0,
        reason: OutcomeReason::Ok,
        shortest_path: Vec::new(),
        blockers: Vec::new(),
        proof_scope: ProofScope {
            mode: "plan-only",
            proof_verdict: "not-run",
            claims_verified: false,
            authorizes_publish: false,
            signed: false,
            approved_for_use: false,
            platform_evidence: Vec::new(),
            contract_locks_checked: 0,
        },
        next_action: NextAction {
            kind: "run_verify_preflight",
            target: None,
            requires_human: false,
            summary: "Run Shed verification preflight on the resolved graph; planning does not verify or approve packages.".to_string(),
        },
        roots,
        toolchain: Some(tc),
        data: Some(OutcomeData::Plan {
            packages: plan.packages,
            crates: plan.crates,
        }),
    }
}

/// Execute `shed verify --format json-v2` from a manifest path.
pub fn verify_outcome_from_path(manifest_path: &Path, requested_roots: &[String]) -> OutcomeReport {
    let sorted_roots = sorted_unique(requested_roots);
    let ws = match load_workspace(manifest_path) {
        Ok(ws) => ws,
        Err(err) => {
            return failure_report(
                OutcomeCommand::Verify,
                OutcomePhase::Manifest,
                sorted_roots,
                None,
                manifest_load_blocker(&err),
                0,
            );
        }
    };
    verify_outcome(&ws, requested_roots)
}

/// Execute `shed verify --format json-v2` on an already-loaded workspace, collecting all
/// independent policy, source-root, and contract-lock blockers across the resolved graph.
pub fn verify_outcome(ws: &LoadedWorkspace, requested_roots: &[String]) -> OutcomeReport {
    let sorted_roots = sorted_unique(requested_roots);
    let toolchain = match validate_toolchain(ws, None, None) {
        Ok(tc) => tc,
        Err(err) => {
            return failure_report(
                OutcomeCommand::Verify,
                OutcomePhase::Toolchain,
                sorted_roots,
                None,
                blocker_from_error(&err, Vec::new()),
                0,
            );
        }
    };
    let (plan, resolved_pkgs) = match resolve_plan(ws, requested_roots) {
        Ok(res) => res,
        Err(err) => {
            return failure_report(
                OutcomeCommand::Verify,
                OutcomePhase::Plan,
                sorted_roots,
                Some(toolchain),
                blocker_from_error(&err, Vec::new()),
                0,
            );
        }
    };

    let shortest_paths = compute_shortest_paths(&plan);
    let mut contract_locks_checked: BTreeMap<String, VerifiedLockInfo> = BTreeMap::new();
    let mut blockers: Vec<Blocker> = Vec::new();
    let mut has_unlocked_rust_dialect = false;

    for planned in &plan.packages {
        let pkg = &resolved_pkgs[&planned.id];
        let path = shortest_paths.get(&pkg.id).cloned().unwrap_or_default();

        for krate in &pkg.crates {
            let label = pkg.crate_owner_label(krate);
            let crate_id = pkg.is_multi_crate().then(|| label.clone());

            if !ws.policy.allowed_kinds.contains(&krate.kind) {
                let kind_subject = if pkg.is_multi_crate() {
                    "crate"
                } else {
                    "package"
                };
                let err = ShedError::PolicyViolation {
                    package_id: label.clone(),
                    message: format!(
                        "{} kind '{}' is disallowed by consuming workspace policy",
                        kind_subject, krate.kind
                    ),
                };
                blockers.push(blocker_for_crate(&err, &pkg.id, crate_id.clone(), path.clone()));
            }

            let source_abs = pkg.abs_dir.join(&krate.source_root);
            if !source_abs.is_file() {
                let err = ShedError::MissingSourceRoot {
                    package_id: label.clone(),
                    source_root: krate.source_root.clone(),
                };
                blockers.push(blocker_for_crate(&err, &pkg.id, crate_id.clone(), path.clone()));
            }

            let requires_lock =
                ws.policy.require_contract_locks && krate.kind == PackageKind::PureRattle;
            let mut crate_lock_checked = false;

            match &krate.contracts {
                None => {
                    if requires_lock {
                        let err = ShedError::MissingRequiredContractLock {
                            package_id: label.clone(),
                            reason: "no [contracts] section declared while workspace policy requires contract locks".to_string(),
                        };
                        blockers.push(blocker_for_crate(
                            &err,
                            &pkg.id,
                            crate_id.clone(),
                            path.clone(),
                        ));
                    }
                }
                Some(ct) => match ct.status {
                    ContractLockStatus::CandidateUnreviewed => {
                        if requires_lock {
                            let err = ShedError::MissingRequiredContractLock {
                                package_id: label.clone(),
                                reason: "contract lock status is 'candidate-unreviewed' (human review required before locking)".to_string(),
                            };
                            blockers.push(blocker_for_crate(
                                &err,
                                &pkg.id,
                                crate_id.clone(),
                                path.clone(),
                            ));
                        }
                    }
                    ContractLockStatus::None => {
                        if requires_lock {
                            let err = ShedError::MissingRequiredContractLock {
                                package_id: label.clone(),
                                reason: "contract lock status is 'none' while workspace policy requires contract locks".to_string(),
                            };
                            blockers.push(blocker_for_crate(
                                &err,
                                &pkg.id,
                                crate_id.clone(),
                                path.clone(),
                            ));
                        }
                    }
                    ContractLockStatus::Locked => match ct.lock.as_deref() {
                        None => {
                            let err = ShedError::MissingRequiredContractLock {
                                package_id: label.clone(),
                                reason: "contracts.status is 'locked' without a lock file path"
                                    .to_string(),
                            };
                            blockers.push(blocker_for_crate(
                                &err,
                                &pkg.id,
                                crate_id.clone(),
                                path.clone(),
                            ));
                        }
                        Some(lock_rel) => {
                            let lock_abs = pkg.abs_dir.join(lock_rel);
                            if !lock_abs.is_file() {
                                let err = ShedError::MissingRequiredContractLock {
                                    package_id: label.clone(),
                                    reason: format!(
                                        "declared contract lock '{}' does not exist",
                                        lock_rel
                                    ),
                                };
                                blockers.push(blocker_for_crate(
                                    &err,
                                    &pkg.id,
                                    crate_id.clone(),
                                    path.clone(),
                                ));
                            } else {
                                match fs::read_to_string(&lock_abs) {
                                    Err(e) => {
                                        let err = ShedError::Io {
                                            path: lock_rel.to_string(),
                                            message: e.to_string(),
                                        };
                                        let target =
                                            crate_id.clone().or_else(|| Some(pkg.id.clone()));
                                        blockers.push(Blocker {
                                            phase: BlockerPhase::Contracts,
                                            reason: OutcomeReason::IoError,
                                            package_id: Some(pkg.id.clone()),
                                            crate_id: crate_id.clone(),
                                            shortest_path: path.clone(),
                                            message: sanitize_bounded(
                                                &err.to_string(),
                                                MAX_MESSAGE_BYTES,
                                            ),
                                            next_action: action_for_reason(
                                                OutcomeReason::IoError,
                                                target,
                                            ),
                                        });
                                    }
                                    Ok(content) => match parse_and_check_contracts_lock_content(
                                        &content,
                                        &label,
                                        &krate.crate_name,
                                        lock_rel,
                                        ct.items,
                                    ) {
                                        Ok(info) => {
                                            contract_locks_checked.insert(label.clone(), info);
                                            crate_lock_checked = true;
                                        }
                                        Err(err) => {
                                            blockers.push(blocker_for_crate(
                                                &err,
                                                &pkg.id,
                                                crate_id.clone(),
                                                path.clone(),
                                            ));
                                        }
                                    },
                                }
                            }
                        }
                    },
                },
            }
            if krate.kind == PackageKind::RustDialect && !crate_lock_checked {
                has_unlocked_rust_dialect = true;
            }
        }
    }

    let roots = plan.roots;
    let tc = plan.toolchain;
    let packages = plan.packages;
    let crates = plan.crates;
    let locks_checked = contract_locks_checked.len();
    let proof_verdict = if has_unlocked_rust_dialect {
        "unproved-rust-dialect"
    } else {
        "not-run-in-m0"
    };

    if blockers.is_empty() {
        let next_action = if has_unlocked_rust_dialect {
            NextAction {
                kind: "review_unproved_rust_dialect",
                target: None,
                requires_human: true,
                summary: "Experimental rust-dialect preflight checked no contract locks for one or more crates; no proof was run and this result does not approve the package for use or publication.".to_string(),
            }
        } else {
            NextAction {
                kind: "await_proof_and_review",
                target: None,
                requires_human: true,
                summary: "Preflight checks passed only; proofs have not run and this result does not approve the package for use or publication.".to_string(),
            }
        };
        OutcomeReport {
            schema: OUTCOME_SCHEMA,
            kind: OUTCOME_KIND,
            command: OutcomeCommand::Verify,
            phase: OutcomePhase::VerifyPreflight,
            outcome: OutcomeStatus::Ok,
            ok: true,
            exit_code: 0,
            reason: OutcomeReason::Ok,
            shortest_path: Vec::new(),
            blockers: Vec::new(),
            proof_scope: ProofScope {
                mode: "preflight-only",
                proof_verdict,
                claims_verified: false,
                authorizes_publish: false,
                signed: false,
                approved_for_use: false,
                platform_evidence: Vec::new(),
                contract_locks_checked: locks_checked,
            },
            next_action,
            roots,
            toolchain: Some(tc),
            data: Some(OutcomeData::Verify {
                contract_locks_checked,
                packages,
                crates,
            }),
        }
    } else {
        sort_blockers(&mut blockers);
        let primary = blockers[0].clone();
        OutcomeReport {
            schema: OUTCOME_SCHEMA,
            kind: OUTCOME_KIND,
            command: OutcomeCommand::Verify,
            phase: OutcomePhase::VerifyPreflight,
            outcome: primary.reason.outcome_status(),
            ok: false,
            exit_code: 1,
            reason: primary.reason,
            shortest_path: primary.shortest_path,
            blockers,
            proof_scope: ProofScope {
                mode: "preflight-only",
                proof_verdict: "not-run-in-m0",
                claims_verified: false,
                authorizes_publish: false,
                signed: false,
                approved_for_use: false,
                platform_evidence: Vec::new(),
                contract_locks_checked: locks_checked,
            },
            next_action: primary.next_action,
            roots,
            toolchain: Some(tc),
            data: None,
        }
    }
}

/// Compute the shortest dependency path from any requested root to every package in the plan.
/// Ties between equal-length paths are broken deterministically in lexicographical order.
pub fn compute_shortest_paths(plan: &GraphPlan) -> BTreeMap<String, Vec<String>> {
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pkg in &plan.packages {
        let mut deps = pkg.dependencies.clone();
        deps.sort();
        adj.insert(pkg.id.clone(), deps);
    }

    let mut roots = plan.roots.clone();
    roots.sort();
    roots.dedup();

    let mut paths: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut queue: VecDeque<Vec<String>> = VecDeque::new();
    for root in roots {
        if adj.contains_key(&root) && !paths.contains_key(&root) {
            let p = vec![root.clone()];
            paths.insert(root, p.clone());
            queue.push_back(p);
        }
    }

    while let Some(cur_path) = queue.pop_front() {
        let Some(cur) = cur_path.last() else {
            continue;
        };
        if let Some(deps) = adj.get(cur) {
            for dep in deps {
                if !paths.contains_key(dep) {
                    let mut next = cur_path.clone();
                    next.push(dep.clone());
                    paths.insert(dep.clone(), next.clone());
                    queue.push_back(next);
                }
            }
        }
    }

    paths
}

/// Classify a `ShedError` into `(BlockerPhase, OutcomeReason, target_package_or_crate_id)`.
pub fn classify_error(err: &ShedError) -> (BlockerPhase, OutcomeReason, Option<String>) {
    let (phase, reason, target, _) = describe_error(err);
    (phase, reason, target)
}

/// Return the typed, non-executable `NextAction` recommended for a `ShedError`.
pub fn next_action_for_error(err: &ShedError) -> NextAction {
    let (_, reason, target, custom_action) = describe_error(err);
    custom_action.unwrap_or_else(|| action_for_reason(reason, target))
}

fn describe_error(
    err: &ShedError,
) -> (BlockerPhase, OutcomeReason, Option<String>, Option<NextAction>) {
    match err {
        ShedError::Io { path, message } => {
            let lower = message.to_ascii_lowercase();
            let is_missing = lower.contains("no such file")
                || lower.contains("not found")
                || lower.contains("does not exist");
            if is_missing && path.ends_with("Shed.toml") {
                (
                    BlockerPhase::Manifest,
                    OutcomeReason::MissingPackage,
                    None,
                    None,
                )
            } else {
                (BlockerPhase::Manifest, OutcomeReason::IoError, None, None)
            }
        }
        ShedError::InvalidSchema { .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::UnsupportedCapability,
            None,
            None,
        ),
        ShedError::TomlParse { .. }
        | ShedError::UnknownKey { .. }
        | ShedError::MissingField { .. }
        | ShedError::InvalidFieldType { .. }
        | ShedError::InvalidFieldValue { .. }
        | ShedError::InvalidPackageId { .. }
        | ShedError::InvalidCrateName { .. }
        | ShedError::InvalidVersion { .. }
        | ShedError::InvalidBazelTarget { .. }
        | ShedError::PathEscapesBoundary { .. }
        | ShedError::DuplicateMember { .. }
        | ShedError::NoRoots => (
            BlockerPhase::Manifest,
            OutcomeReason::InvalidManifest,
            None,
            None,
        ),
        ShedError::DuplicatePackageId { id, .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::DependencyConflict,
            Some(id.clone()),
            None,
        ),
        ShedError::DuplicateCrateName { second_id, .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::DependencyConflict,
            Some(second_id.clone()),
            None,
        ),
        ShedError::UnknownRegistry { package_id, .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::UnsupportedCapability,
            Some(package_id.clone()),
            None,
        ),
        ShedError::MissingDependency { dependency, .. } => (
            BlockerPhase::Plan,
            OutcomeReason::MissingPackage,
            Some(dependency.clone()),
            None,
        ),
        ShedError::DependencyIdentityMismatch { expected_id, .. } => (
            BlockerPhase::Plan,
            OutcomeReason::InvalidManifest,
            Some(expected_id.clone()),
            None,
        ),
        ShedError::VersionMismatch { dependency, .. }
        | ShedError::VersionConflict { dependency, .. }
        | ShedError::SourceConflict { dependency, .. }
        | ShedError::RegistryConflict { dependency, .. } => (
            BlockerPhase::Plan,
            OutcomeReason::DependencyConflict,
            Some(dependency.clone()),
            None,
        ),
        ShedError::CycleDetected { cycle } => (
            BlockerPhase::Plan,
            OutcomeReason::DependencyCycle,
            cycle.first().cloned(),
            None,
        ),
        ShedError::UnknownRoot { root } => (
            BlockerPhase::Plan,
            OutcomeReason::MissingPackage,
            Some(root.clone()),
            None,
        ),
        ShedError::ToolchainMismatch { .. } => (
            BlockerPhase::Toolchain,
            OutcomeReason::StaleInputs,
            None,
            None,
        ),
        ShedError::ToolchainInvalid { .. } => (
            BlockerPhase::Toolchain,
            OutcomeReason::InvalidManifest,
            None,
            None,
        ),
        ShedError::PolicyViolation { package_id, .. } => (
            BlockerPhase::Policy,
            OutcomeReason::UnsupportedCapability,
            Some(package_id.clone()),
            None,
        ),
        ShedError::MissingSourceRoot { package_id, .. } => (
            BlockerPhase::Source,
            OutcomeReason::MissingEvidence,
            Some(package_id.clone()),
            None,
        ),
        ShedError::MissingRequiredContractLock { package_id, reason } => {
            let outcome_reason = if reason.contains("candidate-unreviewed") {
                OutcomeReason::HumanReviewRequired
            } else {
                OutcomeReason::MissingEvidence
            };
            (
                BlockerPhase::Contracts,
                outcome_reason,
                Some(package_id.clone()),
                None,
            )
        }
        ShedError::InvalidContractLock { package_id, .. } => (
            BlockerPhase::Contracts,
            OutcomeReason::StaleInputs,
            Some(package_id.clone()),
            None,
        ),
        ShedError::Serialize { .. } => (BlockerPhase::Manifest, OutcomeReason::IoError, None, None),
        ShedError::InvalidArchive { .. }
        | ShedError::AmbiguousStageDir { .. }
        | ShedError::AmbiguousArchiveDir { .. } => (
            BlockerPhase::Verify,
            OutcomeReason::InvalidManifest,
            None,
            None,
        ),
        ShedError::InvalidLockfile { .. } => (
            BlockerPhase::Contracts,
            OutcomeReason::InvalidManifest,
            None,
            None,
        ),
        ShedError::LockDrift { .. } | ShedError::StageDrift { .. } => (
            BlockerPhase::Contracts,
            OutcomeReason::StaleInputs,
            None,
            None,
        ),
        ShedError::ArchiveDigestMismatch { package_id, .. }
        | ShedError::ArchiveDrift { package_id, .. } => (
            BlockerPhase::Contracts,
            OutcomeReason::StaleInputs,
            Some(package_id.clone()),
            None,
        ),
        ShedError::UndeclaredSubpackage { package_id, .. }
        | ShedError::UnexpectedSourceFile { package_id, .. }
        | ShedError::SymlinkNotAllowed { package_id, .. }
        | ShedError::ExcludedRequiredFile { package_id, .. } => (
            BlockerPhase::Policy,
            OutcomeReason::UnsupportedCapability,
            Some(package_id.clone()),
            None,
        ),
        ShedError::Refused { .. } => (
            BlockerPhase::Policy,
            OutcomeReason::UnsupportedCapability,
            None,
            None,
        ),
        ShedError::OverlappingCrateRoots { .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::InvalidManifest,
            None,
            Some(NextAction {
                kind: "separate_crate_roots",
                target: None,
                requires_human: false,
                summary: "Move each [[crates]] entry into its own non-overlapping source_root directory.".to_string(),
            }),
        ),
        ShedError::DuplicateCrateTarget { target, .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::DependencyConflict,
            None,
            Some(NextAction {
                kind: "resolve_duplicate_crate_target",
                target: Some(target.clone()),
                requires_human: false,
                summary: "Assign a distinct bazel_target to each [[crates]] entry in the package.".to_string(),
            }),
        ),
        ShedError::DuplicateLocalCrateName { name, .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::DependencyConflict,
            None,
            Some(NextAction {
                kind: "rename_duplicate_crate",
                target: Some(name.clone()),
                requires_human: false,
                summary: "Give each [[crates]] entry a unique local name within the package.".to_string(),
            }),
        ),
        ShedError::MissingLocalCrateDependency {
            package_id,
            dependency,
            ..
        } => {
            let target = format!("{}#{}", package_id, dependency);
            (
                BlockerPhase::Plan,
                OutcomeReason::MissingPackage,
                Some(target.clone()),
                Some(NextAction {
                    kind: "fix_local_crate_dependency",
                    target: Some(target),
                    requires_human: false,
                    summary: "Add the missing local crate to [[crates]] or update deps to an existing local crate name.".to_string(),
                }),
            )
        }
        ShedError::UndeclaredExternalDependency {
            external_package, ..
        } => (
            BlockerPhase::Plan,
            OutcomeReason::MissingPackage,
            Some(external_package.clone()),
            Some(NextAction {
                kind: "declare_external_dependency",
                target: Some(external_package.clone()),
                requires_human: false,
                summary: "Declare the referenced external package in [dependencies] or remove it from external_deps.".to_string(),
            }),
        ),
        ShedError::MissingCrateTarget {
            package_id, export, ..
        } => {
            let target = format!("{}#{}", package_id, export);
            (
                BlockerPhase::Plan,
                OutcomeReason::MissingPackage,
                Some(target.clone()),
                Some(NextAction {
                    kind: "use_public_export",
                    target: Some(target),
                    requires_human: false,
                    summary: "Reference an existing public export of the target package.".to_string(),
                }),
            )
        }
        ShedError::PrivateCrateDependency {
            package_id,
            crate_name,
            ..
        } => {
            let target = format!("{}#{}", package_id, crate_name);
            (
                BlockerPhase::Policy,
                OutcomeReason::UnsupportedCapability,
                Some(target.clone()),
                Some(NextAction {
                    kind: "use_public_export",
                    target: Some(target),
                    requires_human: false,
                    summary: "Depend on a public export of the target package instead of a private helper crate.".to_string(),
                }),
            )
        }
        ShedError::NoPublicExports { package_id, .. } => (
            BlockerPhase::Policy,
            OutcomeReason::UnsupportedCapability,
            Some(package_id.clone()),
            Some(NextAction {
                kind: "review_policy_or_capability",
                target: Some(package_id.clone()),
                requires_human: true,
                summary: "The target package exposes no public crates; review the dependency or expose a public export.".to_string(),
            }),
        ),
        ShedError::AmbiguousPackageExport {
            package_id,
            available,
            ..
        } => {
            let exports = available.join(", ");
            let summary = sanitize_bounded(
                &format!(
                    "Select an explicit '#<export>' or set package.default_export (available: {}).",
                    exports
                ),
                MAX_MESSAGE_BYTES,
            );
            (
                BlockerPhase::Plan,
                OutcomeReason::DependencyConflict,
                Some(package_id.clone()),
                Some(NextAction {
                    kind: "select_crate_export",
                    target: Some(package_id.clone()),
                    requires_human: false,
                    summary,
                }),
            )
        }
        ShedError::CrateExportNotSelected {
            package_id, export, ..
        } => {
            let target = format!("{}#{}", package_id, export);
            (
                BlockerPhase::Plan,
                OutcomeReason::DependencyConflict,
                Some(target.clone()),
                Some(NextAction {
                    kind: "select_crate_export",
                    target: Some(target),
                    requires_human: false,
                    summary: "Add the requested public export to [dependencies].exports or depend on a selected export.".to_string(),
                }),
            )
        }
        ShedError::CrateCycleDetected { cycle } => {
            let target = cycle.first().cloned();
            (
                BlockerPhase::Plan,
                OutcomeReason::DependencyCycle,
                target.clone(),
                Some(NextAction {
                    kind: "break_dependency_cycle",
                    target,
                    requires_human: false,
                    summary: "Remove the cycle from the crate dependency graph.".to_string(),
                }),
            )
        }
        ShedError::InvalidExportRef { .. } => (
            BlockerPhase::Manifest,
            OutcomeReason::InvalidManifest,
            None,
            Some(NextAction {
                kind: "fix_manifest",
                target: None,
                requires_human: false,
                summary: "Fix the external crate reference syntax ('publisher/name' or 'publisher/name#export').".to_string(),
            }),
        ),
        ShedError::VerificationFailed { stage, message } => {
            let lower = message.to_ascii_lowercase();
            let tool_missing = *stage == "tool"
                || (lower.contains("failed to run")
                    && (lower.contains("no such file") || lower.contains("not found")));
            if tool_missing {
                (
                    BlockerPhase::Verify,
                    OutcomeReason::ToolUnavailable,
                    None,
                    None,
                )
            } else {
                (
                    BlockerPhase::Verify,
                    OutcomeReason::ProofFailure,
                    None,
                    None,
                )
            }
        }
    }
}

pub fn action_for_reason(reason: OutcomeReason, target: Option<String>) -> NextAction {
    let (kind, requires_human, summary) = match reason {
        OutcomeReason::Ok => (
            "none",
            false,
            "No blocking action required.",
        ),
        OutcomeReason::MissingPackage => (
            "add_or_fix_package",
            false,
            "Verify the requested package identifier or supply the missing package in the workspace.",
        ),
        OutcomeReason::UnsupportedCapability => (
            "review_policy_or_capability",
            true,
            "Review the unsupported capability, schema, or workspace policy restriction.",
        ),
        OutcomeReason::MissingEvidence => (
            "supply_missing_evidence",
            false,
            "Provide the missing source root, contract lock declaration, or lock file.",
        ),
        OutcomeReason::StaleInputs => (
            "refresh_stale_inputs",
            false,
            "Reconcile the stale toolchain pin or contract lock metadata with current inputs.",
        ),
        OutcomeReason::HumanReviewRequired => (
            "request_human_review",
            true,
            "Stop and request human review of the candidate contract lock before proceeding.",
        ),
        OutcomeReason::ToolUnavailable => (
            "install_required_tool",
            true,
            "Ensure the required external toolchain executable is available in this environment.",
        ),
        OutcomeReason::ProofFailure => (
            "inspect_proof_failure",
            true,
            "Inspect the local verification failure details before retrying.",
        ),
        OutcomeReason::InvalidManifest => (
            "fix_manifest",
            false,
            "Fix the invalid manifest field or workspace configuration.",
        ),
        OutcomeReason::DependencyCycle => (
            "break_dependency_cycle",
            false,
            "Remove the cycle from the package dependency graph.",
        ),
        OutcomeReason::DependencyConflict => (
            "resolve_dependency_conflict",
            false,
            "Align conflicting dependency versions, sources, or registries.",
        ),
        OutcomeReason::IoError => (
            "inspect_io_error",
            false,
            "Check file readability and local path permissions.",
        ),
    };
    NextAction {
        kind,
        target,
        requires_human,
        summary: summary.to_string(),
    }
}

fn manifest_load_blocker(err: &ShedError) -> Blocker {
    let mut blocker = blocker_from_error(err, Vec::new());
    if let ShedError::Io { message, .. } = err {
        let lower = message.to_ascii_lowercase();
        if lower.contains("no such file")
            || lower.contains("not found")
            || lower.contains("does not exist")
        {
            blocker.reason = OutcomeReason::MissingPackage;
            blocker.next_action = action_for_reason(OutcomeReason::MissingPackage, None);
        }
    }
    blocker
}

fn blocker_from_error(err: &ShedError, shortest_path: Vec<String>) -> Blocker {
    let (phase, reason, target, custom_action) = describe_error(err);
    let (package_id, crate_id) = split_package_and_crate(target.as_deref());
    let next_action = custom_action.unwrap_or_else(|| action_for_reason(reason, target));
    Blocker {
        phase,
        reason,
        package_id,
        crate_id,
        shortest_path,
        message: sanitize_bounded(&err.to_string(), MAX_MESSAGE_BYTES),
        next_action,
    }
}

fn blocker_for_crate(
    err: &ShedError,
    pkg_id: &str,
    crate_id: Option<String>,
    shortest_path: Vec<String>,
) -> Blocker {
    let (phase, reason, target, custom_action) = describe_error(err);
    let action_target = crate_id.clone().or(target).or_else(|| Some(pkg_id.to_string()));
    let next_action = custom_action.unwrap_or_else(|| action_for_reason(reason, action_target));
    Blocker {
        phase,
        reason,
        package_id: Some(pkg_id.to_string()),
        crate_id,
        shortest_path,
        message: sanitize_bounded(&err.to_string(), MAX_MESSAGE_BYTES),
        next_action,
    }
}

fn split_package_and_crate(target: Option<&str>) -> (Option<String>, Option<String>) {
    match target {
        None => (None, None),
        Some(raw) => match raw.split_once('#') {
            Some((pkg, _krate)) => (Some(pkg.to_string()), Some(raw.to_string())),
            None => (Some(raw.to_string()), None),
        },
    }
}

fn failure_report(
    command: OutcomeCommand,
    phase: OutcomePhase,
    roots: Vec<String>,
    toolchain: Option<ToolchainReport>,
    blocker: Blocker,
    contract_locks_checked: usize,
) -> OutcomeReport {
    let (mode, proof_verdict) = match command {
        OutcomeCommand::Plan => ("plan-only", "not-run"),
        OutcomeCommand::Verify => ("preflight-only", "not-run-in-m0"),
    };
    let outcome = blocker.reason.outcome_status();
    let reason = blocker.reason;
    let shortest_path = blocker.shortest_path.clone();
    let next_action = blocker.next_action.clone();
    OutcomeReport {
        schema: OUTCOME_SCHEMA,
        kind: OUTCOME_KIND,
        command,
        phase,
        outcome,
        ok: false,
        exit_code: 1,
        reason,
        shortest_path,
        blockers: vec![blocker],
        proof_scope: ProofScope {
            mode,
            proof_verdict,
            claims_verified: false,
            authorizes_publish: false,
            signed: false,
            approved_for_use: false,
            platform_evidence: Vec::new(),
            contract_locks_checked,
        },
        next_action,
        roots,
        toolchain,
        data: None,
    }
}

fn sort_blockers(blockers: &mut [Blocker]) {
    blockers.sort_by(|a, b| {
        a.shortest_path
            .len()
            .cmp(&b.shortest_path.len())
            .then_with(|| a.shortest_path.cmp(&b.shortest_path))
            .then_with(|| {
                a.package_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.package_id.as_deref().unwrap_or(""))
            })
            .then_with(|| {
                a.crate_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.crate_id.as_deref().unwrap_or(""))
            })
            .then_with(|| a.reason.as_str().cmp(b.reason.as_str()))
            .then_with(|| a.phase.as_str().cmp(b.phase.as_str()))
            .then_with(|| a.message.cmp(&b.message))
    });
}

fn sorted_unique(items: &[String]) -> Vec<String> {
    let set: BTreeSet<String> = items.iter().cloned().collect();
    set.into_iter().collect()
}

/// Replace control characters with spaces and truncate safely on a UTF-8 char boundary.
pub fn sanitize_bounded(raw: &str, max_bytes: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(max_bytes));
    let mut last_was_space = false;
    for ch in raw.chars() {
        if ch.is_control() {
            if !last_was_space && !cleaned.is_empty() {
                cleaned.push(' ');
                last_was_space = true;
            }
        } else {
            last_was_space = ch == ' ';
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let ellipsis = "...";
    if max_bytes <= ellipsis.len() {
        return ellipsis[..max_bytes].to_string();
    }
    let limit = max_bytes - ellipsis.len();
    let mut end = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        let next = idx + ch.len_utf8();
        if next > limit {
            break;
        }
        end = next;
    }
    format!("{}{}", trimmed[..end].trim_end(), ellipsis)
}

/// Render a bounded single-line human diagnostic for stderr on failure (`<= 512` bytes).
pub fn format_stderr_summary(report: &OutcomeReport) -> Option<String> {
    if report.ok {
        return None;
    }
    let count = report.blockers.len();
    let detail = if count == 0 {
        report.reason.as_str().to_string()
    } else if count == 1 {
        report.blockers[0].message.clone()
    } else {
        format!(
            "{} ({} blockers total)",
            report.blockers[0].message, count
        )
    };
    let line = format!(
        "shed {} {} [{}]: {}",
        report.command.as_str(),
        report.outcome.as_str(),
        report.reason.as_str(),
        detail
    );
    // Reserve 1 byte for the trailing newline so total emitted bytes <= MAX_STDERR_BYTES.
    Some(format!(
        "{}\n",
        sanitize_bounded(&line, MAX_STDERR_BYTES - 1)
    ))
}

/// Render `OutcomeReport` as deterministic pretty JSON with alphabetically sorted keys.
pub fn render_outcome_json(report: &OutcomeReport) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"blockers\": [");
    if !report.blockers.is_empty() {
        out.push('\n');
        for (idx, blocker) in report.blockers.iter().enumerate() {
            push_blocker_json(&mut out, blocker, 4);
            if idx + 1 < report.blockers.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ");
    }
    out.push_str("],\n");
    out.push_str(&format!(
        "  \"command\": {},\n",
        json_quote(report.command.as_str())
    ));
    out.push_str("  \"data\": ");
    match &report.data {
        None => out.push_str("null"),
        Some(OutcomeData::Plan { packages, crates }) => {
            let multi = packages.iter().any(|p| p.multi_crate);
            out.push_str("{\n");
            if multi {
                push_crates_field_json(&mut out, crates, 4);
                out.push_str(",\n");
            }
            push_packages_field_json(&mut out, packages, multi, 4);
            out.push_str("\n  }");
        }
        Some(OutcomeData::Verify {
            contract_locks_checked,
            packages,
            crates,
        }) => {
            let multi = packages.iter().any(|p| p.multi_crate);
            out.push_str("{\n    \"contract_locks_checked\": {");
            if !contract_locks_checked.is_empty() {
                out.push('\n');
                let total = contract_locks_checked.len();
                for (idx, (id, info)) in contract_locks_checked.iter().enumerate() {
                    out.push_str(&format!(
                        "      {}: {{\"items\": {}, \"path\": {}, \"specs\": {}, \"types\": {}}}",
                        json_quote(id),
                        info.items,
                        json_quote(&info.path),
                        info.specs,
                        info.types
                    ));
                    if idx + 1 < total {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str("    ");
            }
            out.push('}');
            if multi {
                out.push_str(",\n");
                push_crates_field_json(&mut out, crates, 4);
                out.push_str(",\n");
                push_packages_field_json(&mut out, packages, true, 4);
            }
            out.push_str("\n  }");
        }
    }
    out.push_str(",\n");
    out.push_str(&format!("  \"exit_code\": {},\n", report.exit_code));
    out.push_str(&format!("  \"kind\": {},\n", json_quote(report.kind)));
    out.push_str("  \"next_action\": ");
    push_next_action_json(&mut out, &report.next_action, 2);
    out.push_str(",\n");
    out.push_str(&format!("  \"ok\": {},\n", report.ok));
    out.push_str(&format!(
        "  \"outcome\": {},\n",
        json_quote(report.outcome.as_str())
    ));
    out.push_str(&format!(
        "  \"phase\": {},\n",
        json_quote(report.phase.as_str())
    ));
    out.push_str("  \"proof_scope\": ");
    push_proof_scope_json(&mut out, &report.proof_scope, 2);
    out.push_str(",\n");
    out.push_str(&format!(
        "  \"reason\": {},\n",
        json_quote(report.reason.as_str())
    ));
    out.push_str("  \"roots\": ");
    push_json_string_array(&mut out, &report.roots);
    out.push_str(",\n");
    out.push_str(&format!("  \"schema\": {},\n", report.schema));
    out.push_str("  \"shortest_path\": ");
    push_json_string_array(&mut out, &report.shortest_path);
    out.push_str(",\n");
    out.push_str("  \"toolchain\": ");
    match &report.toolchain {
        Some(tc) => push_toolchain_sorted_json(&mut out, tc, 2),
        None => out.push_str("null"),
    }
    out.push_str("\n}\n");
    out
}

fn push_blocker_json(out: &mut String, b: &Blocker, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str(&format!("{}{{\n", pad));
    if let Some(ref cid) = b.crate_id {
        out.push_str(&format!("{}\"crate_id\": {},\n", inner, json_quote(cid)));
    }
    out.push_str(&format!("{}\"message\": {},\n", inner, json_quote(&b.message)));
    out.push_str(&format!("{}\"next_action\": ", inner));
    push_next_action_json(out, &b.next_action, indent + 2);
    out.push_str(",\n");
    out.push_str(&format!(
        "{}\"package_id\": {},\n",
        inner,
        opt_json_string(&b.package_id)
    ));
    out.push_str(&format!(
        "{}\"phase\": {},\n",
        inner,
        json_quote(b.phase.as_str())
    ));
    out.push_str(&format!(
        "{}\"reason\": {},\n",
        inner,
        json_quote(b.reason.as_str())
    ));
    out.push_str(&format!("{}\"shortest_path\": ", inner));
    push_json_string_array(out, &b.shortest_path);
    out.push('\n');
    out.push_str(&format!("{}}}", pad));
}

fn push_next_action_json(out: &mut String, a: &NextAction, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str("{\n");
    out.push_str(&format!("{}\"kind\": {},\n", inner, json_quote(a.kind)));
    out.push_str(&format!(
        "{}\"requires_human\": {},\n",
        inner, a.requires_human
    ));
    out.push_str(&format!("{}\"summary\": {},\n", inner, json_quote(&a.summary)));
    out.push_str(&format!(
        "{}\"target\": {}\n",
        inner,
        opt_json_string(&a.target)
    ));
    out.push_str(&format!("{}}}", pad));
}

fn push_proof_scope_json(out: &mut String, p: &ProofScope, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str("{\n");
    out.push_str(&format!(
        "{}\"approved_for_use\": {},\n",
        inner, p.approved_for_use
    ));
    out.push_str(&format!(
        "{}\"authorizes_publish\": {},\n",
        inner, p.authorizes_publish
    ));
    out.push_str(&format!(
        "{}\"claims_verified\": {},\n",
        inner, p.claims_verified
    ));
    out.push_str(&format!(
        "{}\"contract_locks_checked\": {},\n",
        inner, p.contract_locks_checked
    ));
    out.push_str(&format!("{}\"mode\": {},\n", inner, json_quote(p.mode)));
    out.push_str(&format!("{}\"platform_evidence\": ", inner));
    push_json_string_array(out, &p.platform_evidence);
    out.push_str(",\n");
    out.push_str(&format!(
        "{}\"proof_verdict\": {},\n",
        inner,
        json_quote(p.proof_verdict)
    ));
    out.push_str(&format!("{}\"signed\": {}\n", inner, p.signed));
    out.push_str(&format!("{}}}", pad));
}

fn push_toolchain_sorted_json(out: &mut String, tc: &ToolchainReport, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str("{\n");
    out.push_str(&format!(
        "{}\"bazel_version\": {},\n",
        inner,
        json_quote(&tc.bazel_version)
    ));
    out.push_str(&format!(
        "{}\"bazelversion_checked\": {},\n",
        inner,
        opt_json_string(&tc.bazelversion_checked)
    ));
    out.push_str(&format!(
        "{}\"expected_bazel_checked\": {},\n",
        inner, tc.expected_bazel_checked
    ));
    out.push_str(&format!(
        "{}\"expected_rattle_checked\": {},\n",
        inner, tc.expected_rattle_checked
    ));
    out.push_str(&format!(
        "{}\"module_bazel_checked\": {},\n",
        inner,
        opt_json_string(&tc.module_bazel_checked)
    ));
    out.push_str(&format!(
        "{}\"rattle_commit\": {}\n",
        inner,
        json_quote(&tc.rattle_commit)
    ));
    out.push_str(&format!("{}}}", pad));
}

fn push_packages_field_json(
    out: &mut String,
    packages: &[PlannedPackage],
    include_multi: bool,
    indent: usize,
) {
    let pad = " ".repeat(indent);
    out.push_str(&format!("{}\"packages\": [", pad));
    if !packages.is_empty() {
        out.push('\n');
        for (idx, pkg) in packages.iter().enumerate() {
            push_planned_package_sorted_json(out, pkg, include_multi, indent + 2);
            if idx + 1 < packages.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str(&pad);
    }
    out.push(']');
}

fn push_crates_field_json(out: &mut String, crates: &[PlannedCrate], indent: usize) {
    let pad = " ".repeat(indent);
    out.push_str(&format!("{}\"crates\": [", pad));
    if !crates.is_empty() {
        out.push('\n');
        for (idx, c) in crates.iter().enumerate() {
            push_planned_crate_sorted_json(out, c, indent + 2);
            if idx + 1 < crates.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str(&pad);
    }
    out.push(']');
}

fn push_planned_crate_sorted_json(out: &mut String, c: &PlannedCrate, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str(&format!("{}{{\n", pad));
    out.push_str(&format!(
        "{}\"bazel_target\": {},\n",
        inner,
        json_quote(&c.bazel_target)
    ));
    out.push_str(&format!("{}\"const_eval\": {},\n", inner, c.const_eval));
    out.push_str(&format!(
        "{}\"contract_items\": {},\n",
        inner,
        match c.contract_items {
            Some(n) => n.to_string(),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!(
        "{}\"contract_lock\": {},\n",
        inner,
        opt_json_string(&c.contract_lock)
    ));
    out.push_str(&format!(
        "{}\"contract_status\": {},\n",
        inner,
        json_quote(c.contract_status.as_str())
    ));
    out.push_str(&format!(
        "{}\"crate_name\": {},\n",
        inner,
        json_quote(&c.crate_name)
    ));
    out.push_str(&format!(
        "{}\"export\": {},\n",
        inner,
        json_quote(c.export.as_str())
    ));
    out.push_str(&format!("{}\"external_deps\": ", inner));
    push_json_string_array(out, &c.external_deps);
    out.push_str(",\n");
    out.push_str(&format!("{}\"kind\": {},\n", inner, json_quote(c.kind.as_str())));
    out.push_str(&format!("{}\"local_deps\": ", inner));
    push_json_string_array(out, &c.local_deps);
    out.push_str(",\n");
    out.push_str(&format!("{}\"name\": {},\n", inner, json_quote(&c.name)));
    out.push_str(&format!(
        "{}\"package_id\": {},\n",
        inner,
        json_quote(&c.package_id)
    ));
    out.push_str(&format!("{}\"rattle_std\": {},\n", inner, c.rattle_std));
    out.push_str(&format!("{}\"resolved_deps\": ", inner));
    push_json_string_array(out, &c.resolved_deps);
    out.push_str(",\n");
    out.push_str(&format!(
        "{}\"source_root\": {}\n",
        inner,
        json_quote(&c.source_root)
    ));
    out.push_str(&format!("{}}}", pad));
}

fn push_planned_package_sorted_json(
    out: &mut String,
    pkg: &PlannedPackage,
    include_multi: bool,
    indent: usize,
) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str(&format!("{}{{\n", pad));
    out.push_str(&format!(
        "{}\"bazel_target\": {},\n",
        inner,
        json_quote(&pkg.bazel_target)
    ));
    out.push_str(&format!(
        "{}\"contract_items\": {},\n",
        inner,
        match pkg.contract_items {
            Some(n) => n.to_string(),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!(
        "{}\"contract_lock\": {},\n",
        inner,
        opt_json_string(&pkg.contract_lock)
    ));
    out.push_str(&format!(
        "{}\"contract_status\": {},\n",
        inner,
        json_quote(pkg.contract_status.as_str())
    ));
    out.push_str(&format!(
        "{}\"crate_name\": {},\n",
        inner,
        json_quote(&pkg.crate_name)
    ));
    if include_multi {
        out.push_str(&format!(
            "{}\"default_export\": {},\n",
            inner,
            opt_json_string(&pkg.default_export)
        ));
    }
    out.push_str(&format!("{}\"dependencies\": ", inner));
    push_json_string_array(out, &pkg.dependencies);
    out.push_str(",\n");
    out.push_str(&format!("{}\"id\": {},\n", inner, json_quote(&pkg.id)));
    out.push_str(&format!("{}\"kind\": {},\n", inner, json_quote(pkg.kind.as_str())));
    out.push_str(&format!("{}\"license\": {},\n", inner, json_quote(&pkg.license)));
    if include_multi {
        out.push_str(&format!("{}\"multi_crate\": {},\n", inner, pkg.multi_crate));
        out.push_str(&format!("{}\"private_helpers\": ", inner));
        push_json_string_array(out, &pkg.private_helpers);
        out.push_str(",\n");
        out.push_str(&format!("{}\"public_exports\": ", inner));
        push_json_string_array(out, &pkg.public_exports);
        out.push_str(",\n");
    }
    out.push_str(&format!("{}\"rattle_std\": {},\n", inner, pkg.rattle_std));
    out.push_str(&format!("{}\"rel_dir\": {},\n", inner, json_quote(&pkg.rel_dir)));
    out.push_str(&format!(
        "{}\"source\": {},\n",
        inner,
        json_quote(&pkg.source.to_string())
    ));
    out.push_str(&format!(
        "{}\"source_root\": {},\n",
        inner,
        json_quote(&pkg.source_root)
    ));
    out.push_str(&format!(
        "{}\"version\": {}\n",
        inner,
        json_quote(&pkg.version.to_string())
    ));
    out.push_str(&format!("{}}}", pad));
}

fn opt_json_string(value: &Option<String>) -> String {
    match value {
        Some(s) => json_quote(s),
        None => "null".to_string(),
    }
}
