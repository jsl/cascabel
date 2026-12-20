//! Deterministic offline catalog snapshot parser, canonicalizer, validator, and builder.
//!
//! Shared directly between the `shed` CLI and `tools/shed-mcp` so both enforce the exact
//! same strict JSON schema checks (zero unknown fields, zero duplicate object keys) and
//! `CatalogSnapshot::validate` evidence-graph and closed-graph rules.
//!
//! Uses zero external crates beyond `std` and `crate::sha256`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::catalog::{
    compute_contract_coverage_sha256, compute_private_helper_digest, render_snapshot_json,
    validate_review_level_label, AxiomInventory, CapabilityDef, CatalogMode, CatalogSnapshot,
    CheckedExample, CompilerImplementation, ContractBucket, ContractCoverage,
    ContractCoverageCounts, ContractFunctionRecord, ContractTraitMethodRecord, ContractTraitRecord,
    ContractTypeRecord, DependencyEdge, EvidenceKind, EvidenceRecord, EvidenceSummary,
    ImplClassification, ImplVerdictRecord, JsonValue, LicenseInfo, MaintainerInfo,
    OptionalAttributes, PackageCapabilities, PackageRelease, PrivateHelper, PublicExport,
    ReleaseAvailability, ScanCompleteness, SnapshotValidationReport, SourceEvidenceRef, SourcePin,
    UnsupportedCapability, VerdictSet, VerdictState, ALLOWED_REVIEW_LEVEL_LABELS,
    CATALOG_SNAPSHOT_KIND, CATALOG_SNAPSHOT_SCHEMA, CONTRACT_COVERAGE_SCHEMA, ORIGIN_TRUST_ROOT,
    ORIGIN_TRUST_ROOT_NOTE,
};
use crate::sha256::sha256_hex;

/// Output of the deterministic offline snapshot builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltSnapshot {
    pub snapshot: CatalogSnapshot,
    pub canonical_json: String,
    pub snapshot_sha256: String,
    pub report: SnapshotValidationReport,
}

// ============================================================================
// Strict Minimal JSON Parser (zero external deps, rejects duplicate keys)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum RawJson {
    Null,
    Bool(bool),
    UInt(u64),
    NegInt(i64),
    Float,
    Str(String),
    Arr(Vec<RawJson>),
    Obj(BTreeMap<String, RawJson>),
}

const MAX_JSON_DEPTH: usize = 64;

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn parse_root(&mut self) -> Result<RawJson, String> {
        let v = self.parse_value()?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(format!("trailing bytes in JSON at offset {}", self.pos));
        }
        Ok(v)
    }

    fn parse_value(&mut self) -> Result<RawJson, String> {
        self.skip_ws();
        if self.depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_string());
        }
        let Some(&b) = self.bytes.get(self.pos) else {
            return Err("unexpected EOF in JSON".to_string());
        };
        match b {
            b'n' => {
                self.expect_lit(b"null")?;
                Ok(RawJson::Null)
            }
            b't' => {
                self.expect_lit(b"true")?;
                Ok(RawJson::Bool(true))
            }
            b'f' => {
                self.expect_lit(b"false")?;
                Ok(RawJson::Bool(false))
            }
            b'"' => Ok(RawJson::Str(self.parse_string()?)),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!(
                "unexpected byte '{}' at JSON offset {}",
                b as char, self.pos
            )),
        }
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!(
                "invalid literal at JSON offset {}",
                self.pos
            ))
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| format!("truncated unicode escape at offset {}", self.pos))?;
        let s = std::str::from_utf8(slice)
            .map_err(|_| format!("invalid unicode escape at offset {}", self.pos))?;
        let code = u16::from_str_radix(s, 16)
            .map_err(|_| format!("invalid hex in unicode escape at offset {}", self.pos))?;
        self.pos += 4;
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected '\"' at offset {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let Some(&esc) = self.bytes.get(self.pos) else {
                        return Err("unterminated escape sequence in JSON string".to_string());
                    };
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("unpaired high surrogate in JSON string".to_string());
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate in JSON string".to_string());
                                }
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let ch = char::from_u32(cp)
                                    .ok_or_else(|| "invalid surrogate scalar".to_string())?;
                                out.push(ch);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err("unexpected low surrogate in JSON string".to_string());
                            } else {
                                let ch = char::from_u32(code as u32)
                                    .ok_or_else(|| "invalid unicode scalar".to_string())?;
                                out.push(ch);
                            }
                        }
                        other => {
                            return Err(format!("invalid JSON escape '\\{}'", other as char));
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err("unescaped control character in JSON string".to_string());
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                        && self.bytes[self.pos] >= 0x20
                    {
                        self.pos += 1;
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| "invalid UTF-8 in JSON string".to_string())?;
                    out.push_str(slice);
                }
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_number(&mut self) -> Result<RawJson, String> {
        let start = self.pos;
        let is_neg = if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
            true
        } else {
            false
        };
        let digits_start = self.pos;
        match self.bytes.get(self.pos) {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    return Err(format!("leading zero in JSON number at offset {}", start));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("invalid JSON number at offset {}", start)),
        }
        if self.pos == digits_start {
            return Err(format!("invalid JSON number at offset {}", start));
        }
        let mut is_float = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(format!("invalid fraction in JSON number at offset {}", start));
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(format!("invalid exponent in JSON number at offset {}", start));
            }
        }
        if is_float {
            return Ok(RawJson::Float);
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid UTF-8 in JSON number".to_string())?;
        if is_neg {
            let n = slice
                .parse::<i64>()
                .map_err(|_| format!("integer out of range: '{}'", slice))?;
            Ok(RawJson::NegInt(n))
        } else {
            let n = slice
                .parse::<u64>()
                .map_err(|_| format!("unsigned integer out of range: '{}'", slice))?;
            Ok(RawJson::UInt(n))
        }
    }

    fn parse_array(&mut self) -> Result<RawJson, String> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_string());
        }
        self.depth += 1;
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(RawJson::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(RawJson::Arr(items));
                }
                _ => {
                    return Err(format!(
                        "expected ',' or ']' in JSON array at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }

    fn parse_object(&mut self) -> Result<RawJson, String> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_string());
        }
        self.depth += 1;
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(RawJson::Obj(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!(
                    "expected ':' after object key '{}' at offset {}",
                    key, self.pos
                ));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            if map.insert(key.clone(), val).is_some() {
                return Err(format!("duplicate JSON object key '{}'", key));
            }
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(RawJson::Obj(map));
                }
                _ => {
                    return Err(format!(
                        "expected ',' or '}}' in JSON object at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }
}

// ============================================================================
// Typed Snapshot Deserialization (rejects unknown fields at every level)
// ============================================================================

fn as_obj<'a>(v: &'a RawJson, ctx: &str) -> Result<&'a BTreeMap<String, RawJson>, String> {
    match v {
        RawJson::Obj(m) => Ok(m),
        _ => Err(format!("{ctx}: expected JSON object")),
    }
}

fn reject_unknown(
    m: &BTreeMap<String, RawJson>,
    allowed: &[&str],
    ctx: &str,
) -> Result<(), String> {
    for k in m.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("{ctx}: unknown field '{k}'"));
        }
    }
    Ok(())
}

fn req<'a>(m: &'a BTreeMap<String, RawJson>, key: &str, ctx: &str) -> Result<&'a RawJson, String> {
    m.get(key)
        .ok_or_else(|| format!("{ctx}: missing required field '{key}'"))
}

fn req_str(m: &BTreeMap<String, RawJson>, key: &str, ctx: &str) -> Result<String, String> {
    match req(m, key, ctx)? {
        RawJson::Str(s) => Ok(s.clone()),
        _ => Err(format!("{ctx}.{key}: expected string")),
    }
}

fn req_opt_str(
    m: &BTreeMap<String, RawJson>,
    key: &str,
    ctx: &str,
) -> Result<Option<String>, String> {
    match req(m, key, ctx)? {
        RawJson::Null => Ok(None),
        RawJson::Str(s) => Ok(Some(s.clone())),
        _ => Err(format!("{ctx}.{key}: expected string or null")),
    }
}

fn req_bool(m: &BTreeMap<String, RawJson>, key: &str, ctx: &str) -> Result<bool, String> {
    match req(m, key, ctx)? {
        RawJson::Bool(b) => Ok(*b),
        _ => Err(format!("{ctx}.{key}: expected boolean")),
    }
}

