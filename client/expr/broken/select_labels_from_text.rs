// Must NOT compile: a select's option labels are a list expression (`EStrs`), not one string,
// and no option or attribute is ever made from a raw string of markup (§12.1).
// expect: expected `EStrs`, found `EStr`
// errors: 1
// deps: core std cascabel_core client_expr
use client_expr::{Builder, Name};

fn main() {
    let mut b = Builder::new(Name::new(b"x").unwrap());
    let vs = b.empty_strs();
    let sel = b.str(b"a");
    let markup = b.str(b"<option>a</option>");
    let _v = b.select(vec![], vs, markup, sel);
}
