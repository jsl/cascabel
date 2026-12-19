# client_runtime

> **Typed procedures, server push and linking (2026-12-18, DESIGN-SERVER-CALLS.md §5, §7,
> §9.2, §11).** This round adds, unproved and trusted: the `call`/`reload` effects and the
> page-level event-stream manager in `runtime.js`; `Islands::link` → `Linked`, `LinkError`,
> `cursor_meta` in `src/lib.rs`; and laps in `examples/stopwatch`. What ran, what did not, and
> every deviation are in **"This round"** below. Older sections describe earlier rounds.

## This round: procedures, push, link

### `runtime.js` (430 lines: the budget; no `eval`, no `new Function`, no inline handlers; loads in Node)

| Addition | Behaviour |
|---|---|
| `prim.utf8len isInt toInt` | §4: UTF-8 bytes per UTF-16 unit (a lone surrogate counts 3: it travels as U+FFFD); `/^-?[0-9]{1,15}$/`; `isInt ? Number(a) + 0 : 0` |
| `prim.fint fbool fstr fints fstrs ecode eissue` | total reads of a reply/event payload; **own** properties only (`hasOwnProperty`), so a field may be named `constructor` |
| `prim.vRec vInt vBool vStr vInts vStrs` | the reply validators that compiled `dec` functions call: own property, right type, bounds (`vStr` in UTF-8 bytes) |
| `prim.wf`, `enter` | §3.5: a string argument (an `input` value) is made well-formed (`toWellFormed`, else a regex replace) before it reaches `update`; JSON from the network is parsed with a reviver that does the same |
| effects | `null` entries (a `Call` whose `when` is false) are skipped |
| `["call", K, args, ok, fail]` | POST `def.procs[K].u` with `Content-Type: application/json` and `X-Cascabel-Sig`, body `JSON.stringify(args)`; the body is read as JSON whatever the status, then §5.2: 200 + `dec` passes → `ok` with the record; `dec` fails → `{e: 5}`; 422/403/404/409 with the matching `err` → `{e: 1..4, i}` (issues sanitised to ≤ 64 string triples, only for `invalid`); **status and `err` must agree**, else `e: 5`; network error / non-JSON / 400 / 415 / 500 → `e: 5`; 409 `stale` → the stale rule. A reply never reaches an island whose wrapper left the document. No retry |
| stale rule | `sessionStorage["cascabel-stale"]` holds the last reload time; older than 10 s → set it and `location.reload()`; otherwise (or if storage throws) → `fail` with `e: 5`, so a mismatch cannot loop |
| `["reload", target, url, ok, fail]` | GET with `X-Cascabel-Fragment: 1`; 2xx `text/html` → slot children replaced, `mountAll(slot)`, `ok`; else `fail`. One request per slot; one asked for meanwhile runs once more when it ends (coalescing: built, not cut) |
| push manager | one `EventSource` per page at `/_cascabel/events?ch=NAME.HASH&…[&since=last]`; `last` starts from `<meta name="cascabel-cursor">`; after every mount and dispatch the set of active channel keys is recomputed **on the next tick** and the stream reopened only if it changed (none open with no active listen); `c-NAME` → `last = lastEventId`, `dec(JSON)`, dispatched to every island listening on that key; `resync` → each active listen's resync tag; `hb` → cursor only; `stale` → close + stale rule; `denied` → close, warn, no retry; `onerror` with `readyState 2` → reopen with `since=last` after 2 s, doubling to 60 s (backoff: built, not cut); `readyState 0` is left to the browser (it reconnects with `Last-Event-ID`) |
| exports | `listens(name, model)`; `_call(proc, args, done)` with `done(ok, payload)` (uses global `fetch`; never called when the page reloads for `stale`); `_push(actives, give, last)` → `{sync, state, close}` (uses global `EventSource`; the page's own manager is `_push` over the mounted islands) |

### `src/lib.rs`

```rust
impl Islands { pub fn link<S>(self, router: &Router<S>) -> Result<Linked, Vec<LinkError>>; }  // add/try_add unchanged
pub struct Linked;  impl Linked { pub fn respond(&self, file: &str) -> Result<Response, Error>; }  // respond MOVED here
pub trait HasIslands { fn islands(&self) -> &Linked; }                                           // CHANGED (was &Islands)
pub enum LinkProblem { UnknownProcedure, ProcedureChanged, UnknownChannel, ChannelChanged }
pub struct LinkError { pub island: String, pub name: String, pub problem: LinkProblem }
pub fn cursor_meta(cx: &Cx) -> Html;   // <meta name="cascabel-cursor" content="EPOCH.SEQ">
```

`Islands::add` now also keeps each island's `Checked::procs()`/`chans()`. `link` compares each by
name, then hash, with `Router::procedures()`/`channels()`, and reports every problem. `Islands`
no longer has `respond`, so unlinked islands cannot be served.

### `examples/stopwatch` (§9.2)

`save_lap` (`Procedure::write`, `codec::int("elapsed_ms", 0, 31536000000)` → `codec::int("count", 0, MAX_INT)`;
the handler pushes the lap, publishes `laps`, returns the count; `Conflict` past 10 000 laps to bound
memory), `laps` (`Channel::new("laps", codec::int("count", 0, MAX_INT))`, `allow` always `Ok`), `GET /laps`
(a page route: `<li>HH:MM:SS.mmm</li>` per lap), `cursor_meta` in the head, and the island
`examples::stopwatch_laps(stop, laps)`. Start-up order: router → `islands.link(&router)` → state → `start`.
A link failure prints every problem and exits 1. New flags: `--unlinked` (links against a router without
`save_lap`/`laps`; must exit 1), `--island NAME` (prints the served island file). Test-only:
`STOPWATCH_LAP_MAX_MS=N` registers `save_lap` with another bound (another hash) and serves a small
variant island built with `Builder` against it, so a page from before the "deploy" gets `stale`.

### Tests (`test/`)

- `prim.js`: the §6.2 table as before, plus `utf8len` against `TextEncoder` on the §3.5-replaced
  string, `isInt`/`toInt` against a BigInt reading of random digit strings (signs, leading zeros,
  15 and 16 digits, spaces, `+`, `e`, Arabic-Indic digits), every `f*`/`v*` on own vs inherited
  properties, and `wf` with and without `String.prototype.toWellFormed`.
- `diff.js`: also compares the `listens` column (when the trace has one), passes object arguments
  (records, `{e, i}`) through, and drops `null` effects.
- `fixtures/ask.js` + `ask.trace.json` (17 steps: guarded call fires / is dropped, 15 vs 16 digits,
  lone surrogate at entry, record and error payloads, total reads, a listen switching on and off, a
  reload effect) and `fixtures/stopwatch_laps.js` + trace (11 steps). Both island files are
  **hand-written** in the §4 shape; the traces' expected values come from an independent Python
  reference, `fixtures/make_traces.py`, not from the runtime.
- `rpc.js`: `_call` with a fake `fetch` over every §5.2 row, tampered replies (wrong type, out of
  bounds, fraction, missing/inherited `ok`, array, extra fields and `__proto__` dropped by `dec`,
  status/body disagreement, `err: "constructor"`), > 64 issues, the request's method/headers/body,
  well-formed reply strings, and the stale rule with a fake `sessionStorage`/`location`/clock
  (reload once; e 5 within 10 s; reload again after; storage that throws). Then live against
  `fake_server.js`: the §2.3 hash vectors, `save_lap`, every wire-level 422 code, a stale hash,
  each `ask` row, and raw 403/409/415/400/405.
- `push.js`: `_push` with a fake `EventSource` (URL with `ch`/`since`, open on the next tick and
  only on a key-set change, fan-out to two islands in order, `dec` failures dropped while the
  cursor moves, `hb`, `resync`, readyState 0 vs 2, reopen with `since=last`, backoff doubling and
  reset, events of a replaced stream ignored, a second channel, close when nothing is active,
  `denied`/`stale` close without retry). Then live with `es_shim.js` against `fake_server.js`:
  page cursor with nothing missed sends nothing; a write's event; exact replay of three missed
  events with no resync; `hb` moving the cursor; 300 missed (> 256 ring) → one `resync`; server
  restart (new epoch) → the shim's own reconnect gets `resync`; a stale channel hash refused in band.
- `fake_server.js`: a Node `http` server speaking §5 (procedures in the §5.1 order, the event
  stream with a 256-event ring, 64-frame window, heartbeats, in-band refusals) plus the §9.2 page
  rendered with `runtime.js` and the fixture island. It is a test double, not evidence about `cascabel`.
- `es_shim.js`: `EventSource` over streaming `fetch` for Node.
- `two_tabs.js` / `two_tabs.sh`: headless Chromium over the DevTools protocol (Node 24's
  `WebSocket`, no packages, real time with polling deadlines). `MODE=rattle` (default) runs the
  Rattle-built stopwatch; `MODE=fake` runs `fake_server.js`; `MODE=replay` is `browser.sh`.
- `browser.sh` (**CHANGED**): the old 15 replay checks, now in real time through `two_tabs.js`,
  because `--virtual-time-budget` never finishes while the page holds an event stream.
- `../check-with-rattle.sh` (this folder): the lane's whole check; last line `runtime check: all passed`.

### What ran (2026-12-18, all real; nothing proved)

`OUT=$CASCABEL_SCRATCH/features/client_runtime CHROME_LIBS=… ./client/runtime/check-with-rattle.sh`
ended in `runtime check: all passed`, with:

- `rattle build --unproved` (`$RATTLE_CHECKOUT/build/rattle`) of `stopwatch` with every
  crate from source: `cascabel_core`, `cascabel_json`, `client_expr`, `cascabel`, `client_js` from the
  **sibling lanes' uncommitted work in this worktree** (no stubs were needed: their new surfaces already
  existed; the first build used a copy of them in scratch, `siblings-1937/`, the later ones the live tree).
