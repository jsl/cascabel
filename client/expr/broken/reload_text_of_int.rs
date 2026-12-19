// Must NOT compile: `reload_text` fills a text hole and takes an `EStr`; an integer expression
// cannot reach it (the hole's type and the value's type agree by construction, §12.2).
// expect: expected `EStr`, found `EInt`
// errors: 1
// deps: core std cascabel_core client_expr
use client_expr::hole::TextPath;
use client_expr::{Builder, Name};

fn main() {
    let mut b = Builder::new(Name::new(b"x").unwrap());
    let path = TextPath::from_pattern(b"/t/{x}").unwrap();
    let n = b.int(3);
    let _e = b.reload_text(&Name::new(b"live").unwrap(), &path, n, None, None);
}
