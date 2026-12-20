//! `shed publish --dry-run`: an offline preview of what a publication would contain.
//!
//! The preview reuses `pack_workspace` and a check-only `sync_locked` inside a private
//! staging directory under `TMPDIR`, removed before returning. Nothing is written to the
//! project, nothing is uploaded, and no gate is relaxed: `verify` preflight runs unchanged
//! and its result is reported. Actual publication is not implemented and is refused.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::ShedError;
use crate::format::{json_quote, push_json_string_array, OutputFormat};
use crate::lockfile::SourceLock;
use crate::manifest::{ContractLockStatus, LoadedWorkspace, PackageKind};
use crate::pack::{pack_workspace, sync_locked};
use crate::sha256::sha256_hex;
use crate::verify::verify_workspace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishDryRunReport {
    pub dry_run: bool,
    pub published: bool,
    pub would_publish: bool,
    pub authorizes_publish: bool,
    pub signed: bool,
    pub proof_verdict: &'static str,
    /// SHA-256 of the `Shed.lock` text a real pack would write.
    pub lock_sha256: String,
    /// `Ok(())` when strict `shed verify` preflight passes, otherwise its error.
    pub verify_preflight: Result<(), String>,
    pub unapproved_packages: Vec<String>,
    pub lock: SourceLock,
}

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn refuse(message: impl Into<String>) -> ShedError {
    ShedError::Refused {
        command: "publish",
        message: message.into(),
    }
}

