# client_expr: form controls and model-dependent reloads

How to use what client/DESIGN.md §12 added to the island language. The worked example is
`examples::topic_notes_at` / `examples::topic_form` (client/expr/src/examples.rs), served by
`examples/topics` on both backends.

## Labelled controls (GAP-7)

```rust
let topic = b.field_str(n("topic"));
let topics = b.field_strs(n("topics"));     // the options' values
let names = b.field_strs(n("names"));       // the options' labels, same index
let pick = b.msg_str(n("pick"));            // gets the chosen value

let for_topic = b.label_for(&n("topic"));   // for="topic", checked against the view
let label = b.el(Tag::Label, vec![for_topic], vec![t_topic]);
let id = b.id(&n("topic"));
let on = b.on_input(pick);
let (g_topics, g_names, g_topic) = (b.get_strs(topics), b.get_strs(names), b.get_str(topic));
let select = b.select(vec![id, on], g_topics, g_names, g_topic);

let note = b.field_str(n("note"));
let typed = b.msg_str(n("typed"));
let id = b.id(&n("note"));
let on = b.on_input(typed);
let g_note = b.get_str(note);
let area = b.textarea(vec![id, on], g_note);
```

Rules `finish` enforces (each a `BadView`):

- `for` only through `label_for`, only on a `Tag::Label`, and its id must be on an `input`,
  `textarea` or `select` of the same view. `attr`/`attr_dyn` with `AttrName::For` are refused.
- No `Value` attribute on a `textarea` or `select` (the value is the text / the selected option).
- No `select` inside an `each_*` body (a select is itself an Each of options).
- Option values and labels, and the textarea's text, are expressions (`EStrs`, `EStr`): no markup
  string can become an element or attribute (enforced by types; see `broken/`).

What holds, and how:

- The server render of a control (`render`) is **proved** equal to the spec
  (`specs.textarea_bytes` / `specs.select_bytes` inside `specs.render_checked`), built only by
  the core's typed `Node<InForm>`/`Node<InSelect>` builders, whose bytes are now contracts.
- The backends build each control from `Checked::element_tokens()` (the control expanded into
  its elements); that they show what `render` shows is **tested** (client_js and client_wasm
  traces, headless Chromium), not proved.

Browser behaviour, both backends: `on_input` on a select sends the chosen option's value; on a
textarea, its text. A model change re-sets a typed-in textarea's `value` (runtime.js
`areaValue`; shim.js `SETTEXT`). A select whose model value matches no option shows the browser's
default (the first option): put a `""` option first when the field may be empty.

## Re-fetching by the model (GAP-10)

Declare the route once and derive the island's path from it:

```rust
pub fn live() -> Route1<PathText> { root().lit("topics").param("topic").lit("live") }

let path = client_runtime::text_path(&routes::live());   // or int_path(&Route1<u64>)
let fx = b.reload_text(&n("live"), &path, g_topic, Some(loaded.tag()), Some(missing.tag()));
```

- The target must be a slot of the view; the value may read the model and the message argument,
  not an Each item (`BadEffect`).
- The filled path is `hole::fill`: the route's literals plus the value as one percent-encoded
  segment, built by the core's `PathBuilder`; exactly what `Route1::href` builds on the server.
  A negative Int, or a Str that is empty, `.`, `..`, or contains `/` or `\`, has no path: the
  browser makes no request and dispatches `fail`. If an earlier reload of the same slot is still
  in flight, the `fail` waits for it, so the latest pick wins (tested: the `race` check of
  `examples/topics/test/browser.sh`).
- Pass the route value, never a pattern string. `IntPath::from_pattern`/`TextPath::from_pattern`
  are public only because `client_runtime` (another crate) calls them; nothing checks that a
  hand-written pattern is a registered route (convention, not types).
- JavaScript backend only, and only `u64` and `PathText` routes (`int_path`/`text_path`). The WebAssembly backend refuses an island with `ReloadAt`
  (`CompileError::Refused(Construct::ReloadAt)`); use `reload` with a fixed `Href` there.

## Checks

```
OUT=DIR ./client/expr/check-with-rattle.sh        # self-check: controls_checks, hole_checks
OUT=DIR ./client/js/check-with-rattle.sh          # topic_notes trace replayed on runtime.js (P.path)
OUT=DIR ./client/wasm/check-with-rattle.sh        # topic_form wtraces, Refused(ReloadAt)
tools/agent/check client/expr --fast              # the must-not-compile demos in broken/
tools/agent/check examples/topics --fast          # builds and self-checks the example
OUT=DIR PORT=4935 examples/topics/test/browser.sh # headless Chromium, both backends
```
