use crate::error::ShedError;
use crate::graph::{GraphPlan, PlannedCrate, PlannedPackage};
use crate::lockfile::LockedPackage;
use crate::manifest::ToolchainReport;
use crate::pack::{LockReport, PackReport, SyncReport};
use crate::verify::VerificationReport;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Toml,
    Json,
    JsonV2,
}

impl OutputFormat {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "text" => Some(OutputFormat::Text),
            "toml" => Some(OutputFormat::Toml),
            "json" => Some(OutputFormat::Json),
            "json-v2" => Some(OutputFormat::JsonV2),
            _ => None,
        }
    }
}

pub fn render_plan(plan: &GraphPlan, format: OutputFormat) -> Result<String, ShedError> {
    match format {
        OutputFormat::Text => Ok(render_plan_text(plan)),
        OutputFormat::Toml => render_plan_toml(plan),
        OutputFormat::Json => Ok(render_plan_json(plan)),
        OutputFormat::JsonV2 => Err(ShedError::Refused {
            command: "plan",
            message: "json-v2 is currently rendered via outcome::render_outcome_json".to_string(),
        }),
    }
}

pub fn render_verification(
    report: &VerificationReport,
    format: OutputFormat,
) -> Result<String, ShedError> {
    match format {
        OutputFormat::Text => Ok(render_verification_text(report)),
        OutputFormat::Toml => render_verification_toml(report),
        OutputFormat::Json => Ok(render_verification_json(report)),
        OutputFormat::JsonV2 => Err(ShedError::Refused {
            command: "verify",
            message: "json-v2 is currently rendered via outcome::render_outcome_json".to_string(),
        }),
    }
}

pub fn render_toolchain(
    report: &ToolchainReport,
    format: OutputFormat,
) -> Result<String, ShedError> {
    match format {
        OutputFormat::Text => Ok(render_toolchain_text(report)),
        OutputFormat::Toml => render_toolchain_toml(report),
        OutputFormat::Json => Ok(render_toolchain_json(report)),
        OutputFormat::JsonV2 => Err(ShedError::Refused {
            command: "validate-toolchain",
            message: "json-v2 is currently supported for plan and verify".to_string(),
        }),
    }
}

pub fn render_pack(report: &PackReport, format: OutputFormat) -> Result<String, ShedError> {
    match format {
        OutputFormat::Text => Ok(render_pack_text(report)),
        OutputFormat::Toml => render_pack_toml(report),
        OutputFormat::Json => Ok(render_pack_json(report)),
        OutputFormat::JsonV2 => Err(ShedError::Refused {
            command: "pack",
            message: "json-v2 is currently supported for plan and verify".to_string(),
        }),
    }
}

pub fn render_lock(report: &LockReport, format: OutputFormat) -> Result<String, ShedError> {
    match format {
        OutputFormat::Text => Ok(render_lock_text(report)),
        OutputFormat::Toml => render_lock_toml(report),
        OutputFormat::Json => Ok(render_lock_json(report)),
        OutputFormat::JsonV2 => Err(ShedError::Refused {
            command: "lock",
            message: "json-v2 is currently supported for plan and verify".to_string(),
        }),
    }
}

pub fn render_sync(report: &SyncReport, format: OutputFormat) -> Result<String, ShedError> {
    match format {
        OutputFormat::Text => Ok(render_sync_text(report)),
        OutputFormat::Toml => render_sync_toml(report),
        OutputFormat::Json => Ok(render_sync_json(report)),
        OutputFormat::JsonV2 => Err(ShedError::Refused {
            command: "sync",
            message: "json-v2 is currently supported for plan and verify".to_string(),
        }),
    }
}

fn render_plan_text(plan: &GraphPlan) -> String {
    let mut out = String::new();
    out.push_str("Shed local graph plan (M0)\n");
    out.push_str(&format!(
        "toolchain: rattle={} bazel={}\n",
        plan.toolchain.rattle_commit, plan.toolchain.bazel_version
    ));
    out.push_str(&format!("roots: {}\n", plan.roots.join(", ")));
    out.push_str(&format!(
        "status: authorizes_publish={} claims_verified={} signed={}\n",
        plan.authorizes_publish, plan.claims_verified, plan.signed
    ));
    out.push_str("build_order:\n");
    for (idx, pkg) in plan.packages.iter().enumerate() {
        let deps = if pkg.dependencies.is_empty() {
            "none".to_string()
        } else {
            pkg.dependencies.join(", ")
        };
        if pkg.multi_crate {
            let exports = if pkg.public_exports.is_empty() {
                "none".to_string()
            } else {
                pkg.public_exports.join(", ")
            };
            let helpers = if pkg.private_helpers.is_empty() {
                "none".to_string()
            } else {
                pkg.private_helpers.join(", ")
            };
            let default_part = match &pkg.default_export {
                Some(d) => format!(", default_export={}", d),
                None => String::new(),
            };
            out.push_str(&format!(
                "  {}. {} (multi-crate, version={}, source={}, public_exports=[{}], private_helpers=[{}]{}, deps=[{}])\n",
                idx + 1,
                pkg.id,
                pkg.version,
                pkg.source,
                exports,
                helpers,
                default_part,
                deps
            ));
        } else {
            out.push_str(&format!(
                "  {}. {} (crate={}, version={}, kind={}, source={}, contracts={}, deps=[{}])\n",
                idx + 1,
                pkg.id,
                pkg.crate_name,
                pkg.version,
                pkg.kind,
                pkg.source,
                pkg.contract_status,
                deps
            ));
        }
    }
    if plan.has_multi_crate() {
        out.push_str("crate_build_order:\n");
        for (idx, c) in plan.crates.iter().enumerate() {
            let deps = if c.resolved_deps.is_empty() {
                "none".to_string()
            } else {
                c.resolved_deps.join(", ")
            };
            let const_part = if c.const_eval { ", const_eval=true" } else { "" };
            out.push_str(&format!(
                "  {}. {} (crate={}, export={}, kind={}{}, contracts={}, deps=[{}])\n",
                idx + 1,
                c.canonical_id(),
                c.crate_name,
                c.export,
                c.kind,
                const_part,
                c.contract_status,
                deps
            ));
        }
    }
    out
}

