//! Explicit offline opt-in bridge to the proved plain-Rattle decision gate (`shed_proved_gate`).
//!
//! Legacy `shed verify` and `shed plan` remain unchanged when `--proved-gate <path>` is not
//! passed. When enabled, this module normalizes the real resolved graph, export table (preserving
//! implicit vs explicit export intent before target selection), transitive closure certificate,
//! and real policy facts into the `SG1` ASCII protocol, executes the user-supplied gate binary
//! with bounded stdout/stderr and execution timeout, verifies the exact ordered typed protocol
//! replies and final verdict, and binds the result separately to exact inputs, toolchain,
//! assumptions, policy version, and gate binary identity.
//!
//! Scope: workspace preflight (`shed verify --proved-gate`) executes `G` (order), `E` (for each
//! cross-package edge; 0 on single-crate/zero-cross-edge packages), `C` (closure), and `P`
//! (policy). `R` (11-dimension evidence reuse) and `V` (coverage totals) remain standalone in
//! `shed_proved_gate` because workspace preflight does not supply locked reuse records or a
//! `shed-contract-coverage-v1` inventory.
//!
//! Trust boundary: identifier-to-integer normalization, filesystem reads, manifest parsing,
//! and SHA-256 digests happen here in Rust. Digests are opaque equality tokens; no
//! cryptographic collision-resistance or semantic-equivalence claims are made.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::ShedError;
use crate::format::{json_quote, OutputFormat};
use crate::graph::{resolve_plan, GraphPlan};
use crate::lockfile::{
    compute_crate_tree_sha256_with_data, LockedFileEntry,
};
use crate::manifest::{
    ContractLockStatus, CrateExportPolicy, LoadedWorkspace, PackageKind, PackageManifest,
    TrustPolicy,
};
use crate::sha256::Sha256;
use crate::verify::{verify_workspace, VerificationReport};

pub const GATE_PROTOCOL_MAGIC: &str = "SG1";
pub const PROVED_POLICY_VERSION: u32 = 1;
pub const PROVED_MAX_CRATES: usize = 256;
pub const PROVED_MAX_EDGES: usize = 1024;
pub const PROVED_MAX_ROOTS: usize = 64;
pub const PROVED_MAX_PACKAGES: usize = 128;

pub const MAX_GATE_STDOUT_BYTES: usize = 256 * 1024;
pub const MAX_GATE_STDERR_BYTES: usize = 64 * 1024;
pub const DEFAULT_GATE_TIMEOUT: Duration = Duration::from_secs(10);

// Policy bitmasks (diagnostic only; never fabricate proofs or auto-approve).
pub const ASSUMPTION_RATTLE_STD: u64 = 1 << 0;
pub const ASSUMPTION_CONST_EVAL: u64 = 1 << 1;
pub const ASSUMPTION_ALLOW_PACKAGE_AXIOMS: u64 = 1 << 2;
pub const ASSUMPTION_ALLOW_UNPROVED_MODULES: u64 = 1 << 3;

pub const UNPROVED_NO_BAZEL_PROOF_RUN: u64 = 1 << 0;
pub const UNPROVED_RUST_DIALECT: u64 = 1 << 1;
pub const UNPROVED_BINARY_KIND: u64 = 1 << 2;
pub const UNPROVED_NO_CONTRACT_LOCK: u64 = 1 << 3;
pub const UNPROVED_CANDIDATE_CONTRACT_LOCK: u64 = 1 << 4;

pub const FOREIGN_RULE_FFI: u64 = 1 << 0;

pub const REASON_NO_CONTRACT_LOCK: u64 = 1 << 0;
pub const REASON_CANDIDATE_UNREVIEWED: u64 = 1 << 1;
pub const REASON_LOCKED_PREFLIGHT_ONLY: u64 = 1 << 2;
pub const REASON_RUST_DIALECT: u64 = 1 << 3;
pub const REASON_FOREIGN_FFI: u64 = 1 << 4;
pub const REASON_BINARY_KIND: u64 = 1 << 5;

const STANDALONE_CHECKS: &[&str] = &["R", "V"];

/// Expected aggregated policy summary emitted by `shed_proved_gate` for a `P` check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedPolicySummary {
    pub outcome: String,
    pub assumptions_mask: u64,
    pub unproved_mask: u64,
    pub foreign_rules_mask: u64,
    pub reason_mask: u64,
    pub any_unknown: bool,
    pub any_unsupported: bool,
    pub any_refused: bool,
    pub entry_count: u32,
    /// Aggregation is diagnostic only; `auto_approved` must always be `false`.
    pub auto_approved: bool,
}

impl ExpectedPolicySummary {
    pub fn expected_reply_line(&self) -> Result<String, ShedError> {
        if self.auto_approved {
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: "policy summary must never have auto_approved=true".to_string(),
            });
        }
        Ok(format!(
            "POLICY OK {} {} {} {} {} {} {} {} {} 0",
            self.outcome,
            self.assumptions_mask,
            self.unproved_mask,
            self.foreign_rules_mask,
            self.reason_mask,
            if self.any_unknown { 1 } else { 0 },
            if self.any_unsupported { 1 } else { 0 },
            if self.any_refused { 1 } else { 0 },
            self.entry_count,
        ))
    }
}

/// Ordered typed gate check expected in exact emission order on `shed_proved_gate` stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedGateCheck {
    Order,
    Export,
    Closure,
    Reuse,
    Policy(ExpectedPolicySummary),
    Coverage,
}

impl ExpectedGateCheck {
    pub fn expected_reply_line(&self) -> Result<String, ShedError> {
        match self {
            ExpectedGateCheck::Order => Ok("ORDER ACCEPT".to_string()),
            ExpectedGateCheck::Export => Ok("EXPORT ACCEPT".to_string()),
            ExpectedGateCheck::Closure => Ok("CLOSURE ACCEPT".to_string()),
            ExpectedGateCheck::Reuse => Ok("REUSE ACCEPT".to_string()),
            ExpectedGateCheck::Policy(exp) => exp.expected_reply_line(),
            ExpectedGateCheck::Coverage => Ok("COVERAGE ACCEPT".to_string()),
        }
    }
}

/// Per-crate source digest bound into `BindingContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateSourceDigest {
    pub crate_id: String,
    pub source_tree_sha256: String,
}

/// Toolchain identity bound into `BindingContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingToolchain {
    pub impl_id: String,
    pub compiler_revision: String,
    pub target_triple: String,
    pub bazel_version: String,
}

/// Exact input, closure, static-data, toolchain, policy, and gate-binary context bound
/// separately from the graph topology digest (`payload_sha256`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingContext {
    pub manifest_sha256: String,
    pub lock_sha256: Option<String>,
    pub per_crate_source_digests: Vec<CrateSourceDigest>,
    pub transitive_closure_sha256: String,
    pub static_data_sha256: String,
    pub toolchain: BindingToolchain,
    pub assumptions_mask: u64,
    pub policy_version: u32,
    pub gate_bin_sha256: Option<String>,
}

/// Per-tag counts of checks emitted in an `SG1` payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckTagCounts {
    pub order: u64,
    pub export: u64,
    pub closure: u64,
    pub policy: u64,
    pub reuse: u64,
    pub coverage: u64,
}

impl CheckTagCounts {
    pub fn executed_tags(&self) -> Vec<&'static str> {
        let mut tags = Vec::new();
        if self.order > 0 {
            tags.push("G");
        }
        if self.export > 0 {
            tags.push("E");
        }
        if self.closure > 0 {
            tags.push("C");
        }
        if self.policy > 0 {
            tags.push("P");
        }
        if self.reuse > 0 {
            tags.push("R");
        }
        if self.coverage > 0 {
            tags.push("V");
        }
        tags
    }
}

