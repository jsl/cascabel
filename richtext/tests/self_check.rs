//! Self-check of cascabel_richtext (Rust dialect; built as `richtext_check`). What the proofs
//! cover is in ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks:
//!
//! - an XSS corpus (filter-evasion vectors, mXSS shapes, scheme obfuscation, raw HTML), each
//!   rendered under three policies, every output scanned by an independent tag scanner: only
//!   allow-listed elements and attributes, every href a same-origin path, no raw `<` in text;
//! - behaviour: heading floor, policy switches, plain-text fast path, caps and degradation,
//!   errors, plain_text / plain_line, describe;
//! - fuzzing with a fixed-seed generator over a Markdown alphabet, and pathological inputs
//!   (emphasis, brackets, backticks, nesting), each under a time budget;
//! - a differential between the plain-line fast path of `to_html` and the general parser
//!   (`render_doc(parse(..))`) over the fuzz corpus, the XSS corpus and a plain-alphabet fuzz.

use cascabel_core::Html;
use cascabel_richtext::{
    check, describe_json, describe_markdown, is_plain, parse, plain_line, plain_text, render_doc, to_html, Error, Policy,
    HARD_MAX_INPUT, HARD_MAX_NODES, MAX_DEPTH,
};
use std::time::Instant;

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

const ELEMENTS: [&str; 15] = ["p", "h2", "h3", "h4", "em", "strong", "code", "pre", "ul", "ol", "li", "div", "a", "br", "hr"];
const VOID: [&str; 2] = ["br", "hr"];

/// Scans rendered markup independently of the crate: every tag is an allow-listed element
/// with allow-listed attributes (href a same-origin path, rel fixed, class one of the two
/// forms), tags balance, and text never holds a raw `<` or `>`. Returns a reason on failure.
fn scan(markup: &[u8]) -> Result<(), String> {
    let s = markup;
    let mut i = 0;
    let mut stack: Vec<String> = Vec::new();
    while i < s.len() {
        let b = s[i];
        if b == b'>' {
            return Err(format!("raw > in text at {}", i));
        }
        if b != b'<' {
            i += 1;
            continue;
        }
        let close = s[i..].iter().position(|&c| c == b'>').map(|k| i + k).ok_or("unterminated tag")?;
        let tag = &s[i + 1..close];
        if tag.contains(&b'<') {
            return Err("< inside a tag".to_string());
        }
        let (end_tag, body) = if tag.first() == Some(&b'/') { (true, &tag[1..]) } else { (false, tag) };
        let name_len = body.iter().position(|&c| c == b' ').unwrap_or(body.len());
        let name = String::from_utf8_lossy(&body[..name_len]).to_string();
        if !ELEMENTS.contains(&name.as_str()) {
            return Err(format!("element {:?} is not allowed", name));
        }
        if end_tag {
            if name_len != body.len() {
                return Err("attributes on an end tag".to_string());
            }
            match stack.pop() {
                Some(open) if open == name => {}
                other => return Err(format!("end tag {} closes {:?}", name, other)),
            }
        } else {
            let mut rest = &body[name_len..];
            let mut seen_href = false;
            let mut seen_rel = false;
            while !rest.is_empty() {
                if rest[0] != b' ' {
                    return Err("attribute not after a space".to_string());
                }
                rest = &rest[1..];
                let eq = rest.iter().position(|&c| c == b'=').ok_or("attribute without value")?;
                let attr = String::from_utf8_lossy(&rest[..eq]).to_string();
                if rest.get(eq + 1) != Some(&b'"') {
                    return Err("unquoted attribute value".to_string());
                }
                let vstart = eq + 2;
                let vlen = rest[vstart..].iter().position(|&c| c == b'"').ok_or("unterminated value")?;
                let value = &rest[vstart..vstart + vlen];
                if value.contains(&b'\'') || value.contains(&b'<') || value.contains(&b'>') {
                    return Err("unescaped byte in an attribute value".to_string());
                }
                match (name.as_str(), attr.as_str()) {
                    ("a", "href") => {
                        if value.first() != Some(&b'/') || value.get(1) == Some(&b'/') || value.get(1) == Some(&b'\\') {
                            return Err(format!("href {:?} is not a same-origin path", String::from_utf8_lossy(value)));
                        }
                        if value.iter().any(|&c| c <= 32 || c == b':' && false) {
                            return Err("control byte in href".to_string());
                        }
                        seen_href = true;
                    }
                    ("a", "rel") => {
                        if value != b"nofollow noopener ugc" {
                            return Err("rel is not nofollow noopener ugc".to_string());
                        }
                        seen_rel = true;
                    }
                    ("div", "class") => {
                        if value != b"blockquote" {
                            return Err("div class is not blockquote".to_string());
                        }
                    }
                    ("code", "class") => {
                        let ok = value.starts_with(b"language-") && value.len() > 9
                            && value[9..].iter().all(|&c| c.is_ascii_alphanumeric() || b"_+.#-".contains(&c));
                        if !ok {
                            return Err("code class is not a language token".to_string());
                        }
                    }
                    _ => return Err(format!("attribute {} on {} is not allowed", attr, name)),
                }
                rest = &rest[vstart + vlen + 1..];
            }
            if name == "a" && !(seen_href && seen_rel) {
                return Err("a link without href and rel".to_string());
            }
            if !VOID.contains(&name.as_str()) {
                stack.push(name);
            }
        }
        i = close + 1;
    }
    if !stack.is_empty() {
        return Err(format!("unclosed {:?}", stack));
    }
    Ok(())
}

