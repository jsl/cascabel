//! Explicit offline opt-in bridge to the proved plain-Rattle decision gate (`shed_proved_gate`).
//!
//! Legacy `shed verify` and `shed plan` remain unchanged when `--proved-gate <path>` is not
//! passed. When enabled, this module normalizes the real resolved graph, export table,
//! transitive closure certificate, evidence identity, and policy summary into the `SG1` ASCII
//! protocol, executes the user-supplied gate binary, and fails closed on any unavailable
//! binary, unsupported domain, invalid witness, malformed output, or disagreement.
//!
//! Trust boundary: identifier-to-integer normalization, filesystem reads, manifest parsing,
//! and SHA-256 digests happen here in Rust. Digests are opaque equality tokens; no
//! cryptographic collision-resistance or semantic-equivalence claims are made.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::ShedError;
use crate::format::{json_quote, OutputFormat};
use crate::graph::{resolve_plan, GraphPlan};
use crate::manifest::{CrateExportPolicy, LoadedWorkspace, PackageKind, PackageManifest};
use crate::sha256::Sha256;
use crate::verify::{verify_workspace, VerificationReport};

pub const GATE_PROTOCOL_MAGIC: &str = "SG1";
pub const PROVED_MAX_CRATES: usize = 256;
pub const PROVED_MAX_EDGES: usize = 1024;
pub const PROVED_MAX_ROOTS: usize = 64;
pub const PROVED_MAX_PACKAGES: usize = 128;

/// Normalized `SG1` payload and summary metadata constructed from a real Shed plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedGateInput {
    pub payload: String,
    pub payload_sha256: String,
    pub n_crates: usize,
    pub n_packages: usize,
    pub n_edges: usize,
    pub n_roots: usize,
    pub expected_checks: u64,
    pub over_bound: bool,
}

/// Verified outcome returned by executing the external proved gate binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvedGateReport {
    pub gate_bin: String,
    pub gate_bin_sha256: String,
    pub payload_sha256: String,
    pub verdict: String,
    pub checks_run: u64,
    pub n_crates: usize,
    pub n_packages: usize,
    pub n_edges: usize,
    pub n_roots: usize,
    pub raw_output: String,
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

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize_hex()
}

/// Normalizes a real Shed `GraphPlan` and its resolved `PackageManifest` map into an `SG1`
/// payload covering graph order (`G`), export resolution (`E`), transitive closure (`C`),
/// and diagnostic policy aggregation (`P`).
pub fn normalize_plan_to_sg1(
    plan: &GraphPlan,
    resolved_pkgs: &BTreeMap<String, PackageManifest>,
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
                message: format!("resolved package '{}' missing during normalization", c.package_id),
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

    // Edges: (dependent, dependency) matching `tools/shed/proved/src/lib.rt`.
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

    // Roots: crates belonging to `plan.roots` (public exports for library packages, all crates
    // for binary/single-crate packages).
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
    let n_roots = roots.len();
    let over_bound = n_crates > PROVED_MAX_CRATES
        || n_packages > PROVED_MAX_PACKAGES
        || n_edges > PROVED_MAX_EDGES
        || n_roots > PROVED_MAX_ROOTS;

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
            n_roots,
            expected_checks: 1,
            over_bound: true,
        });
    }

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

    let mut expected_checks: u64 = 1;

    // 2. Export resolution check (`E`) for every resolved edge.
    for &(dep_idx, target_idx) in &edges {
        let (cp, cv, _, _, _, _) = crate_records[dep_idx as usize];
        let (tp, tv, te, _, _, _) = crate_records[target_idx as usize];
        writeln!(
            out,
            "E {} {} {} {} {} 1 {} {}",
            n_crates, cp, cv, tp, tv, te, target_idx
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
        expected_checks += 1;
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

        writeln!(out, "C {} {} {} {} {}", n_crates, n_edges, n_roots, n_crates, n_crates).unwrap();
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
        expected_checks += 1;
    }

    // 4. Policy aggregation check (`P`) — reports Listed (2) for pure-Rattle preflight (never
    // fabricates a Proved tier), and Unsupported (4) for non-pure-Rattle kinds without proof.
    if n_crates > 0 {
        writeln!(out, "P {}", n_crates).unwrap();
        for c in &plan.crates {
            let (tier, unproved_mask, foreign_mask) = match c.kind {
                PackageKind::PureRattle => (2u64, 0u64, 0u64), // Listed (preflight only, no Bazel verdict yet)
                PackageKind::RattleBinary | PackageKind::RustDialect => (2u64, 1u64, 0u64),
                PackageKind::ForeignFfi => (4u64, 1u64, 1u64), // Unsupported (foreign FFI boundary)
            };
            writeln!(out, "{} 0 {} {} 0", tier, unproved_mask, foreign_mask).unwrap();
        }
        expected_checks += 1;
    }

    writeln!(out, "Z").unwrap();
    let payload_sha256 = sha256_hex(out.as_bytes());
    Ok(NormalizedGateInput {
        payload: out,
        payload_sha256,
        n_crates,
        n_packages,
        n_edges,
        n_roots,
        expected_checks,
        over_bound: false,
    })
}