- `stopwatch --self-check`: `all passed (79 checks)`, including `save_lap` 200 `{"ok":{"count":1}}` with
  JSON/no-store, 409 stale, 422 `too_small`, 403 foreign origin, exactly one event sequenced, the frame
  `id: E.1\nevent: c-laps\ndata: {"count":1}\n\n` read from an open stream through `response.stream` and
  `Subscription::try_next`, `GET /laps`, the cursor meta before and after the write, the §2.3 hashes,
  and `link` failing with `UnknownProcedure`+`UnknownChannel` (bare router) and
  `ProcedureChanged`+`ChannelChanged` (changed bounds), succeeding on the real router.
- `stopwatch --unlinked`: exit 1 with both link errors (out of process). `--duplicate-island`: panics.
- Node v24.24.0: `prim.js` 10 600 065 checks, 0 mismatches; `diff.js` on the 7 runtime fixtures;
  `rpc.js` 66 checks, 0 failures; `push.js` 42 checks, 0 failures; the Rattle-served `stopwatch.js`
  (real `client_js` output) replayed against the hand-written `stopwatch_laps` trace; and
  `gen_traces` (the `client_js` lane's, built here with Rattle) replayed: `counter` ×3, `echo_form`
  (120 steps), `feed`, `notes`, `stopwatch` ×2, `stopwatch_laps`, all ok.
- Headless Chromium 151 (Playwright's headless shell), `two_tabs.sh` against the Rattle-built server:
  **19/19** — A clicks Lap → A's count 1 and list 1; B's count and list reach 1 with no input in B;
  server killed and restarted → both tabs resync (lists empty, matching the new server); Lap in B → A
  follows; restart with `STOPWATCH_LAP_MAX_MS` → A's next Lap gets `stale`, the page reloads once into
  the new island and Lap works. The same script against `fake_server.js` (`MODE=fake`): 19/19, where the
  last check is instead "a second stale within 10 s does not reload again".
- `browser.sh` (real time): the 15 replay PASS lines, DONE.
- This host has no `libnspr4`/`libnss3` and the old `CHROME_LIBS` directory is gone; I fetched the two
  Ubuntu packages with `apt-get download` (no install) and extracted them under
  `$CASCABEL_SCRATCH/features/client_runtime/chrome-libs/`.

### What did not run / is not covered

- No proof, no `antt`, no Bazel. `runtime.js` is trusted (it has no spec twin for the new parts).
- `examples/stopwatch/smoke-with-rattle.sh` was **not run and not updated**: it calls the root
  `build.sh`, whose crate list does not yet give `cascabel` its new `client_expr` dependency (root files
  change at integration). Its "served `stopwatch.js` = `gen_traces` output" line must then compare with
  `traces/stopwatch_laps.js`. The root `check-with-rattle.sh` still runs this folder's fixtures (now 7).
- The DOM paths (`call`, `reload`, the page manager over mounted islands) are tested only through the two
  browser scenarios; reload coalescing and the 2→60 s backoff are tested in Node only (backoff) or not at
  all (coalescing in a browser). `es_shim.js` implements only what the runtime needs of SSE.
- `fake_server.js` does not refuse duplicate JSON keys and cannot tell `1.0` from `1`.

### Deviations from DESIGN-SERVER-CALLS.md

- `Cascabel._push` is a factory `(actives, give, last) → {sync, state, close}` rather than a fixed
  object, so Node can drive it without a DOM; the page's manager is one instance of it.
- `_call`'s callback is `done(ok, payload)`; for `stale` with a reload it is not called.
- §5.2 rows are matched on **status and `err` together**; any other combination is `e: 5`.
- `ecode` accepts any own numeric `e` (truncated and clamped), not only integers.
- `browser.sh` moved from virtual time to a real-time DevTools driver (see above).
- Scratch output went to `$CASCABEL_SCRATCH/features/client_runtime/` (the task's path), not
  `…/next/runtime/`; ports 4721–4724.
- The stopwatch exits 1 (not a panic) when `link` fails, after printing every `LinkError`.

> **Real Rattle (2026-12-18).** This crate and `examples/stopwatch` compile with `rattle build
> --unproved` and pass their checks, including headless Chromium, against the Rattle-built
> server; see `RATTLE-COMPILE.md`. Rattle forced two changes. First, `runtime.js` now lives in
> `src/runtime.js`, because `include_str!` only reads files inside the crate root's folder;
> `client/runtime/runtime.js` is a symlink to it. Second, `Islands::try_add` was added and the
> duplicate-name check no longer uses `catch_unwind`, because a panic aborts the process in
> Rattle. The answers to the "least sure" list below: `include_str!` is restricted as just
> described; `catch_unwind` compiles but never returns `Err`; everything else compiled as written.

> **Integration update.** This crate is now built together with the real sibling crates by the
> repo-wide `../../check-with-rustc.sh` (see the root `README.md`, Status). Since this README was
> written: `cascabel_core` has `Tag::Button`, `Tag::Form` and `VoidTag::Input`, so
> `proxy/patch_core.py` is gone; `client_runtime`'s stub crates are gone; the stopwatch example
> moved to `../../examples/stopwatch`; `cascabel_json` now escapes with upper-case hex like the
> core. Statements below about stubs, the patch script or missing tags describe the state
> before integration.

The browser half of Cascabel's islands (see `../DESIGN.md` §7). It has two parts:

- `runtime.js` (`src/runtime.js`; `./runtime.js` is a symlink): hand-written, 430 lines (298 before this round), strict mode, no dependencies. It has no `eval`, no `new Function` and no inline handlers, and it uses `innerHTML` only for a slot's server response.
- `src/lib.rs`: Rust-dialect builders that serve the runtime and the compiled islands, and that emit the page markup.

## API

### `runtime.js` (global `Cascabel`; `module.exports` under Node)

| Member | What it does |
|---|---|
| `prim` | The §6.2 table: `add sub mul div rem neg min max show pad2 len push removeAt nth`. Every operation saturates at ±(2^53−1), `x/0 = 0` and `x%0 = 0`, and none returns `-0`. |
| `define(name, def)` | Registers a compiled island. Island files call it. |
| `step(name, model, tag, arg, now)` | Pure. Returns `[model, effects]`. A numeric `now` or `arg` is truncated and clamped on entry, as on the server. |
| `html(name, model)` | Pure. Runs the view, flattens it and serialises it byte for byte as `client_expr::render` does with empty slots. |
| `subs(name, model)` | Pure. Returns `[[ms, active, tag], …]`. |
| `mountAll(root)` | Mounts every `.cascabel-island` under `root` (and `root` itself if it is one). It runs on `DOMContentLoaded`. |

**Mounting.** The runtime reads the name and the JSON model from the two hidden inputs. It then adopts the server's markup: it walks the DOM and the vnode together, keeps matching elements (the same DOM nodes survive), and fixes their attributes. A child list whose shape differs is rebuilt, and the children of any slot with an `id` in it are moved into the rebuilt slot. Three listeners are delegated on the wrapper (`click`, `input` and `submit`). They walk up from `event.target`, and the walk stops at a nested island's wrapper. After that the runtime syncs subscriptions and dispatches `mount`.

**Patching.** The view is flattened, with `When` arrays and `null`, and `Each` `{k, n}`. Adjacent strings are merged and empty strings dropped on both the adopt and patch paths, which matches how the server's markup parses. Matching works like this:

- A keyed child matches the old child with the same key and the same tag.
- An unkeyed child matches the first unused old child of the same kind (text, or the same tag with the same slot-ness).
- A matched node is moved with `insertBefore`, and an unused old node is removed.

Attributes are set this way:

- `value` is set as a property, and only when it differs.
- `checked` and `selected` are set as properties.
- Other flags use `toggleAttribute`.
- An attribute that is gone from the vnode is removed.

Slot children are never touched.

**Ticks.** There is one `setInterval` per subscription index. It starts when `active` turns true and is cleared when it turns false. All of an island's timers stop if the island has left the document.

**Refresh.** The runtime POSTs the form urlencoded, with `X-Cascabel-Fragment: 1` and `credentials: same-origin`. On a 2xx `text/html` response it replaces the slot's children, calls `mountAll(slot)` and dispatches `ok`. Anything else dispatches `fail`. The target must be a slot of a mounted island.

### `src/lib.rs` (DESIGN §7.2 signatures)

```rust
pub const RUNTIME_JS: &str;                 // include_str!("runtime.js") (src/runtime.js)
pub struct Islands;  Islands::new(), .add(&Checked) /* panics on duplicate */, .try_add(&Checked) -> Result<(), Name>, .respond(&str) -> Result<Response, Error>
pub trait HasIslands { fn islands(&self) -> &Islands; }
pub fn routes<S: HasIslands>(RouterBuilder<S>) -> RouterBuilder<S>   // GET /_cascabel/runtime.js, /_cascabel/islands/{file}
pub fn runtime_href() -> Href;  pub fn island_href(&Name) -> Href;
pub fn scripts(&[&Checked]) -> Html;        // runtime first, then islands, all `defer`
pub fn embed(&Checked, &Model, Vec<Html>) -> Html;
pub fn is_fragment_request(&Cx) -> bool;
```

`respond` serves `runtime.js` and `islands/NAME.js` through `Response::static_bytes(StaticType::JavaScript, …)`. The response has status 200, `text/javascript; charset=utf-8` and `Cache-Control: no-cache`, plus the static sandbox CSP and `nosniff`. Any other path gets 404.

The example is `examples/stopwatch/src/main.rs`. It puts both §8 islands on one page and has a `POST /timer/stop` that answers the entries list as a fragment. It runs in three modes:

- `--self-check` runs about 40 checks: routes, headers, 404s, script order, the placeholder markup, the fragment versus the 303, `is_fragment_request` and the duplicate check (through `try_add`; `--duplicate-island` exercises the panic itself).
- `--page` prints the page.
- With no flag it serves the page.

## Deviations and notes for the integrator

- **Script tag.** By the time this crate was written, `cascabel_core`'s working tree already had `Html::script_src(&Href)`, which emits `<script src="…" defer></script>`. It is an uncommitted edit from another lane, and `server/src/view.rs` and the hello example use it. That is exactly the `Html::external_script` that DESIGN §7.2 asked for, under another name. So `script_tag` calls it, and the TEMPORARY `dangerous_raw_html` fallback is **not** used anywhere. If the integrator renames it to `external_script`, change the one line in `script_tag`.
- `core` has no `Tag::Button`, `Tag::Form` or `VoidTag::Input`. Those are `Node<InForm>`. This matters to `client_expr::render`, not to this crate. `embed` builds its hidden inputs with `Node::<InForm>::input(..).into_flow()`.
- `routes` uses generic `fn` items (`runtime_file::<S>`) coerced to the router's `ReadFn<S>`. This works in rustc. Whether Rattle accepts it is unknown. If it does not, drop `routes` and write the two-line handlers that call `respond`.
- Dialect constructs I am least sure of in Rattle are `include_str!`, `str::strip_prefix`/`strip_suffix`, closures in the example, `std::panic::catch_unwind` (used only for the duplicate-name check), and `concat!`.
- The example has a test-only route `/test/replay.js`, which returns 404 unless `CASCABEL_TEST_REPLAY=1`. With the variable set, the page also loads that script. It exists only for the browser test.

## How to run the checks

```sh
OUT=$CASCABEL_SCRATCH/client-runtime ./check-with-rustc.sh     # node tests + rustc proxy + --self-check
CHROME_LIBS=/path/to/browser-libs \
OUT=$CASCABEL_SCRATCH/client-runtime ./test/browser.sh          # headless Chromium, after the above
node test/diff.js runtime.js NAME.js NAME.trace.json               # §9, for client_js's gen_traces output
```

`check-with-rustc.sh` uses the stubs in `proxy/` for `client_expr` and `client_js` by default. `REAL=1` uses `../expr` and `../js` instead. When this was written those sibling crates were still incomplete and did not compile under the proxy: they need `Tag::Form`, and `mod examples` was missing. The headless shell on this host lacks `libnspr4`/`libnss3`, so `CHROME_LIBS` points at an extracted set that is already on disk.

## Status (honest)

**What ran:**

- **Node v24.24.0** (`node`):
  - `test/prim.js` checked the shipped `Cascabel.prim` against a BigInt reference of the server meaning. It made 10,000,014 checks over 1M seeded random pairs plus edge cases (add, sub, mul, div, rem, min, max, neg, show and pad2, and the list primitives), and found 0 mismatches and no `-0`.
  - `test/diff.js` passed on five hand-written traces: `counter` (6 steps), `counter-saturate` (3), `counter-saturate-low` (2), `stopwatch` (9) and `echo` (9). Together they cover every message of both §8 islands, an unknown tag, saturation at ±MAX, a `now` beyond −MAX, the §8 `01:02:02` case, the refresh effect, and strings with `< " & ' é` in both text and attributes. They also cover mistyped arguments, `When`, and `Each` with `push`, `removeAt` and `len`.
  - A deliberately corrupted trace made `diff.js` exit 1 with the first mismatch.
  - The expected values in the traces were written by hand. The big-number arithmetic was checked with Python. None of them came from the runtime.
- **rustc 1.98.1 proxy**: `cascabel_core` (stripped), `cascabel`, the **stub** `client_expr`/`client_js`, `client_runtime` and the example all compiled. `stopwatch --self-check` printed `client_runtime self-check: all passed`.
- **Headless Chromium** (playwright `chromium_headless_shell-1234`, `--dump-dom --virtual-time-budget=20000`) ran against the proxy-built example served by the real Cascabel server. 15/15 PASS lines came back, covering:
  - adoption kept the server's nodes
  - counter clicks patched in place
  - a click on an inner text node delegated correctly
  - Start/Stop toggled `hidden`
  - virtual-time ticks advanced the clock
  - the form's `value` property was updated
  - the refresh POST reached `/timer/stop` (the server log shows `POST /timer/stop -> 200`), and the fragment landed in the slot
  - ticks stopped after Stop
  - the slot survived later patches

**What did not run:**

- **Rattle and antt.** (Written before a compiler existed; it now compiles unproved, see `RATTLE-COMPILE.md`.) This crate has no plain-Rattle code, so it has no `specs/` or `proofs/`. The runtime's spec twin `vnode_html` belongs to `client_js`.
- **Bazel.** `BUILD.bazel` and `examples/stopwatch/BUILD.bazel` follow the repo's conventions but have never been built.
- **The real sibling crates.** Everything Rust-side ran against **stubs** of `client_expr` and `client_js`. The stub `compile` serves the hand-written fixtures, and the stub `render` is hand-coded for the two §8 islands. The JS fixtures stand in for `client_js` output, and `counter.js` is §6.1 verbatim. Once `gen_traces` exists, run `diff.js` on its output.
- **Untested paths:**
  - keyed moves in a real browser (Node covers only the `Each` serialisation)
  - `input` events and caret preservation in a browser
  - the `fail` path of a refresh
  - nested islands inside a slot
  - adoption when server and view disagree (the rebuild and slot-rescue path)

**Trusted, not proved:** all of `runtime.js` (DESIGN §5.1). The tests above are the only evidence for it.
