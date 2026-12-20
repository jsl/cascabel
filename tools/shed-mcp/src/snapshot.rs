//! Read-only precomputed catalog snapshot backed directly by `shed::catalog::CatalogSnapshot`.
//!
//! Loaded once at server startup into an immutable `Arc<LoadedSnapshot>`.
//! Request handlers never read from disk or accept snapshot paths.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value};
use shed::catalog::{
    render_snapshot_json, validate_review_level_label, AxiomInventory, CapabilityDef, CatalogMode,
    CatalogSnapshot, CheckedExample, CompilerImplementation, DependencyEdge, EvidenceSummary,
    ImplClassification, ImplVerdictRecord, LicenseInfo, MaintainerInfo, OptionalAttributes,
    PackageCapabilities, PackageRelease, PrivateHelper, PublicExport, SourceEvidenceRef,
    SourcePin, UnsupportedCapability, VerdictSet, VerdictState,
};
use shed::catalog_fixtures::builtin_catalog_snapshot;
use shed::sha256::sha256_hex;

pub const EMBEDDED_SNAPSHOT_JSON: &str = include_str!("../fixtures/catalog-snapshot.v1.json");

#[derive(Debug, Clone)]
pub struct LoadedSnapshot {
    pub snapshot: CatalogSnapshot,
    pub sha256: String,
}

impl LoadedSnapshot {
    /// Loads the built-in offline catalog snapshot from `shed::catalog_fixtures`.
    pub fn from_embedded() -> Result<Self, String> {
        let snapshot = builtin_catalog_snapshot();
        snapshot.validate()?;
        let canonical = render_snapshot_json(&snapshot);
        let sha256 = sha256_hex(canonical.as_bytes());
        Ok(Self { snapshot, sha256 })
    }

    /// Loads and validates an external precomputed snapshot JSON file at startup.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read snapshot file '{}': {e}", path.display()))?;
        Self::from_json_str(&raw)
    }

    /// Parses and strictly validates snapshot JSON directly into `shed::catalog::CatalogSnapshot`.
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(raw)
            .map_err(|e| format!("invalid catalog snapshot JSON: {e}"))?;
        let snapshot = parse_catalog_snapshot(&value)?;
        snapshot.validate()?;
        let canonical = render_snapshot_json(&snapshot);
        let sha256 = sha256_hex(canonical.as_bytes());
        Ok(Self { snapshot, sha256 })
    }
}

fn as_obj<'a>(v: &'a Value, ctx: &str) -> Result<&'a Map<String, Value>, String> {
    v.as_object()
        .ok_or_else(|| format!("{ctx}: expected JSON object"))
}

fn reject_unknown_fields(
    m: &Map<String, Value>,
    allowed: &[&str],
    ctx: &str,
) -> Result<(), String> {
    for key in m.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{ctx}: unknown field '{key}'"));
        }
    }
    Ok(())
}

fn req_val<'a>(m: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<&'a Value, String> {
    m.get(key)
        .ok_or_else(|| format!("{ctx}: missing required field '{key}'"))
}

fn req_str(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<String, String> {
    req_val(m, key, ctx)?
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("{ctx}.{key}: expected string"))
}

