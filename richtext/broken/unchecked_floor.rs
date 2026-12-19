// Must NOT compile: `with_headings` returns a `Result`; a floor out of range (here 1, which
// would allow h1) is an `Err` the caller has to handle, never a policy.
// expect: expected `&Policy`, found `&Result<Policy, Error>`
// errors: 1
// deps: core std cascabel_core cascabel_richtext
use cascabel_richtext::{to_html, Policy};

fn main() {
    let policy = Policy::document().with_headings(1);
    let _ = to_html(&policy, b"# Title");
}
