// Runs db_sqlite's self-check. Prints `self-check: all passed (N checks)` and exits 0, or each
// failure, then `self-check: F of N failed`, and exits 1.
fn main() {
    let (n, failures) = db_sqlite::selfcheck::self_check_counted();
    if failures.is_empty() {
        println!("self-check: all passed ({} checks)", n);
    } else {
        for line in &failures {
            println!("{}", line);
        }
        println!("self-check: {} of {} failed", failures.len(), n);
        std::process::exit(1);
    }
}
