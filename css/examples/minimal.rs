// The USAGE.md example: an ordinary `.css` file (app.css, next to this file) served through
// assets/, the classes the app uses from it declared in Rattle and checked against its bytes,
// and server HTML made from the class handles. Built and run by tools/agent/check css (which
// checks the output lines in crates.txt).
use cascabel_assets_shell::{AssetBundle, AssetSource};
use cascabel_core::{Attrs, Html, Tag};
use cascabel_css::{Class, Classes, Declaration, Linked};
use cascabel_css_html::{stylesheet_link, with_classes};

/// The file, byte for byte. In an app the bytes come from the asset directory
/// (`AssetBundle::from_dir`); the same bytes must go to `finalize`.
const APP_CSS: &str = include_str!("app.css");

/// The marker of the card classes. Its field is private, so only this module can declare
/// them.
pub struct CardStyles(());

/// The handles markup may use. They come from the finalized stylesheet only.
pub struct Card {
    root: Class<CardStyles>,
    title: Class<CardStyles>,
    selected: Class<CardStyles>,
}

fn main() {
    // Start-up: the asset bundle, then the declaration checked against the served bytes.
    let assets = AssetBundle::from_entries("/assets", &[AssetSource::new("/app.css", APP_CSS.as_bytes())])
        .ok()
        .unwrap();
    let mut decl = Declaration::new(&CardStyles(()), b"card").ok().unwrap();
    for name in [&b"root"[..], b"title", b"selected"] {
        decl.declare(name).ok().unwrap();
    }
    let sheet: Linked<CardStyles> = match decl.finalize(assets.manifest(), b"/app.css", APP_CSS.as_bytes()) {
        Ok(s) => s,
        Err(r) => {
            for m in r.missing() {
                println!("missing class: {}", String::from_utf8_lossy(m));
            }
            panic!("app.css refused: {}", r.error().code());
        }
    };
    let card = Card {
        root: sheet.class(b"root").ok().unwrap(),
        title: sheet.class(b"title").ok().unwrap(),
        selected: sheet.class(b"selected").ok().unwrap(),
    };
    for n in sheet.unused() {
        println!("unused={}", String::from_utf8_lossy(&n));
    }

    // One page: the link to the fingerprinted file, and class attributes from handles only.
    let selected = true;
    let attr = Classes::of(&card.root).with_if(&card.selected, selected).attr().ok().unwrap();
    let title_attr = Classes::of(&card.title).attr().ok().unwrap();
    let mut page = stylesheet_link(&sheet).unwrap();
    page.push(Html::element(
        Tag::Div,
        with_classes(Attrs::new(), &attr),
        Html::element(Tag::H2, with_classes(Attrs::new(), &title_attr), Html::text(b"Invoices")),
    ));
    println!("url={}", String::from_utf8_lossy(sheet.url()));
    println!("html={}", String::from_utf8_lossy(page.as_bytes()));
}
