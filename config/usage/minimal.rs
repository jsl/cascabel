// The example in ../USAGE.md (which shows exactly this file). Build: see USAGE.md.
use cascabel_authz::Hmac;
use cascabel_config::ConfigDecl;

fn main() {
    // 1. Declare every setting once. Each call returns the typed key the value is read by.
    let mut decl = ConfigDecl::new();
    let host = decl.text("HOST", Some("127.0.0.1"), 64, "address to listen on");
    let port = decl.int("PORT", 1, 65535, Some(4731), "TCP port");
    let insecure = decl.flag("DANGEROUSLY_INSECURE_COOKIES", false, "drop Secure and __Host- (local http only)");
    let key = decl.secret("SESSION_KEY", 32, "HMAC-SHA-256 key for session cookies");

    // 2. The reviewer reads this table, not the code.
    print!("{}", decl.table());

    // 3. Load. A real app calls `decl.load_env("app")`, which reads the environment, prints
    //    every problem and exits 1 before binding. Here: a lookup table, as a test would.
    let env = |table: Vec<(&'static str, &'static str)>| {
        move |name: &str| table.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    };
    let bad = env(vec![("PORT", "70000")]);
    match decl.load(&bad) {
        Ok(_) => println!("unexpected: loaded"),
        Err(issues) => {
            for i in issues.iter() {
                println!("refused {}: {}", i.name, i.reason);
            }
        }
    }
    let good = env(vec![("SESSION_KEY", "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff")]);
    let mut cfg = match decl.load(&good) {
        Ok(cfg) => cfg,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("{}: {}", i.name, i.reason);
            }
            std::process::exit(1);
        }
    };

    // 4. Read values by key; move the secret into its one consumer.
    println!("listen on {}:{}, insecure cookies: {}", cfg.text(host), cfg.int(port), cfg.flag(insecure));
    let sessions = Hmac::from_secret(cfg.take_secret(key));
    println!("session key ready (an HMAC tag is {} bytes)", sessions.tag(b"x").len());
}
