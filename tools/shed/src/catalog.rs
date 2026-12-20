//! Offline, versioned catalog snapshot model, multi-implementation compatibility
//! tracker, deterministic read-only query layer, and reusable compatibility corpus.
//!
//! Shared between the `shed` CLI and the isolated `tools/shed-mcp` service.
//! Strictly read-only: zero network access, zero filesystem writes, zero subprocesses.
//! Only public review levels `Listed`, `Tested`, and `Proved` are representable
//! (with `None` restricted to unlisted candidates or synthetic fixtures).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::format::json_quote;

pub const CATALOG_SNAPSHOT_SCHEMA: u32 = 1;
pub const CATALOG_SNAPSHOT_KIND: &str = "shed-catalog-snapshot";
pub const CATALOG_QUERY_SCHEMA: u32 = 2;
pub const CATALOG_QUERY_KIND: &str = "shed-catalog-query";
pub const CORPUS_SCHEMA: u32 = 1;
pub const CORPUS_KIND: &str = "shed-compatibility-corpus";
pub const CONTRACT_COVERAGE_SCHEMA: &str = "shed-contract-coverage-v1";

pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 25;
pub const MAX_RESPONSE_BYTES: usize = 65_536;
pub const MAX_QUERY_TEXT_BYTES: usize = 256;
pub const MAX_CURSOR_BYTES: usize = 128;

pub const ALLOWED_REVIEW_LEVEL_LABELS: [&str; 3] = ["Listed", "Tested", "Proved"];

pub const ORIGIN_TRUST_ROOT: &str = "external-snapshot-signature-or-tuf-required";
pub const ORIGIN_TRUST_ROOT_NOTE: &str = "Structural and referential integrity of the evidence graph is validated offline. Cryptographic origin authentication (such as a signed snapshot, TUF metadata, or transparency log) is not verified by this loader and must be enforced at publication/deployment.";

// ============================================================================
// Minimal deterministic sorted-key JSON value & renderer (zero external deps)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Str(String),
    Arr(Vec<JsonValue>),
    Obj(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub fn obj() -> BTreeMap<String, JsonValue> {
        BTreeMap::new()
    }

    pub fn from_str(s: &str) -> Self {
        JsonValue::Str(s.to_string())
    }

    pub fn from_opt_str(s: &Option<String>) -> Self {
        match s {
            Some(v) => JsonValue::Str(v.clone()),
            None => JsonValue::Null,
        }
    }

    pub fn str_array(items: &[String]) -> Self {
        JsonValue::Arr(items.iter().map(|s| JsonValue::Str(s.clone())).collect())
    }

    pub fn to_json_pretty(&self) -> String {
        let mut out = String::new();
        self.write_pretty(&mut out, 0);
        out.push('\n');
        out
    }

    pub fn to_json_compact(&self) -> String {
        let mut out = String::new();
        self.write_compact(&mut out);
        out
    }

    fn write_pretty(&self, out: &mut String, indent: usize) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonValue::Int(n) => out.push_str(&n.to_string()),
            JsonValue::UInt(n) => out.push_str(&n.to_string()),
            JsonValue::Str(s) => out.push_str(&json_quote(s)),
            JsonValue::Arr(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                let pad = " ".repeat(indent);
                let inner = " ".repeat(indent + 2);
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    out.push_str(&inner);
                    item.write_pretty(out, indent + 2);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push(']');
            }
            JsonValue::Obj(map) => {
                if map.is_empty() {
                    out.push_str("{}");
                    return;
                }
                let pad = " ".repeat(indent);
                let inner = " ".repeat(indent + 2);
                out.push_str("{\n");
                let total = map.len();
                for (i, (k, v)) in map.iter().enumerate() {
                    out.push_str(&inner);
                    out.push_str(&json_quote(k));
                    out.push_str(": ");
                    v.write_pretty(out, indent + 2);
                    if i + 1 < total {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push('}');
            }
        }
    }

    fn write_compact(&self, out: &mut String) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonValue::Int(n) => out.push_str(&n.to_string()),
            JsonValue::UInt(n) => out.push_str(&n.to_string()),
            JsonValue::Str(s) => out.push_str(&json_quote(s)),
            JsonValue::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_compact(out);
                }
                out.push(']');
            }
            JsonValue::Obj(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&json_quote(k));
                    out.push(':');
                    v.write_compact(out);
                }
                out.push('}');
            }
        }
    }
}

// ============================================================================
// Core Enums
// ============================================================================

/// Distinguishes local demonstration fixtures from a live admitted catalog projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogMode {
    FixtureDemo,
    PublicDeployed,
}

impl CatalogMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            CatalogMode::FixtureDemo => "fixture-demo",
            CatalogMode::PublicDeployed => "public-deployed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "fixture-demo" => Some(CatalogMode::FixtureDemo),
            "public-deployed" => Some(CatalogMode::PublicDeployed),
            _ => None,
        }
    }

    pub fn admission_authoritative(&self) -> bool {
        matches!(self, CatalogMode::PublicDeployed)
    }
}

/// The ONLY public review levels permitted by `tools/shed/AGENTS.md`.
/// Never add custom badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReviewLevel {
    Listed,
    Tested,
    Proved,
}

impl ReviewLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReviewLevel::Listed => "Listed",
            ReviewLevel::Tested => "Tested",
            ReviewLevel::Proved => "Proved",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Listed" => Some(ReviewLevel::Listed),
            "Tested" => Some(ReviewLevel::Tested),
            "Proved" => Some(ReviewLevel::Proved),
            _ => None,
        }
    }
}

/// Validates a raw review level label from an external snapshot before constructing a `ReviewLevel`.
pub fn validate_review_level_label(label: Option<&str>) -> Result<Option<ReviewLevel>, String> {
    match label {
        None => Ok(None),
        Some(raw) => match ReviewLevel::parse(raw) {
            Some(level) => Ok(Some(level)),
            None => Err(format!(
                "invalid review_level '{}': only null, \"Listed\", \"Tested\", or \"Proved\" are allowed",
                sanitize_text(raw, 64)
            )),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplClassification {
    Reference,
    Fork,
    Port,
    Repackaged,
    Independent,
}

impl ImplClassification {
    pub fn as_str(&self) -> &'static str {
        match self {
            ImplClassification::Reference => "reference",
            ImplClassification::Fork => "fork",
            ImplClassification::Port => "port",
            ImplClassification::Repackaged => "repackaged",
            ImplClassification::Independent => "independent",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "reference" => Some(ImplClassification::Reference),
            "fork" => Some(ImplClassification::Fork),
            "port" => Some(ImplClassification::Port),
            "repackaged" => Some(ImplClassification::Repackaged),
            "independent" => Some(ImplClassification::Independent),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictState {
    Pass,
    Fail,
    Unsupported,
    Blocked,
    Untested,
}

impl VerdictState {
    pub fn as_str(&self) -> &'static str {
        match self {
            VerdictState::Pass => "pass",
            VerdictState::Fail => "fail",
            VerdictState::Unsupported => "unsupported",
            VerdictState::Blocked => "blocked",
            VerdictState::Untested => "untested",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pass" => Some(VerdictState::Pass),
            "fail" => Some(VerdictState::Fail),
            "unsupported" => Some(VerdictState::Unsupported),
            "blocked" => Some(VerdictState::Blocked),
            "untested" => Some(VerdictState::Untested),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOperation {
    Search,
    Inspect,
    Example,
    Evidence,
    Compare,
    Plan,
    Explain,
    Contracts,
    Gaps,
    CompareContracts,
}

impl QueryOperation {
    pub fn as_str(&self) -> &'static str {
        match self {
            QueryOperation::Search => "search",
            QueryOperation::Inspect => "inspect",
            QueryOperation::Example => "example",
            QueryOperation::Evidence => "evidence",
            QueryOperation::Compare => "compare",
            QueryOperation::Plan => "plan",
            QueryOperation::Explain => "explain",
            QueryOperation::Contracts => "contracts",
            QueryOperation::Gaps => "gaps",
            QueryOperation::CompareContracts => "compare-contracts",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOutcome {
    Ok,
    NoMatch,
    Blocked,
    NotFound,
    InvalidRequest,
}

impl QueryOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            QueryOutcome::Ok => "ok",
            QueryOutcome::NoMatch => "no_match",
            QueryOutcome::Blocked => "blocked",
            QueryOutcome::NotFound => "not_found",
            QueryOutcome::InvalidRequest => "invalid_request",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryReason {
    Ok,
    UnsupportedCapability,
    UnknownCapability,
    MissingEvidence,
    PlatformGap,
    HumanReviewRequired,
    NotFound,
    PrivateExport,
    InvalidArgument,
    CheckerUnavailable,
    BehavioralDivergence,
    ReleaseUnavailable,
    StaleCursor,
    CoverageMissing,
    CoverageIncomplete,
    CoverageUnavailable,
    CoverageMismatched,
    CoverageStale,
}

impl QueryReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            QueryReason::Ok => "ok",
            QueryReason::UnsupportedCapability => "unsupported_capability",
            QueryReason::UnknownCapability => "unknown_capability",
            QueryReason::MissingEvidence => "missing_evidence",
            QueryReason::PlatformGap => "platform_gap",
            QueryReason::HumanReviewRequired => "human_review_required",
            QueryReason::NotFound => "not_found",
            QueryReason::PrivateExport => "private_export",
            QueryReason::InvalidArgument => "invalid_argument",
            QueryReason::CheckerUnavailable => "checker_unavailable",
            QueryReason::BehavioralDivergence => "behavioral_divergence",
            QueryReason::ReleaseUnavailable => "release_unavailable",
            QueryReason::StaleCursor => "stale_cursor",
            QueryReason::CoverageMissing => "coverage_missing",
            QueryReason::CoverageIncomplete => "coverage_incomplete",
            QueryReason::CoverageUnavailable => "coverage_unavailable",
            QueryReason::CoverageMismatched => "coverage_mismatched",
            QueryReason::CoverageStale => "coverage_stale",
        }
    }
}

/// Availability status for new dependency locks, distinct from historical evidence presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseAvailability {
    Active,
    Yanked,
    Unavailable,
}

impl ReleaseAvailability {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReleaseAvailability::Active => "active",
            ReleaseAvailability::Yanked => "yanked",
            ReleaseAvailability::Unavailable => "unavailable",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(ReleaseAvailability::Active),
            "yanked" => Some(ReleaseAvailability::Yanked),
            "unavailable" => Some(ReleaseAvailability::Unavailable),
            _ => None,
        }
    }
}

/// Structured evidence record categories for public snapshot graph verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EvidenceKind {
    SourceAuthorshipLicense,
    HumanAdmission,
    BuildTest,
    AiReview,
    ContractProof,
    CompatibilityVerdict,
}

impl EvidenceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EvidenceKind::SourceAuthorshipLicense => "source_authorship_license",
            EvidenceKind::HumanAdmission => "human_admission",
            EvidenceKind::BuildTest => "build_test",
            EvidenceKind::AiReview => "ai_review",
            EvidenceKind::ContractProof => "contract_proof",
            EvidenceKind::CompatibilityVerdict => "compatibility_verdict",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "source_authorship_license" => Some(EvidenceKind::SourceAuthorshipLicense),
            "human_admission" => Some(EvidenceKind::HumanAdmission),
            "build_test" => Some(EvidenceKind::BuildTest),
            "ai_review" => Some(EvidenceKind::AiReview),
            "contract_proof" => Some(EvidenceKind::ContractProof),
            "compatibility_verdict" => Some(EvidenceKind::CompatibilityVerdict),
            _ => None,
        }
    }
}

/// Structured evidence entry binding a claim or verdict to exact package, pin, archive,
/// transitive closure, toolchain, and target coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRecord {
    pub evidence_id: String,
    pub kind: EvidenceKind,
    pub package_id: String,
    pub version: String,
    pub source_pin_revision: String,
    pub source_pin_tree_sha256: String,
    pub source_pin_subdir: String,
    pub archive_sha256: String,
    pub closure_sha256: String,
    pub impl_id: Option<String>,
    pub impl_revision: Option<String>,
    pub impl_binary_sha256: Option<String>,
    pub impl_flags: Vec<String>,
    pub rules_digest: Option<String>,
    pub assumptions_digest: Option<String>,
    pub target_triple: Option<String>,
    pub checker_id: Option<String>,
    pub checker_version: Option<String>,
    pub result: VerdictState,
    pub digest_sha256: String,
    pub synthetic: bool,
}

impl EvidenceRecord {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "archive_sha256".into(),
            JsonValue::from_str(&self.archive_sha256),
        );
        m.insert(
            "assumptions_digest".into(),
            JsonValue::from_opt_str(&self.assumptions_digest),
        );
        m.insert(
            "checker_id".into(),
            JsonValue::from_opt_str(&self.checker_id),
        );
        m.insert(
            "checker_version".into(),
            JsonValue::from_opt_str(&self.checker_version),
        );
        m.insert(
            "closure_sha256".into(),
            JsonValue::from_str(&self.closure_sha256),
        );
        m.insert(
            "digest_sha256".into(),
            JsonValue::from_str(&self.digest_sha256),
        );
        m.insert("evidence_id".into(), JsonValue::from_str(&self.evidence_id));
        m.insert(
            "impl_binary_sha256".into(),
            JsonValue::from_opt_str(&self.impl_binary_sha256),
        );
        m.insert(
            "impl_flags".into(),
            JsonValue::str_array(&self.impl_flags),
        );
        m.insert("impl_id".into(), JsonValue::from_opt_str(&self.impl_id));
        m.insert(
            "impl_revision".into(),
            JsonValue::from_opt_str(&self.impl_revision),
        );
        m.insert("kind".into(), JsonValue::from_str(self.kind.as_str()));
        m.insert("package_id".into(), JsonValue::from_str(&self.package_id));
        m.insert("result".into(), JsonValue::from_str(self.result.as_str()));
        m.insert(
            "rules_digest".into(),
            JsonValue::from_opt_str(&self.rules_digest),
        );
        m.insert(
            "source_pin_revision".into(),
            JsonValue::from_str(&self.source_pin_revision),
        );
        m.insert(
            "source_pin_subdir".into(),
            JsonValue::from_str(&self.source_pin_subdir),
        );
        m.insert(
            "source_pin_tree_sha256".into(),
            JsonValue::from_str(&self.source_pin_tree_sha256),
        );
        m.insert("synthetic".into(), JsonValue::Bool(self.synthetic));
        m.insert(
            "target_triple".into(),
            JsonValue::from_opt_str(&self.target_triple),
        );
        m.insert("version".into(), JsonValue::from_str(&self.version));
        JsonValue::Obj(m)
    }
}

/// Structured offline snapshot validation result separating graph integrity from origin auth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotValidationReport {
    pub valid: bool,
    pub catalog_mode: CatalogMode,
    pub snapshot_id: String,
    pub snapshot_sha256: String,
    pub evidence_graph_verified: bool,
    pub origin_authenticated: bool,
    pub origin_trust_root: &'static str,
    pub trust_root_note: &'static str,
    pub package_count: usize,
    pub active_package_count: usize,
    pub empty_catalog: bool,
    pub errors: Vec<String>,
}

/// Computes an opaque deterministic SHA-256 digest over a package's private helpers
/// without exposing helper crate names or internal paths in public projections.
pub fn compute_private_helper_digest(helpers: &[PrivateHelper]) -> Option<String> {
    if helpers.is_empty() {
        return None;
    }
    let mut sorted: Vec<&PrivateHelper> = helpers.iter().collect();
    sorted.sort_by(|a, b| (&a.name, &a.crate_name).cmp(&(&b.name, &b.crate_name)));
    let mut h = crate::sha256::Sha256::new();
    h.update(b"shed-private-helper-digest-v1\n");
    for helper in sorted {
        let mut used = helper.used_by.clone();
        used.sort();
        for (label, val) in [
            (b"name".as_slice(), helper.name.as_bytes()),
            (b"crate_name".as_slice(), helper.crate_name.as_bytes()),
            (b"source_root".as_slice(), helper.source_root.as_bytes()),
            (
                b"content_sha256".as_slice(),
                helper.content_sha256.as_bytes(),
            ),
            (
                b"unused".as_slice(),
                if helper.unused { b"true" } else { b"false" },
            ),
        ] {
            h.update(label);
            h.update(b":");
            h.update(&(val.len() as u64).to_be_bytes());
            h.update(b":");
            h.update(val);
            h.update(b"\n");
        }
        for u in &used {
            h.update(b"used_by:");
            h.update(&(u.len() as u64).to_be_bytes());
            h.update(b":");
            h.update(u.as_bytes());
            h.update(b"\n");
        }
    }
    Some(h.finalize_hex())
}

/// Checks whether a string contains forbidden local paths, file URIs, Windows drive paths,
/// or private/demo markers that must never appear in `public-deployed` snapshots.
pub fn contains_forbidden_public_pattern(s: &str) -> Option<&'static str> {
    for pat in [
        "/data/",
        "/home/",
        "/Users/",
        "/tmp/",
        "synthetic-fixture",
        "demo/mini-report",
        "synth/rattle-alt-llvm",
        "example.invalid/synthetic",
    ] {
        if s.contains(pat) {
            return Some(pat);
        }
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("file://") {
        return Some("file://");
    }
    if lower.contains("synthetic fixture") {
        return Some("synthetic fixture");
    }
    // Windows drive paths such as `C:\foo` or `D:/bar` at token boundaries.
    let bytes = s.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
        {
            let prev_ok = i == 0
                || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
            if prev_ok {
                return Some("windows-drive-path");
            }
        }
    }
    None
}

// ============================================================================
// Snapshot Data Model (schema = 1, kind = "shed-catalog-snapshot")
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEvidenceRef {
    pub evidence_id: String,
    pub path_label: String,
    pub sha256: String,
    pub synthetic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDef {
    pub id: String,
    pub status: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompilerImplementation {
    pub impl_id: String,
    pub project: String,
    pub upstream_url: String,
    pub classification: ImplClassification,
    pub revision: String,
    pub binary_sha256: String,
    pub host_triple: String,
    pub target_triple: String,
    pub backend: String,
    pub stdlib_id: String,
    pub checker_id: Option<String>,
    pub flags: Vec<String>,
    pub build_rules_id: String,
    pub rules_digest: Option<String>,
    pub assumptions_digest: Option<String>,
    pub synthetic: bool,
}

impl CompilerImplementation {
    pub fn identity_matches(&self, other: &CompilerImplementation) -> bool {
        self.impl_id == other.impl_id
            && self.revision == other.revision
            && self.binary_sha256 == other.binary_sha256
            && self.host_triple == other.host_triple
            && self.target_triple == other.target_triple
            && self.backend == other.backend
            && self.stdlib_id == other.stdlib_id
            && self.checker_id == other.checker_id
            && self.flags == other.flags
            && self.build_rules_id == other.build_rules_id
            && self.rules_digest == other.rules_digest
            && self.assumptions_digest == other.assumptions_digest
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "assumptions_digest".into(),
            JsonValue::from_opt_str(&self.assumptions_digest),
        );
        m.insert("backend".into(), JsonValue::from_str(&self.backend));
        m.insert(
            "binary_sha256".into(),
            JsonValue::from_str(&self.binary_sha256),
        );
        m.insert(
            "build_rules_id".into(),
            JsonValue::from_str(&self.build_rules_id),
        );
        m.insert(
            "checker_id".into(),
            JsonValue::from_opt_str(&self.checker_id),
        );
        m.insert(
            "classification".into(),
            JsonValue::from_str(self.classification.as_str()),
        );
        m.insert("flags".into(), JsonValue::str_array(&self.flags));
        m.insert(
            "host_triple".into(),
            JsonValue::from_str(&self.host_triple),
        );
        m.insert("impl_id".into(), JsonValue::from_str(&self.impl_id));
        m.insert("project".into(), JsonValue::from_str(&self.project));
        m.insert("revision".into(), JsonValue::from_str(&self.revision));
        m.insert(
            "rules_digest".into(),
            JsonValue::from_opt_str(&self.rules_digest),
        );
        m.insert("stdlib_id".into(), JsonValue::from_str(&self.stdlib_id));
        m.insert("synthetic".into(), JsonValue::Bool(self.synthetic));
        m.insert(
            "target_triple".into(),
            JsonValue::from_str(&self.target_triple),
        );
        m.insert(
            "upstream_url".into(),
            JsonValue::from_str(&self.upstream_url),
        );
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerdictSet {
    pub parse_build: VerdictState,
    pub run: VerdictState,
    pub behavioral_parity: VerdictState,
    pub contract_check: VerdictState,
    pub artifact_recheck: VerdictState,
}

impl VerdictSet {
    pub fn all_untested() -> Self {
        Self {
            parse_build: VerdictState::Untested,
            run: VerdictState::Untested,
            behavioral_parity: VerdictState::Untested,
            contract_check: VerdictState::Untested,
            artifact_recheck: VerdictState::Untested,
        }
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "artifact_recheck".into(),
            JsonValue::from_str(self.artifact_recheck.as_str()),
        );
        m.insert(
            "behavioral_parity".into(),
            JsonValue::from_str(self.behavioral_parity.as_str()),
        );
        m.insert(
            "contract_check".into(),
            JsonValue::from_str(self.contract_check.as_str()),
        );
        m.insert(
            "parse_build".into(),
            JsonValue::from_str(self.parse_build.as_str()),
        );
        m.insert("run".into(), JsonValue::from_str(self.run.as_str()));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplVerdictRecord {
    pub impl_id: String,
    pub project: String,
    pub upstream_url: String,
    pub classification: ImplClassification,
    pub revision: String,
    pub binary_sha256: String,
    pub host_triple: String,
    pub target_triple: String,
    pub backend: String,
    pub stdlib_id: String,
    pub checker_id: Option<String>,
    pub flags: Vec<String>,
    pub build_rules_id: String,
    pub rules_digest: Option<String>,
    pub assumptions_digest: Option<String>,
    pub synthetic: bool,
    pub verdicts: VerdictSet,
    pub verdict_notes: BTreeMap<String, String>,
    pub evidence_refs: Vec<String>,
    /// MUST always be `None`: verdicts are never inherited across implementations or triples.
    pub inherited_from: Option<String>,
}

impl ImplVerdictRecord {
    pub fn matches_implementation_identity(&self, imp: &CompilerImplementation) -> bool {
        self.impl_id == imp.impl_id
            && self.revision == imp.revision
            && self.binary_sha256 == imp.binary_sha256
            && self.host_triple == imp.host_triple
            && self.target_triple == imp.target_triple
            && self.backend == imp.backend
            && self.stdlib_id == imp.stdlib_id
            && self.checker_id == imp.checker_id
            && self.flags == imp.flags
            && self.build_rules_id == imp.build_rules_id
            && self.rules_digest == imp.rules_digest
            && self.assumptions_digest == imp.assumptions_digest
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "assumptions_digest".into(),
            JsonValue::from_opt_str(&self.assumptions_digest),
        );
        m.insert("backend".into(), JsonValue::from_str(&self.backend));
        m.insert(
            "binary_sha256".into(),
            JsonValue::from_str(&self.binary_sha256),
        );
        m.insert(
            "build_rules_id".into(),
            JsonValue::from_str(&self.build_rules_id),
        );
        m.insert(
            "checker_id".into(),
            JsonValue::from_opt_str(&self.checker_id),
        );
        m.insert(
            "classification".into(),
            JsonValue::from_str(self.classification.as_str()),
        );
        m.insert(
            "evidence_refs".into(),
            JsonValue::str_array(&self.evidence_refs),
        );
        m.insert("flags".into(), JsonValue::str_array(&self.flags));
        m.insert(
            "host_triple".into(),
            JsonValue::from_str(&self.host_triple),
        );
        m.insert("impl_id".into(), JsonValue::from_str(&self.impl_id));
        m.insert(
            "inherited_from".into(),
            JsonValue::from_opt_str(&self.inherited_from),
        );
        m.insert("project".into(), JsonValue::from_str(&self.project));
        m.insert("revision".into(), JsonValue::from_str(&self.revision));
        m.insert(
            "rules_digest".into(),
            JsonValue::from_opt_str(&self.rules_digest),
        );
        m.insert("stdlib_id".into(), JsonValue::from_str(&self.stdlib_id));
        m.insert("synthetic".into(), JsonValue::Bool(self.synthetic));
        m.insert(
            "target_triple".into(),
            JsonValue::from_str(&self.target_triple),
        );
        m.insert(
            "upstream_url".into(),
            JsonValue::from_str(&self.upstream_url),
        );
        let mut notes = JsonValue::obj();
        for (k, v) in &self.verdict_notes {
            notes.insert(k.clone(), JsonValue::from_str(v));
        }
        m.insert("verdict_notes".into(), JsonValue::Obj(notes));
        m.insert("verdicts".into(), self.verdicts.to_json());
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePin {
    pub repository_url: String,
    pub revision: String,
    pub tree_sha256: Option<String>,
    pub subdir: String,
    pub archive_sha256: Option<String>,
    pub closure_sha256: Option<String>,
    pub lockfile_sha256: Option<String>,
    pub contract_lock_sha256: Option<String>,
    pub contract_lock_status: String,
    pub contract_items: Option<u32>,
    pub human_approved_contract_digest: bool,
}

impl SourcePin {
    pub fn pin_digest(&self) -> Option<&str> {
        self.lockfile_sha256
            .as_deref()
            .or(self.archive_sha256.as_deref())
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "archive_sha256".into(),
            JsonValue::from_opt_str(&self.archive_sha256),
        );
        m.insert(
            "closure_sha256".into(),
            JsonValue::from_opt_str(&self.closure_sha256),
        );
        m.insert(
            "contract_items".into(),
            match self.contract_items {
                Some(n) => JsonValue::UInt(n as u64),
                None => JsonValue::Null,
            },
        );
        m.insert(
            "contract_lock_sha256".into(),
            JsonValue::from_opt_str(&self.contract_lock_sha256),
        );
        m.insert(
            "contract_lock_status".into(),
            JsonValue::from_str(&self.contract_lock_status),
        );
        m.insert(
            "human_approved_contract_digest".into(),
            JsonValue::Bool(self.human_approved_contract_digest),
        );
        m.insert(
            "lockfile_sha256".into(),
            JsonValue::from_opt_str(&self.lockfile_sha256),
        );
        m.insert(
            "repository_url".into(),
            JsonValue::from_str(&self.repository_url),
        );
        m.insert("revision".into(), JsonValue::from_str(&self.revision));
        m.insert("subdir".into(), JsonValue::from_str(&self.subdir));
        m.insert(
            "tree_sha256".into(),
            JsonValue::from_opt_str(&self.tree_sha256),
        );
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseInfo {
    pub expression: String,
    pub review_bucket: String,
    pub notice_files: Vec<String>,
}

impl LicenseInfo {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("expression".into(), JsonValue::from_str(&self.expression));
        m.insert(
            "notice_files".into(),
            JsonValue::str_array(&self.notice_files),
        );
        m.insert(
            "review_bucket".into(),
            JsonValue::from_str(&self.review_bucket),
        );
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiomInventory {
    pub scope: String,
    pub package_axioms: Vec<String>,
    pub stdlib_exclusions: Vec<String>,
    pub zero_axioms_claim: bool,
}

impl AxiomInventory {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "package_axioms".into(),
            JsonValue::str_array(&self.package_axioms),
        );
        m.insert("scope".into(), JsonValue::from_str(&self.scope));
        m.insert(
            "stdlib_exclusions".into(),
            JsonValue::str_array(&self.stdlib_exclusions),
        );
        m.insert(
            "zero_axioms_claim".into(),
            JsonValue::Bool(self.zero_axioms_claim),
        );
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintainerInfo {
    pub display: String,
    pub consent_recorded: bool,
}

impl MaintainerInfo {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "consent_recorded".into(),
            JsonValue::Bool(self.consent_recorded),
        );
        m.insert("display".into(), JsonValue::from_str(&self.display));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalAttributes {
    pub pure_rattle: bool,
    pub native_deps: Vec<String>,
    pub experimental_features: Vec<String>,
    pub axiom_inventory: AxiomInventory,
    pub maintainer: MaintainerInfo,
}

impl OptionalAttributes {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("axiom_inventory".into(), self.axiom_inventory.to_json());
        m.insert(
            "experimental_features".into(),
            JsonValue::str_array(&self.experimental_features),
        );
        m.insert("maintainer".into(), self.maintainer.to_json());
        m.insert(
            "native_deps".into(),
            JsonValue::str_array(&self.native_deps),
        );
        m.insert("pure_rattle".into(), JsonValue::Bool(self.pure_rattle));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicExport {
    pub name: String,
    pub crate_name: String,
    pub export: String,
    pub source_root: String,
    pub declared_targets: Vec<String>,
    pub api_symbols: Vec<String>,
    pub public_contract_digest: Option<String>,
}

impl PublicExport {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "api_symbols".into(),
            JsonValue::str_array(&self.api_symbols),
        );
        m.insert("crate_name".into(), JsonValue::from_str(&self.crate_name));
        m.insert(
            "declared_targets".into(),
            JsonValue::str_array(&self.declared_targets),
        );
        m.insert("export".into(), JsonValue::from_str(&self.export));
        m.insert("name".into(), JsonValue::from_str(&self.name));
        m.insert(
            "public_contract_digest".into(),
            JsonValue::from_opt_str(&self.public_contract_digest),
        );
        m.insert("source_root".into(), JsonValue::from_str(&self.source_root));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateHelper {
    pub name: String,
    pub crate_name: String,
    pub source_root: String,
    pub content_sha256: String,
    pub used_by: Vec<String>,
    pub unused: bool,
}

impl PrivateHelper {
    pub fn to_evidence_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "content_sha256".into(),
            JsonValue::from_str(&self.content_sha256),
        );
        m.insert("crate_name".into(), JsonValue::from_str(&self.crate_name));
        m.insert("export".into(), JsonValue::from_str("private"));
        m.insert("name".into(), JsonValue::from_str(&self.name));
        m.insert("source_root".into(), JsonValue::from_str(&self.source_root));
        m.insert("unused".into(), JsonValue::Bool(self.unused));
        m.insert("used_by".into(), JsonValue::str_array(&self.used_by));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedCapability {
    pub capability: String,
    pub reason: String,
}

impl UnsupportedCapability {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("capability".into(), JsonValue::from_str(&self.capability));
        m.insert("reason".into(), JsonValue::from_str(&self.reason));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageCapabilities {
    pub supported: Vec<String>,
    pub unsupported: Vec<UnsupportedCapability>,
}

impl PackageCapabilities {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("supported".into(), JsonValue::str_array(&self.supported));
        m.insert(
            "unsupported".into(),
            JsonValue::Arr(self.unsupported.iter().map(|u| u.to_json()).collect()),
        );
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEdge {
    pub package_id: String,
    pub version: String,
    pub source: String,
    pub selected_export: Option<String>,
    pub targets: Vec<String>,
}

impl DependencyEdge {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("package_id".into(), JsonValue::from_str(&self.package_id));
        m.insert(
            "selected_export".into(),
            JsonValue::from_opt_str(&self.selected_export),
        );
        m.insert("source".into(), JsonValue::from_str(&self.source));
        m.insert("targets".into(), JsonValue::str_array(&self.targets));
        m.insert("version".into(), JsonValue::from_str(&self.version));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedExample {
    pub example_id: String,
    pub export: String,
    pub package_id: String,
    pub version: String,
    pub pin_sha256: String,
    pub target_platform: String,
    pub impl_id: String,
    pub synthetic: bool,
    pub title: String,
    pub source_code: String,
    pub expected_stdout: String,
    pub expected_output_bytes_len: Option<usize>,
    pub expected_output_sha256: Option<String>,
    pub expected_output_base64: Option<String>,
    pub limitations: Vec<String>,
    pub run_mode: String,
}

impl CheckedExample {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("example_id".into(), JsonValue::from_str(&self.example_id));
        m.insert(
            "expected_output_base64".into(),
            JsonValue::from_opt_str(&self.expected_output_base64),
        );
        m.insert(
            "expected_output_bytes_len".into(),
            match self.expected_output_bytes_len {
                Some(n) => JsonValue::UInt(n as u64),
                None => JsonValue::Null,
            },
        );
        m.insert(
            "expected_output_sha256".into(),
            JsonValue::from_opt_str(&self.expected_output_sha256),
        );
        m.insert(
            "expected_stdout".into(),
            JsonValue::from_str(&self.expected_stdout),
        );
        m.insert("export".into(), JsonValue::from_str(&self.export));
        m.insert("impl_id".into(), JsonValue::from_str(&self.impl_id));
        m.insert(
            "limitations".into(),
            JsonValue::str_array(&self.limitations),
        );
        m.insert("package_id".into(), JsonValue::from_str(&self.package_id));
        m.insert("pin_sha256".into(), JsonValue::from_str(&self.pin_sha256));
        m.insert("run_mode".into(), JsonValue::from_str(&self.run_mode));
        m.insert("source_code".into(), JsonValue::from_str(&self.source_code));
        m.insert("synthetic".into(), JsonValue::Bool(self.synthetic));
        m.insert(
            "target_platform".into(),
            JsonValue::from_str(&self.target_platform),
        );
        m.insert("title".into(), JsonValue::from_str(&self.title));
        m.insert("version".into(), JsonValue::from_str(&self.version));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceSummary {
    pub proved_claims: Vec<String>,
    pub assumptions_remaining: Vec<String>,
    pub platforms_tested: Vec<String>,
    pub evidence_refs: Vec<String>,
    pub approved_for_use: bool,
    pub authorizes_publish: bool,
    pub signed: bool,
}

impl EvidenceSummary {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "approved_for_use".into(),
            JsonValue::Bool(self.approved_for_use),
        );
        m.insert(
            "assumptions_remaining".into(),
            JsonValue::str_array(&self.assumptions_remaining),
        );
        m.insert(
            "authorizes_publish".into(),
            JsonValue::Bool(self.authorizes_publish),
        );
        m.insert(
            "evidence_refs".into(),
            JsonValue::str_array(&self.evidence_refs),
        );
        m.insert(
            "platforms_tested".into(),
            JsonValue::str_array(&self.platforms_tested),
        );
        m.insert(
            "proved_claims".into(),
            JsonValue::str_array(&self.proved_claims),
        );
        m.insert("signed".into(), JsonValue::Bool(self.signed));
        JsonValue::Obj(m)
    }
}

/// Completeness classification of a contract coverage scan (`shed-contract-coverage-v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanCompleteness {
    Complete,
    Incomplete,
    Unavailable,
}

impl ScanCompleteness {
    pub fn as_str(&self) -> &'static str {
        match self {
            ScanCompleteness::Complete => "complete",
            ScanCompleteness::Incomplete => "incomplete",
            ScanCompleteness::Unavailable => "unavailable",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "complete" => Some(ScanCompleteness::Complete),
            "incomplete" => Some(ScanCompleteness::Incomplete),
            "unavailable" => Some(ScanCompleteness::Unavailable),
            _ => None,
        }
    }
}

/// Coverage bucket for a canonical reachable public function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractBucket {
    EnsuresPresent,
    RequiresOnly,
    Neither,
    Unresolved,
}

impl ContractBucket {
    pub fn as_str(&self) -> &'static str {
        match self {
            ContractBucket::EnsuresPresent => "ensures_present",
            ContractBucket::RequiresOnly => "requires_only",
            ContractBucket::Neither => "neither",
            ContractBucket::Unresolved => "unresolved",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ensures_present" => Some(ContractBucket::EnsuresPresent),
            "requires_only" => Some(ContractBucket::RequiresOnly),
            "neither" => Some(ContractBucket::Neither),
            "unresolved" => Some(ContractBucket::Unresolved),
            _ => None,
        }
    }
}

/// Summary counts from a `shed-contract-coverage-v1` inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractCoverageCounts {
    pub reachable_canonical_total: u32,
    pub ensures_present: u32,
    pub requires_only: u32,
    pub neither: u32,
    pub unresolved: u32,
    pub defined_public_total: u32,
    pub duplicate_export_aliases: u32,
}

impl ContractCoverageCounts {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "defined_public_total".into(),
            JsonValue::UInt(self.defined_public_total as u64),
        );
        m.insert(
            "duplicate_export_aliases".into(),
            JsonValue::UInt(self.duplicate_export_aliases as u64),
        );
        m.insert(
            "ensures_present".into(),
            JsonValue::UInt(self.ensures_present as u64),
        );
        m.insert("neither".into(), JsonValue::UInt(self.neither as u64));
        m.insert(
            "reachable_canonical_total".into(),
            JsonValue::UInt(self.reachable_canonical_total as u64),
        );
        m.insert(
            "requires_only".into(),
            JsonValue::UInt(self.requires_only as u64),
        );
        m.insert("unresolved".into(), JsonValue::UInt(self.unresolved as u64));
        JsonValue::Obj(m)
    }
}

/// Canonical reachable public function record within a `shed-contract-coverage-v1` inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractFunctionRecord {
    pub canonical_id: String,
    pub export_paths: Vec<String>,
    pub file: String,
    pub line: u32,
    pub signature: String,
    pub bucket: ContractBucket,
    pub requires_clauses: Vec<String>,
    pub ensures_clauses: Vec<String>,
    pub totality: Option<String>,
    pub type_invariants: Vec<String>,
    pub explicit_trust: Vec<String>,
    pub proof_status: String,
    pub exclusions: Vec<String>,
}

impl ContractFunctionRecord {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("bucket".into(), JsonValue::from_str(self.bucket.as_str()));
        m.insert(
            "canonical_id".into(),
            JsonValue::from_str(&self.canonical_id),
        );
        m.insert(
            "ensures_clauses".into(),
            JsonValue::str_array(&self.ensures_clauses),
        );
        m.insert("exclusions".into(), JsonValue::str_array(&self.exclusions));
        m.insert(
            "explicit_trust".into(),
            JsonValue::str_array(&self.explicit_trust),
        );
        m.insert(
            "export_paths".into(),
            JsonValue::str_array(&self.export_paths),
        );
        m.insert("file".into(), JsonValue::from_str(&self.file));
        m.insert("line".into(), JsonValue::UInt(self.line as u64));
        m.insert(
            "proof_status".into(),
            JsonValue::from_str(&self.proof_status),
        );
        m.insert(
            "requires_clauses".into(),
            JsonValue::str_array(&self.requires_clauses),
        );
        m.insert("signature".into(), JsonValue::from_str(&self.signature));
        m.insert("totality".into(), JsonValue::from_opt_str(&self.totality));
        m.insert(
            "type_invariants".into(),
            JsonValue::str_array(&self.type_invariants),
        );
        JsonValue::Obj(m)
    }
}

/// Canonical trait method record within a `shed-contract-coverage-v1` inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractTraitMethodRecord {
    pub canonical_id: String,
    pub name: String,
    pub export_paths: Vec<String>,
    pub signature: String,
    pub requires_clauses: Vec<String>,
    pub ensures_clauses: Vec<String>,
    pub totality: Option<String>,
}