/// Normalized `SG1` payload and summary metadata constructed from a real Shed plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedGateInput {
    pub payload: String,
    pub payload_sha256: String,
    pub n_crates: usize,
    pub n_packages: usize,
    pub n_edges: usize,
    pub n_cross_edges: usize,
    pub n_roots: usize,
    pub expected_checks: Vec<ExpectedGateCheck>,
    pub check_counts: CheckTagCounts,
    pub policy_summary: Option<ExpectedPolicySummary>,
    pub unknown_facts: Vec<String>,
    pub assumptions_mask: u64,
    pub over_bound: bool,
}

/// Verified outcome returned by executing the external proved gate binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvedGateReport {
    pub gate_bin: String,
    pub gate_bin_sha256: String,
    pub payload_sha256: String,
    pub reusable_input_digest: Option<String>,
    pub binding_context: Option<BindingContext>,
    pub verdict: String,
    pub checks_run: u64,
    pub check_counts: CheckTagCounts,
    pub policy_summary: Option<ExpectedPolicySummary>,
    pub unknown_facts: Vec<String>,
    pub n_crates: usize,
    pub n_packages: usize,
    pub n_edges: usize,
    pub n_roots: usize,
    pub raw_output: String,
    /// Workspace preflight never verifies locked build artifacts.
    pub preflight_only: bool,
    pub locked_artifact_verified: bool,
    /// The proved gate checks normalized graph/export/closure/reuse/policy decisions only.
    pub signed: bool,
    pub authorizes_publish: bool,
}

/// Assigns deterministic 0-based `u32` IDs to distinct strings.
struct Interner {
    map: BTreeMap<String, u32>,
}

impl Interner {
    fn new() -> Self {
        Self {
            map: BTreeMap::new(),
        }
    }

    fn intern(&mut self, s: &str) -> Result<u32, ShedError> {
        if let Some(&id) = self.map.get(s) {
            return Ok(id);
        }
        let id = u32::try_from(self.map.len()).map_err(|_| ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "identifier table exceeded u32 range".to_string(),
        })?;
        self.map.insert(s.to_string(), id);
        Ok(id)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EvidenceTierCode {
    Proved = 0,
    Tested = 1,
    Listed = 2,
    Unknown = 3,
    Unsupported = 4,
    Refused = 5,
}

impl EvidenceTierCode {
    fn name(self) -> &'static str {
        match self {
            EvidenceTierCode::Proved => "Proved",
            EvidenceTierCode::Tested => "Tested",
            EvidenceTierCode::Listed => "Listed",
            EvidenceTierCode::Unknown => "Unknown",
            EvidenceTierCode::Unsupported => "Unsupported",
            EvidenceTierCode::Refused => "Refused",
        }
    }

    fn join(self, other: Self) -> Self {
        if self >= other {
            self
        } else {
            other
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize_hex()
}

fn map_crate_policy(
    kind: PackageKind,
    rattle_std: bool,
    const_eval: bool,
    contract_status: ContractLockStatus,
    ws_policy: Option<&TrustPolicy>,
) -> (EvidenceTierCode, u64, u64, u64, u64) {
    let mut assumptions_mask: u64 = 0;
    if rattle_std {
        assumptions_mask |= ASSUMPTION_RATTLE_STD;
    }
    if const_eval {
        assumptions_mask |= ASSUMPTION_CONST_EVAL;
    }
    if let Some(pol) = ws_policy {
        if pol.allow_package_axioms {
            assumptions_mask |= ASSUMPTION_ALLOW_PACKAGE_AXIOMS;
        }
        if pol.allow_package_unproved_modules {
            assumptions_mask |= ASSUMPTION_ALLOW_UNPROVED_MODULES;
        }
    }

    let mut unproved_mask: u64 = UNPROVED_NO_BAZEL_PROOF_RUN;
    let mut foreign_rules_mask: u64 = 0;
    let mut reason_mask: u64 = 0;

    let tier = match kind {
        PackageKind::PureRattle => EvidenceTierCode::Listed,
        PackageKind::RattleBinary => {
            unproved_mask |= UNPROVED_BINARY_KIND;
            reason_mask |= REASON_BINARY_KIND;
            EvidenceTierCode::Unknown
        }
        PackageKind::RustDialect => {
            unproved_mask |= UNPROVED_RUST_DIALECT;
            reason_mask |= REASON_RUST_DIALECT;
            EvidenceTierCode::Unknown
        }
        PackageKind::ForeignFfi => {
            unproved_mask |= UNPROVED_NO_BAZEL_PROOF_RUN;
            foreign_rules_mask |= FOREIGN_RULE_FFI;
            reason_mask |= REASON_FOREIGN_FFI;
            EvidenceTierCode::Unsupported
        }
    };

    match contract_status {
        ContractLockStatus::Locked => {
            reason_mask |= REASON_LOCKED_PREFLIGHT_ONLY;
        }
        ContractLockStatus::CandidateUnreviewed => {
            unproved_mask |= UNPROVED_CANDIDATE_CONTRACT_LOCK;
            reason_mask |= REASON_CANDIDATE_UNREVIEWED;
        }
        ContractLockStatus::None => {
            unproved_mask |= UNPROVED_NO_CONTRACT_LOCK;
            reason_mask |= REASON_NO_CONTRACT_LOCK;
        }
    }

    (tier, assumptions_mask, unproved_mask, foreign_rules_mask, reason_mask)
}

fn collect_unknown_facts(plan: &GraphPlan) -> Vec<String> {
    let mut facts = vec![
        "bazel_proof_verdict_not_run".to_string(),
        "locked_artifact_digest_unavailable_in_preflight".to_string(),
        "contract_coverage_inventory_not_supplied".to_string(),
        "evidence_reuse_records_not_supplied".to_string(),
        "compiler_binary_identity_not_inspected".to_string(),
    ];
    let mut has_rust_dialect = false;
    let mut has_foreign_ffi = false;
    let mut has_binary = false;
    let mut has_candidate = false;
    let mut has_missing_lock = false;

    for c in &plan.crates {
        match c.kind {
            PackageKind::RustDialect => has_rust_dialect = true,
            PackageKind::ForeignFfi => has_foreign_ffi = true,
            PackageKind::RattleBinary => has_binary = true,
            PackageKind::PureRattle => {}
        }
        match c.contract_status {
            ContractLockStatus::CandidateUnreviewed => has_candidate = true,
            ContractLockStatus::None => has_missing_lock = true,
            ContractLockStatus::Locked => {}
        }
    }

    if has_rust_dialect {
        facts.push("rust_dialect_crates_present".to_string());
    }
    if has_foreign_ffi {
        facts.push("foreign_ffi_crates_present".to_string());
    }
    if has_binary {
        facts.push("binary_crates_present".to_string());
    }
    if has_candidate {
        facts.push("unreviewed_candidate_contracts".to_string());
    }
    if has_missing_lock {
        facts.push("missing_contract_locks".to_string());
    }
    facts
}

fn resolve_target_export_name<'a>(
    requester_label: &str,
    target_pkg: &'a PackageManifest,
    explicit_export: Option<&'a str>,
) -> Result<&'a str, ShedError> {
    match explicit_export {
        Some(exp) => Ok(exp),
        None => {
            let mut public_names: Vec<&str> = target_pkg
                .public_exports()
                .into_iter()
                .map(|c| c.name.as_str())
                .collect();
            public_names.sort();
            match public_names.len() {
                0 => Err(ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!(
                        "crate '{}' references package '{}' with no public exports",
                        requester_label, target_pkg.id
                    ),
                }),
                1 => Ok(public_names[0]),
                _ => {
                    if let Some(ref def_exp) = target_pkg.default_export {
                        if public_names.iter().any(|&n| n == def_exp.as_str()) {
                            return Ok(def_exp.as_str());
                        }
                    }
                    Err(ShedError::VerificationFailed {
                        stage: "proved-gate",
                        message: format!(
                            "crate '{}' has ambiguous unqualified dependency on package '{}'",
                            requester_label, target_pkg.id
                        ),
                    })
                }
            }
        }
    }
}