/// Runs the user-supplied `gate_bin` on `normalized`, failing closed on any unavailable binary,
/// non-zero exit, malformed output, rejection, or check-count disagreement.
pub fn run_proved_gate(
    gate_bin: &Path,
    normalized: &NormalizedGateInput,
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

    let mut child = Command::new(gate_bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "failed to execute proved gate binary '{}': {}",
                gate_bin.display(),
                e
            ),
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(normalized.payload.as_bytes())
            .map_err(|e| ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!("failed to write SG1 payload to proved gate: {}", e),
            })?;
    }

    let output = child.wait_with_output().map_err(|e| ShedError::VerificationFailed {
        stage: "proved-gate",
        message: format!("failed waiting for proved gate binary: {}", e),
    })?;

    let stdout = String::from_utf8(output.stdout).map_err(|_| ShedError::VerificationFailed {
        stage: "proved-gate",
        message: "proved gate emitted non-UTF-8 output".to_string(),
    })?;

    if !output.status.success() {
        let verdict_line = stdout
            .lines()
            .rev()
            .find(|l| l.starts_with("VERDICT "))
            .unwrap_or("VERDICT UNKNOWN");
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate refused plan (exit={:?}): {} [gate_sha256={}, payload_sha256={}]",
                output.status.code(),
                verdict_line,
                gate_bin_sha256,
                normalized.payload_sha256
            ),
        });
    }

    // Fail closed on malformed output or disagreement with expected checks.
    let mut verdict_lines = Vec::new();
    let mut per_check_lines: u64 = 0;
    for line in stdout.lines() {
        if line.contains("REJECT") || line.contains("PARSE_ERROR") {
            return Err(ShedError::VerificationFailed {
                stage: "proved-gate",
                message: format!(
                    "proved gate reported unexpected failure line despite exit 0: '{}'",
                    line
                ),
            });
        }
        if line == "ORDER ACCEPT"
            || line == "EXPORT ACCEPT"
            || line == "CLOSURE ACCEPT"
            || line == "REUSE ACCEPT"
            || line.starts_with("POLICY OK ")
        {
            per_check_lines += 1;
        }
        if line.starts_with("VERDICT ") {
            verdict_lines.push(line);
        }
    }
    if verdict_lines.len() != 1 {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "malformed proved gate output: expected exactly 1 VERDICT line, found {}",
                verdict_lines.len()
            ),
        });
    }
    let Some(checks_str) = verdict_lines[0].strip_prefix("VERDICT ACCEPT checks=") else {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "malformed proved gate verdict line: '{}'",
                verdict_lines[0]
            ),
        });
    };
    let checks_run: u64 = checks_str.trim().parse().map_err(|_| ShedError::VerificationFailed {
        stage: "proved-gate",
        message: format!("invalid check count in verdict line: '{}'", verdict_lines[0]),
    })?;
    if checks_run != normalized.expected_checks || checks_run == 0 {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate check count disagreement: gate ran {}, expected {}",
                checks_run, normalized.expected_checks
            ),
        });
    }
    if per_check_lines != checks_run {
        return Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: format!(
                "proved gate per-check line count disagreement: saw {} accepted check lines, verdict claimed {}",
                per_check_lines, checks_run
            ),
        });
    }

    Ok(ProvedGateReport {
        gate_bin: gate_bin.display().to_string(),
        gate_bin_sha256,
        payload_sha256: normalized.payload_sha256.clone(),
        verdict: "ACCEPT".to_string(),
        checks_run,
        n_crates: normalized.n_crates,
        n_packages: normalized.n_packages,
        n_edges: normalized.n_edges,
        n_roots: normalized.n_roots,
        raw_output: stdout,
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
    normalize_plan_to_sg1(&plan, &resolved_pkgs)
}

/// Runs standard Rust preflight verification followed by the explicit offline proved gate.
pub fn verify_workspace_with_proved_gate(
    ws: &LoadedWorkspace,
    requested_roots: &[String],
    gate_bin: &Path,
) -> Result<(VerificationReport, ProvedGateReport), ShedError> {
    let vrep = verify_workspace(ws, requested_roots)?;
    let (plan, resolved_pkgs) = resolve_plan(ws, requested_roots)?;
    let normalized = normalize_plan_to_sg1(&plan, &resolved_pkgs)?;
    let grep = run_proved_gate(gate_bin, &normalized)?;
    Ok((vrep, grep))
}

/// Renders combined verification + proved gate output in text or JSON format.
pub fn render_proved_gate_report(
    vrep: &VerificationReport,
    grep: &ProvedGateReport,
    fmt: OutputFormat,
) -> Result<String, ShedError> {
    match fmt {
        OutputFormat::Json => {
            let mut out = String::new();
            writeln!(
                out,
                "{{\"verdict\":{},\"checks_run\":{},\"n_crates\":{},\"n_packages\":{},\"n_edges\":{},\"n_roots\":{},\"gate_bin_sha256\":{},\"payload_sha256\":{},\"proof_verdict\":{},\"signed\":false,\"authorizes_publish\":false,\"rust_policy_checked\":{}}}",
                json_quote(&grep.verdict),
                grep.checks_run,
                grep.n_crates,
                grep.n_packages,
                grep.n_edges,
                grep.n_roots,
                json_quote(&grep.gate_bin_sha256),
                json_quote(&grep.payload_sha256),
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
                "graph: crates={} packages={} edges={} roots={}",
                grep.n_crates, grep.n_packages, grep.n_edges, grep.n_roots
            )
            .unwrap();
            writeln!(out, "gate_bin_sha256: {}", grep.gate_bin_sha256).unwrap();
            writeln!(out, "payload_sha256: {}", grep.payload_sha256).unwrap();
            writeln!(out, "rust_preflight_proof_verdict: {}", vrep.proof_verdict).unwrap();
            writeln!(out, "signed: false").unwrap();
            writeln!(out, "authorizes_publish: false").unwrap();
            Ok(out)
        }
        OutputFormat::Toml => Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "--proved-gate supports --format text and --format json only (got toml)".to_string(),
        }),
        OutputFormat::JsonV2 => Err(ShedError::VerificationFailed {
            stage: "proved-gate",
            message: "--proved-gate supports --format text and --format json only (got json-v2)".to_string(),
        }),
    }
}