fn lower(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|b| b.to_ascii_lowercase()).collect()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Tokens that must never appear in rendered bytes (case-insensitive).
const FORBIDDEN: [&str; 12] = [
    "<script", "<iframe", "<style", "<img", "<svg", "<object", "<embed", "<link", "<meta", "<form",
    "<input", "<base",
];

/// Tokens that must never appear inside a tag (text may hold them: it is escaped text).
const FORBIDDEN_IN_TAGS: [&str; 7] = [" style=", "srcdoc", " on", "javascript:", "data:", "vbscript:", "\\"];

/// The insides of every tag of the markup.
fn tags(markup: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < markup.len() {
        if markup[i] == b'<' {
            let end = markup[i..].iter().position(|&c| c == b'>').map(|k| i + k).unwrap_or(markup.len());
            out.push(markup[i..end].to_vec());
            i = end;
        }
        i += 1;
    }
    out
}

fn render(p: &Policy, input: &[u8]) -> Option<Vec<u8>> {
    to_html(p, input).ok().map(|h: Html| h.as_bytes().to_vec())
}

fn safe(c: &mut Checks, label: &str, p: &Policy, input: &[u8]) {
    let out = match render(p, input) {
        Some(o) => o,
        None => {
            c.check(input.len() > p.max_input(), &format!("{}: refused only when too large", label));
            return;
        }
    };
    let low = lower(&out);
    let mut ok = true;
    for f in FORBIDDEN.iter() {
        if contains(&low, f.as_bytes()) {
            ok = false;
            println!("  forbidden {:?} in output of {:?}: {}", f, String::from_utf8_lossy(input), String::from_utf8_lossy(&out));
        }
    }
    for tag in tags(&low) {
        for f in FORBIDDEN_IN_TAGS.iter() {
            if contains(&tag, f.as_bytes()) {
                ok = false;
                println!("  {:?} inside a tag in output of {:?}: {}", f, String::from_utf8_lossy(input), String::from_utf8_lossy(&out));
            }
        }
    }
    match scan(&out) {
        Ok(()) => {}
        Err(why) => {
            ok = false;
            println!("  scan: {} in output of {:?}: {}", why, String::from_utf8_lossy(input), String::from_utf8_lossy(&out));
        }
    }
    c.check(ok, &format!("{}: no forbidden token, allow-listed markup", label));
}

