use std::env;
use std::path::PathBuf;
use std::process;

use shed::bazel_verify::{
    render_bazel_verification_json, verify_bazel_locked, verify_libraries_locked, BazelVerifyOptions,
};
use shed::format::{
    render_lock, render_pack, render_plan, render_sync, render_toolchain, render_verification,
    OutputFormat,
};
use shed::graph::build_plan;
use shed::manifest::init::{init_manifest, InitOptions};
use shed::manifest::{load_workspace, validate_toolchain};
use shed::outcome::{
    format_stderr_summary, plan_outcome_from_path, render_outcome_json, verify_outcome_from_path,
};
use shed::publish::{publish_dry_run, render_publish_dry_run};
use shed::pack::{lock_workspace, pack_workspace, sync_locked};
use shed::verify::verify_workspace;

fn usage() -> &'static str {
    "Usage:
  shed init --license <spdx> (--id <publisher/name> | --publisher <publisher>) [--dir <repo>] [--package-dir <dir>] [--version <x.y.z>]
  shed check-licenses [--manifest-path <path>] [--root <publisher/name>]... [--format text|json]
  shed publish --dry-run [--manifest-path <path>] [--root <publisher/name>]... [--format text|json]
  shed plan [--manifest-path <path>] [--root <publisher/name>]... [--format text|toml|json|json-v2]
  shed verify [--manifest-path <path>] [--root <publisher/name>]... [--proved-gate <bin>] [--format text|toml|json|json-v2]
  shed verify --bazel --locked --pack-dir <dir> --lockfile <path> [--trusted-root <dir>] [--allow-candidates | --libraries-only] [--format json]
  shed validate-toolchain [--manifest-path <path>] [--expected-rattle <sha>] [--expected-bazel <ver>] [--format text|toml|json]
  shed pack [--manifest-path <path>] [--root <publisher/name>]... --out-dir <dir> [--lockfile <path>] [--format text|toml|json]
  shed lock [--manifest-path <path>] [--root <publisher/name>]... --pack-dir <dir> --lockfile <path> [--check] [--format text|toml|json]
  shed sync --locked --lockfile <path> --pack-dir <dir> [--stage-dir <dir>] [--check] [--expected-rattle <sha>] [--expected-bazel <ver>] [--require-approved-contracts] [--format text|toml|json]
  shed catalog <search|inspect|example|evidence|compare|plan|explain|contracts|gaps|compare-contracts|corpus|export-snapshot|build-snapshot|validate-snapshot> [options]
  shed --help

