//! The second-factor flows end to end on the in-memory backend (`mfa_shell_check`, run by
//! tools/agent/check). The same suite runs on real SQLite as `mfa_sqlite`
//! (../check-with-rattle.sh). Last line: `N checks, M failed`.

mod suite;

use db_sqlite::MemBackend;

fn main() {
    let mut c = suite::Checks::new();
    let make = |_case: &str| MemBackend::new();
    suite::run_all(&mut c, &make, "memory:");
    println!("mfa flows (memory): {} passed, {} failed", c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
