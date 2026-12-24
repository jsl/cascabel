//! Narrow offline curator recipe, admission receipt, and shadow-mode triage workflow.
//!
//! Promotes only the lean, high-value invariants from the B3/B4/C1/C4 explorations directly into
//! `tools/shed` without adding dependencies, a live watcher, or any signing/approval bypass:
//!
//! 1. [`CuratorRecipe`]: pins upstream Git identity, authorship, explicit file deltas, legal
//!    files, and per-file notices while enforcing fail-closed invariants
//!    (`implies_author_control == false`, `implies_author_endorsement == false`,
//!    `authorizes_publish == false`).
//! 2. [`LifecycleLedger`]: preserves `package_id` and immutable historical pins across
//!    `unsolicited-local-curation`, `author-opted-out`, `withdrawn`, and design-only
//!    `author-adopted` transitions.
//! 3. [`AdmissionReceipt`]: integrates [`crate::evidence::TransitiveEvidenceReport`] with
//!    explicit separation between automated checks, synthetic/external reviews, maintainer
//!    consent, and local admission state, plus dynamic staleness detection
//!    ([`evaluate_receipt_freshness`]).
//! 4. [`evaluate_shadow_admission`]: runs strictly in **shadow mode** (`shadow_mode = true`,
//!    `authorizes_publish = false`, `grants_admission = false`, `actual_authorization = None`).
//!    Time alone grants nothing; mandatory human-hold triggers always hold regardless of elapsed
//!    hours.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::ShedError;
use crate::evidence::{ToolchainEvidenceBinding, TransitiveEvidenceReport};
use crate::licenses;
use crate::lockfile::{LockedPackage, SourceLock};
use crate::manifest::{CrateExportPolicy, PackageKind};
use crate::pack::legal::{is_legal_file, is_license_file};
use crate::sha256::{is_valid_sha256_hex, Sha256};

pub const CURATOR_RECIPE_SCHEMA: u64 = 1;
pub const CURATOR_RECIPE_KIND: &str = "shed-curator-recipe";
pub const ADMISSION_RECEIPT_SCHEMA: u64 = 1;
pub const ADMISSION_RECEIPT_KIND: &str = "shed-receipt";

pub const DEFAULT_NEW_PACKAGE_WAIT_HOURS: u64 = 72;
pub const DEFAULT_UPDATE_WAIT_HOURS: u64 = 24;

fn hash_field(h: &mut Sha256, label: &[u8], value: &[u8]) {
    h.update(label);
    h.update(b":");
    h.update(&(value.len() as u64).to_be_bytes());
    h.update(b":");
    h.update(value);
    h.update(b"\n");
}

fn hash_opt_field(h: &mut Sha256, label: &[u8], value: Option<&str>) {
    match value {
        Some(v) => {
            hash_field(h, label, b"some");
            hash_field(h, label, v.as_bytes());
        }
        None => hash_field(h, label, b"none"),
    }
}

