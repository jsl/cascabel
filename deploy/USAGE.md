# cascabel_deploy: usage for agents

Production deployment and operational readiness primitives: spoof-proof reverse-proxy
header resolution, monotone graceful shutdown & health/readiness probes, and SQLite
backup retention + atomic backup/restore.

Crates:
- `cascabel_deploy` (pure plain Rattle, proved): `Ipv4`, `Cidr`, `TrustedProxies`,
  `ForwardedInfo`, `parse_ipv4`, `cidr_contains`, `resolve_forwarded`, `Lifecycle`,
  `LifecycleState`, `InFlightToken`, `BackupPolicy`, `select_expired_backups`, `DeployError`.
- `cascabel_deploy_shell` (Rust dialect, proved safe): `extract_client`, `format_ipv4`,
  `livez_response`, `readyz_response`, `readyz_response_flag`, `DrainCoordinator`,
  `BackupConfig`, `BackupReport`, `BackupError`, `verify_sqlite_header`,
  `sqlite_backup`, `sqlite_backup_with`, `restore_backup`.

## Key guarantees

| Primitive | Enforcement | Notes |
|---|---|---|
| Untrusted peer cannot spoof `X-Forwarded-*` | Proved (`resolve_forwarded`) | If `!proxies.is_trusted(peer_ip)`: `client_ip == peer_ip`, `is_https == false`, `forwarded_host == None`, `via_trusted_proxy == false`. |
| `TrustedProxies` accepts no raw strings | Types (private fields) | Built only from `Ipv4` and `Cidr` (`Cidr::from_octets`, `Cidr::new`, `Cidr::loopback`). |
| `Draining`/`Stopped` never revert to `Ready` | Proved (`Lifecycle::mark_ready`) | Monotone lifecycle: `Starting -> Ready -> Draining -> Stopped`. |
| Admitted requests cannot leak or double-finish | Types (`InFlightToken` has no `Drop`/`Copy`/`Clone`) | `admit()` returns `Some(InFlightToken)` only when `Ready` and `in_flight < max_in_flight`; `finish(token)` consumes it. |
| `/readyz` returns `503` when draining or unhealthy | Proved (`Lifecycle::readyz_status`) | `200` iff `Ready && deps_healthy`, else `503`; `/livez` is `200` unless `Stopped` (`503`). |
| Retention never deletes the newest backup | Proved (`select_expired_backups`) | Rejects unsorted timestamps; deletes `0` when `len <= keep_count`; never deletes index `len - 1`. |

## A complete example

This is `examples/minimal.rs`; `check-with-rattle.sh` builds and runs it and checks this
block matches byte for byte.

```rust
// The example in ../USAGE.md, built and run by ../check-with-rattle.sh (which also checks
// that USAGE.md shows exactly this file).
use cascabel::{Method, Request};
use cascabel_deploy_shell::{
    extract_client, format_ipv4, select_expired_backups, BackupPolicy, Cidr, DrainCoordinator,
    Ipv4, TrustedProxies,
};
use cascabel_observe_shell::{Check, Observe};

fn db_ok() -> bool {
    true
}

fn main() {
    // 1. Declare trusted proxies (loopback + 10.0.0.0/8) and resolve client IP.
    let mut proxies = TrustedProxies::loopback();
    proxies.add_cidr(Cidr::from_octets(10, 0, 0, 0, 8).ok().unwrap()).ok().unwrap();

    let req = Request::new(Method::Get, "/items")
        .with_header("X-Forwarded-For", "198.51.100.99, 203.0.113.5, 10.1.2.3")
        .with_header("X-Forwarded-Proto", "https")
        .with_header("X-Forwarded-Host", "app.example.com");
    let client = extract_client(&proxies, Ipv4::LOCALHOST, &req);
    println!(
        "client={} https={} host={}",
        format_ipv4(client.client_ip()),
        client.is_https(),
        client.forwarded_host().unwrap_or("-")
    );

    // 2. Lifecycle + health probes (/livez, /readyz) + graceful drain.
    let mut obs = Observe::new(256);
    let health = obs.health(&[(Check { name: "db", critical: true }, db_ok)]).ok().unwrap();
    let coord = DrainCoordinator::new(64, 5000).ok().unwrap();
    coord.mark_ready();
    let tok = coord.admit().unwrap();
    let livez = coord.livez().status;
    let readyz = coord.readyz(&health).status;
    coord.begin_drain();
    let draining_readyz = coord.readyz(&health).status;
    coord.finish(tok);
    println!(
        "livez={} readyz={} draining_readyz={} can_exit={}",
        livez,
        readyz,
        draining_readyz,
        coord.can_exit()
    );

    // 3. Backup retention planner (keep newest 2 of 5).
    let policy = BackupPolicy::new(2).ok().unwrap();
    let prune = select_expired_backups(&[100, 200, 300, 400, 500], &policy).ok().unwrap();
    println!("prune_indices={:?}", prune);
}
```

Expected output:

```
client=203.0.113.5 https=true host=app.example.com
livez=200 readyz=200 draining_readyz=503 can_exit=true
prune_indices=[0, 1, 2]
```
