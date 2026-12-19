# Doctrine

Web software we can trust. AI shouldn't just make web apps quick to write; it
should make them fast to run and easy to trust. Cascabel brings Rattle's
guarantees up to web programming, and it is opinionated so that the right
thing is the easy thing.

## 1. Declare the app; derive the rest

An app is a set of declarations: its schema, routes, procedures and channels.
The table, its constraints, validation, forms, links, codecs, client calls and
handler types are all derived from them. A field's bound is written once and
holds in the form, on the server and in the database. A link is made from the
route it points to, so it cannot go dead.

*Cost:* what a declaration cannot express needs a new building block, not a
one-off workaround.

## 2. The contract drives the app

Declarations and contracts are the source of truth and the thing people
review. Agents write the code and the proofs, and may rewrite them at any
time. A rewrite is accepted by the proof checker, not by reading it. Most apps
need no hand-written contracts; those are kept for domain rules. Contracts are
strengthened over time and never weakened to get a pass, and modules stay near
a thousand lines so a rewrite re-proves in seconds.

*Cost:* someone has to decide that a contract says what the business means.
This holds only for modules that are actually proved; elsewhere tests still do
the work.

## 3. Make invalid states unrepresentable

If a page, a row, a header or a request exists as a value, it is valid. Such
values have private constructors that check, so holding one is the evidence.
A handler that reads receives the state immutably and cannot write. A resource
that must be released cannot be dropped silently.

*Cost:* more types, and no shortcut around a constructor.

## 4. Eliminate classes of errors, not instances

Injection, cross-site scripting, dead links, state-changing GETs, forged
cross-site writes, open redirects and mismatched forms are not found by review
or scanning. They cannot be written, because no interface accepts raw SQL, raw
markup, a raw header or a hand-built URL. Access control and configuration
follow the same approach as building blocks are added: you state who may do
what, and the framework's contracts carry it through.

*Cost:* no escape hatch for "just this once".

## 5. One stack, chosen for you

Typed server pages, one schema-driven persistence layer, push over WebSockets,
and client widgets compiled to WebAssembly with no hand-written JavaScript.
Everything stays inside ordinary Rattle: types, traits, contracts and
invariants, with no macros and no new syntax. The few small embedded languages
(client widgets, schema rules, the query tree) are plain Rattle values, each
with a stated reason to exist.

*Cost:* you take the stack as given.

## 6. Say what is proved

Every guarantee is labelled as enforced by types, proved, tested or only
drafted. In an unproved build Rattle ignores contracts, so only a verified
build counts as proof. See [guarantees](guarantees.md) and each crate's
`PROOF-STATUS.md`.

*Cost:* the status table is sometimes unflattering.

## Detailed layout