fn is_valid_sha1_hex(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_safe_relative_recipe_path(path: &str) -> bool {
    if path.is_empty()
        || path.trim() != path
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
    {
        return false;
    }
    path.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn err_intake(context: &str, message: impl Into<String>) -> ShedError {
    ShedError::VerificationFailed {
        stage: "intake",
        message: format!("{}: {}", context, message.into()),
    }
}

// ---------------------------------------------------------------------------
// 1. Pinned Curator Recipe & Lifecycle Ledger
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileDeltaOrigin {
    UpstreamVerbatim,
    CuratorAdded,
    CuratorPatched,
}

impl FileDeltaOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            FileDeltaOrigin::UpstreamVerbatim => "upstream-verbatim",
            FileDeltaOrigin::CuratorAdded => "curator-added",
            FileDeltaOrigin::CuratorPatched => "curator-patched",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDeltaEntry {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub origin: FileDeltaOrigin,
    pub upstream_blob_sha1: Option<String>,
    pub patch_sha256: Option<String>,
    pub rationale: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LegalFileRole {
    License,
    Attribution,
}

impl LegalFileRole {
    pub fn as_str(self) -> &'static str {
        match self {
            LegalFileRole::License => "license",
            LegalFileRole::Attribution => "attribution",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegalFileRecord {
    pub path: String,
    pub role: LegalFileRole,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerFileNotice {
    pub path: String,
    pub copyright_notice: String,
    pub spdx_expression: String,
    pub source_notice_file: String,
    pub notice_file_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StewardshipStatus {
    UnsolicitedLocalCuration,
    AuthorOptedOut,
    Withdrawn,
    AuthorAdopted,
}

impl StewardshipStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            StewardshipStatus::UnsolicitedLocalCuration => "unsolicited-local-curation",
            StewardshipStatus::AuthorOptedOut => "author-opted-out",
            StewardshipStatus::Withdrawn => "withdrawn",
            StewardshipStatus::AuthorAdopted => "author-adopted",
        }
    }
}

/// Pinned offline curator recipe kept strictly outside `Shed.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CuratorRecipe {
    pub schema: u64,
    pub kind: String,
    pub package_id: String,
    pub version: String,
    pub upstream_repo: String,
    pub upstream_commit: String,
    pub upstream_tree_sha1: String,
    pub upstream_authors: Vec<String>,
    pub curator_id: String,
    pub implies_author_control: bool,
    pub implies_author_endorsement: bool,
    pub authorizes_publish: bool,
    pub consent_status: StewardshipStatus,
    pub file_deltas: Vec<FileDeltaEntry>,
    pub legal_files: Vec<LegalFileRecord>,
    pub per_file_notices: Vec<PerFileNotice>,
    pub archive_sha256: String,
    pub source_tree_sha256: String,
}

impl CuratorRecipe {
    /// Enforce all fail-closed curation invariants: no authorship/endorsement/publish claims,
    /// pinned SHA-1/SHA-256 digests, explicit delta provenance, bijective legal files, and
    /// complete per-file notice coverage for `.rt` / `.antt` sources.
    pub fn validate(&self) -> Result<(), ShedError> {
        let ctx = self.package_id.as_str();
        if self.schema != CURATOR_RECIPE_SCHEMA {
            return Err(err_intake(
                ctx,
                format!(
                    "unsupported curator recipe schema {} (expected {})",
                    self.schema, CURATOR_RECIPE_SCHEMA
                ),
            ));
        }
        if self.kind != CURATOR_RECIPE_KIND {
            return Err(err_intake(
                ctx,
                format!(
                    "invalid curator recipe kind '{}' (expected '{}')",
                    self.kind, CURATOR_RECIPE_KIND
                ),
            ));
        }
        if self.package_id.trim().is_empty()
            || self.version.trim().is_empty()
            || self.upstream_repo.trim().is_empty()
            || self.curator_id.trim().is_empty()
        {
            return Err(err_intake(
                ctx,
                "package_id, version, upstream_repo, and curator_id must be non-empty",
            ));
        }
        if self.upstream_authors.is_empty()
            || self.upstream_authors.iter().any(|a| a.trim().is_empty())
        {
            return Err(err_intake(
                ctx,
                "upstream_authors must contain at least one non-empty author",
            ));
        }
        if !is_valid_sha1_hex(&self.upstream_commit) {
            return Err(err_intake(
                ctx,
                "upstream_commit must be a 40-char lowercase hex SHA-1",
            ));
        }
        if !is_valid_sha1_hex(&self.upstream_tree_sha1) {
            return Err(err_intake(
                ctx,
                "upstream_tree_sha1 must be a 40-char lowercase hex SHA-1",
            ));
        }
        if !is_valid_sha256_hex(&self.archive_sha256) {
            return Err(err_intake(
                ctx,
                "archive_sha256 must be a 64-char lowercase hex SHA-256",
            ));
        }
        if !is_valid_sha256_hex(&self.source_tree_sha256) {
            return Err(err_intake(
                ctx,
                "source_tree_sha256 must be a 64-char lowercase hex SHA-256",
            ));
        }

        // Fail-closed ownership/endorsement/publish invariants.
        if self.implies_author_control {
            return Err(err_intake(
                ctx,
                "forbidden-author-control-claim: implies_author_control must be false",
            ));
        }
        if self.implies_author_endorsement {
            return Err(err_intake(
                ctx,
                "forbidden-author-endorsement-claim: implies_author_endorsement must be false",
            ));
        }
        if self.authorizes_publish {
            return Err(err_intake(
                ctx,
                "forbidden-publish-authorization: authorizes_publish must be false",
            ));
        }

        // Validate file deltas and build lookup map.
        let mut delta_map: BTreeMap<&str, &FileDeltaEntry> = BTreeMap::new();
        for d in &self.file_deltas {
            if !is_safe_relative_recipe_path(&d.path) {
                return Err(err_intake(
                    ctx,
                    format!(
                        "unsafe-file-delta-path: file delta path '{}' must be a normalized relative path without leading '/', '\\', '\\0', '.', or '..' segments",
                        d.path
                    ),
                ));
            }
            if !is_valid_sha256_hex(&d.sha256) {
                return Err(err_intake(
                    ctx,
                    format!("invalid file delta entry '{}'", d.path),
                ));
            }
            if delta_map.insert(d.path.as_str(), d).is_some() {
                return Err(err_intake(
                    ctx,
                    format!("duplicate file delta path '{}'", d.path),
                ));
            }
            match d.origin {
                FileDeltaOrigin::UpstreamVerbatim => match &d.upstream_blob_sha1 {
                    Some(b) if is_valid_sha1_hex(b) => {}
                    _ => {
                        return Err(err_intake(
                            ctx,
                            format!(
                                "upstream-verbatim file '{}' requires valid 40-hex upstream_blob_sha1",
                                d.path
                            ),
                        ));
                    }
                },
                FileDeltaOrigin::CuratorAdded => {
                    if d.rationale
                        .as_deref()
                        .map(|r| r.trim().is_empty())
                        .unwrap_or(true)
                    {
                        return Err(err_intake(
                            ctx,
                            format!("curator-added file '{}' requires non-empty rationale", d.path),
                        ));
                    }
                }
                FileDeltaOrigin::CuratorPatched => {
                    match &d.upstream_blob_sha1 {
                        Some(b) if is_valid_sha1_hex(b) => {}
                        _ => {
                            return Err(err_intake(
                                ctx,
                                format!(
                                    "curator-patched file '{}' requires valid 40-hex upstream_blob_sha1",
                                    d.path
                                ),
                            ));
                        }
                    }
                    match &d.patch_sha256 {
                        Some(p) if is_valid_sha256_hex(p) => {}
                        _ => {
                            return Err(err_intake(
                                ctx,
                                format!(
                                    "missing-patch-sha256: curator-patched file '{}' requires valid 64-hex patch_sha256",
                                    d.path
                                ),
                            ));
                        }
                    }
                    if d.rationale
                        .as_deref()
                        .map(|r| r.trim().is_empty())
                        .unwrap_or(true)
                    {
                        return Err(err_intake(
                            ctx,
                            format!(
                                "curator-patched file '{}' requires non-empty rationale",
                                d.path
                            ),
                        ));
                    }
                }
            }
        }

        // Validate legal files (at least one license + bijective with file_deltas legal paths).
        let mut legal_map: BTreeMap<&str, &LegalFileRecord> = BTreeMap::new();
        let mut has_license = false;
        for lf in &self.legal_files {
            if !is_legal_file(&lf.path) || !is_valid_sha256_hex(&lf.sha256) {
                return Err(err_intake(
                    ctx,
                    format!("invalid legal file entry '{}'", lf.path),
                ));
            }
            if legal_map.insert(lf.path.as_str(), lf).is_some() {
                return Err(err_intake(
                    ctx,
                    format!("duplicate legal file '{}'", lf.path),
                ));
            }
            match lf.role {
                LegalFileRole::License => {
                    if !is_license_file(&lf.path) {
                        return Err(err_intake(
                            ctx,
                            format!(
                                "legal-file-role-mismatch: '{}' is not a license filename (expected LICENSE, LICENCE, or COPYING)",
                                lf.path
                            ),
                        ));
                    }
                    has_license = true;
                }
                LegalFileRole::Attribution => {
                    if is_license_file(&lf.path) {
                        return Err(err_intake(
                            ctx,
                            format!(
                                "legal-file-role-mismatch: license file '{}' must have role 'license', not 'attribution'",
                                lf.path
                            ),
                        ));
                    }
                }
            }
            let Some(delta) = delta_map.get(lf.path.as_str()) else {
                return Err(err_intake(
                    ctx,
                    format!(
                        "legal-files-not-bijective: '{}' missing from file_deltas",
                        lf.path
                    ),
                ));
            };
            if delta.sha256 != lf.sha256 || delta.bytes != lf.bytes {
                return Err(err_intake(
                    ctx,
                    format!(
                        "legal-file-digest-mismatch: '{}' differs between legal_files and file_deltas",
                        lf.path
                    ),
                ));
            }
        }
        if !has_license {
            return Err(err_intake(
                ctx,
                "missing-license-file: recipe requires at least one license file",
            ));
        }
        for path in delta_map.keys() {
            if is_legal_file(path) && !legal_map.contains_key(path) {
                return Err(err_intake(
                    ctx,
                    format!(
                        "legal-files-not-bijective: delta legal file '{}' missing from legal_files",
                        path
                    ),
                ));
            }
        }

        // Validate per-file notices cover every .rt / .antt source file.
        let mut covered_sources: BTreeSet<&str> = BTreeSet::new();
        for n in &self.per_file_notices {
            if n.path.trim().is_empty()
                || n.copyright_notice.trim().is_empty()
                || n.spdx_expression.trim().is_empty()
            {
                return Err(err_intake(
                    ctx,
                    format!("incomplete per-file notice for '{}'", n.path),
                ));
            }
            if !covered_sources.insert(n.path.as_str()) {
                return Err(err_intake(
                    ctx,
                    format!("duplicate per-file notice for '{}'", n.path),
                ));
            }
            if !delta_map.contains_key(n.path.as_str()) {
                return Err(err_intake(
                    ctx,
                    format!("per-file notice references absent file '{}'", n.path),
                ));
            }
            let Some(src_lf) = legal_map.get(n.source_notice_file.as_str()) else {
                return Err(err_intake(
                    ctx,
                    format!(
                        "per-file notice for '{}' references missing legal file '{}'",
                        n.path, n.source_notice_file
                    ),
                ));
            };
            if src_lf.sha256 != n.notice_file_sha256 {
                return Err(err_intake(
                    ctx,
                    format!(
                        "notice-file-tampered: per-file notice for '{}' does not match '{}' digest",
                        n.path, n.source_notice_file
                    ),
                ));
            }
        }
        for path in delta_map.keys() {
            if (path.ends_with(".rt") || path.ends_with(".antt")) && !covered_sources.contains(path)
            {
                return Err(err_intake(
                    ctx,
                    format!(
                        "missing-per-file-notice: source file '{}' lacks a per-file notice",
                        path
                    ),
                ));
            }
        }

        Ok(())
    }

    /// Canonical SHA-256 digest of this pinned curator recipe.
    pub fn recipe_sha256(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"shed-curator-recipe-v1\n");
        hash_field(&mut h, b"schema", self.schema.to_string().as_bytes());
        hash_field(&mut h, b"kind", self.kind.as_bytes());
        hash_field(&mut h, b"package_id", self.package_id.as_bytes());
        hash_field(&mut h, b"version", self.version.as_bytes());
        hash_field(&mut h, b"upstream_repo", self.upstream_repo.as_bytes());
        hash_field(&mut h, b"upstream_commit", self.upstream_commit.as_bytes());
        hash_field(
            &mut h,
            b"upstream_tree_sha1",
            self.upstream_tree_sha1.as_bytes(),
        );
        let mut authors = self.upstream_authors.clone();
        authors.sort();
        for a in &authors {
            hash_field(&mut h, b"upstream_author", a.as_bytes());
        }
        hash_field(&mut h, b"curator_id", self.curator_id.as_bytes());
        hash_field(
            &mut h,
            b"implies_author_control",
            if self.implies_author_control {
                b"true"
            } else {
                b"false"
            },
        );
        hash_field(
            &mut h,
            b"implies_author_endorsement",
            if self.implies_author_endorsement {
                b"true"
            } else {
                b"false"
            },
        );
        hash_field(
            &mut h,
            b"authorizes_publish",
            if self.authorizes_publish {
                b"true"
            } else {
                b"false"
            },
        );
        hash_field(
            &mut h,
            b"consent_status",
            self.consent_status.as_str().as_bytes(),
        );

        let mut deltas = self.file_deltas.clone();
        deltas.sort_by(|a, b| a.path.cmp(&b.path));
        for d in &deltas {
            h.update(b"delta:\n");
            hash_field(&mut h, b"path", d.path.as_bytes());
            hash_field(&mut h, b"sha256", d.sha256.as_bytes());
            hash_field(&mut h, b"bytes", d.bytes.to_string().as_bytes());
            hash_field(&mut h, b"origin", d.origin.as_str().as_bytes());
            hash_opt_field(&mut h, b"upstream_blob_sha1", d.upstream_blob_sha1.as_deref());
            hash_opt_field(&mut h, b"patch_sha256", d.patch_sha256.as_deref());
            hash_opt_field(&mut h, b"rationale", d.rationale.as_deref());
        }

        let mut legal = self.legal_files.clone();
        legal.sort_by(|a, b| a.path.cmp(&b.path));
        for lf in &legal {
            h.update(b"legal:\n");
            hash_field(&mut h, b"path", lf.path.as_bytes());
            hash_field(&mut h, b"role", lf.role.as_str().as_bytes());
            hash_field(&mut h, b"sha256", lf.sha256.as_bytes());
            hash_field(&mut h, b"bytes", lf.bytes.to_string().as_bytes());
        }

        let mut notices = self.per_file_notices.clone();
        notices.sort_by(|a, b| a.path.cmp(&b.path));
        for n in &notices {
            h.update(b"notice:\n");
            hash_field(&mut h, b"path", n.path.as_bytes());
            hash_field(&mut h, b"copyright_notice", n.copyright_notice.as_bytes());
            hash_field(&mut h, b"spdx_expression", n.spdx_expression.as_bytes());
            hash_field(
                &mut h,
                b"source_notice_file",
                n.source_notice_file.as_bytes(),
            );
            hash_field(
                &mut h,
                b"notice_file_sha256",
                n.notice_file_sha256.as_bytes(),
            );
        }

        hash_field(&mut h, b"archive_sha256", self.archive_sha256.as_bytes());
        hash_field(
            &mut h,
            b"source_tree_sha256",
            self.source_tree_sha256.as_bytes(),
        );
        h.finalize_hex()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoricalPin {
    pub package_id: String,
    pub version: String,
    pub archive_sha256: String,
    pub source_tree_sha256: String,
    pub recipe_sha256: String,
    pub status_at_intake: StewardshipStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StewardshipEvent {
    pub from: StewardshipStatus,
    pub to: StewardshipStatus,
    pub actor: String,
    pub note: String,
    /// Ownership transfer and consent policy changes remain explicitly design-only.
    pub design_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLifecycleRecord {
    pub package_id: String,
    pub status: StewardshipStatus,
    /// Always `true`: consent policy changes & ownership transfer are design-only.
    pub design_only: bool,
    pub historical_pins: Vec<HistoricalPin>,
    pub events: Vec<StewardshipEvent>,
}

/// Append-only stewardship ledger preserving `package_id` and historical immutable pins.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LifecycleLedger {
    records: BTreeMap<String, PackageLifecycleRecord>,
}

impl LifecycleLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current_status(&self, package_id: &str) -> StewardshipStatus {
        self.records
            .get(package_id)
            .map(|r| r.status)
            .unwrap_or(StewardshipStatus::UnsolicitedLocalCuration)
    }

    pub fn record(&self, package_id: &str) -> Option<&PackageLifecycleRecord> {
        self.records.get(package_id)
    }

    /// Record a new curated intake pin. Refuses new curated intake once a package has moved to
    /// `author-opted-out`, `withdrawn`, or `author-adopted` while preserving historical pins.
    pub fn record_curated_intake(&mut self, recipe: &CuratorRecipe) -> Result<HistoricalPin, ShedError> {
        recipe.validate()?;
        match recipe.consent_status {
            StewardshipStatus::AuthorOptedOut => {
                return Err(err_intake(
                    &recipe.package_id,
                    "opt-out-refused: curated intake recipe declares author-opted-out status",
                ));
            }
            StewardshipStatus::Withdrawn => {
                return Err(err_intake(
                    &recipe.package_id,
                    "withdrawn-refused: curated intake recipe declares withdrawn status",
                ));
            }
            StewardshipStatus::UnsolicitedLocalCuration | StewardshipStatus::AuthorAdopted => {}
        }
        let rec = self
            .records
            .entry(recipe.package_id.clone())
            .or_insert_with(|| PackageLifecycleRecord {
                package_id: recipe.package_id.clone(),
                status: StewardshipStatus::UnsolicitedLocalCuration,
                design_only: true,
                historical_pins: Vec::new(),
                events: Vec::new(),
            });

        match rec.status {
            StewardshipStatus::AuthorOptedOut => {
                return Err(err_intake(
                    &recipe.package_id,
                    "opt-out-refused: new curated intake is refused after author opt-out (historical pins preserved)",
                ));
            }
            StewardshipStatus::Withdrawn => {
                return Err(err_intake(
                    &recipe.package_id,
                    "withdrawn-refused: new curated intake is refused for withdrawn package (historical pins preserved)",
                ));
            }
            StewardshipStatus::AuthorAdopted => {
                return Err(err_intake(
                    &recipe.package_id,
                    "curated-after-adoption-refused: unsolicited curated intake is refused after design-only author adoption (historical pins preserved)",
                ));
            }
            StewardshipStatus::UnsolicitedLocalCuration => {}
        }

        let recipe_sha = recipe.recipe_sha256();
        let pin = HistoricalPin {
            package_id: recipe.package_id.clone(),
            version: recipe.version.clone(),
            archive_sha256: recipe.archive_sha256.clone(),
            source_tree_sha256: recipe.source_tree_sha256.clone(),
            recipe_sha256: recipe_sha,
            status_at_intake: rec.status,
        };

        if let Some(existing) = rec
            .historical_pins
            .iter()
            .find(|p| p.version == pin.version)
        {
            if existing == &pin {
                return Ok(existing.clone());
            }
            return Err(err_intake(
                &recipe.package_id,
                format!(
                    "collision-version: version '{}' is already pinned with different immutable bytes",
                    pin.version
                ),
            ));
        }

        rec.historical_pins.push(pin.clone());
        Ok(pin)
    }

    /// Record a design-only stewardship state transition without altering any historical pin.
    pub fn transition_status(
        &mut self,
        package_id: &str,
        to: StewardshipStatus,
        actor: &str,
        note: &str,
    ) -> Result<(), ShedError> {
        if package_id.trim().is_empty() || actor.trim().is_empty() {
            return Err(err_intake(
                package_id,
                "package_id and actor must be non-empty for stewardship transitions",
            ));
        }
        let rec = self
            .records
            .entry(package_id.to_string())
            .or_insert_with(|| PackageLifecycleRecord {
                package_id: package_id.to_string(),
                status: StewardshipStatus::UnsolicitedLocalCuration,
                design_only: true,
                historical_pins: Vec::new(),
                events: Vec::new(),
            });
        let from = rec.status;
        rec.status = to;
        rec.design_only = true;
        rec.events.push(StewardshipEvent {
            from,
            to,
            actor: actor.to_string(),
            note: note.to_string(),
            design_only: true,
        });
        Ok(())
    }

    /// Confirm an immutable historical pin still matches verbatim regardless of later opt-out,
    /// withdrawal, or design-only adoption.
    pub fn verify_historical_pin(
        &self,
        package_id: &str,
        version: &str,
        archive_sha256: &str,
        source_tree_sha256: &str,
    ) -> bool {
        self.records
            .get(package_id)
            .map(|r| {
                r.historical_pins.iter().any(|p| {
                    p.package_id == package_id
                        && p.version == version
                        && p.archive_sha256 == archive_sha256
                        && p.source_tree_sha256 == source_tree_sha256
                })
            })
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// 2. Offline Admission Receipt (integrating crate::evidence)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptOrigin {
    CuratedRecipe,
    LocalSynthetic,
    LocalWorkspace,
}

impl ReceiptOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            ReceiptOrigin::CuratedRecipe => "curated-recipe",
            ReceiptOrigin::LocalSynthetic => "local-synthetic",
            ReceiptOrigin::LocalWorkspace => "local-workspace",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    NotRun,
    Pass,
    Fail,
    Blocked,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckStatus::NotRun => "not-run",
            CheckStatus::Pass => "pass",
            CheckStatus::Fail => "fail",
            CheckStatus::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LicenseTier {
    Standard,
    Additional,
    Manual,
    Deferred,
    Rejected,
}

impl LicenseTier {
    pub fn as_str(self) -> &'static str {
        match self {
            LicenseTier::Standard => "standard",
            LicenseTier::Additional => "additional",
            LicenseTier::Manual => "manual",
            LicenseTier::Deferred => "deferred",
            LicenseTier::Rejected => "rejected",
        }
    }

    pub fn from_label(label: &str) -> Self {
        match label {
            "standard" => LicenseTier::Standard,
            "additional" => LicenseTier::Additional,
            "manual" => LicenseTier::Manual,
            "deferred" => LicenseTier::Deferred,
            "rejected" => LicenseTier::Rejected,
            _ => LicenseTier::Manual,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewRecommendation {
    NotRun,
    Pass,
    Hold,
    Escalate,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentRecordStatus {
    Missing,
    Verified,
    OptedOut,
    Withdrawn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptDecisionState {
    Pending,
    Hold,
    Approved,
    Rejected,
    Withdrawn,
    Stale,
}

impl ReceiptDecisionState {
    pub fn as_str(self) -> &'static str {
        match self {
            ReceiptDecisionState::Pending => "pending",
            ReceiptDecisionState::Hold => "hold",
            ReceiptDecisionState::Approved => "approved",
            ReceiptDecisionState::Rejected => "rejected",
            ReceiptDecisionState::Withdrawn => "withdrawn",
            ReceiptDecisionState::Stale => "stale",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateProofBinding {
    pub local_name: String,
    pub crate_name: String,
    pub export: CrateExportPolicy,
    pub kind: PackageKind,
    pub const_eval: bool,
    pub local_evidence_key_sha256: String,
    pub transitive_closure_sha256: String,
    pub proof_action_key_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyProofBinding {
    pub package_id: String,
    pub version: String,
    pub archive_sha256: String,
    pub binding_sha256: String,
}

/// Complete canonical inputs bound by [`AdmissionReceipt::inputs_sha256`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptInputs {
    pub package_id: String,
    pub version: String,
    pub archive_sha256: String,
    pub source_tree_sha256: String,
    pub manifest_sha256: String,
    pub legal_files: Vec<LegalFileRecord>,
    pub recipe_sha256: Option<String>,
    pub package_binding_sha256: String,
    pub crate_proof_keys: Vec<CrateProofBinding>,
    pub dependency_keys: Vec<DependencyProofBinding>,
    pub policy_snapshot_sha256: String,
    pub toolchain_binding_sha256: String,
    pub host_triple: String,
    pub target_triple: String,
    pub compiler_sha256: String,
    pub assumptions_sha256: String,
    pub build_rules_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseScreenCheck {
    pub status: CheckStatus,
    pub tier: LicenseTier,
    pub spdx: String,
    pub legal_files_bijective: bool,
    pub undeclared_notice_issues: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRecord {
    pub status: CheckStatus,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRecord {
    pub status: CheckStatus,
    pub reviewer: Option<String>,
    pub report_sha256: Option<String>,
    pub recommendation: ReviewRecommendation,
    pub omissions: Vec<String>,
    pub synthetic_fixture: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintainerConsentRecord {
    pub status: ConsentRecordStatus,
    pub author_id: Option<String>,
    pub synthetic_fixture: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssumptionFlags {
    pub new_axioms: Vec<String>,
    pub new_unproved_modules: Vec<String>,
    pub uses_const_eval: bool,
    pub platform_drift: bool,
    pub toolchain_drift: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptChecks {
    pub license_screen: LicenseScreenCheck,
    pub contract_lock: CheckRecord,
    pub consumer_test: CheckRecord,
    pub bazel_proof: CheckRecord,
    pub external_static_review: ReviewRecord,
    pub additional_reviews: Vec<ReviewRecord>,
    pub maintainer_consent: MaintainerConsentRecord,
    pub assumptions: AssumptionFlags,
    pub categories: Vec<String>,
    pub is_update: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionReceipt {
    pub schema: u64,
    pub kind: &'static str,
    pub origin: ReceiptOrigin,
    pub curator_id: Option<String>,
    pub signed: bool,
    pub claims_verified: bool,
    pub authorizes_publish: bool,
    pub inputs_sha256: String,
    pub inputs: ReceiptInputs,
    pub checks: ReceiptChecks,
    pub decision_state: ReceiptDecisionState,
    pub decision_reviewer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshnessResult {
    pub effective_state: ReceiptDecisionState,
    pub is_stale: bool,
    pub diff_paths: Vec<String>,
}

/// Extract the `crate::licenses` review tier for a single package using the canonical JSON report.
pub fn license_tier_for_package(lock: &SourceLock, package_id: &str) -> LicenseTier {
    let (json, _) = licenses::report(lock, true);
    let needle = format!("\"id\":\"{}\"", package_id);
    if let Some(pos) = json.find(&needle) {
        let tail = &json[pos..];
        if let Some(rpos) = tail.find("\"review\":\"") {
            let after = &tail[rpos + "\"review\":\"".len()..];
            if let Some(end) = after.find('"') {
                return LicenseTier::from_label(&after[..end]);
            }
        }
    }
    if let Some(rpos) = json.find("\"review\":\"") {
        let after = &json[rpos + "\"review\":\"".len()..];
        if let Some(end) = after.find('"') {
            return LicenseTier::from_label(&after[..end]);
        }
    }
    LicenseTier::Manual
}

/// Compute canonical `inputs_sha256` over every bound receipt input field.
pub fn compute_receipt_inputs_sha256(inputs: &ReceiptInputs) -> String {
    let mut h = Sha256::new();
    h.update(b"shed-receipt-inputs-v1\n");
    hash_field(&mut h, b"package_id", inputs.package_id.as_bytes());
    hash_field(&mut h, b"version", inputs.version.as_bytes());
    hash_field(&mut h, b"archive_sha256", inputs.archive_sha256.as_bytes());
    hash_field(
        &mut h,
        b"source_tree_sha256",
        inputs.source_tree_sha256.as_bytes(),
    );
    hash_field(&mut h, b"manifest_sha256", inputs.manifest_sha256.as_bytes());

    let mut legal = inputs.legal_files.clone();
    legal.sort_by(|a, b| a.path.cmp(&b.path));
    for lf in &legal {
        h.update(b"legal:\n");
        hash_field(&mut h, b"path", lf.path.as_bytes());
        hash_field(&mut h, b"role", lf.role.as_str().as_bytes());
        hash_field(&mut h, b"sha256", lf.sha256.as_bytes());
        hash_field(&mut h, b"bytes", lf.bytes.to_string().as_bytes());
    }

    hash_opt_field(&mut h, b"recipe_sha256", inputs.recipe_sha256.as_deref());
    hash_field(
        &mut h,
        b"package_binding_sha256",
        inputs.package_binding_sha256.as_bytes(),
    );

    let mut crates = inputs.crate_proof_keys.clone();
    crates.sort_by(|a, b| a.local_name.cmp(&b.local_name));
    for c in &crates {
        h.update(b"crate:\n");
        hash_field(&mut h, b"local_name", c.local_name.as_bytes());
        hash_field(&mut h, b"crate_name", c.crate_name.as_bytes());
        hash_field(&mut h, b"export", c.export.as_str().as_bytes());
        hash_field(&mut h, b"kind", c.kind.as_str().as_bytes());
        hash_field(
            &mut h,
            b"const_eval",
            if c.const_eval { b"true" } else { b"false" },
        );
        hash_field(
            &mut h,
            b"local_evidence_key_sha256",
            c.local_evidence_key_sha256.as_bytes(),
        );
        hash_field(
            &mut h,
            b"transitive_closure_sha256",
            c.transitive_closure_sha256.as_bytes(),
        );
        hash_field(
            &mut h,
            b"proof_action_key_sha256",
            c.proof_action_key_sha256.as_bytes(),
        );
    }

    let mut deps = inputs.dependency_keys.clone();
    deps.sort_by(|a, b| a.package_id.cmp(&b.package_id));
    for d in &deps {
        h.update(b"dep:\n");
        hash_field(&mut h, b"package_id", d.package_id.as_bytes());
        hash_field(&mut h, b"version", d.version.as_bytes());
        hash_field(&mut h, b"archive_sha256", d.archive_sha256.as_bytes());
        hash_field(&mut h, b"binding_sha256", d.binding_sha256.as_bytes());
    }

    hash_field(
        &mut h,
        b"policy_snapshot_sha256",
        inputs.policy_snapshot_sha256.as_bytes(),
    );
    hash_field(
        &mut h,
        b"toolchain_binding_sha256",
        inputs.toolchain_binding_sha256.as_bytes(),
    );
    hash_field(&mut h, b"host_triple", inputs.host_triple.as_bytes());
    hash_field(&mut h, b"target_triple", inputs.target_triple.as_bytes());
    hash_field(&mut h, b"compiler_sha256", inputs.compiler_sha256.as_bytes());
    hash_field(
        &mut h,
        b"assumptions_sha256",
        inputs.assumptions_sha256.as_bytes(),
    );
    hash_field(
        &mut h,
        b"build_rules_sha256",
        inputs.build_rules_sha256.as_bytes(),
    );
    h.finalize_hex()
}

/// Build canonical [`ReceiptInputs`] directly from a [`SourceLock`], [`TransitiveEvidenceReport`],
/// [`ToolchainEvidenceBinding`], and optional [`CuratorRecipe`].
pub fn build_receipt_inputs(
    lock: &SourceLock,
    evidence: &TransitiveEvidenceReport,
    toolchain: &ToolchainEvidenceBinding,
    package_id: &str,
    recipe: Option<&CuratorRecipe>,
) -> Result<ReceiptInputs, ShedError> {
    let pkg: &LockedPackage = lock
        .packages
        .iter()
        .find(|p| p.id == package_id)
        .ok_or_else(|| err_intake(package_id, "package not found in SourceLock"))?;
    let pkg_binding = evidence.find_package(package_id).ok_or_else(|| {
        err_intake(
            package_id,
            "package admission binding missing from TransitiveEvidenceReport",
        )
    })?;

    let mut legal_files: Vec<LegalFileRecord> = pkg
        .legal_files
        .iter()
        .map(|lf| {
            let bytes = pkg
                .files
                .iter()
                .find(|f| f.path == lf.path)
                .map(|f| f.bytes)
                .unwrap_or(0);
            let role = if is_license_file(&lf.path) {
                LegalFileRole::License
            } else {
                LegalFileRole::Attribution
            };
            LegalFileRecord {
                path: lf.path.clone(),
                role,
                sha256: lf.sha256.clone(),
                bytes,
            }
        })
        .collect();
    legal_files.sort_by(|a, b| a.path.cmp(&b.path));

    let recipe_sha256 = if let Some(r) = recipe {
        r.validate()?;
        if r.package_id != pkg.id || r.archive_sha256 != pkg.archive_sha256 {
            return Err(err_intake(
                package_id,
                "curator recipe does not match locked package identity/archive_sha256",
            ));
        }
        Some(r.recipe_sha256())
    } else {
        pkg_binding.recipe_sha256.clone()
    };

    let mut crate_proof_keys: Vec<CrateProofBinding> = Vec::new();
    for ev in evidence.crates.iter().filter(|c| c.package_id == pkg.id) {
        let (kind, const_eval) = pkg
            .find_crate(&ev.local_name)
            .map(|c| (c.kind, c.const_eval))
            .unwrap_or((pkg.kind, false));
        crate_proof_keys.push(CrateProofBinding {
            local_name: ev.local_name.clone(),
            crate_name: ev.crate_name.clone(),
            export: ev.export,
            kind,
            const_eval,
            local_evidence_key_sha256: ev.local_evidence_key_sha256.clone(),
            transitive_closure_sha256: ev.transitive_closure_sha256.clone(),
            proof_action_key_sha256: ev.proof_action_key_sha256.clone(),
        });
    }
    crate_proof_keys.sort_by(|a, b| a.local_name.cmp(&b.local_name));

    let mut dependency_keys: Vec<DependencyProofBinding> = Vec::new();
    for dep_id in &pkg.dependencies {
        if let (Some(dep_pkg), Some(dep_bind)) = (
            lock.packages.iter().find(|p| &p.id == dep_id),
            evidence.find_package(dep_id),
        ) {
            dependency_keys.push(DependencyProofBinding {
                package_id: dep_pkg.id.clone(),
                version: dep_pkg.version.to_string(),
                archive_sha256: dep_pkg.archive_sha256.clone(),
                binding_sha256: dep_bind.binding_sha256.clone(),
            });
        }
    }
    dependency_keys.sort_by(|a, b| a.package_id.cmp(&b.package_id));

    Ok(ReceiptInputs {
        package_id: pkg.id.clone(),
        version: pkg.version.to_string(),
        archive_sha256: pkg.archive_sha256.clone(),
        source_tree_sha256: pkg.source_tree_sha256.clone(),
        manifest_sha256: pkg.manifest_sha256.clone(),
        legal_files,
        recipe_sha256,
        package_binding_sha256: pkg_binding.binding_sha256.clone(),
        crate_proof_keys,
        dependency_keys,
        policy_snapshot_sha256: evidence.policy_snapshot_sha256.clone(),
        toolchain_binding_sha256: evidence.toolchain_binding_sha256.clone(),
        host_triple: toolchain.host_triple.clone(),
        target_triple: toolchain.target_triple.clone(),
        compiler_sha256: toolchain.compiler_sha256.clone(),
        assumptions_sha256: toolchain.assumptions_sha256.clone(),
        build_rules_sha256: toolchain.build_rules_sha256.clone(),
    })
}

/// Construct an offline [`AdmissionReceipt`] with `signed = false`, `claims_verified = false`,
/// and `authorizes_publish = false`.
pub fn build_admission_receipt(
    lock: &SourceLock,
    evidence: &TransitiveEvidenceReport,
    toolchain: &ToolchainEvidenceBinding,
    package_id: &str,
    recipe: Option<&CuratorRecipe>,
    origin: ReceiptOrigin,
    checks: ReceiptChecks,
    decision_state: ReceiptDecisionState,
    decision_reviewer: Option<String>,
) -> Result<AdmissionReceipt, ShedError> {
    let inputs = build_receipt_inputs(lock, evidence, toolchain, package_id, recipe)?;
    let inputs_sha256 = compute_receipt_inputs_sha256(&inputs);
    Ok(AdmissionReceipt {
        schema: ADMISSION_RECEIPT_SCHEMA,
        kind: ADMISSION_RECEIPT_KIND,
        origin,
        curator_id: recipe.map(|r| r.curator_id.clone()),
        signed: false,
        claims_verified: false,
        authorizes_publish: false,
        inputs_sha256,
        inputs,
        checks,
        decision_state,
        decision_reviewer,
    })
}

/// Dynamically evaluate whether `receipt` remains fresh relative to `current_inputs`.
/// Any 1-byte helper edit, notice change, dependency change, recipe change, policy change, or
/// toolchain/platform drift forces `effective_state = Stale` with exact `diff_paths`.
pub fn evaluate_receipt_freshness(
    receipt: &AdmissionReceipt,
    current_inputs: &ReceiptInputs,
) -> FreshnessResult {
    let mut diff_paths = Vec::new();
    let stored = &receipt.inputs;

    let recomputed_stored = compute_receipt_inputs_sha256(stored);
    if receipt.inputs_sha256 != recomputed_stored {
        diff_paths.push("receipt.inputs_sha256".to_string());
    }

    macro_rules! cmp_field {
        ($field:ident, $label:expr) => {
            if stored.$field != current_inputs.$field {
                diff_paths.push($label.to_string());
            }
        };
    }

    cmp_field!(package_id, "inputs.package_id");
    cmp_field!(version, "inputs.version");
    cmp_field!(archive_sha256, "inputs.archive_sha256");
    cmp_field!(source_tree_sha256, "inputs.source_tree_sha256");
    cmp_field!(manifest_sha256, "inputs.manifest_sha256");
    cmp_field!(recipe_sha256, "inputs.recipe_sha256");
    cmp_field!(package_binding_sha256, "inputs.package_binding_sha256");
    cmp_field!(policy_snapshot_sha256, "inputs.policy_snapshot_sha256");
    cmp_field!(toolchain_binding_sha256, "inputs.toolchain.binding_sha256");
    cmp_field!(host_triple, "inputs.toolchain.host_triple");
    cmp_field!(target_triple, "inputs.toolchain.target_triple");
    cmp_field!(compiler_sha256, "inputs.toolchain.compiler_sha256");
    cmp_field!(assumptions_sha256, "inputs.toolchain.assumptions_sha256");
    cmp_field!(build_rules_sha256, "inputs.toolchain.build_rules_sha256");

    // Legal files diff
    let stored_lf: BTreeMap<&str, &LegalFileRecord> = stored
        .legal_files
        .iter()
        .map(|l| (l.path.as_str(), l))
        .collect();
    let curr_lf: BTreeMap<&str, &LegalFileRecord> = current_inputs
        .legal_files
        .iter()
        .map(|l| (l.path.as_str(), l))
        .collect();
    for path in stored_lf.keys().chain(curr_lf.keys()).collect::<BTreeSet<_>>() {
        match (stored_lf.get(path), curr_lf.get(path)) {
            (Some(a), Some(b)) if a == b => {}
            _ => diff_paths.push(format!("inputs.legal_files[{}]", path)),
        }
    }

    // Crate proof key diff (catches private-helper-only edits!)
    let stored_cr: BTreeMap<&str, &CrateProofBinding> = stored
        .crate_proof_keys
        .iter()
        .map(|c| (c.local_name.as_str(), c))
        .collect();
    let curr_cr: BTreeMap<&str, &CrateProofBinding> = current_inputs
        .crate_proof_keys
        .iter()
        .map(|c| (c.local_name.as_str(), c))
        .collect();
    for name in stored_cr.keys().chain(curr_cr.keys()).collect::<BTreeSet<_>>() {
        match (stored_cr.get(name), curr_cr.get(name)) {
            (Some(a), Some(b)) => {
                if a.local_evidence_key_sha256 != b.local_evidence_key_sha256 {
                    diff_paths.push(format!("inputs.crates[{}].local_evidence_key_sha256", name));
                }
                if a.transitive_closure_sha256 != b.transitive_closure_sha256 {
                    diff_paths.push(format!("inputs.crates[{}].transitive_closure_sha256", name));
                }
                if a.proof_action_key_sha256 != b.proof_action_key_sha256 {
                    diff_paths.push(format!("inputs.crates[{}].proof_action_key_sha256", name));
                }
                if a.kind != b.kind || a.const_eval != b.const_eval || a.export != b.export {
                    diff_paths.push(format!("inputs.crates[{}].metadata", name));
                }
            }
            _ => diff_paths.push(format!("inputs.crates[{}]", name)),
        }
    }

    // Dependency diff
    let stored_dep: BTreeMap<&str, &DependencyProofBinding> = stored
        .dependency_keys
        .iter()
        .map(|d| (d.package_id.as_str(), d))
        .collect();
    let curr_dep: BTreeMap<&str, &DependencyProofBinding> = current_inputs
        .dependency_keys
        .iter()
        .map(|d| (d.package_id.as_str(), d))
        .collect();
    for id in stored_dep.keys().chain(curr_dep.keys()).collect::<BTreeSet<_>>() {
        match (stored_dep.get(id), curr_dep.get(id)) {
            (Some(a), Some(b)) if a == b => {}
            _ => diff_paths.push(format!("inputs.dependencies[{}]", id)),
        }
    }

    let current_digest = compute_receipt_inputs_sha256(current_inputs);
    if receipt.inputs_sha256 != current_digest && diff_paths.is_empty() {
        diff_paths.push("inputs_sha256".to_string());
    }

    let is_stale = !diff_paths.is_empty();
    let effective_state = if is_stale {
        ReceiptDecisionState::Stale
    } else {
        receipt.decision_state
    };
    FreshnessResult {
        effective_state,
        is_stale,
        diff_paths,
    }
}

// ---------------------------------------------------------------------------
// 3. Shadow-Mode Automated Triage (time alone grants NOTHING!)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowPolicyConfig {
    pub new_package_wait_hours: u64,
    pub update_wait_hours: u64,
    pub sensitive_categories: Vec<String>,
}

impl Default for ShadowPolicyConfig {
    fn default() -> Self {
        Self {
            new_package_wait_hours: DEFAULT_NEW_PACKAGE_WAIT_HOURS,
            update_wait_hours: DEFAULT_UPDATE_WAIT_HOURS,
            sensitive_categories: vec![
                "crypto".to_string(),
                "auth".to_string(),
                "native".to_string(),
                "foreign-ffi".to_string(),
                "sensitive-infra".to_string(),
                "rust-dialect".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowProposal {
    WouldAdmit,
    Hold,
    Reject,
}

impl ShadowProposal {
    pub fn as_str(self) -> &'static str {
        match self {
            ShadowProposal::WouldAdmit => "would-admit",
            ShadowProposal::Hold => "hold",
            ShadowProposal::Reject => "reject",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowDecision {
    pub proposal: ShadowProposal,
    pub reasons: Vec<String>,
    pub effective_state: ReceiptDecisionState,
    pub diff_paths: Vec<String>,
    /// Always `true`: automated triage runs strictly in shadow mode.
    pub shadow_mode: bool,
    /// Always `false`: shadow triage never authorizes publish.
    pub authorizes_publish: bool,
    /// Always `false`: shadow triage never grants real admission.
    pub grants_admission: bool,
    /// Always `None`: actual authorization remains a separate human/maintainer gate.
    pub actual_authorization: Option<String>,
    pub elapsed_hours: u64,
    pub required_wait_hours: u64,
}

fn push_unique(reasons: &mut Vec<String>, reason: impl Into<String>) {
    let r = reason.into();
    if !reasons.contains(&r) {
        reasons.push(r);
    }
}

/// Evaluate a receipt strictly in **shadow mode**.
///
/// Invariants:
/// - `shadow_mode == true`, `authorizes_publish == false`, `grants_admission == false`,
///   `actual_authorization == None` always.
/// - Elapsed waiting time alone grants **nothing**: missing external static review, missing
///   checks, stale inputs, conflicting reviews, unclear licensing, new assumptions, or sensitive
///   categories always `Hold` or `Reject`.
pub fn evaluate_shadow_admission(
    receipt: &AdmissionReceipt,
    current_inputs: &ReceiptInputs,
    ledger: &LifecycleLedger,
    config: &ShadowPolicyConfig,
    elapsed_hours: u64,
) -> ShadowDecision {
    let freshness = evaluate_receipt_freshness(receipt, current_inputs);
    let mut reject_reasons = Vec::new();
    let mut hold_reasons = Vec::new();

    // 1. Stewardship / lifecycle hard rejects (preserving historical pins in ledger).
    let lifecycle_status = ledger.current_status(&receipt.inputs.package_id);
    match lifecycle_status {
        StewardshipStatus::AuthorOptedOut => push_unique(&mut reject_reasons, "author-opted-out"),
        StewardshipStatus::Withdrawn => push_unique(&mut reject_reasons, "package-withdrawn"),
        StewardshipStatus::UnsolicitedLocalCuration | StewardshipStatus::AuthorAdopted => {}
    }

    // Consent is recorded, not required. An author's opt-out or withdrawal still rejects.
    match receipt.checks.maintainer_consent.status {
        ConsentRecordStatus::OptedOut => push_unique(&mut reject_reasons, "author-opted-out"),
        ConsentRecordStatus::Withdrawn => push_unique(&mut reject_reasons, "package-withdrawn"),
        ConsentRecordStatus::Missing => {}
        ConsentRecordStatus::Verified => {
            if receipt
                .checks
                .maintainer_consent
                .author_id
                .as_deref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
            {
                // A record that claims consent has to name who gave it.
                push_unique(&mut hold_reasons, "consent-record-without-author");
            }
        }
    }

    // 2. License screening (rejects NONE/NOASSERTION/UNLICENSED; holds unclear/additional/deferred).
    let lic = &receipt.checks.license_screen;
    match lic.tier {
        LicenseTier::Rejected => push_unique(&mut reject_reasons, "license-rejected"),
        LicenseTier::Additional => push_unique(&mut hold_reasons, "license-additional-review"),
        LicenseTier::Manual => push_unique(&mut hold_reasons, "license-manual-review"),
        LicenseTier::Deferred => push_unique(&mut hold_reasons, "license-deferred"),
        LicenseTier::Standard => {}
    }
    if lic.status != CheckStatus::Pass {
        push_unique(&mut hold_reasons, "license-screen-not-pass");
    }
    if !lic.legal_files_bijective {
        push_unique(&mut hold_reasons, "legal-files-not-bijective");
    }
    if !lic.undeclared_notice_issues.is_empty() {
        push_unique(&mut hold_reasons, "undeclared-notice-issue");
    }

    // 3. Input freshness (any helper/notice/dep/toolchain change forces stale -> Hold).
    if freshness.is_stale {
        push_unique(&mut hold_reasons, "stale-inputs");
    }

    // 4. Required checks (never treat not-run as pass).
    if receipt.checks.contract_lock.status != CheckStatus::Pass {
        push_unique(&mut hold_reasons, "contract-lock-not-pass");
    }
    if receipt.checks.consumer_test.status != CheckStatus::Pass {
        push_unique(&mut hold_reasons, "consumer-test-not-pass");
    }
    if receipt.checks.bazel_proof.status != CheckStatus::Pass {
        push_unique(&mut hold_reasons, "bazel-proof-not-pass");
    }

    // 5. External static review & conflicting review detection.
    let primary_rev = &receipt.checks.external_static_review;
    let primary_ok = primary_rev.status == CheckStatus::Pass
        && primary_rev.recommendation == ReviewRecommendation::Pass
        && primary_rev
            .reviewer
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        && primary_rev
            .report_sha256
            .as_deref()
            .map(is_valid_sha256_hex)
            .unwrap_or(false);
    if !primary_ok {
        match primary_rev.recommendation {
            ReviewRecommendation::Hold
            | ReviewRecommendation::Escalate
            | ReviewRecommendation::Reject => {
                push_unique(&mut hold_reasons, "review-escalated");
            }
            _ => push_unique(&mut hold_reasons, "missing-external-static-review"),
        }
    }

    // Independent reviewer separation.
    if let Some(ref rev_id) = primary_rev.reviewer {
        if receipt.decision_reviewer.as_deref() == Some(rev_id.as_str())
            || receipt.curator_id.as_deref() == Some(rev_id.as_str())
        {
            push_unique(&mut hold_reasons, "reviewer-not-independent");
        }
    }

    // Detect conflicting recommendations across primary + additional reviews.
    let mut saw_pass = primary_rev.recommendation == ReviewRecommendation::Pass;
    let mut saw_non_pass = matches!(
        primary_rev.recommendation,
        ReviewRecommendation::Hold | ReviewRecommendation::Escalate | ReviewRecommendation::Reject
    );
    for extra in &receipt.checks.additional_reviews {
        match extra.recommendation {
            ReviewRecommendation::Pass => saw_pass = true,
            ReviewRecommendation::Hold
            | ReviewRecommendation::Escalate
            | ReviewRecommendation::Reject => saw_non_pass = true,
            ReviewRecommendation::NotRun => {}
        }
    }
    if saw_pass && saw_non_pass {
        push_unique(&mut hold_reasons, "conflicting-reviews");
    } else if saw_non_pass {
        push_unique(&mut hold_reasons, "review-escalated");
    }

    // 6. New assumptions (axioms, unproved modules, const_eval, platform/toolchain drift).
    let a = &receipt.checks.assumptions;
    if !a.new_axioms.is_empty() {
        push_unique(&mut hold_reasons, "new-axioms");
    }
    if !a.new_unproved_modules.is_empty() {
        push_unique(&mut hold_reasons, "new-unproved-modules");
    }
    if a.uses_const_eval || receipt.inputs.crate_proof_keys.iter().any(|c| c.const_eval) {
        push_unique(&mut hold_reasons, "uses-const-eval");
    }
    if a.platform_drift {
        push_unique(&mut hold_reasons, "platform-drift");
    }
    if a.toolchain_drift {
        push_unique(&mut hold_reasons, "toolchain-drift");
    }

    // 7. Sensitive infrastructure / crypto / auth / native categories (tags or crate kind).
    let sensitive_set: BTreeSet<&str> = config
        .sensitive_categories
        .iter()
        .map(|s| s.as_str())
        .collect();
    for cat in &receipt.checks.categories {
        let lower = cat.to_ascii_lowercase();
        if sensitive_set.contains(lower.as_str()) {
            push_unique(&mut hold_reasons, format!("sensitive-category:{}", lower));
        }
    }
    for cr in &receipt.inputs.crate_proof_keys {
        if cr.kind != PackageKind::PureRattle {
            push_unique(
                &mut hold_reasons,
                format!("sensitive-crate-kind:{}", cr.kind.as_str()),
            );
        }
    }

    // 8. Adjustable waiting window (time alone grants NOTHING!).
    let required_wait_hours = if receipt.checks.is_update {
        config.update_wait_hours
    } else {
        config.new_package_wait_hours
    };
    if elapsed_hours < required_wait_hours {
        push_unique(
            &mut hold_reasons,
            if receipt.checks.is_update {
                "waiting-window-update"
            } else {
                "waiting-window-new-package"
            },
        );
    }

    let (proposal, reasons) = if !reject_reasons.is_empty() {
        let mut all = reject_reasons;
        for r in hold_reasons {
            push_unique(&mut all, r);
        }
        (ShadowProposal::Reject, all)
    } else if !hold_reasons.is_empty() {
        (ShadowProposal::Hold, hold_reasons)
    } else {
        (ShadowProposal::WouldAdmit, Vec::new())
    };

    ShadowDecision {
        proposal,
        reasons,
        effective_state: freshness.effective_state,
        diff_paths: freshness.diff_paths,
        shadow_mode: true,
        authorizes_publish: false,
        grants_admission: false,
        actual_authorization: None,
        elapsed_hours,
        required_wait_hours,
    }
}
