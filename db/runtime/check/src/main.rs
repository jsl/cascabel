//! Runs db_runtime's self-check: prints `self-check: all passed (N checks)` and exits 0, or
//! prints each failure, then `self-check: F of N failed`, and exits 1.

fn main() {
    let (total, failures) = db_runtime::selfcheck::self_check_counted();
    if failures.is_empty() {
        println!("self-check: all passed ({} checks)", total);
        return;
    }
    for failure in &failures {
        println!("FAILED {}", failure);
    }
    println!("self-check: {} of {} failed", failures.len(), total);
    std::process::exit(1);
}