fn req_u32(m: &BTreeMap<String, RawJson>, key: &str, ctx: &str) -> Result<u32, String> {
    match req(m, key, ctx)? {
        RawJson::UInt(n) => {
            u32::try_from(*n).map_err(|_| format!("{ctx}.{key}: integer out of range for u32"))
        }
        _ => Err(format!("{ctx}.{key}: expected unsigned integer")),
    }
}

fn req_opt_u32(
    m: &BTreeMap<String, RawJson>,
    key: &str,
    ctx: &str,
) -> Result<Option<u32>, String> {
    match req(m, key, ctx)? {
        RawJson::Null => Ok(None),
        RawJson::UInt(n) => u32::try_from(*n)
            .map(Some)
            .map_err(|_| format!("{ctx}.{key}: integer out of range for u32")),
        _ => Err(format!("{ctx}.{key}: expected unsigned integer or null")),
    }
}

fn req_opt_usize(
    m: &BTreeMap<String, RawJson>,
    key: &str,
    ctx: &str,
) -> Result<Option<usize>, String> {
    match req(m, key, ctx)? {
        RawJson::Null => Ok(None),
        RawJson::UInt(n) => usize::try_from(*n)
            .map(Some)
            .map_err(|_| format!("{ctx}.{key}: integer out of range for usize")),
        _ => Err(format!("{ctx}.{key}: expected unsigned integer or null")),
    }
}

fn req_arr<'a>(
    m: &'a BTreeMap<String, RawJson>,
    key: &str,
    ctx: &str,
) -> Result<&'a [RawJson], String> {
    match req(m, key, ctx)? {
        RawJson::Arr(a) => Ok(a.as_slice()),
        _ => Err(format!("{ctx}.{key}: expected array")),
    }
}

fn req_str_vec(m: &BTreeMap<String, RawJson>, key: &str, ctx: &str) -> Result<Vec<String>, String> {
    let arr = req_arr(m, key, ctx)?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        match item {
            RawJson::Str(s) => out.push(s.clone()),
            _ => return Err(format!("{ctx}.{key}[{idx}]: expected string")),
        }
    }
    Ok(out)
}

fn req_str_map(
    m: &BTreeMap<String, RawJson>,
    key: &str,
    ctx: &str,
) -> Result<BTreeMap<String, String>, String> {
    let obj = as_obj(req(m, key, ctx)?, &format!("{ctx}.{key}"))?;
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        match v {
            RawJson::Str(s) => {
                out.insert(k.clone(), s.clone());
            }
            _ => return Err(format!("{ctx}.{key}.{k}: expected string")),
        }
    }
    Ok(out)
}

fn parse_classification(raw: &str, ctx: &str) -> Result<ImplClassification, String> {
    ImplClassification::parse(raw).ok_or_else(|| format!("{ctx}: invalid classification '{raw}'"))
}

fn parse_verdict(raw: &str, ctx: &str) -> Result<VerdictState, String> {
    VerdictState::parse(raw).ok_or_else(|| format!("{ctx}: invalid verdict state '{raw}'"))
}

fn parse_availability(raw: &str, ctx: &str) -> Result<ReleaseAvailability, String> {
    ReleaseAvailability::parse(raw).ok_or_else(|| {
        format!("{ctx}: invalid availability '{raw}' (expected 'active', 'yanked', or 'unavailable')")
    })
}

fn parse_evidence_kind(raw: &str, ctx: &str) -> Result<EvidenceKind, String> {
    EvidenceKind::parse(raw).ok_or_else(|| format!("{ctx}: invalid evidence kind '{raw}'"))
}

fn parse_verdict_set(v: &RawJson, ctx: &str) -> Result<VerdictSet, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(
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

fn parse_source_evidence(v: &RawJson, ctx: &str) -> Result<SourceEvidenceRef, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(m, &["evidence_id", "path_label", "sha256", "synthetic"], ctx)?;
    Ok(SourceEvidenceRef {
        evidence_id: req_str(m, "evidence_id", ctx)?,
        path_label: req_str(m, "path_label", ctx)?,
        sha256: req_str(m, "sha256", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
    })
}

fn parse_evidence_record(v: &RawJson, ctx: &str) -> Result<EvidenceRecord, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(
        m,
        &[
            "evidence_id",
            "kind",
            "package_id",
            "version",
            "source_pin_revision",
            "source_pin_tree_sha256",
            "source_pin_subdir",
            "archive_sha256",
            "closure_sha256",
            "impl_id",
            "impl_revision",
            "impl_binary_sha256",
            "impl_flags",
            "rules_digest",
            "assumptions_digest",
            "target_triple",
            "checker_id",
            "checker_version",
            "result",
            "digest_sha256",
            "synthetic",
        ],
        ctx,
    )?;
    Ok(EvidenceRecord {
        evidence_id: req_str(m, "evidence_id", ctx)?,
        kind: parse_evidence_kind(&req_str(m, "kind", ctx)?, &format!("{ctx}.kind"))?,
        package_id: req_str(m, "package_id", ctx)?,
        version: req_str(m, "version", ctx)?,
        source_pin_revision: req_str(m, "source_pin_revision", ctx)?,
        source_pin_tree_sha256: req_str(m, "source_pin_tree_sha256", ctx)?,
        source_pin_subdir: req_str(m, "source_pin_subdir", ctx)?,
        archive_sha256: req_str(m, "archive_sha256", ctx)?,
        closure_sha256: req_str(m, "closure_sha256", ctx)?,
        impl_id: req_opt_str(m, "impl_id", ctx)?,
        impl_revision: req_opt_str(m, "impl_revision", ctx)?,
        impl_binary_sha256: req_opt_str(m, "impl_binary_sha256", ctx)?,
        impl_flags: req_str_vec(m, "impl_flags", ctx)?,
        rules_digest: req_opt_str(m, "rules_digest", ctx)?,
        assumptions_digest: req_opt_str(m, "assumptions_digest", ctx)?,
        target_triple: req_opt_str(m, "target_triple", ctx)?,
        checker_id: req_opt_str(m, "checker_id", ctx)?,
        checker_version: req_opt_str(m, "checker_version", ctx)?,
        result: parse_verdict(&req_str(m, "result", ctx)?, &format!("{ctx}.result"))?,
        digest_sha256: req_str(m, "digest_sha256", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
    })
}

fn parse_capability_def(v: &RawJson, ctx: &str) -> Result<CapabilityDef, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(m, &["id", "status", "description"], ctx)?;
    Ok(CapabilityDef {
        id: req_str(m, "id", ctx)?,
        status: req_str(m, "status", ctx)?,
        description: req_str(m, "description", ctx)?,
    })
}

fn parse_compiler_impl(v: &RawJson, ctx: &str) -> Result<CompilerImplementation, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(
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
            "rules_digest",
            "assumptions_digest",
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
        rules_digest: req_opt_str(m, "rules_digest", ctx)?,
        assumptions_digest: req_opt_str(m, "assumptions_digest", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
    })
}

fn parse_impl_verdict_record(v: &RawJson, ctx: &str) -> Result<ImplVerdictRecord, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(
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
            "rules_digest",
            "assumptions_digest",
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
        rules_digest: req_opt_str(m, "rules_digest", ctx)?,
        assumptions_digest: req_opt_str(m, "assumptions_digest", ctx)?,
        synthetic: req_bool(m, "synthetic", ctx)?,
        verdicts: parse_verdict_set(req(m, "verdicts", ctx)?, &format!("{ctx}.verdicts"))?,
        verdict_notes: req_str_map(m, "verdict_notes", ctx)?,
        evidence_refs: req_str_vec(m, "evidence_refs", ctx)?,
        inherited_from: req_opt_str(m, "inherited_from", ctx)?,
    })
}

fn parse_scan_completeness(raw: &str, ctx: &str) -> Result<ScanCompleteness, String> {
    ScanCompleteness::parse(raw).ok_or_else(|| {
        format!("{ctx}: invalid scan_completeness '{raw}' (expected 'complete', 'incomplete', or 'unavailable')")
    })
}

fn parse_contract_bucket(raw: &str, ctx: &str) -> Result<ContractBucket, String> {
    ContractBucket::parse(raw).ok_or_else(|| {
        format!("{ctx}: invalid bucket '{raw}' (expected 'ensures_present', 'requires_only', 'neither', or 'unresolved')")
    })
}