| Path | What it is |
|---|---|
| `core/` | Crate `cascabel_core`. Plain Rattle (`src/lib.rt`) with `ensures` contracts, specs in `specs/Lib.antt`, and drafted proofs in `proofs/`. It holds escaping, percent-coding, HTTP head parsing, path matching and JSON strings. It also holds the abstract types `Html`, `Attrs`, `Href`, `PathBuilder`/`QueryBuilder`, `Node<C>` (typed table and form nesting) and `HeaderValue`, which have private fields and ghost invariants. It does no IO. |
| `server/` | Crate `cascabel`. The shell, in Rattle's Rust dialect (`.rs`): sockets, one thread per connection, the router table, typed routes (`route.rs`), the request context `Cx`, forms, JSON values, fragment and static responses, and view helpers. |
| `json/` | Crate `cascabel_json`. A hardened RFC 8259 decoder and encoder in plain Rattle, every public function `#[total]`, with an iterative parser over a linear explicit stack, limits in the contract, a grammar spec (`specs/Grammar.antt`) and checked spec-level proofs. The server re-exports it. |
| `client/DESIGN.md` | The client-side design: the island language, the emitted JavaScript, the runtime, and the differential test. |
| `client/expr/` | Crate `client_expr` (plain Rattle). The island language: a `Builder` of typed handles, `finish` → `Checked`, and the server evaluator (`step`, `render`, `active_subs`, `model_json`). Spec twins in AnTT. |
| `client/js/` | Crate `client_js` (plain Rattle). `compile(&Checked) -> Js`: one JavaScript file per island, built only through structured constructors. Specs of JS evaluation and printing in AnTT. |
| `client/runtime/` | Crate `client_runtime` (Rust dialect) plus `src/runtime.js` (symlinked as `runtime.js`), the one hand-written browser file (430 lines, its budget). Serves the runtime and the compiled islands under typed routes, links islands against the router (`Islands::link` → `Linked`, the only value that serves island JavaScript), and builds the page markup (`scripts`, `embed`, `cursor_meta`). Node and Chromium tests in `test/`. |
| `forms/` | Crate `cascabel_forms` (plain Rattle plus Rust-dialect `glue.rs`). From a cascabel-db `EntityDef`: a `FormPlan`, the procedure signature, a form island whose client checks are compiled from the schema, and the server's re-validation through `Changeset`. Specs and the stated soundness theorem in `specs/` and `proofs/`. |
| `examples/hello/` | A tiny notes app. It has a layout, typed routes, a table and a form built with typed nesting, a POST that redirects or answers a fragment, a JSON endpoint and a static script file. |
| `examples/stopwatch/` | The island demo: a stopwatch (start/stop/reset, a ticking clock) and a counter, with a server fragment refresh when the stopwatch stops; a Lap button calls the typed procedure `save_lap`, and every open tab's lap list follows over the `laps` channel. No hand-written app JavaScript. `smoke-with-rattle.sh` checks the Rattle-built server live. |
| `examples/board/` | A cards board persisted through cascabel-db (in memory by default; SQLite via `build-sqlite.sh`): schema-derived create and edit forms, typed procedures `card_create`, `card_update`, `card_move`, `card_delete`, and live updates in every tab over the `cards` channel. No hand-written app JavaScript. |
| `DESIGN-SERVER-CALLS.md` | The design of procedures, push and forms, with §14 recording where the build differs. |
| `build.sh` | One command builds every crate and all 12 binaries with real Rattle, unproved (no Bazel). It reuses built crates: std once per compiler, each Cascabel crate once per run. cascabel-db's crates come from `CASCABEL_DB` (default `$CASCABEL_ROOT`, read only). |
| `check-with-rattle.sh` | Builds with `build.sh`, runs every self-check, checks the linearity regression (`json/broken`), and runs the Node side and the differential tests on Rattle-built output (islands, decoders, form islands). |
| `live-with-rattle.sh` | Serves the Rattle-built stopwatch and board and checks procedures and the event stream with curl, then runs the two-tab headless-Chromium tests. |
| `RATTLE-FINDINGS.md` | Everything real Rattle did differently from the docs or our guesses (merged from the per-crate `RATTLE-COMPILE.md` files). |
| `check-with-rustc.sh`, `proxy_strip.py` | The rustc proxy check of every crate and example, plus the Node side and the differential test. |
| `MODULE.bazel`, `.bazelrc`, `.bazelversion`, `*/BUILD.bazel` | Layout for a proved Bazel build. Analysis (`bazel build --nobuild //...`) passes; nothing has been built. |

The crate names (`cascabel`, `cascabel_core`, `cascabel_json`, `client_expr`, `client_js`, `client_runtime`, `cascabel_forms`, and cascabel-db's `db_schema`, `db_query`, `db_sqlite`, `db_runtime`) appear in:
- `build.sh` (the `CRATES` table at the top)
- `check-with-rustc.sh`
- `server/src/lib.rs` (`pub use cascabel_core as pure;`, the only place the shell names the core)
- the example's `use cascabel::...`
- the `*/BUILD.bazel` rule names
- the `Rattle.cascabel_core.*` module paths in `core/specs` and `core/proofs`, which Rattle generates from the crate name

