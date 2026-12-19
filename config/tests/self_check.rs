//! Self-check of cascabel_config (run by check-with-rattle.sh as `config_check`).

use cascabel_authz::Hmac;
use cascabel_config::{parse_host_list, ConfigDecl, ConfigIssue};

fn main() {
    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut check = |ok: bool, what: &str| {
        if ok {
            passed += 1;
        } else {
            failed += 1;
            println!("FAIL {}", what);
        }
    };
    let mut decl = ConfigDecl::new();
    let host = decl.text("HOST", Some("127.0.0.1"), 64, "address to listen on");
    let port = decl.int("PORT", 1, 65535, Some(4731), "TCP port");
    let ttl = decl.int("SESSION_TTL_SECONDS", 1, 86400, Some(3600), "session lifetime");
    let insecure = decl.flag("DANGEROUSLY_INSECURE_COOKIES", false, "drop Secure and __Host- (local http only)");
    let hosts = decl.hosts("ALLOWED_HOSTS", Some("localhost:4731, 127.0.0.1:4731"), "comma-separated allowed Host headers");
    let key = decl.secret("SESSION_KEY", 32, "HMAC-SHA-256 key for session cookies");
    let pw = decl.secret("DEMO_PASSWORD", 8, "demo users' password");
    let secret_hex = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let pw_hex = "68756e7465723232"; // "hunter22"

    // Everything set and valid.
    let env = |table: Vec<(&'static str, &'static str)>| move |name: &str| table.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string());
    let good = env(vec![("PORT", "4800"), ("SESSION_KEY", secret_hex), ("DEMO_PASSWORD", pw_hex)]);
    match decl.load(&good) {
        Ok(mut cfg) => {
            check(cfg.text(host) == "127.0.0.1", "default text");
            check(cfg.int(port) == 4800, "given int");
            check(cfg.int(ttl) == 3600, "default int");
            check(!cfg.flag(insecure), "default flag is the safe value");
            check(cfg.hosts(hosts) == ["localhost:4731".to_string(), "127.0.0.1:4731".to_string()], "default hosts");
            check(cfg.host_strs(hosts) == vec!["localhost:4731", "127.0.0.1:4731"], "host_strs helper");
            let s = cfg.take_secret(key);
            check(s.len() == 32, "secret decoded from hex");
            let mac = Hmac::from_secret(s);
            check(mac.tag(b"x").len() == 32, "the secret's one consumer");
            check(cfg.take_secret(pw).len() == 8, "second secret");
        }
        Err(issues) => check(false, &format!("valid environment refused: {:?}", issues)),
    }

    // Nothing set: every required setting is listed, in declaration order.
    let none = |_: &str| None;
    match decl.load(&none) {
        Ok(_) => check(false, "missing secrets accepted"),
        Err(issues) => {
            check(issues == vec![
                ConfigIssue { name: "SESSION_KEY".to_string(), reason: "required secret is not set".to_string() },
                ConfigIssue { name: "DEMO_PASSWORD".to_string(), reason: "required secret is not set".to_string() },
            ], &format!("missing: both secrets listed ({:?})", issues));
        }
    }

    // Every kind of invalid value at once; no issue repeats a value.
    let bad = env(vec![
        ("HOST", "bad\u{7}host"),
        ("PORT", "70000"),
        ("SESSION_TTL_SECONDS", "soon"),
        ("DANGEROUSLY_INSECURE_COOKIES", "yes"),
        ("ALLOWED_HOSTS", "https://evil.example.com"),
        ("SESSION_KEY", "00112233"),
        ("DEMO_PASSWORD", "HUNTER22-NOT-HEX"),
    ]);
    match decl.load(&bad) {
        Ok(_) => check(false, "invalid values accepted"),
        Err(issues) => {
            let names: Vec<&str> = issues.iter().map(|i| i.name.as_str()).collect();
            check(names == vec!["HOST", "PORT", "SESSION_TTL_SECONDS", "DANGEROUSLY_INSECURE_COOKIES", "ALLOWED_HOSTS", "SESSION_KEY", "DEMO_PASSWORD"],
                &format!("seven invalid settings listed together ({:?})", names));
            let text: String = issues.iter().map(|i| format!("{} {}\n", i.name, i.reason)).collect();
            check(!text.contains("00112233") && !text.contains("HUNTER22") && !text.contains("70000") && !text.contains("soon") && !text.contains("evil.example.com"),
                "no issue repeats a value");
        }
    }

    // parse_host_list: valid cases and every invalid case.
    check(parse_host_list("App.Example.COM") == Ok(vec!["app.example.com".to_string()]), "hosts: single normalized");
    check(
        parse_host_list(" App.Example.com , api.example.com:8443, localhost:8080 ")
            == Ok(vec![
                "app.example.com".to_string(),
                "api.example.com:8443".to_string(),
                "localhost:8080".to_string(),
            ]),
        "hosts: multi + port + space trim",
    );
    check(
        parse_host_list("127.0.0.1,10.0.0.5:443,[::1],[2001:DB8::1]:8443")
            == Ok(vec![
                "127.0.0.1".to_string(),
                "10.0.0.5:443".to_string(),
                "[::1]".to_string(),
                "[2001:db8::1]:8443".to_string(),
            ]),
        "hosts: IPv4 and bracketed IPv6",
    );
    let invalid_hosts = [
        ("", "empty string"),
        ("   ", "spaces only"),
        ("app.example.com,", "trailing comma"),
        (",app.example.com", "leading comma"),
        ("app.example.com,,b.example.com", "double comma"),
        ("app.example.com, ,b.example.com", "empty entry between commas"),
        ("http://app.example.com", "http scheme"),
        ("https://app.example.com", "https scheme"),
        ("app.example.com/path", "path"),
        ("app.example.com?q=1", "query"),
        ("app.example.com#frag", "fragment"),
        ("user@app.example.com", "userinfo"),
        ("app .example.com", "whitespace inside host"),
        ("app.example.com\t", "tab control byte"),
        ("app.example.com\n", "newline control byte"),
        ("app.example.com\x07", "BEL control byte"),
        ("*.example.com", "wildcard"),
        ("*", "bare wildcard"),
        ("app.example.com:abc", "non-numeric port"),
        ("app.example.com:0", "zero port"),
        ("app.example.com:65536", "port > 65535"),
        ("app.example.com:", "empty port"),
        (":8080", "missing host before port"),
        ("::1", "unbracketed IPv6"),
        ("[::1]:0", "bracketed IPv6 port 0"),
        ("[::1]:65536", "bracketed IPv6 port > 65535"),
        ("[localhost]", "non-IPv6 in brackets"),
        ("[]", "empty brackets"),
        ("app.example.com[1]", "stray bracket"),
        (".example.com", "leading dot"),
        ("example..com", "double dot"),
    ];
    for (raw, label) in invalid_hosts.iter() {
        check(parse_host_list(raw).is_err(), &format!("hosts refuses {}", label));
    }
    let mut req_hosts = ConfigDecl::new();
    let req_key = req_hosts.hosts("ALLOWED_HOSTS", None, "required hosts");
    check(
        matches!(
            req_hosts.load(&none),
            Err(ref issues) if issues == &vec![ConfigIssue { name: "ALLOWED_HOSTS".to_string(), reason: "required setting is not set".to_string() }]
        ),
        "hosts: required when default is None",
    );
    let req_ok = env(vec![("ALLOWED_HOSTS", "APP.EXAMPLE.COM,localhost:8080")]);
    check(
        req_hosts.load(&req_ok).map(|c| c.host_strs(req_key) == vec!["app.example.com", "localhost:8080"]).unwrap_or(false),
        "hosts: required valid value loads normalized",
    );

    // A duplicate declaration is refused.
    let mut dup = ConfigDecl::new();
    dup.int("PORT", 1, 2, Some(1), "a");
    dup.int("PORT", 1, 2, Some(1), "b");
    check(matches!(dup.load(&none), Err(ref i) if i.len() == 1 && i[0].reason == "declared twice"), "duplicate declaration");

    let table = decl.table();
    check(table.contains("| `SESSION_KEY` | **secret**, hex, at least 32 bytes | none | yes |"), "table: the secret row");
    check(table.contains("| `PORT` | integer 1..=65535 | `4731` | no |"), "table: the port row");
    check(table.contains("| `ALLOWED_HOSTS` | comma-separated hosts (`host` or `host:port`) | `localhost:4731, 127.0.0.1:4731` | no |"), "table: the hosts row");
    check(!table.contains(secret_hex), "table: no value");
    print!("{}", table);
    if failed == 0 {
        println!("cascabel_config self-check: {} checks, 0 failed", passed);
    } else {
        println!("cascabel_config self-check: {} FAILED", failed);
        std::process::exit(1);
    }
}