impl ContractTraitMethodRecord {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "canonical_id".into(),
            JsonValue::from_str(&self.canonical_id),
        );
        m.insert(
            "ensures_clauses".into(),
            JsonValue::str_array(&self.ensures_clauses),
        );
        m.insert(
            "export_paths".into(),
            JsonValue::str_array(&self.export_paths),
        );
        m.insert("name".into(), JsonValue::from_str(&self.name));
        m.insert(
            "requires_clauses".into(),
            JsonValue::str_array(&self.requires_clauses),
        );
        m.insert("signature".into(), JsonValue::from_str(&self.signature));
        m.insert("totality".into(), JsonValue::from_opt_str(&self.totality));
        JsonValue::Obj(m)
    }
}

/// Canonical reachable public trait record within a `shed-contract-coverage-v1` inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractTraitRecord {
    pub canonical_id: String,
    pub export_paths: Vec<String>,
    pub file: String,
    pub line: u32,
    pub dialect: String,
    pub methods: Vec<ContractTraitMethodRecord>,
}

impl ContractTraitRecord {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "canonical_id".into(),
            JsonValue::from_str(&self.canonical_id),
        );
        m.insert("dialect".into(), JsonValue::from_str(&self.dialect));
        m.insert(
            "export_paths".into(),
            JsonValue::str_array(&self.export_paths),
        );
        m.insert("file".into(), JsonValue::from_str(&self.file));
        m.insert("line".into(), JsonValue::UInt(self.line as u64));
        m.insert(
            "methods".into(),
            JsonValue::Arr(self.methods.iter().map(|mm| mm.to_json()).collect()),
        );
        JsonValue::Obj(m)
    }
}

/// Canonical reachable public type/const record within a `shed-contract-coverage-v1` inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractTypeRecord {
    pub canonical_id: String,
    pub kind: String,
    pub export_paths: Vec<String>,
    pub file: String,
    pub line: u32,
    pub dialect: String,
    pub has_ghost_invariant: bool,
    pub ghost_invariants: Vec<String>,
}

impl ContractTypeRecord {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "canonical_id".into(),
            JsonValue::from_str(&self.canonical_id),
        );
        m.insert("dialect".into(), JsonValue::from_str(&self.dialect));
        m.insert(
            "export_paths".into(),
            JsonValue::str_array(&self.export_paths),
        );
        m.insert("file".into(), JsonValue::from_str(&self.file));
        m.insert(
            "ghost_invariants".into(),
            JsonValue::str_array(&self.ghost_invariants),
        );
        m.insert(
            "has_ghost_invariant".into(),
            JsonValue::Bool(self.has_ghost_invariant),
        );
        m.insert("kind".into(), JsonValue::from_str(&self.kind));
        m.insert("line".into(), JsonValue::UInt(self.line as u64));
        JsonValue::Obj(m)
    }
}

/// Optional typed contract coverage inventory attached to a `PackageRelease`.
/// Modeled directly on `shed-contract-coverage-v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractCoverage {
    pub schema_version: String,
    pub package: String,
    pub crate_name: String,
    pub release: String,
    pub implementation: String,
    pub compiler_revision: Option<String>,
    pub target: String,
    pub config: Option<String>,
    pub evidence_identity: String,
    /// Release pack source tree SHA-256 (distinct from `scanner_source_tree_sha256`).
    pub source_tree_sha256: String,
    /// Raw scanner input tree SHA-256 from `tools/contracts/coverage.py`, when imported from a scan.
    pub scanner_source_tree_sha256: Option<String>,
    /// Release pack `.shed.tar` archive SHA-256, when bound to a packed artifact.
    pub archive_sha256: Option<String>,
    pub lock_sha256: Option<String>,
    /// Canonical content digest of this coverage inventory (excluding `inventory_sha256` and `evidence_identity`).
    pub inventory_sha256: Option<String>,
    pub scan_completeness: ScanCompleteness,
    pub known_denominators: bool,
    pub known_empty_api: bool,
    pub incomplete_reasons: Vec<String>,
    pub unknown_exports: Vec<String>,
    pub counts: ContractCoverageCounts,
    pub functions: Vec<ContractFunctionRecord>,
    pub traits: Vec<ContractTraitRecord>,
    pub types: Vec<ContractTypeRecord>,
}

/// Computes the canonical SHA-256 digest binding every clause, alias, count, digest,
/// completeness field, trait, and type in a `ContractCoverage` inventory.
///
/// Excludes `inventory_sha256` (avoiding circularity) and `evidence_identity` (so an
/// `EvidenceRecord.digest_sha256` can bind directly to this content digest).
pub fn compute_contract_coverage_sha256(cov: &ContractCoverage) -> String {
    let mut fns_sorted: Vec<&ContractFunctionRecord> = cov.functions.iter().collect();
    fns_sorted.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
    let fns_json: Vec<JsonValue> = fns_sorted
        .into_iter()
        .map(|f| {
            let mut fc = f.clone();
            fc.export_paths.sort();
            fc.type_invariants.sort();
            fc.explicit_trust.sort();
            fc.exclusions.sort();
            fc.to_json()
        })
        .collect();

    let mut traits_sorted: Vec<&ContractTraitRecord> = cov.traits.iter().collect();
    traits_sorted.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
    let traits_json: Vec<JsonValue> = traits_sorted
        .into_iter()
        .map(|t| {
            let mut tc = t.clone();
            tc.export_paths.sort();
            tc.methods
                .sort_by(|a, b| a.name.cmp(&b.name).then(a.canonical_id.cmp(&b.canonical_id)));
            for mm in &mut tc.methods {
                mm.export_paths.sort();
            }
            tc.to_json()
        })
        .collect();

    let mut types_sorted: Vec<&ContractTypeRecord> = cov.types.iter().collect();
    types_sorted.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
    let types_json: Vec<JsonValue> = types_sorted
        .into_iter()
        .map(|t| {
            let mut tc = t.clone();
            tc.export_paths.sort();
            tc.ghost_invariants.sort();
            tc.to_json()
        })
        .collect();

    let mut reasons_sorted = cov.incomplete_reasons.clone();
    reasons_sorted.sort();
    let mut unknowns_sorted = cov.unknown_exports.clone();
    unknowns_sorted.sort();

    let mut m = JsonValue::obj();
    m.insert(
        "archive_sha256".into(),
        JsonValue::from_opt_str(&cov.archive_sha256),
    );
    m.insert(
        "compiler_revision".into(),
        JsonValue::from_opt_str(&cov.compiler_revision),
    );
    m.insert("config".into(), JsonValue::from_opt_str(&cov.config));
    m.insert("counts".into(), cov.counts.to_json());
    m.insert("crate_name".into(), JsonValue::from_str(&cov.crate_name));
    m.insert("functions".into(), JsonValue::Arr(fns_json));
    m.insert(
        "implementation".into(),
        JsonValue::from_str(&cov.implementation),
    );
    m.insert(
        "incomplete_reasons".into(),
        JsonValue::str_array(&reasons_sorted),
    );
    m.insert(
        "known_denominators".into(),
        JsonValue::Bool(cov.known_denominators),
    );
    m.insert(
        "known_empty_api".into(),
        JsonValue::Bool(cov.known_empty_api),
    );
    m.insert("lock_sha256".into(), JsonValue::from_opt_str(&cov.lock_sha256));
    m.insert("package".into(), JsonValue::from_str(&cov.package));
    m.insert("release".into(), JsonValue::from_str(&cov.release));
    m.insert(
        "scan_completeness".into(),
        JsonValue::from_str(cov.scan_completeness.as_str()),
    );
    m.insert(
        "scanner_source_tree_sha256".into(),
        JsonValue::from_opt_str(&cov.scanner_source_tree_sha256),
    );
    m.insert(
        "schema_version".into(),
        JsonValue::from_str(&cov.schema_version),
    );
    m.insert(
        "source_tree_sha256".into(),
        JsonValue::from_str(&cov.source_tree_sha256),
    );
    m.insert("target".into(), JsonValue::from_str(&cov.target));
    m.insert("traits".into(), JsonValue::Arr(traits_json));
    m.insert("types".into(), JsonValue::Arr(types_json));
    m.insert(
        "unknown_exports".into(),
        JsonValue::str_array(&unknowns_sorted),
    );
    let canonical = JsonValue::Obj(m).to_json_compact();
    crate::sha256::sha256_hex(canonical.as_bytes())
}

impl ContractCoverage {
    /// Populates `inventory_sha256` from the canonical content of this inventory.
    pub fn with_inventory_sha256(mut self) -> Self {
        self.inventory_sha256 = Some(compute_contract_coverage_sha256(&self));
        self
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "archive_sha256".into(),
            JsonValue::from_opt_str(&self.archive_sha256),
        );
        m.insert(
            "compiler_revision".into(),
            JsonValue::from_opt_str(&self.compiler_revision),
        );
        m.insert("config".into(), JsonValue::from_opt_str(&self.config));
        m.insert("counts".into(), self.counts.to_json());
        m.insert("crate_name".into(), JsonValue::from_str(&self.crate_name));
        m.insert(
            "evidence_identity".into(),
            JsonValue::from_str(&self.evidence_identity),
        );
        m.insert(
            "functions".into(),
            JsonValue::Arr(self.functions.iter().map(|f| f.to_json()).collect()),
        );
        m.insert(
            "implementation".into(),
            JsonValue::from_str(&self.implementation),
        );
        m.insert(
            "incomplete_reasons".into(),
            JsonValue::str_array(&self.incomplete_reasons),
        );
        m.insert(
            "inventory_sha256".into(),
            JsonValue::from_opt_str(&self.inventory_sha256),
        );
        m.insert(
            "known_denominators".into(),
            JsonValue::Bool(self.known_denominators),
        );
        m.insert(
            "known_empty_api".into(),
            JsonValue::Bool(self.known_empty_api),
        );
        m.insert(
            "lock_sha256".into(),
            JsonValue::from_opt_str(&self.lock_sha256),
        );
        m.insert("package".into(), JsonValue::from_str(&self.package));
        m.insert("release".into(), JsonValue::from_str(&self.release));
        m.insert(
            "scan_completeness".into(),
            JsonValue::from_str(self.scan_completeness.as_str()),
        );
        m.insert(
            "scanner_source_tree_sha256".into(),
            JsonValue::from_opt_str(&self.scanner_source_tree_sha256),
        );
        m.insert(
            "schema_version".into(),
            JsonValue::from_str(&self.schema_version),
        );
        m.insert(
            "source_tree_sha256".into(),
            JsonValue::from_str(&self.source_tree_sha256),
        );
        m.insert("target".into(), JsonValue::from_str(&self.target));
        m.insert(
            "traits".into(),
            JsonValue::Arr(self.traits.iter().map(|t| t.to_json()).collect()),
        );
        m.insert(
            "types".into(),
            JsonValue::Arr(self.types.iter().map(|t| t.to_json()).collect()),
        );
        m.insert(
            "unknown_exports".into(),
            JsonValue::str_array(&self.unknown_exports),
        );
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRelease {
    pub package_id: String,
    pub version: String,
    pub summary: String,
    pub admitted: bool,
    pub listed: bool,
    pub availability: ReleaseAvailability,
    pub availability_reason: Option<String>,
    pub demo_visible: bool,
    pub synthetic: bool,
    pub fixture: bool,
    pub grounded_in_real_inputs: bool,
    pub review_level: Option<ReviewLevel>,
    pub illustrative_review_level: Option<ReviewLevel>,
    pub admission_evidence_ref: Option<String>,
    pub source_pin: SourcePin,
    pub license: LicenseInfo,
    pub attributes: OptionalAttributes,
    pub multi_crate: bool,
    pub default_export: Option<String>,
    pub public_exports: Vec<PublicExport>,
    pub private_helpers: Vec<PrivateHelper>,
    pub private_helper_count: u32,
    pub private_helper_digest: Option<String>,
    pub capabilities: PackageCapabilities,
    pub limitations: Vec<String>,
    pub dependencies: Vec<DependencyEdge>,
    pub examples: Vec<CheckedExample>,
    pub evidence_summary: EvidenceSummary,
    pub implementations: Vec<ImplVerdictRecord>,
    pub blocker_refs: Vec<String>,
    pub contract_coverage: Option<ContractCoverage>,
}

impl PackageRelease {
    pub fn is_visible_in_mode(&self, mode: CatalogMode) -> bool {
        match mode {
            CatalogMode::FixtureDemo => self.demo_visible,
            CatalogMode::PublicDeployed => self.admitted && self.listed,
        }
    }

    pub fn available_for_new_locks(&self) -> bool {
        self.admitted && self.listed && self.availability == ReleaseAvailability::Active
    }

    pub fn effective_private_helper_count(&self) -> u32 {
        if !self.private_helpers.is_empty() {
            self.private_helpers.len() as u32
        } else {
            self.private_helper_count
        }
    }

    pub fn effective_private_helper_digest(&self) -> Option<String> {
        if !self.private_helpers.is_empty() {
            compute_private_helper_digest(&self.private_helpers)
        } else {
            self.private_helper_digest.clone()
        }
    }

    pub fn is_private_helper(&self, name: &str) -> bool {
        self.private_helpers
            .iter()
            .any(|h| h.name == name || h.crate_name == name)
    }

    pub fn is_public_export(&self, name: &str) -> bool {
        self.public_exports
            .iter()
            .any(|e| e.name == name || e.crate_name == name)
    }

    pub fn review_level_json(&self) -> JsonValue {
        match self.review_level {
            Some(l) => JsonValue::from_str(l.as_str()),
            None => JsonValue::Null,
        }
    }

    pub fn illustrative_review_level_json(&self) -> JsonValue {
        match self.illustrative_review_level {
            Some(l) => JsonValue::from_str(l.as_str()),
            None => JsonValue::Null,
        }
    }

    pub fn to_snapshot_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "admission_evidence_ref".into(),
            JsonValue::from_opt_str(&self.admission_evidence_ref),
        );
        m.insert("admitted".into(), JsonValue::Bool(self.admitted));
        m.insert("attributes".into(), self.attributes.to_json());
        m.insert(
            "availability".into(),
            JsonValue::from_str(self.availability.as_str()),
        );
        m.insert(
            "availability_reason".into(),
            JsonValue::from_opt_str(&self.availability_reason),
        );
        m.insert(
            "blocker_refs".into(),
            JsonValue::str_array(&self.blocker_refs),
        );
        m.insert("capabilities".into(), self.capabilities.to_json());
        if let Some(ref cov) = self.contract_coverage {
            m.insert("contract_coverage".into(), cov.to_json());
        }
        m.insert(
            "default_export".into(),
            JsonValue::from_opt_str(&self.default_export),
        );
        m.insert("demo_visible".into(), JsonValue::Bool(self.demo_visible));
        m.insert(
            "dependencies".into(),
            JsonValue::Arr(self.dependencies.iter().map(|d| d.to_json()).collect()),
        );
        m.insert(
            "evidence_summary".into(),
            self.evidence_summary.to_json(),
        );
        m.insert(
            "examples".into(),
            JsonValue::Arr(self.examples.iter().map(|e| e.to_json()).collect()),
        );
        m.insert("fixture".into(), JsonValue::Bool(self.fixture));
        m.insert(
            "grounded_in_real_inputs".into(),
            JsonValue::Bool(self.grounded_in_real_inputs),
        );
        m.insert(
            "illustrative_review_level".into(),
            self.illustrative_review_level_json(),
        );
        m.insert(
            "implementations".into(),
            JsonValue::Arr(self.implementations.iter().map(|i| i.to_json()).collect()),
        );
        m.insert("license".into(), self.license.to_json());
        m.insert(
            "limitations".into(),
            JsonValue::str_array(&self.limitations),
        );
        m.insert("listed".into(), JsonValue::Bool(self.listed));
        m.insert("multi_crate".into(), JsonValue::Bool(self.multi_crate));
        m.insert("package_id".into(), JsonValue::from_str(&self.package_id));
        m.insert(
            "private_helper_count".into(),
            JsonValue::UInt(self.effective_private_helper_count() as u64),
        );
        m.insert(
            "private_helper_digest".into(),
            JsonValue::from_opt_str(&self.effective_private_helper_digest()),
        );
        m.insert(
            "private_helpers".into(),
            JsonValue::Arr(
                self.private_helpers
                    .iter()
                    .map(|h| h.to_evidence_json())
                    .collect(),
            ),
        );
        m.insert(
            "public_exports".into(),
            JsonValue::Arr(self.public_exports.iter().map(|e| e.to_json()).collect()),
        );
        m.insert("review_level".into(), self.review_level_json());
        m.insert("source_pin".into(), self.source_pin.to_json());
        m.insert("summary".into(), JsonValue::from_str(&self.summary));
        m.insert("synthetic".into(), JsonValue::Bool(self.synthetic));
        m.insert("version".into(), JsonValue::from_str(&self.version));
        JsonValue::Obj(m)
    }

    /// Public view for `inspect`: NEVER exposes private helpers as public imports.
    pub fn to_public_inspect_json(&self) -> JsonValue {
        self.to_public_inspect_json_filtered(false)
    }

    /// Public view for `inspect`, optionally filtering synthetic implementation records.
    pub fn to_public_inspect_json_filtered(&self, include_synthetic: bool) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "admission_evidence_ref".into(),
            JsonValue::from_opt_str(&self.admission_evidence_ref),
        );
        m.insert("admitted".into(), JsonValue::Bool(self.admitted));
        m.insert("attributes".into(), self.attributes.to_json());
        m.insert(
            "availability".into(),
            JsonValue::from_str(self.availability.as_str()),
        );
        m.insert(
            "availability_reason".into(),
            JsonValue::from_opt_str(&self.availability_reason),
        );
        m.insert(
            "available_for_new_locks".into(),
            JsonValue::Bool(self.available_for_new_locks()),
        );
        m.insert("capabilities".into(), self.capabilities.to_json());
        m.insert(
            "default_export".into(),
            JsonValue::from_opt_str(&self.default_export),
        );
        m.insert("demo_visible".into(), JsonValue::Bool(self.demo_visible));
        m.insert(
            "dependencies".into(),
            JsonValue::Arr(self.dependencies.iter().map(|d| d.to_json()).collect()),
        );
        m.insert(
            "evidence_links".into(),
            JsonValue::str_array(&self.evidence_summary.evidence_refs),
        );
        let mut unknowns = Vec::new();
        if !self.admitted {
            unknowns.push("not_admitted".to_string());
        }
        if self.availability != ReleaseAvailability::Active {
            unknowns.push(format!("release_{}", self.availability.as_str()));
        }
        if !self.evidence_summary.approved_for_use {
            unknowns.push("not_approved_for_use".to_string());
        }
        if !self.source_pin.human_approved_contract_digest {
            unknowns.push("contract_digest_not_human_approved".to_string());
        }
        if !self.attributes.maintainer.consent_recorded {
            unknowns.push("maintainer_consent_not_recorded".to_string());
        }
        unknowns.extend(self.evidence_summary.assumptions_remaining.clone());
        m.insert("explicit_unknowns".into(), JsonValue::str_array(&unknowns));
        m.insert("fixture".into(), JsonValue::Bool(self.fixture));
        m.insert(
            "grounded_in_real_inputs".into(),
            JsonValue::Bool(self.grounded_in_real_inputs),
        );
        m.insert(
            "illustrative_review_level".into(),
            self.illustrative_review_level_json(),
        );
        m.insert(
            "implementations".into(),
            JsonValue::Arr(
                self.implementations
                    .iter()
                    .filter(|i| include_synthetic || !i.synthetic)
                    .map(|i| i.to_json())
                    .collect(),
            ),
        );
        m.insert("license".into(), self.license.to_json());
        m.insert(
            "limitations".into(),
            JsonValue::str_array(&self.limitations),
        );
        m.insert("listed".into(), JsonValue::Bool(self.listed));
        m.insert("multi_crate".into(), JsonValue::Bool(self.multi_crate));
        m.insert("package_id".into(), JsonValue::from_str(&self.package_id));
        m.insert(
            "private_helper_count".into(),
            JsonValue::UInt(self.effective_private_helper_count() as u64),
        );
        m.insert(
            "private_helper_digest".into(),
            JsonValue::from_opt_str(&self.effective_private_helper_digest()),
        );
        m.insert(
            "public_exports".into(),
            JsonValue::Arr(self.public_exports.iter().map(|e| e.to_json()).collect()),
        );
        m.insert("review_level".into(), self.review_level_json());
        m.insert("source_pin".into(), self.source_pin.to_json());
        m.insert("summary".into(), JsonValue::from_str(&self.summary));
        m.insert("synthetic".into(), JsonValue::Bool(self.synthetic));
        m.insert("version".into(), JsonValue::from_str(&self.version));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSnapshot {
    pub schema: u32,
    pub kind: String,
    pub catalog_mode: CatalogMode,
    pub snapshot_id: String,
    pub generated_at: String,
    pub synthetic_data_present: bool,
    pub reference_impl_id: String,
    pub review_levels_allowed: Vec<String>,
    pub source_evidence: Vec<SourceEvidenceRef>,
    pub evidence_records: Vec<EvidenceRecord>,
    pub capabilities: Vec<CapabilityDef>,
    pub implementations: Vec<CompilerImplementation>,
    pub packages: Vec<PackageRelease>,
}

fn check_no_forbidden_public_str(field: &str, value: &str) -> Result<(), String> {
    if let Some(pat) = contains_forbidden_public_pattern(value) {
        return Err(format!(
            "public-deployed snapshot field '{}' contains forbidden private/local/demo pattern '{}'",
            field, pat
        ));
    }
    Ok(())
}

fn check_evidence_record_matches_pin(
    rec: &EvidenceRecord,
    pkg: &PackageRelease,
    tree_sha256: &str,
    archive_sha256: &str,
    closure_sha256: &str,
    context: &str,
) -> Result<(), String> {
    if rec.package_id != pkg.package_id {
        return Err(format!(
            "{} references evidence '{}' for package '{}', expected '{}'",
            context, rec.evidence_id, rec.package_id, pkg.package_id
        ));
    }
    if rec.version != pkg.version {
        return Err(format!(
            "{} references evidence '{}' for version '{}', expected '{}'",
            context, rec.evidence_id, rec.version, pkg.version
        ));
    }
    if rec.source_pin_revision != pkg.source_pin.revision {
        return Err(format!(
            "{} references stale evidence '{}' with source_pin_revision '{}', expected '{}'",
            context, rec.evidence_id, rec.source_pin_revision, pkg.source_pin.revision
        ));
    }
    if rec.source_pin_tree_sha256 != tree_sha256 {
        return Err(format!(
            "{} references stale evidence '{}' with source_pin_tree_sha256 '{}', expected '{}'",
            context, rec.evidence_id, rec.source_pin_tree_sha256, tree_sha256
        ));
    }
    if rec.source_pin_subdir != pkg.source_pin.subdir {
        return Err(format!(
            "{} references stale evidence '{}' with source_pin_subdir '{}', expected '{}'",
            context, rec.evidence_id, rec.source_pin_subdir, pkg.source_pin.subdir
        ));
    }
    if rec.archive_sha256 != archive_sha256 {
        return Err(format!(
            "{} references stale evidence '{}' with archive_sha256 '{}', expected '{}'",
            context, rec.evidence_id, rec.archive_sha256, archive_sha256
        ));
    }
    if rec.closure_sha256 != closure_sha256 {
        return Err(format!(
            "{} references stale evidence '{}' with closure_sha256 '{}', expected '{}'",
            context, rec.evidence_id, rec.closure_sha256, closure_sha256
        ));
    }
    Ok(())
}

fn check_evidence_record_matches_impl(
    rec: &EvidenceRecord,
    imp: &CompilerImplementation,
    expected_target: Option<&str>,
    context: &str,
) -> Result<(), String> {
    if rec.impl_id.as_deref() != Some(imp.impl_id.as_str()) {
        return Err(format!(
            "{} references evidence '{}' with impl_id {:?}, expected '{}'",
            context, rec.evidence_id, rec.impl_id, imp.impl_id
        ));
    }
    if rec.impl_revision.as_deref() != Some(imp.revision.as_str()) {
        return Err(format!(
            "{} references evidence '{}' with impl_revision {:?}, expected '{}'",
            context, rec.evidence_id, rec.impl_revision, imp.revision
        ));
    }
    if rec.impl_binary_sha256.as_deref() != Some(imp.binary_sha256.as_str()) {
        return Err(format!(
            "{} references evidence '{}' with impl_binary_sha256 {:?}, expected '{}'",
            context, rec.evidence_id, rec.impl_binary_sha256, imp.binary_sha256
        ));
    }
    if rec.impl_flags != imp.flags {
        return Err(format!(
            "{} references evidence '{}' with impl_flags {:?}, expected {:?}",
            context, rec.evidence_id, rec.impl_flags, imp.flags
        ));
    }
    if rec.rules_digest != imp.rules_digest {
        return Err(format!(
            "{} references evidence '{}' with rules_digest {:?}, expected {:?}",
            context, rec.evidence_id, rec.rules_digest, imp.rules_digest
        ));
    }
    if rec.assumptions_digest != imp.assumptions_digest {
        return Err(format!(
            "{} references evidence '{}' with assumptions_digest {:?}, expected {:?}",
            context, rec.evidence_id, rec.assumptions_digest, imp.assumptions_digest
        ));
    }
    if let Some(target) = expected_target {
        if rec.target_triple.as_deref() != Some(target) {
            return Err(format!(
                "{} references evidence '{}' with target_triple {:?}, expected '{}'",
                context, rec.evidence_id, rec.target_triple, target
            ));
        }
    }
    Ok(())
}

