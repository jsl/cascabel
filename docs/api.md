# API overview

This page lists the API by its type signatures. The contracts behind it are in
each crate's `src/` and `specs/`; see [Writing contracts](contracts.md) for
where to find them and for what an application author reviews.

## Router

Source: `server/src/router.rs`. `Router::<S>::builder()` returns a builder with these methods:

- `.page(path, fn(&Cx, &S) -> Result<Html, Error>)`: a GET page. HEAD is served too. A request with `X-Cascabel-Fragment: 1` gets the page without its layouts.
- `.get(path, fn(&Cx, &S) -> Result<Response, Error>)`
- `.post` / `.put` / `.patch` / `.delete(path, fn(&Cx, &mut S) -> Result<Response, Error>)`
- `.layout(prefix, fn(&Cx, &S, Html) -> Result<Html, Error>)`

Each `path`/`prefix` is a `P: RoutePattern`: a pattern string such as `"/notes/{id}"`, or a typed route value (or a reference to one).

## Typed routes

Source: `server/src/route.rs`. A route is declared once, as a value, and both its registration and its links come from it, so a link can't be dead or mis-parameterised:

- `root() -> Route0`, then `.lit("notes")` (unreserved bytes, not `.` or `..`; anything else panics) and `.param::<A>("id")`, which moves `Route0 → Route1<A> → Route2<A, B> → Route3<A, B, C>`.
- `Route0::href(&self) -> Href`, `Route1<A>::href(&self, &A) -> Href`, `Route2::href(&self, &A, &B)`, `Route3::href(&self, &A, &B, &C)`. The parameter count and types are in the signature. Each also has `.path(..) -> PathBuilder` to add a query.
- In the handler: `Route1<A>::arg(&self, &Cx) -> Result<A, Error>`, `Route2::args -> Result<(A, B), Error>`, `Route3::args -> Result<(A, B, C), Error>`. A value that doesn't parse gives 404.
- A parameter type implements `PathParam { fn to_segment(&self) -> String; fn from_segment(&str) -> Option<Self>; }`. It comes with `u64` (any `u64`, via `pure::parse_u64`) and `PathText`. `PathText::new(&str) -> Option<PathText>` accepts exactly the text that survives a path segment: non-empty, not `.` or `..`, and no `/` or `\`.
- What the types don't check: that a route value is registered at all, and under which method. A link to an unregistered route still gets 404, and an `<a>` to a POST-only route gets 405.
- `.body_limit(bytes)`
- `.origin_policy(OriginPolicy::SameOrigin | DangerousDisable)`
- `.build()`

`router.handle(Request, &RwLock<S>) -> Response` handles one request without a socket. Routing works like this:

- **Patterns.** A pattern is built from literal segments (unreserved bytes, not `.` or `..`), `{name}` and a final `{*rest}`.
- **Clean paths.** Segments are compared after percent-decoding, so `/%61bout` matches `/about`. A path with an encoded slash or backslash (`%2F`, `%5C`), a raw backslash, or a `.`/`..` segment (encoded or not) gets 400 before any matching.
- **Layouts.** A layout applies to every page whose pattern starts with its prefix, compared segment by segment. The least specific layout is outermost.
- **Unknown paths.** A path that matches no route gets 404.
- **Wrong methods.** A path that matches only under other methods gets 405, with an `Allow` header.
- **Trailing slashes.** If a GET path matches a route only after adding or removing a trailing slash, it gets a 308 redirect.
- **Duplicates.** Registering the same method and path twice panics.

## Server

Source: `server/src/server.rs`. 

- `start(router, state)` binds to `HOST`:`PORT`, which default to `127.0.0.1:3000`.
- `serve(listener, router, state)` uses a listener that the caller has bound.

## Context

`Cx` has these methods:

- `param(name)` and `param_u64(name)`. A bad id gives 404. Typed routes read parameters for you (`route.arg(cx)`).
- `wants_fragment()`: whether the request carries `X-Cascabel-Fragment: 1` (the name is `cascabel::FRAGMENT_HEADER`).
- `query()` and `form()`. `form()` reads the query on GET and HEAD. Otherwise it reads the urlencoded body, and any other content type gets 415.
- `json()` and `json_with(Limits)`: the body decoded by `cascabel_json` (default limits: depth 64, 1 MiB, 64-byte numbers, 65 536 entries per container, duplicate keys refused). Another content type gets 415; a refused body gets 400 with the error kind and byte offset.
- `header(name)`, `method()`, `path()` and `request()`.

## Views

Views come from the core types plus helpers in `server/src/view.rs`:

- **`Html`.** Build it with `Html::text`, `Html::element(Tag, Attrs, Html)`, `Html::void_element(VoidTag, Attrs)`, `Html::empty`, `Html::doctype`, `Html::script_src(&Href)` (a same-origin `<script src defer>` with no body), `Html::table(Attrs, Node<InTable>)`, `Html::form(Attrs, Node<InForm>)` and `push`.
- **`Attrs`.** Build it with:
  - `Attrs::new()`
  - `.set(AttrName, &[u8])`
  - `.set_opt(AttrName, Option<&[u8]>)`
  - `.flag(Flag, bool)`
  - `.url(UrlAttr, &Href)`
  - `.data(name, value)`: ` data-name="value"`, for a client runtime. `name` must be lower-case letters, digits and `-`, or nothing is added.
- **`Href`.** A finished link, with no methods that append. Get one from `Href::root()`, `Href::from_static` (its path must be clean), `Href::parse`, a typed route, or a builder. The builder has two stages, so a segment can't follow the query:
  - `PathBuilder::root()` or `PathBuilder::from_static(b"/notes")`
  - `.push_segment(self, &[u8]) -> Option<PathBuilder>`. It percent-encodes the segment, and gives `None` for a value that the router would refuse (empty, `.`, `..`, or one holding `/` or `\`).
  - `.query(self) -> QueryBuilder` or `.finish(self) -> Href`
  - `QueryBuilder::push(self, key, value) -> QueryBuilder` (both encoded), then `.finish(self) -> Href`
- **Tables and forms: valid nesting by types.** Table elements aren't in `Tag` or `VoidTag`; form elements are built through `Node<InForm>` (`Tag::Form`, `Tag::Button` and `VoidTag::Input` also exist, because client islands build their views from `Tag`s; that loses nothing, since `Node::flow` already took any `Html` into a form). They are `Node<C>` values, where `C` says where the node may go:
  - `Html::table` takes `Node<InTable>`: `caption`, `thead`, `tbody` and `tfoot`.
  - Row groups take `Node<InRowGroup>`, which is `tr`.
  - `tr` takes `Node<InRow>`: `th` and `td`.
  - Cells take any `Html`.
  - `Html::form` takes `Node<InForm>`: `label`, `input`, `textarea`, `button`, `select` (which takes `Node<InSelect>` options), `fieldset`, `group(Tag, ..)` (form items inside a `p` or `div`) and `flow(Html)`. `into_flow()` lets a label or input stand in flow content.
  - So a row can't land outside a table section, a cell outside a row, or an input straight inside a table.
  - Not enforced: a form nested in a form (`flow` takes any `Html`), and phrasing versus flow content in general.
- **Helpers.** These are in `view.rs`:
  - `el`, `void`, `text`, `fragment`, `attrs`, `class`, `href`, `link`, `script` and `document`
  - tables: `table`, `caption`, `thead`, `tbody`, `tfoot`, `tr`, `th` and `td`, which take `Vec`s
  - forms: `post_form`, `get_form`, `form_with`, `group`, `fieldset`, `in_form`, `submit`, `input`, `select`, `option`
  - `nodes(Vec<Node<C>>) -> Node<C>`
- **Components.** A component is a plain function that returns `Html`. If it takes several props, pass them in a struct.

## Forms

Source: `server/src/content.rs`. 

- `Field::new(name, label)` defines a field once. A form's fields are constants.
- On the view side, use `field.label()`, `field.input(Attrs)`, `field.hidden(value)` and `field.textarea(Attrs, value)`. Each returns a `Node<InForm>`.
- On the parser side, use `Form::get(field)`, `require(field)`, `require_text(field, max)` and `require_u64(field)`.
- `encode_form(&[(Field, &str)])` encodes fields as a browser would. Tests use it.

## Responses

- `Response::html(Html)`
- `Response::fragment(Html)`: HTML with no document around it, and the same security headers.
- `Response::see_other_or_fragment(&Cx, &Href, Html)`: for write handlers. A normal form post gets a 303 to the `Href`. A request with `X-Cascabel-Fragment: 1` gets a 200 fragment instead, with `X-Cascabel-Location: <href>`. Both carry `Vary: X-Cascabel-Fragment`.
- `Response::static_bytes(StaticType, &[u8])`: a file such as a client runtime script. The content type comes from the fixed enum `StaticType`: `JavaScript`, `Css`, `Json`, `PlainText`, `Svg`, `Png`, `Jpeg`, `Ico` and `Woff2`. The response gets `Cache-Control: no-cache` and `Content-Security-Policy: default-src 'none'; sandbox`.
- `Response::json(&Json)`, and `Response::json_value(&cascabel::json::Value)` (written by `cascabel_json`'s iterative encoder)
- `Response::plain_text(&str)`
- `Response::see_other(&Href)`
- `Response::permanent_redirect(&Href)`
- `.status(u16)`
- `.header(HeaderName, HeaderValue)`

## JSON

`Json` is the shell's response builder, with these variants: `Null`, `Bool`, `Int`, `UInt`, `Float` (a non-finite value becomes `null`), `Str`, `Array` and `Object`. Build objects with `Json::object().field(k, v)`; `to_value()` converts to a `cascabel_json` value. Decoding is `cascabel_json`, re-exported as `cascabel::json::{decode, decode_with, Limits, DuplicateKeys, Value, Member, Number, ErrorKind, DecodeError, encode, dispose}` and as the crate `cascabel::cascabel_json`. Both encoders escape strings identically (upper-case `\u00XX`, and `<`, `>`, `&` escaped), and a self-check compares them.

## Errors

`Error { status, message }` has the constructors `bad_request`, `forbidden`, `not_found` and `internal`. The message is shown to the client. `Option` gets `.ok_or_not_found()` and `.ok_or_bad_request(msg)`.

## A short example

A small notes app written against the API. Agents write code like this; people review the contracts.

```rust
use cascabel::view::{attrs, el, link, post_form, submit, text};
use cascabel::{root, Cx, Error, Field, Html, Response, Route0, Route1, Router, Tag};