fn req_opt_str(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<String>, String> {
    match req_val(m, key, ctx)? {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(format!("{ctx}.{key}: expected string or null")),
    }
}

fn req_bool(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<bool, String> {
    req_val(m, key, ctx)?
        .as_bool()
        .ok_or_else(|| format!("{ctx}.{key}: expected boolean"))
}

fn req_u32(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<u32, String> {
    let n = req_val(m, key, ctx)?
        .as_u64()
        .ok_or_else(|| format!("{ctx}.{key}: expected unsigned integer"))?;
    u32::try_from(n).map_err(|_| format!("{ctx}.{key}: integer out of range for u32"))
}

fn req_opt_u32(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<u32>, String> {
    match req_val(m, key, ctx)? {
        Value::Null => Ok(None),
        Value::Number(n) => {
            let v = n
                .as_u64()
                .ok_or_else(|| format!("{ctx}.{key}: expected unsigned integer or null"))?;
            u32::try_from(v)
                .map(Some)
                .map_err(|_| format!("{ctx}.{key}: integer out of range for u32"))
        }
        _ => Err(format!("{ctx}.{key}: expected unsigned integer or null")),
    }
}

fn req_opt_usize(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<usize>, String> {
    match req_val(m, key, ctx)? {
        Value::Null => Ok(None),
        Value::Number(n) => {
            let v = n
                .as_u64()
                .ok_or_else(|| format!("{ctx}.{key}: expected unsigned integer or null"))?;
            usize::try_from(v)
                .map(Some)
                .map_err(|_| format!("{ctx}.{key}: integer out of range for usize"))
        }
        _ => Err(format!("{ctx}.{key}: expected unsigned integer or null")),
    }
}

fn req_arr<'a>(m: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<&'a [Value], String> {
    req_val(m, key, ctx)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{ctx}.{key}: expected array"))
}

fn req_str_vec(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<Vec<String>, String> {
    let arr = req_arr(m, key, ctx)?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let s = item
            .as_str()
            .ok_or_else(|| format!("{ctx}.{key}[{idx}]: expected string"))?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn req_str_map(
    m: &Map<String, Value>,
    key: &str,
    ctx: &str,
) -> Result<BTreeMap<String, String>, String> {
    let obj = as_obj(req_val(m, key, ctx)?, &format!("{ctx}.{key}"))?;
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let s = v
            .as_str()
            .ok_or_else(|| format!("{ctx}.{key}.{k}: expected string"))?;
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

fn parse_classification(raw: &str, ctx: &str) -> Result<ImplClassification, String> {
    ImplClassification::parse(raw)
        .ok_or_else(|| format!("{ctx}: invalid classification '{raw}'"))
}

fn parse_verdict(raw: &str, ctx: &str) -> Result<VerdictState, String> {
    VerdictState::parse(raw).ok_or_else(|| format!("{ctx}: invalid verdict state '{raw}'"))
}

fn parse_verdict_set(v: &Value, ctx: &str) -> Result<VerdictSet, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown_fields(
        m,
        &[
            "parse_build",
            "run",
            "behavioral_parity",
            "contract_check",
            "artifact_recheck",
        ],
        ctx,
    )?;
    Ok(VerdictSet {
        parse_build: parse_verdict(
            &req_str(m, "parse_build", ctx)?,
            &format!("{ctx}.parse_build"),
        )?,
        run: parse_verdict(&req_str(m, "run", ctx)?, &format!("{ctx}.run"))?,
        behavioral_parity: parse_verdict(
            &req_str(m, "behavioral_parity", ctx)?,
            &format!("{ctx}.behavioral_parity"),
        )?,
        contract_check: parse_verdict(
            &req_str(m, "contract_check", ctx)?,
            &format!("{ctx}.contract_check"),
        )?,
        artifact_recheck: parse_verdict(
            &req_str(m, "artifact_recheck", ctx)?,
            &format!("{ctx}.artifact_recheck"),
        )?,
    })
}

fn parse_source_evidence(v: &Value, ctx: &str) -> Result<SourceEvidenceRef, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown_fields(m, &["evidence_id", "path_label", "sha256", "synthetic"], ctx)?;
    Ok(SourceEvidenceRef {
        evidence_id: req_str(m, "evidence_id", ctx)?,
        path_label: req_str(m, "path_label", ctx)?,
        sha256: req_str(m, "sha256", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
    })
}

fn parse_capability_def(v: &Value, ctx: &str) -> Result<CapabilityDef, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown_fields(m, &["id", "status", "description"], ctx)?;
    Ok(CapabilityDef {
        id: req_str(m, "id", ctx)?,
        status: req_str(m, "status", ctx)?,
        description: req_str(m, "description", ctx)?,
    })
}

fn parse_compiler_impl(v: &Value, ctx: &str) -> Result<CompilerImplementation, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown_fields(
        m,
        &[
            "impl_id",
            "project",
            "upstream_url",
            "classification",
            "revision",
            "binary_sha256",
            "host_triple",
            "target_triple",
            "backend",
            "stdlib_id",
            "checker_id",
            "flags",
            "build_rules_id",
            "synthetic",
        ],
        ctx,
    )?;
    Ok(CompilerImplementation {
        impl_id: req_str(m, "impl_id", ctx)?,
        project: req_str(m, "project", ctx)?,
        upstream_url: req_str(m, "upstream_url", ctx)?,
        classification: parse_classification(
            &req_str(m, "classification", ctx)?,
            &format!("{ctx}.classification"),
        )?,
        revision: req_str(m, "revision", ctx)?,
        binary_sha256: req_str(m, "binary_sha256", ctx)?,
        host_triple: req_str(m, "host_triple", ctx)?,
        target_triple: req_str(m, "target_triple", ctx)?,
        backend: req_str(m, "backend", ctx)?,
        stdlib_id: req_str(m, "stdlib_id", ctx)?,
        checker_id: req_opt_str(m, "checker_id", ctx)?,
        flags: req_str_vec(m, "flags", ctx)?,
        build_rules_id: req_str(m, "build_rules_id", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
    })
}

fn parse_impl_verdict_record(v: &Value, ctx: &str) -> Result<ImplVerdictRecord, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown_fields(
        m,
        &[
            "impl_id",
            "project",
            "upstream_url",
            "classification",
            "revision",
            "binary_sha256",
            "host_triple",
            "target_triple",
            "backend",
            "stdlib_id",
            "checker_id",
            "flags",
            "build_rules_id",
            "synthetic",
            "verdicts",
            "verdict_notes",
            "evidence_refs",
            "inherited_from",
        ],
        ctx,
    )?;
    Ok(ImplVerdictRecord {
        impl_id: req_str(m, "impl_id", ctx)?,
        project: req_str(m, "project", ctx)?,
        upstream_url: req_str(m, "upstream_url", ctx)?,
        classification: parse_classification(
            &req_str(m, "classification", ctx)?,
            &format!("{ctx}.classification"),
        )?,
        revision: req_str(m, "revision", ctx)?,
        binary_sha256: req_str(m, "binary_sha256", ctx)?,
        host_triple: req_str(m, "host_triple", ctx)?,
        target_triple: req_str(m, "target_triple", ctx)?,
        backend: req_str(m, "backend", ctx)?,
        stdlib_id: req_str(m, "stdlib_id", ctx)?,
        checker_id: req_opt_str(m, "checker_id", ctx)?,
        flags: req_str_vec(m, "flags", ctx)?,
        build_rules_id: req_str(m, "build_rules_id", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
        verdicts: parse_verdict_set(req_val(m, "verdicts", ctx)?, &format!("{ctx}.verdicts"))?,
        verdict_notes: req_str_map(m, "verdict_notes", ctx)?,
        evidence_refs: req_str_vec(m, "evidence_refs", ctx)?,
        inherited_from: req_opt_str(m, "inherited_from", ctx)?,
    })
}

fn parse_package_release(v: &Value, ctx: &str) -> Result<PackageRelease, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown_fields(
        m,
        &[
            "package_id",
            "version",
            "summary",
            "admitted",
            "listed",
            "demo_visible",
            "synthetic",
            "fixture",
            "grounded_in_real_inputs",
            "review_level",
            "illustrative_review_level",
            "admission_evidence_ref",
            "source_pin",
            "license",
            "attributes",
            "multi_crate",
            "default_export",
            "public_exports",
            "private_helpers",
            "capabilities",
            "limitations",
            "dependencies",
            "examples",
            "evidence_summary",
            "implementations",
            "blocker_refs",
        ],
        ctx,
    )?;
    let review_level_raw = req_opt_str(m, "review_level", ctx)?;
    let review_level = validate_review_level_label(review_level_raw.as_deref())?;
    let illustrative_raw = req_opt_str(m, "illustrative_review_level", ctx)?;
    let illustrative_review_level = validate_review_level_label(illustrative_raw.as_deref())?;

    let pin_ctx = format!("{ctx}.source_pin");
    let pin_m = as_obj(req_val(m, "source_pin", ctx)?, &pin_ctx)?;
    reject_unknown_fields(
        pin_m,
        &[
            "repository_url",
            "revision",
            "subdir",
            "archive_sha256",
            "lockfile_sha256",
            "contract_lock_sha256",
            "contract_lock_status",
            "contract_items",
            "human_approved_contract_digest",
        ],
        &pin_ctx,
    )?;
    let source_pin = SourcePin {
        repository_url: req_str(pin_m, "repository_url", &format!("{ctx}.source_pin"))?,
        revision: req_str(pin_m, "revision", &format!("{ctx}.source_pin"))?,
        subdir: req_str(pin_m, "subdir", &format!("{ctx}.source_pin"))?,
        archive_sha256: req_opt_str(pin_m, "archive_sha256", &format!("{ctx}.source_pin"))?,
        lockfile_sha256: req_opt_str(pin_m, "lockfile_sha256", &format!("{ctx}.source_pin"))?,
        contract_lock_sha256: req_opt_str(
            pin_m,
            "contract_lock_sha256",
            &format!("{ctx}.source_pin"),
        )?,
        contract_lock_status: req_str(
            pin_m,
            "contract_lock_status",
            &format!("{ctx}.source_pin"),
        )?,
        contract_items: req_opt_u32(pin_m, "contract_items", &format!("{ctx}.source_pin"))?,
        human_approved_contract_digest: req_bool(
            pin_m,
            "human_approved_contract_digest",
            &format!("{ctx}.source_pin"),
        )?,
    };

    let lic_ctx = format!("{ctx}.license");
    let lic_m = as_obj(req_val(m, "license", ctx)?, &lic_ctx)?;
    reject_unknown_fields(lic_m, &["expression", "review_bucket", "notice_files"], &lic_ctx)?;
    let license = LicenseInfo {
        expression: req_str(lic_m, "expression", &lic_ctx)?,
        review_bucket: req_str(lic_m, "review_bucket", &lic_ctx)?,
        notice_files: req_str_vec(lic_m, "notice_files", &lic_ctx)?,
    };

    let attr_ctx = format!("{ctx}.attributes");
    let attr_m = as_obj(req_val(m, "attributes", ctx)?, &attr_ctx)?;
    reject_unknown_fields(
        attr_m,
        &[
            "pure_rattle",
            "native_deps",
            "experimental_features",
            "axiom_inventory",
            "maintainer",
        ],
        &attr_ctx,
    )?;
    let ax_ctx = format!("{attr_ctx}.axiom_inventory");
    let ax_m = as_obj(req_val(attr_m, "axiom_inventory", &attr_ctx)?, &ax_ctx)?;
    reject_unknown_fields(
        ax_m,
        &[
            "scope",
            "package_axioms",
            "stdlib_exclusions",
            "zero_axioms_claim",
        ],
        &ax_ctx,
    )?;
    let mt_ctx = format!("{attr_ctx}.maintainer");
    let mt_m = as_obj(req_val(attr_m, "maintainer", &attr_ctx)?, &mt_ctx)?;
    reject_unknown_fields(mt_m, &["display", "consent_recorded"], &mt_ctx)?;
    let attributes = OptionalAttributes {
        pure_rattle: req_bool(attr_m, "pure_rattle", &attr_ctx)?,
        native_deps: req_str_vec(attr_m, "native_deps", &attr_ctx)?,
        experimental_features: req_str_vec(attr_m, "experimental_features", &attr_ctx)?,
        axiom_inventory: AxiomInventory {
            scope: req_str(ax_m, "scope", &ax_ctx)?,
            package_axioms: req_str_vec(ax_m, "package_axioms", &ax_ctx)?,
            stdlib_exclusions: req_str_vec(ax_m, "stdlib_exclusions", &ax_ctx)?,
            zero_axioms_claim: req_bool(ax_m, "zero_axioms_claim", &ax_ctx)?,
        },
        maintainer: MaintainerInfo {
            display: req_str(mt_m, "display", &mt_ctx)?,
            consent_recorded: req_bool(mt_m, "consent_recorded", &mt_ctx)?,
        },
    };

    let mut public_exports = Vec::new();
    for (idx, item) in req_arr(m, "public_exports", ctx)?.iter().enumerate() {
        let ectx = format!("{ctx}.public_exports[{idx}]");
        let em = as_obj(item, &ectx)?;
        reject_unknown_fields(
            em,
            &[
                "name",
                "crate_name",
                "export",
                "source_root",
                "declared_targets",
                "api_symbols",
                "public_contract_digest",
            ],
            &ectx,
        )?;
        public_exports.push(PublicExport {
            name: req_str(em, "name", &ectx)?,
            crate_name: req_str(em, "crate_name", &ectx)?,
            export: req_str(em, "export", &ectx)?,
            source_root: req_str(em, "source_root", &ectx)?,
            declared_targets: req_str_vec(em, "declared_targets", &ectx)?,
            api_symbols: req_str_vec(em, "api_symbols", &ectx)?,
            public_contract_digest: req_opt_str(em, "public_contract_digest", &ectx)?,
        });
    }

    let mut private_helpers = Vec::new();
    for (idx, item) in req_arr(m, "private_helpers", ctx)?.iter().enumerate() {
        let hctx = format!("{ctx}.private_helpers[{idx}]");
        let hm = as_obj(item, &hctx)?;
        reject_unknown_fields(
            hm,
            &[
                "name",
                "crate_name",
                "export",
                "source_root",
                "content_sha256",
                "used_by",
                "unused",
            ],
            &hctx,
        )?;
        let export_label = req_str(hm, "export", &hctx)?;
        if export_label != "private" {
            return Err(format!(
                "{hctx}.export: expected 'private', got '{export_label}'"
            ));
        }
        private_helpers.push(PrivateHelper {
            name: req_str(hm, "name", &hctx)?,
            crate_name: req_str(hm, "crate_name", &hctx)?,
            source_root: req_str(hm, "source_root", &hctx)?,
            content_sha256: req_str(hm, "content_sha256", &hctx)?,
            used_by: req_str_vec(hm, "used_by", &hctx)?,
            unused: req_bool(hm, "unused", &hctx)?,
        });
    }

    let cap_ctx = format!("{ctx}.capabilities");
    let cap_m = as_obj(req_val(m, "capabilities", ctx)?, &cap_ctx)?;
    reject_unknown_fields(cap_m, &["supported", "unsupported"], &cap_ctx)?;
    let mut unsupported = Vec::new();
    for (idx, item) in req_arr(cap_m, "unsupported", &cap_ctx)?.iter().enumerate() {
        let uctx = format!("{cap_ctx}.unsupported[{idx}]");
        let um = as_obj(item, &uctx)?;
        reject_unknown_fields(um, &["capability", "reason"], &uctx)?;
        unsupported.push(UnsupportedCapability {
            capability: req_str(um, "capability", &uctx)?,
            reason: req_str(um, "reason", &uctx)?,
        });
    }
    let capabilities = PackageCapabilities {
        supported: req_str_vec(cap_m, "supported", &cap_ctx)?,
        unsupported,
    };

    let mut dependencies = Vec::new();
    for (idx, item) in req_arr(m, "dependencies", ctx)?.iter().enumerate() {
        let dctx = format!("{ctx}.dependencies[{idx}]");
        let dm = as_obj(item, &dctx)?;
        reject_unknown_fields(dm, &["package_id", "version", "source"], &dctx)?;
        dependencies.push(DependencyEdge {
            package_id: req_str(dm, "package_id", &dctx)?,
            version: req_str(dm, "version", &dctx)?,
            source: req_str(dm, "source", &dctx)?,
        });
    }

    let mut examples = Vec::new();
    for (idx, item) in req_arr(m, "examples", ctx)?.iter().enumerate() {
        let xctx = format!("{ctx}.examples[{idx}]");
        let xm = as_obj(item, &xctx)?;
        reject_unknown_fields(
            xm,
            &[
                "example_id",
                "export",
                "package_id",
                "version",
                "pin_sha256",
                "target_platform",
                "impl_id",
                "synthetic",
                "title",
                "source_code",
                "expected_stdout",
                "expected_output_bytes_len",
                "expected_output_sha256",
                "expected_output_base64",
                "limitations",
                "run_mode",
            ],
            &xctx,
        )?;
        examples.push(CheckedExample {
            example_id: req_str(xm, "example_id", &xctx)?,
            export: req_str(xm, "export", &xctx)?,
            package_id: req_str(xm, "package_id", &xctx)?,
            version: req_str(xm, "version", &xctx)?,
            pin_sha256: req_str(xm, "pin_sha256", &xctx)?,
            target_platform: req_str(xm, "target_platform", &xctx)?,
            impl_id: req_str(xm, "impl_id", &xctx)?,
            synthetic: req_bool(xm, "synthetic", &xctx)?,
            title: req_str(xm, "title", &xctx)?,
            source_code: req_str(xm, "source_code", &xctx)?,
            expected_stdout: req_str(xm, "expected_stdout", &xctx)?,
            expected_output_bytes_len: req_opt_usize(xm, "expected_output_bytes_len", &xctx)?,
            expected_output_sha256: req_opt_str(xm, "expected_output_sha256", &xctx)?,
            expected_output_base64: req_opt_str(xm, "expected_output_base64", &xctx)?,
            limitations: req_str_vec(xm, "limitations", &xctx)?,
            run_mode: req_str(xm, "run_mode", &xctx)?,
        });
    }

    let ev_ctx = format!("{ctx}.evidence_summary");
    let ev_m = as_obj(req_val(m, "evidence_summary", ctx)?, &ev_ctx)?;
    reject_unknown_fields(
        ev_m,
        &[
            "proved_claims",
            "assumptions_remaining",
            "platforms_tested",
            "evidence_refs",
            "approved_for_use",
            "authorizes_publish",
            "signed",
        ],
        &ev_ctx,
    )?;
    let evidence_summary = EvidenceSummary {
        proved_claims: req_str_vec(ev_m, "proved_claims", &ev_ctx)?,
        assumptions_remaining: req_str_vec(ev_m, "assumptions_remaining", &ev_ctx)?,
        platforms_tested: req_str_vec(ev_m, "platforms_tested", &ev_ctx)?,
        evidence_refs: req_str_vec(ev_m, "evidence_refs", &ev_ctx)?,
        approved_for_use: req_bool(ev_m, "approved_for_use", &ev_ctx)?,
        authorizes_publish: req_bool(ev_m, "authorizes_publish", &ev_ctx)?,
        signed: req_bool(ev_m, "signed", &ev_ctx)?,
    };

    let mut implementations = Vec::new();
    for (idx, item) in req_arr(m, "implementations", ctx)?.iter().enumerate() {
        implementations.push(parse_impl_verdict_record(
            item,
            &format!("{ctx}.implementations[{idx}]"),
        )?);
    }

    Ok(PackageRelease {
        package_id: req_str(m, "package_id", ctx)?,
        version: req_str(m, "version", ctx)?,
        summary: req_str(m, "summary", ctx)?,
        admitted: req_bool(m, "admitted", ctx)?,
        listed: req_bool(m, "listed", ctx)?,
        demo_visible: req_bool(m, "demo_visible", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
        fixture: req_bool(m, "fixture", ctx)?,
        grounded_in_real_inputs: req_bool(m, "grounded_in_real_inputs", ctx)?,
        review_level,
        illustrative_review_level,
        admission_evidence_ref: req_opt_str(m, "admission_evidence_ref", ctx)?,
        source_pin,
        license,
        attributes,
        multi_crate: req_bool(m, "multi_crate", ctx)?,
        default_export: req_str(m, "default_export", ctx)?,
        public_exports,
        private_helpers,
        capabilities,
        limitations: req_str_vec(m, "limitations", ctx)?,
        dependencies,
        examples,
        evidence_summary,
        implementations,
        blocker_refs: req_str_vec(m, "blocker_refs", ctx)?,
    })
}

fn parse_catalog_snapshot(v: &Value) -> Result<CatalogSnapshot, String> {
    let ctx = "snapshot";
    let m = as_obj(v, ctx)?;
    reject_unknown_fields(
        m,
        &[
            "schema",
            "kind",
            "catalog_mode",
            "snapshot_id",
            "generated_at",
            "synthetic_data_present",
            "reference_impl_id",
            "review_levels_allowed",
            "source_evidence",
            "capabilities",
            "implementations",
            "packages",
        ],
        ctx,
    )?;
    let mut source_evidence = Vec::new();
    for (idx, item) in req_arr(m, "source_evidence", ctx)?.iter().enumerate() {
        source_evidence.push(parse_source_evidence(
            item,
            &format!("{ctx}.source_evidence[{idx}]"),
        )?);
    }
    let mut capabilities = Vec::new();
    for (idx, item) in req_arr(m, "capabilities", ctx)?.iter().enumerate() {
        capabilities.push(parse_capability_def(
            item,
            &format!("{ctx}.capabilities[{idx}]"),
        )?);
    }
    let mut implementations = Vec::new();
    for (idx, item) in req_arr(m, "implementations", ctx)?.iter().enumerate() {
        implementations.push(parse_compiler_impl(
            item,
            &format!("{ctx}.implementations[{idx}]"),
        )?);
    }
    let mut packages = Vec::new();
    for (idx, item) in req_arr(m, "packages", ctx)?.iter().enumerate() {
        packages.push(parse_package_release(
            item,
            &format!("{ctx}.packages[{idx}]"),
        )?);
    }
    let catalog_mode_raw = req_str(m, "catalog_mode", ctx)?;
    let catalog_mode = CatalogMode::parse(&catalog_mode_raw).ok_or_else(|| {
        format!(
            "{ctx}.catalog_mode: invalid catalog_mode '{catalog_mode_raw}' (expected 'fixture-demo' or 'public-deployed')"
        )
    })?;
    Ok(CatalogSnapshot {
        schema: req_u32(m, "schema", ctx)?,
        kind: req_str(m, "kind", ctx)?,
        catalog_mode,
        snapshot_id: req_str(m, "snapshot_id", ctx)?,
        generated_at: req_str(m, "generated_at", ctx)?,
        synthetic_data_present: req_bool(m, "synthetic_data_present", ctx)?,
        reference_impl_id: req_str(m, "reference_impl_id", ctx)?,
        review_levels_allowed: req_str_vec(m, "review_levels_allowed", ctx)?,
        source_evidence,
        capabilities,
        implementations,
        packages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fixture_matches_builtin_snapshot_canonical_json() {
        let builtin = LoadedSnapshot::from_embedded().expect("builtin snapshot valid");
        let parsed =
            LoadedSnapshot::from_json_str(EMBEDDED_SNAPSHOT_JSON).expect("fixture JSON valid");
        assert_eq!(builtin.snapshot, parsed.snapshot);
        assert_eq!(builtin.sha256, parsed.sha256);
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
        // Unknown top-level field
        let mut top: Value = serde_json::from_str(EMBEDDED_SNAPSHOT_JSON).unwrap();
        top.as_object_mut()
            .unwrap()
            .insert("unexpected_top".into(), Value::Bool(true));
        let err = LoadedSnapshot::from_json_str(&serde_json::to_string(&top).unwrap())
            .expect_err("unknown top-level field must fail");
        assert!(err.contains("unknown field 'unexpected_top'"), "err={err}");

        // Unknown nested package field
        let mut pkg: Value = serde_json::from_str(EMBEDDED_SNAPSHOT_JSON).unwrap();
        pkg["packages"][0]
            .as_object_mut()
            .unwrap()
            .insert("unexpected_pkg".into(), Value::from("x"));
        let err = LoadedSnapshot::from_json_str(&serde_json::to_string(&pkg).unwrap())
            .expect_err("unknown nested package field must fail");
        assert!(err.contains("unknown field 'unexpected_pkg'"), "err={err}");

        // Unknown nested source_pin field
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