fn corpus() -> Vec<&'static str> {
    vec![
        "<script>alert(1)</script>",
        "<SCRIPT SRC=//xss.example/x.js></SCRIPT>",
        "<scr<script>ipt>alert(1)</scr</script>ipt>",
        "<img src=x onerror=alert(1)>",
        "<IMG SRC=\"javascript:alert('XSS');\">",
        "<img src=`javascript:alert(1)`>",
        "<svg/onload=alert(1)>",
        "<svg><script>alert(1)</script></svg>",
        "<iframe src=\"javascript:alert(1)\"></iframe>",
        "<iframe srcdoc=\"<script>alert(1)</script>\">",
        "<body onload=alert(1)>",
        "<style>body{background:url(javascript:alert(1))}</style>",
        "<div style=\"background:url(javascript:alert(1))\">x</div>",
        "<a href=\"javascript:alert(1)\">x</a>",
        "<math><mtext><table><mglyph><style><img src=x onerror=alert(1)>",
        "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\">",
        "<!--<img src=x onerror=alert(1)>-->",
        "<![CDATA[<script>alert(1)</script>]]>",
        "<object data=\"javascript:alert(1)\">",
        "<embed src=\"javascript:alert(1)\">",
        "<form action=\"javascript:alert(1)\"><input type=submit>",
        "<meta http-equiv=\"refresh\" content=\"0;url=javascript:alert(1)\">",
        "<base href=\"javascript:alert(1)//\">",
        "<link rel=stylesheet href=\"javascript:alert(1)\">",
        "<details open ontoggle=alert(1)>",
        "<video><source onerror=\"alert(1)\">",
        "\"><script>alert(1)</script>",
        "'><img src=x onerror=alert(1)>",
        "[x](javascript:alert(1))",
        "[x](JaVaScRiPt:alert(1))",
        "[x](javascript&colon;alert(1))",
        "[x](&#106;&#97;&#118;&#97;&#115;&#99;&#114;&#105;&#112;&#116;&#58;alert(1))",
        "[x](&#x6A;avascript:alert(1))",
        "[x](java\\script:alert(1))",
        "[x](<javascript:alert(1)>)",
        "[x]( javascript:alert(1))",
        "[x](\x01javascript:alert(1))",
        "[x](java\tscript:alert(1))",
        "[x](java%0ascript:alert(1))",
        "[x](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)",
        "[x](vbscript:msgbox(1))",
        "[x](//evil.example/path)",
        "[x](/\\evil.example)",
        "[x](\\\\evil.example)",
        "[x](https://evil.example \"title\" onclick=alert(1))",
        "[x](/ok\" onclick=\"alert(1))",
        "[x](/ok'onmouseover='alert(1))",
        "[x](/ok><script>alert(1)</script>)",
        "[<img src=x onerror=alert(1)>](/ok)",
        "[x](/ok \"<script>alert(1)</script>\")",
        "![x](javascript:alert(1))",
        "![x\" onerror=\"alert(1)](/img.png)",
        "<javascript:alert(1)>",
        "<data:text/html,<script>alert(1)</script>>",
        "<https://example.com/\"onmouseover=\"alert(1)>",
        "[a]: javascript:alert(1)\n\n[a]",
        "`<script>alert(1)</script>`",
        "```html\n<script>alert(1)</script>\n```",
        "``` \"><script>alert(1)</script>\nx\n```",
        "```javascript:alert(1)\nx\n```",
        "    <script>alert(1)</script>",
        "# <script>alert(1)</script>",
        "> <script>alert(1)</script>",
        "- <script>alert(1)</script>",
        "*<script>*alert(1)*</script>*",
        "**<img src=x onerror=alert(1)>**",
        "&lt;script&gt;alert(1)&lt;/script&gt;",
        "&#60;script&#62;alert(1)&#60;/script&#62;",
        "&#x3C;script&#x3E;alert(1)&#x3C;/script&#x3E;",
        "\\<script\\>alert(1)\\</script\\>",
        "<<script>script>alert(1)<</script>/script>",
        "<scr\x00ipt>alert(1)</script>",
        "<a href=\"&#1;javascript:alert(1)\">x</a>",
        "<a href=\"jav&#x09;ascript:alert(1)\">x</a>",
        "<div onmouseover=\"alert(1)\">hover</div>",
        "<p>ok</p onclick=alert(1)>",
        "<x onpointerenter=alert(1)>",
        "﻿<script>alert(1)</script>",
        "+ [x](javascript:alert(1))\n+ ![y](data:image/svg+xml,<svg onload=alert(1)>)",
        "1. <style>@import 'javascript:alert(1)';</style>",
        "| a | b |\n|---|---|\n| <script>alert(1)</script> | x |",
        "<template><script>alert(1)</script></template>",
        "<select><option><script>alert(1)</script>",
        "<textarea></textarea><script>alert(1)</script>",
        "[click](/path?x=\"><script>alert(1)</script>)",
        "[click](/path#\"onfocus=\"alert(1)\"autofocus=\")",
    ]
}

fn policies() -> Vec<(&'static str, Policy)> {
    vec![
        ("document", Policy::document()),
        ("comment", Policy::comment()),
        ("inline", Policy::inline_only()),
    ]
}

fn xss(c: &mut Checks) -> usize {
    let vectors = corpus();
    for (name, p) in policies() {
        for (k, v) in vectors.iter().enumerate() {
            safe(c, &format!("xss {} #{}", name, k), &p, v.as_bytes());
        }
    }
    // A link whose target is not a same-origin path is never a link.
    let p = Policy::document();
    for v in ["[x](javascript:alert(1))", "[x](https://example.com)", "[x](//evil.example)", "[x](mailto:a@b.c)", "<https://example.com>"] {
        let out = render(&p, v.as_bytes()).unwrap_or_default();
        c.check(!contains(&out, b"<a "), &format!("{:?} is not a link", v));
    }
    vectors.len()
}

