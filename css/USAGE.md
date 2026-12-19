# cascabel_css: usage for agents

Typed class linkage for **ordinary `.css` files**. You write the stylesheet by hand; assets/
serves it byte for byte under its fingerprinted name; in Rattle you declare which of its
classes you use, under a namespace. Start-up checks the declaration against the file's bytes
and gives you class handles; markup takes handles only. This library never writes, rewrites or
emits CSS.

Crates:
- `cascabel_css` (plain Rattle, proved): `Declaration`, `Linked`, `Class`, `Classes`,
  `ClassAttr`, `Refusal`, `CssError`, `ClassSet`, `scan_classes`, `selector_list_ok`,
  `resource_policy`, `is_local_target`, `is_namespace`, `is_name`, `class_name`.
- `cascabel_css_html` (plain Rattle, proved): `with_classes(Attrs, &ClassAttr) -> Attrs`,
  `stylesheet_link(&Linked<S>) -> Option<Html>`.

## The steps

1. Put the `.css` file in the asset bundle (`AssetBundle::from_dir` or `from_entries`). Class
   names in the file are `NAMESPACE_NAME`: namespace `[a-z][a-z0-9]*` (at most 24 bytes, no
   `_` or `-`), name `[a-z][a-z0-9-]*` (at most 48 bytes, no `_`).
2. `Declaration::new(&Marker, b"ns")`, then `declare(b"name")` for each class you use.
   `Marker` is your own type; give it a private field so only your module can declare.
3. `decl.finalize(bundle.manifest(), b"/app.css", css_bytes)` consumes the declaration.
   `css_bytes` must be the bytes you put in the bundle (their SHA-256 is checked against the
   fingerprinted path). Then the file must pass the linked-stylesheet resource policy (below).
   Refusals (`Refusal::error()`): `unknown_asset`, `not_css`, `bytes_mismatch`,
   `import_refused`, `off_origin_resource`, `unsupported_syntax`, `css_too_large`,
   `missing_classes` (then `Refusal::missing()` lists every declared class the file does not
   hold, as `ns_name`). Treat a refusal as a start-up failure.
4. `linked.class(b"name")` gives a `Class<Marker>` (`unknown_class` for a name you did not
   declare). Do this at start-up and keep the handles.
5. Per request: `Classes::of(&a).with(&b).with_if(&c, cond).attr()?` gives a `ClassAttr`
   (`class_list_full` past 32 classes; nothing is truncated); `ClassAttr::new().with(&x)?
   .with(&y)?` joins classes of several stylesheets. Put it on an element with
   `with_classes(attrs, &attr)`, and put `stylesheet_link(&linked)` in the head.
6. `linked.unused()` lists classes the file holds that you did not declare (a report, not an
   error).

What counts as "the file holds `.x`": a class selector in a style rule at the top level or
inside `@media` / simple `@layer` blocks, whose selector list is in the conservative subset of
`css/src/selector.rt` (no quoted attribute values, no `:has`, no nesting `&`, known
pseudo-classes only), outside comments, `:not(...)`, `:is(...)` and `[...]`. Anything else is
"not found", so `finalize` refuses rather than assumes. See the contract at the top of
`css/src/scan.rt`.

### The resource policy (stylesheets linked through this helper only)

`finalize` refuses, before any `Linked` or handle exists, a stylesheet that would make the
browser load another stylesheet or a resource from another origin. This applies only to a
`.css` file you link through `finalize`; assets/ serves any other `.css` file unchanged and
unchecked. The full contract is at the top of `css/src/policy.rt`; in short:

- `@import`, in any letter case, anywhere outside comments and strings: `import_refused`.
- `url(...)`, and every string inside `image-set(`, `src(`, `image(`, `cross-fade(` (and
  their `-webkit-`/`-moz-` forms), is a target. Accepted targets: 1 to 2048 bytes of
  `[A-Za-z0-9-._~/%?=&#+,@]`, not starting with `//`; so `img/a.png`, `../a.png`,
  `/assets/a.png`, `a.png?v=2`, `#filter`. A `:` anywhere (`http:`, `data:`) or a leading
  `//`: `off_origin_resource`. Anything else in a target (empty, `\`, white space):
  `unsupported_syntax`.
- Comments and other strings are inert: `content: "url(http://x)"` and
  `/* @import ... */` are fine.
- Refused as `unsupported_syntax`, because the check does not classify them: `@namespace`;
  escapes in an at-keyword or a function name (`@\69mport`, `u\72l(`); `var(`, `attr(`,
  gradients or any other function inside a resource function (only `url(` and `type(` may
  appear there); `expression(`; unterminated comments, strings or `url(`; a newline in a
  string; a UTF-16 byte-order mark. Escapes elsewhere (`.sm\:wide`) are fine.

Use relative or root-relative paths for fonts and images, and put them in the asset bundle.

## A complete example

This is `examples/minimal.rs`, with the stylesheet `examples/app.css`; `tools/agent/check css`
builds and runs it and checks its output lines (`crates.txt`).

```css
/* An ordinary stylesheet, written by hand. cascabel_css never rewrites it: assets/ serves
   these bytes under their fingerprinted name. Classes the app uses from Rattle are declared
   in minimal.rs under the namespace `card`. */

.card_root {
  display: flex;
  gap: 1rem;
  padding: 1rem;
  border: 1px solid #2255aa;
}

.card_root:hover { border-color: #000; }

.card_title { font-weight: bold; margin: 0; }

.card_selected { background: rgb(0, 128, 0); }

@media (max-width: 480px) {
  .card_root { display: block; }
}

/* Not used from Rattle: reported by `unused()`, not refused. */
.card_legacy { color: gray; }
```

```rust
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
```

Output (the 16 hex digits are the first 8 bytes of SHA-256 of `app.css`):

```
unused=card_legacy
url=/assets/app-<16-hex>.css
html=<link rel="stylesheet" href="/assets/app-<16-hex>.css"><div class="card_root card_selected"><h2 class="card_title">Invoices</h2></div>
```

## Must not compile

`broken/`: a string as a class (`string_as_class.rs`), a forged handle (`forge_class.rs`), a
forged finalized stylesheet (`forge_linked.rs`), a class of another stylesheet
(`class_of_other_sheet.rs`), a handle from an unfinalized declaration
(`class_before_finalize.rs`), and declaring after finalization (`declare_after_finalize.rs`).