impl CatalogSnapshot {
    /// Strict snapshot invariant check. Rejects invalid schema, bad badges,
    /// inherited verdicts, duplicate IDs, missing reference impl, review levels on unlisted entries,
    /// and in `PublicDeployed` mode enforces full evidence-graph integrity, review-level
    /// consistency, closed dependency & export graph validation, private-helper stripping,
    /// and forbidden local-path / private-ref / demo-metadata filtering.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != CATALOG_SNAPSHOT_SCHEMA {
            return Err(format!(
                "unsupported catalog snapshot schema {} (expected {})",
                self.schema, CATALOG_SNAPSHOT_SCHEMA
            ));
        }
        if self.kind != CATALOG_SNAPSHOT_KIND {
            return Err(format!(
                "unsupported catalog snapshot kind '{}' (expected '{}')",
                self.kind, CATALOG_SNAPSHOT_KIND
            ));
        }
        let expected_levels: Vec<String> = ALLOWED_REVIEW_LEVEL_LABELS
            .iter()
            .map(|s| s.to_string())
            .collect();
        if self.review_levels_allowed != expected_levels {
            return Err(
                "review_levels_allowed must be strictly [\"Listed\", \"Tested\", \"Proved\"]"
                    .to_string(),
            );
        }

        let is_public = self.catalog_mode == CatalogMode::PublicDeployed;
        if is_public {
            if self.synthetic_data_present {
                return Err(
                    "public-deployed snapshot must have synthetic_data_present = false".to_string(),
                );
            }
            check_no_forbidden_public_str("snapshot_id", &self.snapshot_id)?;
        }

        // Duplicate source_evidence IDs + public hygiene check.
        let mut source_ev_ids = BTreeSet::new();
        for ev in &self.source_evidence {
            if ev.evidence_id.trim().is_empty() {
                return Err("source_evidence entry has empty evidence_id".to_string());
            }
            if !source_ev_ids.insert(ev.evidence_id.as_str()) {
                return Err(format!(
                    "duplicate source_evidence id '{}'",
                    ev.evidence_id
                ));
            }
            if is_public {
                if ev.synthetic {
                    return Err(format!(
                        "public-deployed snapshot must not contain synthetic source_evidence '{}'",
                        ev.evidence_id
                    ));
                }
                if !crate::sha256::is_valid_sha256_hex(&ev.sha256) {
                    return Err(format!(
                        "public-deployed source_evidence '{}' requires valid 64-hex sha256",
                        ev.evidence_id
                    ));
                }
                check_no_forbidden_public_str(
                    &format!("source_evidence.{}.evidence_id", ev.evidence_id),
                    &ev.evidence_id,
                )?;
                check_no_forbidden_public_str(
                    &format!("source_evidence.{}.path_label", ev.evidence_id),
                    &ev.path_label,
                )?;
            }
        }

        // Duplicate structured evidence_records IDs + public hygiene check.
        let mut ev_map: BTreeMap<&str, &EvidenceRecord> = BTreeMap::new();
        for rec in &self.evidence_records {
            if rec.evidence_id.trim().is_empty() {
                return Err("evidence_records entry has empty evidence_id".to_string());
            }
            if ev_map.insert(rec.evidence_id.as_str(), rec).is_some() {
                return Err(format!(
                    "duplicate evidence_records id '{}'",
                    rec.evidence_id
                ));
            }
            if is_public {
                if rec.synthetic {
                    return Err(format!(
                        "public-deployed snapshot must not contain synthetic evidence record '{}'",
                        rec.evidence_id
                    ));
                }
                if !crate::sha256::is_valid_sha256_hex(&rec.digest_sha256) {
                    return Err(format!(
                        "public-deployed evidence record '{}' requires valid 64-hex digest_sha256",
                        rec.evidence_id
                    ));
                }
                check_no_forbidden_public_str(
                    &format!("evidence_records.{}.evidence_id", rec.evidence_id),
                    &rec.evidence_id,
                )?;
                check_no_forbidden_public_str(
                    &format!("evidence_records.{}.package_id", rec.evidence_id),
                    &rec.package_id,
                )?;
                check_no_forbidden_public_str(
                    &format!("evidence_records.{}.source_pin_subdir", rec.evidence_id),
                    &rec.source_pin_subdir,
                )?;
                if let Some(ref imp_id) = rec.impl_id {
                    check_no_forbidden_public_str(
                        &format!("evidence_records.{}.impl_id", rec.evidence_id),
                        imp_id,
                    )?;
                }
                if let Some(ref tgt) = rec.target_triple {
                    check_no_forbidden_public_str(
                        &format!("evidence_records.{}.target_triple", rec.evidence_id),
                        tgt,
                    )?;
                }
                for flag in &rec.impl_flags {
                    check_no_forbidden_public_str(
                        &format!("evidence_records.{}.impl_flags", rec.evidence_id),
                        flag,
                    )?;
                }
                if let Some(ref cid) = rec.checker_id {
                    check_no_forbidden_public_str(
                        &format!("evidence_records.{}.checker_id", rec.evidence_id),
                        cid,
                    )?;
                }
                if let Some(ref cv) = rec.checker_version {
                    check_no_forbidden_public_str(
                        &format!("evidence_records.{}.checker_version", rec.evidence_id),
                        cv,
                    )?;
                }
                if rec.kind == EvidenceKind::ContractProof && rec.result == VerdictState::Pass {
                    if rec
                        .checker_id
                        .as_deref()
                        .is_none_or(|s| s.trim().is_empty())
                        || rec
                            .checker_version
                            .as_deref()
                            .is_none_or(|s| s.trim().is_empty())
                    {
                        return Err(format!(
                            "public-deployed proof evidence '{}' with result=pass requires non-empty checker_id and checker_version",
                            rec.evidence_id
                        ));
                    }
                }
            }
        }

        if is_public {
            for cap in &self.capabilities {
                check_no_forbidden_public_str(&format!("capabilities.{}.id", cap.id), &cap.id)?;
                check_no_forbidden_public_str(
                    &format!("capabilities.{}.description", cap.id),
                    &cap.description,
                )?;
            }
        }

        let mut impl_map: BTreeMap<&str, &CompilerImplementation> = BTreeMap::new();
        for imp in &self.implementations {
            if imp.impl_id.trim().is_empty() {
                return Err("implementation entry has empty impl_id".to_string());
            }
            if is_public {
                if imp.synthetic {
                    return Err(format!(
                        "public-deployed snapshot must not contain synthetic implementation '{}'",
                        imp.impl_id
                    ));
                }
                if imp.revision.trim().is_empty() {
                    return Err(format!(
                        "public-deployed implementation '{}' requires non-empty revision",
                        imp.impl_id
                    ));
                }
                if !crate::sha256::is_valid_sha256_hex(&imp.binary_sha256) {
                    return Err(format!(
                        "public-deployed implementation '{}' requires valid 64-hex binary_sha256",
                        imp.impl_id
                    ));
                }
                if imp
                    .rules_digest
                    .as_deref()
                    .is_none_or(|d| !crate::sha256::is_valid_sha256_hex(d))
                {
                    return Err(format!(
                        "public-deployed implementation '{}' requires valid 64-hex rules_digest",
                        imp.impl_id
                    ));
                }
                if imp
                    .assumptions_digest
                    .as_deref()
                    .is_none_or(|d| !crate::sha256::is_valid_sha256_hex(d))
                {
                    return Err(format!(
                        "public-deployed implementation '{}' requires valid 64-hex assumptions_digest",
                        imp.impl_id
                    ));
                }
                for (field, val) in [
                    ("impl_id", imp.impl_id.as_str()),
                    ("project", imp.project.as_str()),
                    ("upstream_url", imp.upstream_url.as_str()),
                    ("backend", imp.backend.as_str()),
                    ("stdlib_id", imp.stdlib_id.as_str()),
                    ("build_rules_id", imp.build_rules_id.as_str()),
                ] {
                    check_no_forbidden_public_str(
                        &format!("implementations.{}.{}", imp.impl_id, field),
                        val,
                    )?;
                }
                if let Some(ref cid) = imp.checker_id {
                    check_no_forbidden_public_str(
                        &format!("implementations.{}.checker_id", imp.impl_id),
                        cid,
                    )?;
                }
                for flag in &imp.flags {
                    check_no_forbidden_public_str(
                        &format!("implementations.{}.flags", imp.impl_id),
                        flag,
                    )?;
                }
            }
            if impl_map.insert(imp.impl_id.as_str(), imp).is_some() {
                return Err(format!("duplicate implementation id '{}'", imp.impl_id));
            }
        }

        // Allow a truly empty catalog (zero packages, zero implementations, empty reference_impl_id).
        let truly_empty = self.packages.is_empty()
            && self.implementations.is_empty()
            && self.reference_impl_id.is_empty();
        if !truly_empty && !impl_map.contains_key(self.reference_impl_id.as_str()) {
            return Err(format!(
                "reference_impl_id '{}' not found in implementations",
                self.reference_impl_id
            ));
        }

        let mut pkg_map: BTreeMap<(&str, &str), &PackageRelease> = BTreeMap::new();
        for pkg in &self.packages {
            let key = (pkg.package_id.as_str(), pkg.version.as_str());
            if pkg_map.insert(key, pkg).is_some() {
                return Err(format!(
                    "duplicate package release '{}@{}'",
                    pkg.package_id, pkg.version
                ));
            }
            if !pkg.listed && pkg.review_level.is_some() {
                return Err(format!(
                    "unlisted package '{}@{}' must have review_level = null",
                    pkg.package_id, pkg.version
                ));
            }
            if !pkg.admitted && pkg.review_level.is_some() {
                return Err(format!(
                    "unadmitted package '{}@{}' must have review_level = null",
                    pkg.package_id, pkg.version
                ));
            }
            if pkg.listed && !pkg.admitted {
                return Err(format!(
                    "package '{}@{}' cannot have listed=true while admitted=false",
                    pkg.package_id, pkg.version
                ));
            }

            let pkg_label = format!("{}@{}", pkg.package_id, pkg.version);

            // Check duplicate verdict (impl_id, target_triple) records within each release.
            let mut seen_verdicts = BTreeSet::new();
            for rec in &pkg.implementations {
                let vkey = (rec.impl_id.as_str(), rec.target_triple.as_str());
                if !seen_verdicts.insert(vkey) {
                    return Err(format!(
                        "duplicate verdict record for '{}' on ({}, {})",
                        pkg_label, rec.impl_id, rec.target_triple
                    ));
                }
                if rec.inherited_from.is_some() {
                    return Err(format!(
                        "verdict record for '{}' on '{}' violates non-inheritance (inherited_from must be null)",
                        pkg_label, rec.impl_id
                    ));
                }
                if rec
                    .checker_id
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                    && rec.verdicts.contract_check == VerdictState::Pass
                {
                    return Err(format!(
                        "verdict record for '{}' on '{}' claims contract_check=pass with checker_id=null",
                        pkg_label, rec.impl_id
                    ));
                }
                if !impl_map.contains_key(rec.impl_id.as_str()) {
                    return Err(format!(
                        "verdict record for '{}' references unknown implementation '{}'",
                        pkg_label, rec.impl_id
                    ));
                }
            }

            if !is_public {
                continue;
            }

            // ---- PublicDeployed strict checks ----
            if pkg.synthetic {
                return Err(format!(
                    "public-deployed snapshot must not contain synthetic package '{}'",
                    pkg_label
                ));
            }
            if pkg.fixture {
                return Err(format!(
                    "public-deployed snapshot must not contain fixture package '{}'",
                    pkg_label
                ));
            }
            if pkg.demo_visible {
                return Err(format!(
                    "public-deployed snapshot package '{}' must have demo_visible = false",
                    pkg_label
                ));
            }
            if !pkg.admitted || !pkg.listed {
                return Err(format!(
                    "public-deployed snapshot must not contain unadmitted/unlisted package '{}'",
                    pkg_label
                ));
            }
            if pkg.illustrative_review_level.is_some() {
                return Err(format!(
                    "public-deployed snapshot package '{}' must have illustrative_review_level = null",
                    pkg_label
                ));
            }
            if !pkg.attributes.maintainer.consent_recorded {
                return Err(format!(
                    "public-deployed snapshot package '{}' requires consent_recorded = true",
                    pkg_label
                ));
            }
            let Some(review_level) = pkg.review_level else {
                return Err(format!(
                    "public-deployed snapshot package '{}' requires an explicit review_level",
                    pkg_label
                ));
            };
            if !pkg.private_helpers.is_empty() {
                return Err(format!(
                    "public-deployed snapshot package '{}' must strip private_helpers identities (keep only private_helper_count, private_helper_digest, and closure_sha256)",
                    pkg_label
                ));
            }
            if pkg.private_helper_count > 0
                && pkg
                    .private_helper_digest
                    .as_deref()
                    .is_none_or(|d| !crate::sha256::is_valid_sha256_hex(d))
            {
                return Err(format!(
                    "public-deployed snapshot package '{}' with private_helper_count > 0 requires valid 64-hex private_helper_digest",
                    pkg_label
                ));
            }

            // Required pin revision & digests on source_pin.
            if pkg.source_pin.revision.trim().is_empty() {
                return Err(format!(
                    "public-deployed snapshot package '{}' requires non-empty source_pin.revision",
                    pkg_label
                ));
            }
            let tree_sha = pkg
                .source_pin
                .tree_sha256
                .as_deref()
                .filter(|d| crate::sha256::is_valid_sha256_hex(d))
                .ok_or_else(|| {
                    format!(
                        "public-deployed snapshot package '{}' requires valid 64-hex source_pin.tree_sha256",
                        pkg_label
                    )
                })?;
            let archive_sha = pkg
                .source_pin
                .archive_sha256
                .as_deref()
                .filter(|d| crate::sha256::is_valid_sha256_hex(d))
                .ok_or_else(|| {
                    format!(
                        "public-deployed snapshot package '{}' requires valid 64-hex source_pin.archive_sha256",
                        pkg_label
                    )
                })?;
            let closure_sha = pkg
                .source_pin
                .closure_sha256
                .as_deref()
                .filter(|d| crate::sha256::is_valid_sha256_hex(d))
                .ok_or_else(|| {
                    format!(
                        "public-deployed snapshot package '{}' requires valid 64-hex source_pin.closure_sha256",
                        pkg_label
                    )
                })?;

            // Public export sanity & default_export consistency.
            if pkg.public_exports.is_empty() {
                return Err(format!(
                    "public-deployed snapshot package '{}' must declare at least one public_export",
                    pkg_label
                ));
            }
            let mut export_names = BTreeSet::new();
            for exp in &pkg.public_exports {
                if exp.name.trim().is_empty() || !export_names.insert(exp.name.as_str()) {
                    return Err(format!(
                        "public-deployed snapshot package '{}' has empty or duplicate public export '{}'",
                        pkg_label, exp.name
                    ));
                }
                check_no_forbidden_public_str(
                    &format!("packages.{}.public_exports.{}.name", pkg_label, exp.name),
                    &exp.name,
                )?;
                check_no_forbidden_public_str(
                    &format!("packages.{}.public_exports.{}.crate_name", pkg_label, exp.name),
                    &exp.crate_name,
                )?;
                check_no_forbidden_public_str(
                    &format!("packages.{}.public_exports.{}.source_root", pkg_label, exp.name),
                    &exp.source_root,
                )?;
                for sym in &exp.api_symbols {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.public_exports.{}.api_symbols", pkg_label, exp.name),
                        sym,
                    )?;
                }
                for tgt in &exp.declared_targets {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.public_exports.{}.declared_targets", pkg_label, exp.name),
                        tgt,
                    )?;
                }
            }
            if let Some(ref def) = pkg.default_export {
                if !pkg.is_public_export(def) {
                    return Err(format!(
                        "public-deployed snapshot package '{}' default_export '{}' does not match any declared public export",
                        pkg_label, def
                    ));
                }
            }

            // Public string hygiene scan across package metadata, limitations, examples, notes.
            for (field, val) in [
                ("package_id", pkg.package_id.as_str()),
                ("summary", pkg.summary.as_str()),
                ("source_pin.repository_url", pkg.source_pin.repository_url.as_str()),
                ("source_pin.subdir", pkg.source_pin.subdir.as_str()),
                (
                    "source_pin.contract_lock_status",
                    pkg.source_pin.contract_lock_status.as_str(),
                ),
                ("license.expression", pkg.license.expression.as_str()),
                ("license.review_bucket", pkg.license.review_bucket.as_str()),
                (
                    "attributes.axiom_inventory.scope",
                    pkg.attributes.axiom_inventory.scope.as_str(),
                ),
                (
                    "attributes.maintainer.display",
                    pkg.attributes.maintainer.display.as_str(),
                ),
            ] {
                check_no_forbidden_public_str(&format!("packages.{}.{}", pkg_label, field), val)?;
            }
            if let Some(ref reason) = pkg.availability_reason {
                check_no_forbidden_public_str(
                    &format!("packages.{}.availability_reason", pkg_label),
                    reason,
                )?;
            }
            for s in &pkg.license.notice_files {
                check_no_forbidden_public_str(
                    &format!("packages.{}.license.notice_files", pkg_label),
                    s,
                )?;
            }
            for s in &pkg.attributes.native_deps {
                check_no_forbidden_public_str(
                    &format!("packages.{}.attributes.native_deps", pkg_label),
                    s,
                )?;
            }
            for s in &pkg.attributes.experimental_features {
                check_no_forbidden_public_str(
                    &format!("packages.{}.attributes.experimental_features", pkg_label),
                    s,
                )?;
            }
            for s in &pkg.attributes.axiom_inventory.package_axioms {
                check_no_forbidden_public_str(
                    &format!("packages.{}.attributes.axiom_inventory.package_axioms", pkg_label),
                    s,
                )?;
            }
            for s in &pkg.attributes.axiom_inventory.stdlib_exclusions {
                check_no_forbidden_public_str(
                    &format!("packages.{}.attributes.axiom_inventory.stdlib_exclusions", pkg_label),
                    s,
                )?;
            }
            for s in &pkg.capabilities.supported {
                check_no_forbidden_public_str(
                    &format!("packages.{}.capabilities.supported", pkg_label),
                    s,
                )?;
            }
            for u in &pkg.capabilities.unsupported {
                check_no_forbidden_public_str(
                    &format!("packages.{}.capabilities.unsupported", pkg_label),
                    &u.capability,
                )?;
                check_no_forbidden_public_str(
                    &format!("packages.{}.capabilities.unsupported.reason", pkg_label),
                    &u.reason,
                )?;
            }
            for s in &pkg.limitations {
                check_no_forbidden_public_str(&format!("packages.{}.limitations", pkg_label), s)?;
            }
            for s in &pkg.blocker_refs {
                check_no_forbidden_public_str(&format!("packages.{}.blocker_refs", pkg_label), s)?;
            }
            for s in &pkg.evidence_summary.proved_claims {
                check_no_forbidden_public_str(
                    &format!("packages.{}.evidence_summary.proved_claims", pkg_label),
                    s,
                )?;
            }
            for s in &pkg.evidence_summary.assumptions_remaining {
                check_no_forbidden_public_str(
                    &format!("packages.{}.evidence_summary.assumptions_remaining", pkg_label),
                    s,
                )?;
            }
            for s in &pkg.evidence_summary.platforms_tested {
                check_no_forbidden_public_str(
                    &format!("packages.{}.evidence_summary.platforms_tested", pkg_label),
                    s,
                )?;
            }
            for ex in &pkg.examples {
                if ex.synthetic {
                    return Err(format!(
                        "public-deployed snapshot package '{}' must not contain synthetic example '{}'",
                        pkg_label, ex.example_id
                    ));
                }
                for (efield, eval) in [
                    ("example_id", ex.example_id.as_str()),
                    ("export", ex.export.as_str()),
                    ("title", ex.title.as_str()),
                    ("source_code", ex.source_code.as_str()),
                    ("expected_stdout", ex.expected_stdout.as_str()),
                    ("run_mode", ex.run_mode.as_str()),
                ] {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.examples.{}.{}", pkg_label, ex.example_id, efield),
                        eval,
                    )?;
                }
                for l in &ex.limitations {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.examples.{}.limitations", pkg_label, ex.example_id),
                        l,
                    )?;
                }
            }

            // 1. Validate admission_evidence_ref resolves to passing HumanAdmission record.
            let adm_ref = pkg
                .admission_evidence_ref
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    format!(
                        "public-deployed snapshot package '{}' requires explicit admission_evidence_ref",
                        pkg_label
                    )
                })?;
            check_no_forbidden_public_str(
                &format!("packages.{}.admission_evidence_ref", pkg_label),
                adm_ref,
            )?;
            let adm_rec = ev_map.get(adm_ref).copied().ok_or_else(|| {
                format!(
                    "public-deployed snapshot package '{}' admission_evidence_ref '{}' unresolved in evidence_records",
                    pkg_label, adm_ref
                )
            })?;
            if adm_rec.kind != EvidenceKind::HumanAdmission || adm_rec.result != VerdictState::Pass {
                return Err(format!(
                    "public-deployed snapshot package '{}' admission_evidence_ref '{}' must be a passing human_admission record (got {:?}/{:?})",
                    pkg_label, adm_ref, adm_rec.kind, adm_rec.result
                ));
            }
            check_evidence_record_matches_pin(
                adm_rec,
                pkg,
                tree_sha,
                archive_sha,
                closure_sha,
                &format!("package '{}' admission_evidence_ref", pkg_label),
            )?;
            if let Some(ref imp_id) = adm_rec.impl_id {
                let imp = impl_map.get(imp_id.as_str()).ok_or_else(|| {
                    format!(
                        "package '{}' admission evidence '{}' references unknown impl '{}'",
                        pkg_label, adm_ref, imp_id
                    )
                })?;
                check_evidence_record_matches_impl(
                    adm_rec,
                    imp,
                    None,
                    &format!("package '{}' admission_evidence_ref", pkg_label),
                )?;
            }

            // 2. Validate pkg.evidence_summary.evidence_refs (must be non-empty & all resolve).
            if pkg.evidence_summary.evidence_refs.is_empty() {
                return Err(format!(
                    "public-deployed snapshot package '{}' requires non-empty evidence_summary.evidence_refs",
                    pkg_label
                ));
            }
            let mut linked_records: Vec<&EvidenceRecord> = vec![adm_rec];
            for ev_id in &pkg.evidence_summary.evidence_refs {
                check_no_forbidden_public_str(
                    &format!("packages.{}.evidence_summary.evidence_refs", pkg_label),
                    ev_id,
                )?;
                let ev_rec = ev_map.get(ev_id.as_str()).copied().ok_or_else(|| {
                    format!(
                        "public-deployed snapshot package '{}' references unresolved evidence '{}'",
                        pkg_label, ev_id
                    )
                })?;
                check_evidence_record_matches_pin(
                    ev_rec,
                    pkg,
                    tree_sha,
                    archive_sha,
                    closure_sha,
                    &format!("package '{}' evidence_summary", pkg_label),
                )?;
                if let Some(ref imp_id) = ev_rec.impl_id {
                    let imp = impl_map.get(imp_id.as_str()).ok_or_else(|| {
                        format!(
                            "package '{}' evidence '{}' references unknown impl '{}'",
                            pkg_label, ev_id, imp_id
                        )
                    })?;
                    check_evidence_record_matches_impl(
                        ev_rec,
                        imp,
                        None,
                        &format!("package '{}' evidence_summary", pkg_label),
                    )?;
                }
                linked_records.push(ev_rec);
            }

            // 3. Validate every ImplVerdictRecord against registered impl AND evidence_records.
            for rec in &pkg.implementations {
                if rec.synthetic {
                    return Err(format!(
                        "public-deployed snapshot package '{}' must not contain synthetic verdict '{}'",
                        pkg_label, rec.impl_id
                    ));
                }
                let imp = impl_map.get(rec.impl_id.as_str()).copied().unwrap();
                if !rec.matches_implementation_identity(imp) {
                    return Err(format!(
                        "verdict record for '{}' on '{}' does not match registered implementation identity (revision/binary/flags/rules/assumptions/target mismatch)",
                        pkg_label, rec.impl_id
                    ));
                }
                if rec.evidence_refs.is_empty() {
                    return Err(format!(
                        "public-deployed verdict for '{}' on ({}, {}) requires non-empty evidence_refs",
                        pkg_label, rec.impl_id, rec.target_triple
                    ));
                }
                for (vfield, vval) in [
                    ("impl_id", rec.impl_id.as_str()),
                    ("project", rec.project.as_str()),
                    ("upstream_url", rec.upstream_url.as_str()),
                    ("host_triple", rec.host_triple.as_str()),
                    ("target_triple", rec.target_triple.as_str()),
                    ("backend", rec.backend.as_str()),
                    ("stdlib_id", rec.stdlib_id.as_str()),
                    ("build_rules_id", rec.build_rules_id.as_str()),
                ] {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.implementations.{}.{}", pkg_label, rec.impl_id, vfield),
                        vval,
                    )?;
                }
                if let Some(ref cid) = rec.checker_id {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.implementations.{}.checker_id", pkg_label, rec.impl_id),
                        cid,
                    )?;
                }
                for flag in &rec.flags {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.implementations.{}.flags", pkg_label, rec.impl_id),
                        flag,
                    )?;
                }
                for (nk, nv) in &rec.verdict_notes {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.implementations.{}.verdict_notes.key", pkg_label, rec.impl_id),
                        nk,
                    )?;
                    check_no_forbidden_public_str(
                        &format!("packages.{}.implementations.{}.verdict_notes.{}", pkg_label, rec.impl_id, nk),
                        nv,
                    )?;
                }
                let mut rec_has_passing_build_test = false;
                let mut rec_has_passing_proof = false;
                for ev_id in &rec.evidence_refs {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.implementations.{}.evidence_refs", pkg_label, rec.impl_id),
                        ev_id,
                    )?;
                    let ev_rec = ev_map.get(ev_id.as_str()).copied().ok_or_else(|| {
                        format!(
                            "verdict for '{}' on ({}, {}) references unresolved evidence '{}'",
                            pkg_label, rec.impl_id, rec.target_triple, ev_id
                        )
                    })?;
                    let ctx = format!(
                        "verdict for '{}' on ({}, {})",
                        pkg_label, rec.impl_id, rec.target_triple
                    );
                    check_evidence_record_matches_pin(
                        ev_rec,
                        pkg,
                        tree_sha,
                        archive_sha,
                        closure_sha,
                        &ctx,
                    )?;
                    check_evidence_record_matches_impl(
                        ev_rec,
                        imp,
                        Some(rec.target_triple.as_str()),
                        &ctx,
                    )?;
                    if ev_rec.kind == EvidenceKind::BuildTest && ev_rec.result == VerdictState::Pass
                    {
                        rec_has_passing_build_test = true;
                    }
                    if ev_rec.kind == EvidenceKind::ContractProof
                        && ev_rec.result == VerdictState::Pass
                    {
                        if ev_rec.checker_id.as_deref() == rec.checker_id.as_deref()
                            && ev_rec
                                .checker_id
                                .as_deref()
                                .is_some_and(|s| !s.trim().is_empty())
                            && ev_rec
                                .checker_version
                                .as_deref()
                                .is_some_and(|s| !s.trim().is_empty())
                        {
                            rec_has_passing_proof = true;
                        }
                    }
                    linked_records.push(ev_rec);
                }
                if (rec.verdicts.parse_build == VerdictState::Pass
                    || rec.verdicts.run == VerdictState::Pass)
                    && !rec_has_passing_build_test
                {
                    return Err(format!(
                        "verdict for '{}' on ({}, {}) claims parse_build/run=pass without matching passing build_test evidence for that exact (impl_id, target_triple)",
                        pkg_label, rec.impl_id, rec.target_triple
                    ));
                }
                if rec.verdicts.contract_check == VerdictState::Pass && !rec_has_passing_proof {
                    return Err(format!(
                        "verdict for '{}' on ({}, {}) claims contract_check=pass without matching passing contract_proof evidence and non-empty checker_id/checker_version",
                        pkg_label, rec.impl_id, rec.target_triple
                    ));
                }
            }

            // 4. Enforce review-level consistency.
            let has_passing_kind = |kind: EvidenceKind| -> bool {
                linked_records
                    .iter()
                    .any(|r| r.kind == kind && r.result == VerdictState::Pass)
            };
            let has_passing_proof_with_checker = linked_records.iter().any(|r| {
                r.kind == EvidenceKind::ContractProof
                    && r.result == VerdictState::Pass
                    && r.checker_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    && r.checker_version
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
            });
            let verdict_has_bound_build_test = |r: &ImplVerdictRecord| -> bool {
                r.evidence_refs.iter().any(|ev_id| {
                    ev_map.get(ev_id.as_str()).is_some_and(|ev| {
                        ev.kind == EvidenceKind::BuildTest
                            && ev.result == VerdictState::Pass
                            && ev.impl_id.as_deref() == Some(r.impl_id.as_str())
                            && ev.target_triple.as_deref() == Some(r.target_triple.as_str())
                    })
                })
            };
            let has_passing_build_and_run = pkg.implementations.iter().any(|r| {
                r.verdicts.parse_build == VerdictState::Pass
                    && r.verdicts.run == VerdictState::Pass
                    && verdict_has_bound_build_test(r)
            });
            let has_passing_full_proof_verdict = pkg.implementations.iter().any(|r| {
                r.verdicts.parse_build == VerdictState::Pass
                    && r.verdicts.run == VerdictState::Pass
                    && r.verdicts.contract_check == VerdictState::Pass
                    && r.checker_id
                        .as_deref()
                        .is_some_and(|cid| !cid.trim().is_empty())
                    && verdict_has_bound_build_test(r)
            });

            match review_level {
                ReviewLevel::Listed => {
                    if !has_passing_kind(EvidenceKind::SourceAuthorshipLicense) {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Listed requires passing source_authorship_license evidence",
                            pkg_label
                        ));
                    }
                }
                ReviewLevel::Tested => {
                    if !has_passing_kind(EvidenceKind::BuildTest) {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Tested requires passing build_test evidence",
                            pkg_label
                        ));
                    }
                    if !has_passing_kind(EvidenceKind::AiReview) {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Tested requires passing ai_review evidence",
                            pkg_label
                        ));
                    }
                    if !has_passing_build_and_run {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Tested requires at least one verdict with parse_build=pass and run=pass",
                            pkg_label
                        ));
                    }
                }
                ReviewLevel::Proved => {
                    if !has_passing_kind(EvidenceKind::BuildTest) {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Proved requires passing build_test evidence",
                            pkg_label
                        ));
                    }
                    if !has_passing_kind(EvidenceKind::AiReview) {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Proved requires passing ai_review evidence",
                            pkg_label
                        ));
                    }
                    if !has_passing_proof_with_checker {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Proved requires passing contract_proof evidence with non-empty checker_id and checker_version",
                            pkg_label
                        ));
                    }
                    if !has_passing_full_proof_verdict {
                        return Err(format!(
                            "public-deployed package '{}' with review_level=Proved requires a verdict with parse_build=pass, run=pass, contract_check=pass, and non-empty checker_id",
                            pkg_label
                        ));
                    }
                }
            }
        }

        // ---- Contract coverage validation (all modes; release binding & hygiene in PublicDeployed) ----
        for pkg in &self.packages {
            if let Some(ref cov) = pkg.contract_coverage {
                let pkg_label = format!("{}@{}", pkg.package_id, pkg.version);
                validate_contract_coverage(pkg, cov, &pkg_label, is_public, &ev_map)?;
            }
        }

        // ---- Closed Dependency & Export Graph validation (PublicDeployed) ----
        if is_public {
            for pkg in &self.packages {
                let pkg_label = format!("{}@{}", pkg.package_id, pkg.version);
                let passing_targets: Vec<&str> = pkg
                    .implementations
                    .iter()
                    .filter(|r| r.verdicts.parse_build == VerdictState::Pass)
                    .map(|r| r.target_triple.as_str())
                    .collect();

                for dep in &pkg.dependencies {
                    check_no_forbidden_public_str(
                        &format!("packages.{}.dependencies.package_id", pkg_label),
                        &dep.package_id,
                    )?;
                    check_no_forbidden_public_str(
                        &format!("packages.{}.dependencies.source", pkg_label),
                        &dep.source,
                    )?;
                    if let Some(ref sel) = dep.selected_export {
                        check_no_forbidden_public_str(
                            &format!("packages.{}.dependencies.selected_export", pkg_label),
                            sel,
                        )?;
                    }
                    for tgt in &dep.targets {
                        check_no_forbidden_public_str(
                            &format!("packages.{}.dependencies.targets", pkg_label),
                            tgt,
                        )?;
                    }

                    // 1. Orphan edge check.
                    let dep_key = (dep.package_id.as_str(), dep.version.as_str());
                    let target = pkg_map.get(&dep_key).copied().ok_or_else(|| {
                        format!(
                            "closed graph violation (orphan edge): '{}' depends on missing '{}@{}'",
                            pkg_label, dep.package_id, dep.version
                        )
                    })?;

                    // 2. Candidate edge check.
                    if !target.admitted || !target.listed || target.synthetic || target.fixture {
                        return Err(format!(
                            "closed graph violation (candidate edge): '{}' depends on unadmitted/non-public '{}@{}'",
                            pkg_label, dep.package_id, dep.version
                        ));
                    }

                    // 3. Yanked / unavailable dependency edge from Active release.
                    if pkg.availability == ReleaseAvailability::Active
                        && target.availability != ReleaseAvailability::Active
                    {
                        return Err(format!(
                            "closed graph violation ({} edge): active release '{}' depends on {} release '{}@{}'",
                            target.availability.as_str(),
                            pkg_label,
                            target.availability.as_str(),
                            dep.package_id,
                            dep.version
                        ));
                    }

                    // 4. Ambiguous / invalid export edge check.
                    let resolved_export = if let Some(ref sel) = dep.selected_export {
                        target
                            .public_exports
                            .iter()
                            .find(|e| e.name == *sel || e.crate_name == *sel)
                            .ok_or_else(|| {
                                format!(
                                    "closed graph violation (ambiguous/invalid export edge): '{}' selects unknown or non-public export '{}' on '{}@{}'",
                                    pkg_label, sel, dep.package_id, dep.version
                                )
                            })?
                    } else if target.public_exports.len() == 1 {
                        &target.public_exports[0]
                    } else if let Some(ref def) = target.default_export {
                        target
                            .public_exports
                            .iter()
                            .find(|e| e.name == *def || e.crate_name == *def)
                            .ok_or_else(|| {
                                format!(
                                    "closed graph violation (ambiguous edge): '{}@{}' default_export '{}' does not resolve to a public export",
                                    dep.package_id, dep.version, def
                                )
                            })?
                    } else {
                        return Err(format!(
                            "closed graph violation (ambiguous edge): '{}' depends on multi-export '{}@{}' without selected_export or default_export",
                            pkg_label, dep.package_id, dep.version
                        ));
                    };

                    // 5. Mismatched platform edge check.
                    let required_targets: Vec<&str> = if !dep.targets.is_empty() {
                        dep.targets.iter().map(|s| s.as_str()).collect()
                    } else {
                        passing_targets.clone()
                    };
                    for req_target in required_targets {
                        if !resolved_export.declared_targets.is_empty()
                            && !resolved_export
                                .declared_targets
                                .iter()
                                .any(|t| t == req_target)
                        {
                            return Err(format!(
                                "closed graph violation (mismatched platform edge): '{}' requires target '{}' on '{}@{}#{}', which only declares {:?}",
                                pkg_label,
                                req_target,
                                dep.package_id,
                                dep.version,
                                resolved_export.name,
                                resolved_export.declared_targets
                            ));
                        }
                        let dep_supports_target = target.implementations.iter().any(|r| {
                            r.target_triple == req_target && r.verdicts.parse_build == VerdictState::Pass
                        });
                        if !dep_supports_target {
                            return Err(format!(
                                "closed graph violation (mismatched platform edge): '{}' requires target '{}' on '{}@{}', which lacks passing build support for that target",
                                pkg_label, req_target, dep.package_id, dep.version
                            ));
                        }
                    }
                }
            }

            // 6. Cyclic dependency graph check (self-cycles and multi-node cycles).
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Color {
                Unvisited,
                Visiting,
                Visited,
            }
            let mut color: BTreeMap<(&str, &str), Color> = pkg_map
                .keys()
                .map(|k| (*k, Color::Unvisited))
                .collect();
            let mut stack: Vec<(&str, &str)> = Vec::new();
            fn dfs<'a>(
                node: (&'a str, &'a str),
                pkg_map: &BTreeMap<(&'a str, &'a str), &'a PackageRelease>,
                color: &mut BTreeMap<(&'a str, &'a str), Color>,
                stack: &mut Vec<(&'a str, &'a str)>,
            ) -> Result<(), String> {
                color.insert(node, Color::Visiting);
                stack.push(node);
                if let Some(pkg) = pkg_map.get(&node) {
                    for dep in &pkg.dependencies {
                        let next = (dep.package_id.as_str(), dep.version.as_str());
                        match color.get(&next).copied().unwrap_or(Color::Visited) {
                            Color::Visiting => {
                                let start = stack.iter().position(|n| *n == next).unwrap_or(0);
                                let mut cycle: Vec<String> = stack[start..]
                                    .iter()
                                    .map(|(id, v)| format!("{id}@{v}"))
                                    .collect();
                                cycle.push(format!("{}@{}", next.0, next.1));
                                return Err(format!(
                                    "closed graph violation (cyclic edge): dependency cycle detected: {}",
                                    cycle.join(" -> ")
                                ));
                            }
                            Color::Unvisited => dfs(next, pkg_map, color, stack)?,
                            Color::Visited => {}
                        }
                    }
                }
                stack.pop();
                color.insert(node, Color::Visited);
                Ok(())
            }
            let all_nodes: Vec<(&str, &str)> = pkg_map.keys().copied().collect();
            for node in all_nodes {
                if color.get(&node).copied() == Some(Color::Unvisited) {
                    dfs(node, &pkg_map, &mut color, &mut stack)?;
                }
            }
        }

        Ok(())
    }

    /// Produces the strict public projection suitable for deployed serving.
    /// Drops all synthetic, fixture, and unadmitted/unlisted records, strips private helper
    /// identities (preserving opaque `private_helper_count` and `private_helper_digest`),
    /// drops top-level `source_evidence` entries containing synthetic flags or private paths,
    /// and sets `catalog_mode = PublicDeployed`.
    pub fn to_public_projection(&self) -> CatalogSnapshot {
        let source_evidence = self
            .source_evidence
            .iter()
            .filter(|e| {
                !e.synthetic
                    && contains_forbidden_public_pattern(&e.evidence_id).is_none()
                    && contains_forbidden_public_pattern(&e.path_label).is_none()
            })
            .cloned()
            .collect();
        let evidence_records = self
            .evidence_records
            .iter()
            .filter(|r| !r.synthetic)
            .cloned()
            .collect();
        let implementations: Vec<CompilerImplementation> = self
            .implementations
            .iter()
            .filter(|i| {
                !i.synthetic
                    && i.rules_digest
                        .as_deref()
                        .is_some_and(crate::sha256::is_valid_sha256_hex)
                    && i.assumptions_digest
                        .as_deref()
                        .is_some_and(crate::sha256::is_valid_sha256_hex)
            })
            .cloned()
            .collect();
        let packages: Vec<PackageRelease> = self
            .packages
            .iter()
            .filter(|p| !p.synthetic && !p.fixture && p.admitted && p.listed)
            .map(|p| {
                let mut cloned = p.clone();
                cloned.illustrative_review_level = None;
                cloned.demo_visible = false;
                cloned.private_helper_count = cloned.effective_private_helper_count();
                cloned.private_helper_digest = cloned.effective_private_helper_digest();
                cloned.private_helpers.clear();
                cloned.examples.retain(|e| !e.synthetic);
                cloned.implementations.retain(|r| !r.synthetic);
                cloned
            })
            .collect();
        let capabilities = self
            .capabilities
            .iter()
            .filter(|c| {
                contains_forbidden_public_pattern(&c.id).is_none()
                    && contains_forbidden_public_pattern(&c.description).is_none()
                    && (!packages.is_empty()
                        || !c.description.to_ascii_lowercase().contains("synthetic"))
            })
            .cloned()
            .collect();
        let reference_impl_id = if implementations.is_empty() && packages.is_empty() {
            String::new()
        } else {
            self.reference_impl_id.clone()
        };
        CatalogSnapshot {
            schema: self.schema,
            kind: self.kind.clone(),
            catalog_mode: CatalogMode::PublicDeployed,
            snapshot_id: self.snapshot_id.clone(),
            generated_at: self.generated_at.clone(),
            synthetic_data_present: false,
            reference_impl_id,
            review_levels_allowed: self.review_levels_allowed.clone(),
            source_evidence,
            evidence_records,
            capabilities,
            implementations,
            packages,
        }
    }

    pub fn find_implementation(&self, impl_id: &str) -> Option<&CompilerImplementation> {
        self.implementations.iter().find(|i| i.impl_id == impl_id)
    }

    pub fn is_synthetic_impl(&self, impl_id: &str) -> bool {
        self.find_implementation(impl_id)
            .is_some_and(|i| i.synthetic)
    }

    pub fn find_capability(&self, cap_id: &str) -> Option<&CapabilityDef> {
        self.capabilities.iter().find(|c| c.id == cap_id)
    }

    /// Finds any package release (including unlisted — internal use only for transitive graph checks).
    pub fn find_release_internal(
        &self,
        package_id: &str,
        version: Option<&str>,
    ) -> Option<&PackageRelease> {
        match version {
            Some(v) => self
                .packages
                .iter()
                .find(|p| p.package_id == package_id && p.version == v),
            None => self
                .packages
                .iter()
                .filter(|p| p.package_id == package_id)
                .max_by(|a, b| a.version.cmp(&b.version)),
        }
    }

    /// Finds ONLY releases visible in the snapshot's `catalog_mode`:
    /// - `FixtureDemo`: `pkg.demo_visible`
    /// - `PublicDeployed`: `pkg.admitted && pkg.listed`
    /// When `include_synthetic` is false, synthetic releases are also excluded.
    pub fn find_listed_release_with_synthetic(
        &self,
        package_id: &str,
        version: Option<&str>,
        include_synthetic: bool,
    ) -> Option<&PackageRelease> {
        match version {
            Some(v) => self.packages.iter().find(|p| {
                p.is_visible_in_mode(self.catalog_mode)
                    && (include_synthetic || !p.synthetic)
                    && p.package_id == package_id
                    && p.version == v
            }),
            None => self
                .packages
                .iter()
                .filter(|p| {
                    p.is_visible_in_mode(self.catalog_mode)
                        && (include_synthetic || !p.synthetic)
                        && p.package_id == package_id
                })
                .max_by(|a, b| a.version.cmp(&b.version)),
        }
    }

    /// Finds ONLY visible package releases (including synthetic fixtures when directly queried by callers that opt in).
    /// Prefer `find_listed_release_with_synthetic` for truthfulness-checked queries.
    pub fn find_listed_release(
        &self,
        package_id: &str,
        version: Option<&str>,
    ) -> Option<&PackageRelease> {
        self.find_listed_release_with_synthetic(package_id, version, true)
    }

    pub fn to_json_value(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "capabilities".into(),
            JsonValue::Arr(
                self.capabilities
                    .iter()
                    .map(|c| {
                        let mut cm = JsonValue::obj();
                        cm.insert("description".into(), JsonValue::from_str(&c.description));
                        cm.insert("id".into(), JsonValue::from_str(&c.id));
                        cm.insert("status".into(), JsonValue::from_str(&c.status));
                        JsonValue::Obj(cm)
                    })
                    .collect(),
            ),
        );
        m.insert(
            "catalog_mode".into(),
            JsonValue::from_str(self.catalog_mode.as_str()),
        );
        m.insert(
            "evidence_records".into(),
            JsonValue::Arr(self.evidence_records.iter().map(|r| r.to_json()).collect()),
        );
        m.insert(
            "generated_at".into(),
            JsonValue::from_str(&self.generated_at),
        );
        m.insert(
            "implementations".into(),
            JsonValue::Arr(self.implementations.iter().map(|i| i.to_json()).collect()),
        );
        m.insert("kind".into(), JsonValue::from_str(&self.kind));
        m.insert(
            "packages".into(),
            JsonValue::Arr(
                self.packages.iter().map(|p| p.to_snapshot_json()).collect(),
            ),
        );
        m.insert(
            "reference_impl_id".into(),
            JsonValue::from_str(&self.reference_impl_id),
        );
        m.insert(
            "review_levels_allowed".into(),
            JsonValue::str_array(&self.review_levels_allowed),
        );
        m.insert("schema".into(), JsonValue::UInt(self.schema as u64));
        m.insert("snapshot_id".into(), JsonValue::from_str(&self.snapshot_id));
        m.insert(
            "source_evidence".into(),
            JsonValue::Arr(
                self.source_evidence
                    .iter()
                    .map(|e| {
                        let mut em = JsonValue::obj();
                        em.insert("evidence_id".into(), JsonValue::from_str(&e.evidence_id));
                        em.insert("path_label".into(), JsonValue::from_str(&e.path_label));
                        em.insert("sha256".into(), JsonValue::from_str(&e.sha256));
                        em.insert("synthetic".into(), JsonValue::Bool(e.synthetic));
                        JsonValue::Obj(em)
                    })
                    .collect(),
            ),
        );
        m.insert(
            "synthetic_data_present".into(),
            JsonValue::Bool(self.synthetic_data_present),
        );
        JsonValue::Obj(m)
    }
}

