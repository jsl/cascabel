// Must NOT compile: a class attribute takes class handles only, so a string (a class name the
// finalized stylesheet may not hold) cannot go into `Classes`.
// expect: expected `&Class<App>`, found `&[u8; 10]`
// deps: core std cascabel_crypto cascabel_assets cascabel_css
use cascabel_css::Classes;

struct App;

fn main() {
    let _c: Classes<App> = Classes::new().with(b"app_button");
}
