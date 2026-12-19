# Influences and differences

| Area | Cascabel |
|---|---|
| Pages, layouts, routes | Same ideas as Topcoat. Routes go in an explicit builder table, not `#[page]` or module discovery. Patterns use `{param}` and `{*rest}`. |
| Views | Function calls, not a `view!` macro, which Rattle can't run. Names come from fixed enums. Escaping is a contract, not something a macro arranges. |
| Context | `Cx` holds only the request and its path parameters. App state is a separate `&S` or `&mut S` argument, so mutation is visible in the type. Topcoat's context is a type-keyed map. |
| Path params | Read by name with `cx.param("id")`, which gives `None` for an unknown name. There is no `path_param!` macro. |
| Forms | Shared `Field` constants (an Ur/Web idea). No serde. |
| Redirects | `see_other` takes an `Href` only (an Ur/Web idea). |
| Async | None. Rattle has no runtime, so the server runs synchronously with one thread per connection, `Connection: close` and no keep-alive. |
| HTTP | Hand-written HTTP/1.1 head parser in the proved core. No chunked request bodies, no HTTP/2. |
| Client side | Islands compiled to JavaScript (see above), not Topcoat's `$(...)` signals. |
| Server calls and push | Typed procedures and named channels over SSE (see above), not Topcoat's procedures and live regions. |
| Not included | Fine-grained signals, shards, live regions, WebSockets, assets and bundling, cookies and sessions, compression, OpenAPI, l10n, mail, multipart, a static-file directory server (there is only `Response::static_bytes`, for bytes the program holds), `rewrite`, memoize, error boundaries. |

## About Topcoat's macros

Most of Topcoat's macros are syntactic sugar:

- `#[page]`, `#[layout]` and `module_router!` register routes.
- `path_param!` declares accessors.
- `view!` is markup syntax that escapes values.

Here that sugar becomes plain functions plus contracts. What a macro used to check becomes a type or an `ensures`.

The one exception is `$(...)`. It is a real compiler: it translates a subset of Rust into JavaScript, with a server-side evaluation that has to agree with the JavaScript. Cascabel's answer is the client side described above: an explicit expression data structure (`client_expr`), a server evaluator over it, and a JavaScript printer (`client_js`), with the agreement stated in AnTT (still holes) and tested differentially.

## Possible next steps

- **More nesting rules as marker types.** Tables and forms are done (`Node<C>`). Phrasing versus flow content (for example, no `div` inside a `p`), and no nested forms, are not.
- **Routes that know their method.** A typed route could carry its method, so an `<a>` could only link to a GET route and a form only post to a POST route. Today a route value is only a path.
- **Proofs.** Running the drafted proofs, then proving the `IsMarkup` invariant of each `Html` constructor, then the client agreement theorems (DESIGN.md §5.1) and the JSON decoder's `Consumed` loop invariant.
- **One JSON value type.** The shell keeps its own `Json` builder (it has `Float`); `cascabel_json::Json` keeps numbers as exact text. A builder over `cascabel_json` would remove the duplication.