/// Every `href="..."` value in `markup`, as written (still HTML-escaped).
fn hrefs(markup: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let key = b"href=\"";
    let mut i = 0;
    while i + key.len() <= markup.len() {
        if &markup[i..i + key.len()] == key {
            let start = i + key.len();
            let len = markup[start..].iter().position(|&c| c == b'"').unwrap_or(markup.len() - start);
            out.push(markup[start..start + len].to_vec());
            i = start + len;
        } else {
            i += 1;
        }
    }
    out
}

/// Independent of core: a same-origin path is `/` not followed by `/` or `\`, with no space,
/// control byte, DEL, quote, angle bracket or backslash anywhere.
fn same_origin(href: &[u8]) -> bool {
    href.first() == Some(&b'/') && href.get(1) != Some(&b'/') && href.get(1) != Some(&b'\\')
        && href.iter().all(|&c| c > 32 && c != 127 && c != b'"' && c != b'\'' && c != b'<' && c != b'>' && c != b'\\')
}

/// Link targets that are not same-origin paths, each an obfuscation an attacker might try
/// (docs/richtext.md lists them by kind).
const OFF_ORIGIN: [&str; 40] = [
    "https://evil.example/", "http://evil.example/", "HTTPS://evil.example/", "mailto:a@evil.example",
    "ftp://evil.example/", "file:///etc/passwd", "javascript:alert(1)", "JaVaScRiPt:alert(1)",
    "javascript&colon;alert(1)", "&#106;avascript:alert(1)", "&#x6A;avascript:alert(1)",
    "&#0000106;avascript:alert(1)", "jav&#x09;ascript:alert(1)", "jav&Tab;ascript:alert(1)",
    "java\\script:alert(1)", "java%0ascript:alert(1)", " javascript:alert(1)", "\x01javascript:alert(1)",
    "java\x00script:alert(1)", "data:text/html,<script>alert(1)</script>", "DATA:text/html;base64,PHNjcmlwdD4=",
    "vbscript:msgbox(1)", "//evil.example", "///evil.example", "/\\evil.example", "\\\\evil.example",
    "\\/\\/evil.example", "&#47;&#47;evil.example", "&#x2F;/evil.example", "/&#47;evil.example",
    "/&#92;evil.example", "%2F%2Fevil.example", "\u{ff4a}avascript:alert(1)", "evil.example",
    "?next=//evil.example", "#x", "", "/\tevil", "/ok\nhttps://evil.example", "\u{2215}\u{2215}evil.example",
];

/// Only a same-origin path ever becomes a link, under every policy and in every link syntax;
/// a same-origin path becomes one exactly when the policy's links are on.
fn restricted_links(c: &mut Checks) -> usize {
    let mut ps: Vec<(String, Policy)> = Vec::new();
    for (name, p) in policies() {
        ps.push((name.to_string(), p));
        ps.push((format!("{}+links", name), p.with_links(true)));
        ps.push((format!("{}-links", name), p.with_links(false)));
        ps.push((format!("{}+all", name), p.with_links(true).with_lists(true).with_quotes(true).with_code(true).with_rules(true)));
    }
    let mut checked = 0;
    let mut bad = 0;
    for (pname, p) in ps.iter() {
        for t in OFF_ORIGIN.iter() {
            let shapes = [
                format!("[x]({})", t),
                format!("[x](<{}>)", t),
                format!("[x]({} \"t\")", t),
                format!("<{}>", t),
                format!("![x]({})", t),
                format!("[x][r]\n\n[r]: {}", t),
                format!("> - **[x]({})**", t),
                format!("[[x]({})](/ok)", t),
            ];
            for input in shapes.iter() {
                checked += 1;
                let out = render(p, input.as_bytes()).unwrap_or_default();
                let found = hrefs(&out);
                // The only same-origin target in these inputs is the outer `/ok` of the last shape.
                let ok = found.iter().all(|h| same_origin(h)) && found.iter().all(|h| h == b"/ok") && found.len() <= 1;
                if !ok {
                    bad += 1;
                    if bad <= 5 {
                        println!("  {} {:?} gave {}", pname, input, s(&out));
                    }
                }
            }
        }
        let good = render(p, b"see [x](/docs/a?b=1#c)").unwrap_or_default();
        let linked = contains(&good, b"<a href=\"/docs/a?b=1#c\" rel=\"nofollow noopener ugc\">x</a>");
        c.check(linked == p.links(), &format!("links {}: a same-origin path is a link exactly when links are on ({})", pname, s(&good)));
    }
    c.check(bad == 0, &format!("links: {} inputs over {} policies, only same-origin hrefs ({} bad)", checked, ps.len(), bad));
    checked
}

