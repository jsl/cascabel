# cascabel_richtext: usage for app authors

**For:** user-written text shown as HTML: comments, descriptions, notes, messages. Markdown in,
core `Html` out, built only from core's typed constructors (no raw HTML, no string-built
markup), plus a one-line plain-text preview. **Not for:** trusted pages you write yourself
(use core's `Html`/`Node` builders), or HTML input (raw HTML is shown as text, never passed on).

## What you declare

One `Policy` per kind of text. Start from a preset, then switch constructs and tighten limits:

| Preset | Links | Headings | Lists | Quotes | Code | Rules | max input | max nodes | depth |
|---|---|---|---|---|---|---|---|---|---|
| `Policy::comment()` | on | off | on | on | on | off | 16 KiB | 4,000 | 8 |
| `Policy::document()` | on | from `h2` | on | on | on | on | 256 KiB | 50,000 | 12 |
| `Policy::inline_only()` | off | off | off | off | on | off | 4 KiB | 1,000 | 4 |

- `.with_links(bool)`, `.with_lists(bool)`, `.with_quotes(bool)`, `.with_code(bool)`,
  `.with_rules(bool)`, `.without_headings()`.
- `.with_headings(floor)?`: headings on, `#` renders as `h{floor}`; floor 2–4, so **never `h1`**
  (`Err(BadHeadingFloor)` otherwise). Deeper levels shift down and stop at `h4`.
- `.with_limits(max_input, max_nodes, max_depth)?`: `Err(BadLimit)` above the hard limits
  (`HARD_MAX_INPUT` 1 MiB, `HARD_MAX_NODES` 200,000, `MAX_DEPTH` 16) or below `MIN_NODES`.

Emphasis, strong and line breaks are always on; code spans and blocks follow `code`.

## Complete minimal example

This is `examples/minimal.rs`, shortened; `tools/agent/check richtext` builds it and runs
`--demo`, which must print `richtext example: ok`.

```rust
use cascabel_core::Html;
use cascabel_richtext::{plain_line, to_html, Error, Policy};

fn comment_policy() -> Result<Policy, Error> {
    Policy::comment().with_limits(8192, 2000, 6)   // tighten, never past the hard limits
}

fn show(policy: &Policy, comment: &[u8]) -> Result<(), Error> {
    let html: Html = to_html(policy, comment)?;          // Err only for TooLarge
    let preview = plain_line(policy, comment, 40)?;      // one line, no control bytes
    println!("{}", String::from_utf8_lossy(html.as_bytes()));
    println!("  preview: {}", String::from_utf8_lossy(&preview));
    Ok(())
}
```

Its output for four of the example's comments:

```
<p>Thanks, this works.</p>
<p>See <a href="/docs/guide#setup" rel="nofollow noopener ugc">the guide</a>, <em>step 2</em>:</p><pre><code class="language-sh">make install
</code></pre>
<p>&lt;script&gt;alert(1)&lt;/script&gt; and x (javascript:alert(1))</p>
<div class="blockquote"><p>quoted</p></div><ul><li>one</li><li>two</li></ul>
```

## What you get (and what is proved)

- `to_html(&policy, input) -> Result<Html, Error>`: every `Ok` is in the allow-list grammar
  `specs.IsRich policy` (**proved**), and that grammar is core `IsMarkup` (`specs.rich_markup`,
  proved). Elements: `p h2 h3 h4 em strong code pre ul ol li div a br hr`, each only when its
  switch is on (headings at or below the floor). Attributes: `href` (a value passing core's
  `href_ok`), `rel="nofollow noopener ugc"` on every link, `class="blockquote"` on a quote's
  `div`, `class="language-X"` on code (X matches `[A-Za-z0-9_+.#-]{1,32}`, else dropped).
- A plain line (`is_plain`: starts with a letter, only letters, digits, spaces, non-ASCII and
  `, . ' " ? ! ; : / - ( )`) renders as exactly `<p>` + core's escape of the input without its
  trailing spaces + `</p>` (**proved**), the same bytes the general parser gives (tested).
- Over `max_input` → `Err(TooLarge)`, and only then (**proved**). Past `max_nodes` events the
  whole input becomes one escaped paragraph (the cap on a parsed `Doc` is **proved**; the
  fallback output is tested).
- `plain_text(&policy, input)`: the text with markup removed, a newline between blocks, no
  control byte but `\n` (**proved**). `plain_line(&policy, input, max_len)`: one line, at most
  `max_len` bytes, no control byte at all (**proved**), cut at a character boundary. Both are
  bytes, not `Html`: put them on a page with `Html::text`.
- `check(&policy, input)`: the size check alone. `parse` + `render_doc`: the two halves.
- `describe_markdown(&policy)` / `describe_json(&policy)`: what the policy allows, for docs.

Errors have stable `code()`s: `too_large`, `bad_heading_floor`, `bad_limit`.

## Links

Only a **same-origin path** (`/path?query#fragment`, passing core's `href_ok`) ever becomes
`<a>`, whatever the policy (**proved**; tested against 40 obfuscated targets in 8 link shapes
under 12 policies, listed in `docs/richtext.md`). Any other target (`https:`, `mailto:`,
`javascript:`, `//host`, …) is shown as text, `label (target)`. Autolinks (`<https://…>`) are
shown as text. Reference links are not supported.

Not supported, by decision (the library does not ask core to grow for Markdown): external
links as links, block quotes as a real `blockquote` element (they are
`<div class="blockquote">`), tables, images (shown as alt text). `docs/richtext.md` lists
every deviation from CommonMark.

This library is optional: nothing else in the repository depends on it.

## Mistakes the compiler refuses (`broken/`)

Setting a `Policy` field directly (the floor, the caps); using `with_headings(…)` or
`to_html(…)` without handling the `Result`; building or growing a `Doc` (its node cap);
using `plain_text`'s bytes as `Html`.
