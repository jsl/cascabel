// Must NOT compile: a declaration issues no class handle; only the finalized stylesheet does,
// after the file was checked.
// expect: has no method `class` in scope
// deps: core std cascabel_crypto cascabel_assets cascabel_css
use cascabel_css::Declaration;

struct App;

fn main() {
    let mut decl = Declaration::new(&App, b"app").ok().unwrap();
    decl.declare(b"button").ok().unwrap();
    let _button = decl.class(b"button");
}