pub fn render_snapshot_json(snapshot: &CatalogSnapshot) -> String {
    snapshot.to_json_value().to_json_pretty()
}

// ============================================================================
// Strict Non-Inheritance Verdict Lookup
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerdictLookup<'a> {
    Exact(&'a ImplVerdictRecord),
    Missing {
        platform_gap: bool,
        available_targets: Vec<String>,
        available_impls: Vec<String>,
        synthesized_verdicts: VerdictSet,
    },
}

/// Strictly looks up a verdict matching BOTH `impl_id` AND `target_triple` (plus
/// full implementation identity when `expected_impl` is provided). NEVER inherits
/// a verdict across implementations or target triples.
pub fn lookup_verdict_exact<'a>(
    pkg: &'a PackageRelease,
    impl_id: &str,
    target_triple: &str,
    expected_impl: Option<&CompilerImplementation>,
) -> VerdictLookup<'a> {
    let matched = pkg.implementations.iter().find(|rec| {
        if rec.inherited_from.is_some() {
            return false;
        }
        if rec.impl_id != impl_id || rec.target_triple != target_triple {
            return false;
        }
        if let Some(imp) = expected_impl {
            return rec.matches_implementation_identity(imp);
        }
        true
    });

    if let Some(rec) = matched {
        return VerdictLookup::Exact(rec);
    }

    let mut available_targets: Vec<String> = pkg
        .implementations
        .iter()
        .filter(|r| r.impl_id == impl_id && r.inherited_from.is_none())
        .map(|r| r.target_triple.clone())
        .collect();
    available_targets.sort();
    available_targets.dedup();

    let mut available_impls: Vec<String> = pkg
        .implementations
        .iter()
        .filter(|r| r.inherited_from.is_none())
        .map(|r| r.impl_id.clone())
        .collect();
    available_impls.sort();
    available_impls.dedup();

    let platform_gap = !available_targets.is_empty()
        && !available_targets.iter().any(|t| t == target_triple);

    VerdictLookup::Missing {
        platform_gap,
        available_targets,
        available_impls,
        synthesized_verdicts: VerdictSet::all_untested(),
    }
}

/// Returns whether a package has an exact non-inherited record for `(impl_id, target_triple)`
/// where `parse_build == Pass`.
fn has_build_evidence_for(pkg: &PackageRelease, impl_id: &str, target_triple: &str) -> bool {
    matches!(
        lookup_verdict_exact(pkg, impl_id, target_triple, None),
        VerdictLookup::Exact(rec) if rec.verdicts.parse_build == VerdictState::Pass
    )
}

// ============================================================================
// Common Query Envelope (aligned with outcome.rs schema = 2)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryNextAction {
    pub kind: &'static str,
    pub target: Option<String>,
    pub requires_human: bool,
    pub summary: String,
}

impl QueryNextAction {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("kind".into(), JsonValue::from_str(self.kind));
        m.insert("requires_human".into(), JsonValue::Bool(self.requires_human));
        m.insert("summary".into(), JsonValue::from_str(&self.summary));
        m.insert("target".into(), JsonValue::from_opt_str(&self.target));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryProofScope {
    pub approved_for_use: bool,
    pub authorizes_publish: bool,
    pub signed: bool,
    pub claims_verified: bool,
}

impl QueryProofScope {
    pub fn conservative(claims_verified: bool) -> Self {
        Self {
            approved_for_use: false,
            authorizes_publish: false,
            signed: false,
            claims_verified,
        }
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "approved_for_use".into(),
            JsonValue::Bool(self.approved_for_use),
        );
        m.insert(
            "authorizes_publish".into(),
            JsonValue::Bool(self.authorizes_publish),
        );
        m.insert(
            "claims_verified".into(),
            JsonValue::Bool(self.claims_verified),
        );
        m.insert("origin_authenticated".into(), JsonValue::Bool(false));
        m.insert(
            "origin_trust_root".into(),
            JsonValue::from_str(ORIGIN_TRUST_ROOT),
        );
        m.insert("signed".into(), JsonValue::Bool(self.signed));
        JsonValue::Obj(m)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryResponse {
    pub schema: u32,
    pub kind: &'static str,
    pub operation: QueryOperation,
    pub catalog_schema: u32,
    pub catalog_mode: CatalogMode,
    pub admission_authoritative: bool,
    pub snapshot_id: String,
    pub ok: bool,
    pub outcome: QueryOutcome,
    pub reason: QueryReason,
    pub synthetic_included: bool,
    pub proof_scope: QueryProofScope,
    pub next_action: QueryNextAction,
    pub data: JsonValue,
}

impl QueryResponse {
    pub fn to_json_value(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert(
            "admission_authoritative".into(),
            JsonValue::Bool(self.admission_authoritative),
        );
        m.insert(
            "catalog_mode".into(),
            JsonValue::from_str(self.catalog_mode.as_str()),
        );
        m.insert(
            "catalog_schema".into(),
            JsonValue::UInt(self.catalog_schema as u64),
        );
        m.insert("data".into(), self.data.clone());
        m.insert("kind".into(), JsonValue::from_str(self.kind));
        m.insert("next_action".into(), self.next_action.to_json());
        m.insert("ok".into(), JsonValue::Bool(self.ok));
        m.insert(
            "operation".into(),
            JsonValue::from_str(self.operation.as_str()),
        );
        m.insert("outcome".into(), JsonValue::from_str(self.outcome.as_str()));
        m.insert("proof_scope".into(), self.proof_scope.to_json());
        m.insert("reason".into(), JsonValue::from_str(self.reason.as_str()));
        m.insert("schema".into(), JsonValue::UInt(self.schema as u64));
        m.insert("snapshot_id".into(), JsonValue::from_str(&self.snapshot_id));
        m.insert(
            "synthetic_included".into(),
            JsonValue::Bool(self.synthetic_included),
        );
        JsonValue::Obj(m)
    }
}

pub fn render_query_response_json(resp: &QueryResponse) -> String {
    let pretty = resp.to_json_value().to_json_pretty();
    if pretty.len() <= MAX_RESPONSE_BYTES {
        pretty
    } else {
        let mut compact = resp.to_json_value().to_json_compact();
        compact.push('\n');
        compact
    }
}

pub fn render_query_response_text(resp: &QueryResponse) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "shed catalog {} [{}] reason={} mode={} admission_authoritative={} snapshot={}\n",
        resp.operation.as_str(),
        resp.outcome.as_str(),
        resp.reason.as_str(),
        resp.catalog_mode.as_str(),
        resp.admission_authoritative,
        resp.snapshot_id
    ));
    out.push_str(&format!(
        "synthetic_included={} approved_for_use={} authorizes_publish={} claims_verified={} signed={}\n",
        resp.synthetic_included,
        resp.proof_scope.approved_for_use,
        resp.proof_scope.authorizes_publish,
        resp.proof_scope.claims_verified,
        resp.proof_scope.signed
    ));
    out.push_str(&format!(
        "next_action: {} (requires_human={}) — {}\n",
        resp.next_action.kind, resp.next_action.requires_human, resp.next_action.summary
    ));
    if resp.data != JsonValue::Null {
        out.push_str(&resp.data.to_json_pretty());
    }
    out
}

/// Byte-identical `not_found` envelope used for BOTH unlisted candidates and nonexistent IDs
/// so direct lookups never act as an existence oracle.
fn not_found_response(snapshot: &CatalogSnapshot, op: QueryOperation) -> QueryResponse {
    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: op,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: false,
        outcome: QueryOutcome::NotFound,
        reason: QueryReason::NotFound,
        synthetic_included: false,
        proof_scope: QueryProofScope::conservative(false),
        next_action: QueryNextAction {
            kind: "check_catalog_id",
            target: None,
            requires_human: false,
            summary: "No matching visible package release found in this catalog snapshot. Use catalog search to browse available packages.".to_string(),
        },
        data: JsonValue::Null,
    }
}

fn stale_cursor_response(snapshot: &CatalogSnapshot, op: QueryOperation) -> QueryResponse {
    let mut data = JsonValue::obj();
    data.insert(
        "message".into(),
        JsonValue::from_str(
            "Pagination cursor is bound to a different catalog snapshot or query filter set.",
        ),
    );
    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: op,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: false,
        outcome: QueryOutcome::InvalidRequest,
        reason: QueryReason::StaleCursor,
        synthetic_included: false,
        proof_scope: QueryProofScope::conservative(false),
        next_action: QueryNextAction {
            kind: "restart_pagination",
            target: None,
            requires_human: false,
            summary: "Restart pagination from the first page without a cursor.".to_string(),
        },
        data: JsonValue::Obj(data),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorParseError {
    Malformed,
    Stale,
}

pub fn encode_bound_cursor_with_digest(
    snapshot_sha256: &str,
    operation: QueryOperation,
    query_fingerprint: &str,
    offset: usize,
) -> String {
    let payload = format!(
        "v1|{}|{}|{}",
        snapshot_sha256,
        operation.as_str(),
        query_fingerprint
    );
    let token_hash = &crate::sha256::sha256_hex(payload.as_bytes())[..16];
    format!("v1:{token_hash}:{offset}")
}

pub fn encode_bound_cursor(
    snapshot: &CatalogSnapshot,
    operation: QueryOperation,
    query_fingerprint: &str,
    offset: usize,
) -> String {
    let snap_sha = crate::sha256::sha256_hex(render_snapshot_json(snapshot).as_bytes());
    encode_bound_cursor_with_digest(&snap_sha, operation, query_fingerprint, offset)
}

fn decode_bound_cursor_with_digest(
    raw: Option<&str>,
    snapshot_sha256: &str,
    operation: QueryOperation,
    query_fingerprint: &str,
) -> Result<usize, CursorParseError> {
    match raw {
        None | Some("") => Ok(0),
        Some(tok) => {
            let Some(rest) = tok.strip_prefix("v1:") else {
                return Err(CursorParseError::Malformed);
            };
            let Some((hash, offset_str)) = rest.split_once(':') else {
                return Err(CursorParseError::Malformed);
            };
            if hash.len() != 16
                || !hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || offset_str.is_empty()
                || !offset_str.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(CursorParseError::Malformed);
            }
            let Ok(offset) = offset_str.parse::<usize>() else {
                return Err(CursorParseError::Malformed);
            };
            let payload = format!(
                "v1|{}|{}|{}",
                snapshot_sha256,
                operation.as_str(),
                query_fingerprint
            );
            let expected_hash = &crate::sha256::sha256_hex(payload.as_bytes())[..16];
            if hash != expected_hash {
                return Err(CursorParseError::Stale);
            }
            Ok(offset)
        }
    }
}

fn validate_unique_export_paths(
    paths: &[String],
    ctx: &str,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for p in paths {
        if p.trim().is_empty() {
            return Err(format!("{ctx} contains an empty export_paths entry"));
        }
        if !seen.insert(p.as_str()) {
            return Err(format!("{ctx} contains duplicate export_paths entry '{p}'"));
        }
    }
    Ok(())
}

fn validate_contract_coverage(
    pkg: &PackageRelease,
    cov: &ContractCoverage,
    pkg_label: &str,
    is_public: bool,
    ev_map: &BTreeMap<&str, &EvidenceRecord>,
) -> Result<(), String> {
    if cov.schema_version != CONTRACT_COVERAGE_SCHEMA {
        return Err(format!(
            "package '{}' contract_coverage.schema_version must be '{}' (got '{}')",
            pkg_label, CONTRACT_COVERAGE_SCHEMA, cov.schema_version
        ));
    }
    if cov.scan_completeness == ScanCompleteness::Complete
        && (cov.counts.unresolved > 0
            || !cov.unknown_exports.is_empty()
            || !cov.incomplete_reasons.is_empty())
    {
        return Err(format!(
            "package '{}' contract_coverage cannot claim scan_completeness='complete' with unresolved={}, unknown_exports={}, incomplete_reasons={}",
            pkg_label,
            cov.counts.unresolved,
            cov.unknown_exports.len(),
            cov.incomplete_reasons.len()
        ));
    }
    let expected_known = cov.scan_completeness == ScanCompleteness::Complete;
    if cov.known_denominators != expected_known {
        return Err(format!(
            "package '{}' contract_coverage.known_denominators ({}) must match scan_completeness=='complete' ({})",
            pkg_label, cov.known_denominators, expected_known
        ));
    }
    if cov.known_empty_api
        && (cov.counts.reachable_canonical_total > 0
            || cov.scan_completeness != ScanCompleteness::Complete)
    {
        return Err(format!(
            "package '{}' contract_coverage.known_empty_api=true invalid when total={} and scan_completeness='{}'",
            pkg_label,
            cov.counts.reachable_canonical_total,
            cov.scan_completeness.as_str()
        ));
    }
    let expected_empty = cov.known_denominators && cov.counts.reachable_canonical_total == 0;
    if cov.known_empty_api != expected_empty {
        return Err(format!(
            "package '{}' contract_coverage.known_empty_api ({}) inconsistent with known_denominators/total ({})",
            pkg_label, cov.known_empty_api, expected_empty
        ));
    }
    let bucket_sum = cov
        .counts
        .ensures_present
        .saturating_add(cov.counts.requires_only)
        .saturating_add(cov.counts.neither)
        .saturating_add(cov.counts.unresolved);
    if bucket_sum != cov.counts.reachable_canonical_total {
        return Err(format!(
            "package '{}' contract_coverage bucket counts sum ({}) != reachable_canonical_total ({})",
            pkg_label, bucket_sum, cov.counts.reachable_canonical_total
        ));
    }
    let mut seen_ids = BTreeSet::new();
    let mut ensures_n = 0u32;
    let mut req_n = 0u32;
    let mut neither_n = 0u32;
    let mut unresolved_n = 0u32;
    for f in &cov.functions {
        if f.canonical_id.trim().is_empty() {
            return Err(format!(
                "package '{}' contract_coverage function has empty canonical_id",
                pkg_label
            ));
        }
        if !seen_ids.insert(f.canonical_id.as_str()) {
            return Err(format!(
                "package '{}' contract_coverage has duplicate canonical_id '{}'",
                pkg_label, f.canonical_id
            ));
        }
        validate_unique_export_paths(
            &f.export_paths,
            &format!(
                "package '{}' contract_coverage function '{}'",
                pkg_label, f.canonical_id
            ),
        )?;
        match f.bucket {
            ContractBucket::EnsuresPresent => {
                if f.ensures_clauses.is_empty() {
                    return Err(format!(
                        "package '{}' contract_coverage function '{}' is bucket 'ensures_present' but has empty ensures_clauses",
                        pkg_label, f.canonical_id
                    ));
                }
                ensures_n += 1;
            }
            ContractBucket::RequiresOnly => {
                if !f.ensures_clauses.is_empty() {
                    return Err(format!(
                        "package '{}' contract_coverage function '{}' is bucket 'requires_only' but has non-empty ensures_clauses",
                        pkg_label, f.canonical_id
                    ));
                }
                if f.requires_clauses.is_empty() {
                    return Err(format!(
                        "package '{}' contract_coverage function '{}' is bucket 'requires_only' but has empty requires_clauses",
                        pkg_label, f.canonical_id
                    ));
                }
                req_n += 1;
            }
            ContractBucket::Neither => {
                if !f.ensures_clauses.is_empty() || !f.requires_clauses.is_empty() {
                    return Err(format!(
                        "package '{}' contract_coverage function '{}' is bucket 'neither' but has non-empty requires/ensures clauses",
                        pkg_label, f.canonical_id
                    ));
                }
                neither_n += 1;
            }
            ContractBucket::Unresolved => {
                unresolved_n += 1;
            }
        }
    }
    if unresolved_n > 0 && cov.scan_completeness == ScanCompleteness::Complete {
        return Err(format!(
            "package '{}' contract_coverage cannot claim scan_completeness='complete' with {} unresolved function(s)",
            pkg_label, unresolved_n
        ));
    }
    if !cov.functions.is_empty() || cov.scan_completeness == ScanCompleteness::Complete {
        if cov.functions.len() as u32 != cov.counts.reachable_canonical_total
            || ensures_n != cov.counts.ensures_present
            || req_n != cov.counts.requires_only
            || neither_n != cov.counts.neither
            || unresolved_n != cov.counts.unresolved
        {
            return Err(format!(
                "package '{}' contract_coverage function list counts do not match declared counts (actual len={}, ensures={}, req={}, neither={}, unresolved={}; declared total={}, ensures={}, req={}, neither={}, unresolved={})",
                pkg_label,
                cov.functions.len(),
                ensures_n,
                req_n,
                neither_n,
                unresolved_n,
                cov.counts.reachable_canonical_total,
                cov.counts.ensures_present,
                cov.counts.requires_only,
                cov.counts.neither,
                cov.counts.unresolved
            ));
        }
    }

    // Validate unique canonical IDs and export paths for traits and types.
    let mut seen_traits = BTreeSet::new();
    for t in &cov.traits {
        if t.canonical_id.trim().is_empty() {
            return Err(format!(
                "package '{}' contract_coverage trait has empty canonical_id",
                pkg_label
            ));
        }
        if !seen_traits.insert(t.canonical_id.as_str()) {
            return Err(format!(
                "package '{}' contract_coverage has duplicate trait canonical_id '{}'",
                pkg_label, t.canonical_id
            ));
        }
        validate_unique_export_paths(
            &t.export_paths,
            &format!(
                "package '{}' contract_coverage trait '{}'",
                pkg_label, t.canonical_id
            ),
        )?;
        let mut seen_methods = BTreeSet::new();
        for mm in &t.methods {
            if mm.canonical_id.trim().is_empty() {
                return Err(format!(
                    "package '{}' contract_coverage trait '{}' has method with empty canonical_id",
                    pkg_label, t.canonical_id
                ));
            }
            if !seen_methods.insert(mm.canonical_id.as_str()) {
                return Err(format!(
                    "package '{}' contract_coverage trait '{}' has duplicate method canonical_id '{}'",
                    pkg_label, t.canonical_id, mm.canonical_id
                ));
            }
            validate_unique_export_paths(
                &mm.export_paths,
                &format!(
                    "package '{}' contract_coverage trait '{}' method '{}'",
                    pkg_label, t.canonical_id, mm.canonical_id
                ),
            )?;
        }
    }
    let mut seen_types = BTreeSet::new();
    for ty in &cov.types {
        if ty.canonical_id.trim().is_empty() {
            return Err(format!(
                "package '{}' contract_coverage type has empty canonical_id",
                pkg_label
            ));
        }
        if !seen_types.insert(ty.canonical_id.as_str()) {
            return Err(format!(
                "package '{}' contract_coverage has duplicate type canonical_id '{}'",
                pkg_label, ty.canonical_id
            ));
        }
        validate_unique_export_paths(
            &ty.export_paths,
            &format!(
                "package '{}' contract_coverage type '{}'",
                pkg_label, ty.canonical_id
            ),
        )?;
    }

    // Validate optional digest fields and canonical inventory_sha256 binding in ALL modes.
    if let Some(ref s) = cov.scanner_source_tree_sha256 {
        if !crate::sha256::is_valid_sha256_hex(s) {
            return Err(format!(
                "package '{}' contract_coverage.scanner_source_tree_sha256 is not a valid SHA-256 hex digest",
                pkg_label
            ));
        }
    }
    if let Some(ref a) = cov.archive_sha256 {
        if !crate::sha256::is_valid_sha256_hex(a) {
            return Err(format!(
                "package '{}' contract_coverage.archive_sha256 is not a valid SHA-256 hex digest",
                pkg_label
            ));
        }
    }
    if let Some(ref declared_inv) = cov.inventory_sha256 {
        if !crate::sha256::is_valid_sha256_hex(declared_inv) {
            return Err(format!(
                "package '{}' contract_coverage.inventory_sha256 is not a valid SHA-256 hex digest",
                pkg_label
            ));
        }
        let actual_inv = compute_contract_coverage_sha256(cov);
        if declared_inv != &actual_inv {
            return Err(format!(
                "package '{}' contract_coverage.inventory_sha256 mismatch: declared '{}', computed '{}'",
                pkg_label, declared_inv, actual_inv
            ));
        }
    }

    if is_public {
        if cov.package != pkg.package_id {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.package '{}' does not match package_id",
                pkg_label, cov.package
            ));
        }
        if cov.release != pkg.version {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.release '{}' does not match version",
                pkg_label, cov.release
            ));
        }
        if !crate::sha256::is_valid_sha256_hex(&cov.source_tree_sha256) {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.source_tree_sha256 is not a valid SHA-256 hex digest",
                pkg_label
            ));
        }
        match pkg.source_pin.tree_sha256.as_deref() {
            Some(pin_sha) if pin_sha == cov.source_tree_sha256 => {}
            _ => {
                return Err(format!(
                    "public-deployed package '{}' contract_coverage.source_tree_sha256 does not match source_pin.tree_sha256",
                    pkg_label
                ));
            }
        }
        match (&pkg.source_pin.contract_lock_sha256, &cov.lock_sha256) {
            (Some(pin_lock), Some(lock_sha)) => {
                if !crate::sha256::is_valid_sha256_hex(lock_sha) {
                    return Err(format!(
                        "public-deployed package '{}' contract_coverage.lock_sha256 is not a valid SHA-256 hex digest",
                        pkg_label
                    ));
                }
                if pin_lock != lock_sha {
                    return Err(format!(
                        "public-deployed package '{}' contract_coverage.lock_sha256 does not match source_pin.contract_lock_sha256",
                        pkg_label
                    ));
                }
            }
            (Some(_), None) => {
                return Err(format!(
                    "public-deployed package '{}' contract_coverage.lock_sha256 must be present when source_pin.contract_lock_sha256 is set",
                    pkg_label
                ));
            }
            (None, Some(lock_sha)) => {
                if !crate::sha256::is_valid_sha256_hex(lock_sha) {
                    return Err(format!(
                        "public-deployed package '{}' contract_coverage.lock_sha256 is not a valid SHA-256 hex digest",
                        pkg_label
                    ));
                }
            }
            (None, None) => {}
        }
        if cov.evidence_identity.trim().is_empty() {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.evidence_identity must be non-empty",
                pkg_label
            ));
        }
        if !pkg
            .evidence_summary
            .evidence_refs
            .iter()
            .any(|r| r == &cov.evidence_identity)
        {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.evidence_identity '{}' is not linked in evidence_summary.evidence_refs",
                pkg_label, cov.evidence_identity
            ));
        }
        let Some(ev_rec) = ev_map.get(cov.evidence_identity.as_str()) else {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.evidence_identity '{}' not found in evidence_records",
                pkg_label, cov.evidence_identity
            ));
        };
        if ev_rec.package_id != pkg.package_id
            || ev_rec.version != pkg.version
            || ev_rec.source_pin_tree_sha256 != cov.source_tree_sha256
        {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.evidence_identity '{}' is bound to different release coordinates",
                pkg_label, cov.evidence_identity
            ));
        }
        if let Some(ref ev_target) = ev_rec.target_triple {
            if ev_target != &cov.target {
                return Err(format!(
                    "public-deployed package '{}' contract_coverage.target '{}' does not match evidence record target '{}'",
                    pkg_label, cov.target, ev_target
                ));
            }
        }
        if let Some(ref ev_impl) = ev_rec.impl_id {
            if ev_impl != &cov.implementation {
                return Err(format!(
                    "public-deployed package '{}' contract_coverage.implementation '{}' does not match evidence record impl_id '{}'",
                    pkg_label, cov.implementation, ev_impl
                ));
            }
        }
        let Some(ref inv_sha) = cov.inventory_sha256 else {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.inventory_sha256 is required",
                pkg_label
            ));
        };
        if ev_rec.digest_sha256 != *inv_sha {
            return Err(format!(
                "public-deployed package '{}' contract_coverage.inventory_sha256 ('{}') does not match evidence record '{}' digest_sha256 ('{}') — stale evidence",
                pkg_label, inv_sha, ev_rec.evidence_id, ev_rec.digest_sha256
            ));
        }
        if let Some(ref cov_arch) = cov.archive_sha256 {
            if let Some(ref pin_arch) = pkg.source_pin.archive_sha256 {
                if cov_arch != pin_arch {
                    return Err(format!(
                        "public-deployed package '{}' contract_coverage.archive_sha256 does not match source_pin.archive_sha256",
                        pkg_label
                    ));
                }
            }
            if ev_rec.archive_sha256 != *cov_arch {
                return Err(format!(
                    "public-deployed package '{}' contract_coverage.archive_sha256 does not match evidence record archive_sha256",
                    pkg_label
                ));
            }
        }
        if let Some(ref cov_rev) = cov.compiler_revision {
            if let Some(ref ev_rev) = ev_rec.impl_revision {
                if cov_rev != ev_rev {
                    return Err(format!(
                        "public-deployed package '{}' contract_coverage.compiler_revision '{}' does not match evidence record impl_revision '{}'",
                        pkg_label, cov_rev, ev_rev
                    ));
                }
            }
        }
        for (field, val) in [
            ("package", cov.package.as_str()),
            ("crate_name", cov.crate_name.as_str()),
            ("release", cov.release.as_str()),
            ("implementation", cov.implementation.as_str()),
            ("target", cov.target.as_str()),
            ("evidence_identity", cov.evidence_identity.as_str()),
        ] {
            check_no_forbidden_public_str(
                &format!("packages.{}.contract_coverage.{}", pkg_label, field),
                val,
            )?;
        }
        if let Some(ref cfg) = cov.config {
            check_no_forbidden_public_str(
                &format!("packages.{}.contract_coverage.config", pkg_label),
                cfg,
            )?;
        }
        if let Some(ref rev) = cov.compiler_revision {
            check_no_forbidden_public_str(
                &format!("packages.{}.contract_coverage.compiler_revision", pkg_label),
                rev,
            )?;
        }
        for s in &cov.incomplete_reasons {
            check_no_forbidden_public_str(
                &format!("packages.{}.contract_coverage.incomplete_reasons", pkg_label),
                s,
            )?;
        }
        for s in &cov.unknown_exports {
            check_no_forbidden_public_str(
                &format!("packages.{}.contract_coverage.unknown_exports", pkg_label),
                s,
            )?;
        }
        for f in &cov.functions {
            let fctx = format!("packages.{}.contract_coverage.functions.{}", pkg_label, f.canonical_id);
            for (field, val) in [
                ("canonical_id", f.canonical_id.as_str()),
                ("file", f.file.as_str()),
                ("signature", f.signature.as_str()),
                ("proof_status", f.proof_status.as_str()),
            ] {
                check_no_forbidden_public_str(&format!("{fctx}.{field}"), val)?;
            }
            if let Some(ref tot) = f.totality {
                check_no_forbidden_public_str(&format!("{fctx}.totality"), tot)?;
            }
            for s in f
                .export_paths
                .iter()
                .chain(f.requires_clauses.iter())
                .chain(f.ensures_clauses.iter())
                .chain(f.type_invariants.iter())
                .chain(f.explicit_trust.iter())
                .chain(f.exclusions.iter())
            {
                check_no_forbidden_public_str(&fctx, s)?;
            }
        }
        for t in &cov.traits {
            let tctx = format!("packages.{}.contract_coverage.traits.{}", pkg_label, t.canonical_id);
            for val in [t.canonical_id.as_str(), t.file.as_str(), t.dialect.as_str()] {
                check_no_forbidden_public_str(&tctx, val)?;
            }
            for s in &t.export_paths {
                check_no_forbidden_public_str(&tctx, s)?;
            }
            for mm in &t.methods {
                let mctx = format!("{tctx}.{}", mm.canonical_id);
                for val in [mm.canonical_id.as_str(), mm.name.as_str(), mm.signature.as_str()] {
                    check_no_forbidden_public_str(&mctx, val)?;
                }
                for s in mm
                    .export_paths
                    .iter()
                    .chain(mm.requires_clauses.iter())
                    .chain(mm.ensures_clauses.iter())
                {
                    check_no_forbidden_public_str(&mctx, s)?;
                }
            }
        }
        for ty in &cov.types {
            let yctx = format!("packages.{}.contract_coverage.types.{}", pkg_label, ty.canonical_id);
            for val in [ty.canonical_id.as_str(), ty.kind.as_str(), ty.file.as_str(), ty.dialect.as_str()] {
                check_no_forbidden_public_str(&yctx, val)?;
            }
            for s in ty.export_paths.iter().chain(ty.ghost_invariants.iter()) {
                check_no_forbidden_public_str(&yctx, s)?;
            }
        }
    }
    Ok(())
}