fn plan_to_toml_table(plan: &GraphPlan) -> toml::Table {
    let mut root = toml::Table::new();
    let multi = plan.has_multi_crate();
    root.insert(
        "schema".to_string(),
        toml::Value::Integer(if multi { 2 } else { 1 }),
    );
    root.insert(
        "authorizes_publish".to_string(),
        toml::Value::Boolean(plan.authorizes_publish),
    );
    root.insert(
        "claims_verified".to_string(),
        toml::Value::Boolean(plan.claims_verified),
    );
    root.insert("signed".to_string(), toml::Value::Boolean(plan.signed));
    root.insert(
        "roots".to_string(),
        toml::Value::Array(
            plan.roots
                .iter()
                .map(|r| toml::Value::String(r.clone()))
                .collect(),
        ),
    );
    root.insert(
        "toolchain".to_string(),
        toml::Value::Table(toolchain_to_toml_table(&plan.toolchain)),
    );
    let pkgs = plan
        .packages
        .iter()
        .map(|p| toml::Value::Table(planned_package_to_toml_table(p, multi)))
        .collect();
    root.insert("packages".to_string(), toml::Value::Array(pkgs));
    if multi {
        let crates = plan
            .crates
            .iter()
            .map(|c| toml::Value::Table(planned_crate_to_toml_table(c)))
            .collect();
        root.insert("crates".to_string(), toml::Value::Array(crates));
    }
    root
}

fn planned_package_to_toml_table(pkg: &PlannedPackage, include_multi: bool) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("id".to_string(), toml::Value::String(pkg.id.clone()));
    t.insert(
        "crate_name".to_string(),
        toml::Value::String(pkg.crate_name.clone()),
    );
    t.insert(
        "version".to_string(),
        toml::Value::String(pkg.version.to_string()),
    );
    t.insert(
        "license".to_string(),
        toml::Value::String(pkg.license.clone()),
    );
    t.insert(
        "kind".to_string(),
        toml::Value::String(pkg.kind.as_str().to_string()),
    );
    t.insert(
        "rel_dir".to_string(),
        toml::Value::String(pkg.rel_dir.clone()),
    );
    t.insert(
        "source_root".to_string(),
        toml::Value::String(pkg.source_root.clone()),
    );
    t.insert(
        "bazel_target".to_string(),
        toml::Value::String(pkg.bazel_target.clone()),
    );
    t.insert("rattle_std".to_string(), toml::Value::Boolean(pkg.rattle_std));
    t.insert(
        "source".to_string(),
        toml::Value::String(pkg.source.to_string()),
    );
    t.insert(
        "dependencies".to_string(),
        toml::Value::Array(
            pkg.dependencies
                .iter()
                .map(|d| toml::Value::String(d.clone()))
                .collect(),
        ),
    );
    t.insert(
        "contract_status".to_string(),
        toml::Value::String(pkg.contract_status.as_str().to_string()),
    );
    if let Some(ref lock) = pkg.contract_lock {
        t.insert(
            "contract_lock".to_string(),
            toml::Value::String(lock.clone()),
        );
    }
    if let Some(items) = pkg.contract_items {
        t.insert(
            "contract_items".to_string(),
            toml::Value::Integer(items as i64),
        );
    }
    if include_multi {
        t.insert(
            "multi_crate".to_string(),
            toml::Value::Boolean(pkg.multi_crate),
        );
        if let Some(ref def_exp) = pkg.default_export {
            t.insert(
                "default_export".to_string(),
                toml::Value::String(def_exp.clone()),
            );
        }
        t.insert(
            "public_exports".to_string(),
            toml::Value::Array(
                pkg.public_exports
                    .iter()
                    .map(|e| toml::Value::String(e.clone()))
                    .collect(),
            ),
        );
        t.insert(
            "private_helpers".to_string(),
            toml::Value::Array(
                pkg.private_helpers
                    .iter()
                    .map(|h| toml::Value::String(h.clone()))
                    .collect(),
            ),
        );
    }
    t
}

fn planned_crate_to_toml_table(c: &PlannedCrate) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert(
        "package_id".to_string(),
        toml::Value::String(c.package_id.clone()),
    );
    t.insert("name".to_string(), toml::Value::String(c.name.clone()));
    t.insert(
        "crate_name".to_string(),
        toml::Value::String(c.crate_name.clone()),
    );
    t.insert(
        "export".to_string(),
        toml::Value::String(c.export.as_str().to_string()),
    );
    t.insert(
        "kind".to_string(),
        toml::Value::String(c.kind.as_str().to_string()),
    );
    t.insert(
        "source_root".to_string(),
        toml::Value::String(c.source_root.clone()),
    );
    t.insert(
        "bazel_target".to_string(),
        toml::Value::String(c.bazel_target.clone()),
    );
    t.insert("rattle_std".to_string(), toml::Value::Boolean(c.rattle_std));
    t.insert("const_eval".to_string(), toml::Value::Boolean(c.const_eval));
    t.insert(
        "local_deps".to_string(),
        toml::Value::Array(
            c.local_deps
                .iter()
                .map(|d| toml::Value::String(d.clone()))
                .collect(),
        ),
    );
    t.insert(
        "external_deps".to_string(),
        toml::Value::Array(
            c.external_deps
                .iter()
                .map(|d| toml::Value::String(d.clone()))
                .collect(),
        ),
    );
    t.insert(
        "resolved_deps".to_string(),
        toml::Value::Array(
            c.resolved_deps
                .iter()
                .map(|d| toml::Value::String(d.clone()))
                .collect(),
        ),
    );
    t.insert(
        "contract_status".to_string(),
        toml::Value::String(c.contract_status.as_str().to_string()),
    );
    if let Some(ref lock) = c.contract_lock {
        t.insert(
            "contract_lock".to_string(),
            toml::Value::String(lock.clone()),
        );
    }
    if let Some(items) = c.contract_items {
        t.insert(
            "contract_items".to_string(),
            toml::Value::Integer(items as i64),
        );
    }
    t
}