fn s(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

fn behaviour(c: &mut Checks) {
    let doc = Policy::document();
    let com = Policy::comment();
    let inl = Policy::inline_only();

    // Plain lines: exactly <p> + core's escape + </p>, and the parser agrees.
    let line = b"Hello, world. It's fine: really (yes)!";
    c.check(is_plain(line), "a plain line is plain");
    c.check(render(&doc, line).unwrap_or_default() == b"<p>Hello, world. It's fine: really (yes)!</p>".to_vec(), "plain line rendered as itself");
    c.check(!is_plain(b"# x") && !is_plain(b"a*b") && !is_plain(b"1. x") && !is_plain(b""), "markup is not plain");
    // Regression: the fast path kept a plain line's trailing spaces, which CommonMark (and the
    // general parser) strip, so the two paths gave different bytes for the same input.
    for line in [&b"Hello  "[..], b"a b ", b"word -   ", "caf\u{e9} ".as_bytes()] {
        let fast = render(&doc, line).unwrap_or_default();
        let slow = general(&doc, line).unwrap_or_default();
        c.check(is_plain(line) && fast == slow && !fast.ends_with(b" </p>"), &format!("plain line {:?} drops trailing spaces like the parser: {} / {}", s(line), s(&fast), s(&slow)));
    }
    c.check(render(&doc, b"Hello  ").unwrap_or_default() == b"<p>Hello</p>".to_vec(), "plain line with trailing spaces renders as <p>Hello</p>");

    // Headings: never h1; the floor moves them down; off means a paragraph.
    let h = s(&render(&doc, b"# One\n\n## Two\n\n### Three\n\n###### Six").unwrap_or_default());
    c.check(h == "<h2>One</h2><h3>Two</h3><h4>Three</h4><h4>Six</h4>", &format!("headings from h2: {}", h));
    c.check(!h.contains("<h1"), "no h1 under document()");
    let floor4 = Policy::document().with_headings(4).ok().unwrap();
    c.check(s(&render(&floor4, b"# One").unwrap_or_default()) == "<h4>One</h4>", "floor 4");
    c.check(s(&render(&com, b"# One").unwrap_or_default()) == "<p># One</p>", "headings off in comments");
    c.check(Policy::document().with_headings(1).err().map(|e| e.code()) == Some("bad_heading_floor"), "floor 1 refused");
    c.check(Policy::document().with_headings(5).is_err(), "floor 5 refused");

    // Links: same-origin only, with rel; off means label and target as text.
    let l = s(&render(&doc, b"see [the docs](/docs/intro?x=1#top)").unwrap_or_default());
    c.check(l == "<p>see <a href=\"/docs/intro?x=1#top\" rel=\"nofollow noopener ugc\">the docs</a></p>", &format!("link: {}", l));
    let off = s(&render(&inl, b"see [the docs](/docs)").unwrap_or_default());
    c.check(off == "<p>see the docs (/docs)</p>", &format!("links off: {}", off));
    let ext = s(&render(&doc, b"[site](https://example.com)").unwrap_or_default());
    c.check(ext == "<p>site (https://example.com)</p>", &format!("external link as text: {}", ext));

    // Emphasis, code, lists, quotes, rules, breaks.
    c.check(s(&render(&doc, b"*a* **b** `c<d>`").unwrap_or_default()) == "<p><em>a</em> <strong>b</strong> <code>c&lt;d&gt;</code></p>", "inline elements");
    c.check(s(&render(&doc, b"- a\n- b").unwrap_or_default()) == "<ul><li>a</li><li>b</li></ul>", "tight list");
    c.check(s(&render(&doc, b"- a\n\n- b").unwrap_or_default()) == "<ul><li><p>a</p></li><li><p>b</p></li></ul>", "loose list");
    c.check(s(&render(&doc, b"1. a\n2. b").unwrap_or_default()) == "<ol><li>a</li><li>b</li></ol>", "ordered list");
    c.check(s(&render(&doc, b"> q").unwrap_or_default()) == "<div class=\"blockquote\"><p>q</p></div>", "quote");
    c.check(s(&render(&doc, b"a\n\n---\n\nb").unwrap_or_default()) == "<p>a</p><hr><p>b</p>", "rule");
    c.check(s(&render(&com, b"a\n\n***\n\nb").unwrap_or_default()) == "<p>a</p><p>***</p><p>b</p>", "rules off in comments");
    c.check(s(&render(&doc, b"a  \nb").unwrap_or_default()) == "<p>a<br>\nb</p>", "hard break");
    c.check(s(&render(&doc, b"```rust\nfn main() {}\n```").unwrap_or_default()) == "<pre><code class=\"language-rust\">fn main() {}\n</code></pre>", "fenced code with language");
    c.check(s(&render(&doc, b"```\"x\nok\n```").unwrap_or_default()) == "<pre><code>ok\n</code></pre>", "bad language token dropped");
    let nocode = Policy::document().with_code(false);
    c.check(s(&render(&nocode, b"`x`").unwrap_or_default()) == "<p>`x`</p>", "code off: backticks are text");
    let nolists = Policy::document().with_lists(false);
    c.check(!s(&render(&nolists, b"- a\n- b").unwrap_or_default()).contains("<li"), "lists off");
    let noquotes = Policy::document().with_quotes(false);
    c.check(!s(&render(&noquotes, b"> a").unwrap_or_default()).contains("<div"), "quotes off");

    // Entities and escapes are text.
    c.check(s(&render(&doc, b"&amp; &lt;b&gt; &#65; \\*").unwrap_or_default()) == "<p>&amp; &lt;b&gt; A *</p>", "references and escapes");

    // Depth: nesting beyond the policy flattens, and still balances.
    let deep: String = ">".repeat(200) + " x";
    let out = render(&doc, deep.as_bytes()).unwrap_or_default();
    c.check(scan(&out).is_ok() && out.windows(4).filter(|w| w == b"<div").count() <= MAX_DEPTH, "deep quotes are capped");
    let emph: String = "*".repeat(40) + "x" + &"*".repeat(40);
    let out = render(&doc, emph.as_bytes()).unwrap_or_default();
    c.check(scan(&out).is_ok() && out.windows(3).filter(|w| w == b"<em").count() <= MAX_DEPTH, "deep emphasis is capped");
    let lists: String = (0..40).map(|k| format!("{}- x\n", "  ".repeat(k))).collect();
    let out = render(&doc, lists.as_bytes()).unwrap_or_default();
    c.check(scan(&out).is_ok() && out.windows(4).filter(|w| w == b"<ul>").count() <= MAX_DEPTH, "deep lists are capped");

    // The node cap: past it, the whole input is one paragraph of text.
    let small = Policy::comment().with_limits(16384, 10, 8).ok().unwrap();
    let many = b"*a* *b* *c* *d* *e* *f*";
    let out = s(&render(&small, many).unwrap_or_default());
    c.check(out == "<p>*a* *b* *c* *d* *e* *f*</p>", &format!("node cap degrades to text: {}", out));
    match parse(&small, many) {
        Ok(d) => c.check(d.overflowed() && d.len() <= 10 && d.cap() == 10, "Doc keeps its cap"),
        Err(_) => c.check(false, "parse under the cap"),
    }
    c.check(Policy::comment().with_limits(HARD_MAX_INPUT + 1, 10, 8).err().map(|e| e.code()) == Some("bad_limit"), "input limit above hard limit refused");
    c.check(Policy::comment().with_limits(10, HARD_MAX_NODES + 1, 8).is_err(), "node limit above hard limit refused");
    c.check(Policy::comment().with_limits(10, 2, 8).is_err(), "node limit below minimum refused");
    c.check(Policy::comment().with_limits(10, 10, MAX_DEPTH + 1).is_err(), "depth above hard limit refused");

    // Size.
    let tiny = Policy::comment().with_limits(8, 100, 8).ok().unwrap();
    c.check(to_html(&tiny, b"123456789").err().map(|e| e.code()) == Some("too_large"), "too large refused");
    c.check(check(&tiny, b"12345678").is_ok() && check(&tiny, b"123456789").is_err(), "check agrees with to_html");
    let errors = [Error::TooLarge, Error::BadHeadingFloor, Error::BadLimit];
    let codes: Vec<&str> = errors.iter().map(|e| e.code()).collect();
    c.check(codes == vec!["too_large", "bad_heading_floor", "bad_limit"], "stable error codes");
    c.check(errors.iter().all(|e| !e.message().is_empty()), "error messages");

    // Plain text.
    let t = plain_text(&doc, b"# Title\n\nSome *em* and `code`.\n\n- one\n- two\n\n<b>x</b>\x07").ok().unwrap();
    c.check(s(&t) == "Title\nSome em and code.\none\ntwo\n<b>x</b> ", &format!("plain_text: {:?}", s(&t)));
    c.check(t.iter().all(|&b| b == 10 || (b >= 32 && b != 127)), "plain_text: no control bytes");
    let l = plain_line(&doc, b"# Title\n\nSome *em*\nand more", 14).ok().unwrap();
    c.check(s(&l) == "Title Some em", &format!("plain_line: {:?}", s(&l)));
    let l = plain_line(&doc, "café crème".as_bytes(), 4).ok().unwrap();
    c.check(l == b"caf", "plain_line cuts at a character boundary");
    c.check(plain_line(&tiny, b"123456789", 10).is_err(), "plain_line refuses too large");

    // describe.
    let md = s(&describe_markdown(&doc));
    c.check(md.contains("| links | on |") && md.contains("| heading floor | h2") && md.contains("p h2 h3 h4 em strong"), "describe_markdown");
    let js = s(&describe_json(&com));
    c.check(js.starts_with("{\"links\":true,\"headings\":false,") && js.contains("\"elements\":[\"p\"") && js.ends_with("\"link_rel\":\"nofollow noopener ugc\"}"), &format!("describe_json: {}", js));
}

/// xorshift64*, fixed seed: the same inputs every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const PIECES: [&str; 44] = [
    "*", "**", "_", "__", "`", "```", "[", "]", "(", ")", "<", ">", "&", "&amp;", "&#x41;", "\\", "#", "## ",
    "- ", "1. ", "> ", "    ", "\t", "\n", "\n\n", " ", "  \n", "a", "word", "/path", "javascript:", "https://x.y",
    "<script>", "\"", "'", "=", "!", "~~~", "---", "***", "\x00", "é", "](/u)", "[x](/y \"t\")",
];

