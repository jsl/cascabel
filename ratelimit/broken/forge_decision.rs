// Must NOT compile: a handler cannot make up "allowed"; only a table decides.
// expect: `Decision` has no visible field `allowed`
// errors: 1
use cascabel_ratelimit::{Decision, Reason};

fn main() {
    let d = Decision { allowed: true, reason: Reason::RateLimited, wait_ms: 0 };
    let _ = d.allowed();
}
