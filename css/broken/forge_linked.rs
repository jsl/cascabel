// Must NOT compile: `Linked` has private fields and only `Declaration::finalize` makes one, so
// a finalized stylesheet cannot be made without checking the file.
// expect: has no visible field `ns`
// deps: core std cascabel_crypto cascabel_assets cascabel_css
use cascabel_css::{Declaration, Linked};

struct App;

fn main() {
    let d = Declaration::new(&App, b"app").ok().unwrap();
    let _l: Linked<App> = Linked { ns: d.namespace().to_vec(), url: b"/app.css".to_vec(), names: Vec::new(), found: cascabel_css::ClassSet::new(), marker: core::marker::PhantomData };
}
