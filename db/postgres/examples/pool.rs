// Bounded lease pooling for PgBackend's native operations. Built as `pg_pool_example` by
// db/postgres/scripts/build-unproved.sh.
//
// `PgPool` keeps separate read-only and read-write sub-pools capped by `max_read_conns` and
// `max_write_conns`. A single monotonic `acquire_timeout_ms` deadline spans queue wait, TCP
// connect, TLS negotiation, startup/auth, and session `set_config` through lease handoff;
// ordinary `PgConfig::read_timeout_ms` statement timeouts are restored before checkout returns.
//
// With CASCABEL_PG_HOST/PORT/USER/DATABASE (and PASSWORD) set it checks out and finishes a
// pinned read-only snapshot, then prints pool counters. Without them it validates both the
// backend configuration and the pool configuration offline.
use db_postgres::{PgBackend, PgConfig, PgPool, PgPoolConfig};
use db_query::{describe, DbError};

fn make_pool(config: PgConfig) -> Result<PgPool, DbError> {
    let backend = PgBackend::new(config)?;
    let pool_cfg = PgPoolConfig {
        max_read_conns: 4,
        max_write_conns: 1,
        max_waiters: 64,
        acquire_timeout_ms: 5000,
        max_idle_ms: 60000,
    };
    PgPool::new(backend, pool_cfg)
}

fn run(config: PgConfig) -> Result<(), DbError> {
    let pool = make_pool(config)?;

    // Check out a read-only lease and pin a REPEATABLE READ READ ONLY snapshot.
    // On drop without `finish()`, the pool attempts ROLLBACK and reuses the session only if
    // ReadyForQuery returns 'I' and the connection is healthy.
    let snap = pool.snapshot()?;
    match snap.finish() {
        Ok(()) => {}
        Err(e) => {
            // Commit errors (including lost/ambiguous replies) discard the session and are
            // never auto-retried. For write transactions, reconcile via durable identity
            // before issuing another write.
            return Err(e);
        }
    }

    let st = pool.stats();
    println!(
        "pool example: ok (opens={} reuses={} discards={} timeouts={} rejects={})",
        st.opens, st.reuses, st.discards, st.wait_timeouts, st.waiter_rejects
    );
    pool.shutdown();
    Ok(())
}

fn main() {
    let schema = std::env::var("CASCABEL_PG_SCHEMA").unwrap_or_else(|_| "cascabel_example".to_string());
    let config = match PgConfig::from_env(&schema) {
        Some(c) => c,
        None => {
            // No server configured: validate backend and pool limits offline.
            let cfg = PgConfig::new("127.0.0.1", 5432, "app", "app", &schema);
            let ok = make_pool(cfg).is_ok();
            let zero_caps = PgBackend::new(PgConfig::new("127.0.0.1", 5432, "app", "app", &schema))
                .and_then(|b| {
                    PgPool::new(
                        b,
                        PgPoolConfig {
                            max_read_conns: 0,
                            max_write_conns: 0,
                            ..PgPoolConfig::default_config()
                        },
                    )
                })
                .is_err();
            if ok && zero_caps {
                println!("pool example: ok (no server configured; bounded pool config validated)");
                return;
            }
            println!("pool example: FAILED pool config validation");
            std::process::exit(1);
        }
    };
    if let Err(e) = run(config) {
        println!("pool example: FAILED {}", describe(&e));
        std::process::exit(1);
    }
}