fn invalid_arg_response(
    snapshot: &CatalogSnapshot,
    op: QueryOperation,
    message: String,
) -> QueryResponse {
    let mut data = JsonValue::obj();
    data.insert("message".into(), JsonValue::from_str(&sanitize_text(&message, 256)));
    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: op,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: false,
        outcome: QueryOutcome::InvalidRequest,
        reason: QueryReason::InvalidArgument,
        synthetic_included: false,
        proof_scope: QueryProofScope::conservative(false),
        next_action: QueryNextAction {
            kind: "fix_query_arguments",
            target: None,
            requires_human: false,
            summary: "Provide valid bounded catalog IDs and enumerated options only.".to_string(),
        },
        data: JsonValue::Obj(data),
    }
}

// ============================================================================
// Input Validation & Redaction Helpers (shared with Track C MCP)
// ============================================================================

const FORBIDDEN_REQUEST_FIELDS: &[&str] = &[
    "manifest_path",
    "path",
    "file",
    "files",
    "dir",
    "url",
    "endpoint",
    "command",
    "cmd",
    "shell",
    "exec",
    "upload",
    "archive",
    "source",
    "credentials",
    "token",
];

/// Validates that an incoming query parameter key is allowed (rejects filesystem paths,
/// URLs, commands, uploads, and any key outside `allowed_keys`).
pub fn validate_query_field_name(key: &str, allowed_keys: &[&str]) -> Result<(), String> {
    let lower = key.to_ascii_lowercase();
    if FORBIDDEN_REQUEST_FIELDS.contains(&lower.as_str()) {
        return Err(format!("forbidden parameter '{}'", sanitize_text(key, 64)));
    }
    if !allowed_keys.contains(&key) {
        return Err(format!("unknown parameter '{}'", sanitize_text(key, 64)));
    }
    Ok(())
}

pub fn validate_query_text(s: &str, field: &str, max_len: usize) -> Result<(), String> {
    if s.len() > max_len {
        return Err(format!("{} exceeds max length {} bytes", field, max_len));
    }
    if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(format!("{} contains control characters", field));
    }
    if s.contains("://") || s.contains("..") {
        return Err(format!("{} must not contain URLs or parent path segments", field));
    }
    Ok(())
}

pub fn validate_catalog_id_syntax(id: &str) -> Result<(), String> {
    validate_query_text(id, "package_id", 128)?;
    if id.is_empty() || id.starts_with('/') || id.contains('\\') {
        return Err("package_id must be a non-empty relative catalog identifier".to_string());
    }
    Ok(())
}

fn sanitize_text(input: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if out.len() + safe.len_utf8() > max_bytes {
            break;
        }
        out.push(safe);
    }
    out
}

// ============================================================================
// Query Specs (7 Shared Deterministic Read-Only Operations)
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub query: Option<String>,
    pub capability: Option<String>,
    pub target_platform: Option<String>,
    pub impl_id: Option<String>,
    pub include_synthetic: bool,
    pub include_unavailable: bool,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectQuery {
    pub package_id: String,
    pub version: Option<String>,
    pub include_synthetic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExampleQuery {
    pub package_id: String,
    pub version: Option<String>,
    pub export: Option<String>,
    pub include_synthetic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceQuery {
    pub package_id: String,
    pub version: Option<String>,
    pub impl_id: Option<String>,
    pub target_platform: Option<String>,
    pub include_synthetic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareEndpoint {
    pub package_id: String,
    pub version: Option<String>,
    pub impl_id: Option<String>,
    pub target_platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareQuery {
    VersionDiff {
        package_id: String,
        from_version: String,
        to_version: String,
        include_synthetic: bool,
    },
    ImplDiff {
        left: CompareEndpoint,
        right: CompareEndpoint,
        include_synthetic: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanQuery {
    pub package_id: String,
    pub version: Option<String>,
    pub target_platform: Option<String>,
    pub impl_id: Option<String>,
    pub include_synthetic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainQuery {
    pub package_id: String,
    pub version: Option<String>,
    pub target_platform: Option<String>,
    pub impl_id: Option<String>,
    pub include_synthetic: bool,
}

fn reject_if_synthetic_impl(
    snapshot: &CatalogSnapshot,
    op: QueryOperation,
    impl_id: &str,
    include_synthetic: bool,
) -> Option<QueryResponse> {
    if !include_synthetic && snapshot.is_synthetic_impl(impl_id) {
        return Some(invalid_arg_response(
            snapshot,
            op,
            "requested implementation is synthetic; pass include_synthetic=true to opt in explicitly".to_string(),
        ));
    }
    None
}

// ============================================================================
// 1. query_search
// ============================================================================

pub fn query_search(snapshot: &CatalogSnapshot, req: &SearchQuery) -> QueryResponse {
    let computed_sha = crate::sha256::sha256_hex(render_snapshot_json(snapshot).as_bytes());
    query_search_with_snapshot_digest(snapshot, &computed_sha, req)
}

pub fn query_search_with_snapshot_digest(
    snapshot: &CatalogSnapshot,
    snapshot_sha256: &str,
    req: &SearchQuery,
) -> QueryResponse {
    if let Some(ref q) = req.query {
        if let Err(e) = validate_query_text(q, "query", MAX_QUERY_TEXT_BYTES) {
            return invalid_arg_response(snapshot, QueryOperation::Search, e);
        }
    }
    if let Some(ref cap) = req.capability {
        if let Err(e) = validate_query_text(cap, "capability", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Search, e);
        }
    }
    if let Some(ref target) = req.target_platform {
        if let Err(e) = validate_query_text(target, "target_platform", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Search, e);
        }
    }
    if let Some(ref impl_id) = req.impl_id {
        if let Err(e) = validate_query_text(impl_id, "impl_id", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Search, e);
        }
    }
    if let Some(ref cursor) = req.cursor {
        if let Err(e) = validate_query_text(cursor, "cursor", MAX_CURSOR_BYTES) {
            return invalid_arg_response(snapshot, QueryOperation::Search, e);
        }
    }

    let limit = req
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);

    let impl_id = req
        .impl_id
        .as_deref()
        .unwrap_or(snapshot.reference_impl_id.as_str());
    let target = req.target_platform.as_deref().unwrap_or("x86_64-linux");
    let query_fp = search_query_fingerprint(req, impl_id, target, limit);
    let offset: usize = match decode_bound_cursor_with_digest(
        req.cursor.as_deref(),
        snapshot_sha256,
        QueryOperation::Search,
        &query_fp,
    ) {
        Ok(n) => n,
        Err(CursorParseError::Stale) => {
            return stale_cursor_response(snapshot, QueryOperation::Search);
        }
        Err(CursorParseError::Malformed) => {
            return invalid_arg_response(
                snapshot,
                QueryOperation::Search,
                "invalid cursor format".to_string(),
            );
        }
    };

    if let Some(resp) = reject_if_synthetic_impl(
        snapshot,
        QueryOperation::Search,
        impl_id,
        req.include_synthetic,
    ) {
        return resp;
    }

    // STRICT: Only packages visible in snapshot.catalog_mode are visible to search.
    // Yanked/Unavailable releases are excluded from default recommendations for new locks
    // unless include_unavailable=true is explicitly requested.
    let mut listed_pkgs: Vec<&PackageRelease> = snapshot
        .packages
        .iter()
        .filter(|p| p.is_visible_in_mode(snapshot.catalog_mode))
        .filter(|p| req.include_synthetic || !p.synthetic)
        .filter(|p| req.include_unavailable || p.availability == ReleaseAvailability::Active)
        .collect();
    // Sort deterministically by (package_id, version).
    listed_pkgs.sort_by(|a, b| (&a.package_id, &a.version).cmp(&(&b.package_id, &b.version)));

    // Handle explicit capability searches with distinct unknown / unsupported / platform_gap semantics.
    if let Some(ref cap) = req.capability {
        if snapshot.find_capability(cap).is_none() {
            let mut data = JsonValue::obj();
            data.insert("capability".into(), JsonValue::from_str(cap));
            data.insert("next_cursor".into(), JsonValue::Null);
            data.insert("platform_gap".into(), JsonValue::Bool(false));
            data.insert("rejected_candidates".into(), JsonValue::Arr(Vec::new()));
            data.insert("results".into(), JsonValue::Arr(Vec::new()));
            data.insert("total_matched".into(), JsonValue::UInt(0));
            return QueryResponse {
                schema: CATALOG_QUERY_SCHEMA,
                kind: CATALOG_QUERY_KIND,
                operation: QueryOperation::Search,
                catalog_schema: snapshot.schema,
                catalog_mode: snapshot.catalog_mode,
                admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
                snapshot_id: snapshot.snapshot_id.clone(),
                ok: false,
                outcome: QueryOutcome::NoMatch,
                reason: QueryReason::UnknownCapability,
                synthetic_included: false,
                proof_scope: QueryProofScope::conservative(false),
                next_action: QueryNextAction {
                    kind: "request_new_capability",
                    target: Some(cap.clone()),
                    requires_human: false,
                    summary: format!(
                        "Capability '{}' is unknown in snapshot '{}'. No package was substituted.",
                        cap, snapshot.snapshot_id
                    ),
                },
                data: JsonValue::Obj(data),
            };
        }

        let mut matched: Vec<&PackageRelease> = Vec::new();
        let mut rejected_unsupported: Vec<JsonValue> = Vec::new();
        let mut gap_candidates: Vec<JsonValue> = Vec::new();

        for pkg in &listed_pkgs {
            if let Some(ref q) = req.query {
                if !matches_query_text(pkg, q) {
                    continue;
                }
            }
            if pkg.capabilities.supported.iter().any(|c| c == cap) {
                if has_build_evidence_for(pkg, impl_id, target) {
                    matched.push(pkg);
                } else {
                    let lookup = lookup_verdict_exact(pkg, impl_id, target, None);
                    let (is_gap, avail_targets) = match lookup {
                        VerdictLookup::Missing {
                            platform_gap,
                            available_targets,
                            ..
                        } => (platform_gap, available_targets),
                        VerdictLookup::Exact(_) => (false, Vec::new()),
                    };
                    let impl_is_synth = snapshot.is_synthetic_impl(impl_id);
                    let mut gm = JsonValue::obj();
                    gm.insert("available_targets".into(), JsonValue::str_array(&avail_targets));
                    gm.insert("impl_id".into(), JsonValue::from_str(impl_id));
                    gm.insert("impl_synthetic".into(), JsonValue::Bool(impl_is_synth));
                    gm.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
                    gm.insert("platform_gap".into(), JsonValue::Bool(is_gap));
                    gm.insert(
                        "reason".into(),
                        JsonValue::from_str(if is_gap {
                            "no evidence for requested target_platform; evidence on other targets is not inherited"
                        } else {
                            "no passing build evidence for requested implementation and target"
                        }),
                    );
                    gm.insert("requested_target".into(), JsonValue::from_str(target));
                    gm.insert("synthetic".into(), JsonValue::Bool(pkg.synthetic || impl_is_synth));
                    gm.insert("version".into(), JsonValue::from_str(&pkg.version));
                    gap_candidates.push(JsonValue::Obj(gm));
                }
            } else if let Some(u) = pkg
                .capabilities
                .unsupported
                .iter()
                .find(|u| u.capability == *cap)
            {
                let mut rm = JsonValue::obj();
                rm.insert("capability".into(), JsonValue::from_str(&u.capability));
                rm.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
                rm.insert("reason".into(), JsonValue::from_str(&u.reason));
                rm.insert("synthetic".into(), JsonValue::Bool(pkg.synthetic));
                rm.insert("version".into(), JsonValue::from_str(&pkg.version));
                rejected_unsupported.push(JsonValue::Obj(rm));
            }
        }

        if !matched.is_empty() {
            return build_search_ok(
                snapshot,
                snapshot_sha256,
                &matched,
                offset,
                limit,
                impl_id,
                target,
                Some(cap),
                &query_fp,
                rejected_unsupported,
            );
        }

        if !gap_candidates.is_empty() {
            let impl_is_synth = snapshot.is_synthetic_impl(impl_id);
            let any_platform_gap = gap_candidates.iter().any(|item| {
                matches!(
                    item,
                    JsonValue::Obj(map) if matches!(map.get("platform_gap"), Some(JsonValue::Bool(true)))
                )
            });
            let any_synthetic = impl_is_synth
                || gap_candidates.iter().chain(rejected_unsupported.iter()).any(|item| {
                    matches!(
                        item,
                        JsonValue::Obj(map) if matches!(map.get("synthetic"), Some(JsonValue::Bool(true)))
                    )
                });
            let mut data = JsonValue::obj();
            data.insert("capability".into(), JsonValue::from_str(cap));
            data.insert("impl_id".into(), JsonValue::from_str(impl_id));
            data.insert("impl_synthetic".into(), JsonValue::Bool(impl_is_synth));
            data.insert("missing_evidence_candidates".into(), JsonValue::Arr(gap_candidates));
            data.insert("next_cursor".into(), JsonValue::Null);
            data.insert("platform_gap".into(), JsonValue::Bool(any_platform_gap));
            data.insert("rejected_candidates".into(), JsonValue::Arr(rejected_unsupported));
            data.insert("results".into(), JsonValue::Arr(Vec::new()));
            data.insert("target_platform".into(), JsonValue::from_str(target));
            data.insert("total_matched".into(), JsonValue::UInt(0));
            return QueryResponse {
                schema: CATALOG_QUERY_SCHEMA,
                kind: CATALOG_QUERY_KIND,
                operation: QueryOperation::Search,
                catalog_schema: snapshot.schema,
                catalog_mode: snapshot.catalog_mode,
                admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
                snapshot_id: snapshot.snapshot_id.clone(),
                ok: false,
                outcome: QueryOutcome::Blocked,
                reason: QueryReason::MissingEvidence,
                synthetic_included: any_synthetic,
                proof_scope: QueryProofScope::conservative(false),
                next_action: QueryNextAction {
                    kind: "collect_target_evidence",
                    target: Some(target.to_string()),
                    requires_human: false,
                    summary: format!(
                        "No evidence exists for '{}' on '{}' with '{}'; verdicts are never inherited across platforms or implementations.",
                        cap, target, impl_id
                    ),
                },
                data: JsonValue::Obj(data),
            };
        }

        let mut data = JsonValue::obj();
        data.insert("capability".into(), JsonValue::from_str(cap));
        data.insert("next_cursor".into(), JsonValue::Null);
        data.insert("platform_gap".into(), JsonValue::Bool(false));
        data.insert("rejected_candidates".into(), JsonValue::Arr(rejected_unsupported));
        data.insert("results".into(), JsonValue::Arr(Vec::new()));
        data.insert("total_matched".into(), JsonValue::UInt(0));
        return QueryResponse {
            schema: CATALOG_QUERY_SCHEMA,
            kind: CATALOG_QUERY_KIND,
            operation: QueryOperation::Search,
            catalog_schema: snapshot.schema,
            catalog_mode: snapshot.catalog_mode,
            admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
            snapshot_id: snapshot.snapshot_id.clone(),
            ok: false,
            outcome: QueryOutcome::NoMatch,
            reason: QueryReason::UnsupportedCapability,
            synthetic_included: false,
            proof_scope: QueryProofScope::conservative(false),
            next_action: QueryNextAction {
                kind: "choose_supported_capability",
                target: Some(cap.clone()),
                requires_human: false,
                summary: format!(
                    "Capability '{}' is known but unsupported by all matching listed packages. No substitution performed.",
                    cap
                ),
            },
            data: JsonValue::Obj(data),
        };
    }

    // Free-text or unfiltered listed-package search.
    let mut matched: Vec<&PackageRelease> = Vec::new();
    for pkg in &listed_pkgs {
        if let Some(ref q) = req.query {
            if !matches_query_text(pkg, q) {
                continue;
            }
        }
        if req.target_platform.is_some() || req.impl_id.is_some() {
            if !has_build_evidence_for(pkg, impl_id, target) {
                continue;
            }
        }
        matched.push(pkg);
    }

    if matched.is_empty() {
        let mut data = JsonValue::obj();
        data.insert("next_cursor".into(), JsonValue::Null);
        data.insert("platform_gap".into(), JsonValue::Bool(false));
        data.insert("rejected_candidates".into(), JsonValue::Arr(Vec::new()));
        data.insert("results".into(), JsonValue::Arr(Vec::new()));
        data.insert("total_matched".into(), JsonValue::UInt(0));
        return QueryResponse {
            schema: CATALOG_QUERY_SCHEMA,
            kind: CATALOG_QUERY_KIND,
            operation: QueryOperation::Search,
            catalog_schema: snapshot.schema,
            catalog_mode: snapshot.catalog_mode,
            admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
            snapshot_id: snapshot.snapshot_id.clone(),
            ok: true,
            outcome: QueryOutcome::NoMatch,
            reason: QueryReason::Ok,
            synthetic_included: false,
            proof_scope: QueryProofScope::conservative(false),
            next_action: QueryNextAction {
                kind: "broaden_search",
                target: None,
                requires_human: false,
                summary: "No listed packages matched the search criteria.".to_string(),
            },
            data: JsonValue::Obj(data),
        };
    }

    build_search_ok(
        snapshot,
        snapshot_sha256,
        &matched,
        offset,
        limit,
        impl_id,
        target,
        None,
        &query_fp,
        Vec::new(),
    )
}

fn search_query_fingerprint(req: &SearchQuery, impl_id: &str, target: &str, limit: usize) -> String {
    format!(
        "q={}|cap={}|impl={}|target={}|synth={}|unavail={}|limit={}",
        req.query
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase(),
        req.capability.as_deref().unwrap_or(""),
        impl_id,
        target,
        req.include_synthetic,
        req.include_unavailable,
        limit,
    )
}

fn matches_query_text(pkg: &PackageRelease, raw_query: &str) -> bool {
    let q = raw_query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    if pkg.package_id.to_ascii_lowercase().contains(&q)
        || pkg.summary.to_ascii_lowercase().contains(&q)
        || pkg
            .capabilities
            .supported
            .iter()
            .any(|c| c.to_ascii_lowercase().contains(&q))
        || pkg
            .public_exports
            .iter()
            .any(|e| e.name.to_ascii_lowercase().contains(&q) || e.crate_name.to_ascii_lowercase().contains(&q))
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn build_search_ok(
    snapshot: &CatalogSnapshot,
    snapshot_sha256: &str,
    matched: &[&PackageRelease],
    offset: usize,
    limit: usize,
    impl_id: &str,
    target: &str,
    capability: Option<&str>,
    query_fp: &str,
    rejected_candidates: Vec<JsonValue>,
) -> QueryResponse {
    let total = matched.len();
    let page: Vec<&PackageRelease> = matched
        .iter()
        .skip(offset)
        .take(limit)
        .copied()
        .collect();
    let next_cursor = if offset + page.len() < total {
        Some(encode_bound_cursor_with_digest(
            snapshot_sha256,
            QueryOperation::Search,
            query_fp,
            offset + page.len(),
        ))
    } else {
        None
    };
    let impl_is_synth = snapshot.is_synthetic_impl(impl_id);
    let rejected_has_synth = rejected_candidates.iter().any(|item| {
        matches!(
            item,
            JsonValue::Obj(map) if matches!(map.get("synthetic"), Some(JsonValue::Bool(true)))
        )
    });
    let synthetic_included = page.iter().any(|p| p.synthetic) || impl_is_synth || rejected_has_synth;
    let results: Vec<JsonValue> = page
        .iter()
        .map(|p| {
            let mut m = JsonValue::obj();
            m.insert("admitted".into(), JsonValue::Bool(p.admitted));
            m.insert(
                "approved_for_use".into(),
                JsonValue::Bool(p.evidence_summary.approved_for_use),
            );
            m.insert(
                "availability".into(),
                JsonValue::from_str(p.availability.as_str()),
            );
            m.insert(
                "availability_reason".into(),
                JsonValue::from_opt_str(&p.availability_reason),
            );
            m.insert(
                "available_for_new_locks".into(),
                JsonValue::Bool(p.available_for_new_locks()),
            );
            m.insert(
                "capabilities".into(),
                JsonValue::str_array(&p.capabilities.supported),
            );
            m.insert(
                "default_export".into(),
                JsonValue::from_opt_str(&p.default_export),
            );
            m.insert("fixture".into(), JsonValue::Bool(p.fixture));
            m.insert(
                "grounded_in_real_inputs".into(),
                JsonValue::Bool(p.grounded_in_real_inputs),
            );
            m.insert(
                "illustrative_review_level".into(),
                p.illustrative_review_level_json(),
            );
            m.insert("impl_id".into(), JsonValue::from_str(impl_id));
            m.insert("impl_synthetic".into(), JsonValue::Bool(impl_is_synth));
            m.insert("listed".into(), JsonValue::Bool(p.listed));
            m.insert(
                "lockfile_sha256".into(),
                JsonValue::from_opt_str(&p.source_pin.lockfile_sha256),
            );
            m.insert("package_id".into(), JsonValue::from_str(&p.package_id));
            m.insert("package_synthetic".into(), JsonValue::Bool(p.synthetic));
            m.insert("review_level".into(), p.review_level_json());
            m.insert("summary".into(), JsonValue::from_str(&p.summary));
            m.insert(
                "synthetic".into(),
                JsonValue::Bool(p.synthetic || impl_is_synth),
            );
            m.insert("target_platform".into(), JsonValue::from_str(target));
            m.insert("version".into(), JsonValue::from_str(&p.version));
            JsonValue::Obj(m)
        })
        .collect();

    let mut data = JsonValue::obj();
    if let Some(cap) = capability {
        data.insert("capability".into(), JsonValue::from_str(cap));
    }
    data.insert("impl_id".into(), JsonValue::from_str(impl_id));
    data.insert("impl_synthetic".into(), JsonValue::Bool(impl_is_synth));
    data.insert("next_cursor".into(), JsonValue::from_opt_str(&next_cursor));
    data.insert("platform_gap".into(), JsonValue::Bool(false));
    data.insert(
        "rejected_candidates".into(),
        JsonValue::Arr(rejected_candidates),
    );
    data.insert("results".into(), JsonValue::Arr(results));
    data.insert("target_platform".into(), JsonValue::from_str(target));
    data.insert("total_matched".into(), JsonValue::UInt(total as u64));

    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Search,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: true,
        outcome: QueryOutcome::Ok,
        reason: QueryReason::Ok,
        synthetic_included,
        proof_scope: QueryProofScope::conservative(false),
        next_action: QueryNextAction {
            kind: "inspect_package",
            target: page.first().map(|p| p.package_id.clone()),
            requires_human: false,
            summary: "Inspect the matched package and review its evidence, limitations, and checked example before use.".to_string(),
        },
        data: JsonValue::Obj(data),
    }
}

// ============================================================================
// 2. query_inspect
// ============================================================================

pub fn query_inspect(snapshot: &CatalogSnapshot, req: &InspectQuery) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::Inspect, e);
    }
    if let Some(ref v) = req.version {
        if let Err(e) = validate_query_text(v, "version", 64) {
            return invalid_arg_response(snapshot, QueryOperation::Inspect, e);
        }
    }
    let Some(pkg) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        req.version.as_deref(),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::Inspect);
    };
    let synthetic_included = pkg.synthetic
        || (req.include_synthetic && pkg.implementations.iter().any(|i| i.synthetic));
    let claims_verified = snapshot.catalog_mode == CatalogMode::PublicDeployed
        && pkg.admitted
        && pkg.review_level == Some(ReviewLevel::Proved);
    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Inspect,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: true,
        outcome: QueryOutcome::Ok,
        reason: QueryReason::Ok,
        synthetic_included,
        proof_scope: QueryProofScope::conservative(claims_verified),
        next_action: QueryNextAction {
            kind: "fetch_example_or_evidence",
            target: Some(pkg.package_id.clone()),
            requires_human: !pkg.evidence_summary.approved_for_use,
            summary: "Review checked examples and evidence closure for the exact release, pin, implementation, and target.".to_string(),
        },
        data: pkg.to_public_inspect_json_filtered(req.include_synthetic),
    }
}

// ============================================================================
// 3. query_example
// ============================================================================

pub fn query_example(snapshot: &CatalogSnapshot, req: &ExampleQuery) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::Example, e);
    }
    if let Some(ref v) = req.version {
        if let Err(e) = validate_query_text(v, "version", 64) {
            return invalid_arg_response(snapshot, QueryOperation::Example, e);
        }
    }
    if let Some(ref exp) = req.export {
        if let Err(e) = validate_query_text(exp, "export", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Example, e);
        }
    }
    let Some(pkg) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        req.version.as_deref(),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::Example);
    };

    if let Some(ref export_name) = req.export {
        if pkg.is_private_helper(export_name) {
            let mut data = JsonValue::obj();
            data.insert("export".into(), JsonValue::from_str(export_name));
            data.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
            data.insert(
                "public_exports".into(),
                JsonValue::str_array(
                    &pkg.public_exports
                        .iter()
                        .map(|e| e.name.clone())
                        .collect::<Vec<_>>(),
                ),
            );
            data.insert("synthetic".into(), JsonValue::Bool(pkg.synthetic));
            data.insert("version".into(), JsonValue::from_str(&pkg.version));
            return QueryResponse {
                schema: CATALOG_QUERY_SCHEMA,
                kind: CATALOG_QUERY_KIND,
                operation: QueryOperation::Example,
                catalog_schema: snapshot.schema,
                catalog_mode: snapshot.catalog_mode,
                admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
                snapshot_id: snapshot.snapshot_id.clone(),
                ok: false,
                outcome: QueryOutcome::Blocked,
                reason: QueryReason::PrivateExport,
                synthetic_included: pkg.synthetic,
                proof_scope: QueryProofScope::conservative(false),
                next_action: QueryNextAction {
                    kind: "use_public_export",
                    target: Some(match pkg.default_export.as_deref() {
                        Some(def) => format!("{}#{}", pkg.package_id, def),
                        None => pkg.package_id.clone(),
                    }),
                    requires_human: false,
                    summary: format!(
                        "Export '{}' is a private helper inside '{}' and cannot be imported or fetched as a public example.",
                        export_name, pkg.package_id
                    ),
                },
                data: JsonValue::Obj(data),
            };
        }
    }

    let visible_examples: Vec<&CheckedExample> = pkg
        .examples
        .iter()
        .filter(|e| req.include_synthetic || (!e.synthetic && !snapshot.is_synthetic_impl(&e.impl_id)))
        .collect();
    let example = match req.export.as_deref() {
        Some(exp) => {
            let mapped = pkg
                .public_exports
                .iter()
                .find(|pe| pe.crate_name == exp)
                .map(|pe| pe.name.as_str());
            visible_examples.iter().copied().find(|e| {
                e.export == exp
                    || e.example_id == exp
                    || mapped.is_some_and(|m| e.export == m)
                    || (pkg.default_export.as_deref() == Some(exp) && visible_examples.len() == 1)
            })
        }
        None => visible_examples.first().copied(),
    };

    let Some(ex) = example else {
        let mut data = JsonValue::obj();
        data.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
        data.insert("synthetic".into(), JsonValue::Bool(pkg.synthetic));
        data.insert("version".into(), JsonValue::from_str(&pkg.version));
        return QueryResponse {
            schema: CATALOG_QUERY_SCHEMA,
            kind: CATALOG_QUERY_KIND,
            operation: QueryOperation::Example,
            catalog_schema: snapshot.schema,
            catalog_mode: snapshot.catalog_mode,
            admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
            snapshot_id: snapshot.snapshot_id.clone(),
            ok: false,
            outcome: QueryOutcome::Blocked,
            reason: QueryReason::MissingEvidence,
            synthetic_included: pkg.synthetic,
            proof_scope: QueryProofScope::conservative(false),
            next_action: QueryNextAction {
                kind: "add_checked_example",
                target: Some(pkg.package_id.clone()),
                requires_human: false,
                summary: "No runnable checked example is recorded for this release/export."
                    .to_string(),
            },
            data: JsonValue::Obj(data),
        };
    };

    let synthetic_included =
        pkg.synthetic || ex.synthetic || snapshot.is_synthetic_impl(&ex.impl_id);
    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Example,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: true,
        outcome: QueryOutcome::Ok,
        reason: QueryReason::Ok,
        synthetic_included,
        proof_scope: QueryProofScope::conservative(false),
        next_action: QueryNextAction {
            kind: "run_in_clean_consumer",
            target: Some(ex.example_id.clone()),
            requires_human: false,
            summary: "Verify expected output bytes and SHA-256 in a clean consumer; smoke runs do not imply proof.".to_string(),
        },
        data: ex.to_json(),
    }
}

// ============================================================================
// 4. query_evidence
// ============================================================================

