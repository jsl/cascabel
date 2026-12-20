use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::ShedError;
use crate::graph::{resolve_plan, GraphPlan};
use crate::manifest::{ContractLockStatus, LoadedWorkspace, PackageKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedLockInfo {
    pub path: String,
    pub items: u64,
    pub specs: u64,
    pub types: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationReport {
    pub plan: GraphPlan,
    pub policy_checked: bool,
    pub contract_locks_checked: BTreeMap<String, VerifiedLockInfo>,
    /// M0 performs local manifest, toolchain, policy, and contract-lock preflight only.
    /// It never fabricates a Bazel proof verdict.
    pub proof_verdict: &'static str,
    pub signed: bool,
    pub authorizes_publish: bool,
}

pub fn verify_workspace(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
) -> Result<VerificationReport, ShedError> {
    let (plan, resolved_pkgs) = resolve_plan(ws, requested_roots)?;
    let mut contract_locks_checked = BTreeMap::new();
    let mut has_unlocked_rust_dialect = false;

    for planned in &plan.packages {
        let pkg = &resolved_pkgs[&planned.id];

        for krate in &pkg.crates {
            let label = pkg.crate_owner_label(krate);

            if !ws.policy.allowed_kinds.contains(&krate.kind) {
                let kind_subject = if pkg.is_multi_crate() { "crate" } else { "package" };
                return Err(ShedError::PolicyViolation {
                    package_id: label,
                    message: format!(
                        "{} kind '{}' is disallowed by consuming workspace policy",
                        kind_subject, krate.kind
                    ),
                });
            }

            let source_abs = pkg.abs_dir.join(&krate.source_root);
            if !source_abs.is_file() {
                return Err(ShedError::MissingSourceRoot {
                    package_id: label,
                    source_root: krate.source_root.clone(),
                });
            }

            let requires_lock =
                ws.policy.require_contract_locks && krate.kind == PackageKind::PureRattle;
            let mut crate_lock_checked = false;

            match &krate.contracts {
                None => {
                    if requires_lock {
                        return Err(ShedError::MissingRequiredContractLock {
                            package_id: label,
                            reason: "no [contracts] section declared while workspace policy requires contract locks".to_string(),
                        });
                    }
                }
                Some(ct) => match ct.status {
                    ContractLockStatus::CandidateUnreviewed => {
                        if requires_lock {
                            return Err(ShedError::MissingRequiredContractLock {
                                package_id: label,
                                reason: "contract lock status is 'candidate-unreviewed' (human review required before locking)".to_string(),
                            });
                        }
                    }
                    ContractLockStatus::None => {
                        if requires_lock {
                            return Err(ShedError::MissingRequiredContractLock {
                                package_id: label,
                                reason: "contract lock status is 'none' while workspace policy requires contract locks".to_string(),
                            });
                        }
                    }
                    ContractLockStatus::Locked => {
                        let lock_rel = ct.lock.as_deref().ok_or_else(|| {
                            ShedError::MissingRequiredContractLock {
                                package_id: label.clone(),
                                reason: "contracts.status is 'locked' without a lock file path"
                                    .to_string(),
                            }
                        })?;
                        let lock_abs = pkg.abs_dir.join(lock_rel);
                        if !lock_abs.is_file() {
                            return Err(ShedError::MissingRequiredContractLock {
                                package_id: label.clone(),
                                reason: format!(
                                    "declared contract lock '{}' does not exist",
                                    lock_rel
                                ),
                            });
                        }
                        let info = parse_and_check_contracts_lock(
                            &lock_abs,
                            &label,
                            &krate.crate_name,
                            lock_rel,
                            ct.items,
                        )?;
                        contract_locks_checked.insert(label, info);
                        crate_lock_checked = true;
                    }
                },
            }
            if krate.kind == PackageKind::RustDialect && !crate_lock_checked {
                has_unlocked_rust_dialect = true;
            }
        }
    }

    let proof_verdict = if has_unlocked_rust_dialect {
        "unproved-rust-dialect"
    } else {
        "not-run-in-m0"
    };

    Ok(VerificationReport {
        plan,
        policy_checked: true,
        contract_locks_checked,
        proof_verdict,
        signed: false,
        authorizes_publish: false,
    })
}

fn parse_and_check_contracts_lock(
    lock_abs: &Path,
    package_id: &str,
    expected_crate_name: &str,
    lock_rel: &str,
    expected_items: Option<u64>,
) -> Result<VerifiedLockInfo, ShedError> {
    let content = fs::read_to_string(lock_abs).map_err(|e| ShedError::Io {
        path: lock_rel.to_string(),
        message: e.to_string(),
    })?;
    parse_and_check_contracts_lock_content(
        &content,
        package_id,
        expected_crate_name,
        lock_rel,
        expected_items,
    )
}

pub(crate) fn parse_and_check_contracts_lock_content(
    content: &str,
    package_id: &str,
    expected_crate_name: &str,
    lock_rel: &str,
    expected_items: Option<u64>,
) -> Result<VerifiedLockInfo, ShedError> {

    let mut saw_format_header = false;
    let mut crate_header: Option<String> = None;
    let mut items = 0u64;
    let mut specs = 0u64;
    let mut types = 0u64;

    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !saw_format_header {
            if trimmed != "# contracts-lock 1" {
                return Err(ShedError::InvalidContractLock {
                    package_id: package_id.to_string(),
                    lock_path: lock_rel.to_string(),
                    message: format!(
                        "expected first non-empty line '# contracts-lock 1', found '{}'",
                        trimmed
                    ),
                });
            }
            saw_format_header = true;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let comment = rest.trim();
            if let Some(crate_val) = comment.strip_prefix("crate ") {
                crate_header = Some(crate_val.trim().to_string());
            }
            continue;
        }

        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 || cols[1].is_empty() || cols[2].is_empty() {
            return Err(ShedError::InvalidContractLock {
                package_id: package_id.to_string(),
                lock_path: lock_rel.to_string(),
                message: format!("malformed lock entry at line {}", idx + 1),
            });
        }
        match cols[0] {
            "crate" | "decl" => {}
            "item" => items += 1,
            "spec" => specs += 1,
            "type" => types += 1,
            other => {
                return Err(ShedError::InvalidContractLock {
                    package_id: package_id.to_string(),
                    lock_path: lock_rel.to_string(),
                    message: format!("unknown entry kind '{}' at line {}", other, idx + 1),
                });
            }
        }
    }

    if !saw_format_header {
        return Err(ShedError::InvalidContractLock {
            package_id: package_id.to_string(),
            lock_path: lock_rel.to_string(),
            message: "contract lock file is empty".to_string(),
        });
    }

    match crate_header.as_deref() {
        Some(found) if found == expected_crate_name => {}
        Some(found) => {
            return Err(ShedError::InvalidContractLock {
                package_id: package_id.to_string(),
                lock_path: lock_rel.to_string(),
                message: format!(
                    "lock file declares crate '{}', expected '{}'",
                    found, expected_crate_name
                ),
            });
        }
        None => {
            return Err(ShedError::InvalidContractLock {
                package_id: package_id.to_string(),
                lock_path: lock_rel.to_string(),
                message: format!(
                    "lock file is missing '# crate {}' header",
                    expected_crate_name
                ),
            });
        }
    }

    if let Some(expected) = expected_items {
        if items != expected {
            return Err(ShedError::InvalidContractLock {
                package_id: package_id.to_string(),
                lock_path: lock_rel.to_string(),
                message: format!(
                    "manifest declares {} locked contract items, but lock file contains {}",
                    expected, items
                ),
            });
        }
    }

    Ok(VerifiedLockInfo {
        path: lock_rel.to_string(),
        items,
        specs,
        types,
    })
}
