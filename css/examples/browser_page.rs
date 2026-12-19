//! The page for css/tests/browser_check.sh (Rust dialect; built as `css_browser_page`): the
//! USAGE example's stylesheet (examples/app.css) put in an `AssetBundle`, finalized, and a page
//! whose class attributes come from handles. `css_browser_page DIR` writes DIR/index.html and
//! the stylesheet exactly as `AssetBundle::serve` answers its fingerprinted URL, so a browser
//! can load both from a static server. Without DIR it only builds the page and prints it.
//! It also serves an ordinary, unlinked `.css` asset that the resource policy would refuse
//! (`@import`, an off-origin URL): assets/ serves it byte for byte; only `finalize` refuses it.

use cascabel::{Method, Request};
use cascabel_assets_shell::{AssetBundle, AssetSource};
use cascabel_core::{Attrs, Html, Tag};
use cascabel_css::{Classes, Declaration};

/// An ordinary stylesheet served through assets/ without this helper: not checked.
const LEGACY_CSS: &[u8] = b"@import url(http://evil.example/a.css);\n.legacy { background: url(//evil.example/b.png); }\n";

struct Legacy;
use cascabel_css_html::{stylesheet_link, with_classes};

const APP_CSS: &str = include_str!("app.css");

struct CardStyles;

fn main() {
    let assets = AssetBundle::from_entries(
        "/assets",
        &[AssetSource::new("/app.css", APP_CSS.as_bytes()), AssetSource::new("/legacy.css", LEGACY_CSS)],
    )
        .ok()
        .unwrap();
    let mut decl = Declaration::new(&CardStyles, b"card").ok().unwrap();
    for name in [&b"root"[..], b"title", b"selected"] {
        decl.declare(name).ok().unwrap();
    }
    let sheet = decl.finalize(assets.manifest(), b"/app.css", APP_CSS.as_bytes()).ok().unwrap();
    let root = sheet.class(b"root").ok().unwrap();
    let title = sheet.class(b"title").ok().unwrap();
    let selected = sheet.class(b"selected").ok().unwrap();

    let on = Classes::of(&root).with(&selected).attr().ok().unwrap();
    let off = Classes::of(&root).with_if(&selected, false).attr().ok().unwrap();
    let t = Classes::of(&title).attr().ok().unwrap();
    let mut page = Html::doctype();
    page.push(stylesheet_link(&sheet).unwrap());
    page.push(Html::element(Tag::Div, with_classes(Attrs::new().set(cascabel_core::AttrName::Id, b"on"), &on),
        Html::element(Tag::H2, with_classes(Attrs::new().set(cascabel_core::AttrName::Id, b"title"), &t), Html::text(b"Invoices"))));
    page.push(Html::element(Tag::Div, with_classes(Attrs::new().set(cascabel_core::AttrName::Id, b"off"), &off), Html::text(b"off")));

    let url = String::from_utf8_lossy(sheet.url()).to_string();
    let served = assets.serve(&Request::new(Method::Get, &url)).unwrap();
    println!("url={} status={} bytes={}", url, served.status, served.body.len());
    println!("html={}", String::from_utf8_lossy(page.as_bytes()));

    // The unlinked asset: served unchanged; linking it through finalize is refused.
    let legacy_href = assets.href("/legacy.css").unwrap();
    let legacy_url = String::from_utf8_lossy(legacy_href.as_bytes()).to_string();
    let legacy = assets.serve(&Request::new(Method::Get, &legacy_url)).unwrap();
    let refused = Declaration::new(&Legacy, b"legacy").ok().unwrap().finalize(assets.manifest(), b"/legacy.css", LEGACY_CSS);
    let code = match refused {
        Ok(_) => "linked",
        Err(r) => r.error().code(),
    };
    println!("unlinked status={} unchanged={} finalize={}", legacy.status, legacy.body.as_slice() == LEGACY_CSS, code);
    if legacy.status != 200 || legacy.body.as_slice() != LEGACY_CSS || code != "import_refused" {
        std::process::exit(1);
    }
    if let Some(dir) = std::env::args().nth(1) {
        let path = format!("{}{}", dir, url);
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, &served.body).unwrap();
        std::fs::write(format!("{}/index.html", dir), page.as_bytes()).unwrap();
    }
}
