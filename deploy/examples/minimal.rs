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
