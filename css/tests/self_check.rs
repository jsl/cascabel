//! Self-check of cascabel_css (Rust dialect; built as `css_check`). What the proofs cover is in
//! ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks: names and
//! namespaces, the scanner against a corpus and a fuzz (every found name must occur in the
//! input as `.NAME` followed by a non-identifier byte), finalization and each refusal, the
//! resource policy through `finalize` with real asset bytes (allowed local resources,
//! refused imports and off-origin targets, inert comments and strings, bypass attempts), the
//! regression for the finalization defect, and the class-list overflow boundary.

use cascabel_assets::AssetManifest;
use cascabel_crypto::sha256;
use cascabel_css::{
    ascii_lower, is_found_name, is_local_target, is_name, is_namespace, is_resource_function, resource_policy,
    scan_classes, ClassAttr, Classes, CssError, Declaration, Linked, MAX_ATTR_CLASSES, MAX_CLASSES, MAX_CSS_BYTES,
    MAX_DEPTH, MAX_FOUND, MAX_FOUND_NAME_BYTES, MAX_TARGET_BYTES,
};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

struct App;
struct Other;

/// A manifest under `/assets` holding `css` at `/app.css` (and a JavaScript file).
fn manifest_for(css: &[u8]) -> AssetManifest {
    let mut m = AssetManifest::new(b"/assets").ok().unwrap();
    m.register(b"/app.css", &sha256(css), css.len() as u64, false, 0).ok().unwrap();
    m.register(b"/app.js", &sha256(b"x"), 1, false, 0).ok().unwrap();
    m
}

fn found(css: &[u8]) -> Option<Vec<String>> {
    match scan_classes(css) {
        Ok(set) => Some(set.names().iter().map(|n| s(n)).collect()),
        Err(_) => None,
    }
}

fn declared(names: &[&str]) -> Declaration<App> {
    let mut d = Declaration::new(&App, b"app").ok().unwrap();
    for n in names {
        d.declare(n.as_bytes()).ok().unwrap();
    }
    d
}

fn link(names: &[&str], css: &[u8]) -> Result<Linked<App>, (CssError, Vec<String>)> {
    let m = manifest_for(css);
    declared(names)
        .finalize(&m, b"/app.css", css)
        .map_err(|r| (r.error(), r.missing().iter().map(|n| s(n)).collect()))
}

fn err_code<T>(r: Result<T, CssError>) -> String {
    match r {
        Ok(_) => "ok".to_string(),
        Err(e) => e.code().to_string(),
    }
}

// ---- Names ------------------------------------------------------------------------------

fn name_checks(c: &mut Checks) {
    for ns in ["a", "app", "card2", "abcdefghijklmnopqrstuvwx"] {
        c.check(is_namespace(ns.as_bytes()), &format!("namespace {} accepted", ns));
    }
    for ns in ["", "App", "2a", "a_b", "a-b", "abcdefghijklmnopqrstuvwxy", "a b", "é"] {
        c.check(!is_namespace(ns.as_bytes()), &format!("namespace {:?} refused", ns));
    }
    let long_ok = "a".repeat(48);
    let long_bad = "a".repeat(49);
    for n in ["a", "button", "nav-item", "x1", long_ok.as_str()] {
        c.check(is_name(n.as_bytes()), &format!("name {} accepted", n));
    }
    for n in ["", "-a", "1a", "a_b", "A", "a.b", "a:b", long_bad.as_str()] {
        c.check(!is_name(n.as_bytes()), &format!("name {:?} refused", n));
    }
    c.check(err_code(Declaration::new(&App, b"Bad").map(|_| ())) == "invalid_name", "bad namespace refused");
    let mut d = declared(&["button"]);
    c.check(err_code(d.declare(b"button")) == "duplicate_class", "duplicate class refused");
    c.check(err_code(d.declare(b"bad_name")) == "invalid_name", "underscore in a name refused");
    let mut d = Declaration::new(&App, b"app").ok().unwrap();
    let mut ok = true;
    for i in 0..MAX_CLASSES {
        ok &= d.declare(format!("c{}", i).as_bytes()).is_ok();
    }
    c.check(ok, "256 classes declared");
    c.check(err_code(d.declare(b"one-more")) == "too_many_classes", "class 257 refused (too_many_classes)");
    // Injectivity, by example: `a` + `b_c` and `a_b` + `c` would collide, but `a_b` is no namespace.
    c.check(!is_namespace(b"a_b"), "a namespace cannot hold the separator");
    let codes = [
        CssError::InvalidName, CssError::DuplicateClass, CssError::TooManyClasses, CssError::UnknownAsset,
        CssError::NotCss, CssError::BytesMismatch, CssError::CssTooLarge, CssError::MissingClasses,
        CssError::UnknownClass, CssError::ClassListFull, CssError::ImportRefused, CssError::OffOriginResource,
        CssError::UnsupportedSyntax,
    ];
    let mut seen: Vec<&str> = Vec::new();
    for e in codes {
        c.check(!seen.contains(&e.code()), &format!("error code {} distinct", e.code()));
        seen.push(e.code());
    }
}

// ---- The scanner ------------------------------------------------------------------------

