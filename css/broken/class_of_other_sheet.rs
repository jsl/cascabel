// Must NOT compile: a class handle carries its stylesheet's marker type, so a class of the
// theme stylesheet cannot go into the card stylesheet's `Classes`.
// expect: expected `&Class<Card>`, found `&Class<Theme>`
// deps: core std cascabel_crypto cascabel_assets cascabel_css
use cascabel_assets::AssetManifest;
use cascabel_css::{Classes, Declaration};

struct Card;
struct Theme;

fn main() {
    let m = AssetManifest::new(b"/assets").ok().unwrap();
    let mut theme = Declaration::new(&Theme, b"theme").ok().unwrap();
    theme.declare(b"muted").ok().unwrap();
    let linked = theme.finalize(&m, b"/theme.css", b".theme_muted{}").ok().unwrap();
    let muted = linked.class(b"muted").ok().unwrap();
    let _c: Classes<Card> = Classes::new().with(&muted);
}
