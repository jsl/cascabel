# Rich text (Markdown for user content)

`richtext/` turns user-written Markdown into core `Html`. The details for agents are in
`richtext/USAGE.md` and what is proved is in `richtext/PROOF-STATUS.md`. This page gives the
design, the grammar, and every deliberate difference from CommonMark.

It is an **optional** library. No other crate depends on `cascabel_richtext`, and it uses only
what core already offers (`Html`, `Tag`, `Attrs`, `Href`, `escape_text`, `href_ok`). It asks
nothing of core: what core's vocabulary does not cover is left out, by decision (see
[Not supported, by decision](#not-supported-by-decision)). The root `build.sh` and
`check-with-rattle.sh` list it the way they list the other libraries, only for its own crate,
self-check and example; deleting `richtext/` and those lines leaves the root scripts exactly as
they are without it, and every other crate and check passing.

## The path of a comment

1. **Declare.** The app picks a `Policy` (`comment()`, `document()`, `inline_only()`, then
   switches and limits). The floor is 2–4, so there is no `h1`; the limits are at most the hard
   limits (1 MiB input, 200,000 events, depth 16). Fields are private: only the checking
   setters change them.
2. **Size.** Input over `max_input` is `Err(TooLarge)` before any parsing.
3. **Fast path.** A plain line (`is_plain`) renders as `<p>` + core's escape of the line
   without its trailing spaces + `</p>`; the contract states the bytes exactly. These are the
   bytes the general parser gives for the same line (CommonMark strips a paragraph's final
   spaces); the self-check compares the two paths (see Evidence).
4. **Parse.** `block::parse` reads lines into containers (quotes, lists, items) and leaves
   (paragraphs, headings, code), and `inline::inline` reads each leaf's text. Both emit flat
   `Event`s (`Open(kind)`, `Link(Href)`, `Close`, `Text`, `Code`, `CodeBlock`, breaks, `Rule`)
   into a sink that stops at `max_nodes`. `Sink::finish` gives a `Doc`, whose ghost invariant
   is `len ≤ cap ≤ HARD_MAX_NODES`.
5. **Render.** `render_range` walks the events, recursing at each `Open` and `Link` while
   the depth is below the policy's `max_depth` (deeper opens are flattened: their content
   stays, the element goes). Every fragment is built with core's `Html::element`,
   `Html::text`, `Html::void_element`, `Attrs::set`/`url`, and each builder has a contract
   that its bytes are in `specs.IsRich policy`. An overflowed `Doc` renders as the whole input
   in one escaped paragraph.

No markup is concatenated as strings, and `Html::dangerous_raw_html` is never called (a
planted bug that calls it is refused by the verified build).

## The allow-list grammar (`specs.IsRich p`)

Text is core's `escape_text`; sequences of rich markup are rich; and these elements, each
around rich content unless noted:

| Element | Needs | Attributes |
|---|---|---|
| `p`, `em`, `strong` | – | none |
| `h2` / `h3` / `h4` | `p.headings`, floor ≤ level | none |
| `div` | `p.quotes` | `class="blockquote"` |
| `ul`, `ol`, `li` | `p.lists` | none |
| `code` (text only) | `p.code` | none |
| `pre` › `code` (text only) | `p.code` | none, or `class="language-X"`, X in `[A-Za-z0-9_+.#-]+` |
| `a` | `p.links`, `href_ok h` | `href="h"`, `rel="nofollow noopener ugc"` |
| `br`, `hr` | `hr` needs `p.rules` | none |

`specs.rich_markup` proves every `IsRich` byte string is core `IsMarkup`.

## Markdown supported

Paragraphs; soft and hard line breaks (two spaces or `\` before a newline); `*`/`_` emphasis
and strong with CommonMark's delimiter rules (left/right flanking, rule of three, `_` inside
words); code spans (any backtick run length, space stripping); ATX and setext headings; fenced
(``` and ~~~) and indented code blocks; block quotes with laziness; bullet (`- + *`) and
ordered (`1.`, `1)`) lists, nested, tight and loose; thematic breaks; inline links
`[label](/dest "title")` with `<…>` destinations, balanced parentheses and backslash escapes;
backslash escapes; entity and numeric references (40 common names, decimal ≤ 7 digits, hex ≤ 6;
invalid code points become U+FFFD); tabs (tab stop 4).

## Deliberate deviations from CommonMark

