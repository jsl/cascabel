// Must NOT compile: a sign-in needs a `SignInGate` (a per-IP limit and a lockout, both
// declared); a rate limit alone is not one.
// expect: expected `SignInGate`, found `LimitRef`
// errors: 1
use cascabel_ratelimit_shell::{LimitRef, Limits, Requester};

fn handler(limits: &Limits, per_ip: LimitRef, who: &Requester) {
    let _ = limits.begin_sign_in(per_ip, who, b"alice");
}

fn main() {}