fn private_staging(project_root: &Path) -> Result<Staging, ShedError> {
    let base = std::env::temp_dir();
    let base = fs::canonicalize(&base).map_err(|e| ShedError::Io {
        path: base.display().to_string(),
        message: e.to_string(),
    })?;
    if base.starts_with(project_root) {
        return Err(refuse(format!(
            "TMPDIR '{}' is inside the project; set TMPDIR outside it so the preview writes nothing there",
            base.display()
        )));
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let dir = base.join(format!(
        "shed-publish-dry-run-{}-{nanos}",
        std::process::id()
    ));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    // `create` (not `create_all`) fails if the path already exists, including as a symlink.
    builder.create(&dir).map_err(|e| ShedError::Io {
        path: dir.display().to_string(),
        message: e.to_string(),
    })?;
    Ok(Staging(dir))
}

pub fn publish_dry_run(
    ws: &LoadedWorkspace,
    roots: &[String],
) -> Result<PublishDryRunReport, ShedError> {
    let staging = private_staging(&ws.root_dir)?;
    let pack_dir = staging.0.join("pack");
    let lockfile = staging.0.join("Shed.lock");
    let packed = pack_workspace(ws, roots, &pack_dir, Some(&lockfile))?;
    // Prove the staged archives replay against the lock, as a consumer would check them.
    sync_locked(&lockfile, &pack_dir, None, true, None, None, false)?;
    let lock_text = fs::read(&lockfile).map_err(|e| ShedError::Io {
        path: lockfile.display().to_string(),
        message: e.to_string(),
    })?;
    let verify_preflight = verify_workspace(ws, roots)
        .map(|_| ())
        .map_err(|e| e.to_string());
    drop(staging);

    let has_unlocked_rust_dialect = packed.lock.packages.iter().any(|p| {
        if p.crates.is_empty() {
            p.kind == PackageKind::RustDialect && p.contract_status != ContractLockStatus::Locked
        } else {
            p.crates.iter().any(|c| {
                c.kind == PackageKind::RustDialect
                    && c.contract_status != ContractLockStatus::Locked
            })
        }
    });
    let proof_verdict = if has_unlocked_rust_dialect {
        "unproved-rust-dialect"
    } else {
        packed.proof_verdict
    };
    Ok(PublishDryRunReport {
        dry_run: true,
        published: false,
        would_publish: false,
        authorizes_publish: packed.authorizes_publish,
        signed: packed.signed,
        proof_verdict,
        lock_sha256: sha256_hex(&lock_text),
        verify_preflight,
        unapproved_packages: packed.unapproved_packages,
        lock: packed.lock,
    })
}

const NOTE: &str = "dry run only: nothing was uploaded or written to the project; publishing is not implemented and requires separate review";

pub fn render_publish_dry_run(
    report: &PublishDryRunReport,
    format: OutputFormat,
) -> Result<String, ShedError> {
    match format {
        OutputFormat::Text => Ok(render_text(report)),
        OutputFormat::Json => Ok(render_json(report)),
        OutputFormat::Toml | OutputFormat::JsonV2 => {
            Err(refuse("--dry-run supports --format text or json"))
        }
    }
}

fn render_text(r: &PublishDryRunReport) -> String {
    let mut out = String::from("Shed publish preview (dry run, offline)\n");
    out.push_str(&format!(
        "toolchain: rattle={} bazel={}\n",
        r.lock.toolchain.rattle_commit, r.lock.toolchain.bazel_version
    ));
    out.push_str(&format!("lock_sha256: {}\n", r.lock_sha256));
    out.push_str(&format!(
        "verify_preflight: {}\n",
        match &r.verify_preflight {
            Ok(()) => "pass".to_owned(),
            Err(e) => format!("refused ({e})"),
        }
    ));
    out.push_str(&format!(
        "status: published={} would_publish={} authorizes_publish={} signed={} proof_verdict={}\n",
        r.published, r.would_publish, r.authorizes_publish, r.signed, r.proof_verdict
    ));
    for pkg in &r.lock.packages {
        out.push_str(&format!(
            "package: {} {} (crate={}, license={}, target={})\n",
            pkg.id, pkg.version, pkg.crate_name, pkg.license, pkg.bazel_target
        ));
        out.push_str(&format!(
            "  approval: contracts={} approved={} review_state={}\n",
            pkg.contract_status, pkg.contract_approved, pkg.review_state
        ));
        out.push_str(&format!(
            "  archive: {} bytes={} sha256={}\n",
            pkg.archive, pkg.archive_bytes, pkg.archive_sha256
        ));
        out.push_str(&format!(
            "  source_tree_sha256: {}\n",
            pkg.source_tree_sha256
        ));
        out.push_str(&format!("  files ({}):\n", pkg.file_count));
        for f in &pkg.files {
            out.push_str(&format!("    {} {} {}\n", f.sha256, f.bytes, f.path));
        }
    }
    out.push_str(&format!("note: {NOTE}\n"));
    out
}

fn render_json(r: &PublishDryRunReport) -> String {
    let mut out = String::from("{\n");
    out.push_str(&format!("  \"dry_run\": {},\n", r.dry_run));
    out.push_str(&format!("  \"published\": {},\n", r.published));
    out.push_str(&format!("  \"would_publish\": {},\n", r.would_publish));
    out.push_str(&format!(
        "  \"authorizes_publish\": {},\n",
        r.authorizes_publish
    ));
    out.push_str(&format!("  \"signed\": {},\n", r.signed));
    out.push_str(&format!(
        "  \"proof_verdict\": {},\n",
        json_quote(r.proof_verdict)
    ));
    out.push_str(&format!(
        "  \"toolchain\": {{\"rattle_commit\": {}, \"bazel_version\": {}}},\n",
        json_quote(&r.lock.toolchain.rattle_commit),
        json_quote(&r.lock.toolchain.bazel_version)
    ));
    out.push_str(&format!(
        "  \"lock_sha256\": {},\n",
        json_quote(&r.lock_sha256)
    ));
    out.push_str(&format!(
        "  \"verify_preflight\": {{\"passed\": {}, \"error\": {}}},\n",
        r.verify_preflight.is_ok(),
        match &r.verify_preflight {
            Ok(()) => "null".to_owned(),
            Err(e) => json_quote(e),
        }
    ));
    out.push_str("  \"unapproved_packages\": ");
    push_json_string_array(&mut out, &r.unapproved_packages);
    out.push_str(",\n  \"packages\": [\n");
    for (idx, pkg) in r.lock.packages.iter().enumerate() {
        out.push_str(&format!(
            "    {{\"id\": {}, \"version\": {}, \"crate_name\": {}, \"license\": {}, \"bazel_target\": {}, \
             \"contract_status\": {}, \"contract_approved\": {}, \"review_state\": {}, \
             \"archive\": {}, \"archive_bytes\": {}, \"archive_sha256\": {}, \"source_tree_sha256\": {}, \
             \"manifest_sha256\": {}, \"files\": [",
            json_quote(&pkg.id),
            json_quote(&pkg.version.to_string()),
            json_quote(&pkg.crate_name),
            json_quote(&pkg.license),
            json_quote(&pkg.bazel_target),
            json_quote(pkg.contract_status.as_str()),
            pkg.contract_approved,
            json_quote(&pkg.review_state),
            json_quote(&pkg.archive),
            pkg.archive_bytes,
            json_quote(&pkg.archive_sha256),
            json_quote(&pkg.source_tree_sha256),
            json_quote(&pkg.manifest_sha256),
        ));
        for (fi, f) in pkg.files.iter().enumerate() {
            if fi > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!(
                "{{\"path\": {}, \"bytes\": {}, \"sha256\": {}}}",
                json_quote(&f.path),
                f.bytes,
                json_quote(&f.sha256)
            ));
        }
        out.push_str("]}");
        if idx + 1 < r.lock.packages.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str(&format!("  ],\n  \"note\": {}\n}}\n", json_quote(NOTE)));
    out
}