/// Normalizes a real Shed `GraphPlan` and its resolved `PackageManifest` map into an `SG1`
/// payload covering graph order (`G`), cross-package export resolution (`E`), transitive
/// closure (`C`), and policy aggregation (`P`).
pub fn normalize_plan_to_sg1(
    plan: &GraphPlan,
    resolved_pkgs: &BTreeMap<String, PackageManifest>,
) -> Result<NormalizedGateInput, ShedError> {
    normalize_plan_to_sg1_with_policy(plan, resolved_pkgs, None)
}

/// Same as `normalize_plan_to_sg1`, additionally folding workspace `TrustPolicy` flags into
/// per-crate policy `assumptions_mask` values.
pub fn normalize_plan_to_sg1_with_policy(
    plan: &GraphPlan,
    resolved_pkgs: &BTreeMap<String, PackageManifest>,
    ws_policy: Option<&TrustPolicy>,
) -> Result<NormalizedGateInput, ShedError> {
    let mut pkg_ids = Interner::new();
    let mut ver_ids = Interner::new();
    let mut exp_ids = Interner::new();
    let mut phys_ids = Interner::new();

    // Deterministic sorted pre-interning for stable payloads.
    let mut pkg_names: BTreeSet<&str> = BTreeSet::new();
    for c in &plan.crates {
        pkg_names.insert(c.package_id.as_str());
    }
    for name in pkg_names {
        pkg_ids.intern(name)?;
    }

    let mut crate_index: BTreeMap<(String, String), u32> = BTreeMap::new();
    for (idx, c) in plan.crates.iter().enumerate() {
        let idx_u32 = u32::try_from(idx).map_err(|_| ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "crate count exceeded u32 range".to_string(),
        })?;
        crate_index.insert((c.package_id.clone(), c.name.clone()), idx_u32);
    }

    let n_crates = plan.crates.len();
    let n_packages = pkg_ids.map.len();

    let mut crate_pkg_u32 = Vec::with_capacity(n_crates);
    let mut crate_ver_u32 = Vec::with_capacity(n_crates);
    let mut crate_is_pub = Vec::with_capacity(n_crates);
    let mut crate_records = Vec::with_capacity(n_crates);

    for c in &plan.crates {
        let pkg = resolved_pkgs.get(&c.package_id).ok_or_else(|| {
            ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!(
                    "resolved package '{}' missing during normalization",
                    c.package_id
                ),
            }
        })?;
        let pid = pkg_ids.intern(&c.package_id)?;
        let vid = ver_ids.intern(&pkg.version.to_string())?;
        let eid = exp_ids.intern(&c.name)?;
        let phys = phys_ids.intern(&c.crate_name)?;
        let is_pub = c.export == CrateExportPolicy::Public;
        let is_def = pkg.default_export.as_deref() == Some(c.name.as_str());

        crate_pkg_u32.push(pid);
        crate_ver_u32.push(vid);
        crate_is_pub.push(is_pub);
        crate_records.push((pid, vid, eid, is_pub, is_def, phys));
    }

    // All graph edges: (dependent, dependency) matching `tools/shed/proved/src/lib.rt`.
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for (dep_idx, c) in plan.crates.iter().enumerate() {
        let dep_u32 = dep_idx as u32;
        for target_label in &c.resolved_deps {
            let Some((tpkg, tname)) = target_label.split_once('#') else {
                return Err(ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!("malformed resolved dependency '{}'", target_label),
                });
            };
            let Some(&target_idx) = crate_index.get(&(tpkg.to_string(), tname.to_string())) else {
                return Err(ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!(
                        "crate '{}#{}' references missing dependency '{}'",
                        c.package_id, c.name, target_label
                    ),
                });
            };
            edges.push((dep_u32, target_idx));
        }
    }

    // Cross-package export checks preserving raw implicit vs explicit declaration intent
    // BEFORE target selection.
    let mut cross_export_checks: Vec<(u32, u32, bool, u32)> = Vec::new();
    for (dep_idx, c) in plan.crates.iter().enumerate() {
        let pkg = &resolved_pkgs[&c.package_id];
        let krate_spec = pkg.find_crate(&c.name).ok_or_else(|| ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!("crate '{}#{}' missing from manifest", c.package_id, c.name),
        })?;
        let requester_label = c.canonical_id();
        for ext_ref in &krate_spec.external_deps {
            let target_pkg = resolved_pkgs.get(&ext_ref.package_id).ok_or_else(|| {
                ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!(
                        "crate '{}' references unresolved package '{}'",
                        requester_label, ext_ref.package_id
                    ),
                }
            })?;
            let chosen_name =
                resolve_target_export_name(&requester_label, target_pkg, ext_ref.export.as_deref())?;
            let Some(&target_idx) =
                crate_index.get(&(ext_ref.package_id.clone(), chosen_name.to_string()))
            else {
                return Err(ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!(
                        "crate '{}' resolved export '{}#{}' missing from crate index",
                        requester_label, ext_ref.package_id, chosen_name
                    ),
                });
            };
            let (has_req, req_exp_id) = match &ext_ref.export {
                Some(exp) => (true, exp_ids.intern(exp)?),
                None => (false, 0),
            };
            cross_export_checks.push((dep_idx as u32, target_idx, has_req, req_exp_id));
        }
    }

    // Roots: crates belonging to `plan.roots` (public exports for multi-crate packages, all
    // crates for single-crate packages).
    let root_pkg_set: BTreeSet<&str> = plan.roots.iter().map(|s| s.as_str()).collect();
    let mut roots: Vec<u32> = Vec::new();
    for (idx, c) in plan.crates.iter().enumerate() {
        if root_pkg_set.contains(c.package_id.as_str()) {
            let pkg = &resolved_pkgs[&c.package_id];
            if !pkg.is_multi_crate() || c.export == CrateExportPolicy::Public {
                roots.push(idx as u32);
            }
        }
    }
    if roots.is_empty() {
        for (idx, c) in plan.crates.iter().enumerate() {
            if root_pkg_set.contains(c.package_id.as_str()) {
                roots.push(idx as u32);
            }
        }
    }

    let n_edges = edges.len();
    let n_cross_edges = cross_export_checks.len();
    let n_roots = roots.len();
    let over_bound = n_crates > PROVED_MAX_CRATES
        || n_packages > PROVED_MAX_PACKAGES
        || n_edges > PROVED_MAX_EDGES
        || n_roots > PROVED_MAX_ROOTS;

    let unknown_facts = collect_unknown_facts(plan);
    let mut out = String::new();
    writeln!(out, "{}", GATE_PROTOCOL_MAGIC).unwrap();

    // Always emit real counts in `G` so an over-bound plan produces an explicit `Unsupported`
    // verdict from the proved gate binary without silent truncation.
    if over_bound {
        writeln!(
            out,
            "G {} {} {} {} {}",
            n_crates, n_packages, n_edges, n_roots, n_crates
        )
        .unwrap();
        writeln!(out, "Z").unwrap();
        let payload_sha256 = sha256_hex(out.as_bytes());
        return Ok(NormalizedGateInput {
            payload: out,
            payload_sha256,
            n_crates,
            n_packages,
            n_edges,
            n_cross_edges,
            n_roots,
            expected_checks: vec![ExpectedGateCheck::Order],
            check_counts: CheckTagCounts {
                order: 1,
                ..CheckTagCounts::default()
            },
            policy_summary: None,
            unknown_facts,
            assumptions_mask: 0,
            over_bound: true,
        });
    }

    let mut expected_checks: Vec<ExpectedGateCheck> = Vec::new();
    let mut check_counts = CheckTagCounts::default();

    // 1. Graph order certificate check (`G`).
    writeln!(
        out,
        "G {} {} {} {} {}",
        n_crates, n_packages, n_edges, n_roots, n_crates
    )
    .unwrap();
    for v in &crate_pkg_u32 {
        write!(out, "{} ", v).unwrap();
    }
    writeln!(out).unwrap();
    for v in &crate_ver_u32 {
        write!(out, "{} ", v).unwrap();
    }
    writeln!(out).unwrap();
    for &b in &crate_is_pub {
        write!(out, "{} ", if b { 1 } else { 0 }).unwrap();
    }
    writeln!(out).unwrap();
    for &(dep, dy) in &edges {
        write!(out, "{} {} ", dep, dy).unwrap();
    }
    writeln!(out).unwrap();
    for &r in &roots {
        write!(out, "{} ", r).unwrap();
    }
    writeln!(out).unwrap();
    for i in 0..n_crates {
        write!(out, "{} ", i).unwrap();
    }
    writeln!(out).unwrap();
    expected_checks.push(ExpectedGateCheck::Order);
    check_counts.order += 1;

    // 2. Export resolution check (`E`) for EVERY cross-package dependency edge, preserving raw
    //    implicit (`has_requested_export = 0`) vs explicit (`has_requested_export = 1`) intent.
    for &(dep_idx, target_idx, has_req, req_exp_id) in &cross_export_checks {
        let (cp, cv, _, _, _, _) = crate_records[dep_idx as usize];
        let (tp, tv, _, _, _, _) = crate_records[target_idx as usize];
        writeln!(
            out,
            "E {} {} {} {} {} {} {} {}",
            n_crates,
            cp,
            cv,
            tp,
            tv,
            if has_req { 1 } else { 0 },
            req_exp_id,
            target_idx
        )
        .unwrap();
        for &(pkg, ver, exp, is_pub, is_def, phys) in &crate_records {
            writeln!(
                out,
                "{} {} {} {} {} {}",
                pkg,
                ver,
                exp,
                if is_pub { 1 } else { 0 },
                if is_def { 1 } else { 0 },
                phys
            )
            .unwrap();
        }
        expected_checks.push(ExpectedGateCheck::Export);
        check_counts.export += 1;
    }

    // 3. Transitive closure certificate check (`C`) via BFS from `roots`.
    if n_crates > 0 && n_roots > 0 {
        let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n_crates];
        for &(dep, dy) in &edges {
            adj[dep as usize].push(dy);
        }
        let mut in_closure = vec![false; n_crates];
        let mut reach_rank = vec![0u32; n_crates];
        let mut q = VecDeque::new();
        for &r in &roots {
            if !in_closure[r as usize] {
                in_closure[r as usize] = true;
                reach_rank[r as usize] = 0;
                q.push_back(r);
            }
        }
        while let Some(u) = q.pop_front() {
            let next_rank = reach_rank[u as usize] + 1;
            for &v in &adj[u as usize] {
                if !in_closure[v as usize] {
                    in_closure[v as usize] = true;
                    reach_rank[v as usize] = next_rank;
                    q.push_back(v);
                }
            }
        }

        writeln!(
            out,
            "C {} {} {} {} {}",
            n_crates, n_edges, n_roots, n_crates, n_crates
        )
        .unwrap();
        for &(dep, dy) in &edges {
            write!(out, "{} {} ", dep, dy).unwrap();
        }
        writeln!(out).unwrap();
        for &r in &roots {
            write!(out, "{} ", r).unwrap();
        }
        writeln!(out).unwrap();
        for &b in &in_closure {
            write!(out, "{} ", if b { 1 } else { 0 }).unwrap();
        }
        writeln!(out).unwrap();
        for &rk in &reach_rank {
            write!(out, "{} ", rk).unwrap();
        }
        writeln!(out).unwrap();
        expected_checks.push(ExpectedGateCheck::Closure);
        check_counts.closure += 1;
    }

    // 4. Policy aggregation check (`P`) — maps real manifest/workspace facts and never
    //    fabricates a `Proved` tier or auto-approval.
    let mut policy_summary: Option<ExpectedPolicySummary> = None;
    let mut total_assumptions: u64 = 0;
    if n_crates > 0 {
        writeln!(out, "P {}", n_crates).unwrap();
        let mut outcome = EvidenceTierCode::Proved;
        let mut assumptions_mask: u64 = 0;
        let mut unproved_mask: u64 = 0;
        let mut foreign_rules_mask: u64 = 0;
        let mut reason_mask: u64 = 0;
        let mut any_unknown = false;
        let mut any_unsupported = false;
        let mut any_refused = false;
        let mut entry_count: u32 = 0;

        for c in &plan.crates {
            let (tier, a, u, f, r) =
                map_crate_policy(c.kind, c.rattle_std, c.const_eval, c.contract_status, ws_policy);
            writeln!(out, "{} {} {} {} {}", tier as u64, a, u, f, r).unwrap();
            outcome = outcome.join(tier);
            assumptions_mask |= a;
            unproved_mask |= u;
            foreign_rules_mask |= f;
            reason_mask |= r;
            any_unknown |= tier == EvidenceTierCode::Unknown;
            any_unsupported |= tier == EvidenceTierCode::Unsupported;
            any_refused |= tier == EvidenceTierCode::Refused;
            entry_count += 1;
        }
        total_assumptions = assumptions_mask;
        let summary = ExpectedPolicySummary {
            outcome: outcome.name().to_string(),
            assumptions_mask,
            unproved_mask,
            foreign_rules_mask,
            reason_mask,
            any_unknown,
            any_unsupported,
            any_refused,
            entry_count,
            auto_approved: false,
        };
        expected_checks.push(ExpectedGateCheck::Policy(summary.clone()));
        policy_summary = Some(summary);
        check_counts.policy += 1;
    }

    writeln!(out, "Z").unwrap();
    let payload_sha256 = sha256_hex(out.as_bytes());
    Ok(NormalizedGateInput {
        payload: out,
        payload_sha256,
        n_crates,
        n_packages,
        n_edges,
        n_cross_edges,
        n_roots,
        expected_checks,
        check_counts,
        policy_summary,
        unknown_facts,
        assumptions_mask: total_assumptions,
        over_bound: false,
    })
}