fn toolchain_to_toml_table(tc: &ToolchainReport) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert(
        "rattle_commit".to_string(),
        toml::Value::String(tc.rattle_commit.clone()),
    );
    t.insert(
        "bazel_version".to_string(),
        toml::Value::String(tc.bazel_version.clone()),
    );
    if let Some(ref m) = tc.module_bazel_checked {
        t.insert(
            "module_bazel_checked".to_string(),
            toml::Value::String(m.clone()),
        );
    }
    if let Some(ref b) = tc.bazelversion_checked {
        t.insert(
            "bazelversion_checked".to_string(),
            toml::Value::String(b.clone()),
        );
    }
    t.insert(
        "expected_rattle_checked".to_string(),
        toml::Value::Boolean(tc.expected_rattle_checked),
    );
    t.insert(
        "expected_bazel_checked".to_string(),
        toml::Value::Boolean(tc.expected_bazel_checked),
    );
    t
}

fn render_plan_toml(plan: &GraphPlan) -> Result<String, ShedError> {
    let table = plan_to_toml_table(plan);
    toml::to_string_pretty(&table).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn render_plan_json(plan: &GraphPlan) -> String {
    let multi = plan.has_multi_crate();
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"schema\": {},\n", if multi { 2 } else { 1 }));
    out.push_str(&format!(
        "  \"authorizes_publish\": {},\n",
        plan.authorizes_publish
    ));
    out.push_str(&format!(
        "  \"claims_verified\": {},\n",
        plan.claims_verified
    ));
    out.push_str(&format!("  \"signed\": {},\n", plan.signed));
    out.push_str("  \"roots\": ");
    push_json_string_array(&mut out, &plan.roots);
    out.push_str(",\n");
    out.push_str("  \"toolchain\": ");
    push_toolchain_json(&mut out, &plan.toolchain, 2);
    out.push_str(",\n");
    out.push_str("  \"packages\": [\n");
    for (idx, pkg) in plan.packages.iter().enumerate() {
        push_planned_package_json(&mut out, pkg, 4, multi);
        if idx + 1 < plan.packages.len() {
            out.push(',');
        }
        out.push('\n');
    }
    if multi {
        out.push_str("  ],\n");
        out.push_str("  \"crates\": [\n");
        for (idx, c) in plan.crates.iter().enumerate() {
            push_planned_crate_json(&mut out, c, 4);
            if idx + 1 < plan.crates.len() {
                out.push(',');
            }
            out.push('\n');
        }
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn render_verification_text(report: &VerificationReport) -> String {
    let mut out = String::new();
    out.push_str("Shed local verification preflight (M0)\n");
    out.push_str("mode: preflight\n");
    out.push_str(&format!(
        "toolchain: rattle={} bazel={}\n",
        report.plan.toolchain.rattle_commit, report.plan.toolchain.bazel_version
    ));
    out.push_str(&format!("roots: {}\n", report.plan.roots.join(", ")));
    out.push_str(&format!(
        "policy_checked: {}\nproof_verdict: {}\nsigned: {}\nauthorizes_publish: {}\n",
        report.policy_checked, report.proof_verdict, report.signed, report.authorizes_publish
    ));
    out.push_str("contract_locks_checked:\n");
    if report.contract_locks_checked.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for (id, info) in &report.contract_locks_checked {
            out.push_str(&format!(
                "  - {}: {} (items={}, specs={}, types={})\n",
                id, info.path, info.items, info.specs, info.types
            ));
        }
    }
    out
}