fn fuzz(c: &mut Checks) -> (usize, f64) {
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let policies = policies();
    let start = Instant::now();
    let mut bad = 0;
    let runs = 4000;
    for k in 0..runs {
        let mut input = String::new();
        let n = 1 + rng.below(60);
        for _ in 0..n {
            input.push_str(PIECES[rng.below(PIECES.len())]);
        }
        let p = &policies[k % policies.len()].1;
        let out = render(p, input.as_bytes());
        let ok = match &out {
            Some(o) => scan(o).is_ok(),
            None => input.len() > p.max_input(),
        };
        if !ok {
            bad += 1;
            if bad < 5 {
                println!("  fuzz case {:?} gave {:?}", input, out.map(|o| s(&o)));
            }
        }
        let t = plain_text(p, input.as_bytes());
        if let Ok(t) = t {
            if !t.iter().all(|&b| b == 10 || (b >= 32 && b != 127)) {
                bad += 1;
            }
        }
    }
    let secs = start.elapsed().as_secs_f64();
    c.check(bad == 0, &format!("fuzz: {} random documents, every output allow-listed ({} bad)", runs, bad));
    (runs, secs)
}

/// The general parser's reading of `input`: `parse` then `render_doc`, without the fast path.
fn general(p: &Policy, input: &[u8]) -> Option<Vec<u8>> {
    match parse(p, input) {
        Ok(doc) => Some(render_doc(p, &doc, input).as_bytes().to_vec()),
        Err(_) => None,
    }
}