fn read_regular_file_no_symlink(root: &Path, rel: &str, pkg_id: &str) -> Result<Vec<u8>, ShedError> {
    let mut cur = root.to_path_buf();
    let mut walked = String::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!("invalid relative path '{}' in package '{}'", rel, pkg_id),
            });
        }
        cur.push(seg);
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(seg);
        let meta = fs::symlink_metadata(&cur).map_err(|e| ShedError::Io {
            path: format!("{}:{}", pkg_id, walked),
            message: e.to_string(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(ShedError::SymlinkNotAllowed {
                package_id: pkg_id.to_string(),
                path: walked,
            });
        }
    }
    fs::read(&cur).map_err(|e| ShedError::Io {
        path: format!("{}:{}", pkg_id, rel),
        message: e.to_string(),
    })
}

fn collect_preflight_dir_ext(
    root: &Path,
    rel_dir: &str,
    ext: &str,
    pkg_id: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ShedError> {
    let dir_abs = root.join(rel_dir);
    let meta = match fs::symlink_metadata(&dir_abs) {
        Ok(m) => m,
        Err(_) => return Ok(()),
    };
    if meta.file_type().is_symlink() {
        return Err(ShedError::SymlinkNotAllowed {
            package_id: pkg_id.to_string(),
            path: rel_dir.to_string(),
        });
    }
    if !meta.file_type().is_dir() {
        return Ok(());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(&dir_abs).map_err(|e| ShedError::Io {
        path: dir_abs.display().to_string(),
        message: e.to_string(),
    })? {
        let entry = entry.map_err(|e| ShedError::Io {
            path: dir_abs.display().to_string(),
            message: e.to_string(),
        })?;
        if let Some(name) = entry.file_name().to_str() {
            names.push(name.to_string());
        }
    }
    names.sort();
    for name in names {
        let child_rel = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", rel_dir, name)
        };
        let child_abs = root.join(&child_rel);
        let cmeta = fs::symlink_metadata(&child_abs).map_err(|e| ShedError::Io {
            path: child_abs.display().to_string(),
            message: e.to_string(),
        })?;
        if cmeta.file_type().is_symlink() {
            return Err(ShedError::SymlinkNotAllowed {
                package_id: pkg_id.to_string(),
                path: child_rel,
            });
        }
        if cmeta.file_type().is_dir() {
            collect_preflight_dir_ext(root, &child_rel, ext, pkg_id, out)?;
        } else if cmeta.file_type().is_file() && child_rel.ends_with(ext) {
            if !out.contains_key(&child_rel) {
                let bytes = read_regular_file_no_symlink(root, &child_rel, pkg_id)?;
                out.insert(child_rel, bytes);
            }
        }
    }
    Ok(())
}

/// Collects package manifest, crate sources, contract locks, spec/proof trees, and declared
/// static data files for preflight binding without requiring pack-time `LICENSE` files.
fn collect_preflight_files(pkg: &PackageManifest) -> Result<BTreeMap<String, Vec<u8>>, ShedError> {
    let mut files = BTreeMap::new();
    let manifest_bytes = read_regular_file_no_symlink(&pkg.abs_dir, "Shed.toml", &pkg.id)?;
    files.insert("Shed.toml".to_string(), manifest_bytes);

    for krate in &pkg.crates {
        let (src_dir, base_dir) = crate::lockfile::crate_source_and_base_dir(&krate.source_root);
        match src_dir {
            Some(ref sdir) => collect_preflight_dir_ext(&pkg.abs_dir, sdir, ".rt", &pkg.id, &mut files)?,
            None => {
                if !files.contains_key(&krate.source_root) {
                    let bytes = read_regular_file_no_symlink(&pkg.abs_dir, &krate.source_root, &pkg.id)?;
                    files.insert(krate.source_root.clone(), bytes);
                }
            }
        }
        for sub in ["specs", "lemmas", "proofs"] {
            let dir = if base_dir.is_empty() {
                sub.to_string()
            } else {
                format!("{}/{}", base_dir, sub)
            };
            collect_preflight_dir_ext(&pkg.abs_dir, &dir, ".antt", &pkg.id, &mut files)?;
        }
        if let Some(ref ct) = krate.contracts {
            if ct.status == ContractLockStatus::Locked {
                if let Some(ref lock_rel) = ct.lock {
                    if !files.contains_key(lock_rel) {
                        let bytes = read_regular_file_no_symlink(&pkg.abs_dir, lock_rel, &pkg.id)?;
                        files.insert(lock_rel.clone(), bytes);
                    }
                }
            }
        }
    }

    for data_rel in pkg.all_declared_data_files() {
        if !files.contains_key(&data_rel) {
            let bytes = read_regular_file_no_symlink(&pkg.abs_dir, &data_rel, &pkg.id)?;
            files.insert(data_rel, bytes);
        }
    }

    Ok(files)
}

/// Computes `BindingContext` and `reusable_input_digest` separately from `payload_sha256`.
pub fn compute_binding_context(
    ws: &LoadedWorkspace,
    plan: &GraphPlan,
    resolved_pkgs: &BTreeMap<String, PackageManifest>,
    payload_sha256: &str,
    assumptions_mask: u64,
    gate_bin_sha256: Option<&str>,
) -> Result<(BindingContext, String), ShedError> {
    let manifest_bytes = fs::read(&ws.manifest_path).map_err(|e| ShedError::Io {
        path: ws.manifest_path.display().to_string(),
        message: e.to_string(),
    })?;
    let manifest_sha256 = sha256_hex(&manifest_bytes);

    let mut pkg_file_entries: BTreeMap<String, (Vec<LockedFileEntry>, String, BTreeMap<String, Vec<u8>>)> =
        BTreeMap::new();
    let mut static_data_hasher = Sha256::new();
    static_data_hasher.update(b"shed-proved-static-data-v1\n");

    for (pkg_id, pkg) in resolved_pkgs {
        let collected = collect_preflight_files(pkg)?;
        let pkg_manifest_sha256 = collected
            .get("Shed.toml")
            .map(|b| sha256_hex(b))
            .unwrap_or_else(|| sha256_hex(b""));
        let mut entries = Vec::with_capacity(collected.len());
        for (rel_path, bytes) in &collected {
            entries.push(LockedFileEntry {
                path: rel_path.clone(),
                bytes: bytes.len() as u64,
                sha256: sha256_hex(bytes),
            });
        }
        let mut declared_data = pkg.all_declared_data_files();
        declared_data.sort();
        for data_rel in declared_data {
            if let Some(bytes) = collected.get(&data_rel) {
                static_data_hasher.update(pkg_id.as_bytes());
                static_data_hasher.update(b"\0");
                static_data_hasher.update(data_rel.as_bytes());
                static_data_hasher.update(b"\0");
                static_data_hasher.update(sha256_hex(bytes).as_bytes());
                static_data_hasher.update(b"\n");
            }
        }
        pkg_file_entries.insert(pkg_id.clone(), (entries, pkg_manifest_sha256, collected));
    }
    let static_data_sha256 = static_data_hasher.finalize_hex();

    let mut per_crate_source_digests: Vec<CrateSourceDigest> = Vec::with_capacity(plan.crates.len());
    let mut crate_digest_map: BTreeMap<String, String> = BTreeMap::new();
    for c in &plan.crates {
        let pkg = &resolved_pkgs[&c.package_id];
        let (entries, pkg_manifest_sha256, _) = &pkg_file_entries[&c.package_id];
        let krate_data: Vec<String> = pkg
            .find_crate(&c.name)
            .map(|k| k.data.clone())
            .unwrap_or_default();
        let all_crate_data: BTreeSet<String> = pkg
            .crates
            .iter()
            .flat_map(|k| k.data.iter().cloned())
            .collect();
        let mut effective_data = krate_data;
        for pkg_data in &pkg.data {
            if !all_crate_data.contains(pkg_data) {
                effective_data.push(pkg_data.clone());
            }
        }
        effective_data.sort();
        effective_data.dedup();
        let tree_sha = compute_crate_tree_sha256_with_data(
            entries,
            &c.source_root,
            c.contract_lock.as_deref(),
            &effective_data,
        );
        let mut h = Sha256::new();
        h.update(b"shed-proved-crate-source-v1\n");
        h.update(c.canonical_id().as_bytes());
        h.update(b"\0");
        h.update(pkg_manifest_sha256.as_bytes());
        h.update(b"\0");
        h.update(tree_sha.as_bytes());
        h.update(b"\n");
        let combined = h.finalize_hex();
        crate_digest_map.insert(c.canonical_id(), combined.clone());
        per_crate_source_digests.push(CrateSourceDigest {
            crate_id: c.canonical_id(),
            source_tree_sha256: combined,
        });
    }
    per_crate_source_digests.sort_by(|a, b| a.crate_id.cmp(&b.crate_id));

    let mut closure_hasher = Sha256::new();
    closure_hasher.update(b"shed-proved-closure-v1\n");
    for c in &plan.crates {
        let cid = c.canonical_id();
        closure_hasher.update(cid.as_bytes());
        closure_hasher.update(b"\0");
        closure_hasher.update(crate_digest_map[&cid].as_bytes());
        closure_hasher.update(b"\0");
        for dep in &c.resolved_deps {
            closure_hasher.update(dep.as_bytes());
            closure_hasher.update(b",");
        }
        closure_hasher.update(b"\n");
    }
    let transitive_closure_sha256 = closure_hasher.finalize_hex();

    let toolchain = BindingToolchain {
        impl_id: "rattle".to_string(),
        compiler_revision: plan.toolchain.rattle_commit.clone(),
        target_triple: "x86_64-linux".to_string(),
        bazel_version: plan.toolchain.bazel_version.clone(),
    };

    let ctx = BindingContext {
        manifest_sha256,
        lock_sha256: None,
        per_crate_source_digests,
        transitive_closure_sha256,
        static_data_sha256,
        toolchain,
        assumptions_mask,
        policy_version: PROVED_POLICY_VERSION,
        gate_bin_sha256: gate_bin_sha256.map(|s| s.to_string()),
    };

    let reusable_input_digest = compute_reusable_input_digest(payload_sha256, &ctx, true, false);
    Ok((ctx, reusable_input_digest))
}

fn compute_reusable_input_digest(
    payload_sha256: &str,
    ctx: &BindingContext,
    preflight_only: bool,
    locked_artifact_verified: bool,
) -> String {
    let mut h = Sha256::new();
    h.update(b"shed-proved-binding-v1\n");
    h.update(b"payload=");
    h.update(payload_sha256.as_bytes());
    h.update(b"\nmanifest=");
    h.update(ctx.manifest_sha256.as_bytes());
    h.update(b"\nlock=");
    match &ctx.lock_sha256 {
        Some(l) => h.update(l.as_bytes()),
        None => h.update(b"none"),
    }
    h.update(b"\n");
    for d in &ctx.per_crate_source_digests {
        h.update(b"crate=");
        h.update(d.crate_id.as_bytes());
        h.update(b":");
        h.update(d.source_tree_sha256.as_bytes());
        h.update(b"\n");
    }
    h.update(b"closure=");
    h.update(ctx.transitive_closure_sha256.as_bytes());
    h.update(b"\ndata=");
    h.update(ctx.static_data_sha256.as_bytes());
    h.update(b"\ntoolchain=");
    h.update(ctx.toolchain.impl_id.as_bytes());
    h.update(b":");
    h.update(ctx.toolchain.compiler_revision.as_bytes());
    h.update(b":");
    h.update(ctx.toolchain.target_triple.as_bytes());
    h.update(b":");
    h.update(ctx.toolchain.bazel_version.as_bytes());
    h.update(b"\nassumptions=");
    h.update(ctx.assumptions_mask.to_string().as_bytes());
    h.update(b"\npolicy_version=");
    h.update(ctx.policy_version.to_string().as_bytes());
    h.update(b"\ngate_bin=");
    match &ctx.gate_bin_sha256 {
        Some(g) => h.update(g.as_bytes()),
        None => h.update(b"none"),
    }
    h.update(b"\npreflight_only=");
    h.update(if preflight_only { b"1" } else { b"0" });
    h.update(b"\nlocked_artifact_verified=");
    h.update(if locked_artifact_verified { b"1" } else { b"0" });
    h.update(b"\n");
    h.finalize_hex()
}

/// Strictly verifies `stdout` against the exact ordered list of expected typed gate replies
/// and the single matching final `VERDICT ACCEPT checks=<N>` line.
fn verify_gate_protocol_output(
    stdout: &str,
    expected_checks: &[ExpectedGateCheck],
) -> Result<u64, ShedError> {
    if expected_checks.is_empty() {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "expected gate check list must be non-empty".to_string(),
        });
    }
    if stdout.contains('\0') {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "malformed proved gate output: contains NUL byte".to_string(),
        });
    }
    if !stdout.ends_with('\n') {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "truncated proved gate output: missing trailing newline".to_string(),
        });
    }
    let lines: Vec<&str> = stdout[..stdout.len() - 1].split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        if line.is_empty() || line.contains('\r') {
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!(
                    "malformed proved gate output at line {}: empty line or CR character",
                    idx + 1
                ),
            });
        }
        if line.contains("REJECT") || line.contains("PARSE_ERROR") {
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!(
                    "proved gate reported unexpected failure line despite exit 0: '{}'",
                    line
                ),
            });
        }
    }

    let expected_total_lines = expected_checks.len() + 1;
    if lines.len() != expected_total_lines {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate protocol line count mismatch: got {} lines, expected {} ({} checks + 1 verdict)",
                lines.len(),
                expected_total_lines,
                expected_checks.len()
            ),
        });
    }

    for (idx, expected) in expected_checks.iter().enumerate() {
        let actual = lines[idx];
        let expected_line = expected.expected_reply_line()?;
        if actual != expected_line {
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!(
                    "proved gate protocol mismatch at check {}: got '{}', expected '{}'",
                    idx, actual, expected_line
                ),
            });
        }
        if let ExpectedGateCheck::Policy(exp) = expected {
            if exp.any_unknown || exp.any_unsupported || exp.any_refused {
                return Err(ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!(
                        "proved gate returned ACCEPT despite non-accepting policy summary '{}'",
                        actual
                    ),
                });
            }
        }
    }

    let expected_verdict = format!("VERDICT ACCEPT checks={}", expected_checks.len());
    let actual_verdict = lines[expected_checks.len()];
    if actual_verdict != expected_verdict {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate verdict line mismatch: got '{}', expected '{}'",
                actual_verdict, expected_verdict
            ),
        });
    }

    Ok(expected_checks.len() as u64)
}

