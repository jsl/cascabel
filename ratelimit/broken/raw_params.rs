// Must NOT compile: limit numbers come only from the checking constructors
// (`Params::sliding_window`, `token_bucket`, `lockout`), so a zero limit cannot exist.
// expect: `Params` has no visible field `kind`
// errors: 1
use cascabel_ratelimit::Params;

fn main() {
    let p = Params { kind: 1, limit: 0, period: 0, tau: 0, cap: 0, forget: 0 };
    let _ = p.limit();
}
