// Must NOT compile: `reload_int` takes an `IntPath`; a `TextPath` (a route with a text
// parameter) cannot be filled from an integer.
// expect: expected `&IntPath`, found `&TextPath`
// errors: 1
// deps: core std cascabel_core client_expr
use client_expr::hole::TextPath;
use client_expr::{Builder, Name};

fn main() {
    let mut b = Builder::new(Name::new(b"x").unwrap());
    let path = TextPath::from_pattern(b"/t/{x}").unwrap();
    let n = b.int(3);
    let _e = b.reload_int(&Name::new(b"live").unwrap(), &path, n, None, None);
}