pub fn query_evidence(snapshot: &CatalogSnapshot, req: &EvidenceQuery) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::Evidence, e);
    }
    if let Some(ref v) = req.version {
        if let Err(e) = validate_query_text(v, "version", 64) {
            return invalid_arg_response(snapshot, QueryOperation::Evidence, e);
        }
    }
    if let Some(ref impl_id) = req.impl_id {
        if let Err(e) = validate_query_text(impl_id, "impl_id", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Evidence, e);
        }
    }
    if let Some(ref target) = req.target_platform {
        if let Err(e) = validate_query_text(target, "target_platform", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Evidence, e);
        }
    }

    let impl_id = req
        .impl_id
        .as_deref()
        .unwrap_or(snapshot.reference_impl_id.as_str());
    if let Some(resp) = reject_if_synthetic_impl(
        snapshot,
        QueryOperation::Evidence,
        impl_id,
        req.include_synthetic,
    ) {
        return resp;
    }

    let Some(pkg) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        req.version.as_deref(),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::Evidence);
    };

    let impl_defaulted = req.impl_id.is_none();
    let target = req.target_platform.as_deref().unwrap_or("x86_64-linux");
    let imp_meta = snapshot.find_implementation(impl_id);

    let lookup = lookup_verdict_exact(pkg, impl_id, target, imp_meta);
    let (verdicts_json, missing_evidence, platform_gap, checker_id_opt, impl_synthetic, available_targets, verdict_notes_json) =
        match &lookup {
            VerdictLookup::Exact(rec) if req.include_synthetic || !rec.synthetic => {
                let mut notes = JsonValue::obj();
                for (k, v) in &rec.verdict_notes {
                    notes.insert(k.clone(), JsonValue::from_str(v));
                }
                (
                    rec.verdicts.to_json(),
                    false,
                    false,
                    rec.checker_id.clone(),
                    rec.synthetic,
                    vec![rec.target_triple.clone()],
                    JsonValue::Obj(notes),
                )
            }
            VerdictLookup::Exact(_) => (
                VerdictSet::all_untested().to_json(),
                true,
                false,
                None,
                false,
                Vec::new(),
                JsonValue::Obj(JsonValue::obj()),
            ),
            VerdictLookup::Missing {
                platform_gap,
                available_targets,
                synthesized_verdicts,
                ..
            } => (
                synthesized_verdicts.to_json(),
                true,
                *platform_gap,
                imp_meta.and_then(|i| i.checker_id.clone()),
                imp_meta.map(|i| i.synthetic).unwrap_or(false),
                available_targets.clone(),
                JsonValue::Obj(JsonValue::obj()),
            ),
        };

    let claims_verified = snapshot.catalog_mode == CatalogMode::PublicDeployed
        && pkg.admitted
        && !missing_evidence
        && matches!(
            &lookup,
            VerdictLookup::Exact(rec)
                if rec.checker_id.is_some()
                    && rec.verdicts.contract_check == VerdictState::Pass
                    && rec.verdicts.artifact_recheck == VerdictState::Pass
        );

    let mut closure = Vec::new();
    for exp in &pkg.public_exports {
        let mut em = JsonValue::obj();
        em.insert("crate_name".into(), JsonValue::from_str(&exp.crate_name));
        em.insert("export".into(), JsonValue::from_str("public"));
        em.insert("name".into(), JsonValue::from_str(&exp.name));
        em.insert(
            "public_contract_digest".into(),
            JsonValue::from_opt_str(&exp.public_contract_digest),
        );
        em.insert("source_root".into(), JsonValue::from_str(&exp.source_root));
        closure.push(JsonValue::Obj(em));
    }
    let expose_helper_identities = snapshot.catalog_mode == CatalogMode::FixtureDemo;
    if expose_helper_identities {
        for helper in &pkg.private_helpers {
            closure.push(helper.to_evidence_json());
        }
    }

    let mut data = JsonValue::obj();
    data.insert("admitted".into(), JsonValue::Bool(pkg.admitted));
    data.insert(
        "assumptions_remaining".into(),
        JsonValue::str_array(&pkg.evidence_summary.assumptions_remaining),
    );
    data.insert(
        "availability".into(),
        JsonValue::from_str(pkg.availability.as_str()),
    );
    data.insert(
        "availability_reason".into(),
        JsonValue::from_opt_str(&pkg.availability_reason),
    );
    data.insert(
        "available_for_new_locks".into(),
        JsonValue::Bool(pkg.available_for_new_locks()),
    );
    data.insert(
        "available_targets_for_impl".into(),
        JsonValue::str_array(&available_targets),
    );
    data.insert(
        "axiom_inventory".into(),
        pkg.attributes.axiom_inventory.to_json(),
    );
    data.insert(
        "checker_id".into(),
        JsonValue::from_opt_str(&checker_id_opt),
    );
    data.insert(
        "closure_sha256".into(),
        JsonValue::from_opt_str(&pkg.source_pin.closure_sha256),
    );
    data.insert("evidence_closure".into(), JsonValue::Arr(closure));
    data.insert(
        "evidence_refs".into(),
        JsonValue::str_array(&pkg.evidence_summary.evidence_refs),
    );
    data.insert("fixture".into(), JsonValue::Bool(pkg.fixture));
    data.insert(
        "grounded_in_real_inputs".into(),
        JsonValue::Bool(pkg.grounded_in_real_inputs),
    );
    data.insert(
        "illustrative_review_level".into(),
        pkg.illustrative_review_level_json(),
    );
    data.insert("impl_id".into(), JsonValue::from_str(impl_id));
    data.insert("impl_id_defaulted".into(), JsonValue::Bool(impl_defaulted));
    data.insert("inherited_from".into(), JsonValue::Null);
    data.insert(
        "missing_checker".into(),
        JsonValue::Bool(checker_id_opt.is_none()),
    );
    data.insert("missing_evidence".into(), JsonValue::Bool(missing_evidence));
    data.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
    data.insert("platform_gap".into(), JsonValue::Bool(platform_gap));
    data.insert(
        "platforms_tested".into(),
        JsonValue::str_array(&pkg.evidence_summary.platforms_tested),
    );
    data.insert(
        "private_helper_closure".into(),
        if expose_helper_identities {
            JsonValue::Arr(
                pkg.private_helpers
                    .iter()
                    .map(|h| h.to_evidence_json())
                    .collect(),
            )
        } else {
            JsonValue::Arr(Vec::new())
        },
    );
    data.insert(
        "private_helper_count".into(),
        JsonValue::UInt(pkg.effective_private_helper_count() as u64),
    );
    data.insert(
        "private_helper_digest".into(),
        JsonValue::from_opt_str(&pkg.effective_private_helper_digest()),
    );
    data.insert(
        "proved_claims".into(),
        JsonValue::str_array(&pkg.evidence_summary.proved_claims),
    );
    data.insert("review_level".into(), pkg.review_level_json());
    data.insert("synthetic".into(), JsonValue::Bool(pkg.synthetic || impl_synthetic));
    data.insert("target_platform".into(), JsonValue::from_str(target));
    data.insert("verdict_notes".into(), verdict_notes_json);
    data.insert("verdicts".into(), verdicts_json);
    data.insert("version".into(), JsonValue::from_str(&pkg.version));

    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Evidence,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: true,
        outcome: QueryOutcome::Ok,
        reason: QueryReason::Ok,
        synthetic_included: pkg.synthetic || impl_synthetic,
        proof_scope: QueryProofScope::conservative(claims_verified),
        next_action: if missing_evidence {
            QueryNextAction {
                kind: "collect_target_evidence",
                target: Some(format!("{}@{}", pkg.package_id, target)),
                requires_human: false,
                summary: "No exact verdict exists for this implementation and target; verdicts are never inherited.".to_string(),
            }
        } else if checker_id_opt.is_none() {
            QueryNextAction {
                kind: "review_missing_checker",
                target: Some(impl_id.to_string()),
                requires_human: true,
                summary: "Implementation has no proof checker (checker_id=null); contract_check cannot pass or justify Proved.".to_string(),
            }
        } else {
            QueryNextAction {
                kind: "inspect_assumptions",
                target: Some(pkg.package_id.clone()),
                requires_human: !pkg.evidence_summary.approved_for_use,
                summary: "Review proved claims, remaining assumptions, axiom scope, and private helper closure.".to_string(),
            }
        },
        data: JsonValue::Obj(data),
    }
}

// ============================================================================
// 5. query_compare
// ============================================================================

pub fn query_compare(snapshot: &CatalogSnapshot, req: &CompareQuery) -> QueryResponse {
    match req {
        CompareQuery::VersionDiff {
            package_id,
            from_version,
            to_version,
            include_synthetic,
        } => {
            if let Err(e) = validate_catalog_id_syntax(package_id) {
                return invalid_arg_response(snapshot, QueryOperation::Compare, e);
            }
            if let Err(e) = validate_query_text(from_version, "from_version", 64) {
                return invalid_arg_response(snapshot, QueryOperation::Compare, e);
            }
            if let Err(e) = validate_query_text(to_version, "to_version", 64) {
                return invalid_arg_response(snapshot, QueryOperation::Compare, e);
            }
            let Some(from_pkg) = snapshot.find_listed_release_with_synthetic(
                package_id,
                Some(from_version),
                *include_synthetic,
            ) else {
                return not_found_response(snapshot, QueryOperation::Compare);
            };
            let Some(to_pkg) = snapshot.find_listed_release_with_synthetic(
                package_id,
                Some(to_version),
                *include_synthetic,
            ) else {
                return not_found_response(snapshot, QueryOperation::Compare);
            };

            let archive_changed = from_pkg.source_pin.archive_sha256 != to_pkg.source_pin.archive_sha256;
            let closure_changed = from_pkg.source_pin.closure_sha256 != to_pkg.source_pin.closure_sha256;
            let private_helper_digest_changed = from_pkg.effective_private_helper_digest()
                != to_pkg.effective_private_helper_digest();
            let contract_lock_changed = from_pkg.source_pin.contract_lock_sha256
                != to_pkg.source_pin.contract_lock_sha256;
            let public_exports_changed = from_pkg.public_exports != to_pkg.public_exports;
            let license_changed = from_pkg.license != to_pkg.license;
            let native_deps_changed =
                from_pkg.attributes.native_deps != to_pkg.attributes.native_deps;
            let axioms_changed =
                from_pkg.attributes.axiom_inventory != to_pkg.attributes.axiom_inventory;
            let review_level_changed = from_pkg.review_level != to_pkg.review_level;

            let from_helpers: BTreeMap<&str, &str> = from_pkg
                .private_helpers
                .iter()
                .map(|h| (h.name.as_str(), h.content_sha256.as_str()))
                .collect();
            let to_helpers: BTreeMap<&str, &str> = to_pkg
                .private_helpers
                .iter()
                .map(|h| (h.name.as_str(), h.content_sha256.as_str()))
                .collect();
            let mut changed_helpers = Vec::new();
            let all_helper_names: BTreeSet<&str> = from_helpers
                .keys()
                .chain(to_helpers.keys())
                .copied()
                .collect();
            for name in all_helper_names {
                if from_helpers.get(name) != to_helpers.get(name) {
                    changed_helpers.push(name.to_string());
                }
            }

            let helper_only_invalidation = (!changed_helpers.is_empty()
                || private_helper_digest_changed)
                && !public_exports_changed
                && !contract_lock_changed;
            let reverification_required = archive_changed
                || closure_changed
                || private_helper_digest_changed
                || contract_lock_changed
                || public_exports_changed
                || !changed_helpers.is_empty()
                || native_deps_changed
                || axioms_changed;

            let mut affected_public_exports = BTreeSet::new();
            for h in &to_pkg.private_helpers {
                if changed_helpers.iter().any(|c| c == &h.name) {
                    for u in &h.used_by {
                        affected_public_exports.insert(u.clone());
                    }
                }
            }
            let affected_exports_vec: Vec<String> = affected_public_exports.into_iter().collect();

            let mut data = JsonValue::obj();
            data.insert(
                "affected_public_exports".into(),
                JsonValue::str_array(&affected_exports_vec),
            );
            data.insert("archive_changed".into(), JsonValue::Bool(archive_changed));
            data.insert("axioms_changed".into(), JsonValue::Bool(axioms_changed));
            data.insert(
                "changed_private_helpers".into(),
                JsonValue::str_array(&changed_helpers),
            );
            data.insert("closure_changed".into(), JsonValue::Bool(closure_changed));
            data.insert(
                "contract_lock_changed".into(),
                JsonValue::Bool(contract_lock_changed),
            );
            data.insert(
                "private_helper_digest_changed".into(),
                JsonValue::Bool(private_helper_digest_changed),
            );
            data.insert(
                "from_archive_sha256".into(),
                JsonValue::from_opt_str(&from_pkg.source_pin.archive_sha256),
            );
            data.insert(
                "from_contract_lock_sha256".into(),
                JsonValue::from_opt_str(&from_pkg.source_pin.contract_lock_sha256),
            );
            data.insert(
                "from_illustrative_review_level".into(),
                from_pkg.illustrative_review_level_json(),
            );
            data.insert("from_review_level".into(), from_pkg.review_level_json());
            data.insert("from_version".into(), JsonValue::from_str(from_version));
            data.insert(
                "helper_only_invalidation".into(),
                JsonValue::Bool(helper_only_invalidation),
            );
            data.insert("license_changed".into(), JsonValue::Bool(license_changed));
            data.insert("mode".into(), JsonValue::from_str("version_diff"));
            data.insert(
                "native_deps_changed".into(),
                JsonValue::Bool(native_deps_changed),
            );
            data.insert("package_id".into(), JsonValue::from_str(package_id));
            data.insert(
                "public_exports_changed".into(),
                JsonValue::Bool(public_exports_changed),
            );
            data.insert(
                "synthetic".into(),
                JsonValue::Bool(from_pkg.synthetic || to_pkg.synthetic),
            );
            data.insert(
                "reverification_required".into(),
                JsonValue::Bool(reverification_required),
            );
            data.insert(
                "review_level_changed".into(),
                JsonValue::Bool(review_level_changed),
            );
            data.insert(
                "to_archive_sha256".into(),
                JsonValue::from_opt_str(&to_pkg.source_pin.archive_sha256),
            );
            data.insert(
                "to_contract_lock_sha256".into(),
                JsonValue::from_opt_str(&to_pkg.source_pin.contract_lock_sha256),
            );
            data.insert(
                "to_illustrative_review_level".into(),
                to_pkg.illustrative_review_level_json(),
            );
            data.insert("to_review_level".into(), to_pkg.review_level_json());
            data.insert("to_version".into(), JsonValue::from_str(to_version));

            QueryResponse {
                schema: CATALOG_QUERY_SCHEMA,
                kind: CATALOG_QUERY_KIND,
                operation: QueryOperation::Compare,
                catalog_schema: snapshot.schema,
                catalog_mode: snapshot.catalog_mode,
                admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
                snapshot_id: snapshot.snapshot_id.clone(),
                ok: true,
                outcome: QueryOutcome::Ok,
                reason: QueryReason::Ok,
                synthetic_included: from_pkg.synthetic || to_pkg.synthetic,
                proof_scope: QueryProofScope::conservative(false),
                next_action: QueryNextAction {
                    kind: if reverification_required {
                        "reverify_changed_release"
                    } else {
                        "no_change_detected"
                    },
                    target: Some(format!("{}@{}", package_id, to_version)),
                    requires_human: reverification_required,
                    summary: if helper_only_invalidation {
                        "Private helper changed while public contract stayed identical; dependent public exports must be re-verified.".to_string()
                    } else if reverification_required {
                        "Inputs changed between releases; prior evidence cannot be reused without re-verification.".to_string()
                    } else {
                        "No digest or attribute differences detected between releases.".to_string()
                    },
                },
                data: JsonValue::Obj(data),
            }
        }
        CompareQuery::ImplDiff {
            left,
            right,
            include_synthetic,
        } => {
            if let Err(e) = validate_catalog_id_syntax(&left.package_id) {
                return invalid_arg_response(snapshot, QueryOperation::Compare, e);
            }
            if let Err(e) = validate_catalog_id_syntax(&right.package_id) {
                return invalid_arg_response(snapshot, QueryOperation::Compare, e);
            }
            for (field, val) in [
                ("left.version", left.version.as_deref()),
                ("left.impl_id", left.impl_id.as_deref()),
                ("left.target_platform", left.target_platform.as_deref()),
                ("right.version", right.version.as_deref()),
                ("right.impl_id", right.impl_id.as_deref()),
                ("right.target_platform", right.target_platform.as_deref()),
            ] {
                if let Some(v) = val {
                    if let Err(e) = validate_query_text(v, field, 128) {
                        return invalid_arg_response(snapshot, QueryOperation::Compare, e);
                    }
                }
            }
            let left_impl = left
                .impl_id
                .as_deref()
                .unwrap_or(snapshot.reference_impl_id.as_str());
            let right_impl = right
                .impl_id
                .as_deref()
                .unwrap_or(snapshot.reference_impl_id.as_str());
            if let Some(resp) = reject_if_synthetic_impl(
                snapshot,
                QueryOperation::Compare,
                left_impl,
                *include_synthetic,
            ) {
                return resp;
            }
            if let Some(resp) = reject_if_synthetic_impl(
                snapshot,
                QueryOperation::Compare,
                right_impl,
                *include_synthetic,
            ) {
                return resp;
            }
            let Some(left_pkg) = snapshot.find_listed_release_with_synthetic(
                &left.package_id,
                left.version.as_deref(),
                *include_synthetic,
            ) else {
                return not_found_response(snapshot, QueryOperation::Compare);
            };
            let Some(right_pkg) = snapshot.find_listed_release_with_synthetic(
                &right.package_id,
                right.version.as_deref(),
                *include_synthetic,
            ) else {
                return not_found_response(snapshot, QueryOperation::Compare);
            };

            let left_target = left.target_platform.as_deref().unwrap_or("x86_64-linux");
            let right_target = right.target_platform.as_deref().unwrap_or("x86_64-linux");

            let left_meta = snapshot.find_implementation(left_impl);
            let right_meta = snapshot.find_implementation(right_impl);

            let left_lookup = lookup_verdict_exact(left_pkg, left_impl, left_target, left_meta);
            let right_lookup =
                lookup_verdict_exact(right_pkg, right_impl, right_target, right_meta);

            let lv = match left_lookup {
                VerdictLookup::Exact(r) => r.verdicts,
                VerdictLookup::Missing {
                    synthesized_verdicts,
                    ..
                } => synthesized_verdicts,
            };
            let rv = match right_lookup {
                VerdictLookup::Exact(r) => r.verdicts,
                VerdictLookup::Missing {
                    synthesized_verdicts,
                    ..
                } => synthesized_verdicts,
            };

            let mut verdict_diffs = JsonValue::obj();
            for (axis, a, b) in [
                ("artifact_recheck", lv.artifact_recheck, rv.artifact_recheck),
                (
                    "behavioral_parity",
                    lv.behavioral_parity,
                    rv.behavioral_parity,
                ),
                ("contract_check", lv.contract_check, rv.contract_check),
                ("parse_build", lv.parse_build, rv.parse_build),
                ("run", lv.run, rv.run),
            ] {
                let mut dm = JsonValue::obj();
                dm.insert("changed".into(), JsonValue::Bool(a != b));
                dm.insert("left".into(), JsonValue::from_str(a.as_str()));
                dm.insert("right".into(), JsonValue::from_str(b.as_str()));
                verdict_diffs.insert(axis.into(), JsonValue::Obj(dm));
            }

            let left_checker = left_meta.and_then(|i| i.checker_id.clone());
            let right_checker = right_meta.and_then(|i| i.checker_id.clone());
            let left_backend = left_meta.map(|i| i.backend.clone());
            let right_backend = right_meta.map(|i| i.backend.clone());
            let left_synth = left_pkg.synthetic || left_meta.map(|i| i.synthetic).unwrap_or(false);
            let right_synth =
                right_pkg.synthetic || right_meta.map(|i| i.synthetic).unwrap_or(false);
            let synthetic_included = left_synth || right_synth;

            let mut lm = JsonValue::obj();
            lm.insert("backend".into(), JsonValue::from_opt_str(&left_backend));
            lm.insert("checker_id".into(), JsonValue::from_opt_str(&left_checker));
            lm.insert("impl_id".into(), JsonValue::from_str(left_impl));
            lm.insert("package_id".into(), JsonValue::from_str(&left_pkg.package_id));
            lm.insert("synthetic".into(), JsonValue::Bool(left_synth));
            lm.insert("target_platform".into(), JsonValue::from_str(left_target));
            lm.insert("verdicts".into(), lv.to_json());
            lm.insert("version".into(), JsonValue::from_str(&left_pkg.version));

            let mut rm = JsonValue::obj();
            rm.insert("backend".into(), JsonValue::from_opt_str(&right_backend));
            rm.insert("checker_id".into(), JsonValue::from_opt_str(&right_checker));
            rm.insert("impl_id".into(), JsonValue::from_str(right_impl));
            rm.insert(
                "package_id".into(),
                JsonValue::from_str(&right_pkg.package_id),
            );
            rm.insert("synthetic".into(), JsonValue::Bool(right_synth));
            rm.insert("target_platform".into(), JsonValue::from_str(right_target));
            rm.insert("verdicts".into(), rv.to_json());
            rm.insert("version".into(), JsonValue::from_str(&right_pkg.version));

            let mut data = JsonValue::obj();
            data.insert(
                "behavioral_divergence".into(),
                JsonValue::Bool(
                    lv.behavioral_parity == VerdictState::Fail
                        || rv.behavioral_parity == VerdictState::Fail,
                ),
            );
            data.insert("left".into(), JsonValue::Obj(lm));
            data.insert(
                "missing_checker_right".into(),
                JsonValue::Bool(right_checker.is_none()),
            );
            data.insert("mode".into(), JsonValue::from_str("impl_diff"));
            data.insert("right".into(), JsonValue::Obj(rm));
            data.insert("verdict_diffs".into(), JsonValue::Obj(verdict_diffs));

            QueryResponse {
                schema: CATALOG_QUERY_SCHEMA,
                kind: CATALOG_QUERY_KIND,
                operation: QueryOperation::Compare,
                catalog_schema: snapshot.schema,
                catalog_mode: snapshot.catalog_mode,
                admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
                snapshot_id: snapshot.snapshot_id.clone(),
                ok: true,
                outcome: QueryOutcome::Ok,
                reason: QueryReason::Ok,
                synthetic_included,
                proof_scope: QueryProofScope::conservative(false),
                next_action: QueryNextAction {
                    kind: "review_implementation_diff",
                    target: Some(right_impl.to_string()),
                    requires_human: lv != rv || left_checker != right_checker,
                    summary: "Verdicts are never inherited across implementations or targets; review each axis independently.".to_string(),
                },
                data: JsonValue::Obj(data),
            }
        }
    }
}

// ============================================================================
// Shared Dependency Graph Blocker Discovery (used by plan & explain)
// ============================================================================

struct TransitiveBlocker {
    reason: QueryReason,
    shortest_path: Vec<String>,
    summary: String,
    requires_human: bool,
    target: String,
}

/// Finds the shortest deterministic path to any unlisted candidate dependency under strict mode
/// (`allow_candidates = false`). Returns minimal public blocker text without leaking private recipes.
fn find_strict_dependency_blockers(
    snapshot: &CatalogSnapshot,
    root: &PackageRelease,
) -> (Vec<String>, Vec<TransitiveBlocker>) {
    let mut build_order = Vec::new();
    let mut visited = BTreeSet::new();
    let mut blockers = Vec::new();
    let mut queue: VecDeque<Vec<String>> = VecDeque::new();

    queue.push_back(vec![root.package_id.clone()]);
    visited.insert(root.package_id.clone());

    while let Some(path) = queue.pop_front() {
        let cur_id = path.last().unwrap().clone();
        let Some(pkg) = snapshot.find_release_internal(&cur_id, None) else {
            continue;
        };
        if !pkg.is_visible_in_mode(snapshot.catalog_mode) && cur_id != root.package_id {
            blockers.push(TransitiveBlocker {
                reason: QueryReason::HumanReviewRequired,
                shortest_path: path.clone(),
                summary: format!(
                    "{} (candidate-unreviewed, held for human review)",
                    pkg.package_id
                ),
                requires_human: true,
                target: pkg.package_id.clone(),
            });
            continue;
        }
        build_order.push(cur_id.clone());
        let mut deps: Vec<&DependencyEdge> = pkg.dependencies.iter().collect();
        deps.sort_by(|a, b| a.package_id.cmp(&b.package_id));
        for dep in deps {
            if visited.insert(dep.package_id.clone()) {
                let mut next_path = path.clone();
                next_path.push(dep.package_id.clone());
                queue.push_back(next_path);
            }
        }
    }

    build_order.reverse();
    (build_order, blockers)
}

// ============================================================================
// 6. query_plan
// ============================================================================

pub fn query_plan(snapshot: &CatalogSnapshot, req: &PlanQuery) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::Plan, e);
    }
    if let Some(ref v) = req.version {
        if let Err(e) = validate_query_text(v, "version", 64) {
            return invalid_arg_response(snapshot, QueryOperation::Plan, e);
        }
    }
    if let Some(ref t) = req.target_platform {
        if let Err(e) = validate_query_text(t, "target_platform", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Plan, e);
        }
    }
    if let Some(ref i) = req.impl_id {
        if let Err(e) = validate_query_text(i, "impl_id", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Plan, e);
        }
    }

    let impl_id = req
        .impl_id
        .as_deref()
        .unwrap_or(snapshot.reference_impl_id.as_str());
    if let Some(resp) = reject_if_synthetic_impl(
        snapshot,
        QueryOperation::Plan,
        impl_id,
        req.include_synthetic,
    ) {
        return resp;
    }

    let Some(root) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        req.version.as_deref(),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::Plan);
    };

    let target = req.target_platform.as_deref().unwrap_or("x86_64-linux");
    let imp_meta = snapshot.find_implementation(impl_id);
    let lookup = lookup_verdict_exact(root, impl_id, target, imp_meta);

    let (build_order, dep_blockers) = find_strict_dependency_blockers(snapshot, root);
    let mut blocker_values: Vec<JsonValue> = dep_blockers
        .iter()
        .map(|b| {
            let mut bm = JsonValue::obj();
            bm.insert("reason".into(), JsonValue::from_str(b.reason.as_str()));
            bm.insert("requires_human".into(), JsonValue::Bool(b.requires_human));
            bm.insert("shortest_path".into(), JsonValue::str_array(&b.shortest_path));
            bm.insert("summary".into(), JsonValue::from_str(&b.summary));
            bm.insert("target".into(), JsonValue::from_str(&b.target));
            JsonValue::Obj(bm)
        })
        .collect();

    let (verdicts_summary, platform_gap, missing_evidence) = match lookup {
        VerdictLookup::Exact(rec) => (rec.verdicts.to_json(), false, false),
        VerdictLookup::Missing {
            platform_gap,
            synthesized_verdicts,
            ..
        } => {
            let mut bm = JsonValue::obj();
            bm.insert("reason".into(), JsonValue::from_str(QueryReason::MissingEvidence.as_str()));
            bm.insert("requires_human".into(), JsonValue::Bool(false));
            bm.insert(
                "shortest_path".into(),
                JsonValue::str_array(&[root.package_id.clone()]),
            );
            bm.insert(
                "summary".into(),
                JsonValue::from_str(&format!(
                    "no verdict for '{}' on '{}' with '{}'",
                    root.package_id, target, impl_id
                )),
            );
            bm.insert("target".into(), JsonValue::from_str(target));
            blocker_values.push(JsonValue::Obj(bm));
            (synthesized_verdicts.to_json(), platform_gap, true)
        }
    };

    let (outcome, reason, ok, shortest_path, next_action) = if root.availability != ReleaseAvailability::Active {
        let mut bm = JsonValue::obj();
        bm.insert(
            "reason".into(),
            JsonValue::from_str(QueryReason::ReleaseUnavailable.as_str()),
        );
        bm.insert("requires_human".into(), JsonValue::Bool(false));
        bm.insert(
            "shortest_path".into(),
            JsonValue::str_array(&[root.package_id.clone()]),
        );
        bm.insert(
            "summary".into(),
            JsonValue::from_str(&format!(
                "release '{}@{}' is {} and unavailable for new locks (historical evidence remains inspectable)",
                root.package_id,
                root.version,
                root.availability.as_str()
            )),
        );
        bm.insert("target".into(), JsonValue::from_str(&root.package_id));
        blocker_values.insert(0, JsonValue::Obj(bm));
        (
            QueryOutcome::Blocked,
            QueryReason::ReleaseUnavailable,
            false,
            vec![root.package_id.clone()],
            QueryNextAction {
                kind: "choose_active_release",
                target: Some(root.package_id.clone()),
                requires_human: false,
                summary: format!(
                    "Release '{}@{}' is {} and cannot be selected for new locks.",
                    root.package_id,
                    root.version,
                    root.availability.as_str()
                ),
            },
        )
    } else if let Some(first) = dep_blockers.first() {
        (
            QueryOutcome::Blocked,
            first.reason,
            false,
            first.shortest_path.clone(),
            QueryNextAction {
                kind: "await_human_review",
                target: Some(first.target.clone()),
                requires_human: true,
                summary: first.summary.clone(),
            },
        )
    } else if missing_evidence {
        (
            QueryOutcome::Blocked,
            QueryReason::MissingEvidence,
            false,
            vec![root.package_id.clone()],
            QueryNextAction {
                kind: "collect_target_evidence",
                target: Some(target.to_string()),
                requires_human: false,
                summary: format!(
                    "Target '{}' lacks evidence for '{}'; no cross-target inheritance allowed.",
                    target, impl_id
                ),
            },
        )
    } else {
        (
            QueryOutcome::Ok,
            QueryReason::Ok,
            true,
            Vec::new(),
            QueryNextAction {
                kind: "run_isolated_consumer_check",
                target: Some(root.package_id.clone()),
                requires_human: !root.evidence_summary.approved_for_use,
                summary: "Plan only; planning does not authorize publish, verify proofs, or sign artifacts.".to_string(),
            },
        )
    };

    let mut data = JsonValue::obj();
    data.insert("allow_candidates".into(), JsonValue::Bool(false));
    data.insert(
        "availability".into(),
        JsonValue::from_str(root.availability.as_str()),
    );
    data.insert(
        "availability_reason".into(),
        JsonValue::from_opt_str(&root.availability_reason),
    );
    data.insert(
        "available_for_new_locks".into(),
        JsonValue::Bool(root.available_for_new_locks()),
    );
    data.insert("blockers".into(), JsonValue::Arr(blocker_values));
    data.insert("build_order".into(), JsonValue::str_array(&build_order));
    data.insert("impl_id".into(), JsonValue::from_str(impl_id));
    data.insert("package_id".into(), JsonValue::from_str(&root.package_id));
    data.insert("platform_gap".into(), JsonValue::Bool(platform_gap));
    data.insert(
        "private_helper_count".into(),
        JsonValue::UInt(root.effective_private_helper_count() as u64),
    );
    data.insert(
        "private_helper_digest".into(),
        JsonValue::from_opt_str(&root.effective_private_helper_digest()),
    );
    if snapshot.catalog_mode == CatalogMode::FixtureDemo {
        data.insert(
            "private_helpers".into(),
            JsonValue::str_array(
                &root
                    .private_helpers
                    .iter()
                    .map(|h| h.name.clone())
                    .collect::<Vec<_>>(),
            ),
        );
    }
    data.insert(
        "public_exports".into(),
        JsonValue::str_array(
            &root
                .public_exports
                .iter()
                .map(|e| e.name.clone())
                .collect::<Vec<_>>(),
        ),
    );
    let synthetic_included = root.synthetic || imp_meta.map(|i| i.synthetic).unwrap_or(false);
    data.insert("shortest_path".into(), JsonValue::str_array(&shortest_path));
    data.insert("synthetic".into(), JsonValue::Bool(synthetic_included));
    data.insert("target_platform".into(), JsonValue::from_str(target));
    data.insert("verdict_summary".into(), verdicts_summary);
    data.insert("version".into(), JsonValue::from_str(&root.version));

    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Plan,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok,
        outcome,
        reason,
        synthetic_included,
        proof_scope: QueryProofScope::conservative(false),
        next_action,
        data: JsonValue::Obj(data),
    }
}

// ============================================================================
// 7. query_explain
// ============================================================================

pub fn query_explain(snapshot: &CatalogSnapshot, req: &ExplainQuery) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::Explain, e);
    }
    if let Some(ref v) = req.version {
        if let Err(e) = validate_query_text(v, "version", 64) {
            return invalid_arg_response(snapshot, QueryOperation::Explain, e);
        }
    }
    if let Some(ref t) = req.target_platform {
        if let Err(e) = validate_query_text(t, "target_platform", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Explain, e);
        }
    }
    if let Some(ref i) = req.impl_id {
        if let Err(e) = validate_query_text(i, "impl_id", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Explain, e);
        }
    }

    let impl_id = req
        .impl_id
        .as_deref()
        .unwrap_or(snapshot.reference_impl_id.as_str());
    if let Some(resp) = reject_if_synthetic_impl(
        snapshot,
        QueryOperation::Explain,
        impl_id,
        req.include_synthetic,
    ) {
        return resp;
    }

    // Direct lookup of unlisted candidate returns byte-identical `not_found` as unknown package.
    let Some(root) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        req.version.as_deref(),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::Explain);
    };

    let target = req.target_platform.as_deref().unwrap_or("x86_64-linux");
    let imp_meta = snapshot.find_implementation(impl_id);
    let lookup = lookup_verdict_exact(root, impl_id, target, imp_meta);

    let (_, dep_blockers) = find_strict_dependency_blockers(snapshot, root);

    let mut blockers_json = Vec::new();
    let mut shortest_path = Vec::new();
    let mut platform_gap = false;
    let mut behavioral_divergence = false;
    let missing_checker = match lookup {
        VerdictLookup::Exact(r) => r.checker_id.is_none(),
        VerdictLookup::Missing { .. } => imp_meta.map(|i| i.checker_id.is_none()).unwrap_or(false),
    };

    for b in &dep_blockers {
        if shortest_path.is_empty() {
            shortest_path = b.shortest_path.clone();
        }
        let mut bm = JsonValue::obj();
        bm.insert("reason".into(), JsonValue::from_str(b.reason.as_str()));
        bm.insert("requires_human".into(), JsonValue::Bool(b.requires_human));
        bm.insert("shortest_path".into(), JsonValue::str_array(&b.shortest_path));
        bm.insert("summary".into(), JsonValue::from_str(&b.summary));
        bm.insert("target".into(), JsonValue::from_str(&b.target));
        blockers_json.push(JsonValue::Obj(bm));
    }

    match lookup {
        VerdictLookup::Exact(rec) => {
            if rec.verdicts.behavioral_parity == VerdictState::Fail {
                behavioral_divergence = true;
                if shortest_path.is_empty() {
                    shortest_path = vec![root.package_id.clone()];
                }
                let mut bm = JsonValue::obj();
                bm.insert(
                    "reason".into(),
                    JsonValue::from_str(QueryReason::BehavioralDivergence.as_str()),
                );
                bm.insert("requires_human".into(), JsonValue::Bool(true));
                bm.insert(
                    "shortest_path".into(),
                    JsonValue::str_array(&[root.package_id.clone()]),
                );
                bm.insert(
                    "summary".into(),
                    JsonValue::from_str(
                        rec.verdict_notes
                            .get("behavioral_parity")
                            .map(|s| s.as_str())
                            .unwrap_or("behavioral_parity failed against reference implementation"),
                    ),
                );
                bm.insert("target".into(), JsonValue::from_str(impl_id));
                blockers_json.push(JsonValue::Obj(bm));
            }
            if rec.checker_id.is_none() || rec.verdicts.contract_check == VerdictState::Unsupported
            {
                if shortest_path.is_empty() {
                    shortest_path = vec![root.package_id.clone()];
                }
                let mut bm = JsonValue::obj();
                bm.insert(
                    "reason".into(),
                    JsonValue::from_str(QueryReason::CheckerUnavailable.as_str()),
                );
                bm.insert("requires_human".into(), JsonValue::Bool(true));
                bm.insert(
                    "shortest_path".into(),
                    JsonValue::str_array(&[root.package_id.clone()]),
                );
                bm.insert(
                    "summary".into(),
                    JsonValue::from_str("implementation lacks a proof checker (checker_id=null); contract_check is unsupported"),
                );
                bm.insert("target".into(), JsonValue::from_str(impl_id));
                blockers_json.push(JsonValue::Obj(bm));
            }
        }
        VerdictLookup::Missing {
            platform_gap: gap, ..
        } => {
            platform_gap = gap;
            if shortest_path.is_empty() {
                shortest_path = vec![root.package_id.clone()];
            }
            let mut bm = JsonValue::obj();
            bm.insert(
                "reason".into(),
                JsonValue::from_str(QueryReason::MissingEvidence.as_str()),
            );
            bm.insert("requires_human".into(), JsonValue::Bool(false));
            bm.insert(
                "shortest_path".into(),
                JsonValue::str_array(&[root.package_id.clone()]),
            );
            bm.insert(
                "summary".into(),
                JsonValue::from_str(&format!(
                    "no verdict for '{}' on '{}' with '{}'; verdicts are never inherited across targets or implementations",
                    root.package_id, target, impl_id
                )),
            );
            bm.insert("target".into(), JsonValue::from_str(target));
            blockers_json.push(JsonValue::Obj(bm));
        }
    }

    if root.availability != ReleaseAvailability::Active {
        let mut bm = JsonValue::obj();
        bm.insert(
            "reason".into(),
            JsonValue::from_str(QueryReason::ReleaseUnavailable.as_str()),
        );
        bm.insert("requires_human".into(), JsonValue::Bool(false));
        bm.insert(
            "shortest_path".into(),
            JsonValue::str_array(&[root.package_id.clone()]),
        );
        bm.insert(
            "summary".into(),
            JsonValue::from_str(&format!(
                "release '{}@{}' is {} and unavailable for new locks (historical evidence remains inspectable)",
                root.package_id,
                root.version,
                root.availability.as_str()
            )),
        );
        bm.insert("target".into(), JsonValue::from_str(&root.package_id));
        blockers_json.insert(0, JsonValue::Obj(bm));
    }

    let (ok, outcome, reason, next_action) = if root.availability != ReleaseAvailability::Active {
        (
            false,
            QueryOutcome::Blocked,
            QueryReason::ReleaseUnavailable,
            QueryNextAction {
                kind: "choose_active_release",
                target: Some(root.package_id.clone()),
                requires_human: false,
                summary: format!(
                    "Release '{}@{}' is {} and unavailable for new locks; historical evidence remains inspectable.",
                    root.package_id,
                    root.version,
                    root.availability.as_str()
                ),
            },
        )
    } else if let Some(b) = dep_blockers.first() {
        (
            false,
            QueryOutcome::Blocked,
            QueryReason::HumanReviewRequired,
            QueryNextAction {
                kind: "await_human_review",
                target: Some(b.target.clone()),
                requires_human: true,
                summary: b.summary.clone(),
            },
        )
    } else if behavioral_divergence {
        (
            false,
            QueryOutcome::Blocked,
            QueryReason::BehavioralDivergence,
            QueryNextAction {
                kind: "investigate_divergence",
                target: Some(impl_id.to_string()),
                requires_human: true,
                summary: format!(
                    "Behavioral parity failed for '{}' on '{}'; inspect diff against reference implementation.",
                    root.package_id, impl_id
                ),
            },
        )
    } else if platform_gap || matches!(lookup, VerdictLookup::Missing { .. }) {
        (
            false,
            QueryOutcome::Blocked,
            QueryReason::MissingEvidence,
            QueryNextAction {
                kind: "collect_target_evidence",
                target: Some(target.to_string()),
                requires_human: false,
                summary: format!(
                    "Evidence missing for '{}' on '{}' with '{}'.",
                    root.package_id, target, impl_id
                ),
            },
        )
    } else if missing_checker {
        (
            false,
            QueryOutcome::Blocked,
            QueryReason::CheckerUnavailable,
            QueryNextAction {
                kind: "review_missing_checker",
                target: Some(impl_id.to_string()),
                requires_human: true,
                summary: format!(
                    "Implementation '{}' has no proof checker; contract verification is unsupported.",
                    impl_id
                ),
            },
        )
    } else {
        (
            true,
            QueryOutcome::Ok,
            QueryReason::Ok,
            QueryNextAction {
                kind: "review_release_evidence",
                target: Some(root.package_id.clone()),
                requires_human: !root.evidence_summary.approved_for_use,
                summary: "No hard blocker found for this exact implementation and target; human release approval remains separate.".to_string(),
            },
        )
    };

    let mut data = JsonValue::obj();
    data.insert(
        "availability".into(),
        JsonValue::from_str(root.availability.as_str()),
    );
    data.insert(
        "availability_reason".into(),
        JsonValue::from_opt_str(&root.availability_reason),
    );
    data.insert(
        "available_for_new_locks".into(),
        JsonValue::Bool(root.available_for_new_locks()),
    );
    data.insert(
        "behavioral_divergence".into(),
        JsonValue::Bool(behavioral_divergence),
    );
    data.insert("blockers".into(), JsonValue::Arr(blockers_json));
    data.insert("impl_id".into(), JsonValue::from_str(impl_id));
    data.insert("missing_checker".into(), JsonValue::Bool(missing_checker));
    data.insert("package_id".into(), JsonValue::from_str(&root.package_id));
    data.insert("platform_gap".into(), JsonValue::Bool(platform_gap));
    let synthetic_included = root.synthetic || imp_meta.map(|i| i.synthetic).unwrap_or(false);
    data.insert("shortest_path".into(), JsonValue::str_array(&shortest_path));
    data.insert("synthetic".into(), JsonValue::Bool(synthetic_included));
    data.insert("target_platform".into(), JsonValue::from_str(target));
    data.insert("version".into(), JsonValue::from_str(&root.version));

    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Explain,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok,
        outcome,
        reason,
        synthetic_included,
        proof_scope: QueryProofScope::conservative(false),
        next_action,
        data: JsonValue::Obj(data),
    }
}