M0/M1 offline local-only CLI. init writes a new four-field Shed.toml and never overwrites; publish only previews (--dry-run). Plain verify is preflight only; verify --bazel runs locked offline Bazel verification without authorizing publication."
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" || args[0] == "help" {
        println!("{}", usage());
        return;
    }

    let subcommand = args[0].as_str();
    let rest = &args[1..];

    if subcommand == "catalog" {
        run_catalog(rest);
    }

    let mut manifest_path = PathBuf::from("Shed.toml");
    let mut manifest_path_set = false;
    let mut roots: Vec<String> = Vec::new();
    let mut format: Option<OutputFormat> = None;
    let mut expected_rattle: Option<String> = None;
    let mut expected_bazel: Option<String> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut pack_dir: Option<PathBuf> = None;
    let mut lockfile: Option<PathBuf> = None;
    let mut stage_dir: Option<PathBuf> = None;
    let mut cascabel_root: Option<PathBuf> = None;
    let mut locked = false;
    let mut check_only = false;
    let mut require_approved_contracts = false;
    let mut bazel_mode = false;
    let mut libraries_only = false;
    let mut allow_candidates = false;
    let mut proved_gate: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut init = InitOptions {
        dir: PathBuf::from("."),
        ..InitOptions::default()
    };

    let mut i = 0usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--help" | "-h" => {
                println!("{}", usage());
                return;
            }
            flag @ ("--dir" | "--id" | "--publisher" | "--license" | "--package-dir" | "--version") => {
                if subcommand != "init" {
                    eprintln!("error: {} is only valid for init", flag);
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: {} requires a value", flag);
                    process::exit(2);
                };
                let slot = match flag {
                    "--dir" => {
                        init.dir = PathBuf::from(val);
                        i += 2;
                        continue;
                    }
                    "--id" => &mut init.id,
                    "--publisher" => &mut init.publisher,
                    "--license" => &mut init.license,
                    "--package-dir" => &mut init.package_dir,
                    _ => &mut init.version,
                };
                if slot.replace(val.clone()).is_some() {
                    eprintln!("error: {} given more than once", flag);
                    process::exit(2);
                }
                i += 2;
            }
            "--dry-run" => {
                if subcommand != "publish" {
                    eprintln!("error: --dry-run is only valid for publish");
                    process::exit(2);
                }
                dry_run = true;
                i += 1;
            }
            "--manifest-path" => {
                if subcommand == "init" {
                    eprintln!("error: --manifest-path is not valid for init (use --dir)");
                    process::exit(2);
                }
                if subcommand == "sync" {
                    eprintln!("error: --manifest-path is not valid for sync (sync reads --lockfile only)");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --manifest-path requires a value");
                    process::exit(2);
                };
                manifest_path = PathBuf::from(val);
                manifest_path_set = true;
                i += 2;
            }
            "--root" => {
                if !matches!(subcommand, "plan" | "verify" | "pack" | "lock" | "publish" | "check-licenses") {
                    eprintln!("error: --root is not valid for {}", subcommand);
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --root requires a value");
                    process::exit(2);
                };
                roots.push(val.clone());
                i += 2;
            }
            "--format" => {
                if subcommand == "init" {
                    eprintln!("error: --format is not valid for init");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --format requires a value (text, toml, json, or json-v2)");
                    process::exit(2);
                };
                let Some(parsed) = OutputFormat::parse(val) else {
                    eprintln!(
                        "error: unsupported format '{}' (expected text, toml, json, or json-v2)",
                        val
                    );
                    process::exit(2);
                };
                format = Some(parsed);
                i += 2;
            }
            "--expected-rattle" => {
                if !matches!(subcommand, "validate-toolchain" | "sync") {
                    eprintln!("error: --expected-rattle is only valid for validate-toolchain and sync");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --expected-rattle requires a 40-char commit SHA");
                    process::exit(2);
                };
                expected_rattle = Some(val.clone());
                i += 2;
            }
            "--expected-bazel" => {
                if !matches!(subcommand, "validate-toolchain" | "sync") {
                    eprintln!("error: --expected-bazel is only valid for validate-toolchain and sync");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --expected-bazel requires a version string");
                    process::exit(2);
                };
                expected_bazel = Some(val.clone());
                i += 2;
            }
            "--out-dir" => {
                if subcommand != "pack" {
                    eprintln!("error: --out-dir is only valid for pack");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --out-dir requires a directory path");
                    process::exit(2);
                };
                out_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--pack-dir" => {
                if !matches!(subcommand, "lock" | "sync" | "verify") {
                    eprintln!("error: --pack-dir is only valid for lock, sync, and verify --bazel");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --pack-dir requires a directory path");
                    process::exit(2);
                };
                pack_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--lockfile" => {
                if !matches!(subcommand, "pack" | "lock" | "sync" | "verify") {
                    eprintln!("error: --lockfile is only valid for pack, lock, sync, and verify --bazel");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --lockfile requires a file path");
                    process::exit(2);
                };
                lockfile = Some(PathBuf::from(val));
                i += 2;
            }
            "--stage-dir" => {
                if subcommand != "sync" {
                    eprintln!("error: --stage-dir is only valid for sync");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --stage-dir requires a directory path");
                    process::exit(2);
                };
                stage_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--locked" => {
                if !matches!(subcommand, "sync" | "verify") {
                    eprintln!("error: --locked is only valid for sync and verify --bazel");
                    process::exit(2);
                }
                locked = true;
                i += 1;
            }
            "--libraries-only" if subcommand == "verify" => {
                libraries_only = true;
                i += 1;
            }
            "--bazel" => {
                if subcommand != "verify" {
                    eprintln!("error: --bazel is only valid for verify");
                    process::exit(2);
                }
                bazel_mode = true;
                i += 1;
            }
            "--proved-gate" => {
                if subcommand != "verify" {
                    eprintln!("error: --proved-gate is only valid for verify");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --proved-gate requires a path to shed_proved_gate");
                    process::exit(2);
                };
                proved_gate = Some(PathBuf::from(val));
                i += 2;
            }
            "--allow-candidates" => {
                if subcommand != "verify" {
                    eprintln!("error: --allow-candidates is only valid for verify --bazel");
                    process::exit(2);
                }
                allow_candidates = true;
                i += 1;
            }
            "--trusted-root" | "--cascabel-root" => {
                if cascabel_root.is_some() {
                    eprintln!("error: specify the trusted root only once");
                    process::exit(2);
                }
                if subcommand != "verify" {
                    eprintln!("error: --trusted-root is only valid for verify --bazel");
                    process::exit(2);
                }
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --trusted-root requires a directory path");
                    process::exit(2);
                };
                cascabel_root = Some(PathBuf::from(val));
                i += 2;
            }
            "--check" => {
                if !matches!(subcommand, "lock" | "sync") {
                    eprintln!("error: --check is only valid for lock and sync");
                    process::exit(2);
                }
                check_only = true;
                i += 1;
            }
            "--require-approved-contracts" => {
                if subcommand != "sync" {
                    eprintln!("error: --require-approved-contracts is only valid for sync");
                    process::exit(2);
                }
                require_approved_contracts = true;
                i += 1;
            }
            other => {
                eprintln!("error: unknown argument '{}'\n\n{}", other, usage());
                process::exit(2);
            }
        }
    }

    let text_or_fmt = format.unwrap_or(OutputFormat::Text);
    if matches!(text_or_fmt, OutputFormat::JsonV2)
        && (!matches!(subcommand, "plan" | "verify") || (subcommand == "verify" && bazel_mode))
    {
        eprintln!("error: --format json-v2 is currently supported for plan and verify");
        process::exit(2);
    }
    let mut standard_review = true;
    let result = match subcommand {
        "check-licenses" => {
            if matches!(text_or_fmt, OutputFormat::Toml) {
                eprintln!("error: check-licenses supports text or json");
                process::exit(2);
            }
            load_workspace(&manifest_path)
                .and_then(|ws| publish_dry_run(&ws, &roots))
                .map(|rep| {
                    let (output, standard) = shed::licenses::report(
                        &rep.lock, matches!(text_or_fmt, OutputFormat::Json),
                    );
                    standard_review = standard;
                    output
                })
        }
        "init" => init_manifest(&init).map(|rep| {
            format!(
                "Wrote {} (candidate-unreviewed; toolchain rattle={} bazel={})\n{}",
                rep.manifest_path.display(),
                rep.workspace.toolchain.rattle_commit,
                rep.workspace.toolchain.bazel_version,
                rep.content
            )
        }),
        "publish" => {
            if !dry_run {
                eprintln!(
                    "error: shed publish is not available; only `shed publish --dry-run` (an offline preview) is supported. \
Listing requires maintainer consent, license and build checks, review and human approval."
                );
                process::exit(2);
            }
            load_workspace(&manifest_path)
                .and_then(|ws| publish_dry_run(&ws, &roots))
                .and_then(|rep| render_publish_dry_run(&rep, text_or_fmt))
        }
        "plan" if matches!(text_or_fmt, OutputFormat::JsonV2) => {
            let report = plan_outcome_from_path(&manifest_path, &roots);
            print!("{}", render_outcome_json(&report));
            if let Some(summary) = format_stderr_summary(&report) {
                eprint!("{}", summary);
            }
            process::exit(report.exit_code);
        }
        "plan" => load_workspace(&manifest_path)
            .and_then(|ws| build_plan(&ws, &roots))
            .and_then(|plan| render_plan(&plan, text_or_fmt)),
        "verify" if bazel_mode => {
            if proved_gate.is_some() {
                eprintln!("error: --proved-gate is not supported with --bazel");
                process::exit(2);
            }
            if !locked {
                eprintln!("error: verify --bazel requires --locked (no second resolver)");
                process::exit(2);
            }
            if manifest_path_set || !roots.is_empty() {
                eprintln!("error: verify --bazel does not accept --manifest-path or --root");
                process::exit(2);
            }
            if matches!(format, Some(OutputFormat::Text | OutputFormat::Toml)) {
                eprintln!("error: verify --bazel emits compact JSON only");
                process::exit(2);
            }
            let Some(pdir) = pack_dir else {
                eprintln!("error: verify --bazel requires --pack-dir <dir>");
                process::exit(2);
            };
            let Some(lfile) = lockfile else {
                eprintln!("error: verify --bazel requires --lockfile <path>");
                process::exit(2);
            };
            let croot = cascabel_root.unwrap_or_else(|| PathBuf::from("."));
            let opts = BazelVerifyOptions {
                pack_dir: &pdir,
                lockfile: &lfile,
                cascabel_root: &croot,
                allow_candidates,
            };
            if libraries_only {
                verify_libraries_locked(&opts)
            } else {
                verify_bazel_locked(&opts)
            }.map(|rep| render_bazel_verification_json(&rep))
        }
        "verify" => {
            if libraries_only || locked || pack_dir.is_some() || lockfile.is_some() || allow_candidates || cascabel_root.is_some() {
                eprintln!("error: --libraries-only, --locked, --pack-dir, --lockfile, --allow-candidates, and --trusted-root require --bazel");
                process::exit(2);
            }
            if let Some(gate_bin) = proved_gate {
                if matches!(format, Some(OutputFormat::Toml | OutputFormat::JsonV2)) {
                    eprintln!("error: --proved-gate supports --format text and --format json only");
                    process::exit(2);
                }
                load_workspace(&manifest_path)
                    .and_then(|ws| shed::proved_gate::verify_workspace_with_proved_gate(&ws, &roots, &gate_bin))
                    .and_then(|(vrep, grep)| shed::proved_gate::render_proved_gate_report(&vrep, &grep, text_or_fmt))
            } else if matches!(text_or_fmt, OutputFormat::JsonV2) {
                let report = verify_outcome_from_path(&manifest_path, &roots);
                print!("{}", render_outcome_json(&report));
                if let Some(summary) = format_stderr_summary(&report) {
                    eprint!("{}", summary);
                }
                process::exit(report.exit_code);
            } else {
                load_workspace(&manifest_path)
                    .and_then(|ws| verify_workspace(&ws, &roots))
                    .and_then(|rep| render_verification(&rep, text_or_fmt))
            }
        }
        "validate-toolchain" => load_workspace(&manifest_path)
            .and_then(|ws| {
                validate_toolchain(
                    &ws,
                    expected_rattle.as_deref(),
                    expected_bazel.as_deref(),
                )
            })
            .and_then(|rep| render_toolchain(&rep, text_or_fmt)),
        "pack" => {
            let Some(out) = out_dir else {
                eprintln!("error: pack requires --out-dir <dir>");
                process::exit(2);
            };
            load_workspace(&manifest_path)
                .and_then(|ws| pack_workspace(&ws, &roots, &out, lockfile.as_deref()))
                .and_then(|rep| render_pack(&rep, text_or_fmt))
        }
        "lock" => {
            let Some(pdir) = pack_dir else {
                eprintln!("error: lock requires --pack-dir <dir>");
                process::exit(2);
            };
            let Some(lfile) = lockfile else {
                eprintln!("error: lock requires --lockfile <path>");
                process::exit(2);
            };
            load_workspace(&manifest_path)
                .and_then(|ws| lock_workspace(&ws, &roots, &pdir, &lfile, check_only))
                .and_then(|rep| render_lock(&rep, text_or_fmt))
        }
        "sync" => {
            if !locked {
                eprintln!(
                    "error: sync requires --locked in M1 (no unlocked resolution or network fetches)"
                );
                process::exit(2);
            }
            let Some(lfile) = lockfile else {
                eprintln!("error: sync --locked requires --lockfile <path>");
                process::exit(2);
            };
            let Some(pdir) = pack_dir else {
                eprintln!("error: sync --locked requires --pack-dir <dir>");
                process::exit(2);
            };
            if !check_only && stage_dir.is_none() {
                eprintln!("error: sync --locked requires --stage-dir <dir> (or --check)");
                process::exit(2);
            }
            sync_locked(
                &lfile,
                &pdir,
                stage_dir.as_deref(),
                check_only,
                expected_rattle.as_deref(),
                expected_bazel.as_deref(),
                require_approved_contracts,
            )
            .and_then(|rep| render_sync(&rep, text_or_fmt))
        }
        other => {
            eprintln!("error: unknown subcommand '{}'\n\n{}", other, usage());
            process::exit(2);
        }
    };

    match result {
        Ok(output) => {
            print!("{}", output);
            if !standard_review {
                process::exit(1);
            }
        }
        Err(err) => {
            eprintln!("error: {}", err);
            process::exit(1);
        }
    }
}