fn corpus() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        (".a_x{}", vec!["a_x"]),
        (".a_x, .a_y { color: red }", vec!["a_x", "a_y"]),
        (".a_x:hover::before{}", vec!["a_x"]),
        ("div.a_x > p.a_y + .a_z ~ .a_w {}", vec!["a_x", "a_y", "a_z", "a_w"]),
        (".a_x.a_y{}", vec!["a_x", "a_y"]),
        ("#id.a_x{}", vec!["a_x"]),
        ("/* .a_c */ .a_x{}", vec!["a_x"]),
        ("/* .a_c *//*/ .a_d */.a_x{}", vec!["a_x"]),
        ("/* unterminated .a_x{}", vec![]),
        (".a_x/* c */{}", vec!["a_x"]),
        ("[title=\".a_s\"] .a_x {}", vec![]),
        ("[data-x=a.b] .a_x {}", vec![]),
        ("[data-x=ab] .a_x {}", vec!["a_x"]),
        (":not(.a_n) .a_x {}", vec!["a_x"]),
        (":is(.a_i) {}", vec![]),
        (":where(.a_i), :has(.a_j) {}", vec![]),
        (".a_x { background: url(img/a_logo.png); width: 1.5em }", vec!["a_x"]),
        (".a_x { .a_nested { color: red } }", vec!["a_x"]),
        (".a_x { & .a_nested { color: red } }", vec!["a_x"]),
        ("@media (min-width: 40.5em) { .a_m { } }", vec!["a_m"]),
        ("@media screen { .a_x {} } .a_y {}", vec!["a_x", "a_y"]),
        ("@supports (display:grid) { @media print { .a_d {} } }", vec![]),
        ("@media print { @media (min-width: 1px) { .a_d {} } }", vec!["a_d"]),
        ("@layer base { .a_l {} }", vec!["a_l"]),
        ("@layer a.b; .a_x{}", vec!["a_x"]),
        ("@container card (min-width: 400px) { .a_c {} }", vec![]),
        ("@layer a b { .a_x{} }", vec![]),
        ("@layer a, b { .a_x{} }", vec![]),
        ("@layer { .a_x{} }", vec!["a_x"]),
        ("@font-face { font-family: x; src: url(a.woff) } .a_x{}", vec!["a_x"]),
        ("@keyframes spin { from { } 50.5% { } } .a_x{}", vec!["a_x"]),
        ("@scope (.a_s) { .a_t {} }", vec![]),
        ("@page :first { .a_p {} }", vec![]),
        ("@MEDIA screen { .a_u {} }", vec![]),
        ("@med\\ia screen { .a_u {} }", vec![]),
        ("@charset \"utf-8\"; .a_x{}", vec!["a_x"]),
        (".A_x{}", vec![]),
        (".a_X{}", vec![]),
        (".a\\:b{}", vec![]),
        (".a\\31 b{}", vec![]),
        ("\\.a_x{}", vec![]),
        (".a_x;.a_y{}", vec![]),
        (".a_x;.a_y{} .a_z{}", vec!["a_z"]),
        (".a_x", vec![]),
        (".a_x }", vec![]),
        ("} .a_x{}", vec![]),
        ("} .a_x{} .a_y{}", vec!["a_y"]),
        ("@media screen { .a_x {} } } .a_y {} .a_z{}", vec!["a_x", "a_z"]),
        ("[ ( ] ) .a_x {}", vec![]),
        (".a_x{ x: ( } .a_y{} ) } .a_z{}", vec!["a_x", "a_z"]),
        ("@media screen } .a_x {} .a_y{}", vec!["a_y"]),
        ("@media (x: \"}\") { .a_x{} }", vec!["a_x"]),
        ("@media ({) { .a_x{} }", vec![]),
        (".-a{} ._b{} .1a{} .{}", vec![]),
        (".a_\u{e9}{}", vec![]),
        ("'unterminated .a_x{}", vec![]),
        ("[x=\"str\\\".a_q\"] .a_x{}", vec![]),
        ("a[x='}'] .a_x{}", vec![]),
        (".a_x{content:'}'} .a_y{}", vec!["a_x", "a_y"]),
        (".a_x{content:\"\\\"}\"} .a_y{}", vec!["a_x", "a_y"]),
        (".a_x{}.a_x{} .a_x,.a_x{}", vec!["a_x"]),
        (".a_x(.a_y){}", vec![]),
        (".a_x[ {}", vec![]),
        (".a_x( {} .a_y{}", vec![]),
        ("<!-- .a_x{} -->", vec![]),
        (".a_x @media screen { .a_y {} }", vec![]),
        (".a_x:hovr{}", vec![]),
        (".a_x:not(.b) {}", vec!["a_x"]),
        (".a_x:not(.b > .c) {}", vec![]),
        ("li:nth-child(2n+1).a_x, li:nth-of-type(odd) .a_y{}", vec!["a_x", "a_y"]),
        ("li:nth-child(2n + 1).a_x{}", vec![]),
        ("[type=checkbox].a_x, [ data-k |= en ] .a_y{}", vec!["a_x", "a_y"]),
        (".a_x,{}", vec![]),
        (",.a_x{}", vec![]),
        (".a_x > > .a_y{}", vec![]),
        (".a_x::before, .a_y:first-line, .a_z::marker{}", vec!["a_x", "a_y", "a_z"]),
        (".a_x::bogus{}", vec![]),
        ("&.a_x{}", vec![]),
        (".a_x|b{}", vec![]),
        (".a_x:has(.b){}", vec![]),
        ("*.a_x, DIV.a_y, -x.a_z{}", vec!["a_x", "a_y", "a_z"]),
        (".a_x:is(:bogus, .b) {}", vec!["a_x"]),
        (".a_x:lang(en):dir(rtl) {}", vec!["a_x"]),
        ("#1x.a_x{}", vec![]),
        ("", vec![]),
        (".a_x{}\n.a_y\n{\n}\n", vec!["a_x", "a_y"]),
        (".a_x\t,\n.a_y{}", vec!["a_x", "a_y"]),
    ]
}

