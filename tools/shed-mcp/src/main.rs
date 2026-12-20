use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use shed::catalog::CatalogMode;
use shed_mcp::server::{build_router, ServerOptions};
use shed_mcp::snapshot::LoadedSnapshot;

const DEFAULT_BIND: &str = "127.0.0.1:39210";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Public,
    Demo,
}

struct CliConfig {
    mode: RunMode,
    bind: SocketAddr,
    snapshot_path: Option<PathBuf>,
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
}

fn parse_args() -> Result<CliConfig, String> {
    let mut mode = RunMode::Public;
    let mut bind_str = DEFAULT_BIND.to_string();
    let mut allow_non_loopback = false;
    let mut snapshot_path: Option<PathBuf> = None;
    let mut allowed_hosts = ServerOptions::default().allowed_hosts;
    let mut allowed_origins = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mode" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "missing value for --mode (expected 'public' or 'demo')".to_string())?;
                mode = match raw.as_str() {
                    "public" => RunMode::Public,
                    "demo" => RunMode::Demo,
                    other => {
                        return Err(format!(
                            "invalid --mode '{other}' (expected 'public' or 'demo')"
                        ));
                    }
                };
            }
            "--demo" => {
                mode = RunMode::Demo;
            }
            "--bind" => {
                bind_str = args
                    .next()
                    .ok_or_else(|| "missing value for --bind".to_string())?;
            }
            "--snapshot" => {
                let p = args
                    .next()
                    .ok_or_else(|| "missing value for --snapshot".to_string())?;
                snapshot_path = Some(PathBuf::from(p));
            }
            "--allowed-host" => {
                let h = args
                    .next()
                    .ok_or_else(|| "missing value for --allowed-host".to_string())?;
                allowed_hosts.push(h);
            }
            "--allowed-origin" => {
                let o = args
                    .next()
                    .ok_or_else(|| "missing value for --allowed-origin".to_string())?;
                allowed_origins.push(o);
            }
            "--allow-non-loopback" => {
                allow_non_loopback = true;
            }
            "--help" | "-h" => {
                println!(
                    "shed-mcp — stateless read-only MCP server for the Shed catalog\n\n\
                     OPTIONS:\n  \
                     --mode <public|demo>       Serving mode (default: public, fail-closed without --snapshot)\n  \
                     --demo                     Alias for --mode demo (serves local fixture-demo snapshot)\n  \
                     --bind <addr:port>         Listen address (default: {DEFAULT_BIND}, loopback only)\n  \
                     --snapshot <file>          Precomputed catalog snapshot JSON (required in public mode)\n  \
                     --allowed-host <host>      Additional allowed Host header value (repeatable)\n  \
                     --allowed-origin <origin>  Allowed Origin header value (repeatable; empty rejects all)\n  \
                     --allow-non-loopback       Explicitly permit binding to a non-loopback address"
                );
                std::process::exit(0);
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    let bind: SocketAddr = bind_str
        .parse()
        .map_err(|e| format!("invalid --bind address '{bind_str}': {e}"))?;
    if !allow_non_loopback && !bind.ip().is_loopback() {
        return Err(format!(
            "refusing non-loopback bind address '{bind}' without --allow-non-loopback"
        ));
    }
    if mode == RunMode::Public && snapshot_path.is_none() {
        return Err(
            "public mode requires --snapshot <path> pointing to a validated public-deployed snapshot (use --demo for the local fixture-demo snapshot)"
                .to_string(),
        );
    }

    Ok(CliConfig {
        mode,
        bind,
        snapshot_path,
        allowed_hosts,
        allowed_origins,
    })
}

fn load_snapshot_for_mode(cfg: &CliConfig) -> Result<LoadedSnapshot, String> {
    match cfg.mode {
        RunMode::Public => {
            let path = cfg.snapshot_path.as_deref().ok_or_else(|| {
                "public mode requires --snapshot <path> pointing to a validated public-deployed snapshot (use --demo for the local fixture-demo snapshot)"
                    .to_string()
            })?;
            let loaded = LoadedSnapshot::from_file(path)?;
            if loaded.snapshot.catalog_mode != CatalogMode::PublicDeployed {
                return Err(format!(
                    "refusing snapshot with catalog_mode='{}' in public mode (expected 'public-deployed'; use --demo for fixture-demo snapshots)",
                    loaded.snapshot.catalog_mode.as_str()
                ));
            }
            Ok(loaded)
        }
        RunMode::Demo => {
            let loaded = match cfg.snapshot_path.as_deref() {
                Some(path) => LoadedSnapshot::from_file(path)?,
                None => LoadedSnapshot::from_embedded()?,
            };
            if loaded.snapshot.catalog_mode != CatalogMode::FixtureDemo {
                return Err(format!(
                    "refusing snapshot with catalog_mode='{}' in demo mode (expected 'fixture-demo')",
                    loaded.snapshot.catalog_mode.as_str()
                ));
            }
            Ok(loaded)
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

#[tokio::main]
async fn main() {
    let cfg = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    let snapshot = match load_snapshot_for_mode(&cfg) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    let options = ServerOptions {
        allowed_hosts: cfg.allowed_hosts,
        allowed_origins: cfg.allowed_origins,
    };
    let app = build_router(Arc::clone(&snapshot), options);
    let listener = match tokio::net::TcpListener::bind(cfg.bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: failed to bind {}: {e}", cfg.bind);
            std::process::exit(1);
        }
    };
    let local_addr = listener.local_addr().unwrap_or(cfg.bind);
    eprintln!(
        "{{\"event\":\"server_started\",\"bind\":\"{local_addr}\",\"catalog_mode\":\"{}\",\"admission_authoritative\":{},\"evidence_graph_verified\":{},\"origin_authenticated\":{},\"package_count\":{},\"active_package_count\":{},\"empty_catalog\":{},\"snapshot_id\":\"{}\",\"snapshot_sha256\":\"{}\"}}",
        snapshot.snapshot.catalog_mode.as_str(),
        snapshot.snapshot.catalog_mode.admission_authoritative(),
        snapshot.validation.evidence_graph_verified,
        snapshot.validation.origin_authenticated,
        snapshot.validation.package_count,
        snapshot.validation.active_package_count,
        snapshot.validation.empty_catalog,
        snapshot.snapshot.snapshot_id,
        snapshot.sha256
    );

    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        eprintln!("error: server exited with error: {e}");
        std::process::exit(1);
    }
}