- **External links are text.** Core's `Href` is same-origin only, so `[a](https://x.y)` renders
  as `a (https://x.y)`; `javascript:`, `data:`, `vbscript:` and obfuscated forms likewise
  (see [Links](#links-same-origin-only)).
- **Autolinks** (`<https://…>`, `<a@b.c>`) render as their text, without the brackets.
- **No reference links or link reference definitions**: `[a][b]`, `[a]` and `[a]: /url` are text.
- **No raw HTML and no HTML blocks**: shown as escaped text.
- **Images** render as their alt text.
- **Link titles** are parsed and dropped.
- **Headings** move down by the floor: `#` is `h{floor}`, and levels past `h4` are `h4`.
- **Block quotes** are `<div class="blockquote">`, not a `blockquote` element.
- **Ordered lists always start at 1** (no `start` attribute).
- **Code-block language** must be a token `[A-Za-z0-9_+.#-]`, at most 32 bytes, else dropped.
- **Named entities**: 40 common names; others stay literal text.
- **Flanking** uses ASCII whitespace and punctuation only (no Unicode punctuation or NBSP).
- **Tabs** expand to spaces everywhere, also inside code.
- **No tables, no strikethrough**: shown as their text.
- **Caps.** Over `max_depth` nesting is flattened; past `MAX_OPENERS` (64) emphasis openers or
  in delimiter runs longer than 16, the delimiters are literal; destinations over 512 bytes or
  titles over 256 are not links; past `max_nodes` the whole input is one paragraph of text.

## Links: same-origin only

Whatever the policy, the only targets that ever become an `<a href>` are same-origin paths:
`/` followed by anything but `/` or `\`, with only the bytes core's `href_ok` allows. This is
**proved**: `IsRich.link` requires `href_ok h`, and `render::link` re-checks the decoded target
with core's `is_href` before building the element. Turning links off (`with_links(false)`)
removes even those. Every other target is shown as text, `label (target)`.

`richtext_check` also tests it (`restricted_links`): 40 off-origin targets, each in 8 link
shapes (inline link, `<…>` destination, with a title, autolink, image, reference link, nested
inside a quote, list and strong, and nested inside a same-origin link), under 12 policies (the
three presets, each also with links on, links off, and every switch on): 3,840 renderings. An
independent scanner finds every `href` value; each must be a same-origin path (and, in these
inputs, exactly the outer `/ok`). The same run checks that a same-origin path becomes a link
exactly when the policy's links are on. The obfuscations tested:

- schemes: `https:`, `http:`, upper-case `HTTPS:`, `mailto:`, `ftp:`, `file:`, `data:` (also
  upper case and base64), `vbscript:`, `javascript:` (also mixed case);
- entity forms of the scheme: `&colon;`, decimal `&#106;`, zero-padded `&#0000106;`, hex
  `&#x6A;`, an entity tab inside the word (`&#x09;`, `&Tab;`);
- byte tricks: a backslash, a percent-encoded newline (`%0a`), a leading space, a leading
  control byte (`\x01`), a NUL inside the word, a raw tab after `/`, a newline inside the target;
- hosts: protocol-relative `//host`, `///host`, `/\host`, `\\host`, escaped `\/\/host`,
  entity slashes (`&#47;&#47;`, `&#x2F;/`, `/&#47;`, `/&#92;`), percent-encoded `%2F%2F`;
- look-alikes and non-paths: fullwidth `ｊavascript:`, U+2215 division slashes, a bare host
  (`evil.example`), a query-only `?next=//host`, a fragment-only `#x`, an empty target.

The XSS corpus (86 vectors) adds raw-HTML `href`s and attribute breakouts. A backslash escape
of the first slash (`[x](\/path)`) is CommonMark for `/path`, a same-origin path, and becomes
a link.

## Not supported, by decision

The library stays within core's existing vocabulary; it does not ask core to grow for
Markdown. These are not supported, and are not planned for this library:

- **External links as links.** Off-origin targets (`https:`, `mailto:`, …) are shown as text,
  `label (url)`.
- **Block quotes as a real `blockquote` element.** They are `<div class="blockquote">`.
- **Tables** (and strikethrough). Shown as their text.
- **Images.** Shown as their alt text.

The smaller differences (heading levels past `h4`, ordered-list start numbers, the entity
table) are in [Deliberate deviations](#deliberate-deviations-from-commonmark).

## Evidence

- **Proved** (verified build, 0 axioms, 0 holes): the grammar, href checks, heading floor,
  switches, plain-line exactness, size refusal, node cap, plain-text cleanliness, totality.
- **Restricted links**: see [Links](#links-same-origin-only).
- **XSS corpus** (`tests/self_check.rs`): 86 vectors (OWASP filter-evasion cheat sheet, mXSS
  shapes, scheme obfuscation with case, entities, tabs, NUL and control bytes, protocol-relative
  and backslash hosts, attribute breakouts, CommonMark raw-HTML examples) under three policies.
  An independent scanner checks every output: allow-listed tags and attributes only, balanced,
  href a same-origin path, no raw `<`/`>` in text, no forbidden token.
- **CommonMark differential** (`scripts/differential.py` against spec 0.31.2, structural,
  with the vocabulary mapping above): **432 of 652 (66.3%)**. Excluding the sections that are
  deliberately unsupported (HTML blocks, raw HTML, images, link reference definitions, links,
  autolinks: 222 examples), **392 of 430 (91.2%)**; the remaining failures are the deviations
  listed above (ordered-list start, the entity table, Unicode flanking, tab expansion in
  code, raw HTML inside other constructs).
- **Fuzzing**: 4,000 random documents over a Markdown alphabet (fixed seed) and 14
  pathological 100 KB inputs (runs of `*`, `[`, `` ` ``, `>`, `- `, entities, nested lists…),
  every output allow-listed; the worst case takes about 10 ms.
- **Plain path against the general parser** (`plain_agreement`): `to_html` and
  `render_doc(parse(..))` must give the same bytes for 8,086 inputs: the 4,000 fuzz documents,
  the 86 XSS vectors, and 4,000 inputs over the plain alphabet (letters, digits, space runs,
  the allowed punctuation, `1.`, `1)`, `---`, multi-byte UTF-8, NBSP, a lone `0xFF` byte), of
  which 4,011 take the fast path. When first added it found 483 disagreements, all one cause:
  the fast path kept trailing spaces that the general parser strips. The fast path now strips
  them (proved: `to_html`'s `plain` clause), with regression tests and a planted bug.

## Complexity

Linear in the input length *n*. Block parsing does O(1) work per byte plus O(k) per line for k
open containers, and a container is matched only against markers present on the line. Inline
parsing: code spans memoize, per backtick-run length (≤ 33), that no closer follows, so each
run length scans the rest at most once (≤ 33·n); brackets are matched in one stack pass; a link
tail scans at most 512 + 256 bytes; each emphasis closer scans at most 64 openers; an entity
at most 32 bytes. Rendering is O(events) ≤ `max_nodes`, with recursion depth ≤ `max_depth` ≤ 16.
So the work is at most about 800·n byte steps; measured, 100 KB pathological inputs take ≤ 10 ms.
