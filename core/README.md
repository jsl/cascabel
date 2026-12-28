# cascabel_core

Building blocks for a web server: HTML with its text escaped, same-origin links, percent-encoding, HTTP/1
request heads, header values and route paths. It does no IO.

```rust
use cascabel_core::{is_clean_path, Attrs, Html, PathBuilder, Tag};

fn main() {
    // Text is escaped as it goes in.
    let name = Html::text(b"Ada <admin> & co");
    let page = Html::element(Tag::P, Attrs::new(), name);
    assert!(page.as_bytes() == b"<p>Ada &lt;admin&gt; &amp; co</p>");

    // A link is built from segments, and each is percent-encoded.
    let link = PathBuilder::root().push_segment(b"users").unwrap().push_segment(b"a b").unwrap()
        .query().push(b"q", b"x&y").finish();
    assert!(link.as_bytes() == b"/users/a%20b?q=x%26y");

    // A path that steps out of its prefix, encoded or not, is refused.
    assert!(!is_clean_path(b"/static/%2e%2e/secret"));
}
```

## What to know

- HTML is built from values. There is no `style` or `iframe` element, no inline script, no `on...` handler
  and no `style` attribute. The one script element, `Html::script_src`, loads a file from your own site.
- `Html::dangerous_raw_html` takes markup as it is. A proved build asks you to prove that it is markup.
- An `Href` starts with one `/`, so it cannot lead to another site.
- `find_head_end` and `parse_head` read a request's head from a buffer. A refusal is an HTTP status.
- `match_path` compares a path with a route, after percent-decoding.

## What is proved, and what is not

Proved, against `specs/Lib.antt`: escaped text holds no raw `<` or `>`, and an escaped attribute no quote
either; the request line, the header lines and the head are read exactly as specified; a `HeaderValue`
holds no line break; percent-decoding what `percent_encode` wrote gives the bytes back.

Not claimed: which route literals `match_path` matched. For `span_equals` and `is_pattern_prefix`, only
safety and termination are proved. `Html::into_bytes` and `Node::as_bytes` are proved memory safe, but are
not marked `#[total]`.

[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts, and what is open.

## Part of Cascabel

`cascabel_core` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs only Rattle's standard library.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
