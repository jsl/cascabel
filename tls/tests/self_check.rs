//! tls_self_check CERT KEY CA OTHER_CA: the in-memory checks of `cascabel_tls::check`.

fn read(path: &str) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("{}: {}", path, error);
            std::process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 5 {
        eprintln!("usage: tls_self_check CERT KEY CA OTHER_CA");
        std::process::exit(2);
    }
    let failures = cascabel_tls::check::self_check(&read(&args[1]), &read(&args[2]), &read(&args[3]), &read(&args[4]));
    if failures.is_empty() {
        println!("tls self-check: all passed");
        return;
    }
    println!("tls self-check: {} failed", failures.len());
    std::process::exit(1);
}