struct Notes { items: Vec<String> }

const TITLE: Field = Field::new("title", "Title");   // shared by view and parser

// Each route is declared once; registration and links both come from it.
fn home_route() -> Route0 { root() }
fn notes_route() -> Route0 { root().lit("notes") }
fn note_route() -> Route1<u64> { root().lit("notes").param("id") }

fn shell(_cx: &Cx, _s: &Notes, slot: Html) -> Result<Html, Error> {
    Ok(cascabel::view::document("Notes", vec![], vec![el(Tag::Main, attrs(), vec![slot])]))
}

fn list(s: &Notes) -> Html {
    let mut items = Vec::new();
    for (i, n) in s.items.iter().enumerate() {
        items.push(el(Tag::Li, attrs(), vec![link(&note_route().href(&(i as u64)), n)]));
    }
    el(Tag::Ul, attrs(), items)
}

fn home(_cx: &Cx, s: &Notes) -> Result<Html, Error> {          // read-only: &Notes
    let form = post_form(&notes_route().href(), vec![TITLE.label(), TITLE.input(attrs()), submit("Add")]);
    Ok(cascabel::view::fragment(vec![list(s), form]))
}

fn note(cx: &Cx, s: &Notes) -> Result<Html, Error> {
    let id = note_route().arg(cx)?;                            // typed; 404 if it doesn't parse
    Ok(text(s.items.get(id as usize).ok_or(Error::not_found())?))
}

fn add(cx: &Cx, s: &mut Notes) -> Result<Response, Error> {    // write: &mut Notes
    s.items.push(cx.form()?.require_text(TITLE, 200)?);
    // 303 for a normal post; the updated list for a client runtime.
    Ok(Response::see_other_or_fragment(cx, &home_route().href(), list(s)))
}

fn main() {
    let router = Router::builder()
        .layout(home_route(), shell)
        .page(home_route(), home)
        .page(note_route(), note)
        .post(notes_route(), add)
        .build();
    cascabel::start(router, Notes { items: Vec::new() }).unwrap();
}
```

