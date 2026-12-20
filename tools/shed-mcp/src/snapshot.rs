//! Read-only precomputed catalog snapshot backed directly by `shed::catalog::CatalogSnapshot`
//! and `shed::catalog_io::parse_catalog_snapshot_json`.
//!
//! Loaded once at server startup into an immutable `Arc<LoadedSnapshot>`.
//! Request handlers never read from disk or accept snapshot paths.

use std::fs;
use std::path::Path;

use shed::catalog::{render_snapshot_json, CatalogSnapshot, SnapshotValidationReport};
use shed::catalog_fixtures::builtin_catalog_snapshot;
use shed::catalog_io::{parse_catalog_snapshot_json, validate_snapshot};
use shed::sha256::sha256_hex;

pub const EMBEDDED_SNAPSHOT_JSON: &str = include_str!("../fixtures/catalog-snapshot.v1.json");

#[derive(Debug, Clone)]
pub struct LoadedSnapshot {
    pub snapshot: CatalogSnapshot,
    pub sha256: String,
    pub validation: SnapshotValidationReport,
}

impl LoadedSnapshot {
    /// Loads the built-in offline catalog snapshot from `shed::catalog_fixtures`.
    pub fn from_embedded() -> Result<Self, String> {
        let snapshot = builtin_catalog_snapshot();
        let validation = validate_snapshot(&snapshot);
        if !validation.valid {
            return Err(validation.errors.join("; "));
        }
        let canonical = render_snapshot_json(&snapshot);
        let sha256 = sha256_hex(canonical.as_bytes());
        Ok(Self {
            snapshot,
            sha256,
            validation,
        })
    }

    /// Loads and validates an external precomputed snapshot JSON file at startup.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read snapshot file '{}': {e}", path.display()))?;
        Self::from_json_str(&raw)
    }

    /// Parses and strictly validates snapshot JSON directly through the shared `shed::catalog_io`
    /// parser and `CatalogSnapshot::validate` rules.
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let snapshot = parse_catalog_snapshot_json(raw)?;
        let validation = validate_snapshot(&snapshot);
        if !validation.valid {
            return Err(validation.errors.join("; "));
        }
        let canonical = render_snapshot_json(&snapshot);
        let sha256 = sha256_hex(canonical.as_bytes());
        Ok(Self {
            snapshot,
            sha256,
            validation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn embedded_fixture_matches_builtin_snapshot_canonical_json() {
        let builtin = LoadedSnapshot::from_embedded().expect("builtin snapshot valid");
        let parsed =
            LoadedSnapshot::from_json_str(EMBEDDED_SNAPSHOT_JSON).expect("fixture JSON valid");
        assert_eq!(builtin.snapshot, parsed.snapshot);
        assert_eq!(builtin.sha256, parsed.sha256);
        assert!(parsed.validation.evidence_graph_verified);
        assert!(!parsed.validation.origin_authenticated);
    }

    #[test]
    fn rejects_invalid_badge_and_inherited_verdict() {
        let bad_badge = EMBEDDED_SNAPSHOT_JSON.replace(
            "\"illustrative_review_level\": \"Tested\"",
            "\"illustrative_review_level\": \"Gold\"",
        );
        assert!(LoadedSnapshot::from_json_str(&bad_badge).is_err());

        let bad_inherit = EMBEDDED_SNAPSHOT_JSON.replacen(
            "\"inherited_from\": null",
            "\"inherited_from\": \"other\"",
            1,
        );
        assert!(LoadedSnapshot::from_json_str(&bad_inherit).is_err());
    }

    #[test]
    fn rejects_unknown_top_level_and_nested_fields() {
        let mut top: Value = serde_json::from_str(EMBEDDED_SNAPSHOT_JSON).unwrap();
        top.as_object_mut()
            .unwrap()
            .insert("unexpected_top".into(), Value::Bool(true));
        let err = LoadedSnapshot::from_json_str(&serde_json::to_string(&top).unwrap())
            .expect_err("unknown top-level field must fail");
        assert!(err.contains("unknown field 'unexpected_top'"), "err={err}");

        let mut pkg: Value = serde_json::from_str(EMBEDDED_SNAPSHOT_JSON).unwrap();
        pkg["packages"][0]
            .as_object_mut()
            .unwrap()
            .insert("unexpected_pkg".into(), Value::from("x"));
        let err = LoadedSnapshot::from_json_str(&serde_json::to_string(&pkg).unwrap())
            .expect_err("unknown nested package field must fail");
        assert!(err.contains("unknown field 'unexpected_pkg'"), "err={err}");

        let mut pin: Value = serde_json::from_str(EMBEDDED_SNAPSHOT_JSON).unwrap();
        pin["packages"][0]["source_pin"]
            .as_object_mut()
            .unwrap()
            .insert("unexpected_pin".into(), Value::from(1));
        let err = LoadedSnapshot::from_json_str(&serde_json::to_string(&pin).unwrap())
            .expect_err("unknown nested source_pin field must fail");
        assert!(err.contains("unknown field 'unexpected_pin'"), "err={err}");
    }
}
