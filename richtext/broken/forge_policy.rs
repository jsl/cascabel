// Must NOT compile: a `Policy`'s fields are private, so the heading floor (never below 2, so no
// h1) and the hard caps can only be set through `with_headings` / `with_limits`, which refuse
// values out of range.
// expect: `Policy` has no visible field `heading_floor`
// errors: 1
// deps: core std cascabel_core cascabel_richtext
use cascabel_richtext::Policy;

fn main() {
    let mut policy = Policy::document();
    policy.heading_floor = 1;
    let _ = policy;
}
