// The example in ../USAGE.md, built and run by ../check-with-rattle.sh (which also checks
// that USAGE.md shows exactly this file).
use cascabel_ratelimit_shell::{Algorithm, KeyKind, LimitsDecl, LockoutRule, OnRefusal, Requester, Window};

fn main() {
    // 1. Declare. A reviewer reads `describe_markdown()`, not this code.
    let mut decl = LimitsDecl::new();
    let per_ip = decl.limit("sign_in_ip", KeyKind::IpAndRoute,
        Algorithm::sliding_window(10, Window::minutes(1)), OnRefusal::TooManyRequests);
    let lock = decl.lockout("sign_in_name",
        LockoutRule::new(5, Window::seconds(1), Window::minutes(15), Window::hours(24)));
    let api = decl.limit("api", KeyKind::Principal,
        Algorithm::token_bucket(20, Window::seconds(3)), OnRefusal::TooManyRequests);
    let sign_in = decl.sign_in_gate(per_ip, lock);
    let limits = match decl.build() {
        Ok(limits) => limits,
        Err(issues) => {
            for i in issues {
                eprintln!("{}: {}", i.limit, i.code());
            }
            std::process::exit(1);
        }
    };
    print!("{}", limits.describe_markdown());

    // 2. A sign-in handler. The server fills `Requester` from the socket and the route.
    let who = Requester::ipv4(203, 0, 113, 7).on_route(1);
    for _ in 0..7 {
        match limits.begin_sign_in(sign_in, &who, b"alice") {
            Err(refusal) => println!("{} Retry-After: {}", refusal.status(), refusal.retry_after().seconds()),
            Ok(attempt) => {
                if check_password(b"alice", b"wrong") {
                    // hash even for unknown names
                    let _signed_in = limits.sign_in_succeeded(sign_in, attempt); // start_session needs it
                    println!("303 signed in");
                } else {
                    let _ = limits.sign_in_failed(sign_in, attempt);
                    println!("401 wrong name or password");
                }
            }
        }
    }

    // 3. Any other route: count first, then serve.
    let alice = Requester::ipv4(203, 0, 113, 7).signed_in(1, 1);
    let served = (0..25).filter(|_| limits.admit(api, &alice).is_ok()).count();
    println!("api: {} of 25 served", served);
}

fn check_password(_name: &[u8], _password: &[u8]) -> bool {
    false
}
