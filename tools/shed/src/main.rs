use std::env;
use std::path::PathBuf;
use std::process;

use shed::bazel_verify::{
    render_bazel_verification_json, verify_bazel_locked, BazelVerifyOptions,
};
use shed::format::{
    render_lock, render_pack, render_plan, render_sync, render_toolchain, render_verification,
    OutputFormat,
};
use shed::graph::build_plan;
use shed::manifest::{load_workspace, validate_toolchain};
use shed::pack::{lock_workspace, pack_workspace, sync_locked};
use shed::verify::verify_workspace;

fn usage() -> &'static str {
    "Usage:
  shed plan [--manifest-path <path>] [--root <publisher/name>]... [--format text|toml|json]
  shed verify [--manifest-path <path>] [--root <publisher/name>]... [--format text|toml|json]
  shed verify --bazel --locked --pack-dir <dir> --lockfile <path> [--trusted-root <dir>] [--allow-candidates] [--format json]
  shed validate-toolchain [--manifest-path <path>] [--expected-rattle <sha>] [--expected-bazel <ver>] [--format text|toml|json]
  shed pack [--manifest-path <path>] [--root <publisher/name>]... --out-dir <dir> [--lockfile <path>] [--format text|toml|json]
  shed lock [--manifest-path <path>] [--root <publisher/name>]... --pack-dir <dir> --lockfile <path> [--check] [--format text|toml|json]
  shed sync --locked --lockfile <path> --pack-dir <dir> [--stage-dir <dir>] [--check] [--expected-rattle <sha>] [--expected-bazel <ver>] [--require-approved-contracts] [--format text|toml|json]
  shed --help

M0/M1 offline local-only CLI. Plain verify is preflight only; verify --bazel runs locked offline Bazel verification without authorizing publication."
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" || args[0] == "help" {
        println!("{}", usage());
        return;
    }

    let subcommand = args[0].as_str();
    let rest = &args[1..];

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
    let mut allow_candidates = false;

    let mut i = 0usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--help" | "-h" => {
                println!("{}", usage());
                return;
            }
            "--manifest-path" => {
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
                if !matches!(subcommand, "plan" | "verify" | "pack" | "lock") {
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
                let Some(val) = rest.get(i + 1) else {
                    eprintln!("error: --format requires a value (text, toml, or json)");
                    process::exit(2);
                };
                let Some(parsed) = OutputFormat::parse(val) else {
                    eprintln!(
                        "error: unsupported format '{}' (expected text, toml, or json)",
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
            "--bazel" => {
                if subcommand != "verify" {
                    eprintln!("error: --bazel is only valid for verify");
                    process::exit(2);
                }
                bazel_mode = true;
                i += 1;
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
    let result = match subcommand {
        "plan" => load_workspace(&manifest_path)
            .and_then(|ws| build_plan(&ws, &roots))
            .and_then(|plan| render_plan(&plan, text_or_fmt)),
        "verify" if bazel_mode => {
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
            verify_bazel_locked(&BazelVerifyOptions {
                pack_dir: &pdir,
                lockfile: &lfile,
                cascabel_root: &croot,
                allow_candidates,
            })
            .map(|rep| render_bazel_verification_json(&rep))
        }
        "verify" => {
            if locked || pack_dir.is_some() || lockfile.is_some() || allow_candidates || cascabel_root.is_some() {
                eprintln!("error: --locked, --pack-dir, --lockfile, --allow-candidates, and --trusted-root require --bazel");
                process::exit(2);
            }
            load_workspace(&manifest_path)
                .and_then(|ws| verify_workspace(&ws, &roots))
                .and_then(|rep| render_verification(&rep, text_or_fmt))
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
        Ok(output) => print!("{}", output),
        Err(err) => {
            eprintln!("error: {}", err);
            process::exit(1);
        }
    }
}
