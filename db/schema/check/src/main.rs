//! Runs db_schema's self-check: prints each failure, then the result line, and exits 0 or 1.

fn main() {
    let (total, failures) = db_schema::selfcheck::self_check_run();
    if failures.is_empty() {
        println!("self-check: all passed ({} checks)", total);
    } else {
        for line in &failures {
            println!("FAIL {}", line);
        }
        println!("self-check: {} of {} failed", failures.len(), total);
        std::process::exit(1);
    }
}