fn render_verification_toml(report: &VerificationReport) -> Result<String, ShedError> {
    let mut root = toml::Table::new();
    root.insert(
        "mode".to_string(),
        toml::Value::String("preflight".to_string()),
    );
    root.insert(
        "policy_checked".to_string(),
        toml::Value::Boolean(report.policy_checked),
    );
    root.insert(
        "proof_verdict".to_string(),
        toml::Value::String(report.proof_verdict.to_string()),
    );
    root.insert("signed".to_string(), toml::Value::Boolean(report.signed));
    root.insert(
        "authorizes_publish".to_string(),
        toml::Value::Boolean(report.authorizes_publish),
    );
    let mut locks = toml::Table::new();
    for (id, info) in &report.contract_locks_checked {
        let mut lt = toml::Table::new();
        lt.insert("path".to_string(), toml::Value::String(info.path.clone()));
        lt.insert("items".to_string(), toml::Value::Integer(info.items as i64));
        lt.insert("specs".to_string(), toml::Value::Integer(info.specs as i64));
        lt.insert("types".to_string(), toml::Value::Integer(info.types as i64));
        locks.insert(id.clone(), toml::Value::Table(lt));
    }
    root.insert(
        "contract_locks_checked".to_string(),
        toml::Value::Table(locks),
    );
    root.insert(
        "plan".to_string(),
        toml::Value::Table(plan_to_toml_table(&report.plan)),
    );
    toml::to_string_pretty(&root).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn render_verification_json(report: &VerificationReport) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"mode\": \"preflight\",\n");
    out.push_str(&format!("  \"policy_checked\": {},\n", report.policy_checked));
    out.push_str(&format!(
        "  \"proof_verdict\": {},\n",
        json_quote(report.proof_verdict)
    ));
    out.push_str(&format!("  \"signed\": {},\n", report.signed));
    out.push_str(&format!(
        "  \"authorizes_publish\": {},\n",
        report.authorizes_publish
    ));
    out.push_str("  \"contract_locks_checked\": {");
    if !report.contract_locks_checked.is_empty() {
        out.push('\n');
        let total = report.contract_locks_checked.len();
        for (idx, (id, info)) in report.contract_locks_checked.iter().enumerate() {
            out.push_str(&format!(
                "    {}: {{\"path\": {}, \"items\": {}, \"specs\": {}, \"types\": {}}}",
                json_quote(id),
                json_quote(&info.path),
                info.items,
                info.specs,
                info.types
            ));
            if idx + 1 < total {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ");
    }
    out.push_str("},\n");
    out.push_str("  \"roots\": ");
    push_json_string_array(&mut out, &report.plan.roots);
    out.push_str(",\n");
    out.push_str("  \"toolchain\": ");
    push_toolchain_json(&mut out, &report.plan.toolchain, 2);
    out.push_str("\n}\n");
    out
}

fn render_toolchain_text(report: &ToolchainReport) -> String {
    let mut out = String::new();
    out.push_str("Shed toolchain validation: OK\n");
    out.push_str(&format!("rattle_commit: {}\n", report.rattle_commit));
    out.push_str(&format!("bazel_version: {}\n", report.bazel_version));
    if let Some(ref m) = report.module_bazel_checked {
        out.push_str(&format!("module_bazel_checked: {}\n", m));
    }
    if let Some(ref b) = report.bazelversion_checked {
        out.push_str(&format!("bazelversion_checked: {}\n", b));
    }
    out
}

fn render_toolchain_toml(report: &ToolchainReport) -> Result<String, ShedError> {
    let table = toolchain_to_toml_table(report);
    toml::to_string_pretty(&table).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn render_toolchain_json(report: &ToolchainReport) -> String {
    let mut out = String::new();
    push_toolchain_json(&mut out, report, 0);
    out.push('\n');
    out
}

fn push_toolchain_json(out: &mut String, tc: &ToolchainReport, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str("{\n");
    out.push_str(&format!(
        "{}\"rattle_commit\": {},\n",
        inner,
        json_quote(&tc.rattle_commit)
    ));
    out.push_str(&format!(
        "{}\"bazel_version\": {},\n",
        inner,
        json_quote(&tc.bazel_version)
    ));
    out.push_str(&format!(
        "{}\"module_bazel_checked\": {},\n",
        inner,
        match &tc.module_bazel_checked {
            Some(s) => json_quote(s),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!(
        "{}\"bazelversion_checked\": {},\n",
        inner,
        match &tc.bazelversion_checked {
            Some(s) => json_quote(s),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!(
        "{}\"expected_rattle_checked\": {},\n",
        inner, tc.expected_rattle_checked
    ));
    out.push_str(&format!(
        "{}\"expected_bazel_checked\": {}\n",
        inner, tc.expected_bazel_checked
    ));
    out.push_str(&format!("{}}}", pad));
}

fn push_planned_package_json(
    out: &mut String,
    pkg: &PlannedPackage,
    indent: usize,
    include_multi: bool,
) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str(&format!("{}{{\n", pad));
    out.push_str(&format!("{}\"id\": {},\n", inner, json_quote(&pkg.id)));
    out.push_str(&format!(
        "{}\"crate_name\": {},\n",
        inner,
        json_quote(&pkg.crate_name)
    ));
    out.push_str(&format!(
        "{}\"version\": {},\n",
        inner,
        json_quote(&pkg.version.to_string())
    ));
    out.push_str(&format!(
        "{}\"license\": {},\n",
        inner,
        json_quote(&pkg.license)
    ));
    out.push_str(&format!(
        "{}\"kind\": {},\n",
        inner,
        json_quote(pkg.kind.as_str())
    ));
    out.push_str(&format!(
        "{}\"rel_dir\": {},\n",
        inner,
        json_quote(&pkg.rel_dir)
    ));
    out.push_str(&format!(
        "{}\"source_root\": {},\n",
        inner,
        json_quote(&pkg.source_root)
    ));
    out.push_str(&format!(
        "{}\"bazel_target\": {},\n",
        inner,
        json_quote(&pkg.bazel_target)
    ));
    out.push_str(&format!("{}\"rattle_std\": {},\n", inner, pkg.rattle_std));
    out.push_str(&format!(
        "{}\"source\": {},\n",
        inner,
        json_quote(&pkg.source.to_string())
    ));
    out.push_str(&format!("{}\"dependencies\": ", inner));
    push_json_string_array(out, &pkg.dependencies);
    out.push_str(",\n");
    out.push_str(&format!(
        "{}\"contract_status\": {},\n",
        inner,
        json_quote(pkg.contract_status.as_str())
    ));
    out.push_str(&format!(
        "{}\"contract_lock\": {},\n",
        inner,
        match &pkg.contract_lock {
            Some(s) => json_quote(s),
            None => "null".to_string(),
        }
    ));
    if include_multi {
        out.push_str(&format!(
            "{}\"contract_items\": {},\n",
            inner,
            match pkg.contract_items {
                Some(n) => n.to_string(),
                None => "null".to_string(),
            }
        ));
        out.push_str(&format!("{}\"multi_crate\": {},\n", inner, pkg.multi_crate));
        out.push_str(&format!(
            "{}\"default_export\": {},\n",
            inner,
            match &pkg.default_export {
                Some(s) => json_quote(s),
                None => "null".to_string(),
            }
        ));
        out.push_str(&format!("{}\"public_exports\": ", inner));
        push_json_string_array(out, &pkg.public_exports);
        out.push_str(",\n");
        out.push_str(&format!("{}\"private_helpers\": ", inner));
        push_json_string_array(out, &pkg.private_helpers);
        out.push('\n');
    } else {
        out.push_str(&format!(
            "{}\"contract_items\": {}\n",
            inner,
            match pkg.contract_items {
                Some(n) => n.to_string(),
                None => "null".to_string(),
            }
        ));
    }
    out.push_str(&format!("{}}}", pad));
}

fn push_planned_crate_json(out: &mut String, c: &PlannedCrate, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str(&format!("{}{{\n", pad));
    out.push_str(&format!(
        "{}\"package_id\": {},\n",
        inner,
        json_quote(&c.package_id)
    ));
    out.push_str(&format!("{}\"name\": {},\n", inner, json_quote(&c.name)));
    out.push_str(&format!(
        "{}\"crate_name\": {},\n",
        inner,
        json_quote(&c.crate_name)
    ));
    out.push_str(&format!(
        "{}\"export\": {},\n",
        inner,
        json_quote(c.export.as_str())
    ));
    out.push_str(&format!(
        "{}\"kind\": {},\n",
        inner,
        json_quote(c.kind.as_str())
    ));
    out.push_str(&format!(
        "{}\"source_root\": {},\n",
        inner,
        json_quote(&c.source_root)
    ));
    out.push_str(&format!(
        "{}\"bazel_target\": {},\n",
        inner,
        json_quote(&c.bazel_target)
    ));
    out.push_str(&format!("{}\"rattle_std\": {},\n", inner, c.rattle_std));
    out.push_str(&format!("{}\"const_eval\": {},\n", inner, c.const_eval));
    out.push_str(&format!("{}\"local_deps\": ", inner));
    push_json_string_array(out, &c.local_deps);
    out.push_str(",\n");
    out.push_str(&format!("{}\"external_deps\": ", inner));
    push_json_string_array(out, &c.external_deps);
    out.push_str(",\n");
    out.push_str(&format!("{}\"resolved_deps\": ", inner));
    push_json_string_array(out, &c.resolved_deps);
    out.push_str(",\n");
    out.push_str(&format!(
        "{}\"contract_status\": {},\n",
        inner,
        json_quote(c.contract_status.as_str())
    ));
    out.push_str(&format!(
        "{}\"contract_lock\": {},\n",
        inner,
        match &c.contract_lock {
            Some(s) => json_quote(s),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!(
        "{}\"contract_items\": {}\n",
        inner,
        match c.contract_items {
            Some(n) => n.to_string(),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!("{}}}", pad));
}

pub(crate) fn push_json_string_array(out: &mut String, items: &[String]) {
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&json_quote(item));
    }
    out.push(']');
}

pub(crate) fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render_pack_text(report: &PackReport) -> String {
    let mut out = String::new();
    out.push_str("Shed deterministic pack (M1 local staging)\n");
    out.push_str(&format!("out_dir: {}\n", report.out_dir));
    if let Some(ref lf) = report.lockfile_written {
        out.push_str(&format!("lockfile: {}\n", lf));
    }
    out.push_str(&format!(
        "toolchain: rattle={} bazel={}\n",
        report.lock.toolchain.rattle_commit, report.lock.toolchain.bazel_version
    ));
    out.push_str(&format!("roots: {}\n", report.lock.roots.join(", ")));
    out.push_str(&format!(
        "status: staging_only={} proof_verdict={} authorizes_publish={} claims_verified={} signed={}\n",
        report.staging_only,
        report.proof_verdict,
        report.authorizes_publish,
        report.claims_verified,
        report.signed
    ));
    out.push_str(&format!(
        "unapproved_packages: {}\n",
        if report.unapproved_packages.is_empty() {
            "(none)".to_string()
        } else {
            report.unapproved_packages.join(", ")
        }
    ));
    out.push_str("packages:\n");
    for (idx, pkg) in report.lock.packages.iter().enumerate() {
        if report.lock.schema == 2 {
            out.push_str(&format!(
                "  {}. {} (version={}, crates={}, files={}, bytes={}, archive={}, sha256={}, contracts={}, approved={})\n",
                idx + 1,
                pkg.id,
                pkg.version,
                pkg.crates.len(),
                pkg.file_count,
                pkg.archive_bytes,
                pkg.archive,
                pkg.archive_sha256,
                pkg.contract_status,
                pkg.contract_approved
            ));
            for c in &pkg.crates {
                out.push_str(&format!(
                    "     - {}#{} (crate={}, export={}, kind={}, contracts={}, approved={}, evidence={})\n",
                    pkg.id,
                    c.name,
                    c.crate_name,
                    c.export,
                    c.kind,
                    c.contract_status,
                    c.contract_approved,
                    &c.evidence_key_sha256[..12]
                ));
            }
        } else {
            out.push_str(&format!(
                "  {}. {} (crate={}, version={}, files={}, bytes={}, archive={}, sha256={}, contracts={}, approved={})\n",
                idx + 1,
                pkg.id,
                pkg.crate_name,
                pkg.version,
                pkg.file_count,
                pkg.archive_bytes,
                pkg.archive,
                pkg.archive_sha256,
                pkg.contract_status,
                pkg.contract_approved
            ));
        }
    }
    out
}

fn render_lock_text(report: &LockReport) -> String {
    let mut out = String::new();
    let action = if report.checked_only {
        "check OK (zero drift)"
    } else {
        "written"
    };
    out.push_str(&format!("Shed source lock {}: {}\n", action, report.lockfile));
    out.push_str(&format!("pack_dir: {}\n", report.pack_dir));
    out.push_str(&format!(
        "toolchain: rattle={} bazel={}\n",
        report.lock.toolchain.rattle_commit, report.lock.toolchain.bazel_version
    ));
    out.push_str(&format!("roots: {}\n", report.lock.roots.join(", ")));
    out.push_str(&format!(
        "status: staging_only={} proof_verdict={} authorizes_publish={} claims_verified={} signed={}\n",
        report.staging_only,
        report.proof_verdict,
        report.authorizes_publish,
        report.claims_verified,
        report.signed
    ));
    out.push_str(&format!(
        "unapproved_packages: {}\n",
        if report.unapproved_packages.is_empty() {
            "(none)".to_string()
        } else {
            report.unapproved_packages.join(", ")
        }
    ));
    out.push_str("packages:\n");
    for (idx, pkg) in report.lock.packages.iter().enumerate() {
        if report.lock.schema == 2 {
            out.push_str(&format!(
                "  {}. {} (version={}, crates={}, files={}, archive_sha256={}, tree_sha256={}, contracts={}, approved={})\n",
                idx + 1,
                pkg.id,
                pkg.version,
                pkg.crates.len(),
                pkg.file_count,
                pkg.archive_sha256,
                pkg.source_tree_sha256,
                pkg.contract_status,
                pkg.contract_approved
            ));
        } else {
            out.push_str(&format!(
                "  {}. {} (crate={}, version={}, files={}, archive_sha256={}, tree_sha256={}, contracts={}, approved={})\n",
                idx + 1,
                pkg.id,
                pkg.crate_name,
                pkg.version,
                pkg.file_count,
                pkg.archive_sha256,
                pkg.source_tree_sha256,
                pkg.contract_status,
                pkg.contract_approved
            ));
        }
    }
    out
}

fn render_sync_text(report: &SyncReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Shed locked sync ({}) — offline replay OK\n",
        report.mode
    ));
    out.push_str(&format!("lockfile: {}\n", report.lockfile));
    out.push_str(&format!("pack_dir: {}\n", report.pack_dir));
    if let Some(ref sd) = report.stage_dir {
        out.push_str(&format!("stage_dir: {}\n", sd));
    }
    if let Some(ref sm) = report.staged_manifest {
        out.push_str(&format!("staged_manifest: {}\n", sm));
    }
    out.push_str(&format!(
        "toolchain: rattle={} bazel={} (expected_rattle_checked={} expected_bazel_checked={})\n",
        report.lock.toolchain.rattle_commit,
        report.lock.toolchain.bazel_version,
        report.expected_rattle_checked,
        report.expected_bazel_checked
    ));
    out.push_str(&format!(
        "status: staging_only={} proof_verdict={} authorizes_publish={} claims_verified={} signed={}\n",
        report.staging_only,
        report.proof_verdict,
        report.authorizes_publish,
        report.claims_verified,
        report.signed
    ));
    out.push_str(&format!(
        "unapproved_packages: {}\n",
        if report.unapproved_packages.is_empty() {
            "(none)".to_string()
        } else {
            report.unapproved_packages.join(", ")
        }
    ));
    out.push_str("packages:\n");
    for (idx, pkg) in report.lock.packages.iter().enumerate() {
        if report.lock.schema == 2 {
            out.push_str(&format!(
                "  {}. {} (version={}, crates={}, files={}, archive_sha256={}, contracts={}, approved={})\n",
                idx + 1,
                pkg.id,
                pkg.version,
                pkg.crates.len(),
                pkg.file_count,
                pkg.archive_sha256,
                pkg.contract_status,
                pkg.contract_approved
            ));
        } else {
            out.push_str(&format!(
                "  {}. {} (crate={}, version={}, files={}, archive_sha256={}, contracts={}, approved={})\n",
                idx + 1,
                pkg.id,
                pkg.crate_name,
                pkg.version,
                pkg.file_count,
                pkg.archive_sha256,
                pkg.contract_status,
                pkg.contract_approved
            ));
        }
    }
    out
}

fn locked_pkg_summary_toml(pkg: &LockedPackage, schema: u64) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("id".to_string(), toml::Value::String(pkg.id.clone()));
    t.insert(
        "crate_name".to_string(),
        toml::Value::String(pkg.crate_name.clone()),
    );
    t.insert(
        "version".to_string(),
        toml::Value::String(pkg.version.to_string()),
    );
    t.insert(
        "archive".to_string(),
        toml::Value::String(pkg.archive.clone()),
    );
    t.insert(
        "archive_sha256".to_string(),
        toml::Value::String(pkg.archive_sha256.clone()),
    );
    t.insert(
        "archive_bytes".to_string(),
        toml::Value::Integer(pkg.archive_bytes as i64),
    );
    t.insert(
        "source_tree_sha256".to_string(),
        toml::Value::String(pkg.source_tree_sha256.clone()),
    );
    t.insert(
        "file_count".to_string(),
        toml::Value::Integer(pkg.file_count as i64),
    );
    t.insert(
        "contract_status".to_string(),
        toml::Value::String(pkg.contract_status.as_str().to_string()),
    );
    t.insert(
        "contract_approved".to_string(),
        toml::Value::Boolean(pkg.contract_approved),
    );
    t.insert(
        "review_state".to_string(),
        toml::Value::String(pkg.review_state.clone()),
    );
    if schema == 2 {
        t.insert(
            "crate_count".to_string(),
            toml::Value::Integer(pkg.crates.len() as i64),
        );
        let crates_arr: Vec<toml::Value> = pkg
            .crates
            .iter()
            .map(|c| {
                let mut ct = toml::Table::new();
                ct.insert("name".to_string(), toml::Value::String(c.name.clone()));
                ct.insert(
                    "crate_name".to_string(),
                    toml::Value::String(c.crate_name.clone()),
                );
                ct.insert(
                    "export".to_string(),
                    toml::Value::String(c.export.as_str().to_string()),
                );
                ct.insert(
                    "kind".to_string(),
                    toml::Value::String(c.kind.as_str().to_string()),
                );
                ct.insert(
                    "contract_status".to_string(),
                    toml::Value::String(c.contract_status.as_str().to_string()),
                );
                ct.insert(
                    "contract_approved".to_string(),
                    toml::Value::Boolean(c.contract_approved),
                );
                ct.insert(
                    "evidence_key_sha256".to_string(),
                    toml::Value::String(c.evidence_key_sha256.clone()),
                );
                toml::Value::Table(ct)
            })
            .collect();
        t.insert("crates".to_string(), toml::Value::Array(crates_arr));
    }
    t
}

fn render_pack_toml(report: &PackReport) -> Result<String, ShedError> {
    let mut root = toml::Table::new();
    if report.lock.schema == 2 {
        root.insert("schema".to_string(), toml::Value::Integer(2));
    }
    root.insert(
        "out_dir".to_string(),
        toml::Value::String(report.out_dir.clone()),
    );
    if let Some(ref lf) = report.lockfile_written {
        root.insert(
            "lockfile_written".to_string(),
            toml::Value::String(lf.clone()),
        );
    }
    root.insert(
        "staging_only".to_string(),
        toml::Value::Boolean(report.staging_only),
    );
    root.insert(
        "proof_verdict".to_string(),
        toml::Value::String(report.proof_verdict.to_string()),
    );
    root.insert(
        "authorizes_publish".to_string(),
        toml::Value::Boolean(report.authorizes_publish),
    );
    root.insert(
        "claims_verified".to_string(),
        toml::Value::Boolean(report.claims_verified),
    );
    root.insert("signed".to_string(), toml::Value::Boolean(report.signed));
    root.insert(
        "unapproved_packages".to_string(),
        toml::Value::Array(
            report
                .unapproved_packages
                .iter()
                .map(|s| toml::Value::String(s.clone()))
                .collect(),
        ),
    );
    root.insert(
        "packages".to_string(),
        toml::Value::Array(
            report
                .lock
                .packages
                .iter()
                .map(|p| toml::Value::Table(locked_pkg_summary_toml(p, report.lock.schema)))
                .collect(),
        ),
    );
    toml::to_string_pretty(&root).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn render_lock_toml(report: &LockReport) -> Result<String, ShedError> {
    let mut root = toml::Table::new();
    if report.lock.schema == 2 {
        root.insert("schema".to_string(), toml::Value::Integer(2));
    }
    root.insert(
        "pack_dir".to_string(),
        toml::Value::String(report.pack_dir.clone()),
    );
    root.insert(
        "lockfile".to_string(),
        toml::Value::String(report.lockfile.clone()),
    );
    root.insert(
        "checked_only".to_string(),
        toml::Value::Boolean(report.checked_only),
    );
    root.insert(
        "staging_only".to_string(),
        toml::Value::Boolean(report.staging_only),
    );
    root.insert(
        "proof_verdict".to_string(),
        toml::Value::String(report.proof_verdict.to_string()),
    );
    root.insert(
        "authorizes_publish".to_string(),
        toml::Value::Boolean(report.authorizes_publish),
    );
    root.insert(
        "claims_verified".to_string(),
        toml::Value::Boolean(report.claims_verified),
    );
    root.insert("signed".to_string(), toml::Value::Boolean(report.signed));
    root.insert(
        "unapproved_packages".to_string(),
        toml::Value::Array(
            report
                .unapproved_packages
                .iter()
                .map(|s| toml::Value::String(s.clone()))
                .collect(),
        ),
    );
    root.insert(
        "packages".to_string(),
        toml::Value::Array(
            report
                .lock
                .packages
                .iter()
                .map(|p| toml::Value::Table(locked_pkg_summary_toml(p, report.lock.schema)))
                .collect(),
        ),
    );
    toml::to_string_pretty(&root).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn render_sync_toml(report: &SyncReport) -> Result<String, ShedError> {
    let mut root = toml::Table::new();
    if report.lock.schema == 2 {
        root.insert("schema".to_string(), toml::Value::Integer(2));
    }
    root.insert(
        "mode".to_string(),
        toml::Value::String(report.mode.to_string()),
    );
    root.insert(
        "lockfile".to_string(),
        toml::Value::String(report.lockfile.clone()),
    );
    root.insert(
        "pack_dir".to_string(),
        toml::Value::String(report.pack_dir.clone()),
    );
    if let Some(ref sd) = report.stage_dir {
        root.insert("stage_dir".to_string(), toml::Value::String(sd.clone()));
    }
    if let Some(ref sm) = report.staged_manifest {
        root.insert(
            "staged_manifest".to_string(),
            toml::Value::String(sm.clone()),
        );
    }
    root.insert(
        "staging_only".to_string(),
        toml::Value::Boolean(report.staging_only),
    );
    root.insert(
        "proof_verdict".to_string(),
        toml::Value::String(report.proof_verdict.to_string()),
    );
    root.insert(
        "authorizes_publish".to_string(),
        toml::Value::Boolean(report.authorizes_publish),
    );
    root.insert(
        "claims_verified".to_string(),
        toml::Value::Boolean(report.claims_verified),
    );
    root.insert("signed".to_string(), toml::Value::Boolean(report.signed));
    root.insert(
        "expected_rattle_checked".to_string(),
        toml::Value::Boolean(report.expected_rattle_checked),
    );
    root.insert(
        "expected_bazel_checked".to_string(),
        toml::Value::Boolean(report.expected_bazel_checked),
    );
    root.insert(
        "unapproved_packages".to_string(),
        toml::Value::Array(
            report
                .unapproved_packages
                .iter()
                .map(|s| toml::Value::String(s.clone()))
                .collect(),
        ),
    );
    root.insert(
        "packages".to_string(),
        toml::Value::Array(
            report
                .lock
                .packages
                .iter()
                .map(|p| toml::Value::Table(locked_pkg_summary_toml(p, report.lock.schema)))
                .collect(),
        ),
    );
    toml::to_string_pretty(&root).map_err(|e| ShedError::Serialize {
        message: e.to_string(),
    })
}

fn push_locked_pkg_json(out: &mut String, pkg: &LockedPackage, schema: u64, indent: usize) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    out.push_str(&format!("{}{{\n", pad));
    out.push_str(&format!("{}\"id\": {},\n", inner, json_quote(&pkg.id)));
    out.push_str(&format!(
        "{}\"crate_name\": {},\n",
        inner,
        json_quote(&pkg.crate_name)
    ));
    out.push_str(&format!(
        "{}\"version\": {},\n",
        inner,
        json_quote(&pkg.version.to_string())
    ));
    out.push_str(&format!(
        "{}\"archive\": {},\n",
        inner,
        json_quote(&pkg.archive)
    ));
    out.push_str(&format!(
        "{}\"archive_sha256\": {},\n",
        inner,
        json_quote(&pkg.archive_sha256)
    ));
    out.push_str(&format!(
        "{}\"archive_bytes\": {},\n",
        inner, pkg.archive_bytes
    ));
    out.push_str(&format!(
        "{}\"source_tree_sha256\": {},\n",
        inner,
        json_quote(&pkg.source_tree_sha256)
    ));
    out.push_str(&format!("{}\"file_count\": {},\n", inner, pkg.file_count));
    out.push_str(&format!(
        "{}\"contract_status\": {},\n",
        inner,
        json_quote(pkg.contract_status.as_str())
    ));
    out.push_str(&format!(
        "{}\"contract_approved\": {},\n",
        inner, pkg.contract_approved
    ));
    if schema == 2 {
        out.push_str(&format!(
            "{}\"review_state\": {},\n",
            inner,
            json_quote(&pkg.review_state)
        ));
        out.push_str(&format!("{}\"crate_count\": {},\n", inner, pkg.crates.len()));
        out.push_str(&format!("{}\"crates\": [\n", inner));
        for (cidx, c) in pkg.crates.iter().enumerate() {
            let cpad = " ".repeat(indent + 4);
            let cinner = " ".repeat(indent + 6);
            out.push_str(&format!("{}{{\n", cpad));
            out.push_str(&format!("{}\"name\": {},\n", cinner, json_quote(&c.name)));
            out.push_str(&format!(
                "{}\"crate_name\": {},\n",
                cinner,
                json_quote(&c.crate_name)
            ));
            out.push_str(&format!(
                "{}\"export\": {},\n",
                cinner,
                json_quote(c.export.as_str())
            ));
            out.push_str(&format!(
                "{}\"kind\": {},\n",
                cinner,
                json_quote(c.kind.as_str())
            ));
            out.push_str(&format!(
                "{}\"contract_status\": {},\n",
                cinner,
                json_quote(c.contract_status.as_str())
            ));
            out.push_str(&format!(
                "{}\"contract_approved\": {},\n",
                cinner, c.contract_approved
            ));
            out.push_str(&format!(
                "{}\"evidence_key_sha256\": {}\n",
                cinner,
                json_quote(&c.evidence_key_sha256)
            ));
            out.push_str(&format!("{}}}", cpad));
            if cidx + 1 < pkg.crates.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str(&format!("{}]\n", inner));
    } else {
        out.push_str(&format!(
            "{}\"review_state\": {}\n",
            inner,
            json_quote(&pkg.review_state)
        ));
    }
    out.push_str(&format!("{}}}", pad));
}

fn render_pack_json(report: &PackReport) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    if report.lock.schema == 2 {
        out.push_str("  \"schema\": 2,\n");
    }
    out.push_str(&format!("  \"out_dir\": {},\n", json_quote(&report.out_dir)));
    out.push_str(&format!(
        "  \"lockfile_written\": {},\n",
        match &report.lockfile_written {
            Some(s) => json_quote(s),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!("  \"staging_only\": {},\n", report.staging_only));
    out.push_str(&format!(
        "  \"proof_verdict\": {},\n",
        json_quote(report.proof_verdict)
    ));
    out.push_str(&format!(
        "  \"authorizes_publish\": {},\n",
        report.authorizes_publish
    ));
    out.push_str(&format!(
        "  \"claims_verified\": {},\n",
        report.claims_verified
    ));
    out.push_str(&format!("  \"signed\": {},\n", report.signed));
    out.push_str("  \"unapproved_packages\": ");
    push_json_string_array(&mut out, &report.unapproved_packages);
    out.push_str(",\n");
    out.push_str("  \"packages\": [\n");
    for (idx, pkg) in report.lock.packages.iter().enumerate() {
        push_locked_pkg_json(&mut out, pkg, report.lock.schema, 4);
        if idx + 1 < report.lock.packages.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn render_lock_json(report: &LockReport) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    if report.lock.schema == 2 {
        out.push_str("  \"schema\": 2,\n");
    }
    out.push_str(&format!(
        "  \"pack_dir\": {},\n",
        json_quote(&report.pack_dir)
    ));
    out.push_str(&format!(
        "  \"lockfile\": {},\n",
        json_quote(&report.lockfile)
    ));
    out.push_str(&format!("  \"checked_only\": {},\n", report.checked_only));
    out.push_str(&format!("  \"staging_only\": {},\n", report.staging_only));
    out.push_str(&format!(
        "  \"proof_verdict\": {},\n",
        json_quote(report.proof_verdict)
    ));
    out.push_str(&format!(
        "  \"authorizes_publish\": {},\n",
        report.authorizes_publish
    ));
    out.push_str(&format!(
        "  \"claims_verified\": {},\n",
        report.claims_verified
    ));
    out.push_str(&format!("  \"signed\": {},\n", report.signed));
    out.push_str("  \"unapproved_packages\": ");
    push_json_string_array(&mut out, &report.unapproved_packages);
    out.push_str(",\n");
    out.push_str("  \"packages\": [\n");
    for (idx, pkg) in report.lock.packages.iter().enumerate() {
        push_locked_pkg_json(&mut out, pkg, report.lock.schema, 4);
        if idx + 1 < report.lock.packages.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn render_sync_json(report: &SyncReport) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    if report.lock.schema == 2 {
        out.push_str("  \"schema\": 2,\n");
    }
    out.push_str(&format!("  \"mode\": {},\n", json_quote(report.mode)));
    out.push_str(&format!(
        "  \"lockfile\": {},\n",
        json_quote(&report.lockfile)
    ));
    out.push_str(&format!(
        "  \"pack_dir\": {},\n",
        json_quote(&report.pack_dir)
    ));
    out.push_str(&format!(
        "  \"stage_dir\": {},\n",
        match &report.stage_dir {
            Some(s) => json_quote(s),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!(
        "  \"staged_manifest\": {},\n",
        match &report.staged_manifest {
            Some(s) => json_quote(s),
            None => "null".to_string(),
        }
    ));
    out.push_str(&format!("  \"staging_only\": {},\n", report.staging_only));
    out.push_str(&format!(
        "  \"proof_verdict\": {},\n",
        json_quote(report.proof_verdict)
    ));
    out.push_str(&format!(
        "  \"authorizes_publish\": {},\n",
        report.authorizes_publish
    ));
    out.push_str(&format!(
        "  \"claims_verified\": {},\n",
        report.claims_verified
    ));
    out.push_str(&format!("  \"signed\": {},\n", report.signed));
    out.push_str(&format!(
        "  \"expected_rattle_checked\": {},\n",
        report.expected_rattle_checked
    ));
    out.push_str(&format!(
        "  \"expected_bazel_checked\": {},\n",
        report.expected_bazel_checked
    ));
    out.push_str("  \"unapproved_packages\": ");
    push_json_string_array(&mut out, &report.unapproved_packages);
    out.push_str(",\n");
    out.push_str("  \"packages\": [\n");
    for (idx, pkg) in report.lock.packages.iter().enumerate() {
        push_locked_pkg_json(&mut out, pkg, report.lock.schema, 4);
        if idx + 1 < report.lock.packages.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}
