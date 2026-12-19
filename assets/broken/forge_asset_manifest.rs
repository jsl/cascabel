// Must NOT compile: `AssetManifest` has private fields (`prefix`, `entries`) and a ghost
// invariant; callers cannot forge a manifest with an invalid prefix or unchecked entries.
// expect: `AssetManifest` has no visible field `prefix`
// errors: 1
use cascabel_assets::AssetManifest;

fn main() {
    let _forged = AssetManifest { prefix: b"bad".to_vec(), entries: Vec::new() };
}
