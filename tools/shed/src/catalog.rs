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

pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 25;
pub const MAX_RESPONSE_BYTES: usize = 65_536;
pub const MAX_QUERY_TEXT_BYTES: usize = 256;
pub const MAX_CURSOR_BYTES: usize = 128;

pub const ALLOWED_REVIEW_LEVEL_LABELS: [&str; 3] = ["Listed", "Tested", "Proved"];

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
        }
    }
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
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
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
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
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
    pub subdir: String,
    pub archive_sha256: Option<String>,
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
}

impl DependencyEdge {
    pub fn to_json(&self) -> JsonValue {
        let mut m = JsonValue::obj();
        m.insert("package_id".into(), JsonValue::from_str(&self.package_id));
        m.insert("source".into(), JsonValue::from_str(&self.source));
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRelease {
    pub package_id: String,
    pub version: String,
    pub summary: String,
    pub admitted: bool,
    pub listed: bool,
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
    pub default_export: String,
    pub public_exports: Vec<PublicExport>,
    pub private_helpers: Vec<PrivateHelper>,
    pub capabilities: PackageCapabilities,
    pub limitations: Vec<String>,
    pub dependencies: Vec<DependencyEdge>,
    pub examples: Vec<CheckedExample>,
    pub evidence_summary: EvidenceSummary,
    pub implementations: Vec<ImplVerdictRecord>,
    pub blocker_refs: Vec<String>,
}

impl PackageRelease {
    pub fn is_visible_in_mode(&self, mode: CatalogMode) -> bool {
        match mode {
            CatalogMode::FixtureDemo => self.demo_visible,
            CatalogMode::PublicDeployed => self.admitted && self.listed,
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
            "blocker_refs".into(),
            JsonValue::str_array(&self.blocker_refs),
        );
        m.insert("capabilities".into(), self.capabilities.to_json());
        m.insert(
            "default_export".into(),
            JsonValue::from_str(&self.default_export),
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
        m.insert("capabilities".into(), self.capabilities.to_json());
        m.insert(
            "default_export".into(),
            JsonValue::from_str(&self.default_export),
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
            JsonValue::UInt(self.private_helpers.len() as u64),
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
    pub capabilities: Vec<CapabilityDef>,
    pub implementations: Vec<CompilerImplementation>,
    pub packages: Vec<PackageRelease>,
}

impl CatalogSnapshot {
    /// Strict snapshot invariant check. Rejects invalid schema, bad badges,
    /// inherited verdicts, duplicate IDs, missing reference impl, review levels on unlisted entries,
    /// and any synthetic/fixture/unadmitted/unconsented entry in `PublicDeployed` mode.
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
        if self.catalog_mode == CatalogMode::PublicDeployed {
            if self.synthetic_data_present {
                return Err(
                    "public-deployed snapshot must have synthetic_data_present = false".to_string(),
                );
            }
            for ev in &self.source_evidence {
                if ev.synthetic {
                    return Err(format!(
                        "public-deployed snapshot must not contain synthetic source_evidence '{}'",
                        ev.evidence_id
                    ));
                }
            }
        }
        let mut impl_ids = BTreeSet::new();
        for imp in &self.implementations {
            if self.catalog_mode == CatalogMode::PublicDeployed && imp.synthetic {
                return Err(format!(
                    "public-deployed snapshot must not contain synthetic implementation '{}'",
                    imp.impl_id
                ));
            }
            if !impl_ids.insert(imp.impl_id.as_str()) {
                return Err(format!("duplicate implementation id '{}'", imp.impl_id));
            }
        }
        if !impl_ids.contains(self.reference_impl_id.as_str()) {
            return Err(format!(
                "reference_impl_id '{}' not found in implementations",
                self.reference_impl_id
            ));
        }
        let mut seen_releases = BTreeSet::new();
        for pkg in &self.packages {
            let key = (pkg.package_id.as_str(), pkg.version.as_str());
            if !seen_releases.insert(key) {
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
            if self.catalog_mode == CatalogMode::PublicDeployed {
                if pkg.synthetic {
                    return Err(format!(
                        "public-deployed snapshot must not contain synthetic package '{}@{}'",
                        pkg.package_id, pkg.version
                    ));
                }
                if pkg.fixture {
                    return Err(format!(
                        "public-deployed snapshot must not contain fixture package '{}@{}'",
                        pkg.package_id, pkg.version
                    ));
                }
                if !pkg.admitted || !pkg.listed {
                    return Err(format!(
                        "public-deployed snapshot must not contain unadmitted/unlisted package '{}@{}'",
                        pkg.package_id, pkg.version
                    ));
                }
                if pkg.illustrative_review_level.is_some() {
                    return Err(format!(
                        "public-deployed snapshot package '{}@{}' must have illustrative_review_level = null",
                        pkg.package_id, pkg.version
                    ));
                }
                if !pkg.attributes.maintainer.consent_recorded {
                    return Err(format!(
                        "public-deployed snapshot package '{}@{}' requires consent_recorded = true",
                        pkg.package_id, pkg.version
                    ));
                }
                if pkg.review_level.is_none() {
                    return Err(format!(
                        "public-deployed snapshot package '{}@{}' requires an explicit review_level",
                        pkg.package_id, pkg.version
                    ));
                }
                if pkg
                    .admission_evidence_ref
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                    || pkg.evidence_summary.evidence_refs.is_empty()
                {
                    return Err(format!(
                        "public-deployed snapshot package '{}@{}' requires explicit admission_evidence_ref and non-empty evidence_refs",
                        pkg.package_id, pkg.version
                    ));
                }
                for ex in &pkg.examples {
                    if ex.synthetic {
                        return Err(format!(
                            "public-deployed snapshot package '{}@{}' must not contain synthetic example '{}'",
                            pkg.package_id, pkg.version, ex.example_id
                        ));
                    }
                }
            }
            for rec in &pkg.implementations {
                if self.catalog_mode == CatalogMode::PublicDeployed && rec.synthetic {
                    return Err(format!(
                        "public-deployed snapshot package '{}@{}' must not contain synthetic verdict '{}'",
                        pkg.package_id, pkg.version, rec.impl_id
                    ));
                }
                if rec.inherited_from.is_some() {
                    return Err(format!(
                        "verdict record for '{}@{}' on '{}' violates non-inheritance (inherited_from must be null)",
                        pkg.package_id, pkg.version, rec.impl_id
                    ));
                }
                if rec.checker_id.is_none() && rec.verdicts.contract_check == VerdictState::Pass {
                    return Err(format!(
                        "verdict record for '{}@{}' on '{}' claims contract_check=pass with checker_id=null",
                        pkg.package_id, pkg.version, rec.impl_id
                    ));
                }
                if !impl_ids.contains(rec.impl_id.as_str()) {
                    return Err(format!(
                        "verdict record for '{}@{}' references unknown implementation '{}'",
                        pkg.package_id, pkg.version, rec.impl_id
                    ));
                }
            }
        }
        Ok(())
    }

    /// Produces the strict public projection suitable for deployed serving.
    /// Drops all synthetic, fixture, and unadmitted/unlisted records and sets
    /// `catalog_mode = PublicDeployed`.
    pub fn to_public_projection(&self) -> CatalogSnapshot {
        let source_evidence = self
            .source_evidence
            .iter()
            .filter(|e| !e.synthetic)
            .cloned()
            .collect();
        let implementations = self
            .implementations
            .iter()
            .filter(|i| !i.synthetic)
            .cloned()
            .collect();
        let packages = self
            .packages
            .iter()
            .filter(|p| !p.synthetic && !p.fixture && p.admitted && p.listed)
            .map(|p| {
                let mut cloned = p.clone();
                cloned.illustrative_review_level = None;
                cloned.demo_visible = false;
                cloned.examples.retain(|e| !e.synthetic);
                cloned.implementations.retain(|r| !r.synthetic);
                cloned
            })
            .collect();
        CatalogSnapshot {
            schema: self.schema,
            kind: self.kind.clone(),
            catalog_mode: CatalogMode::PublicDeployed,
            snapshot_id: self.snapshot_id.clone(),
            generated_at: self.generated_at.clone(),
            synthetic_data_present: false,
            reference_impl_id: self.reference_impl_id.clone(),
            review_levels_allowed: self.review_levels_allowed.clone(),
            source_evidence,
            capabilities: self.capabilities.clone(),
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
            summary: "Verify the package ID and version via catalog search; unlisted candidates and unknown packages are not directly readable.".to_string(),
        },
        data: JsonValue::Null,
    }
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
    let offset: usize = match req.cursor.as_deref() {
        None | Some("") => 0,
        Some(raw) => match raw.strip_prefix("offset:").and_then(|n| n.parse::<usize>().ok()) {
            Some(n) => n,
            None => {
                return invalid_arg_response(
                    snapshot,
                    QueryOperation::Search,
                    "invalid cursor format".to_string(),
                );
            }
        },
    };

    let impl_id = req
        .impl_id
        .as_deref()
        .unwrap_or(snapshot.reference_impl_id.as_str());
    if let Some(resp) = reject_if_synthetic_impl(
        snapshot,
        QueryOperation::Search,
        impl_id,
        req.include_synthetic,
    ) {
        return resp;
    }
    let target = req.target_platform.as_deref().unwrap_or("x86_64-linux");

    // STRICT: Only packages visible in snapshot.catalog_mode are visible to search.
    let mut listed_pkgs: Vec<&PackageRelease> = snapshot
        .packages
        .iter()
        .filter(|p| p.is_visible_in_mode(snapshot.catalog_mode))
        .filter(|p| req.include_synthetic || !p.synthetic)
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
                &matched,
                offset,
                limit,
                impl_id,
                target,
                Some(cap),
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
        &matched,
        offset,
        limit,
        impl_id,
        target,
        None,
        Vec::new(),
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
    matched: &[&PackageRelease],
    offset: usize,
    limit: usize,
    impl_id: &str,
    target: &str,
    capability: Option<&str>,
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
        Some(format!("offset:{}", offset + page.len()))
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
                "capabilities".into(),
                JsonValue::str_array(&p.capabilities.supported),
            );
            m.insert(
                "default_export".into(),
                JsonValue::from_str(&p.default_export),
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
                    target: Some(format!("{}#{}", pkg.package_id, pkg.default_export)),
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
                    || (pkg.default_export == exp && visible_examples.len() == 1)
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
    for helper in &pkg.private_helpers {
        closure.push(helper.to_evidence_json());
    }

    let mut data = JsonValue::obj();
    data.insert("admitted".into(), JsonValue::Bool(pkg.admitted));
    data.insert(
        "assumptions_remaining".into(),
        JsonValue::str_array(&pkg.evidence_summary.assumptions_remaining),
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
        JsonValue::Arr(
            pkg.private_helpers
                .iter()
                .map(|h| h.to_evidence_json())
                .collect(),
        ),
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

            let helper_only_invalidation = !changed_helpers.is_empty()
                && !public_exports_changed
                && !contract_lock_changed;
            let reverification_required = archive_changed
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
            data.insert(
                "contract_lock_changed".into(),
                JsonValue::Bool(contract_lock_changed),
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

    let (outcome, reason, ok, shortest_path, next_action) = if let Some(first) = dep_blockers.first() {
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
    data.insert("blockers".into(), JsonValue::Arr(blocker_values));
    data.insert("build_order".into(), JsonValue::str_array(&build_order));
    data.insert("impl_id".into(), JsonValue::from_str(impl_id));
    data.insert("package_id".into(), JsonValue::from_str(&root.package_id));
    data.insert("platform_gap".into(), JsonValue::Bool(platform_gap));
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

    let (ok, outcome, reason, next_action) = if let Some(b) = dep_blockers.first() {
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
// Reusable 18-Case Compatibility Corpus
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
