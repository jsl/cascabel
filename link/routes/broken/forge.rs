// Must NOT compile: `Linked`'s field is private, so code outside the crate cannot call a
// router linked that `Links::link` did not check.
// expect: `Linked<()>` has no visible field `router`
// expect: fn fake(router: Router<()>) -> Linked<()> { Linked { router } }
// errors: 1
// deps: core std cascabel cascabel_link
use cascabel::Router;
use cascabel_link::Linked;
fn fake(router: Router<()>) -> Linked<()> { Linked { router } }
fn main() {}