/// Runs the user-supplied `gate_bin` on `normalized` using `DEFAULT_GATE_TIMEOUT`.
pub fn run_proved_gate(
    gate_bin: &Path,
    normalized: &NormalizedGateInput,
) -> Result<ProvedGateReport, ShedError> {
    run_proved_gate_with_timeout(gate_bin, normalized, DEFAULT_GATE_TIMEOUT)
}

/// Runs the user-supplied `gate_bin` on `normalized` with explicit bounded output sizes and
/// timeout + clean `kill()`/`wait()` teardown.
pub fn run_proved_gate_with_timeout(
    gate_bin: &Path,
    normalized: &NormalizedGateInput,
    timeout: Duration,
) -> Result<ProvedGateReport, ShedError> {
    let meta = fs::metadata(gate_bin).map_err(|e| ShedError::VerificationFailed {
        stage: "proved-gate",
        message: format!(
            "proved gate binary '{}' is unavailable: {}",
            gate_bin.display(),
            e
        ),
    })?;
    if !meta.is_file() {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate path '{}' is not a regular file",
                gate_bin.display()
            ),
        });
    }
    let bin_bytes = fs::read(gate_bin).map_err(|e| ShedError::VerificationFailed {
        stage: "proved-gate",
        message: format!(
            "failed to read proved gate binary '{}': {}",
            gate_bin.display(),
            e
        ),
    })?;
    let gate_bin_sha256 = sha256_hex(&bin_bytes);

    let mut child = {
        let mut last_err = None;
        let mut spawned = None;
        for attempt in 0..5 {
            match Command::new(gate_bin)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(c) => {
                    spawned = Some(c);
                    break;
                }
                Err(e) if e.raw_os_error() == Some(26) && attempt < 4 => {
                    last_err = Some(e);
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        match spawned {
            Some(c) => c,
            None => {
                return Err(ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!(
                        "failed to execute proved gate binary '{}': {}",
                        gate_bin.display(),
                        last_err.map(|e| e.to_string()).unwrap_or_default()
                    ),
                });
            }
        }
    };

    let stdin_payload = normalized.payload.clone().into_bytes();
    let writer_handle = child.stdin.take().map(|mut stdin| {
        thread::spawn(move || {
            let _ = stdin.write_all(&stdin_payload);
            drop(stdin);
        })
    });

    let stdout_overflow = Arc::new(AtomicBool::new(false));
    let stderr_overflow = Arc::new(AtomicBool::new(false));

    let out_flag = Arc::clone(&stdout_overflow);
    let stdout_handle = child.stdout.take().map(|stdout| {
        thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            stdout
                .take((MAX_GATE_STDOUT_BYTES + 1) as u64)
                .read_to_end(&mut buf)?;
            if buf.len() > MAX_GATE_STDOUT_BYTES {
                out_flag.store(true, Ordering::SeqCst);
            }
            Ok(buf)
        })
    });

    let err_flag = Arc::clone(&stderr_overflow);
    let stderr_handle = child.stderr.take().map(|stderr| {
        thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            stderr
                .take((MAX_GATE_STDERR_BYTES + 1) as u64)
                .read_to_end(&mut buf)?;
            if buf.len() > MAX_GATE_STDERR_BYTES {
                err_flag.store(true, Ordering::SeqCst);
            }
            Ok(buf)
        })
    });

    let start = Instant::now();
    let status = loop {
        if stdout_overflow.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = writer_handle {
                let _ = h.join();
            }
            if let Some(h) = stdout_handle {
                let _ = h.join();
            }
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!(
                    "proved gate stdout exceeded maximum {} bytes (terminated)",
                    MAX_GATE_STDOUT_BYTES
                ),
            });
        }
        if stderr_overflow.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = writer_handle {
                let _ = h.join();
            }
            if let Some(h) = stdout_handle {
                let _ = h.join();
            }
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!(
                    "proved gate stderr exceeded maximum {} bytes (terminated)",
                    MAX_GATE_STDERR_BYTES
                ),
            });
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(ShedError::VerificationFailed {
                        stage: "proved-gate",
                        message: format!(
                            "proved gate execution timed out after {} ms (terminated cleanly)",
                            timeout.as_millis()
                        ),
                    });
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = writer_handle {
                    let _ = h.join();
                }
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(ShedError::VerificationFailed {
                    stage: "proved-gate",
                    message: format!("failed waiting for proved gate binary: {}", e),
                });
            }
        }
    };

    if let Some(h) = writer_handle {
        let _ = h.join();
    }
    let stdout_bytes = match stdout_handle {
        Some(h) => h
            .join()
            .map_err(|_| ShedError::VerificationFailed {
                stage: "proved-gate",
                message: "proved gate stdout reader panicked".to_string(),
            })?
            .map_err(|e| ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!("failed reading proved gate stdout: {}", e),
            })?,
        None => Vec::new(),
    };
    let stderr_bytes = match stderr_handle {
        Some(h) => h
            .join()
            .map_err(|_| ShedError::VerificationFailed {
                stage: "proved-gate",
                message: "proved gate stderr reader panicked".to_string(),
            })?
            .map_err(|e| ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!("failed reading proved gate stderr: {}", e),
            })?,
        None => Vec::new(),
    };

    if stdout_bytes.len() > MAX_GATE_STDOUT_BYTES {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate stdout exceeded maximum {} bytes",
                MAX_GATE_STDOUT_BYTES
            ),
        });
    }
    if stderr_bytes.len() > MAX_GATE_STDERR_BYTES {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate stderr exceeded maximum {} bytes",
                MAX_GATE_STDERR_BYTES
            ),
        });
    }

    let stdout = String::from_utf8(stdout_bytes).map_err(|_| ShedError::VerificationFailed {
        stage: "proved-gate",
        message: "proved gate emitted non-UTF-8 stdout".to_string(),
    })?;

    if !status.success() {
        let verdict_line = stdout
            .lines()
            .rev()
            .find(|l| l.starts_with("VERDICT "))
            .unwrap_or("VERDICT UNKNOWN");
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate refused plan (exit={:?}): {} [gate_sha256={}, payload_sha256={}]",
                status.code(),
                verdict_line,
                gate_bin_sha256,
                normalized.payload_sha256
            ),
        });
    }

    let checks_run = verify_gate_protocol_output(&stdout, &normalized.expected_checks)?;

    Ok(ProvedGateReport {
        gate_bin: gate_bin.display().to_string(),
        gate_bin_sha256,
        payload_sha256: normalized.payload_sha256.clone(),
        reusable_input_digest: None,
        binding_context: None,
        verdict: "ACCEPT".to_string(),
        checks_run,
        check_counts: normalized.check_counts.clone(),
        policy_summary: normalized.policy_summary.clone(),
        unknown_facts: normalized.unknown_facts.clone(),
        n_crates: normalized.n_crates,
        n_packages: normalized.n_packages,
        n_edges: normalized.n_edges,
        n_roots: normalized.n_roots,
        raw_output: stdout,
        preflight_only: true,
        locked_artifact_verified: false,
        signed: false,
        authorizes_publish: false,
    })
}