/// Pieces of a plain line (`is_plain` bytes only): letters, digits, space runs, the allowed
/// punctuation, multi-byte UTF-8 and lone high bytes, and shapes that are Markdown elsewhere
/// (`1.`, `1)`, `-`, `---`, `::`, `//`) but are plain here.
const PLAIN_PIECES: [&[u8]; 33] = [
    b"a", b"Z", b"word", b"x1", b"0", b"42", b" ", b"  ", b"   ", b",", b".", b"'", b"\"", b"?", b"!", b";", b":",
    b"/", b"-", b"(", b")", b"1.", b"1)", b"---", b"- ", b"::", b"//", b"/path", "\u{e9}".as_bytes(),
    "\u{2014}".as_bytes(), "\u{a0}".as_bytes(), b"\xff", b"(a)",
];

/// Where `is_plain` holds, `to_html` takes the fast path; the general parser must read the same
/// input to the same bytes. Off the fast path both calls run the same code, which is also
/// compared. Returns (inputs compared, of which plain).
fn plain_agreement(c: &mut Checks) -> (usize, usize) {
    let policies = policies();
    let mut inputs: Vec<Vec<u8>> = Vec::new();
    // The fuzz corpus (same seed and generator as `fuzz`).
    let mut rng = Rng(0x9E3779B97F4A7C15);
    for _ in 0..4000 {
        let mut input = String::new();
        let n = 1 + rng.below(60);
        for _ in 0..n {
            input.push_str(PIECES[rng.below(PIECES.len())]);
        }
        inputs.push(input.into_bytes());
    }
    // The XSS corpus.
    for v in corpus() {
        inputs.push(v.as_bytes().to_vec());
    }
    // A plain-alphabet fuzz: a letter (or a non-ASCII byte) first, then plain pieces.
    let mut rng = Rng(0xD1B54A32D192ED03);
    for k in 0..4000 {
        let mut input: Vec<u8> = Vec::new();
        input.extend_from_slice(PLAIN_PIECES[k % 4]);
        if k % 4 == 3 {
            input.clear();
            input.extend_from_slice("\u{e9}".as_bytes());
        }
        let n = rng.below(24);
        for _ in 0..n {
            input.extend_from_slice(PLAIN_PIECES[rng.below(PLAIN_PIECES.len())]);
        }
        inputs.push(input);
    }
    let mut plain = 0;
    let mut bad = 0;
    for (k, input) in inputs.iter().enumerate() {
        let p = &policies[k % policies.len()].1;
        if is_plain(input) {
            plain += 1;
        }
        let fast = render(p, input);
        let slow = general(p, input);
        if fast != slow {
            bad += 1;
            if bad <= 5 {
                println!("  plain/general disagree on {:?}: fast {:?}, general {:?}", s(input), fast.map(|o| s(&o)), slow.map(|o| s(&o)));
            }
        }
    }
    c.check(bad == 0, &format!("plain path vs general parser: {} inputs ({} plain), {} disagree", inputs.len(), plain, bad));
    c.check(plain >= 3000, &format!("plain path vs general parser: at least 3000 plain inputs compared ({})", plain));
    (inputs.len(), plain)
}