fn scanner_checks(c: &mut Checks) {
    for (css, want) in corpus() {
        let want: Vec<String> = want.iter().map(|w| w.to_string()).collect();
        let got = found(css.as_bytes());
        c.check(got.as_ref() == Some(&want), &format!("scan {:?}: want {:?}, got {:?}", css, want, got));
    }
    // Name length boundary.
    let at = format!("a{}", "b".repeat(MAX_FOUND_NAME_BYTES - 1));
    let over = format!("a{}", "b".repeat(MAX_FOUND_NAME_BYTES));
    c.check(found(format!(".{}{{}}", at).as_bytes()) == Some(vec![at.clone()]), "128-byte class found");
    c.check(found(format!(".{}{{}}", over).as_bytes()) == Some(vec![]), "129-byte class not found");
    c.check(is_found_name(at.as_bytes()) && !is_found_name(over.as_bytes()), "is_found_name length boundary");
    // Nesting boundary: 63 @media blocks plus the rule's block is 64 deep, accepted; 65 refused.
    let nest = |n: usize| format!("{}.a_x{{}}{}", "@media all{".repeat(n), "}".repeat(n));
    c.check(found(nest(MAX_DEPTH - 1).as_bytes()) == Some(vec!["a_x".to_string()]), "64-deep nesting followed");
    c.check(err_code(scan_classes(nest(MAX_DEPTH).as_bytes()).map(|_| ())) == "css_too_large", "65-deep nesting refused");
    let parens = |n: usize| format!(".a_x:is{}{}{{}}", "(".repeat(n), ")".repeat(n));
    c.check(found(parens(MAX_DEPTH).as_bytes()) == Some(vec!["a_x".to_string()]), "64 parentheses accepted");
    c.check(err_code(scan_classes(parens(MAX_DEPTH + 1).as_bytes()).map(|_| ())) == "css_too_large", "65 parentheses refused");
    // Size boundary.
    let mut big = vec![b' '; MAX_CSS_BYTES];
    c.check(scan_classes(&big).is_ok(), "a 2 MiB file is scanned");
    big.push(b' ');
    c.check(err_code(scan_classes(&big).map(|_| ())) == "css_too_large", "2 MiB + 1 byte refused");
    // Distinct-name boundary.
    let many = |n: usize| (0..n).map(|i| format!(".c{}{{}}", i)).collect::<String>();
    c.check(scan_classes(many(MAX_FOUND).as_bytes()).map(|s| s.len()).ok() == Some(MAX_FOUND), "4096 names found");
    c.check(err_code(scan_classes(many(MAX_FOUND + 1).as_bytes()).map(|_| ())) == "css_too_large", "4097 names refused");
    // The same name many times counts once.
    c.check(scan_classes(".a{}".repeat(MAX_FOUND + 10).as_bytes()).map(|s| s.len()).ok() == Some(1), "repeats counted once");
}

/// A tiny deterministic generator (xorshift).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn ident_like(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b >= 128
}

/// Whether `.NAME` occurs in `css` followed by a byte that cannot continue the identifier.
fn occurs_as_class(css: &[u8], name: &[u8]) -> bool {
    let mut pat = vec![b'.'];
    pat.extend_from_slice(name);
    (0..css.len()).any(|i| {
        css[i..].starts_with(&pat) && css.get(i + pat.len()).map_or(true, |&b| !ident_like(b) && b != b'\\')
    })
}

fn fuzz_checks(c: &mut Checks) {
    let alphabet: &[u8] = b"..{{}};;  ,:()[]\"'\\/*@abcxyz_-019ABmedia\n\xc3";
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut runs = 0u64;
    let mut sound = true;
    let mut valid = true;
    let mut names = 0u64;
    for _ in 0..20000 {
        let len = (rng.next() % 64) as usize;
        let css: Vec<u8> = (0..len).map(|_| alphabet[(rng.next() % alphabet.len() as u64) as usize]).collect();
        runs += 1;
        if let Ok(set) = scan_classes(&css) {
            for n in set.names() {
                names += 1;
                if !is_found_name(n) {
                    valid = false;
                    println!("FAIL fuzz: invalid name {:?} from {:?}", s(n), s(&css));
                }
                if !occurs_as_class(&css, n) {
                    sound = false;
                    println!("FAIL fuzz: {:?} not in {:?} as a class", s(n), s(&css));
                }
            }
        }
    }
    c.check(runs == 20000, "fuzz ran 20000 inputs");
    c.check(names > 20, &format!("fuzz found names ({})", names));
    c.check(valid, "fuzz: every found name is a valid found name");
    c.check(sound, "fuzz: every found name occurs as `.NAME` followed by a non-identifier byte");
}

// ---- Finalization -----------------------------------------------------------------------

const CSS: &[u8] = b"/* app */\n.app_button { color: red }\n.app_active { font-weight: bold }\n\
@media print { .app_card { border: 0 } }\n.app_legacy, .other_thing { }\n:not(.app_negated) p {}\n";