/// Resolves a workspace and normalizes its plan into an `SG1` payload.
pub fn normalize_workspace_to_sg1(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
) -> Result<NormalizedGateInput, ShedError> {
    let (plan, resolved_pkgs) = resolve_plan(ws, requested_roots)?;
    normalize_plan_to_sg1_with_policy(&plan, &resolved_pkgs, Some(&ws.policy))
}

/// Runs standard Rust preflight verification followed by the explicit offline proved gate,
/// binding the result separately to exact inputs, toolchain, assumptions, policy version, and
/// gate binary identity.
pub fn verify_workspace_with_proved_gate(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
    gate_bin: &Path,
) -> Result<(VerificationReport, ProvedGateReport), ShedError> {
    let vrep = verify_workspace(ws, requested_roots)?;
    let (plan, resolved_pkgs) = resolve_plan(ws, requested_roots)?;
    let normalized = normalize_plan_to_sg1_with_policy(&plan, &resolved_pkgs, Some(&ws.policy))?;
    let mut grep = run_proved_gate(gate_bin, &normalized)?;
    let (ctx, digest) = compute_binding_context(
        ws,
        &plan,
        &resolved_pkgs,
        &normalized.payload_sha256,
        normalized.assumptions_mask,
        Some(&grep.gate_bin_sha256),
    )?;
    grep.binding_context = Some(ctx);
    grep.reusable_input_digest = Some(digest);
    Ok((vrep, grep))
}