fn opt_opt_str(
    m: &BTreeMap<String, RawJson>,
    key: &str,
    ctx: &str,
) -> Result<Option<String>, String> {
    match m.get(key) {
        None | Some(RawJson::Null) => Ok(None),
        Some(RawJson::Str(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{ctx}.{key}: expected string or null")),
    }
}

fn parse_contract_coverage(v: &RawJson, ctx: &str) -> Result<ContractCoverage, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(
        m,
        &[
            "schema_version",
            "package",
            "crate_name",
            "release",
            "implementation",
            "compiler_revision",
            "target",
            "config",
            "evidence_identity",
            "source_tree_sha256",
            "scanner_source_tree_sha256",
            "archive_sha256",
            "lock_sha256",
            "inventory_sha256",
            "scan_completeness",
            "known_denominators",
            "known_empty_api",
            "incomplete_reasons",
            "unknown_exports",
            "counts",
            "functions",
            "traits",
            "types",
        ],
        ctx,
    )?;
    let counts_ctx = format!("{ctx}.counts");
    let cm = as_obj(req(m, "counts", ctx)?, &counts_ctx)?;
    reject_unknown(
        cm,
        &[
            "reachable_canonical_total",
            "ensures_present",
            "requires_only",
            "neither",
            "unresolved",
            "defined_public_total",
            "duplicate_export_aliases",
        ],
        &counts_ctx,
    )?;
    let counts = ContractCoverageCounts {
        reachable_canonical_total: req_u32(cm, "reachable_canonical_total", &counts_ctx)?,
        ensures_present: req_u32(cm, "ensures_present", &counts_ctx)?,
        requires_only: req_u32(cm, "requires_only", &counts_ctx)?,
        neither: req_u32(cm, "neither", &counts_ctx)?,
        unresolved: req_u32(cm, "unresolved", &counts_ctx)?,
        defined_public_total: req_u32(cm, "defined_public_total", &counts_ctx)?,
        duplicate_export_aliases: req_u32(cm, "duplicate_export_aliases", &counts_ctx)?,
    };
    let mut functions = Vec::new();
    for (idx, item) in req_arr(m, "functions", ctx)?.iter().enumerate() {
        let fctx = format!("{ctx}.functions[{idx}]");
        let fm = as_obj(item, &fctx)?;
        reject_unknown(
            fm,
            &[
                "canonical_id",
                "export_paths",
                "file",
                "line",
                "signature",
                "bucket",
                "requires_clauses",
                "ensures_clauses",
                "totality",
                "type_invariants",
                "explicit_trust",
                "proof_status",
                "exclusions",
            ],
            &fctx,
        )?;
        functions.push(ContractFunctionRecord {
            canonical_id: req_str(fm, "canonical_id", &fctx)?,
            export_paths: req_str_vec(fm, "export_paths", &fctx)?,
            file: req_str(fm, "file", &fctx)?,
            line: req_u32(fm, "line", &fctx)?,
            signature: req_str(fm, "signature", &fctx)?,
            bucket: parse_contract_bucket(&req_str(fm, "bucket", &fctx)?, &format!("{fctx}.bucket"))?,
            requires_clauses: req_str_vec(fm, "requires_clauses", &fctx)?,
            ensures_clauses: req_str_vec(fm, "ensures_clauses", &fctx)?,
            totality: req_opt_str(fm, "totality", &fctx)?,
            type_invariants: req_str_vec(fm, "type_invariants", &fctx)?,
            explicit_trust: req_str_vec(fm, "explicit_trust", &fctx)?,
            proof_status: req_str(fm, "proof_status", &fctx)?,
            exclusions: req_str_vec(fm, "exclusions", &fctx)?,
        });
    }
    let mut traits = Vec::new();
    if let Some(raw_traits) = m.get("traits") {
        let RawJson::Arr(t_arr) = raw_traits else {
            return Err(format!("{ctx}.traits: expected array"));
        };
        for (idx, item) in t_arr.iter().enumerate() {
            let tctx = format!("{ctx}.traits[{idx}]");
            let tm = as_obj(item, &tctx)?;
            reject_unknown(
                tm,
                &["canonical_id", "export_paths", "file", "line", "dialect", "methods"],
                &tctx,
            )?;
            let mut methods = Vec::new();
            for (midx, mitem) in req_arr(tm, "methods", &tctx)?.iter().enumerate() {
                let mctx = format!("{tctx}.methods[{midx}]");
                let mm = as_obj(mitem, &mctx)?;
                reject_unknown(
                    mm,
                    &[
                        "canonical_id",
                        "name",
                        "export_paths",
                        "signature",
                        "requires_clauses",
                        "ensures_clauses",
                        "totality",
                    ],
                    &mctx,
                )?;
                methods.push(ContractTraitMethodRecord {
                    canonical_id: req_str(mm, "canonical_id", &mctx)?,
                    name: req_str(mm, "name", &mctx)?,
                    export_paths: req_str_vec(mm, "export_paths", &mctx)?,
                    signature: req_str(mm, "signature", &mctx)?,
                    requires_clauses: req_str_vec(mm, "requires_clauses", &mctx)?,
                    ensures_clauses: req_str_vec(mm, "ensures_clauses", &mctx)?,
                    totality: req_opt_str(mm, "totality", &mctx)?,
                });
            }
            traits.push(ContractTraitRecord {
                canonical_id: req_str(tm, "canonical_id", &tctx)?,
                export_paths: req_str_vec(tm, "export_paths", &tctx)?,
                file: req_str(tm, "file", &tctx)?,
                line: req_u32(tm, "line", &tctx)?,
                dialect: req_str(tm, "dialect", &tctx)?,
                methods,
            });
        }
    }
    let mut types = Vec::new();
    if let Some(raw_types) = m.get("types") {
        let RawJson::Arr(y_arr) = raw_types else {
            return Err(format!("{ctx}.types: expected array"));
        };
        for (idx, item) in y_arr.iter().enumerate() {
            let yctx = format!("{ctx}.types[{idx}]");
            let ym = as_obj(item, &yctx)?;
            reject_unknown(
                ym,
                &[
                    "canonical_id",
                    "kind",
                    "export_paths",
                    "file",
                    "line",
                    "dialect",
                    "has_ghost_invariant",
                    "ghost_invariants",
                ],
                &yctx,
            )?;
            types.push(ContractTypeRecord {
                canonical_id: req_str(ym, "canonical_id", &yctx)?,
                kind: req_str(ym, "kind", &yctx)?,
                export_paths: req_str_vec(ym, "export_paths", &yctx)?,
                file: req_str(ym, "file", &yctx)?,
                line: req_u32(ym, "line", &yctx)?,
                dialect: req_str(ym, "dialect", &yctx)?,
                has_ghost_invariant: req_bool(ym, "has_ghost_invariant", &yctx)?,
                ghost_invariants: req_str_vec(ym, "ghost_invariants", &yctx)?,
            });
        }
    }
    Ok(ContractCoverage {
        schema_version: req_str(m, "schema_version", ctx)?,
        package: req_str(m, "package", ctx)?,
        crate_name: req_str(m, "crate_name", ctx)?,
        release: req_str(m, "release", ctx)?,
        implementation: req_str(m, "implementation", ctx)?,
        compiler_revision: opt_opt_str(m, "compiler_revision", ctx)?,
        target: req_str(m, "target", ctx)?,
        config: opt_opt_str(m, "config", ctx)?,
        evidence_identity: req_str(m, "evidence_identity", ctx)?,
        source_tree_sha256: req_str(m, "source_tree_sha256", ctx)?,
        scanner_source_tree_sha256: opt_opt_str(m, "scanner_source_tree_sha256", ctx)?,
        archive_sha256: opt_opt_str(m, "archive_sha256", ctx)?,
        lock_sha256: req_opt_str(m, "lock_sha256", ctx)?,
        inventory_sha256: opt_opt_str(m, "inventory_sha256", ctx)?,
        scan_completeness: parse_scan_completeness(
            &req_str(m, "scan_completeness", ctx)?,
            &format!("{ctx}.scan_completeness"),
        )?,
        known_denominators: req_bool(m, "known_denominators", ctx)?,
        known_empty_api: req_bool(m, "known_empty_api", ctx)?,
        incomplete_reasons: req_str_vec(m, "incomplete_reasons", ctx)?,
        unknown_exports: req_str_vec(m, "unknown_exports", ctx)?,
        counts,
        functions,
        traits,
        types,
    })
}

fn parse_package_release(v: &RawJson, ctx: &str) -> Result<PackageRelease, String> {
    let m = as_obj(v, ctx)?;
    reject_unknown(
        m,
        &[
            "package_id",
            "version",
            "summary",
            "admitted",
            "listed",
            "availability",
            "availability_reason",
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
            "private_helper_count",
            "private_helper_digest",
            "capabilities",
            "limitations",
            "dependencies",
            "examples",
            "evidence_summary",
            "implementations",
            "blocker_refs",
            "contract_coverage",
        ],
        ctx,
    )?;
    let review_level = validate_review_level_label(req_opt_str(m, "review_level", ctx)?.as_deref())?;
    let illustrative_review_level =
        validate_review_level_label(req_opt_str(m, "illustrative_review_level", ctx)?.as_deref())?;

    let pin_ctx = format!("{ctx}.source_pin");
    let pin_m = as_obj(req(m, "source_pin", ctx)?, &pin_ctx)?;
    reject_unknown(
        pin_m,
        &[
            "repository_url",
            "revision",
            "tree_sha256",
            "subdir",
            "archive_sha256",
            "closure_sha256",
            "lockfile_sha256",
            "contract_lock_sha256",
            "contract_lock_status",
            "contract_items",
            "human_approved_contract_digest",
        ],
        &pin_ctx,
    )?;
    let source_pin = SourcePin {
        repository_url: req_str(pin_m, "repository_url", &pin_ctx)?,
        revision: req_str(pin_m, "revision", &pin_ctx)?,
        tree_sha256: req_opt_str(pin_m, "tree_sha256", &pin_ctx)?,
        subdir: req_str(pin_m, "subdir", &pin_ctx)?,
        archive_sha256: req_opt_str(pin_m, "archive_sha256", &pin_ctx)?,
        closure_sha256: req_opt_str(pin_m, "closure_sha256", &pin_ctx)?,
        lockfile_sha256: req_opt_str(pin_m, "lockfile_sha256", &pin_ctx)?,
        contract_lock_sha256: req_opt_str(pin_m, "contract_lock_sha256", &pin_ctx)?,
        contract_lock_status: req_str(pin_m, "contract_lock_status", &pin_ctx)?,
        contract_items: req_opt_u32(pin_m, "contract_items", &pin_ctx)?,
        human_approved_contract_digest: req_bool(
            pin_m,
            "human_approved_contract_digest",
            &pin_ctx,
        )?,
    };

    let lic_ctx = format!("{ctx}.license");
    let lic_m = as_obj(req(m, "license", ctx)?, &lic_ctx)?;
    reject_unknown(lic_m, &["expression", "review_bucket", "notice_files"], &lic_ctx)?;
    let license = LicenseInfo {
        expression: req_str(lic_m, "expression", &lic_ctx)?,
        review_bucket: req_str(lic_m, "review_bucket", &lic_ctx)?,
        notice_files: req_str_vec(lic_m, "notice_files", &lic_ctx)?,
    };

    let attr_ctx = format!("{ctx}.attributes");
    let attr_m = as_obj(req(m, "attributes", ctx)?, &attr_ctx)?;
    reject_unknown(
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
    let ax_m = as_obj(req(attr_m, "axiom_inventory", &attr_ctx)?, &ax_ctx)?;
    reject_unknown(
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
    let mt_m = as_obj(req(attr_m, "maintainer", &attr_ctx)?, &mt_ctx)?;
    reject_unknown(mt_m, &["display", "consent_recorded"], &mt_ctx)?;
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
        reject_unknown(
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
        reject_unknown(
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
    let cap_m = as_obj(req(m, "capabilities", ctx)?, &cap_ctx)?;
    reject_unknown(cap_m, &["supported", "unsupported"], &cap_ctx)?;
    let mut unsupported = Vec::new();
    for (idx, item) in req_arr(cap_m, "unsupported", &cap_ctx)?.iter().enumerate() {
        let uctx = format!("{cap_ctx}.unsupported[{idx}]");
        let um = as_obj(item, &uctx)?;
        reject_unknown(um, &["capability", "reason"], &uctx)?;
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
        reject_unknown(
            dm,
            &["package_id", "version", "source", "selected_export", "targets"],
            &dctx,
        )?;
        dependencies.push(DependencyEdge {
            package_id: req_str(dm, "package_id", &dctx)?,
            version: req_str(dm, "version", &dctx)?,
            source: req_str(dm, "source", &dctx)?,
            selected_export: req_opt_str(dm, "selected_export", &dctx)?,
            targets: req_str_vec(dm, "targets", &dctx)?,
        });
    }

    let mut examples = Vec::new();
    for (idx, item) in req_arr(m, "examples", ctx)?.iter().enumerate() {
        let xctx = format!("{ctx}.examples[{idx}]");
        let xm = as_obj(item, &xctx)?;
        reject_unknown(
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
    let ev_m = as_obj(req(m, "evidence_summary", ctx)?, &ev_ctx)?;
    reject_unknown(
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

    let contract_coverage = match m.get("contract_coverage") {
        None | Some(RawJson::Null) => None,
        Some(raw_cov) => Some(parse_contract_coverage(
            raw_cov,
            &format!("{ctx}.contract_coverage"),
        )?),
    };

    Ok(PackageRelease {
        package_id: req_str(m, "package_id", ctx)?,
        version: req_str(m, "version", ctx)?,
        summary: req_str(m, "summary", ctx)?,
        admitted: req_bool(m, "admitted", ctx)?,
        listed: req_bool(m, "listed", ctx)?,
        availability: parse_availability(
            &req_str(m, "availability", ctx)?,
            &format!("{ctx}.availability"),
        )?,
        availability_reason: req_opt_str(m, "availability_reason", ctx)?,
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
        default_export: req_opt_str(m, "default_export", ctx)?,
        public_exports,
        private_helpers,
        private_helper_count: req_u32(m, "private_helper_count", ctx)?,
        private_helper_digest: req_opt_str(m, "private_helper_digest", ctx)?,
        capabilities,
        limitations: req_str_vec(m, "limitations", ctx)?,
        dependencies,
        examples,
        evidence_summary,
        implementations,
        blocker_refs: req_str_vec(m, "blocker_refs", ctx)?,
        contract_coverage,
    })
}

/// Strictly parses a `CatalogSnapshot` JSON string, rejecting unknown fields at every level,
/// duplicate object keys, invalid literals, and trailing bytes.
pub fn parse_catalog_snapshot_json(raw: &str) -> Result<CatalogSnapshot, String> {
    let val = Parser::new(raw).parse_root()?;
    let ctx = "snapshot";
    let m = as_obj(&val, ctx)?;
    reject_unknown(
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
            "evidence_records",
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
    let mut evidence_records = Vec::new();
    for (idx, item) in req_arr(m, "evidence_records", ctx)?.iter().enumerate() {
        evidence_records.push(parse_evidence_record(
            item,
            &format!("{ctx}.evidence_records[{idx}]"),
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
        evidence_records,
        capabilities,
        implementations,
        packages,
    })
}

// ============================================================================
// Canonicalization, Validation Report & Deterministic Offline Builder
// ============================================================================

/// Computes the canonical SHA-256 digest of a snapshot's deterministic JSON representation.
pub fn compute_snapshot_sha256(snapshot: &CatalogSnapshot) -> String {
    sha256_hex(render_snapshot_json(snapshot).as_bytes())
}

/// Validates a snapshot and returns a structured report explicitly separating offline
/// evidence-graph validation from external cryptographic origin authentication.
pub fn validate_snapshot(snapshot: &CatalogSnapshot) -> SnapshotValidationReport {
    let snapshot_sha256 = compute_snapshot_sha256(snapshot);
    let package_count = snapshot.packages.len();
    let active_package_count = snapshot
        .packages
        .iter()
        .filter(|p| p.available_for_new_locks())
        .count();
    let empty_catalog = package_count == 0;
    match snapshot.validate() {
        Ok(()) => SnapshotValidationReport {
            valid: true,
            catalog_mode: snapshot.catalog_mode,
            snapshot_id: snapshot.snapshot_id.clone(),
            snapshot_sha256,
            evidence_graph_verified: true,
            origin_authenticated: false,
            origin_trust_root: ORIGIN_TRUST_ROOT,
            trust_root_note: ORIGIN_TRUST_ROOT_NOTE,
            package_count,
            active_package_count,
            empty_catalog,
            errors: Vec::new(),
        },
        Err(err) => SnapshotValidationReport {
            valid: false,
            catalog_mode: snapshot.catalog_mode,
            snapshot_id: snapshot.snapshot_id.clone(),
            snapshot_sha256,
            evidence_graph_verified: false,
            origin_authenticated: false,
            origin_trust_root: ORIGIN_TRUST_ROOT,
            trust_root_note: ORIGIN_TRUST_ROOT_NOTE,
            package_count,
            active_package_count,
            empty_catalog,
            errors: vec![err],
        },
    }
}

pub fn render_validation_report_json(report: &SnapshotValidationReport) -> String {
    let mut m = JsonValue::obj();
    m.insert(
        "active_package_count".into(),
        JsonValue::UInt(report.active_package_count as u64),
    );
    m.insert(
        "catalog_mode".into(),
        JsonValue::from_str(report.catalog_mode.as_str()),
    );
    m.insert(
        "empty_catalog".into(),
        JsonValue::Bool(report.empty_catalog),
    );
    m.insert("errors".into(), JsonValue::str_array(&report.errors));
    m.insert(
        "evidence_graph_verified".into(),
        JsonValue::Bool(report.evidence_graph_verified),
    );
    m.insert(
        "origin_authenticated".into(),
        JsonValue::Bool(report.origin_authenticated),
    );
    m.insert(
        "origin_trust_root".into(),
        JsonValue::from_str(report.origin_trust_root),
    );
    m.insert(
        "package_count".into(),
        JsonValue::UInt(report.package_count as u64),
    );
    m.insert("snapshot_id".into(), JsonValue::from_str(&report.snapshot_id));
    m.insert(
        "snapshot_sha256".into(),
        JsonValue::from_str(&report.snapshot_sha256),
    );
    m.insert(
        "trust_root_note".into(),
        JsonValue::from_str(report.trust_root_note),
    );
    m.insert("valid".into(), JsonValue::Bool(report.valid));
    JsonValue::Obj(m).to_json_pretty()
}

/// Returns a canonically sorted copy of `snapshot` so serialization and `snapshot_sha256`
/// are completely independent of input file traversal or collection order.
pub fn canonicalize_snapshot(mut snapshot: CatalogSnapshot) -> CatalogSnapshot {
    snapshot
        .source_evidence
        .sort_by(|a, b| a.evidence_id.cmp(&b.evidence_id));
    snapshot
        .evidence_records
        .sort_by(|a, b| a.evidence_id.cmp(&b.evidence_id));
    snapshot.capabilities.sort_by(|a, b| a.id.cmp(&b.id));
    snapshot
        .implementations
        .sort_by(|a, b| a.impl_id.cmp(&b.impl_id));
    for pkg in &mut snapshot.packages {
        for exp in &mut pkg.public_exports {
            exp.declared_targets.sort();
            exp.declared_targets.dedup();
            exp.api_symbols.sort();
            exp.api_symbols.dedup();
        }
        pkg.public_exports.sort_by(|a, b| a.name.cmp(&b.name));
        pkg.private_helpers
            .sort_by(|a, b| (&a.name, &a.crate_name).cmp(&(&b.name, &b.crate_name)));
        if !pkg.private_helpers.is_empty() {
            pkg.private_helper_count = pkg.private_helpers.len() as u32;
            pkg.private_helper_digest = compute_private_helper_digest(&pkg.private_helpers);
        }
        for dep in &mut pkg.dependencies {
            dep.targets.sort();
            dep.targets.dedup();
        }
        pkg.dependencies.sort_by(|a, b| {
            (&a.package_id, &a.version, &a.selected_export, &a.targets).cmp(&(
                &b.package_id,
                &b.version,
                &b.selected_export,
                &b.targets,
            ))
        });
        pkg.examples.sort_by(|a, b| a.example_id.cmp(&b.example_id));
        for rec in &mut pkg.implementations {
            rec.evidence_refs.sort();
            rec.evidence_refs.dedup();
        }
        pkg.implementations
            .sort_by(|a, b| (&a.impl_id, &a.target_triple).cmp(&(&b.impl_id, &b.target_triple)));
        pkg.capabilities.supported.sort();
        pkg.capabilities.supported.dedup();
        pkg.capabilities
            .unsupported
            .sort_by(|a, b| a.capability.cmp(&b.capability));
        pkg.evidence_summary.evidence_refs.sort();
        pkg.evidence_summary.evidence_refs.dedup();
        pkg.evidence_summary.platforms_tested.sort();
        pkg.evidence_summary.platforms_tested.dedup();
        pkg.blocker_refs.sort();
        pkg.blocker_refs.dedup();
        if let Some(ref mut cov) = pkg.contract_coverage {
            cov.incomplete_reasons.sort();
            cov.incomplete_reasons.dedup();
            cov.unknown_exports.sort();
            cov.unknown_exports.dedup();
            for f in &mut cov.functions {
                f.export_paths.sort();
                f.export_paths.dedup();
                f.type_invariants.sort();
                f.type_invariants.dedup();
                f.explicit_trust.sort();
                f.explicit_trust.dedup();
                f.exclusions.sort();
                f.exclusions.dedup();
            }
            cov.functions.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
            for t in &mut cov.traits {
                t.export_paths.sort();
                t.export_paths.dedup();
                for mm in &mut t.methods {
                    mm.export_paths.sort();
                    mm.export_paths.dedup();
                }
                t.methods
                    .sort_by(|a, b| a.name.cmp(&b.name).then(a.canonical_id.cmp(&b.canonical_id)));
            }
            cov.traits.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
            for ty in &mut cov.types {
                ty.export_paths.sort();
                ty.export_paths.dedup();
                ty.ghost_invariants.sort();
                ty.ghost_invariants.dedup();
            }
            cov.types.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
            if cov.inventory_sha256.is_some() {
                cov.inventory_sha256 = Some(compute_contract_coverage_sha256(cov));
            }
        }
    }
    snapshot
        .packages
        .sort_by(|a, b| (&a.package_id, &a.version).cmp(&(&b.package_id, &b.version)));
    snapshot
}

/// Constructs an empty, structurally valid snapshot containing zero fabricated packages,
/// implementations, reviews, consent, signatures, or badge approvals.
pub fn empty_snapshot(mode: CatalogMode, snapshot_id: &str, generated_at: &str) -> CatalogSnapshot {
    CatalogSnapshot {
        schema: CATALOG_SNAPSHOT_SCHEMA,
        kind: CATALOG_SNAPSHOT_KIND.to_string(),
        catalog_mode: mode,
        snapshot_id: snapshot_id.to_string(),
        generated_at: generated_at.to_string(),
        synthetic_data_present: false,
        reference_impl_id: String::new(),
        review_levels_allowed: ALLOWED_REVIEW_LEVEL_LABELS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        source_evidence: Vec::new(),
        evidence_records: Vec::new(),
        capabilities: Vec::new(),
        implementations: Vec::new(),
        packages: Vec::new(),
    }
}

fn sorted_json_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory '{}': {e}", dir.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|e| format!("failed to read entry in '{}': {e}", dir.display()))?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read_json_file(path: &Path) -> Result<RawJson, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    Parser::new(&raw)
        .parse_root()
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn load_snapshot_input_dir(dir: &Path, mode: CatalogMode) -> Result<CatalogSnapshot, String> {
    let snapshot_json = dir.join("snapshot.json");
    if snapshot_json.is_file() {
        let raw = fs::read_to_string(&snapshot_json)
            .map_err(|e| format!("failed to read '{}': {e}", snapshot_json.display()))?;
        let mut snap = parse_catalog_snapshot_json(&raw)?;
        snap.catalog_mode = mode;
        return Ok(snap);
    }

    // Check optional meta.json; otherwise synthesize an empty header (zero fabricated releases/reviews).
    let mut snap = empty_snapshot(mode, "empty-snapshot", "1970-01-01T00:00:00Z");
    let meta_json = dir.join("meta.json");
    if meta_json.is_file() {
        let raw = read_json_file(&meta_json)?;
        let m = as_obj(&raw, "meta.json")?;
        reject_unknown(
            m,
            &[
                "snapshot_id",
                "generated_at",
                "reference_impl_id",
                "synthetic_data_present",
            ],
            "meta.json",
        )?;
        if m.contains_key("snapshot_id") {
            snap.snapshot_id = req_str(m, "snapshot_id", "meta.json")?;
        }
        if m.contains_key("generated_at") {
            snap.generated_at = req_str(m, "generated_at", "meta.json")?;
        }
        if m.contains_key("reference_impl_id") {
            snap.reference_impl_id = req_str(m, "reference_impl_id", "meta.json")?;
        }
        if m.contains_key("synthetic_data_present") {
            snap.synthetic_data_present = req_bool(m, "synthetic_data_present", "meta.json")?;
        }
    }

    for p in sorted_json_files(&dir.join("capabilities"))? {
        snap.capabilities
            .push(parse_capability_def(&read_json_file(&p)?, &p.display().to_string())?);
    }
    for p in sorted_json_files(&dir.join("source_evidence"))? {
        snap.source_evidence
            .push(parse_source_evidence(&read_json_file(&p)?, &p.display().to_string())?);
    }
    for p in sorted_json_files(&dir.join("evidence"))? {
        snap.evidence_records
            .push(parse_evidence_record(&read_json_file(&p)?, &p.display().to_string())?);
    }
    for p in sorted_json_files(&dir.join("implementations"))? {
        snap.implementations
            .push(parse_compiler_impl(&read_json_file(&p)?, &p.display().to_string())?);
    }
    for p in sorted_json_files(&dir.join("packages"))? {
        snap.packages
            .push(parse_package_release(&read_json_file(&p)?, &p.display().to_string())?);
    }

    Ok(snap)
}

/// Deterministically builds, canonicalizes, and validates a catalog snapshot from either a
/// single JSON file or an input directory.
///
/// Fails closed in `CatalogMode::PublicDeployed` when raw inputs contain forbidden local paths,
/// private refs, unadmitted candidates, synthetic/fixture entries, or unstripped private helpers.
/// Use `build_snapshot_from_input_with_options(..., true)` to explicitly project raw input
/// through `to_public_projection()`.
///
/// An empty real input directory produces a valid empty snapshot (`packages: []`,
/// `empty_catalog: true`) without inventing any packages, reviews, consent, or approvals.
pub fn build_snapshot_from_input(input: &Path, mode: CatalogMode) -> Result<BuiltSnapshot, String> {
    build_snapshot_from_input_with_options(input, mode, false)
}

/// Like `build_snapshot_from_input`, with explicit opt-in `project = true` to run
/// `to_public_projection()` before canonicalizing and validating in `PublicDeployed` mode.
pub fn build_snapshot_from_input_with_options(
    input: &Path,
    mode: CatalogMode,
    project: bool,
) -> Result<BuiltSnapshot, String> {
    if !input.exists() {
        return Err(format!("snapshot input path does not exist: '{}'", input.display()));
    }
    let raw_snapshot = if input.is_file() {
        let raw = fs::read_to_string(input)
            .map_err(|e| format!("failed to read '{}': {e}", input.display()))?;
        let mut s = parse_catalog_snapshot_json(&raw)?;
        if mode == CatalogMode::PublicDeployed && project {
            s = s.to_public_projection();
        } else {
            s.catalog_mode = mode;
        }
        s
    } else if input.is_dir() {
        let mut s = load_snapshot_input_dir(input, mode)?;
        if mode == CatalogMode::PublicDeployed && project {
            s = s.to_public_projection();
        }
        s
    } else {
        return Err(format!(
            "snapshot input '{}' is neither a file nor a directory",
            input.display()
        ));
    };

    let snapshot = canonicalize_snapshot(raw_snapshot);
    let report = validate_snapshot(&snapshot);
    if !report.valid {
        return Err(report.errors.join("; "));
    }
    let canonical_json = render_snapshot_json(&snapshot);
    let snapshot_sha256 = sha256_hex(canonical_json.as_bytes());
    Ok(BuiltSnapshot {
        snapshot,
        canonical_json,
        snapshot_sha256,
        report,
    })
}

/// Writes `contents` atomically to `output` using a sibling temp file and rename.
pub fn write_file_atomic(output: &Path, contents: &[u8]) -> Result<(), String> {
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() && !parent.exists() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create output directory '{}': {e}", parent.display()))?;
    }
    let file_name = output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("snapshot.json");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));
    fs::write(&tmp_path, contents)
        .map_err(|e| format!("failed to write temp file '{}': {e}", tmp_path.display()))?;
    if let Err(e) = fs::rename(&tmp_path, output) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to rename '{}' to '{}': {e}",
            tmp_path.display(),
            output.display()
        ));
    }
    Ok(())
}

// ============================================================================
// Raw `tools/contracts/coverage.py` Report -> Typed `ContractCoverage` Importer
// ============================================================================

/// Explicit binding options required when converting a raw `coverage.py` report into
/// a typed catalog `ContractCoverage` inventory.
///
/// Both `scanner_source_tree_sha256` (from the raw scan report) and `release_tree_sha256`
/// (from the packed release archive) are preserved distinctly — one is never substituted
/// for the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportCoverageOptions {
    pub package: String,
    pub version: String,
    pub release_tree_sha256: String,
    pub archive_sha256: String,
    pub implementation: String,
    pub impl_revision: String,
    pub target: String,
    pub evidence_identity: String,
    pub lock_sha256: Option<String>,
    pub config: Option<String>,
    pub expected_crate: Option<String>,
    pub expected_scanner_tree_sha256: Option<String>,
}

fn opt_str_vec_raw(
    m: &BTreeMap<String, RawJson>,
    key: &str,
    ctx: &str,
) -> Result<Vec<String>, String> {
    match m.get(key) {
        None | Some(RawJson::Null) => Ok(Vec::new()),
        Some(RawJson::Arr(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                match item {
                    RawJson::Str(s) => out.push(s.clone()),
                    _ => return Err(format!("{ctx}.{key}[{idx}]: expected string")),
                }
            }
            Ok(out)
        }
        Some(_) => Err(format!("{ctx}.{key}: expected array")),
    }
}

fn format_raw_unknown_export(item: &RawJson, ctx: &str) -> Result<String, String> {
    match item {
        RawJson::Str(s) => Ok(s.clone()),
        RawJson::Obj(m) => {
            let kind = opt_opt_str(m, "kind", ctx)?.unwrap_or_else(|| "unknown".to_string());
            let path = opt_opt_str(m, "path", ctx)?.unwrap_or_default();
            let file = opt_opt_str(m, "file", ctx)?.unwrap_or_default();
            let line = match m.get("line") {
                Some(RawJson::UInt(n)) => Some(*n),
                None | Some(RawJson::Null) => None,
                Some(_) => return Err(format!("{ctx}.line: expected unsigned integer")),
            };
            let loc = match (file.is_empty(), line) {
                (false, Some(l)) => format!(" ({file}:{l})"),
                (false, None) => format!(" ({file})"),
                _ => String::new(),
            };
            Ok(format!("{kind}: {path}{loc}"))
        }
        _ => Err(format!("{ctx}: expected string or object")),
    }
}

fn format_raw_ghost_invariant(item: &RawJson, ctx: &str) -> Result<String, String> {
    match item {
        RawJson::Str(s) => Ok(s.clone()),
        RawJson::Obj(m) => {
            let name = opt_opt_str(m, "name", ctx)?.unwrap_or_default();
            let text = req_str(m, "text", ctx)?;
            if name.is_empty() {
                Ok(text)
            } else {
                Ok(format!("{name}: {text}"))
            }
        }
        _ => Err(format!("{ctx}: expected string or object")),
    }
}

/// Parses a raw `tools/contracts/coverage.py` JSON report (`schema = "shed-contract-coverage-v1"`)
/// and converts it into a typed, content-bound `ContractCoverage` inventory.
///
/// Fails closed on:
/// - wrong or missing `schema`
/// - invalid SHA-256 hex for `release_tree_sha256`, `archive_sha256`, raw `source_tree_sha256`,
///   or `lock_sha256`
/// - mismatched `crate`, explicit `package`, `target`, `lock_sha256`, or expected scanner digest
/// - missing `build_trust` object
/// - duplicate canonical IDs or duplicate `export_paths`
/// - clause-to-bucket contradictions or count mismatches
/// - claiming `scan_completeness == "complete"` when unresolved items, unknown exports,
///   incomplete reasons, or non-complete enumeration/classification completeness are present
pub fn convert_coverage_report_json(
    raw_json: &str,
    opts: &ImportCoverageOptions,
) -> Result<ContractCoverage, String> {
    if opts.package.trim().is_empty() {
        return Err("import-coverage requires non-empty package".to_string());
    }
    if opts.version.trim().is_empty() {
        return Err("import-coverage requires non-empty version".to_string());
    }
    if opts.implementation.trim().is_empty() {
        return Err("import-coverage requires non-empty implementation".to_string());
    }
    if opts.impl_revision.trim().is_empty() {
        return Err("import-coverage requires non-empty impl_revision".to_string());
    }
    if opts.target.trim().is_empty() {
        return Err("import-coverage requires non-empty target".to_string());
    }
    if opts.evidence_identity.trim().is_empty() {
        return Err("import-coverage requires non-empty evidence_identity".to_string());
    }
    if !crate::sha256::is_valid_sha256_hex(&opts.release_tree_sha256) {
        return Err(format!(
            "invalid release_tree_sha256 '{}' (expected 64 lowercase hex chars)",
            opts.release_tree_sha256
        ));
    }
    if !crate::sha256::is_valid_sha256_hex(&opts.archive_sha256) {
        return Err(format!(
            "invalid archive_sha256 '{}' (expected 64 lowercase hex chars)",
            opts.archive_sha256
        ));
    }
    if let Some(ref l) = opts.lock_sha256 {
        if !crate::sha256::is_valid_sha256_hex(l) {
            return Err(format!(
                "invalid lock_sha256 '{}' (expected 64 lowercase hex chars)",
                l
            ));
        }
    }
    if let Some(ref exp_scan) = opts.expected_scanner_tree_sha256 {
        if !crate::sha256::is_valid_sha256_hex(exp_scan) {
            return Err(format!(
                "invalid expected_scanner_tree_sha256 '{}' (expected 64 lowercase hex chars)",
                exp_scan
            ));
        }
    }

    let root = Parser::new(raw_json).parse_root()?;
    let m = as_obj(&root, "coverage_report")?;
    let schema = req_str(m, "schema", "coverage_report")?;
    if schema != CONTRACT_COVERAGE_SCHEMA {
        return Err(format!(
            "coverage_report.schema must be '{}' (got '{}')",
            CONTRACT_COVERAGE_SCHEMA, schema
        ));
    }

    // Require build_trust object so raw report dialect/trust metadata cannot be silently dropped.
    let _bt = as_obj(
        req(m, "build_trust", "coverage_report")?,
        "coverage_report.build_trust",
    )?;

    // coverage.py uses "unreleased" for scans made before a version is assigned.
    let release = req_str(m, "release", "coverage_report")?;
    if release != "unreleased" && release != opts.version {
        return Err(format!(
            "coverage_report.release '{}' does not match requested version '{}'",
            release, opts.version
        ));
    }
    let crate_name = req_str(m, "crate", "coverage_report")?;
    if crate_name.trim().is_empty() {
        return Err("coverage_report.crate must be non-empty".to_string());
    }
    if let Some(ref exp_crate) = opts.expected_crate {
        if &crate_name != exp_crate {
            return Err(format!(
                "coverage_report.crate '{}' does not match expected crate '{}'",
                crate_name, exp_crate
            ));
        }
    }
    if let Some(raw_pkg) = opt_opt_str(m, "package", "coverage_report")? {
        if raw_pkg != crate_name && raw_pkg != opts.package {
            return Err(format!(
                "coverage_report.package '{}' does not match requested package '{}'",
                raw_pkg, opts.package
            ));
        }
    }
    if let Some(raw_target) = opt_opt_str(m, "target", "coverage_report")? {
        if !raw_target.is_empty()
            && raw_target != "unknown"
            && raw_target != "host"
            && raw_target != opts.target
        {
            return Err(format!(
                "coverage_report.target '{}' does not match requested target '{}'",
                raw_target, opts.target
            ));
        }
    }

    let scanner_sha = req_str(m, "source_tree_sha256", "coverage_report")?;
    if !crate::sha256::is_valid_sha256_hex(&scanner_sha) {
        return Err(format!(
            "coverage_report.source_tree_sha256 '{}' is not a valid 64-hex SHA-256 digest",
            scanner_sha
        ));
    }
    if let Some(ref exp_scan) = opts.expected_scanner_tree_sha256 {
        if &scanner_sha != exp_scan {
            return Err(format!(
                "stale or mismatched scanner_source_tree_sha256: report has '{}', expected '{}'",
                scanner_sha, exp_scan
            ));
        }
    }

    let raw_lock = opt_opt_str(m, "lock_sha256", "coverage_report")?;
    if let Some(ref rl) = raw_lock {
        if !crate::sha256::is_valid_sha256_hex(rl) {
            return Err(format!(
                "coverage_report.lock_sha256 '{}' is not a valid 64-hex SHA-256 digest",
                rl
            ));
        }
    }
    let lock_sha256 = match (&raw_lock, &opts.lock_sha256) {
        (Some(rl), Some(ol)) if rl != ol => {
            return Err(format!(
                "coverage_report.lock_sha256 '{}' does not match requested lock_sha256 '{}'",
                rl, ol
            ));
        }
        (Some(rl), _) => Some(rl.clone()),
        (None, Some(ol)) => Some(ol.clone()),
        (None, None) => None,
    };

    let scan_completeness = parse_scan_completeness(
        &req_str(m, "scan_completeness", "coverage_report")?,
        "coverage_report.scan_completeness",
    )?;
    let enum_comp = opt_opt_str(m, "enumeration_completeness", "coverage_report")?;
    let class_comp = opt_opt_str(m, "classification_completeness", "coverage_report")?;

    let mut incomplete_reasons = opt_str_vec_raw(m, "incomplete_reasons", "coverage_report")?;
    incomplete_reasons.sort();
    incomplete_reasons.dedup();

    let mut unknown_exports = Vec::new();
    if let Some(RawJson::Arr(u_arr)) = m.get("unknown_exports") {
        for (idx, item) in u_arr.iter().enumerate() {
            unknown_exports.push(format_raw_unknown_export(
                item,
                &format!("coverage_report.unknown_exports[{idx}]"),
            )?);
        }
    } else if m.contains_key("unknown_exports") {
        return Err("coverage_report.unknown_exports: expected array".to_string());
    }
    unknown_exports.sort();
    unknown_exports.dedup();

    let cm = as_obj(
        req(m, "counts", "coverage_report")?,
        "coverage_report.counts",
    )?;
    let counts = ContractCoverageCounts {
        reachable_canonical_total: req_u32(
            cm,
            "reachable_canonical_total",
            "coverage_report.counts",
        )?,
        ensures_present: req_u32(cm, "ensures_present", "coverage_report.counts")?,
        requires_only: req_u32(cm, "requires_only", "coverage_report.counts")?,
        neither: req_u32(cm, "neither", "coverage_report.counts")?,
        unresolved: req_u32(cm, "unresolved", "coverage_report.counts")?,
        defined_public_total: req_u32(cm, "defined_public_total", "coverage_report.counts")?,
        duplicate_export_aliases: req_u32(
            cm,
            "duplicate_export_aliases",
            "coverage_report.counts",
        )?,
    };

    if scan_completeness == ScanCompleteness::Complete {
        if enum_comp.as_deref().is_some_and(|s| s != "complete") {
            return Err(format!(
                "coverage_report claims scan_completeness='complete' while enumeration_completeness='{}'",
                enum_comp.unwrap_or_default()
            ));
        }
        if class_comp.as_deref().is_some_and(|s| s != "complete") {
            return Err(format!(
                "coverage_report claims scan_completeness='complete' while classification_completeness='{}'",
                class_comp.unwrap_or_default()
            ));
        }
        if counts.unresolved > 0 || !unknown_exports.is_empty() || !incomplete_reasons.is_empty() {
            return Err(format!(
                "coverage_report claims scan_completeness='complete' with unresolved={}, unknown_exports={}, incomplete_reasons={}",
                counts.unresolved,
                unknown_exports.len(),
                incomplete_reasons.len()
            ));
        }
    }

    let mut functions = Vec::new();
    let mut seen_fn_ids = std::collections::BTreeSet::new();
    let mut ensures_n = 0u32;
    let mut req_n = 0u32;
    let mut neither_n = 0u32;
    let mut unresolved_n = 0u32;
    for (idx, item) in req_arr(m, "functions", "coverage_report")?
        .iter()
        .enumerate()
    {
        let fctx = format!("coverage_report.functions[{idx}]");
        let fm = as_obj(item, &fctx)?;
        let canonical_id = req_str(fm, "canonical_id", &fctx)?;
        if canonical_id.trim().is_empty() {
            return Err(format!("{fctx}.canonical_id must be non-empty"));
        }
        if !seen_fn_ids.insert(canonical_id.clone()) {
            return Err(format!(
                "coverage_report has duplicate function canonical_id '{canonical_id}'"
            ));
        }
        let mut export_paths = req_str_vec(fm, "export_paths", &fctx)?;
        {
            let mut seen_ep = std::collections::BTreeSet::new();
            for ep in &export_paths {
                if ep.trim().is_empty() {
                    return Err(format!("{fctx}.export_paths contains empty path"));
                }
                if !seen_ep.insert(ep.as_str()) {
                    return Err(format!(
                        "{fctx}.export_paths contains duplicate path '{ep}'"
                    ));
                }
            }
        }
        export_paths.sort();

        let bucket = parse_contract_bucket(
            &req_str(fm, "bucket", &fctx)?,
            &format!("{fctx}.bucket"),
        )?;
        let requires_clauses = req_str_vec(fm, "requires_clauses", &fctx)?;
        let ensures_clauses = req_str_vec(fm, "ensures_clauses", &fctx)?;
        match bucket {
            ContractBucket::EnsuresPresent => {
                if ensures_clauses.is_empty() {
                    return Err(format!(
                        "{fctx} ('{canonical_id}') has bucket 'ensures_present' with empty ensures_clauses"
                    ));
                }
                ensures_n += 1;
            }
            ContractBucket::RequiresOnly => {
                if !ensures_clauses.is_empty() || requires_clauses.is_empty() {
                    return Err(format!(
                        "{fctx} ('{canonical_id}') has bucket 'requires_only' inconsistent with clauses"
                    ));
                }
                req_n += 1;
            }
            ContractBucket::Neither => {
                if !ensures_clauses.is_empty() || !requires_clauses.is_empty() {
                    return Err(format!(
                        "{fctx} ('{canonical_id}') has bucket 'neither' with non-empty clauses"
                    ));
                }
                neither_n += 1;
            }
            ContractBucket::Unresolved => {
                unresolved_n += 1;
            }
        }
        let mut type_invariants = opt_str_vec_raw(fm, "type_invariants", &fctx)?;
        type_invariants.sort();
        type_invariants.dedup();
        let mut explicit_trust = opt_str_vec_raw(fm, "explicit_trust", &fctx)?;
        explicit_trust.sort();
        explicit_trust.dedup();
        let mut exclusions = opt_str_vec_raw(fm, "exclusions", &fctx)?;
        exclusions.sort();
        exclusions.dedup();

        functions.push(ContractFunctionRecord {
            canonical_id,
            export_paths,
            file: req_str(fm, "file", &fctx)?,
            line: req_u32(fm, "line", &fctx)?,
            signature: req_str(fm, "signature", &fctx)?,
            bucket,
            requires_clauses,
            ensures_clauses,
            totality: opt_opt_str(fm, "totality", &fctx)?,
            type_invariants,
            explicit_trust,
            proof_status: opt_opt_str(fm, "proof_status", &fctx)?
                .unwrap_or_else(|| "unknown".to_string()),
            exclusions,
        });
    }
    functions.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));

    if functions.len() as u32 != counts.reachable_canonical_total
        || ensures_n != counts.ensures_present
        || req_n != counts.requires_only
        || neither_n != counts.neither
        || unresolved_n != counts.unresolved
    {
        return Err(format!(
            "coverage_report function list counts (len={}, ensures={}, req={}, neither={}, unresolved={}) do not match declared counts (total={}, ensures={}, req={}, neither={}, unresolved={})",
            functions.len(),
            ensures_n,
            req_n,
            neither_n,
            unresolved_n,
            counts.reachable_canonical_total,
            counts.ensures_present,
            counts.requires_only,
            counts.neither,
            counts.unresolved
        ));
    }
    if unresolved_n > 0 && scan_completeness == ScanCompleteness::Complete {
        return Err(format!(
            "coverage_report cannot claim scan_completeness='complete' with {unresolved_n} unresolved function(s)"
        ));
    }

    let mut traits = Vec::new();
    let mut seen_trait_ids = std::collections::BTreeSet::new();
    if let Some(RawJson::Arr(t_arr)) = m.get("traits") {
        for (idx, item) in t_arr.iter().enumerate() {
            let tctx = format!("coverage_report.traits[{idx}]");
            let tm = as_obj(item, &tctx)?;
            let cid = req_str(tm, "canonical_id", &tctx)?;
            if !seen_trait_ids.insert(cid.clone()) {
                return Err(format!("coverage_report has duplicate trait canonical_id '{cid}'"));
            }
            let mut export_paths = opt_str_vec_raw(tm, "export_paths", &tctx)?;
            export_paths.sort();
            export_paths.dedup();
            let mut methods = Vec::new();
            let mut seen_method_ids = std::collections::BTreeSet::new();
            if let Some(RawJson::Arr(m_arr)) = tm.get("methods") {
                for (midx, mitem) in m_arr.iter().enumerate() {
                    let mctx = format!("{tctx}.methods[{midx}]");
                    let mm = as_obj(mitem, &mctx)?;
                    let mcid = req_str(mm, "canonical_id", &mctx)?;
                    if !seen_method_ids.insert(mcid.clone()) {
                        return Err(format!(
                            "{tctx} has duplicate method canonical_id '{mcid}'"
                        ));
                    }
                    let mut mep = opt_str_vec_raw(mm, "export_paths", &mctx)?;
                    mep.sort();
                    mep.dedup();
                    methods.push(ContractTraitMethodRecord {
                        canonical_id: mcid,
                        name: req_str(mm, "name", &mctx)?,
                        export_paths: mep,
                        signature: req_str(mm, "signature", &mctx)?,
                        requires_clauses: opt_str_vec_raw(mm, "requires_clauses", &mctx)?,
                        ensures_clauses: opt_str_vec_raw(mm, "ensures_clauses", &mctx)?,
                        totality: opt_opt_str(mm, "totality", &mctx)?,
                    });
                }
            }
            methods.sort_by(|a, b| a.name.cmp(&b.name).then(a.canonical_id.cmp(&b.canonical_id)));
            traits.push(ContractTraitRecord {
                canonical_id: cid,
                export_paths,
                file: req_str(tm, "file", &tctx)?,
                line: req_u32(tm, "line", &tctx)?,
                dialect: opt_opt_str(tm, "dialect", &tctx)?.unwrap_or_else(|| "rt".to_string()),
                methods,
            });
        }
    }
    traits.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));

    let mut types = Vec::new();
    let mut seen_type_ids = std::collections::BTreeSet::new();
    if let Some(RawJson::Arr(y_arr)) = m.get("types") {
        for (idx, item) in y_arr.iter().enumerate() {
            let yctx = format!("coverage_report.types[{idx}]");
            let ym = as_obj(item, &yctx)?;
            let cid = req_str(ym, "canonical_id", &yctx)?;
            if !seen_type_ids.insert(cid.clone()) {
                return Err(format!("coverage_report has duplicate type canonical_id '{cid}'"));
            }
            let mut export_paths = opt_str_vec_raw(ym, "export_paths", &yctx)?;
            export_paths.sort();
            export_paths.dedup();
            let mut ghost_invariants = Vec::new();
            if let Some(RawJson::Arr(g_arr)) = ym.get("ghost_invariants") {
                for (gidx, gitem) in g_arr.iter().enumerate() {
                    ghost_invariants.push(format_raw_ghost_invariant(
                        gitem,
                        &format!("{yctx}.ghost_invariants[{gidx}]"),
                    )?);
                }
            }
            ghost_invariants.sort();
            ghost_invariants.dedup();
            let has_ghost_invariant = ym
                .get("has_ghost_invariant")
                .and_then(|v| match v {
                    RawJson::Bool(b) => Some(*b),
                    _ => None,
                })
                .unwrap_or(!ghost_invariants.is_empty());
            types.push(ContractTypeRecord {
                canonical_id: cid,
                kind: req_str(ym, "kind", &yctx)?,
                export_paths,
                file: req_str(ym, "file", &yctx)?,
                line: req_u32(ym, "line", &yctx)?,
                dialect: opt_opt_str(ym, "dialect", &yctx)?.unwrap_or_else(|| "rt".to_string()),
                has_ghost_invariant,
                ghost_invariants,
            });
        }
    }
    types.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));

    let known_denominators = scan_completeness == ScanCompleteness::Complete;
    let known_empty_api = known_denominators && counts.reachable_canonical_total == 0;

    let cov = ContractCoverage {
        schema_version: CONTRACT_COVERAGE_SCHEMA.to_string(),
        package: opts.package.clone(),
        crate_name,
        release: opts.version.clone(),
        implementation: opts.implementation.clone(),
        compiler_revision: Some(opts.impl_revision.clone()),
        target: opts.target.clone(),
        config: opts.config.clone(),
        evidence_identity: opts.evidence_identity.clone(),
        source_tree_sha256: opts.release_tree_sha256.clone(),
        scanner_source_tree_sha256: Some(scanner_sha),
        archive_sha256: Some(opts.archive_sha256.clone()),
        lock_sha256,
        inventory_sha256: None,
        scan_completeness,
        known_denominators,
        known_empty_api,
        incomplete_reasons,
        unknown_exports,
        counts,
        functions,
        traits,
        types,
    };
    Ok(cov.with_inventory_sha256())
}
