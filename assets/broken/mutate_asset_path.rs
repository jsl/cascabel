// Must NOT compile: `AssetPath` fields are private, so a validated path cannot be
// mutated to smuggle `?` or `..` after parsing.
// expect: `AssetPath` has no visible field `bytes`
// errors: 1
use cascabel_assets::AssetPath;

fn main() {
    let mut p = AssetPath::parse(b"/app.css").ok().unwrap();
    p.bytes.extend_from_slice(b"?evil=1");
}