fn finalize_checks(c: &mut Checks) {
    let linked = link(&["button", "active", "card"], CSS).ok().unwrap();
    c.check(linked.url().starts_with(b"/assets/app-") && linked.url().ends_with(b".css"), "url is fingerprinted");
    c.check(linked.url().len() == "/assets/app-".len() + 16 + 4, "url carries 16 hex digits");
    c.check(linked.classes().len() == 3, "three classes linked");
    let unused: Vec<String> = linked.unused().iter().map(|n| s(n)).collect();
    c.check(unused == vec!["app_legacy", "other_thing"], &format!("unused reported: {:?}", unused));
    c.check(s(linked.namespace()) == "app", "namespace kept");
    let button = linked.class(b"button");
    c.check(button.as_ref().map(|b| s(b.name())).ok() == Some("app_button".to_string()), "class handle issued");
    c.check(err_code(linked.class(b"Button").map(|_| ())) == "invalid_name", "invalid name refused by class()");

    // Missing classes: every one listed, in declaration order.
    match link(&["ghost", "button", "negated", "phantom"], CSS) {
        Err((e, missing)) => {
            c.check(e == CssError::MissingClasses, "missing classes refused");
            c.check(missing == vec!["app_ghost", "app_negated", "app_phantom"], &format!("missing listed: {:?}", missing));
        }
        Ok(_) => c.check(false, "missing classes refused"),
    }
    // A class present only where the scanner does not look is missing, never assumed.
    for (css, why) in [
        (&b"/* .app_x{} */"[..], "comment"),
        (b":is(.app_x) {}", ":is()"),
        (b".app_y { .app_x {} }", "nested rule"),
        (b".app_x", "no block"),
        (b"@scope (.app_x) { }", "@scope prelude"),
    ] {
        let r = link(&["x"], css);
        c.check(matches!(r, Err((CssError::MissingClasses, _))), &format!("class only in {} is missing", why));
    }

    // The asset must be the bytes the manifest fingerprinted, a CSS entry, and known.
    let m = manifest_for(CSS);
    let r = declared(&["button"]).finalize(&m, b"/app.css", b".app_button{} /* edited */");
    c.check(r.err().map(|e| e.error()) == Some(CssError::BytesMismatch), "edited bytes refused (bytes_mismatch)");
    let r = declared(&["button"]).finalize(&m, b"/missing.css", CSS);
    c.check(r.err().map(|e| e.error()) == Some(CssError::UnknownAsset), "unknown asset refused");
    let r = declared(&["button"]).finalize(&m, b"/app.js", b"x");
    c.check(r.err().map(|e| e.error()) == Some(CssError::NotCss), "a non-CSS entry refused (not_css)");
    let mut big = b".app_button{}".to_vec();
    big.resize(MAX_CSS_BYTES + 1, b' ');
    let r = declared(&["button"]).finalize(&manifest_for(&big), b"/app.css", &big);
    c.check(r.err().map(|e| e.error()) == Some(CssError::CssTooLarge), "an oversized file refused");
    // An empty declaration links (nothing to check) and issues no class.
    let empty = link(&[], CSS).ok().unwrap();
    c.check(err_code(empty.class(b"button").map(|_| ())) == "unknown_class", "empty declaration issues nothing");
}

// ---- The resource policy, through finalize ----------------------------------------------

/// A real stylesheet with local resources only (fonts, images, image-set, fragments, query
/// strings), inert comments and strings that mention off-origin URLs and `@import`.
const RESOURCES_CSS_TEXT: &str = include_str!("fixtures/resources.css");

/// The code `finalize` gives `css` (registered in the manifest under `/app.css`), declaring
/// nothing: `ok` when it links.
fn finalize_code(css: &[u8]) -> String {
    match link(&[], css) {
        Ok(_) => "ok".to_string(),
        Err((e, _)) => e.code().to_string(),
    }
}

fn policy_code(css: &[u8]) -> String {
    match resource_policy(css) {
        Ok(_) => "ok".to_string(),
        Err(e) => e.code().to_string(),
    }
}