fn run_catalog(args: &[String]) -> ! {
    use shed::catalog::{
        evaluate_compatibility_corpus, query_compare, query_compare_contracts, query_contracts,
        query_evidence, query_example, query_explain, query_gaps, query_inspect, query_plan,
        query_search, render_corpus_json, render_corpus_text, render_query_response_json,
        render_query_response_text, render_snapshot_json, CompareContractsQuery, CompareEndpoint,
        CompareQuery, ContractsQuery, EvidenceQuery, ExampleQuery, ExplainQuery, GapsQuery,
        InspectQuery, PlanQuery, QueryOutcome, SearchQuery,
    };
    use shed::catalog_fixtures::builtin_catalog_snapshot;

    let catalog_usage = "shed catalog — offline read-only catalog query CLI\n\n\
Defaults to the built-in fixture-demo snapshot (admitted=false, admission_authoritative=false).\n\
Pass --snapshot <path> to query a validated external snapshot (including public-deployed snapshots).\n\
Synthetic packages and implementations are omitted by default; pass --include-synthetic to opt in.\n\n\
SUBCOMMANDS:\n\
  search           Search visible packages by query, capability, target, or implementation\n\
  inspect          Inspect metadata, source pins, exports, and verdicts for a package release\n\
  example          Fetch a checked consumer example for a public export\n\
  evidence         Inspect claims, assumptions, axiom inventory, verdicts, and helper closure\n\
  compare          Diff two releases (helper invalidation) or two implementations\n\
  plan             Compute a strict read-only dependency and build plan (allow_candidates=false)\n\
  explain          Explain why a package is blocked, untested, or divergent\n\
  contracts        Inspect contract coverage inventory and verbatim clauses for a release\n\
  gaps             List missing postconditions, total-only functions, exclusions, and unknown exports\n\
  compare-contracts  Compare contract coverage inventories between two releases\n\
  corpus           Run the compatibility corpus (18 baseline + contract coverage cases)\n\
  export-snapshot  Print the canonical built-in fixture-demo snapshot JSON\n\
  build-snapshot   Build and validate a deterministic canonical snapshot from a file or directory\n\
  validate-snapshot  Strictly parse and validate a snapshot JSON file offline\n\n\
Run `shed catalog <subcommand> --help` for flags and examples.";

    let subcommand_help = |name: &str| -> Option<&'static str> {
        match name {
            "search" => Some(
                "Usage: shed catalog search [--snapshot <path>] [--capability <cap>] [--query <text>] [--target <triple>] [--impl <id>] [--include-synthetic] [--include-unavailable] [--limit <n>] [--cursor <c>] [--format json|text]\n\
Search visible catalog packages. Synthetic records are omitted unless --include-synthetic is set.\n\
Example: shed catalog search --capability csv-export --target x86_64-linux --format json",
            ),
            "inspect" => Some(
                "Usage: shed catalog inspect [--snapshot <path>] --package <id> [--version <ver>] [--include-synthetic] [--format json|text]\n\
Inspect metadata, source pins, public exports, limitations, and verdicts for a package release.\n\
Example: shed catalog inspect --package shed/csv --format json",
            ),
            "example" => Some(
                "Usage: shed catalog example [--snapshot <path>] --package <id> [--version <ver>] [--export <name>] [--include-synthetic] [--format json|text]\n\
Fetch a checked consumer example for a public export (private helpers are refused).\n\
Example: shed catalog example --package shed/csv --export csv --format json",
            ),
            "evidence" => Some(
                "Usage: shed catalog evidence [--snapshot <path>] --package <id> [--version <ver>] [--target <triple>] [--impl <id>] [--include-synthetic] [--format json|text]\n\
Inspect claims, assumptions, axiom inventory, per-(impl, target) verdicts, and private helper closure.\n\
Example: shed catalog evidence --package shed/money --target x86_64-linux --format json",
            ),
            "compare" => Some(
                "Usage:\n\
  shed catalog compare [--snapshot <path>] --package <id> --from <ver> --to <ver> [--include-synthetic] [--format json|text]\n\
  shed catalog compare [--snapshot <path>] --package <id> --impl-a <id> --impl-b <id> [--package-b <id>] [--version <ver>] [--target <triple>] [--include-synthetic] [--format json|text]\n\
Compare two releases (including private helper invalidation) or two implementations.\n\
Example: shed catalog compare --package demo/mini-report --from 0.1.0 --to 0.1.1 --include-synthetic",
            ),
            "plan" => Some(
                "Usage: shed catalog plan [--snapshot <path>] --package <id> [--version <ver>] [--target <triple>] [--impl <id>] [--include-synthetic] [--format json|text]\n\
Compute a strict read-only dependency and build plan (allow_candidates=false).\n\
Example: shed catalog plan --package shed/xlsx --format json",
            ),
            "explain" => Some(
                "Usage: shed catalog explain [--snapshot <path>] --package <id> [--version <ver>] [--target <triple>] [--impl <id>] [--include-synthetic] [--format json|text]\n\
Explain why a package is blocked, missing evidence, missing a checker, or divergent.\n\
Example: shed catalog explain --package shed/xlsx --format json",
            ),
            "contracts" => Some(
                "Usage: shed catalog contracts [--snapshot <path>] --package <id> [--version <ver>] [--impl <id>] [--target <triple>] [--bucket <ensures_present|requires_only|neither|unresolved>] [--include-synthetic] [--limit <n>] [--cursor <c>] [--format json|text]\n\
Inspect the contract coverage inventory for a release, including counts, completeness, and paginated verbatim clauses.\n\
Example: shed catalog contracts --package demo/mini-report --version 0.1.0 --include-synthetic --format json",
            ),
            "gaps" => Some(
                "Usage: shed catalog gaps [--snapshot <path>] --package <id> [--version <ver>] [--impl <id>] [--target <triple>] [--include-synthetic] [--limit <n>] [--cursor <c>] [--format json|text]\n\
List concrete contract coverage gaps: missing postconditions, total-only functions, unknown exports, incomplete reasons, exclusions, and trust assumptions.\n\
Example: shed catalog gaps --package demo/mini-report --version 0.1.1 --include-synthetic --format json",
            ),
            "compare-contracts" => Some(
                "Usage: shed catalog compare-contracts [--snapshot <path>] --package <id> --from <v1> --to <v2> [--include-synthetic] [--limit <n>] [--cursor <c>] [--format json|text]\n\
Compare contract coverage inventories between two releases of a package (textual diffs are never labeled formal weakening).\n\
Example: shed catalog compare-contracts --package demo/mini-report --from 0.1.0 --to 0.1.1 --include-synthetic --format json",
            ),
            "corpus" => Some(
                "Usage: shed catalog corpus [--format json|text]\n\
Evaluate the compatibility corpus (18 baseline + contract coverage cases) against the built-in fixture-demo snapshot.\n\
Example: shed catalog corpus --format json",
            ),
            "export-snapshot" => Some(
                "Usage: shed catalog export-snapshot\n\
Emit the canonical built-in fixture-demo snapshot JSON (not a public-deployed projection).\n\
Example: shed catalog export-snapshot > catalog-snapshot.demo.json",
            ),
            "build-snapshot" => Some(
                "Usage: shed catalog build-snapshot --input <dir-or-file> --output <path> [--mode public|demo] [--project]\n\
Deterministically build, canonicalize, and validate a catalog snapshot JSON (atomic write).\n\
In public mode, raw inputs fail closed unless --project is explicitly passed to strip demo/synthetic/unadmitted entries.\n\
Empty real input directories stay empty (0 packages, zero invented approvals or reviews).\n\
Example: shed catalog build-snapshot --input ./catalog-input --output ./snapshot.json --mode public",
            ),
            "validate-snapshot" => Some(
                "Usage: shed catalog validate-snapshot --snapshot <path> [--mode public|demo]\n\
Strictly parse and validate a snapshot JSON file offline, separating evidence-graph integrity\n\
from external cryptographic origin authentication (origin_authenticated=false).\n\
Example: shed catalog validate-snapshot --snapshot ./snapshot.json --mode public",
            ),
            "import-coverage" => Some(
                "Usage: shed catalog import-coverage --report <raw.json> --package <id> --version <v> \\\n\
  --release-tree-sha256 <hex> --archive-sha256 <hex> --impl <id> --impl-rev <rev> \\\n\
  --target <triple> --evidence-id <id> [--lock-sha256 <hex>] [--config <str>] \\\n\
  [--crate <name>] [--scanner-tree-sha256 <hex>] --output <out.json>\n\
Convert a raw tools/contracts/coverage.py report into a typed, content-bound catalog\n\
ContractCoverage JSON record, preserving scanner_source_tree_sha256 and source_tree_sha256 distinctly.",
            ),
            _ => None,
        }
    };

    let Some(op) = args.first().map(|s| s.as_str()) else {
        eprintln!("error: missing catalog subcommand\n\n{}", catalog_usage);
        process::exit(2);
    };
    if matches!(op, "--help" | "-h" | "help") {
        println!("{}", catalog_usage);
        process::exit(0);
    }

    if op == "import-coverage" {
        use shed::catalog_io::{
            convert_coverage_report_json, write_file_atomic, ImportCoverageOptions,
        };

        let mut report_path: Option<PathBuf> = None;
        let mut output_path: Option<PathBuf> = None;
        let mut package: Option<String> = None;
        let mut version: Option<String> = None;
        let mut release_tree_sha256: Option<String> = None;
        let mut archive_sha256: Option<String> = None;
        let mut implementation: Option<String> = None;
        let mut impl_revision: Option<String> = None;
        let mut target: Option<String> = None;
        let mut evidence_identity: Option<String> = None;
        let mut lock_sha256: Option<String> = None;
        let mut config: Option<String> = None;
        let mut expected_crate: Option<String> = None;
        let mut expected_scanner_tree_sha256: Option<String> = None;
        let rest = &args[1..];
        let mut idx = 0usize;
        while idx < rest.len() {
            let key = rest[idx].as_str();
            if matches!(key, "--help" | "-h") {
                println!("{}", subcommand_help("import-coverage").unwrap());
                process::exit(0);
            }
            let Some(val) = rest.get(idx + 1) else {
                eprintln!("error: {key} requires a value");
                process::exit(2);
            };
            match key {
                "--report" => report_path = Some(PathBuf::from(val)),
                "--output" => output_path = Some(PathBuf::from(val)),
                "--package" => package = Some(val.clone()),
                "--version" => version = Some(val.clone()),
                "--release-tree-sha256" => release_tree_sha256 = Some(val.clone()),
                "--archive-sha256" => archive_sha256 = Some(val.clone()),
                "--impl" => implementation = Some(val.clone()),
                "--impl-rev" => impl_revision = Some(val.clone()),
                "--target" => target = Some(val.clone()),
                "--evidence-id" => evidence_identity = Some(val.clone()),
                "--lock-sha256" => lock_sha256 = Some(val.clone()),
                "--config" => config = Some(val.clone()),
                "--crate" => expected_crate = Some(val.clone()),
                "--scanner-tree-sha256" => expected_scanner_tree_sha256 = Some(val.clone()),
                other => {
                    eprintln!(
                        "error: unknown import-coverage argument '{other}'\n\n{}",
                        subcommand_help("import-coverage").unwrap()
                    );
                    process::exit(2);
                }
            }
            idx += 2;
        }
        let Some(report_path) = report_path else {
            eprintln!("error: import-coverage requires --report <path>");
            process::exit(2);
        };
        let Some(output_path) = output_path else {
            eprintln!("error: import-coverage requires --output <path>");
            process::exit(2);
        };
        let (
            Some(package),
            Some(version),
            Some(release_tree_sha256),
            Some(archive_sha256),
            Some(implementation),
            Some(impl_revision),
            Some(target),
            Some(evidence_identity),
        ) = (
            package,
            version,
            release_tree_sha256,
            archive_sha256,
            implementation,
            impl_revision,
            target,
            evidence_identity,
        )
        else {
            eprintln!(
                "error: import-coverage requires --package, --version, --release-tree-sha256, --archive-sha256, --impl, --impl-rev, --target, and --evidence-id"
            );
            process::exit(2);
        };
        let raw = match std::fs::read_to_string(&report_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!(
                    "error: failed to read report '{}': {e}",
                    report_path.display()
                );
                process::exit(1);
            }
        };
        let opts = ImportCoverageOptions {
            package,
            version,
            release_tree_sha256,
            archive_sha256,
            implementation,
            impl_revision,
            target,
            evidence_identity,
            lock_sha256,
            config,
            expected_crate,
            expected_scanner_tree_sha256,
        };
        let cov = match convert_coverage_report_json(&raw, &opts) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("error: {e}");
                process::exit(1);
            }
        };
        let rendered = cov.to_json().to_json_pretty();
        if let Err(e) = write_file_atomic(&output_path, rendered.as_bytes()) {
            eprintln!("error: {e}");
            process::exit(1);
        }
        println!(
            "{{\"ok\":true,\"package\":\"{}\",\"version\":\"{}\",\"crate\":\"{}\",\"inventory_sha256\":\"{}\",\"scanner_source_tree_sha256\":\"{}\",\"source_tree_sha256\":\"{}\",\"output\":\"{}\"}}",
            cov.package,
            cov.release,
            cov.crate_name,
            cov.inventory_sha256.as_deref().unwrap_or(""),
            cov.scanner_source_tree_sha256.as_deref().unwrap_or(""),
            cov.source_tree_sha256,
            output_path.display()
        );
        process::exit(0);
    }

    if op == "build-snapshot" {
        use shed::catalog::{CatalogMode, JsonValue};
        use shed::catalog_io::{build_snapshot_from_input_with_options, write_file_atomic};

        let mut input: Option<PathBuf> = None;
        let mut output: Option<PathBuf> = None;
        let mut mode = CatalogMode::PublicDeployed;
        let mut project = false;
        let rest = &args[1..];
        let mut idx = 0usize;
        while idx < rest.len() {
            match rest[idx].as_str() {
                "--help" | "-h" => {
                    println!("{}", subcommand_help("build-snapshot").unwrap());
                    process::exit(0);
                }
                "--project" => {
                    project = true;
                    idx += 1;
                }
                "--input" => {
                    let Some(v) = rest.get(idx + 1) else {
                        eprintln!("error: --input requires a path");
                        process::exit(2);
                    };
                    input = Some(PathBuf::from(v));
                    idx += 2;
                }
                "--output" => {
                    let Some(v) = rest.get(idx + 1) else {
                        eprintln!("error: --output requires a path");
                        process::exit(2);
                    };
                    output = Some(PathBuf::from(v));
                    idx += 2;
                }
                "--mode" => {
                    let Some(v) = rest.get(idx + 1) else {
                        eprintln!("error: --mode requires 'public' or 'demo'");
                        process::exit(2);
                    };
                    mode = match v.as_str() {
                        "public" => CatalogMode::PublicDeployed,
                        "demo" => CatalogMode::FixtureDemo,
                        other => {
                            eprintln!(
                                "error: invalid --mode '{}' (expected 'public' or 'demo')",
                                other
                            );
                            process::exit(2);
                        }
                    };
                    idx += 2;
                }
                other => {
                    eprintln!(
                        "error: unknown build-snapshot argument '{}'\n\n{}",
                        other,
                        subcommand_help("build-snapshot").unwrap()
                    );
                    process::exit(2);
                }
            }
        }
        let Some(input_path) = input else {
            eprintln!("error: build-snapshot requires --input <dir-or-file>");
            process::exit(2);
        };
        let Some(output_path) = output else {
            eprintln!("error: build-snapshot requires --output <path>");
            process::exit(2);
        };
        match build_snapshot_from_input_with_options(&input_path, mode, project) {
            Ok(built) => {
                if let Err(err) = write_file_atomic(&output_path, built.canonical_json.as_bytes()) {
                    eprintln!("error: {}", err);
                    process::exit(1);
                }
                let mut m = JsonValue::obj();
                m.insert(
                    "active_package_count".into(),
                    JsonValue::UInt(built.report.active_package_count as u64),
                );
                m.insert(
                    "catalog_mode".into(),
                    JsonValue::from_str(built.report.catalog_mode.as_str()),
                );
                m.insert(
                    "empty_catalog".into(),
                    JsonValue::Bool(built.report.empty_catalog),
                );
                m.insert(
                    "evidence_graph_verified".into(),
                    JsonValue::Bool(built.report.evidence_graph_verified),
                );
                m.insert(
                    "origin_authenticated".into(),
                    JsonValue::Bool(built.report.origin_authenticated),
                );
                m.insert(
                    "origin_trust_root".into(),
                    JsonValue::from_str(built.report.origin_trust_root),
                );
                m.insert(
                    "output".into(),
                    JsonValue::from_str(&output_path.display().to_string()),
                );
                m.insert(
                    "package_count".into(),
                    JsonValue::UInt(built.report.package_count as u64),
                );
                m.insert(
                    "snapshot_id".into(),
                    JsonValue::from_str(&built.report.snapshot_id),
                );
                m.insert(
                    "snapshot_sha256".into(),
                    JsonValue::from_str(&built.snapshot_sha256),
                );
                m.insert(
                    "trust_root_note".into(),
                    JsonValue::from_str(built.report.trust_root_note),
                );
                print!("{}", JsonValue::Obj(m).to_json_pretty());
                process::exit(0);
            }
            Err(err) => {
                eprintln!("error: build-snapshot failed validation: {}", err);
                process::exit(1);
            }
        }
    }

    if op == "validate-snapshot" {
        use shed::catalog::{
            CatalogMode, SnapshotValidationReport, ORIGIN_TRUST_ROOT, ORIGIN_TRUST_ROOT_NOTE,
        };
        use shed::catalog_io::{
            parse_catalog_snapshot_json, render_validation_report_json, validate_snapshot,
        };
        use shed::sha256::sha256_hex;

        let mut snap_path: Option<PathBuf> = None;
        let mut expected_mode: Option<CatalogMode> = None;
        let rest = &args[1..];
        let mut idx = 0usize;
        while idx < rest.len() {
            match rest[idx].as_str() {
                "--help" | "-h" => {
                    println!("{}", subcommand_help("validate-snapshot").unwrap());
                    process::exit(0);
                }
                "--snapshot" => {
                    let Some(v) = rest.get(idx + 1) else {
                        eprintln!("error: --snapshot requires a path");
                        process::exit(2);
                    };
                    snap_path = Some(PathBuf::from(v));
                    idx += 2;
                }
                "--mode" => {
                    let Some(v) = rest.get(idx + 1) else {
                        eprintln!("error: --mode requires 'public' or 'demo'");
                        process::exit(2);
                    };
                    expected_mode = match v.as_str() {
                        "public" => Some(CatalogMode::PublicDeployed),
                        "demo" => Some(CatalogMode::FixtureDemo),
                        other => {
                            eprintln!(
                                "error: invalid --mode '{}' (expected 'public' or 'demo')",
                                other
                            );
                            process::exit(2);
                        }
                    };
                    idx += 2;
                }
                other => {
                    eprintln!(
                        "error: unknown validate-snapshot argument '{}'\n\n{}",
                        other,
                        subcommand_help("validate-snapshot").unwrap()
                    );
                    process::exit(2);
                }
            }
        }
        let Some(path) = snap_path else {
            eprintln!("error: validate-snapshot requires --snapshot <path>");
            process::exit(2);
        };
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                let rep = SnapshotValidationReport {
                    valid: false,
                    catalog_mode: expected_mode.unwrap_or(CatalogMode::PublicDeployed),
                    snapshot_id: String::new(),
                    snapshot_sha256: String::new(),
                    evidence_graph_verified: false,
                    origin_authenticated: false,
                    origin_trust_root: ORIGIN_TRUST_ROOT,
                    trust_root_note: ORIGIN_TRUST_ROOT_NOTE,
                    package_count: 0,
                    active_package_count: 0,
                    empty_catalog: true,
                    errors: vec![format!("failed to read snapshot '{}': {}", path.display(), e)],
                };
                print!("{}", render_validation_report_json(&rep));
                process::exit(1);
            }
        };
        let parsed = match parse_catalog_snapshot_json(&raw) {
            Ok(s) => s,
            Err(err) => {
                let rep = SnapshotValidationReport {
                    valid: false,
                    catalog_mode: expected_mode.unwrap_or(CatalogMode::PublicDeployed),
                    snapshot_id: String::new(),
                    snapshot_sha256: sha256_hex(raw.as_bytes()),
                    evidence_graph_verified: false,
                    origin_authenticated: false,
                    origin_trust_root: ORIGIN_TRUST_ROOT,
                    trust_root_note: ORIGIN_TRUST_ROOT_NOTE,
                    package_count: 0,
                    active_package_count: 0,
                    empty_catalog: true,
                    errors: vec![err],
                };
                print!("{}", render_validation_report_json(&rep));
                process::exit(1);
            }
        };
        let mut rep = validate_snapshot(&parsed);
        if let Some(exp) = expected_mode {
            if parsed.catalog_mode != exp {
                rep.valid = false;
                rep.evidence_graph_verified = false;
                rep.errors.push(format!(
                    "catalog_mode mismatch: snapshot is '{}', expected '{}'",
                    parsed.catalog_mode.as_str(),
                    exp.as_str()
                ));
            }
        }
        print!("{}", render_validation_report_json(&rep));
        process::exit(if rep.valid { 0 } else { 1 });
    }

    if op == "export-snapshot" {
        if args.len() > 1 {
            if matches!(args[1].as_str(), "--help" | "-h") {
                println!("{}", subcommand_help("export-snapshot").unwrap());
                process::exit(0);
            }
            eprintln!(
                "error: export-snapshot takes no arguments\n\n{}",
                subcommand_help("export-snapshot").unwrap()
            );
            process::exit(2);
        }
        let snapshot = builtin_catalog_snapshot();
        if let Err(err) = snapshot.validate() {
            eprintln!("error: invalid built-in catalog snapshot: {}", err);
            process::exit(1);
        }
        print!("{}", render_snapshot_json(&snapshot));
        process::exit(0);
    }

    let mut fmt = "json".to_string();
    let mut snapshot_path: Option<PathBuf> = None;
    let mut query: Option<String> = None;
    let mut capability: Option<String> = None;
    let mut target: Option<String> = None;
    let mut impl_id: Option<String> = None;
    let mut include_synthetic = false;
    let mut include_unavailable = false;
    let mut limit: Option<usize> = None;
    let mut cursor: Option<String> = None;
    let mut package_id: Option<String> = None;
    let mut package_b: Option<String> = None;
    let mut version: Option<String> = None;
    let mut export_name: Option<String> = None;
    let mut from_ver: Option<String> = None;
    let mut to_ver: Option<String> = None;
    let mut impl_a: Option<String> = None;
    let mut impl_b: Option<String> = None;
    let mut bucket: Option<String> = None;

    let rest = &args[1..];
    let mut i = 0usize;
    while i < rest.len() {
        let take_val = |flag: &str, idx: usize| -> String {
            let Some(v) = rest.get(idx + 1) else {
                eprintln!("error: {} requires a value", flag);
                process::exit(2);
            };
            v.clone()
        };
        match rest[i].as_str() {
            "--help" | "-h" => {
                println!("{}", subcommand_help(op).unwrap_or(catalog_usage));
                process::exit(0);
            }
            "--snapshot" => {
                snapshot_path = Some(PathBuf::from(take_val("--snapshot", i)));
                i += 2;
            }
            "--format" => {
                let v = take_val("--format", i);
                if v != "json" && v != "text" {
                    eprintln!("error: catalog --format must be 'json' or 'text'");
                    process::exit(2);
                }
                fmt = v;
                i += 2;
            }
            "--query" => {
                query = Some(take_val("--query", i));
                i += 2;
            }
            "--capability" => {
                capability = Some(take_val("--capability", i));
                i += 2;
            }
            "--target" => {
                target = Some(take_val("--target", i));
                i += 2;
            }
            "--impl" => {
                impl_id = Some(take_val("--impl", i));
                i += 2;
            }
            "--include-synthetic" => {
                include_synthetic = true;
                i += 1;
            }
            "--include-unavailable" => {
                include_unavailable = true;
                i += 1;
            }
            "--limit" => {
                let raw = take_val("--limit", i);
                match raw.parse::<usize>() {
                    Ok(n) if n > 0 => limit = Some(n),
                    _ => {
                        eprintln!("error: --limit must be a positive integer");
                        process::exit(2);
                    }
                }
                i += 2;
            }
            "--cursor" => {
                cursor = Some(take_val("--cursor", i));
                i += 2;
            }
            "--package" => {
                package_id = Some(take_val("--package", i));
                i += 2;
            }
            "--package-b" => {
                package_b = Some(take_val("--package-b", i));
                i += 2;
            }
            "--version" => {
                version = Some(take_val("--version", i));
                i += 2;
            }
            "--export" => {
                export_name = Some(take_val("--export", i));
                i += 2;
            }
            "--from" => {
                from_ver = Some(take_val("--from", i));
                i += 2;
            }
            "--to" => {
                to_ver = Some(take_val("--to", i));
                i += 2;
            }
            "--impl-a" => {
                impl_a = Some(take_val("--impl-a", i));
                i += 2;
            }
            "--impl-b" => {
                impl_b = Some(take_val("--impl-b", i));
                i += 2;
            }
            "--bucket" => {
                bucket = Some(take_val("--bucket", i));
                i += 2;
            }
            other => {
                eprintln!("error: unknown catalog argument '{}'\n\n{}", other, catalog_usage);
                process::exit(2);
            }
        }
    }

    let snapshot = match snapshot_path {
        Some(ref path) => {
            use shed::catalog_io::{parse_catalog_snapshot_json, validate_snapshot};
            let raw = match std::fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: failed to read snapshot '{}': {}", path.display(), e);
                    process::exit(2);
                }
            };
            let parsed = match parse_catalog_snapshot_json(&raw) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("error: invalid snapshot '{}': {}", path.display(), err);
                    process::exit(2);
                }
            };
            let rep = validate_snapshot(&parsed);
            if !rep.valid {
                eprintln!(
                    "error: snapshot '{}' failed validation: {}",
                    path.display(),
                    rep.errors.join("; ")
                );
                process::exit(2);
            }
            parsed
        }
        None => {
            let s = builtin_catalog_snapshot();
            if let Err(err) = s.validate() {
                eprintln!("error: invalid built-in catalog snapshot: {}", err);
                process::exit(1);
            }
            s
        }
    };

    if op == "corpus" {
        let report = evaluate_compatibility_corpus(&snapshot);
        if fmt == "text" {
            print!("{}", render_corpus_text(&report));
        } else {
            print!("{}", render_corpus_json(&report));
        }
        process::exit(if report.all_passed { 0 } else { 1 });
    }

    let resp = match op {
        "search" => query_search(
            &snapshot,
            &SearchQuery {
                query,
                capability,
                target_platform: target,
                impl_id,
                include_synthetic,
                include_unavailable,
                limit,
                cursor,
            },
        ),
        "inspect" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog inspect requires --package <id>");
                process::exit(2);
            };
            query_inspect(
                &snapshot,
                &InspectQuery {
                    package_id: pkg,
                    version,
                    include_synthetic,
                },
            )
        }
        "example" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog example requires --package <id>");
                process::exit(2);
            };
            query_example(
                &snapshot,
                &ExampleQuery {
                    package_id: pkg,
                    version,
                    export: export_name,
                    include_synthetic,
                },
            )
        }
        "evidence" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog evidence requires --package <id>");
                process::exit(2);
            };
            query_evidence(
                &snapshot,
                &EvidenceQuery {
                    package_id: pkg,
                    version,
                    impl_id,
                    target_platform: target,
                    include_synthetic,
                },
            )
        }
        "compare" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog compare requires --package <id>");
                process::exit(2);
            };
            let req = if let (Some(fv), Some(tv)) = (from_ver.clone(), to_ver.clone()) {
                CompareQuery::VersionDiff {
                    package_id: pkg,
                    from_version: fv,
                    to_version: tv,
                    include_synthetic,
                }
            } else if from_ver.is_some() || to_ver.is_some() {
                eprintln!("error: catalog compare version diff requires both --from and --to");
                process::exit(2);
            } else {
                CompareQuery::ImplDiff {
                    left: CompareEndpoint {
                        package_id: pkg.clone(),
                        version: version.clone(),
                        impl_id: impl_a.or_else(|| impl_id.clone()),
                        target_platform: target.clone(),
                    },
                    right: CompareEndpoint {
                        package_id: package_b.unwrap_or(pkg),
                        version,
                        impl_id: impl_b,
                        target_platform: target,
                    },
                    include_synthetic,
                }
            };
            query_compare(&snapshot, &req)
        }
        "plan" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog plan requires --package <id>");
                process::exit(2);
            };
            query_plan(
                &snapshot,
                &PlanQuery {
                    package_id: pkg,
                    version,
                    target_platform: target,
                    impl_id,
                    include_synthetic,
                },
            )
        }
        "explain" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog explain requires --package <id>");
                process::exit(2);
            };
            query_explain(
                &snapshot,
                &ExplainQuery {
                    package_id: pkg,
                    version,
                    target_platform: target,
                    impl_id,
                    include_synthetic,
                },
            )
        }
        "contracts" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog contracts requires --package <id>");
                process::exit(2);
            };
            query_contracts(
                &snapshot,
                &ContractsQuery {
                    package_id: pkg,
                    version,
                    impl_id,
                    target_platform: target,
                    bucket,
                    include_synthetic,
                    limit,
                    cursor,
                },
            )
        }
        "gaps" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog gaps requires --package <id>");
                process::exit(2);
            };
            query_gaps(
                &snapshot,
                &GapsQuery {
                    package_id: pkg,
                    version,
                    impl_id,
                    target_platform: target,
                    include_synthetic,
                    limit,
                    cursor,
                },
            )
        }
        "compare-contracts" => {
            let Some(pkg) = package_id else {
                eprintln!("error: catalog compare-contracts requires --package <id>");
                process::exit(2);
            };
            let Some(fv) = from_ver else {
                eprintln!("error: catalog compare-contracts requires --from <ver>");
                process::exit(2);
            };
            let Some(tv) = to_ver else {
                eprintln!("error: catalog compare-contracts requires --to <ver>");
                process::exit(2);
            };
            query_compare_contracts(
                &snapshot,
                &CompareContractsQuery {
                    package_id: pkg,
                    from_version: fv,
                    to_version: tv,
                    include_synthetic,
                    limit,
                    cursor,
                },
            )
        }
        other => {
            eprintln!("error: unknown catalog subcommand '{}'\n\n{}", other, catalog_usage);
            process::exit(2);
        }
    };

    if fmt == "text" {
        print!("{}", render_query_response_text(&resp));
    } else {
        print!("{}", render_query_response_json(&resp));
    }
    let code = match resp.outcome {
        QueryOutcome::Ok | QueryOutcome::NoMatch if resp.ok => 0,
        QueryOutcome::InvalidRequest => 2,
        _ => 1,
    };
    process::exit(code);
}
