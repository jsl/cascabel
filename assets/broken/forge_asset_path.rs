// Must NOT compile: `AssetPath` has private fields (`bytes`) and a ghost invariant;
// callers cannot forge an unvalidated path containing `..` or `?`.
// expect: `AssetPath` has no visible field `bytes`
// errors: 1
use cascabel_assets::AssetPath;

fn main() {
    let _forged = AssetPath { bytes: b"/assets/../etc/passwd?x=1".to_vec() };
}