// ============================================================================
// 8. query_contracts, 9. query_gaps, 10. query_compare_contracts (Additive v1)
// ============================================================================

#[derive(Debug, Clone, Default)]
pub struct ContractsQuery {
    pub package_id: String,
    pub version: Option<String>,
    pub impl_id: Option<String>,
    pub target_platform: Option<String>,
    pub bucket: Option<String>,
    pub include_synthetic: bool,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GapsQuery {
    pub package_id: String,
    pub version: Option<String>,
    pub impl_id: Option<String>,
    pub target_platform: Option<String>,
    pub include_synthetic: bool,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CompareContractsQuery {
    pub package_id: String,
    pub from_version: String,
    pub to_version: String,
    pub include_synthetic: bool,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoverageStatus {
    Complete,
    Incomplete,
    Unavailable,
    Missing,
    Mismatched,
    Stale,
}

impl CoverageStatus {
    fn as_str(self) -> &'static str {
        match self {
            CoverageStatus::Complete => "complete",
            CoverageStatus::Incomplete => "incomplete",
            CoverageStatus::Unavailable => "unavailable",
            CoverageStatus::Missing => "missing",
            CoverageStatus::Mismatched => "mismatched",
            CoverageStatus::Stale => "stale",
        }
    }

    fn reason(self) -> QueryReason {
        match self {
            CoverageStatus::Complete => QueryReason::Ok,
            CoverageStatus::Incomplete => QueryReason::CoverageIncomplete,
            CoverageStatus::Unavailable => QueryReason::CoverageUnavailable,
            CoverageStatus::Missing => QueryReason::CoverageMissing,
            CoverageStatus::Mismatched => QueryReason::CoverageMismatched,
            CoverageStatus::Stale => QueryReason::CoverageStale,
        }
    }
}

fn evaluate_release_coverage_status<'a>(
    pkg: &'a PackageRelease,
    impl_filter: Option<&str>,
    target_filter: Option<&str>,
) -> (CoverageStatus, Option<&'a ContractCoverage>, &'static str) {
    let Some(ref cov) = pkg.contract_coverage else {
        return (
            CoverageStatus::Missing,
            None,
            "No contract coverage inventory is attached to this release.",
        );
    };
    if cov.package != pkg.package_id || cov.release != pkg.version {
        return (
            CoverageStatus::Mismatched,
            Some(cov),
            "Attached contract coverage package or release identity does not match this release.",
        );
    }
    if let Some(ref pin_sha) = pkg.source_pin.tree_sha256 {
        if *pin_sha != cov.source_tree_sha256 {
            return (
                CoverageStatus::Stale,
                Some(cov),
                "Attached contract coverage source_tree_sha256 does not match the release source pin.",
            );
        }
    }
    match (&pkg.source_pin.contract_lock_sha256, &cov.lock_sha256) {
        (Some(pin_lock), Some(cov_lock)) if pin_lock != cov_lock => {
            return (
                CoverageStatus::Stale,
                Some(cov),
                "Attached contract coverage lock_sha256 does not match the release contract lock pin.",
            );
        }
        (Some(_), None) => {
            return (
                CoverageStatus::Stale,
                Some(cov),
                "Attached contract coverage is missing lock_sha256 while release contract_lock_sha256 is set.",
            );
        }
        _ => {}
    }
    if let Some(target) = target_filter {
        if cov.target != target {
            return (
                CoverageStatus::Missing,
                None,
                "No contract coverage inventory exists for the requested target platform.",
            );
        }
    }
    if let Some(imp) = impl_filter {
        if cov.implementation != imp {
            return (
                CoverageStatus::Missing,
                None,
                "No contract coverage inventory exists for the requested implementation.",
            );
        }
    }
    match cov.scan_completeness {
        ScanCompleteness::Unavailable => (
            CoverageStatus::Unavailable,
            Some(cov),
            "Contract coverage scan is unavailable for this release.",
        ),
        ScanCompleteness::Incomplete => (
            CoverageStatus::Incomplete,
            Some(cov),
            "Contract coverage scan is incomplete; counts and functions may omit unknown exports or unexpanded items.",
        ),
        ScanCompleteness::Complete => (
            CoverageStatus::Complete,
            Some(cov),
            "Complete contract coverage inventory for this release.",
        ),
    }
}

fn coverage_blocked_response(
    snapshot: &CatalogSnapshot,
    op: QueryOperation,
    pkg: &PackageRelease,
    status: CoverageStatus,
    cov: Option<&ContractCoverage>,
    detail: &str,
    target_filter: Option<&str>,
    impl_filter: Option<&str>,
) -> QueryResponse {
    let mut data = JsonValue::obj();
    data.insert("coverage_status".into(), JsonValue::from_str(status.as_str()));
    data.insert("detail".into(), JsonValue::from_str(detail));
    data.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
    data.insert("version".into(), JsonValue::from_str(&pkg.version));
    data.insert("impl_filter".into(), JsonValue::from_opt_str(&impl_filter.map(str::to_string)));
    data.insert("target_filter".into(), JsonValue::from_opt_str(&target_filter.map(str::to_string)));
    if let Some(c) = cov {
        data.insert("counts".into(), c.counts.to_json());
        data.insert("crate_name".into(), JsonValue::from_str(&c.crate_name));
        data.insert(
            "evidence_identity".into(),
            JsonValue::from_str(&c.evidence_identity),
        );
        data.insert(
            "implementation".into(),
            JsonValue::from_str(&c.implementation),
        );
        data.insert(
            "incomplete_reasons".into(),
            JsonValue::str_array(&c.incomplete_reasons),
        );
        data.insert(
            "known_denominators".into(),
            JsonValue::Bool(c.known_denominators),
        );
        data.insert("known_empty_api".into(), JsonValue::Bool(c.known_empty_api));
        data.insert(
            "scan_completeness".into(),
            JsonValue::from_str(c.scan_completeness.as_str()),
        );
        data.insert(
            "schema_version".into(),
            JsonValue::from_str(&c.schema_version),
        );
        data.insert(
            "source_tree_sha256".into(),
            JsonValue::from_str(&c.source_tree_sha256),
        );
        data.insert("target".into(), JsonValue::from_str(&c.target));
        data.insert(
            "unknown_exports".into(),
            JsonValue::str_array(&c.unknown_exports),
        );
    }
    let next_kind = match status {
        CoverageStatus::Missing => "run_coverage_scan",
        CoverageStatus::Stale | CoverageStatus::Mismatched => "refresh_coverage_inventory",
        CoverageStatus::Unavailable => "check_implementation_support",
        _ => "review_incomplete_coverage",
    };
    let is_target_mismatch = status == CoverageStatus::Missing
        && target_filter.is_some_and(|t| {
            pkg.contract_coverage
                .as_ref()
                .is_some_and(|c| c.target != t)
        });
    let reason = if is_target_mismatch {
        QueryReason::PlatformGap
    } else {
        status.reason()
    };
    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: op,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: false,
        outcome: QueryOutcome::Blocked,
        reason,
        synthetic_included: pkg.synthetic,
        proof_scope: QueryProofScope::conservative(false),
        next_action: QueryNextAction {
            kind: next_kind,
            target: Some(format!("{}@{}", pkg.package_id, pkg.version)),
            requires_human: matches!(status, CoverageStatus::Mismatched | CoverageStatus::Stale),
            summary: detail.to_string(),
        },
        data: JsonValue::Obj(data),
    }
}

pub fn query_contracts(snapshot: &CatalogSnapshot, req: &ContractsQuery) -> QueryResponse {
    let computed_sha = crate::sha256::sha256_hex(render_snapshot_json(snapshot).as_bytes());
    query_contracts_with_snapshot_digest(snapshot, &computed_sha, req)
}

pub fn query_contracts_with_snapshot_digest(
    snapshot: &CatalogSnapshot,
    snapshot_sha256: &str,
    req: &ContractsQuery,
) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::Contracts, e);
    }
    if let Some(ref v) = req.version {
        if let Err(e) = validate_query_text(v, "version", 64) {
            return invalid_arg_response(snapshot, QueryOperation::Contracts, e);
        }
    }
    if let Some(ref i) = req.impl_id {
        if let Err(e) = validate_query_text(i, "impl_id", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Contracts, e);
        }
    }
    if let Some(ref t) = req.target_platform {
        if let Err(e) = validate_query_text(t, "target_platform", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Contracts, e);
        }
    }
    if let Some(ref c) = req.cursor {
        if let Err(e) = validate_query_text(c, "cursor", MAX_CURSOR_BYTES) {
            return invalid_arg_response(snapshot, QueryOperation::Contracts, e);
        }
    }
    let bucket_filter = match req.bucket.as_deref() {
        None | Some("") => None,
        Some(raw) => match ContractBucket::parse(raw) {
            Some(b) => Some(b),
            None => {
                return invalid_arg_response(
                    snapshot,
                    QueryOperation::Contracts,
                    format!(
                        "invalid bucket '{}' (expected ensures_present, requires_only, neither, or unresolved)",
                        raw
                    ),
                );
            }
        },
    };
    let limit = req
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    let fp = format!(
        "pkg={}|ver={}|impl={}|target={}|bucket={}|synth={}|limit={}",
        req.package_id,
        req.version.as_deref().unwrap_or(""),
        req.impl_id.as_deref().unwrap_or(""),
        req.target_platform.as_deref().unwrap_or(""),
        bucket_filter.map(|b| b.as_str()).unwrap_or(""),
        req.include_synthetic,
        limit,
    );
    let offset = match decode_bound_cursor_with_digest(
        req.cursor.as_deref(),
        snapshot_sha256,
        QueryOperation::Contracts,
        &fp,
    ) {
        Ok(n) => n,
        Err(CursorParseError::Stale) => {
            return stale_cursor_response(snapshot, QueryOperation::Contracts);
        }
        Err(CursorParseError::Malformed) => {
            return invalid_arg_response(
                snapshot,
                QueryOperation::Contracts,
                "invalid cursor format".to_string(),
            );
        }
    };

    let Some(pkg) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        req.version.as_deref(),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::Contracts);
    };

    let (status, cov_opt, detail) = evaluate_release_coverage_status(
        pkg,
        req.impl_id.as_deref(),
        req.target_platform.as_deref(),
    );
    if matches!(
        status,
        CoverageStatus::Missing
            | CoverageStatus::Mismatched
            | CoverageStatus::Stale
            | CoverageStatus::Unavailable
    ) {
        return coverage_blocked_response(
            snapshot,
            QueryOperation::Contracts,
            pkg,
            status,
            cov_opt,
            detail,
            req.target_platform.as_deref(),
            req.impl_id.as_deref(),
        );
    }

    let cov = cov_opt.expect("coverage present for complete/incomplete");
    let mut funcs: Vec<&ContractFunctionRecord> = cov
        .functions
        .iter()
        .filter(|f| bucket_filter.is_none_or(|b| f.bucket == b))
        .collect();
    funcs.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
    let total = funcs.len();
    let page: Vec<&ContractFunctionRecord> = funcs.into_iter().skip(offset).take(limit).collect();
    let next_cursor = if offset + page.len() < total {
        Some(encode_bound_cursor_with_digest(
            snapshot_sha256,
            QueryOperation::Contracts,
            &fp,
            offset + page.len(),
        ))
    } else {
        None
    };

    let mut data = JsonValue::obj();
    data.insert("admitted".into(), JsonValue::Bool(pkg.admitted));
    data.insert(
        "archive_sha256".into(),
        JsonValue::from_opt_str(&cov.archive_sha256),
    );
    data.insert(
        "bucket_filter".into(),
        JsonValue::from_opt_str(&bucket_filter.map(|b| b.as_str().to_string())),
    );
    data.insert(
        "compiler_revision".into(),
        JsonValue::from_opt_str(&cov.compiler_revision),
    );
    data.insert("config".into(), JsonValue::from_opt_str(&cov.config));
    data.insert("counts".into(), cov.counts.to_json());
    data.insert("coverage_status".into(), JsonValue::from_str(status.as_str()));
    data.insert("crate_name".into(), JsonValue::from_str(&cov.crate_name));
    data.insert(
        "evidence_identity".into(),
        JsonValue::from_str(&cov.evidence_identity),
    );
    data.insert("fixture".into(), JsonValue::Bool(pkg.fixture));
    data.insert(
        "functions".into(),
        JsonValue::Arr(page.iter().map(|f| f.to_json()).collect()),
    );
    data.insert(
        "illustrative_review_level".into(),
        JsonValue::from_opt_str(
            &pkg.illustrative_review_level
                .map(|r| r.as_str().to_string()),
        ),
    );
    data.insert(
        "implementation".into(),
        JsonValue::from_str(&cov.implementation),
    );
    data.insert(
        "incomplete_reasons".into(),
        JsonValue::str_array(&cov.incomplete_reasons),
    );
    data.insert(
        "inventory_sha256".into(),
        JsonValue::from_opt_str(&cov.inventory_sha256),
    );
    data.insert(
        "known_denominators".into(),
        JsonValue::Bool(cov.known_denominators),
    );
    data.insert("known_empty_api".into(), JsonValue::Bool(cov.known_empty_api));
    data.insert("lock_sha256".into(), JsonValue::from_opt_str(&cov.lock_sha256));
    data.insert("next_cursor".into(), JsonValue::from_opt_str(&next_cursor));
    data.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
    data.insert(
        "review_level".into(),
        JsonValue::from_opt_str(&pkg.review_level.map(|r| r.as_str().to_string())),
    );
    data.insert(
        "scan_completeness".into(),
        JsonValue::from_str(cov.scan_completeness.as_str()),
    );
    data.insert(
        "scanner_source_tree_sha256".into(),
        JsonValue::from_opt_str(&cov.scanner_source_tree_sha256),
    );
    data.insert(
        "schema_version".into(),
        JsonValue::from_str(&cov.schema_version),
    );
    data.insert(
        "source_tree_sha256".into(),
        JsonValue::from_str(&cov.source_tree_sha256),
    );
    data.insert("target".into(), JsonValue::from_str(&cov.target));
    data.insert("total_matched".into(), JsonValue::UInt(total as u64));
    data.insert(
        "traits".into(),
        JsonValue::Arr(cov.traits.iter().map(|t| t.to_json()).collect()),
    );
    data.insert(
        "types".into(),
        JsonValue::Arr(cov.types.iter().map(|t| t.to_json()).collect()),
    );
    data.insert(
        "unknown_exports".into(),
        JsonValue::str_array(&cov.unknown_exports),
    );
    data.insert("version".into(), JsonValue::from_str(&pkg.version));

    let next_action = if status == CoverageStatus::Incomplete {
        QueryNextAction {
            kind: "review_incomplete_coverage",
            target: Some(format!("{}@{}", pkg.package_id, pkg.version)),
            requires_human: true,
            summary: "Scan is incomplete; inspect unknown_exports and incomplete_reasons before treating denominators as complete.".to_string(),
        }
    } else {
        QueryNextAction {
            kind: "inspect_gaps",
            target: Some(format!("{}@{}", pkg.package_id, pkg.version)),
            requires_human: false,
            summary: "Run catalog gaps to list functions lacking postconditions, total-only items, exclusions, and trust assumptions.".to_string(),
        }
    };

    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Contracts,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: true,
        outcome: QueryOutcome::Ok,
        reason: status.reason(),
        synthetic_included: pkg.synthetic,
        proof_scope: QueryProofScope::conservative(false),
        next_action,
        data: JsonValue::Obj(data),
    }
}

pub fn query_gaps(snapshot: &CatalogSnapshot, req: &GapsQuery) -> QueryResponse {
    let computed_sha = crate::sha256::sha256_hex(render_snapshot_json(snapshot).as_bytes());
    query_gaps_with_snapshot_digest(snapshot, &computed_sha, req)
}

pub fn query_gaps_with_snapshot_digest(
    snapshot: &CatalogSnapshot,
    snapshot_sha256: &str,
    req: &GapsQuery,
) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::Gaps, e);
    }
    if let Some(ref v) = req.version {
        if let Err(e) = validate_query_text(v, "version", 64) {
            return invalid_arg_response(snapshot, QueryOperation::Gaps, e);
        }
    }
    if let Some(ref i) = req.impl_id {
        if let Err(e) = validate_query_text(i, "impl_id", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Gaps, e);
        }
    }
    if let Some(ref t) = req.target_platform {
        if let Err(e) = validate_query_text(t, "target_platform", 128) {
            return invalid_arg_response(snapshot, QueryOperation::Gaps, e);
        }
    }
    if let Some(ref c) = req.cursor {
        if let Err(e) = validate_query_text(c, "cursor", MAX_CURSOR_BYTES) {
            return invalid_arg_response(snapshot, QueryOperation::Gaps, e);
        }
    }
    let limit = req
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    let fp = format!(
        "pkg={}|ver={}|impl={}|target={}|synth={}|limit={}",
        req.package_id,
        req.version.as_deref().unwrap_or(""),
        req.impl_id.as_deref().unwrap_or(""),
        req.target_platform.as_deref().unwrap_or(""),
        req.include_synthetic,
        limit,
    );
    let offset = match decode_bound_cursor_with_digest(
        req.cursor.as_deref(),
        snapshot_sha256,
        QueryOperation::Gaps,
        &fp,
    ) {
        Ok(n) => n,
        Err(CursorParseError::Stale) => {
            return stale_cursor_response(snapshot, QueryOperation::Gaps);
        }
        Err(CursorParseError::Malformed) => {
            return invalid_arg_response(
                snapshot,
                QueryOperation::Gaps,
                "invalid cursor format".to_string(),
            );
        }
    };

    let Some(pkg) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        req.version.as_deref(),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::Gaps);
    };

    let (status, cov_opt, detail) = evaluate_release_coverage_status(
        pkg,
        req.impl_id.as_deref(),
        req.target_platform.as_deref(),
    );
    if matches!(
        status,
        CoverageStatus::Missing
            | CoverageStatus::Mismatched
            | CoverageStatus::Stale
            | CoverageStatus::Unavailable
    ) {
        return coverage_blocked_response(
            snapshot,
            QueryOperation::Gaps,
            pkg,
            status,
            cov_opt,
            detail,
            req.target_platform.as_deref(),
            req.impl_id.as_deref(),
        );
    }

    let cov = cov_opt.expect("coverage present for complete/incomplete");
    let mut missing_post_n = 0u64;
    let mut total_only_n = 0u64;
    let mut exclusion_n = 0u64;
    let mut trust_n = 0u64;

    let mut gap_rows: Vec<(&ContractFunctionRecord, Vec<&'static str>)> = Vec::new();
    let mut sorted_fns: Vec<&ContractFunctionRecord> = cov.functions.iter().collect();
    sorted_fns.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
    for f in sorted_fns {
        let mut kinds = Vec::new();
        match f.bucket {
            ContractBucket::RequiresOnly | ContractBucket::Neither => {
                kinds.push("missing_postcondition");
                missing_post_n += 1;
            }
            ContractBucket::Unresolved => {
                kinds.push("unresolved_function");
                missing_post_n += 1;
            }
            ContractBucket::EnsuresPresent => {}
        }
        if f.totality.as_deref() == Some("total") && f.ensures_clauses.is_empty() {
            kinds.push("total_only_without_ensures");
            total_only_n += 1;
        }
        if !f.exclusions.is_empty() {
            kinds.push("explicit_exclusion");
            exclusion_n += 1;
        }
        if !f.explicit_trust.is_empty() {
            kinds.push("explicit_trust_assumption");
            trust_n += 1;
        }
        if !kinds.is_empty() {
            gap_rows.push((f, kinds));
        }
    }

    let total = gap_rows.len();
    let page: Vec<(&ContractFunctionRecord, Vec<&'static str>)> =
        gap_rows.into_iter().skip(offset).take(limit).collect();
    let next_cursor = if offset + page.len() < total {
        Some(encode_bound_cursor_with_digest(
            snapshot_sha256,
            QueryOperation::Gaps,
            &fp,
            offset + page.len(),
        ))
    } else {
        None
    };

    let gap_functions_json: Vec<JsonValue> = page
        .into_iter()
        .map(|(f, kinds)| {
            let mut m = JsonValue::obj();
            m.insert("bucket".into(), JsonValue::from_str(f.bucket.as_str()));
            m.insert("canonical_id".into(), JsonValue::from_str(&f.canonical_id));
            m.insert(
                "ensures_clauses".into(),
                JsonValue::str_array(&f.ensures_clauses),
            );
            m.insert("exclusions".into(), JsonValue::str_array(&f.exclusions));
            m.insert(
                "explicit_trust".into(),
                JsonValue::str_array(&f.explicit_trust),
            );
            m.insert(
                "export_paths".into(),
                JsonValue::str_array(&f.export_paths),
            );
            m.insert("file".into(), JsonValue::from_str(&f.file));
            m.insert(
                "gap_kinds".into(),
                JsonValue::Arr(kinds.into_iter().map(JsonValue::from_str).collect()),
            );
            m.insert("line".into(), JsonValue::UInt(f.line as u64));
            m.insert("proof_status".into(), JsonValue::from_str(&f.proof_status));
            m.insert(
                "requires_clauses".into(),
                JsonValue::str_array(&f.requires_clauses),
            );
            m.insert("signature".into(), JsonValue::from_str(&f.signature));
            m.insert("totality".into(), JsonValue::from_opt_str(&f.totality));
            JsonValue::Obj(m)
        })
        .collect();

    let mut summary = JsonValue::obj();
    summary.insert(
        "explicit_exclusion_count".into(),
        JsonValue::UInt(exclusion_n),
    );
    summary.insert("explicit_trust_count".into(), JsonValue::UInt(trust_n));
    summary.insert(
        "incomplete_reason_count".into(),
        JsonValue::UInt(cov.incomplete_reasons.len() as u64),
    );
    summary.insert(
        "missing_postcondition_count".into(),
        JsonValue::UInt(missing_post_n),
    );
    summary.insert(
        "total_only_without_ensures_count".into(),
        JsonValue::UInt(total_only_n),
    );
    summary.insert(
        "unknown_export_count".into(),
        JsonValue::UInt(cov.unknown_exports.len() as u64),
    );

    let mut data = JsonValue::obj();
    data.insert("counts".into(), cov.counts.to_json());
    data.insert("coverage_status".into(), JsonValue::from_str(status.as_str()));
    data.insert(
        "evidence_identity".into(),
        JsonValue::from_str(&cov.evidence_identity),
    );
    data.insert("gap_functions".into(), JsonValue::Arr(gap_functions_json));
    data.insert("gap_summary".into(), JsonValue::Obj(summary));
    data.insert(
        "incomplete_reasons".into(),
        JsonValue::str_array(&cov.incomplete_reasons),
    );
    data.insert(
        "known_denominators".into(),
        JsonValue::Bool(cov.known_denominators),
    );
    data.insert("next_cursor".into(), JsonValue::from_opt_str(&next_cursor));
    data.insert("package_id".into(), JsonValue::from_str(&pkg.package_id));
    data.insert(
        "scan_completeness".into(),
        JsonValue::from_str(cov.scan_completeness.as_str()),
    );
    data.insert(
        "source_tree_sha256".into(),
        JsonValue::from_str(&cov.source_tree_sha256),
    );
    data.insert("target".into(), JsonValue::from_str(&cov.target));
    data.insert("total_gap_functions".into(), JsonValue::UInt(total as u64));
    data.insert(
        "unknown_exports".into(),
        JsonValue::str_array(&cov.unknown_exports),
    );
    data.insert("version".into(), JsonValue::from_str(&pkg.version));

    let next_action = if status == CoverageStatus::Incomplete {
        QueryNextAction {
            kind: "resolve_incomplete_scan",
            target: Some(format!("{}@{}", pkg.package_id, pkg.version)),
            requires_human: true,
            summary: "Resolve incomplete_reasons and unknown_exports before treating the remaining gap list as exhaustive.".to_string(),
        }
    } else if total > 0 {
        QueryNextAction {
            kind: "review_contract_gaps",
            target: Some(format!("{}@{}", pkg.package_id, pkg.version)),
            requires_human: true,
            summary: "Review functions lacking postconditions, total-only items, exclusions, and explicit trust assumptions.".to_string(),
        }
    } else {
        QueryNextAction {
            kind: "none",
            target: Some(format!("{}@{}", pkg.package_id, pkg.version)),
            requires_human: false,
            summary: "No contract gaps reported in this complete inventory (does not certify absence of bugs outside stated specs).".to_string(),
        }
    };

    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::Gaps,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: true,
        outcome: QueryOutcome::Ok,
        reason: status.reason(),
        synthetic_included: pkg.synthetic,
        proof_scope: QueryProofScope::conservative(false),
        next_action,
        data: JsonValue::Obj(data),
    }
}

pub fn query_compare_contracts(
    snapshot: &CatalogSnapshot,
    req: &CompareContractsQuery,
) -> QueryResponse {
    let computed_sha = crate::sha256::sha256_hex(render_snapshot_json(snapshot).as_bytes());
    query_compare_contracts_with_snapshot_digest(snapshot, &computed_sha, req)
}

