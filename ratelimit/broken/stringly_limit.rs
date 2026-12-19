// Must NOT compile: a limit is named by the handle its declaration returned, not by a
// string, so a misspelt or undeclared limit cannot be used.
// expect: expected `LimitRef`, found `&str`
// errors: 1
use cascabel_ratelimit_shell::{Limits, Requester};

fn handler(limits: &Limits, who: &Requester) -> bool {
    limits.admit("sign_in_ip", who).is_ok()
}

fn main() {}
