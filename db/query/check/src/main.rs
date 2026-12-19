//! Runs db_query's self-check: prints each failure, then one result line; exits 0 or 1.

fn main() {
    let (total, failures) = db_query::selfcheck::run_counted();
    for line in failures.iter() {
        println!("{}", line);
    }
    if failures.is_empty() {
        println!("self-check: all passed ({} checks)", total);
    } else {
        println!("self-check: {} of {} failed", failures.len(), total);
        std::process::exit(1);
    }
}
