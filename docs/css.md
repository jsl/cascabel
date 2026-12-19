# Typed class linkage for ordinary CSS (`css/`)

`css/` links an app's **ordinary, hand-written `.css` file** to its server-rendered HTML with
**opaque class handles**. The file is served byte for byte through `assets/` under its
fingerprinted name; this library never writes, rewrites or emits CSS. In Rattle the app
declares which classes of that file it uses, under a validated namespace. Start-up checks the
declaration against the file's actual bytes and against the linked-stylesheet resource policy;
only the checked result issues class handles. The CSS helper accepts only handles. A class
attribute names only classes that the served file holds, and a stylesheet linked through this
helper loads no other stylesheet and no resource from another origin (as far as the policy
check and its tests establish; see [The resource policy](#the-resource-policy)).

Every claim here is about stylesheets **linked through this opt-in helper** (`finalize`). A
`.css` file served through `assets/` without it is served unchanged and is not checked: assets/
has no policy of its own and is not changed by this library.

Crates:

| Crate | Kind | What |
|---|---|---|
| `//css:cascabel_css` | plain Rattle, proved (see [PROOF-STATUS](../css/PROOF-STATUS.md)) | names and namespaces, the class-selector scanner and selector check, the resource policy, declaration and finalization, class lists |
| `//css/html:cascabel_css_html` | plain Rattle, proved | `with_classes(Attrs, &ClassAttr)` and `stylesheet_link(&Linked<S>)`: the seam to `core` (core is unchanged) |

How to use it: [`css/USAGE.md`](../css/USAGE.md).

## The flow

```
app.css (hand-written) ──► AssetBundle (assets/: fingerprint, ETag, serving) ──► /assets/app-<16hex>.css
        │                          │ manifest
        ▼                          ▼
Declaration<S> ── declare(b"button") ... ── finalize(manifest, b"/app.css", bytes) ──► Linked<S>
                                                                                      │ class(b"button")
                                                                                      ▼
                                       Classes<S> ── with / with_if ── attr() ──► ClassAttr ──► with_classes
                                                                     stylesheet_link(&Linked<S>) ──► <link>
```

1. **Names.** A namespace is `[a-z][a-z0-9]*` (at most 24 bytes, no `_`, no `-`); a class
   name is `[a-z][a-z0-9-]*` (at most 48 bytes, no `_`). The class in the file is
   `namespace_name`. Because a namespace never holds `_`, the first `_` splits a class name
   back, so naming is injective (proved: `class_name-injective`): two namespaces never share a
   class, and one class in the file names exactly one declared (namespace, name) pair.
2. **Declaration.** `Declaration::new(&marker, ns)` takes a value of the app's marker type
   `S`, so only code that can make an `S` declares `S`'s classes. `declare` refuses invalid
   names, duplicates and more than 256 classes. A declaration issues **no** handle.
3. **Finalization** consumes the declaration and checks it against the asset:
   - the logical path must be in the assets manifest (`unknown_asset`) and served as
     `text/css` (`not_css`);
   - the bytes given must be the manifest's bytes: their SHA-256 must reproduce the entry's
     fingerprinted path through assets' own `fingerprint_path` (`bytes_mismatch`). This binds
     the check to the served file (by the 64-bit fingerprint, which is about accidental drift,
     not an adversary: the app supplies both);
   - the bytes must pass the resource policy (`resource_policy`, below): `import_refused`,
     `off_origin_resource`, `unsupported_syntax`. It runs before the class scan, and `Linked`
     holds the `PolicyChecked` value that only `resource_policy` makes (its field is private to
     the `policy` module), so `finalize` cannot build a `Linked` without running it;
   - every declared class must be found in the file by `scan_classes` (`missing_classes`, and
     `Refusal::missing()` lists all of them, in declaration order);
   - classes found but not declared are reported by `Linked::unused()`, not refused.
4. **`Linked<S>`** holds the namespace, the fingerprinted URL from the manifest, the declared
   names and the found set. Its ghost invariant is that every declared name is in the found set
   (proved). It has no method that adds a class. `Linked::class(name)` is the only maker of a
   `Class<S>`, and only for a declared name (proved: `issued`).
5. **Class lists.** `Classes<S>` composes handles of one stylesheet (`with`, `with_if`);
   `ClassAttr` joins lists of several. Their bytes are proved to be `[a-z0-9_-]` names
   separated by single spaces (`specs.words_ok`: no space first, last or twice, plus the
   alphabet `class_list_ok`). More than 32 classes is refused with `class_list_full`
   (proved for a `Classes` that overflowed; the joined total is checked and tested), never
   truncated.
6. **HTML.** `with_classes` puts a `ClassAttr` on `core::Attrs`; its contract states the
   attribute is exactly ` class="NAMES"` because attribute escaping is the identity on class
   lists (proved). `stylesheet_link` makes `<link rel="stylesheet" href=URL>` from the
   `Linked`'s fingerprinted URL; it gives `None` only if that path is not a valid core `Href`.

## The finalization defect, and how it is closed

An earlier design gave a `Linked<S>` evidence value when a stylesheet
was added to a bundle, but the stylesheet stayed mutable: a class declared **after** that
could be rendered with the earlier `Linked<S>` although the emitted CSS lacked it.

Here, what is a **type fact**:
- `finalize(self, ..)` consumes the `Declaration`; declaring afterwards is a use of a moved
  value and does not compile (`broken/declare_after_finalize.rs`).
- A `Declaration` has no method that makes a handle (`broken/class_before_finalize.rs`);
  `Class` and `Linked` have private fields (`broken/forge_class.rs`, `broken/forge_linked.rs`);
  a string is not a class (`broken/string_as_class.rs`); a class of another marker type is
  another type (`broken/class_of_other_sheet.rs`).

What is a **typed refusal at run time** (and tested in `css_check`):
- `Linked::class` of a name the finalized declaration does not hold: `unknown_class`, even if
  the file holds that class.
- A second `Declaration` with the same marker, made after the first finalization: it is checked
  against its own file at its own `finalize`, so a class it declares that the file lacks is
  refused with `missing_classes`. Marker types are the app's; nothing stops it from making two
  declarations of one marker, and handles of both are then the same type. Each handle still
  names a class its own checked file holds.

## What the scanner recognises

`scan_classes` is a single pass over the bytes, with a stated contract (top of
`css/src/scan.rt`); when unsure it says "not found", never "found". In short: a name `N` is
found only when `.N` is in the selector list of a style rule at the top level or directly
inside `@media` or a simple `@layer` block, the selector list passes the conservative check
`selector_list_ok` (`css/src/selector.rt`), and the `.` is outside comments, strings, `[...]`
and `(...)` (so `:not(.N)` and `:is(.N)` do not count). Blocks nest as CSS tokenization nests
them. Not followed: declaration blocks (no nested rules), `@supports`, `@container`,
`@scope`, `@font-face`, `@keyframes`, anything after an unterminated comment, string or block.
A prelude with a quote, an escape, `;`, a stray `}`, `:has`, `&`, an unknown pseudo-class or
An+B with spaces is refused. "Found" means present in a rule the browser keeps, not that it
applies: media queries are not evaluated.

How each part is backed:

| Property | How |
|---|---|
| Total on any bytes, no panic, no out-of-bounds read, every loop ends | **Proved** (`#[total]`, index and overflow goals, loop measures, recursion sizes) |
| Every found name is a valid found name (`[a-z][a-z0-9_-]*`, at most 128 bytes); at most 4096 names; files over 2 MiB and nesting deeper than 64 refused | **Proved** (`ClassSet`'s ghost invariant, `scan_classes` `names` and `too_large`) |
| Every declared class of a `Linked` is in the found set | **Proved** (`Linked`'s ghost invariant, `finalize`'s missing check `all_found_in`) |
| A found name occurs in the file as `.N` followed by a byte that cannot continue it | **Tested** (20,000 fuzz inputs in `css_check`) |
| A found name is a class in a style rule Chromium's parser keeps (outside parentheses) | **Tested** (corpus plus 3,000 token-fuzz inputs, `tests/browser_check.sh`: 0 found names outside the browser's set) |
| The corpus behaviours (comments, strings, escapes, nesting, at-rules, invalid selectors) | **Tested** (89 corpus cases in `css_check`) |

## The resource policy

The agreed policy for linked stylesheets: refuse imports and off-origin resources before
issuing handles. `resource_policy` (`css/src/policy.rt`, contract at the top of the file) is a
narrow, pure, single pass over the bytes. It does not parse rules; it reads the file as CSS
tokenization does as far as resources are concerned, wherever they occur, and refuses what it
cannot classify (`unsupported_syntax`) rather than accepting it.

| Input | Verdict |
|---|---|
| `@import` in any letter case, anywhere outside comments and strings (also inside `@media`, at the end of the file, after a UTF-8 byte-order mark) | `import_refused` |
| `url(TARGET)` / `url("TARGET")` (any letter case), and every string inside `src(`, `image(`, `image-set(`, `cross-fade(` or a name ending in `-` and one of them (`-webkit-image-set(`) | the target is checked |
| target: 1..2048 bytes of `[A-Za-z0-9-._~/%?=&#+,@]`, not starting with `//` (relative path, root-relative path, fragment) | accepted (`specs.local_target`) |
| target with a `:` anywhere (`http:`, `https:`, `data:`, `javascript:`, `blob:`, any scheme) or starting with `//` | `off_origin_resource` |
| any other target: empty, `\`, white space or control bytes (a tab is removed by URL parsing, so `/<TAB>/host` would be `//host`), quotes, `(`, longer than 2048 | `unsupported_syntax` |
| an unquoted `url(` holding a quote, `(`, `\` or inner white space; anything but white space between a `url("...")` string and `)`; the end of the file inside `url(` | `unsupported_syntax` |
| comments; strings anywhere else (`content: "url(http://x)"`, `[title="@import"]`, `--x: "https://..."`, `format("woff2")`, `local("Arial")`, `type("image/png")`) | inert |
| escapes: in an at-keyword (`@\69mport`) or in a name followed by `(` (`u\72l(`, `\75 rl(`; hex escapes are read with their one trailing white space, CR LF counting as one) | `unsupported_syntax`: refused, never decoded |
| escapes elsewhere (`.sm\:wide`, `\@import` which is an identifier, not an at-keyword) | allowed |
| inside a resource function, any function other than `url(`, `type(` and resource functions (`var(`, `attr(`, `env(`, gradients), or a bare `(`, `[`, `{`; the end of the file inside one | `unsupported_syntax` (a `var()` there could bring in a string from a custom property) |
| `@namespace` | `unsupported_syntax` (its URL is not fetched, but this library has no use for it) |
| `expression(` | `unsupported_syntax` |
| `@font-face` `src:` | no rule of its own: its `url(...)` are targets, its `local(...)`/`format(...)` strings are inert; a bare string there is not a resource in CSS |
| a bad string (an unescaped newline in a string: the browser resumes parsing after it), an unterminated comment or string, a `\` before a newline or at the end | `unsupported_syntax` |
| a UTF-16 byte-order mark (the file would not be read as UTF-8); a UTF-8 one is skipped as the browser skips it | `unsupported_syntax` |
| nesting of `(`, `[`, `{` deeper than 64, or a file over 2 MiB | `css_too_large` |

Known conservative refusals of valid CSS: gradients or `var()` inside `image-set()`,
`@namespace`, comments inside `url( )` around a quoted target, targets with `:` in a query
string, and an unterminated final comment.

How it is backed:

| Property | How |
|---|---|
| Total on any bytes, no panic, no out-of-bounds read, the pass ends | **Proved** (`#[total]`, index and overflow goals, loop measure) |
| Files over 2 MiB refused (`css_too_large`) | **Proved** (`resource_policy` `too_large`) |
| A target is accepted only when `specs.local_target` holds (`is_local_target` is exactly that predicate); a target with `:` or a leading `//` is refused as `off_origin_resource` | **Proved** (`target_verdict` `accepted`, `off`; `is_local_target`, `has_colon`, `starts_two_slashes`, `is_target_byte` against `specs/Policy.antt`) |
| Keyword and function names are matched ASCII case-insensitively | **Proved** for the lower-casing (`ascii_lower` against `specs.ascii_lower`); the matching itself is tested |
| `finalize` cannot make a `Linked` without running the policy | **Type** (`PolicyChecked`'s private field; checked by compiling a construction outside the module, which is refused) |
| Accepted ⇒ no `@import` and no unaccepted target in a resource position: the pass finds every resource position (comments and strings inert but never hiding one, escapes, unterminated constructs, byte-order marks) | **Tested**, not proved: a 175-case corpus (77 accepted, 98 refused) through `finalize` with real asset bytes, a 5,000-input token fuzz, 19 test-only mutants of the pass (`tests/policy_mutants.py`; each makes the self-check fail), and the browser differential below. Stating this as a contract would need a model of CSS tokenization in the specs; there is none |
| Nothing the policy accepts makes Chromium request another origin | **Tested** (`tests/browser_check.sh`, part 3) |
| The fixture `tests/fixtures/resources.css` (fonts, images, `image-set`, fragments, query strings, inert mentions of off-origin URLs) links and its handles render | **Tested** |
| Ordinary unlinked assets are unaffected | **Tested** (`css_browser_page` serves a file the policy refuses through `AssetBundle`, byte for byte, while `finalize` refuses it) and by construction (no change to `assets/`) |

## Browser check

`css/tests/browser_check.sh` (headless Chromium; static server on `127.0.0.1:4817`) serves the
page and the stylesheet exactly as `AssetBundle::serve` answers the fingerprinted URL, and
checks the computed styles of elements whose class attributes came from handles (the declared
classes apply; the element without `card_selected` has no background). It also runs the
scanner-versus-browser differential above, and the resource-policy differential: every input
of the policy corpus and 3,000 token-fuzz inputs that the policy accepts is applied as a
`<style>` to styled elements on a page with `Content-Security-Policy: default-src 'self'`;
off-origin targets in the fuzz are `http://localhost:PORT/...` (another origin than
`127.0.0.1:PORT`) and `data:`. There must be no CSP violation and no request under another
Host; same-origin requests must occur, and the refused off-origin corpus inputs, applied
afterwards as controls, must cause violations.

## Deferred

The linker keeps stylesheets in CSS and leaves property syntax and serialization to existing tools.
The following features remain outside its scope:
`@supports`/`@container`/nested rules, quoted attribute selectors and `:has` (all refused
conservatively today), and an `AssetBundle` accessor for an entry's bytes (see below).

## Changes needed elsewhere

- `assets/shell`: an additive `AssetBundle::bytes(&self, logical_path: &str) -> Option<&[u8]>`
  would let `finalize` take the served bytes from the bundle itself instead of from the
  caller. Today the caller passes them and the fingerprint check catches a mismatch.

## Comparison with Ur/Web

From memory, not checked against a current Ur/Web release: Ur/Web treats CSS classes as
first-class values declared in the program, keeps the stylesheet an ordinary `.css` file, and
only lets declared classes into `class` attributes. This design takes the same split: classes
as opaque values, ordinary CSS files, no strings in class attributes, namespaced names, a
report of unused classes. It adds the check against the served file's bytes and its
fingerprint at start-up.
