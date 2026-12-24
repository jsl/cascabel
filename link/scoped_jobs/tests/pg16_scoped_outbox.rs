//! Disposable PostgreSQL 16 runner for the scoped outbox regressions.
//! Invoked by `link/scoped_jobs/check-pg16.sh`.

mod scoped_outbox_suite;

use db_postgres::{PgBackend, PgConfig};

fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .expect("usage: pg16_scoped_outbox <port>")
        .parse()
        .expect("numeric port");
    scoped_outbox_suite::run_all("pg16", &move |name| {
        let schema = format!("scoped_outbox_{}", name);
        let cfg = PgConfig::new("127.0.0.1", port, "postgres", "postgres", &schema)
            .with_busy_timeout_ms(5000)
            .with_read_timeout_ms(30_000);
        PgBackend::new(cfg).ok().unwrap()
    });
    println!("=== PG16 SCOPED OUTBOX REGRESSIONS PASSED ===");
}
