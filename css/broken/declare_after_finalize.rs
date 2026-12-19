// Must NOT compile: the regression for the old design's defect. `finalize` consumes the
// declaration, so a class cannot be declared after finalization and then rendered with the
// earlier finalized stylesheet although the checked file lacks it.
// expect: this value may have been moved
// expect: the move is at
// deps: core std cascabel_crypto cascabel_assets cascabel_css
use cascabel_assets::AssetManifest;
use cascabel_css::Declaration;

struct App;

fn main() {
    let m = AssetManifest::new(b"/assets").ok().unwrap();
    let mut decl = Declaration::new(&App, b"app").ok().unwrap();
    decl.declare(b"early").ok().unwrap();
    let linked = decl.finalize(&m, b"/app.css", b".app_early{}").ok().unwrap();
    decl.declare(b"late").ok().unwrap();
    let _late = linked.class(b"late");
}
