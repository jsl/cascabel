// expect: has no visible field
use cascabel::Router;
use cascabel_link::Linked;
fn fake(router: Router<()>) -> Linked<()> { Linked { router } }
fn main() {}