pub fn query_compare_contracts_with_snapshot_digest(
    snapshot: &CatalogSnapshot,
    snapshot_sha256: &str,
    req: &CompareContractsQuery,
) -> QueryResponse {
    if let Err(e) = validate_catalog_id_syntax(&req.package_id) {
        return invalid_arg_response(snapshot, QueryOperation::CompareContracts, e);
    }
    if let Err(e) = validate_query_text(&req.from_version, "from_version", 64) {
        return invalid_arg_response(snapshot, QueryOperation::CompareContracts, e);
    }
    if let Err(e) = validate_query_text(&req.to_version, "to_version", 64) {
        return invalid_arg_response(snapshot, QueryOperation::CompareContracts, e);
    }
    if let Some(ref c) = req.cursor {
        if let Err(e) = validate_query_text(c, "cursor", MAX_CURSOR_BYTES) {
            return invalid_arg_response(snapshot, QueryOperation::CompareContracts, e);
        }
    }
    let limit = req
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    let fp = format!(
        "pkg={}|from={}|to={}|synth={}|limit={}",
        req.package_id, req.from_version, req.to_version, req.include_synthetic, limit,
    );
    let offset = match decode_bound_cursor_with_digest(
        req.cursor.as_deref(),
        snapshot_sha256,
        QueryOperation::CompareContracts,
        &fp,
    ) {
        Ok(n) => n,
        Err(CursorParseError::Stale) => {
            return stale_cursor_response(snapshot, QueryOperation::CompareContracts);
        }
        Err(CursorParseError::Malformed) => {
            return invalid_arg_response(
                snapshot,
                QueryOperation::CompareContracts,
                "invalid cursor format".to_string(),
            );
        }
    };

    let Some(from_pkg) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        Some(&req.from_version),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::CompareContracts);
    };
    let Some(to_pkg) = snapshot.find_listed_release_with_synthetic(
        &req.package_id,
        Some(&req.to_version),
        req.include_synthetic,
    ) else {
        return not_found_response(snapshot, QueryOperation::CompareContracts);
    };

    let (from_status, from_cov_opt, from_detail) =
        evaluate_release_coverage_status(from_pkg, None, None);
    let (to_status, to_cov_opt, to_detail) = evaluate_release_coverage_status(to_pkg, None, None);

    let is_blocked = |s: CoverageStatus| {
        matches!(
            s,
            CoverageStatus::Missing
                | CoverageStatus::Mismatched
                | CoverageStatus::Stale
                | CoverageStatus::Unavailable
        )
    };
    if is_blocked(from_status) || is_blocked(to_status) {
        let primary_status = if is_blocked(from_status) {
            from_status
        } else {
            to_status
        };
        let mut data = JsonValue::obj();
        data.insert(
            "from_coverage_status".into(),
            JsonValue::from_str(from_status.as_str()),
        );
        data.insert("from_detail".into(), JsonValue::from_str(from_detail));
        data.insert("from_version".into(), JsonValue::from_str(&from_pkg.version));
        data.insert("package_id".into(), JsonValue::from_str(&req.package_id));
        data.insert(
            "to_coverage_status".into(),
            JsonValue::from_str(to_status.as_str()),
        );
        data.insert("to_detail".into(), JsonValue::from_str(to_detail));
        data.insert("to_version".into(), JsonValue::from_str(&to_pkg.version));
        return QueryResponse {
            schema: CATALOG_QUERY_SCHEMA,
            kind: CATALOG_QUERY_KIND,
            operation: QueryOperation::CompareContracts,
            catalog_schema: snapshot.schema,
            catalog_mode: snapshot.catalog_mode,
            admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
            snapshot_id: snapshot.snapshot_id.clone(),
            ok: false,
            outcome: QueryOutcome::Blocked,
            reason: primary_status.reason(),
            synthetic_included: from_pkg.synthetic || to_pkg.synthetic,
            proof_scope: QueryProofScope::conservative(false),
            next_action: QueryNextAction {
                kind: "refresh_coverage_inventory",
                target: Some(req.package_id.clone()),
                requires_human: true,
                summary: "Both releases must have comparable contract coverage inventories (complete or explicitly incomplete).".to_string(),
            },
            data: JsonValue::Obj(data),
        };
    }

    let from_cov = from_cov_opt.expect("from coverage present");
    let to_cov = to_cov_opt.expect("to coverage present");

    let mut changes: Vec<JsonValue> = Vec::new();
    let mut needs_review_count = 0u64;
    let mut newly_uncovered_count = 0u64;
    let mut post_removed_count = 0u64;
    let mut text_changed_count = 0u64;
    let mut alias_changed_count = 0u64;
    let mut trust_shifted_count = 0u64;
    let mut totality_shifted_count = 0u64;
    let mut proof_shifted_count = 0u64;

    let mut push_change = |cid: &str,
                           kind: &str,
                           needs_review: bool,
                           details: String,
                           from_bucket: Option<&str>,
                           to_bucket: Option<&str>| {
        if needs_review {
            needs_review_count += 1;
        }
        let mut cm = JsonValue::obj();
        cm.insert("canonical_id".into(), JsonValue::from_str(cid));
        cm.insert("change_kind".into(), JsonValue::from_str(kind));
        cm.insert("details".into(), JsonValue::from_str(&details));
        cm.insert(
            "from_bucket".into(),
            JsonValue::from_opt_str(&from_bucket.map(str::to_string)),
        );
        cm.insert("needs_review".into(), JsonValue::Bool(needs_review));
        cm.insert(
            "to_bucket".into(),
            JsonValue::from_opt_str(&to_bucket.map(str::to_string)),
        );
        changes.push(JsonValue::Obj(cm));
    };

    if from_cov.scan_completeness != to_cov.scan_completeness {
        push_change(
            "(crate)",
            "scan_completeness_changed",
            to_cov.scan_completeness != ScanCompleteness::Complete,
            format!(
                "scan_completeness changed: {} -> {}",
                from_cov.scan_completeness.as_str(),
                to_cov.scan_completeness.as_str()
            ),
            None,
            None,
        );
    }
    if from_cov.unknown_exports != to_cov.unknown_exports {
        push_change(
            "(crate)",
            "unknown_exports_changed",
            !to_cov.unknown_exports.is_empty(),
            format!(
                "unknown_exports changed: {} -> {}",
                from_cov.unknown_exports.len(),
                to_cov.unknown_exports.len()
            ),
            None,
            None,
        );
    }

    let from_map: BTreeMap<&str, &ContractFunctionRecord> = from_cov
        .functions
        .iter()
        .map(|f| (f.canonical_id.as_str(), f))
        .collect();
    let to_map: BTreeMap<&str, &ContractFunctionRecord> = to_cov
        .functions
        .iter()
        .map(|f| (f.canonical_id.as_str(), f))
        .collect();
    let mut all_ids: BTreeSet<&str> = BTreeSet::new();
    all_ids.extend(from_map.keys().copied());
    all_ids.extend(to_map.keys().copied());

    for cid in all_ids {
        match (from_map.get(cid).copied(), to_map.get(cid).copied()) {
            (None, Some(tf)) => {
                push_change(
                    cid,
                    "public_function_added",
                    false,
                    format!("added reachable public function (bucket={})", tf.bucket.as_str()),
                    None,
                    Some(tf.bucket.as_str()),
                );
                if tf.bucket != ContractBucket::EnsuresPresent {
                    newly_uncovered_count += 1;
                    push_change(
                        cid,
                        "newly_uncovered_function",
                        true,
                        format!(
                            "newly added public function has bucket '{}' (no ensures clause)",
                            tf.bucket.as_str()
                        ),
                        None,
                        Some(tf.bucket.as_str()),
                    );
                }
            }
            (Some(ff), None) => {
                push_change(
                    cid,
                    "public_function_removed",
                    true,
                    format!(
                        "removed reachable public function (was bucket={})",
                        ff.bucket.as_str()
                    ),
                    Some(ff.bucket.as_str()),
                    None,
                );
            }
            (Some(ff), Some(tf)) => {
                if ff.signature != tf.signature {
                    push_change(
                        cid,
                        "signature_changed",
                        true,
                        format!("signature changed: `{}` -> `{}`", ff.signature, tf.signature),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                if ff.export_paths != tf.export_paths {
                    alias_changed_count += 1;
                    push_change(
                        cid,
                        "export_paths_changed",
                        true,
                        format!(
                            "export paths changed: {:?} -> {:?}",
                            ff.export_paths, tf.export_paths
                        ),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                if ff.bucket == ContractBucket::EnsuresPresent
                    && tf.bucket != ContractBucket::EnsuresPresent
                {
                    post_removed_count += 1;
                    push_change(
                        cid,
                        "postcondition_removed",
                        true,
                        format!(
                            "postcondition removed: bucket '{}' -> '{}' ({} ensures removed)",
                            ff.bucket.as_str(),
                            tf.bucket.as_str(),
                            ff.ensures_clauses.len()
                        ),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                } else if ff.bucket != ContractBucket::EnsuresPresent
                    && tf.bucket == ContractBucket::EnsuresPresent
                {
                    push_change(
                        cid,
                        "postcondition_added",
                        false,
                        format!(
                            "postcondition added: bucket '{}' -> '{}' ({} ensures added)",
                            ff.bucket.as_str(),
                            tf.bucket.as_str(),
                            tf.ensures_clauses.len()
                        ),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                } else if ff.ensures_clauses != tf.ensures_clauses {
                    text_changed_count += 1;
                    if tf.ensures_clauses.len() < ff.ensures_clauses.len() {
                        post_removed_count += 1;
                        push_change(
                            cid,
                            "postcondition_removed",
                            true,
                            format!(
                                "fewer ensures clauses: {} -> {}",
                                ff.ensures_clauses.len(),
                                tf.ensures_clauses.len()
                            ),
                            Some(ff.bucket.as_str()),
                            Some(tf.bucket.as_str()),
                        );
                    }
                    push_change(
                        cid,
                        "contract_text_changed_needs_review",
                        true,
                        "ensures clause text changed (textual difference only; manual/proof review required)".to_string(),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                if ff.requires_clauses != tf.requires_clauses {
                    text_changed_count += 1;
                    push_change(
                        cid,
                        "contract_text_changed_needs_review",
                        true,
                        "requires clause text changed (textual difference only; manual/proof review required)".to_string(),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                if ff.type_invariants != tf.type_invariants {
                    text_changed_count += 1;
                    push_change(
                        cid,
                        "contract_text_changed_needs_review",
                        true,
                        "linked type invariants changed (textual difference only; manual/proof review required)".to_string(),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                if ff.totality != tf.totality {
                    totality_shifted_count += 1;
                    push_change(
                        cid,
                        "totality_changed",
                        tf.totality.as_deref() != Some("total"),
                        format!(
                            "totality changed: {:?} -> {:?}",
                            ff.totality, tf.totality
                        ),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                let f_trust: BTreeSet<&str> = ff.explicit_trust.iter().map(String::as_str).collect();
                let t_trust: BTreeSet<&str> = tf.explicit_trust.iter().map(String::as_str).collect();
                let added_trust: Vec<&str> = t_trust.difference(&f_trust).copied().collect();
                let removed_trust: Vec<&str> = f_trust.difference(&t_trust).copied().collect();
                if !added_trust.is_empty() {
                    trust_shifted_count += 1;
                    push_change(
                        cid,
                        "trust_assumption_added",
                        true,
                        format!("new trust assumption(s): {}", added_trust.join(", ")),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                if !removed_trust.is_empty() {
                    trust_shifted_count += 1;
                    push_change(
                        cid,
                        "trust_assumption_removed",
                        false,
                        format!("removed trust assumption(s): {}", removed_trust.join(", ")),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
                if ff.proof_status != tf.proof_status {
                    proof_shifted_count += 1;
                    push_change(
                        cid,
                        "proof_status_changed",
                        tf.proof_status != "proved",
                        format!(
                            "proof_status changed: '{}' -> '{}'",
                            ff.proof_status, tf.proof_status
                        ),
                        Some(ff.bucket.as_str()),
                        Some(tf.bucket.as_str()),
                    );
                }
            }
            (None, None) => {}
        }
    }

    let total_changes = changes.len();
    let page: Vec<JsonValue> = changes.into_iter().skip(offset).take(limit).collect();
    let next_cursor = if offset + page.len() < total_changes {
        Some(encode_bound_cursor_with_digest(
            snapshot_sha256,
            QueryOperation::CompareContracts,
            &fp,
            offset + page.len(),
        ))
    } else {
        None
    };

    let any_incomplete = from_status == CoverageStatus::Incomplete
        || to_status == CoverageStatus::Incomplete;
    let needs_review = needs_review_count > 0 || any_incomplete;

    let mut summary = JsonValue::obj();
    summary.insert(
        "alias_changes_count".into(),
        JsonValue::UInt(alias_changed_count),
    );
    summary.insert(
        "contract_text_changed_count".into(),
        JsonValue::UInt(text_changed_count),
    );
    summary.insert(
        "needs_review_count".into(),
        JsonValue::UInt(needs_review_count),
    );
    summary.insert(
        "newly_uncovered_count".into(),
        JsonValue::UInt(newly_uncovered_count),
    );
    summary.insert(
        "postcondition_removed_count".into(),
        JsonValue::UInt(post_removed_count),
    );
    summary.insert(
        "proof_status_changes_count".into(),
        JsonValue::UInt(proof_shifted_count),
    );
    summary.insert(
        "totality_changes_count".into(),
        JsonValue::UInt(totality_shifted_count),
    );
    summary.insert(
        "total_changes".into(),
        JsonValue::UInt(total_changes as u64),
    );
    summary.insert(
        "trust_changes_count".into(),
        JsonValue::UInt(trust_shifted_count),
    );

    let mut data = JsonValue::obj();
    data.insert("changes".into(), JsonValue::Arr(page));
    data.insert("from_counts".into(), from_cov.counts.to_json());
    data.insert(
        "from_coverage_status".into(),
        JsonValue::from_str(from_status.as_str()),
    );
    data.insert(
        "from_evidence_identity".into(),
        JsonValue::from_str(&from_cov.evidence_identity),
    );
    data.insert("from_version".into(), JsonValue::from_str(&from_pkg.version));
    data.insert("needs_review".into(), JsonValue::Bool(needs_review));
    data.insert("next_cursor".into(), JsonValue::from_opt_str(&next_cursor));
    data.insert("package_id".into(), JsonValue::from_str(&req.package_id));
    data.insert("summary".into(), JsonValue::Obj(summary));
    data.insert("to_counts".into(), to_cov.counts.to_json());
    data.insert(
        "to_coverage_status".into(),
        JsonValue::from_str(to_status.as_str()),
    );
    data.insert(
        "to_evidence_identity".into(),
        JsonValue::from_str(&to_cov.evidence_identity),
    );
    data.insert("to_version".into(), JsonValue::from_str(&to_pkg.version));
    data.insert("total_changes".into(), JsonValue::UInt(total_changes as u64));

    let reason = if any_incomplete {
        QueryReason::CoverageIncomplete
    } else {
        QueryReason::Ok
    };
    let next_action = if needs_review {
        QueryNextAction {
            kind: "review_contract_diff",
            target: Some(req.package_id.clone()),
            requires_human: true,
            summary: "Review contract text changes, removed postconditions, newly uncovered functions, alias shifts, and completeness changes (textual diff only; manual or proof review required).".to_string(),
        }
    } else {
        QueryNextAction {
            kind: "none",
            target: Some(req.package_id.clone()),
            requires_human: false,
            summary: "No contract coverage regressions or review items detected between these complete inventories.".to_string(),
        }
    };

    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation: QueryOperation::CompareContracts,
        catalog_schema: snapshot.schema,
        catalog_mode: snapshot.catalog_mode,
        admission_authoritative: snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: snapshot.snapshot_id.clone(),
        ok: true,
        outcome: QueryOutcome::Ok,
        reason,
        synthetic_included: from_pkg.synthetic || to_pkg.synthetic,
        proof_scope: QueryProofScope::conservative(false),
        next_action,
        data: JsonValue::Obj(data),
    }
}

// ============================================================================
// Reusable Compatibility Corpus (18 baseline + contract coverage cases)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusCaseResult {
    pub id: &'static str,
    pub case_type: &'static str,
    pub passed: bool,
    pub expected: &'static str,
    pub actual: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusReport {
    pub schema: u32,
    pub kind: &'static str,
    pub snapshot_id: String,
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub all_passed: bool,
    pub cases: Vec<CorpusCaseResult>,
}

pub fn evaluate_compatibility_corpus(snapshot: &CatalogSnapshot) -> CorpusReport {
    let ref_impl = snapshot.reference_impl_id.as_str();
    let synth_impl = "synth/rattle-alt-llvm@0.1.0-synth";
    let mut cases = Vec::new();

    // 1. pos-csv-export-linux
    {
        let r = query_search(
            snapshot,
            &SearchQuery {
                capability: Some("csv-export".into()),
                target_platform: Some("x86_64-linux".into()),
                ..SearchQuery::default()
            },
        );
        let ok = r.outcome == QueryOutcome::Ok
            && r.reason == QueryReason::Ok
            && r.to_json_value()
                .to_json_compact()
                .contains("\"package_id\":\"shed/csv\"");
        cases.push(CorpusCaseResult {
            id: "pos-csv-export-linux",
            case_type: "positive",
            passed: ok,
            expected: "ok / ok matching shed/csv",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "CSV export matches shed/csv@0.1.0 on x86_64-linux".into(),
        });
    }

    // 2. pos-csv-example
    {
        let r = query_example(
            snapshot,
            &ExampleQuery {
                package_id: "shed/csv".into(),
                version: Some("0.1.0".into()),
                export: Some("csv".into()),
                include_synthetic: false,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Ok
            && compact.contains("\"expected_output_bytes_len\":107")
            && compact.contains("13b0d3a90d2e2710807c5a3e572b0be46642a579aae37ad76a25141973b89a61");
        cases.push(CorpusCaseResult {
            id: "pos-csv-example",
            case_type: "positive",
            passed: ok,
            expected: "ok / 107B sha256=13b0d3a9...",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Grounded 107-byte CSV smoke example with formula_risk check".into(),
        });
    }

    // 3. pos-money-inspect
    {
        let r = query_inspect(
            snapshot,
            &InspectQuery {
                package_id: "shed/money".into(),
                version: Some("0.1.0".into()),
                include_synthetic: false,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Ok
            && r.catalog_mode == CatalogMode::FixtureDemo
            && !r.admission_authoritative
            && compact.contains("\"contract_items\":122")
            && compact.contains("\"review_level\":null")
            && compact.contains("\"illustrative_review_level\":\"Tested\"")
            && compact.contains("\"admitted\":false")
            && compact.contains("\"fixture\":true")
            && compact.contains("\"grounded_in_real_inputs\":true")
            && compact.contains("\"pure_rattle\":true");
        cases.push(CorpusCaseResult {
            id: "pos-money-inspect",
            case_type: "positive",
            passed: ok,
            expected: "ok / 122 contract items, fixture-demo, illustrative Tested, review_level=null",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Money demo metadata keeps illustrative review level distinct from admission".into(),
        });
    }

    // 4. pos-minireport-evidence
    {
        let r = query_evidence(
            snapshot,
            &EvidenceQuery {
                package_id: "demo/mini-report".into(),
                version: Some("0.1.0".into()),
                impl_id: None,
                target_platform: Some("x86_64-linux".into()),
                include_synthetic: true,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Ok
            && r.synthetic_included
            && compact.contains("\"shared_fmt\"")
            && compact.contains("\"unused_audit\"");
        cases.push(CorpusCaseResult {
            id: "pos-minireport-evidence",
            case_type: "positive",
            passed: ok,
            expected: "ok / synthetic=true with private helpers in closure",
            actual: format!("{} / synthetic={}", r.outcome.as_str(), r.synthetic_included),
            detail: "Private helpers hidden from public inspect remain visible in evidence closure".into(),
        });
    }

    // 5. pos-compare-helper-edit
    {
        let r = query_compare(
            snapshot,
            &CompareQuery::VersionDiff {
                package_id: "demo/mini-report".into(),
                from_version: "0.1.0".into(),
                to_version: "0.1.1".into(),
                include_synthetic: true,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Ok
            && compact.contains("\"helper_only_invalidation\":true")
            && compact.contains("\"shared_fmt\"");
        cases.push(CorpusCaseResult {
            id: "pos-compare-helper-edit",
            case_type: "positive",
            passed: ok,
            expected: "ok / helper_only_invalidation=true",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "1-byte helper mutation invalidates evidence despite identical public contract".into(),
        });
    }

    // 6. pos-compare-impls-money
    {
        let r = query_compare(
            snapshot,
            &CompareQuery::ImplDiff {
                left: CompareEndpoint {
                    package_id: "shed/money".into(),
                    version: Some("0.1.0".into()),
                    impl_id: Some(ref_impl.into()),
                    target_platform: Some("x86_64-linux".into()),
                },
                right: CompareEndpoint {
                    package_id: "shed/money".into(),
                    version: Some("0.1.0".into()),
                    impl_id: Some(synth_impl.into()),
                    target_platform: Some("x86_64-linux".into()),
                },
                include_synthetic: true,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Ok
            && compact.contains("\"behavioral_divergence\":true")
            && compact.contains("\"missing_checker_right\":true");
        cases.push(CorpusCaseResult {
            id: "pos-compare-impls-money",
            case_type: "positive",
            passed: ok,
            expected: "ok / behavioral_divergence=true, missing_checker_right=true",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Cross-impl diff distinguishes reference vs synthetic LLVM implementation".into(),
        });
    }

    // 7. neg-csv-import
    {
        let r = query_search(
            snapshot,
            &SearchQuery {
                capability: Some("csv-import".into()),
                ..SearchQuery::default()
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::NoMatch
            && r.reason == QueryReason::UnsupportedCapability
            && compact.contains("\"package_id\":\"shed/csv\"");
        cases.push(CorpusCaseResult {
            id: "neg-csv-import",
            case_type: "negative",
            passed: ok,
            expected: "no_match / unsupported_capability (shed/csv rejected)",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Writer-only shed/csv is never substituted for csv-import".into(),
        });
    }

    // 8. neg-parquet-unknown
    {
        let r = query_search(
            snapshot,
            &SearchQuery {
                capability: Some("parquet-import".into()),
                ..SearchQuery::default()
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::NoMatch
            && r.reason == QueryReason::UnknownCapability
            && compact.contains("\"rejected_candidates\":[]");
        cases.push(CorpusCaseResult {
            id: "neg-parquet-unknown",
            case_type: "negative",
            passed: ok,
            expected: "no_match / unknown_capability",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Unknown capability is distinct from unsupported_capability".into(),
        });
    }

    // 9. neg-csv-windows-gap
    {
        let r = query_search(
            snapshot,
            &SearchQuery {
                capability: Some("csv-export".into()),
                target_platform: Some("x86_64-windows".into()),
                ..SearchQuery::default()
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Blocked
            && r.reason == QueryReason::MissingEvidence
            && compact.contains("\"platform_gap\":true");
        cases.push(CorpusCaseResult {
            id: "neg-csv-windows-gap",
            case_type: "negative",
            passed: ok,
            expected: "blocked / missing_evidence (platform_gap=true)",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Linux evidence is never inherited for x86_64-windows".into(),
        });
    }

    // 10. neg-xlsx-civil-hold
    {
        let r = query_explain(
            snapshot,
            &ExplainQuery {
                package_id: "shed/xlsx".into(),
                version: Some("0.1.0".into()),
                target_platform: None,
                impl_id: None,
                include_synthetic: false,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Blocked
            && r.reason == QueryReason::HumanReviewRequired
            && compact.contains("\"shortest_path\":[\"shed/xlsx\",\"shed/civil\"]")
            && r.next_action.requires_human;
        cases.push(CorpusCaseResult {
            id: "neg-xlsx-civil-hold",
            case_type: "negative",
            passed: ok,
            expected: "blocked / human_review_required [shed/xlsx, shed/civil]",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Strict mode surfaces transitive human hold on unlisted shed/civil".into(),
        });
    }

    // 11. neg-civil-direct-inspect
    {
        let r_civil = query_inspect(
            snapshot,
            &InspectQuery {
                package_id: "shed/civil".into(),
                version: Some("0.1.0".into()),
                include_synthetic: false,
            },
        );
        let r_missing = query_inspect(
            snapshot,
            &InspectQuery {
                package_id: "shed/nonexistent".into(),
                version: Some("0.1.0".into()),
                include_synthetic: false,
            },
        );
        let ok = r_civil.outcome == QueryOutcome::NotFound
            && render_query_response_json(&r_civil) == render_query_response_json(&r_missing);
        cases.push(CorpusCaseResult {
            id: "neg-civil-direct-inspect",
            case_type: "negative",
            passed: ok,
            expected: "not_found byte-identical to unknown package",
            actual: format!("{} / identical={}", r_civil.outcome.as_str(), ok),
            detail: "Direct inspect exposes zero existence oracle for unlisted shed/civil".into(),
        });
    }

    // 12. neg-civil-direct-compare
    {
        let r = query_compare(
            snapshot,
            &CompareQuery::ImplDiff {
                left: CompareEndpoint {
                    package_id: "shed/csv".into(),
                    version: Some("0.1.0".into()),
                    impl_id: None,
                    target_platform: None,
                },
                right: CompareEndpoint {
                    package_id: "shed/civil".into(),
                    version: Some("0.1.0".into()),
                    impl_id: None,
                    target_platform: None,
                },
                include_synthetic: false,
            },
        );
        let ok = r.outcome == QueryOutcome::NotFound && r.reason == QueryReason::NotFound;
        cases.push(CorpusCaseResult {
            id: "neg-civil-direct-compare",
            case_type: "negative",
            passed: ok,
            expected: "not_found / not_found",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Unlisted shed/civil cannot be probed through compare".into(),
        });
    }

    // 13. neg-civil-direct-search
    {
        let r = query_search(
            snapshot,
            &SearchQuery {
                query: Some("civil".into()),
                include_synthetic: true,
                ..SearchQuery::default()
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = !compact.contains("shed/civil") && compact.contains("\"results\":[]");
        cases.push(CorpusCaseResult {
            id: "neg-civil-direct-search",
            case_type: "negative",
            passed: ok,
            expected: "empty results, no shed/civil leak",
            actual: format!("{} / leaked={}", r.outcome.as_str(), compact.contains("shed/civil")),
            detail: "Unlisted shed/civil never appears in public search results".into(),
        });
    }

    // 14. neg-private-helper-export
    {
        let r = query_example(
            snapshot,
            &ExampleQuery {
                package_id: "demo/mini-report".into(),
                version: Some("0.1.0".into()),
                export: Some("shared_fmt".into()),
                include_synthetic: true,
            },
        );
        let ok = r.outcome == QueryOutcome::Blocked && r.reason == QueryReason::PrivateExport;
        cases.push(CorpusCaseResult {
            id: "neg-private-helper-export",
            case_type: "negative",
            passed: ok,
            expected: "blocked / private_export",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Private helper shared_fmt cannot be fetched as a public example".into(),
        });
    }

    // 15. neg-synth-compile-only
    {
        let r = query_evidence(
            snapshot,
            &EvidenceQuery {
                package_id: "shed/csv".into(),
                version: Some("0.1.0".into()),
                impl_id: Some(synth_impl.into()),
                target_platform: Some("x86_64-linux".into()),
                include_synthetic: true,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Ok
            && r.synthetic_included
            && !r.proof_scope.claims_verified
            && compact.contains("\"parse_build\":\"pass\"")
            && compact.contains("\"contract_check\":\"unsupported\"")
            && compact.contains("\"checker_id\":null");
        cases.push(CorpusCaseResult {
            id: "neg-synth-compile-only",
            case_type: "negative",
            passed: ok,
            expected: "parse_build=pass, contract_check=unsupported, checker_id=null",
            actual: format!("{} / claims_verified={}", r.outcome.as_str(), r.proof_scope.claims_verified),
            detail: "Compile-only second implementation never inherits proof status".into(),
        });
    }

    // 16. neg-synth-behavioral-diff
    {
        let r = query_explain(
            snapshot,
            &ExplainQuery {
                package_id: "shed/money".into(),
                version: Some("0.1.0".into()),
                target_platform: Some("x86_64-linux".into()),
                impl_id: Some(synth_impl.into()),
                include_synthetic: true,
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.outcome == QueryOutcome::Blocked
            && r.reason == QueryReason::BehavioralDivergence
            && compact.contains("\"behavioral_divergence\":true")
            && compact.contains("\"missing_checker\":true");
        cases.push(CorpusCaseResult {
            id: "neg-synth-behavioral-diff",
            case_type: "negative",
            passed: ok,
            expected: "blocked / behavioral_divergence + missing_checker=true",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Surfaces synthetic rounding divergence and missing checker explicitly".into(),
        });
    }

    // 17. neg-badge-check
    {
        let bad_rejected = validate_review_level_label(Some("Verified")).is_err()
            && validate_review_level_label(Some("Gold")).is_err()
            && validate_review_level_label(Some("Safe")).is_err()
            && validate_review_level_label(Some("Listed")).is_ok()
            && validate_review_level_label(Some("Tested")).is_ok()
            && validate_review_level_label(Some("Proved")).is_ok()
            && validate_review_level_label(None).is_ok()
            && snapshot.validate().is_ok();
        cases.push(CorpusCaseResult {
            id: "neg-badge-check",
            case_type: "negative",
            passed: bad_rejected,
            expected: "rejects custom badges; allows only null/Listed/Tested/Proved",
            actual: format!("passed={}", bad_rejected),
            detail: "Enforces strict tools/shed/AGENTS.md public review levels".into(),
        });
    }

    // 18. neg-mcp-invalid-arg
    {
        let allowed = &["package_id", "version"];
        let rejected = validate_query_field_name("manifest_path", allowed).is_err()
            && validate_query_field_name("url", allowed).is_err()
            && validate_query_field_name("command", allowed).is_err()
            && validate_query_field_name("files", allowed).is_err()
            && validate_query_field_name("package_id", allowed).is_ok();
        cases.push(CorpusCaseResult {
            id: "neg-mcp-invalid-arg",
            case_type: "negative",
            passed: rejected,
            expected: "rejects manifest_path, url, command, files",
            actual: format!("passed={}", rejected),
            detail: "Shared input validator rejects paths, URLs, commands, and uploads".into(),
        });
    }

    // 19. pos-contracts-complete-and-missing
    {
        let r_missing = query_contracts(
            snapshot,
            &ContractsQuery {
                package_id: "shed/csv".into(),
                version: Some("0.1.0".into()),
                ..ContractsQuery::default()
            },
        );
        let r_demo = query_contracts(
            snapshot,
            &ContractsQuery {
                package_id: "demo/mini-report".into(),
                version: Some("0.1.0".into()),
                include_synthetic: true,
                ..ContractsQuery::default()
            },
        );
        let ok = r_missing.outcome == QueryOutcome::Blocked
            && r_missing.reason == QueryReason::CoverageMissing
            && r_demo.outcome == QueryOutcome::Ok
            && r_demo.reason == QueryReason::Ok
            && r_demo
                .to_json_value()
                .to_json_compact()
                .contains("\"coverage_status\":\"complete\"");
        cases.push(CorpusCaseResult {
            id: "pos-contracts-complete-and-missing",
            case_type: "positive",
            passed: ok,
            expected: "missing coverage blocked on shed/csv; complete returned on demo/mini-report@0.1.0",
            actual: format!(
                "csv={} / {}, demo={} / {}",
                r_missing.outcome.as_str(),
                r_missing.reason.as_str(),
                r_demo.outcome.as_str(),
                r_demo.reason.as_str()
            ),
            detail: "Distinguishes missing coverage from complete coverage inventory".into(),
        });
    }

    // 20. pos-gaps-incomplete-and-total-only
    {
        let r = query_gaps(
            snapshot,
            &GapsQuery {
                package_id: "demo/mini-report".into(),
                version: Some("0.1.1".into()),
                include_synthetic: true,
                ..GapsQuery::default()
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.ok
            && r.outcome == QueryOutcome::Ok
            && r.reason == QueryReason::CoverageIncomplete
            && compact.contains("\"coverage_status\":\"incomplete\"")
            && compact.contains("missing_postcondition")
            && compact.contains("unknown_exports");
        cases.push(CorpusCaseResult {
            id: "pos-gaps-incomplete-and-total-only",
            case_type: "positive",
            passed: ok,
            expected: "ok / coverage_incomplete with missing_postcondition and unknown_exports",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Surfaces incomplete scan reasons, unknown exports, and uncovered functions".into(),
        });
    }

    // 21. pos-compare-contracts-drift
    {
        let r = query_compare_contracts(
            snapshot,
            &CompareContractsQuery {
                package_id: "demo/mini-report".into(),
                from_version: "0.1.0".into(),
                to_version: "0.1.1".into(),
                include_synthetic: true,
                ..CompareContractsQuery::default()
            },
        );
        let compact = r.to_json_value().to_json_compact();
        let ok = r.ok
            && r.outcome == QueryOutcome::Ok
            && compact.contains("contract_text_changed_needs_review")
            && compact.contains("postcondition_removed")
            && compact.contains("newly_uncovered_function")
            && !compact.to_ascii_lowercase().contains("formal weakening");
        cases.push(CorpusCaseResult {
            id: "pos-compare-contracts-drift",
            case_type: "positive",
            passed: ok,
            expected: "reports text change, removed postcondition, newly uncovered; zero 'formal weakening' claims",
            actual: format!("{} / {}", r.outcome.as_str(), r.reason.as_str()),
            detail: "Compares two release inventories accurately without claiming formal weakening".into(),
        });
    }

    // 22. neg-stale-cursor-binding
    {
        let p1 = query_search(
            snapshot,
            &SearchQuery {
                include_synthetic: true,
                limit: Some(1),
                ..SearchQuery::default()
            },
        );
        let cursor = match &p1.data {
            JsonValue::Obj(m) => match m.get("next_cursor") {
                Some(JsonValue::Str(s)) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        };
        let bad = query_search(
            snapshot,
            &SearchQuery {
                query: Some("csv".into()),
                include_synthetic: true,
                limit: Some(1),
                cursor,
                ..SearchQuery::default()
            },
        );
        let ok = bad.outcome == QueryOutcome::InvalidRequest
            && bad.reason == QueryReason::StaleCursor;
        cases.push(CorpusCaseResult {
            id: "neg-stale-cursor-binding",
            case_type: "negative",
            passed: ok,
            expected: "invalid_request / stale_cursor when query filters change",
            actual: format!("{} / {}", bad.outcome.as_str(), bad.reason.as_str()),
            detail: "Pagination cursors are bound to snapshot SHA-256, operation, and query filters".into(),
        });
    }

    // 23. neg-contracts-unlisted-nondisclosure
    {
        let unlisted = query_contracts(
            snapshot,
            &ContractsQuery {
                package_id: "shed/civil".into(),
                ..ContractsQuery::default()
            },
        );
        let nonexistent = query_contracts(
            snapshot,
            &ContractsQuery {
                package_id: "nonexistent/missing-pkg".into(),
                ..ContractsQuery::default()
            },
        );
        let unlisted_g = query_gaps(
            snapshot,
            &GapsQuery {
                package_id: "shed/civil".into(),
                ..GapsQuery::default()
            },
        );
        let nonexistent_g = query_gaps(
            snapshot,
            &GapsQuery {
                package_id: "nonexistent/missing-pkg".into(),
                ..GapsQuery::default()
            },
        );
        let ok = unlisted.outcome == QueryOutcome::NotFound
            && unlisted == nonexistent
            && unlisted_g.outcome == QueryOutcome::NotFound
            && unlisted_g == nonexistent_g;
        cases.push(CorpusCaseResult {
            id: "neg-contracts-unlisted-nondisclosure",
            case_type: "negative",
            passed: ok,
            expected: "byte-identical not_found for unlisted shed/civil and nonexistent package",
            actual: format!("contracts_eq={} gaps_eq={}", unlisted == nonexistent, unlisted_g == nonexistent_g),
            detail: "Unlisted packages are indistinguishable from nonexistent packages across contracts and gaps".into(),
        });
    }

    let total = cases.len();
    let passed = cases.iter().filter(|c| c.passed).count();
    let failed = total - passed;
    CorpusReport {
        schema: CORPUS_SCHEMA,
        kind: CORPUS_KIND,
        snapshot_id: snapshot.snapshot_id.clone(),
        total,
        passed,
        failed,
        all_passed: failed == 0,
        cases,
    }
}

pub fn render_corpus_json(report: &CorpusReport) -> String {
    let mut m = JsonValue::obj();
    m.insert("all_passed".into(), JsonValue::Bool(report.all_passed));
    m.insert(
        "cases".into(),
        JsonValue::Arr(
            report
                .cases
                .iter()
                .map(|c| {
                    let mut cm = JsonValue::obj();
                    cm.insert("actual".into(), JsonValue::from_str(&c.actual));
                    cm.insert("case_type".into(), JsonValue::from_str(c.case_type));
                    cm.insert("detail".into(), JsonValue::from_str(&c.detail));
                    cm.insert("expected".into(), JsonValue::from_str(c.expected));
                    cm.insert("id".into(), JsonValue::from_str(c.id));
                    cm.insert("passed".into(), JsonValue::Bool(c.passed));
                    JsonValue::Obj(cm)
                })
                .collect(),
        ),
    );
    m.insert("failed".into(), JsonValue::UInt(report.failed as u64));
    m.insert("kind".into(), JsonValue::from_str(report.kind));
    m.insert("passed".into(), JsonValue::UInt(report.passed as u64));
    m.insert("schema".into(), JsonValue::UInt(report.schema as u64));
    m.insert("snapshot_id".into(), JsonValue::from_str(&report.snapshot_id));
    m.insert("total".into(), JsonValue::UInt(report.total as u64));
    JsonValue::Obj(m).to_json_pretty()
}

pub fn render_corpus_text(report: &CorpusReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "shed catalog compatibility corpus ({}) snapshot={} {}/{} passed\n",
        if report.all_passed { "PASS" } else { "FAIL" },
        report.snapshot_id,
        report.passed,
        report.total
    ));
    for c in &report.cases {
        out.push_str(&format!(
            "  [{}] {} ({}) — {} (actual: {})\n",
            if c.passed { "PASS" } else { "FAIL" },
            c.id,
            c.case_type,
            c.expected,
            c.actual
        ));
    }
    out
}