/// The policy corpus: (input, the code `finalize` must give). `ok` links.
fn policy_corpus() -> Vec<(Vec<u8>, &'static str)> {
    let mut v: Vec<(Vec<u8>, &'static str)> = Vec::new();
    let mut add = |css: &[u8], code: &'static str| v.push((css.to_vec(), code));
    // Allowed local targets.
    for t in [
        &b"a.png"[..], b"img/a.png", b"./a.png", b"../../a.png", b"/assets/a.png", b"/", b"#blur", b"a.png?v=1&w=2",
        b"a%20b.png", b"a@2x.png", b"a.svg#m", b"~x/y_z-1.woff2", b"a,b+c=d",
    ] {
        let t = String::from_utf8_lossy(t).to_string();
        add(format!(".app_x{{background:url({})}}", t).as_bytes(), "ok");
        add(format!(".app_x{{background:url(\"{}\")}}", t).as_bytes(), "ok");
        add(format!(".app_x{{background:url(  '{}'  )}}", t).as_bytes(), "ok");
        add(format!(".app_x{{background:image-set(\"{}\" 1x)}}", t).as_bytes(), "ok");
    }
    add(b"@font-face{font-family:x;src:url(f.woff2) format(\"woff2\"),local(\"Arial\")} .app_x{}", "ok");
    add(b".app_x{background:-webkit-image-set(url(a.png) 1x,\"b.png\" type(\"image/png\") 2x)}", "ok");
    add(b".app_x{background:cross-fade(url(a.png),url(b.png),50%)}", "ok");
    add(b".app_x{background:src(\"a.png\")}", "ok");
    add(b".app_x{background:URL(a.png) Url(\"b.png\")}", "ok");
    // Inert comments and strings.
    add(b"/* @import url(http://evil.example/a.css); */ .app_x{}", "ok");
    add(b"/* url(http://evil.example/x.png) */ .app_x{background:url(a.png)}", "ok");
    add(b".app_x::before{content:\"@import url(http://evil.example/a.css)\"}", "ok");
    add(b".app_x::before{content:'url(//evil.example/x)'}", "ok");
    add(b"[title=\"url(http://evil.example)\"] .app_x{}", "ok");
    add(b".app_x{--site:\"https://evil.example/\";font-family:\"data:x\"}", "ok");
    add(b".app_x::before{content:\"a\\\"b\"}", "ok");
    add(b".app_x::before{content:\"a\\\nurl(http://evil.example)\"}", "ok");
    add(b".app_x::before{content:\"a\\\r\nb\"}", "ok");
    add(b"@charset \"utf-8\"; .app_x{}", "ok");
    add(b".app_sm\\:wide{} .app_\\31 x{}", "ok");
    add(b".app_x{width:calc(1px + 2px);color:rgb(0 0 0 / 50%)}", "ok");
    add(b"\xef\xbb\xbf.app_x{background:url(a.png)}", "ok");
    add(b"/* a */", "ok");
    add(b"", "ok");
    add(b".app_x{background:url(a.png)} } ) ]", "ok");
    add(b"@importx \"a.css\"; @-import 'a.css'; .app_x{}", "ok");
    add(b"\\@import \"a.css\";", "ok");
    add(b"foourl(http://evil.example) #x{}", "ok");
    // Imports, in any letter case, anywhere outside comments and strings.
    add(b"@import url(a.css); .app_x{}", "import_refused");
    add(b"@import \"b.css\"; .app_x{}", "import_refused");
    add(b"@IMPORT url(a.css);", "import_refused");
    add(b"@ImPoRt 'a.css';", "import_refused");
    add(b"@import url(http://evil.example/a.css);", "import_refused");
    add(b"@media screen { @import \"a.css\"; }", "import_refused");
    add(b".app_x{} @import", "import_refused");
    add(b"/* a */ @import \"a.css\"; /* b */", "import_refused");
    add(b".app_x::before{content:\"url(\"} @import \"a.css\";", "import_refused");
    add(b".app_x::before{content:\"\\\"\"} @import 'a.css';", "import_refused");
    add(b".app_x::before{content:\"\\\\\"} @import 'a.css';", "import_refused");
    add(b"\xef\xbb\xbf@import 'a.css';", "import_refused");
    // Escaped at-keywords: refused, never decoded past.
    add(b"@\\69mport \"a.css\";", "unsupported_syntax");
    add(b"@\\49MPORT \"a.css\";", "unsupported_syntax");
    add(b"@imp\\6frt \"a.css\";", "unsupported_syntax");
    add(b"@namespace svg url(http://www.w3.org/2000/svg);", "unsupported_syntax");
    add(b"@NAMESPACE \"x\";", "unsupported_syntax");
    // Off-origin targets.
    for t in [
        &b"http://evil.example/x.png"[..], b"HTTPS://evil.example/x", b"data:image/png;base64,AAAA", b"javascript:alert(1)",
        b"//evil.example/x.png", b"///evil.example/x", b"ftp:x", b"a:b", b"/a:b", b"blob:x",
    ] {
        let t = String::from_utf8_lossy(t).to_string();
        add(format!(".app_x{{background:url(\"{}\")}}", t).as_bytes(), "off_origin_resource");
        add(format!(".app_x{{background:image-set('{}' 1x)}}", t).as_bytes(), "off_origin_resource");
        add(format!(".app_x{{background:src(\"{}\")}}", t).as_bytes(), "off_origin_resource");
    }
    add(b".app_x{background:url(http://evil.example/x.png)}", "off_origin_resource");
    add(b".app_x{background:url(//evil.example/x.png)}", "off_origin_resource");
    add(b".app_x{background:URL(http://evil.example/x)}", "off_origin_resource");
    add(b".app_x{background:uRl(\"https://evil.example\")}", "off_origin_resource");
    add(b".app_x{background:-webkit-image-set(\"//evil.example/x\" 1x)}", "off_origin_resource");
    add(b".app_x{background:cross-fade(url(a.png),url(http://evil.example/b.png))}", "off_origin_resource");
    add(b".app_x{background:image-set(url(https://evil.example/a.png) 1x)}", "off_origin_resource");
    add(b"@font-face{font-family:x;src:url(https://evil.example/f.woff2)}", "off_origin_resource");
    add(b".app_x{background:url(/*x*/http://evil.example)}", "off_origin_resource");
    add(b"\xef\xbb\xbf.app_x{background:url(http://evil.example)}", "off_origin_resource");
    add(b"\xef\xbb\xbfurl(http://evil.example)", "off_origin_resource");
    add(b"#x{} .app_x{cursor:url(data:image/png,x),auto}", "off_origin_resource");
    // Escapes in function names, and other bypass attempts: refused, not decoded.
    add(b".app_x{background:u\\72l(http://evil.example/x)}", "unsupported_syntax");
    add(b".app_x{background:\\75 rl(http://evil.example/x)}", "unsupported_syntax");
    add(b".app_x{background:\\75\r\nrl(http://evil.example/x)}", "unsupported_syntax");
    add(b".app_x{background:\\000075rl(http://evil.example/x)}", "unsupported_syntax");
    add(b".app_x{background:ur\\l(a.png)}", "unsupported_syntax");
    add(b".app_x{background:image-s\\65t(\"a.png\" 1x)}", "unsupported_syntax");
    add(b".app_x{background:url(\\68ttp://evil.example)}", "unsupported_syntax");
    add(b".app_x{background:url(\"\\68ttp://evil.example\")}", "unsupported_syntax");
    add(b".app_x{background:url(/\\evil.example/x)}", "unsupported_syntax");
    add(b".app_x{background:url(\"/\t/evil.example/x\")}", "unsupported_syntax");
    add(b".app_x{background:url(/\t/evil.example/x)}", "unsupported_syntax");
    add(b".app_x{background:image-set(var(--u) 1x)}", "unsupported_syntax");
    add(b".app_x{background:src(attr(data-u))}", "unsupported_syntax");
    add(b".app_x{background:image-set(linear-gradient(red,blue) 1x)}", "unsupported_syntax");
    add(b".app_x{background:image-set((\"a.png\") 1x)}", "unsupported_syntax");
    add(b".app_x{background:image-set(type(var(--t)) 1x)}", "unsupported_syntax");
    add(b".app_x{width:expression(alert(1))}", "unsupported_syntax");
    add(b".app_x{background:url(a b)}", "unsupported_syntax");
    add(b".app_x{background:url(a\"b)}", "unsupported_syntax");
    add(b".app_x{background:url(a(b)}", "unsupported_syntax");
    add(b".app_x{background:url(\"a\" \"b\")}", "unsupported_syntax");
    add(b".app_x{background:url(\"a\" /* c */)}", "unsupported_syntax");
    add(b".app_x{background:url()}", "unsupported_syntax");
    add(b".app_x{background:url(\"\")}", "unsupported_syntax");
    add(b".app_x{background:url(\"a b\")}", "unsupported_syntax");
    add(b".app_x{background:url(\"a'b\")}", "unsupported_syntax");
    // Unterminated constructs and bad strings.
    add(b".app_x{background:url(img/a.png", "unsupported_syntax");
    add(b".app_x{background:url(\"img/a.png", "unsupported_syntax");
    add(b".app_x{background:url( ", "unsupported_syntax");
    add(b".app_x{} /* unterminated", "unsupported_syntax");
    add(b".app_x::before{content:\"unterminated", "unsupported_syntax");
    add(b".app_x{background:image-set(\"a.png\" 1x", "unsupported_syntax");
    add(b".app_x::before{content:\"a\n} .app_y{background:url(http://evil.example/x)}", "unsupported_syntax");
    add(b".app_x::before{content:'a\r'}", "unsupported_syntax");
    add(b".app_x\\", "unsupported_syntax");
    add(b".app_x\\\n{}", "unsupported_syntax");
    // Encodings other than UTF-8.
    add(b"\xfe\xff\x00.", "unsupported_syntax");
    add(b"\xff\xfe.\x00", "unsupported_syntax");
    // Targets past the length limit.
    let long_ok = format!(".app_x{{background:url({})}}", "a".repeat(MAX_TARGET_BYTES));
    let long_bad = format!(".app_x{{background:url({})}}", "a".repeat(MAX_TARGET_BYTES + 1));
    add(long_ok.as_bytes(), "ok");
    add(long_bad.as_bytes(), "unsupported_syntax");
    v
}

fn policy_checks(c: &mut Checks) {
    // The accepted target grammar, directly.
    for t in [&b"a.png"[..], b"/a", b"/", b"#f", b"a@2x.png", b"a/b/../c.png?x=1#y"] {
        c.check(is_local_target(t), &format!("target {:?} accepted", s(t)));
    }
    for t in [&b""[..], b"//a", b"///a", b"a:b", b"http://x", b"a b", b"a\\b", b"a\tb", b"a\"b", b"a(b", b"a;b", b"a'b"] {
        c.check(!is_local_target(t), &format!("target {:?} refused", s(t)));
    }
    c.check(is_local_target("a".repeat(MAX_TARGET_BYTES).as_bytes()), "2048-byte target accepted");
    c.check(!is_local_target("a".repeat(MAX_TARGET_BYTES + 1).as_bytes()), "2049-byte target refused");
    c.check(ascii_lower(b'U') == b'u' && ascii_lower(b'u') == b'u' && ascii_lower(b'@') == b'@' && ascii_lower(b'[') == b'[',
        "ASCII lower-casing");
    for n in [&b"src"[..], b"image", b"image-set", b"cross-fade", b"-webkit-image-set", b"-moz-image", b"-webkit-cross-fade"] {
        c.check(is_resource_function(n), &format!("{:?} is a resource function", s(n)));
    }
    for n in [&b"url"[..], b"imageset", b"type", b"var", b"format", b"local", b"rgb", b"xsrc"] {
        c.check(!is_resource_function(n), &format!("{:?} is not a resource function", s(n)));
    }

    // The corpus, through finalize with the bytes registered in the assets manifest.
    let corpus = policy_corpus();
    let mut ok = 0;
    for (css, want) in &corpus {
        let got = finalize_code(css);
        if *want == "ok" {
            ok += 1;
        }
        c.check(got == *want, &format!("finalize {:?}: want {}, got {}", s(css), want, got));
        // The policy alone gives the same verdict (the scan refuses nothing here).
        c.check(policy_code(css) == *want, &format!("policy {:?}: want {}", s(css), want));
    }
    c.check(ok > 40 && corpus.len() - ok > 80, &format!("policy corpus: {} accepted, {} refused", ok, corpus.len() - ok));

    // A refused file gets no Linked and so no handle, although it holds the declared class.
    match link(&["x"], b".app_x{} @import 'a.css';") {
        Err((e, missing)) => c.check(e == CssError::ImportRefused && missing.is_empty(), "import refused before the class check"),
        Ok(_) => c.check(false, "import refused before the class check"),
    }
    match link(&["x"], b".app_x{background:url(http://evil.example/x.png)}") {
        Err((e, _)) => c.check(e == CssError::OffOriginResource, "off-origin refused, no handle"),
        Ok(_) => c.check(false, "off-origin refused, no handle"),
    }
    // The order of the checks: a changed file is `bytes_mismatch`, even when it also imports.
    let m = manifest_for(b".app_x{}");
    let r = declared(&["x"]).finalize(&m, b"/app.css", b"@import 'a.css'; .app_x{}");
    c.check(r.err().map(|e| e.error()) == Some(CssError::BytesMismatch), "bytes are checked before the policy");
    // Nesting past MAX_DEPTH in the policy pass is css_too_large.
    let deep = format!(".app_x{{a:{}}}", "(".repeat(MAX_DEPTH + 1));
    c.check(finalize_code(deep.as_bytes()) == "css_too_large", "65 open parentheses refused (css_too_large)");
    let deep_ok = format!(".app_x{{a:{}{}}}", "(".repeat(MAX_DEPTH - 1), ")".repeat(MAX_DEPTH - 1));
    c.check(policy_code(deep_ok.as_bytes()) == "ok", "63 parentheses inside a block accepted");

    // The real fixture: allowed local resources pass and still give working handles.
    let names = ["hero", "logo", "retina", "tex", "icon", "filter", "query"];
    let m = {
        let mut m = cascabel_assets::AssetManifest::new(b"/assets").ok().unwrap();
        m.register(b"/res.css", &sha256(RESOURCES_CSS_TEXT.as_bytes()), RESOURCES_CSS_TEXT.as_bytes().len() as u64, false, 0).ok().unwrap();
        m
    };
    let mut d = Declaration::new(&App, b"res").ok().unwrap();
    for n in names {
        d.declare(n.as_bytes()).ok().unwrap();
    }
    match d.finalize(&m, b"/res.css", RESOURCES_CSS_TEXT.as_bytes()) {
        Ok(linked) => {
            let hero = linked.class(b"hero").ok().unwrap();
            let logo = linked.class(b"logo").ok().unwrap();
            let attr = Classes::of(&hero).with(&logo).attr().ok().unwrap();
            c.check(s(attr.value()) == "res_hero res_logo", "fixture with local resources links; handles render");
            c.check(linked.url().starts_with(b"/assets/res-"), "fixture url is fingerprinted");
            c.check(linked.unused().is_empty(), "every class the scan found in the fixture is declared");
        }
        Err(r) => c.check(false, &format!("fixture with local resources links (got {})", r.error().code())),
    }

    // Ordinary unlinked assets are unaffected: the manifest registers, fingerprints and looks up
    // a file the policy refuses exactly as any other; only `finalize` applies the policy.
    let refused = b"@import url(http://evil.example/a.css); .x{background:url(//evil.example/b.png)}";
    let mut m = cascabel_assets::AssetManifest::new(b"/assets").ok().unwrap();
    let reg = m.register(b"/legacy.css", &sha256(refused), refused.len() as u64, false, 0);
    c.check(reg.is_ok() && m.lookup_logical(b"/legacy.css").is_some(), "assets/ registers a file the policy refuses");
    c.check(policy_code(refused) == "import_refused", "the same file is refused by the policy");
}

/// A token fuzz of the policy: it never panics, and its verdict through `finalize` is the
/// policy's own (the scan never refuses these small inputs).
fn policy_fuzz_checks(c: &mut Checks) {
    let mut rng = Rng(0x5851f42d4c957f2d);
    let mut agree = true;
    let mut accepted = 0u64;
    for _ in 0..5000 {
        let css = policy_fuzz_input(&mut rng);
        let p = policy_code(&css);
        if p == "ok" {
            accepted += 1;
        }
        if finalize_code(&css) != p {
            agree = false;
            println!("FAIL policy fuzz: finalize and policy differ on {:?}", s(&css));
        }
    }
    c.check(agree, "policy fuzz: finalize gives the policy's verdict");
    c.check(accepted > 200 && accepted < 4800, &format!("policy fuzz: {} of 5000 accepted", accepted));
}

/// One token-fuzz input for the policy (also dumped for the browser differential).
fn policy_fuzz_input(rng: &mut Rng) -> Vec<u8> {
    let tokens: [&[u8]; 44] = [
        b".app_x{", b"}", b"background-image:", b"url(", b")", b"\"", b"'", b"a.png", b"/i.png",
        b"http://localhost:PORT/off.png", b"//localhost:PORT/off.png", b"data:image/png,x", b"image-set(", b" 1x",
        b",", b"src(", b"@import ", b"@IMPORT ", b"/*", b"*/", b"\\", b"75 ", b"72", b"u", b"rl(", b" ", b"\n",
        b"var(--u)", b"type(\"image/png\")", b";", b"(", b"[", b"]", b"{", b"@font-face{font-family:f;src:",
        b"format(\"woff\")", b"--u:", b"content:", b"cross-fade(", b"-webkit-image-set(", b"#", b"x:", b"\r", b"@media all{",
    ];
    let n = 1 + (rng.next() % 14) as usize;
    let mut css: Vec<u8> = Vec::new();
    for _ in 0..n {
        css.extend_from_slice(tokens[(rng.next() % tokens.len() as u64) as usize]);
    }
    css
}

// ---- Regression: a class declared after finalization ------------------------------------

/// The old design let `sheet.class(..)` run after `bundle.add(&sheet)` had given `Linked<S>`,
/// and the new class rendered with that `Linked` although the emitted CSS lacked it. Here
/// `finalize` consumes the declaration (declaring afterwards does not compile:
/// broken/declare_after_finalize.rs), and at run time no path yields a handle for a class
/// the checked file lacks.
fn regression_checks(c: &mut Checks) {
    let css = b".app_early{} .app_late{}";
    let linked = link(&["early"], css).ok().unwrap();
    // `late` is in the file but was not declared before finalization: no handle.
    c.check(err_code(linked.class(b"late").map(|_| ())) == "unknown_class", "undeclared class gets no handle");
    // A second declaration with the same marker, after the first finalization, declaring a
    // class the file lacks, is refused at its own finalization.
    let r = link(&["early", "absent"], css);
    c.check(matches!(&r, Err((CssError::MissingClasses, m)) if m == &vec!["app_absent".to_string()]),
        "late declaration of an absent class refused at finalization");
    // Handles from the first finalization still render only its classes.
    let early = linked.class(b"early").ok().unwrap();
    let attr = Classes::of(&early).attr().ok().unwrap();
    c.check(s(attr.value()) == "app_early", "earlier handle renders its own class");
    // A different marker is a different type (broken/class_of_other_sheet.rs); its own
    // declaration checks its own file.
    let mut od = Declaration::new(&Other, b"other").ok().unwrap();
    od.declare(b"thing").ok().unwrap();
    let r = od.finalize(&manifest_for(css), b"/app.css", css);
    c.check(r.err().map(|e| e.error()) == Some(CssError::MissingClasses), "other marker's missing class refused");
}

// ---- Class lists and the overflow boundary ----------------------------------------------

fn words_ok(b: &[u8]) -> bool {
    b.is_empty()
        || (b[0] != b' ' && b[b.len() - 1] != b' ' && !b.windows(2).any(|w| w == b"  ")
            && b.iter().all(|&x| x == b' ' || x.is_ascii_lowercase() || x.is_ascii_digit() || x == b'-' || x == b'_'))
}

fn attr_checks(c: &mut Checks) {
    let names: Vec<String> = (0..40).map(|i| format!("c{}", i)).collect();
    let css: String = names.iter().map(|n| format!(".app_{}{{}}", n)).collect();
    let refs: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
    let linked = link(&refs, css.as_bytes()).ok().unwrap();
    let handles: Vec<_> = names.iter().map(|n| linked.class(n.as_bytes()).ok().unwrap()).collect();

    // Exactly MAX_ATTR_CLASSES: accepted.
    let mut cl = Classes::new();
    for h in handles.iter().take(MAX_ATTR_CLASSES) {
        cl = cl.with(h);
    }
    c.check(cl.count() == MAX_ATTR_CLASSES && !cl.is_full(), "32 classes fit");
    let attr = cl.attr();
    c.check(attr.as_ref().map(|a| a.count()).ok() == Some(32), "32 classes give an attribute");
    c.check(attr.as_ref().map(|a| words_ok(a.value())).ok() == Some(true), "32-class attribute is single-spaced names");
    // One more: refused, not truncated.
    let cl = cl.with(&handles[32]);
    c.check(cl.is_full() && cl.count() == 32, "class 33 marks the list full");
    c.check(err_code(cl.attr().map(|_| ())) == "class_list_full", "class 33 refused (class_list_full)");
    // Staying full after more additions.
    let cl = cl.with(&handles[33]).with_if(&handles[34], false);
    c.check(err_code(cl.attr().map(|_| ())) == "class_list_full", "full list stays refused");
    // with_if(false) adds nothing.
    let cl = Classes::of(&handles[0]).with_if(&handles[1], false).with_if(&handles[2], true);
    c.check(cl.attr().map(|a| s(a.value())).ok() == Some("app_c0 app_c2".to_string()), "with_if composes");
    c.check(Classes::<App>::new().attr().map(|a| a.value().is_empty()).ok() == Some(true), "no class, empty value");

    // Combining stylesheets in one attribute: 20 + 12 fits, 20 + 13 is refused.
    let group = |from: usize, n: usize| {
        let mut cl = Classes::new();
        for h in handles.iter().skip(from).take(n) {
            cl = cl.with(h);
        }
        cl
    };
    let a = ClassAttr::new().with(&group(0, 20)).ok().unwrap();
    let ok = a.with(&group(20, 12));
    c.check(ok.as_ref().map(|a| a.count()).ok() == Some(32), "20 + 12 classes fit");
    c.check(ok.as_ref().map(|a| words_ok(a.value())).ok() == Some(true), "joined attribute is single-spaced names");
    let a = ClassAttr::new().with(&group(0, 20)).ok().unwrap();
    c.check(err_code(a.with(&group(20, 13)).map(|_| ())) == "class_list_full", "20 + 13 classes refused");
    let a = ClassAttr::new().with(&group(0, 20)).ok().unwrap();
    let empty: Classes<App> = Classes::new();
    c.check(a.with(&empty).map(|a| a.count()).ok() == Some(20), "adding no class keeps the attribute");
    let full = group(0, 32).with(&handles[39]);
    c.check(err_code(ClassAttr::new().with(&full).map(|_| ())) == "class_list_full", "a full Classes is refused by ClassAttr");
}

/// `--dump-corpus`: one line per input, `CASE KIND HEX NAMES` (NAMES comma-separated, `-` for
/// none), for the browser differential in browser_check.sh: the corpus, then 3000 fuzz inputs.
fn dump_corpus() {
    let hex = |b: &[u8]| b.iter().map(|x| format!("{:02x}", x)).collect::<String>();
    let line = |kind: &str, css: &[u8]| {
        let names = match scan_classes(css) {
            Ok(set) if set.len() > 0 => set.names().iter().map(|n| s(n)).collect::<Vec<_>>().join(","),
            _ => "-".to_string(),
        };
        println!("CASE {} {} {}", kind, if css.is_empty() { "-".to_string() } else { hex(css) }, names);
    };
    for (css, _) in corpus() {
        line("corpus", css.as_bytes());
    }
    let tokens: [&[u8]; 33] = [
        b".a_x", b".a_x", b".b", b".b", b".c-1", b"{}", b"{}", b"{}", b" ", b" ", b"{", b"}", b";", b"(", b")", b"[", b"]", b"\"", b"'", b"\\",
        b"/*", b"*/", b"@media screen", b"@font-face", b" ", b",", b":not(", b"x", b"-", b"_", b"A", b":", b"&",
    ];
    let mut rng = Rng(0x2545f4914f6cdd1d);
    for _ in 0..3000 {
        let n = 1 + (rng.next() % 12) as usize;
        let mut css: Vec<u8> = Vec::new();
        for _ in 0..n {
            css.extend_from_slice(tokens[(rng.next() % tokens.len() as u64) as usize]);
        }
        line("fuzz", &css);
    }
}

/// `--dump-policy`: one line per input, `POLICY KIND HEX CODE`, for the browser differential
/// in browser_check.sh: the policy corpus, then 3000 token-fuzz inputs (`PORT` in a token is the
/// browser check's port, written as the literal `PORT` for the script to fill in).
fn dump_policy() {
    let hex = |b: &[u8]| b.iter().map(|x| format!("{:02x}", x)).collect::<String>();
    let line = |kind: &str, css: &[u8]| {
        println!("POLICY {} {} {}", kind, if css.is_empty() { "-".to_string() } else { hex(css) }, policy_code(css));
    };
    for (css, _) in policy_corpus() {
        line("corpus", &css);
    }
    let mut rng = Rng(0x14057b7ef767814f);
    for _ in 0..3000 {
        line("fuzz", &policy_fuzz_input(&mut rng));
    }
}

fn main() {
    if std::env::args().any(|a| a == "--dump-corpus") {
        dump_corpus();
        return;
    }
    if std::env::args().any(|a| a == "--dump-policy") {
        dump_policy();
        return;
    }
    let mut c = Checks { passed: 0, failed: 0 };
    name_checks(&mut c);
    scanner_checks(&mut c);
    fuzz_checks(&mut c);
    finalize_checks(&mut c);
    policy_checks(&mut c);
    policy_fuzz_checks(&mut c);
    regression_checks(&mut c);
    attr_checks(&mut c);
    println!("css self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