fn json_string_array(items: &[&str]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_quote(s));
    }
    out.push(']');
    out
}

fn json_owned_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_quote(s));
    }
    out.push(']');
    out
}

/// Renders combined verification + proved gate output in text or JSON format.
pub fn render_proved_gate_report(
    vrep: &VerificationReport,
    grep: &ProvedGateReport,
    fmt: OutputFormat,
) -> Result<String, ShedError> {
    let executed_tags = grep.check_counts.executed_tags();
    match fmt {
        OutputFormat::Json => {
            let mut out = String::new();
            let binding_json = match &grep.binding_context {
                Some(ctx) => {
                    let mut crates_json = String::from("[");
                    for (i, c) in ctx.per_crate_source_digests.iter().enumerate() {
                        if i > 0 {
                            crates_json.push(',');
                        }
                        write!(
                            crates_json,
                            "{{\"crate_id\":{},\"source_tree_sha256\":{}}}",
                            json_quote(&c.crate_id),
                            json_quote(&c.source_tree_sha256),
                        )
                        .unwrap();
                    }
                    crates_json.push(']');
                    let lock_json = match &ctx.lock_sha256 {
                        Some(l) => json_quote(l),
                        None => "null".to_string(),
                    };
                    let gate_json = match &ctx.gate_bin_sha256 {
                        Some(g) => json_quote(g),
                        None => "null".to_string(),
                    };
                    format!(
                        "{{\"manifest_sha256\":{},\"lock_sha256\":{},\"per_crate_source_digests\":{},\"transitive_closure_sha256\":{},\"static_data_sha256\":{},\"toolchain\":{{\"impl_id\":{},\"compiler_revision\":{},\"target_triple\":{},\"bazel_version\":{}}},\"assumptions_mask\":{},\"policy_version\":{},\"gate_bin_sha256\":{}}}",
                        json_quote(&ctx.manifest_sha256),
                        lock_json,
                        crates_json,
                        json_quote(&ctx.transitive_closure_sha256),
                        json_quote(&ctx.static_data_sha256),
                        json_quote(&ctx.toolchain.impl_id),
                        json_quote(&ctx.toolchain.compiler_revision),
                        json_quote(&ctx.toolchain.target_triple),
                        json_quote(&ctx.toolchain.bazel_version),
                        ctx.assumptions_mask,
                        ctx.policy_version,
                        gate_json,
                    )
                }
                None => "null".to_string(),
            };
            let reusable_json = match &grep.reusable_input_digest {
                Some(d) => json_quote(d),
                None => "null".to_string(),
            };
            let policy_json = match &grep.policy_summary {
                Some(p) => format!(
                    "{{\"outcome\":{},\"assumptions_mask\":{},\"unproved_mask\":{},\"foreign_rules_mask\":{},\"reason_mask\":{},\"any_unknown\":{},\"any_unsupported\":{},\"any_refused\":{},\"entry_count\":{},\"auto_approved\":{}}}",
                    json_quote(&p.outcome),
                    p.assumptions_mask,
                    p.unproved_mask,
                    p.foreign_rules_mask,
                    p.reason_mask,
                    p.any_unknown,
                    p.any_unsupported,
                    p.any_refused,
                    p.entry_count,
                    p.auto_approved,
                ),
                None => "null".to_string(),
            };
            writeln!(
                out,
                "{{\"verdict\":{},\"checks_run\":{},\"checks_executed\":{},\"checks_standalone\":{},\"checks_executed_counts\":{{\"G\":{},\"E\":{},\"C\":{},\"P\":{},\"R\":{},\"V\":{}}},\"n_crates\":{},\"n_packages\":{},\"n_edges\":{},\"n_roots\":{},\"gate_bin_sha256\":{},\"payload_sha256\":{},\"reusable_input_digest\":{},\"binding_context\":{},\"policy_summary\":{},\"unknown_facts\":{},\"preflight_only\":{},\"locked_artifact_verified\":{},\"proof_verdict\":{},\"signed\":false,\"authorizes_publish\":false,\"rust_policy_checked\":{}}}",
                json_quote(&grep.verdict),
                grep.checks_run,
                json_string_array(&executed_tags),
                json_string_array(STANDALONE_CHECKS),
                grep.check_counts.order,
                grep.check_counts.export,
                grep.check_counts.closure,
                grep.check_counts.policy,
                grep.check_counts.reuse,
                grep.check_counts.coverage,
                grep.n_crates,
                grep.n_packages,
                grep.n_edges,
                grep.n_roots,
                json_quote(&grep.gate_bin_sha256),
                json_quote(&grep.payload_sha256),
                reusable_json,
                binding_json,
                policy_json,
                json_owned_string_array(&grep.unknown_facts),
                grep.preflight_only,
                grep.locked_artifact_verified,
                json_quote(vrep.proof_verdict),
                vrep.policy_checked,
            )
            .unwrap();
            Ok(out)
        }
        OutputFormat::Text => {
            let mut out = String::new();
            writeln!(out, "proved_gate: {}", grep.verdict).unwrap();
            writeln!(out, "checks_run: {}", grep.checks_run).unwrap();
            writeln!(
                out,
                "checks_executed: {} (G={} E={} C={} P={})",
                executed_tags.join(","),
                grep.check_counts.order,
                grep.check_counts.export,
                grep.check_counts.closure,
                grep.check_counts.policy
            )
            .unwrap();
            writeln!(out, "checks_standalone: {}", STANDALONE_CHECKS.join(",")).unwrap();
            writeln!(
                out,
                "graph: crates={} packages={} edges={} roots={}",
                grep.n_crates, grep.n_packages, grep.n_edges, grep.n_roots
            )
            .unwrap();
            writeln!(out, "gate_bin_sha256: {}", grep.gate_bin_sha256).unwrap();
            writeln!(out, "payload_sha256: {}", grep.payload_sha256).unwrap();
            if let Some(ref d) = grep.reusable_input_digest {
                writeln!(out, "reusable_input_digest: {}", d).unwrap();
            }
            if let Some(ref p) = grep.policy_summary {
                writeln!(
                    out,
                    "policy_summary: outcome={} assumptions={} unproved={} foreign={} reason={} entries={} auto_approved={}",
                    p.outcome,
                    p.assumptions_mask,
                    p.unproved_mask,
                    p.foreign_rules_mask,
                    p.reason_mask,
                    p.entry_count,
                    p.auto_approved
                )
                .unwrap();
            }
            writeln!(out, "preflight_only: {}", grep.preflight_only).unwrap();
            writeln!(
                out,
                "locked_artifact_verified: {}",
                grep.locked_artifact_verified
            )
            .unwrap();
            writeln!(out, "rust_preflight_proof_verdict: {}", vrep.proof_verdict).unwrap();
            writeln!(out, "signed: false").unwrap();
            writeln!(out, "authorizes_publish: false").unwrap();
            Ok(out)
        }
        OutputFormat::Toml => Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "--proved-gate supports --format text and --format json only (got toml)"
                .to_string(),
        }),
        OutputFormat::JsonV2 => Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "--proved-gate supports --format text and --format json only (got json-v2)"
                .to_string(),
        }),
    }
}