fn pathological(c: &mut Checks) -> f64 {
    let big = Policy::document().with_limits(HARD_MAX_INPUT, HARD_MAX_NODES, MAX_DEPTH).ok().unwrap();
    let n = 100000;
    let cases: Vec<(&str, String)> = vec![
        ("stars", "*".repeat(n)),
        ("alternating emphasis", "*a_".repeat(n / 3)),
        ("open brackets", "[".repeat(n)),
        ("brackets and parens", "[a](".repeat(n / 4)),
        ("link labels", "[a]".repeat(n / 3)),
        ("backtick runs", (1..400).map(|k| "`".repeat(k % 40 + 1) + "a").collect::<String>().repeat(20)),
        ("entities", "&#1234567".repeat(n / 9)),
        ("quotes", "> ".repeat(n / 2)),
        ("list markers", "- ".repeat(n / 2)),
        ("nested lists", (0..2000).map(|k| format!("{}- x\n", " ".repeat(k % 64))).collect()),
        ("long line of words", "word ".repeat(n / 5)),
        ("many paragraphs", "a\n\n".repeat(n / 3)),
        ("autolink starts", "<a".repeat(n / 2)),
        ("underscores in words", "a_b_".repeat(n / 4)),
    ];
    let mut worst = 0.0f64;
    for (name, input) in cases.iter() {
        let start = Instant::now();
        let out = render(&big, input.as_bytes());
        let secs = start.elapsed().as_secs_f64();
        if secs > worst {
            worst = secs;
        }
        let ok = match &out {
            Some(o) => scan(o).is_ok(),
            None => false,
        };
        c.check(ok && secs < 5.0, &format!("pathological {} ({} bytes): {:.3} s, allow-listed", name, input.len(), secs));
    }
    worst
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let vectors = xss(&mut c);
    let link_inputs = restricted_links(&mut c);
    println!("restricted links: {} inputs", link_inputs);
    behaviour(&mut c);
    let (runs, secs) = fuzz(&mut c);
    let worst = pathological(&mut c);
    let (compared, plain) = plain_agreement(&mut c);
    println!("plain/general differential: {} inputs, {} on the plain path", compared, plain);
    println!("xss corpus: {} vectors x 3 policies; fuzz: {} documents in {:.2} s; worst pathological case {:.3} s", vectors, runs, secs, worst);
    println!("cascabel_richtext self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
