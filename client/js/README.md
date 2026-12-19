> **Real Rattle (2026-12-18).** This crate now compiles with the real Rattle compiler in
> unproved mode (`rattle build --unproved`, no proofs, no Bazel), and its Rattle-built test
> binaries pass: run `check-with-rattle.sh`. Results and Rattle findings are in
> `../RATTLE-COMPILE.md`. Statements below that nothing was compiled by Rattle predate this.

> **Procedures, channels, payload reads (DESIGN-SERVER-CALLS.md §4), 2026-12-18.** This round
> adds the `client_js` part of typed procedures and server push. Built and run only with the
> real Rattle compiler, unproved (`rattle build --unproved`); see "Server calls: what ran" below.
> Nothing new is proved except 20 `refl` facts about the spec of the new primitives.

## Server calls (DESIGN-SERVER-CALLS.md §4)

What `compile` emits now, in addition to the above:

- **Operators**: `Utf8Len` → `P.utf8len(tA)`, `IsInt` → `P.isInt(tA)`, `ToInt` → `P.toInt(tA)`.
- **Payload reads** (total): `RecInt(f)` … `RecStrs(f)` → `P.fint(p, "f")` … `P.fstrs(p, "f")`,
  `ErrCode` → `P.ecode(p)`, `ErrIssue(f)` → `P.eissue(p, "f")`. Field names go through `Js::string`.
- **`procs`**: `[{n: "NAME", u: "/_cascabel/rpc/NAME", w: 0|1, s: "HASH", dec: function (v) {...}}, ...]`
  in `Checked::procs()` order; `u` is `ProcSig::path()`, `s` the hash, both string literals.
- **`chans`**: `[{n: "NAME", s: "HASH", dec: ...}, ...]` in `Checked::chans()` order.
- **`dec`**, the compiled reply validator:
  `return ((P.vRec(v) && P.vInt(v, "f", MIN, MAX)) && ...) ? {f: v.f, ...} : null;`, one test per
  field in shape order (`vInt`, `vBool`, `vStr`, `vInts`, `vStrs`), then an object literal that
  copies only the declared fields (member rule: `v.f` or `v["f"]`). An empty shape gives
  `(P.vRec(v) ? {} : null)`. The list validators were not cut.
- **Effects** in `update`: `(tW ? ["call", K, {field: tN, ...}, OK, FAIL] : null)` with `K` the
  `procs()` index (not the `calls()` index) and the arguments in the procedure's shape order,
  whatever order the builder got them in; `["reload", "TARGET", "/href", OK, FAIL]`.
- **`listens`**: `function (m) { consts; return [[K, tA, TAG, RESYNC], ...]; }`, `K` the
  `chans()` index; declares its reached nodes as `subs` does.
- `procs`, `chans` and `listens` are emitted **only when non-empty**, so `counter.js`,
  `stopwatch.js` and `notes.js` are byte-identical to the previous run (checked with `REF=`), and
  `proofs/PrintCounter.antt` still holds.
- Reachability: `update`'s roots are the set values plus each call's `when` node and argument
  nodes; `listens`' roots are the `active` nodes.
- New structured `Js` constructors, still none from raw bytes: `guarded(when, effect)` (the
  conditional effect), `field_test(prim, name, nums)` (one `P.vKIND(v, "f", ...)` test),
  `reply_member(name)` (`v.f`), keywords `p` and `v`. Bounds print exactly, up to ±9007199254740991.
- Every `match` on `UnOp`, `Node`, `EffectSpec` is exhaustive again; a malformed `Checked` (a call
  or procedure index out of range) gives `null` in place of the effect, not a crash.

### Tests

- `tests/gen_traces.rs` writes, besides the six old traces (unchanged, byte-identical):
  - `stopwatch_laps.{js,trace.json,dec.json}` (`examples::stopwatch_laps`, §9.2): the lap call,
    record replies (one mistyped), an error reply, an error where a record is due, channel
    events, resync, a reload effect, the `listens` column;
  - `echo_form.{js,trace.json,dec.json}` (`examples::echo_form`): 14 number-like and 14
    text inputs, each pair submitted both ways round, so guarded calls fire and do not fire;
    error replies with issues on fields and the base. Its messages are found by payload kind
    (the two `Str` inputs, the first plain message, the record and error messages), so the
    trace works with either lane's `echo_form`;
  - `feed.{js,trace.json,dec.json}`, an island built in the test: every `Rec*`/`Err*` read, all
    five validator kinds, an empty shape, a read procedure, two guarded calls in one arm (one
    fires), arguments given out of shape order, a field named `constructor`, reloads with and
    without tags, and two listens whose `active` changes with the model.
  - A trace step gains `"listens":[...]` **only for an island that listens** (so old traces stay
    byte-identical); `msg.arg` is the record's JSON object or `{"e":CODE,"i":[...]}`; `effects`
    is `effects_json`.
  - `NAME.dec.json`: the `procs`/`chans`/`listens` tables taken from `Checked`, a default model,
    and validator cases (edge values in and out of every bound, multi-byte strings at the byte
    cap, wrong types) with `ok` = whether `wire::Record::new` accepts them.
- `proxy/replay.js` drops `null` effects before comparing, and compares the `listens` column.
- `proxy/dec_check.js` (new): the tables match `Checked`; `dec(v) !== null` exactly when
  `Record::new` accepted; accepted values come back equal; plus JS-only cases (extra key kept
  out, each key missing, fields only on the prototype, non-objects, fractions, unsafe integers,
  NaN, a `__proto__` key; `Object.prototype` is not polluted).
- `proxy/stub_runtime.js` has the §4 `P` functions and `listens`, so the replay runs before the
  runtime lane lands. The new traces are replayed against `client/runtime/runtime.js` only if it
  has them (it did in this run).
- `check-with-rattle.sh`: `CLIENT_EXPR=` selects the `client_expr` root; with `REF=`, every file of
  the reference must be byte-identical and new files are listed; the last line is
  `js check: all passed`.

### Specs

- `specs/Js.antt`: 16 new `Prim`s (`p_utf8len` … `p_vstrs`) with `prim_name` and `prim_apply`
  meanings (§3.4 / §4 over ℤ and UTF-8 bytes: own properties, `isSafeInteger`, first matching
  issue, byte caps); `JListen`/`JListens`/`js_listens`, `active_column`, `drop_nulls`,
  `fired_effects`. `JProg` and `print` are unchanged.
- `proofs/Examples.antt`: 20 new `refl` facts about them (e.g. `utf8len "é€😀" = 9`,
  `isInt` of 15 vs 16 digits, `toInt "-007" = -7`, `fint` of a string or unsafe integer = 0,
  `eissue` takes the first issue on its field, `fired_effects` drops `null`).
- `proofs/Agreement.antt`: `agree_calls` (fired effects of `update`, nulls dropped, equal
  `effects_json` of `step`) and `agree_listens` (`listens`' active column equals
  `active_listens`) and `lower_listens`, as **stated holes, not checked**.

### Server calls: what ran (2026-12-18)

| What | Result |
|---|---|
| `OUT=$CASCABEL_SCRATCH/next/js/run CLIENT_EXPR=$CASCABEL_SCRATCH/next/js/stub/client_expr/src/lib.rt REF=$CASCABEL_SCRATCH/next/js/ref ./check-with-rattle.sh` | `js check: all passed`. Built against **the stub** `client_expr` (§2–§3, written by this lane in scratch; never in the repo). |
| Same without `CLIENT_EXPR` (the repo's `client/expr`, the client_expr lane's **uncommitted, in-progress** code at the time) | `js check: all passed`. |
| `REF=$CASCABEL_SCRATCH/next/js/ref` (this crate before the change, built and run first) | `counter.js`, `stopwatch.js`, `notes.js`, the six traces and `escape_check.js` byte-identical. |
| Replays | stub runtime and `client/runtime/src/runtime.js` (the runtime lane's in-progress copy): `stopwatch_laps` 15 steps, `echo_form` 120, `feed` 20; dec cases 43 / 23 (33 with the stub's `echo_form`) / 92. The runtime lane's own `test/diff.js` also passes on the three new traces. |
| Hashes in the emitted `stopwatch_laps.js` | `save_lap` `7144cc62abb20877`, `laps` `975604f5868c7ef3` (the §2.3 vectors). |
| Mutations (copies of the emitted files / stub runtime) | caught: a `vInt` bound, an extra copied field, a `vStrs` byte cap, `K` 0→1, a removed guard, a swapped `active`, an `eissue` field, a reload tag, `utf8len` of a surrogate pair 4→3, `isInt` 16 digits, own-property test replaced by `in`, a wrong `resync` tag and a wrong hash (both by the table check). |
| `OUT=$CASCABEL_SCRATCH/next/js/specs ./check-specs.sh --no-cache` | Js.antt 185 admitted, Examples 37, Safety 4, PrintCounter 3; 0 rejected, 0 holes. Changing two expected values in Examples is rejected. |
| `check-with-rustc.sh`, `BUILD.bazel` | **Not updated, not run.** `proxy/client_expr_stub.rs` predates the new surface. |
| Contracts, `#[total]` on the new functions | Drafted, unchecked (unproved build). |

### Open problems found in this round

1. `P.fints`/`P.fstrs` test only "an own array" (§4 table); the server's `RecInts`/`RecStrs` also
   test the element type. A record whose list holds the wrong element type reads differently.
   It cannot happen after `dec` (which checks elements), so the traces leave it out; tightening
   the two `P` functions would close it.
2. `-0`: `JSON.parse('{"n":-0}')` passes `P.vInt` (`Number.isSafeInteger(-0)`), and `dec` copies
   `-0` into the model. The server never writes `-0`, but a validator that refuses or normalises
   it (`+ 0`) would make "no -0 in a model" hold for hostile replies too.
3. Unproved plain Rattle has no bounds checks: `src/lib.rt` reads every table through
   `range_end`/explicit tests, as before, but only a proof makes that a guarantee.

# client_js: islands compiled to JavaScript

> **Integration update.** This crate is now built together with the real sibling crates by the
> repo-wide `../../check-with-rustc.sh` (see the root `README.md`, Status). Since this README was
> written: `cascabel_core` has `Tag::Button`, `Tag::Form` and `VoidTag::Input`, so
> `proxy/patch_core.py` is gone; `client_runtime`'s stub crates are gone; the stopwatch example
> moved to `../../examples/stopwatch`; `cascabel_json` now escapes with upper-case hex like the
> core. Statements below about stubs, the patch script or missing tags describe the state
> before integration. `check-with-rustc.sh` now uses the real `client_expr` by default;
> `CLIENT_EXPR=stub` selects `proxy/client_expr_stub.rs`, kept as an independent second evaluator.

Crate `client_js` turns a checked island (`client_expr::Checked`) into the JavaScript file of
`../DESIGN.md` §6.1, served as `/_cascabel/islands/NAME.js`. The crate is plain Rattle
(`src/lib.rt`) with AnTT specs and proofs. The test binary `tests/gen_traces.rs` is in the Rust
dialect.

**Nothing here has been compiled by a Rattle compiler or built with Bazel.** All runs went through
the rustc proxy (with contracts and ghost fields stripped), Node v24.24.0, or the standalone
`antt` checker. The "Status" section below lists what ran and what did not.

## API (DESIGN.md §5)

```rattle
#[derive(Drop)] pub struct Js { bytes: Vec<u8>, ghost printed: { specs.Printed bytes } }
impl Js { pub fn as_bytes(&self) -> &[u8]; pub fn into_bytes(self) -> Vec<u8> }
#[total] pub fn push_js_string(out: &mut Vec<u8>, text: &[u8])   // ensures out.new ≡ out.old ++ "\"" ++ js_escape text ++ "\""
#[total] pub fn compile(c: &Checked) -> Js                      // ensures specs.Agrees c.now result
```

- **`Js` has no constructor that takes raw bytes.** Inside the crate, `pub(crate)` constructors
  build structure: `int`, `bool`, `string`, `temp`, `keyword`, `member`, `arg_int`, `arg_str`,
  `prim`, `infix`, `not`, `cond`, `array`, `prop`/`field_prop`/`object`, `const_decl`, `ret`,
  `case`, `switch_on_tag`, `function`, `map`, `program`, `append`/`seq`.
  - Bytes from the island reach the output only through `push_js_string`, inside a literal.
    That covers strings, ids, hrefs, the island's name, and the names of tags, attributes,
    flags and events.
  - Field names are the only exception. They are written bare (`m.count`, `{count: …}`) only if
    they pass `is_js_ident` (`a-z`, then `a-z 0-9 _`, at most 32 bytes). Otherwise they are written
    as `m["…"]` or as a computed key `["…"]: …`, which can never set `__proto__`.
  - Every other byte is a `&'static` fragment of this crate.
- **`js_escape`** is exactly §5:
  - `"` becomes `\"` and `\` becomes `\\`.
  - Bytes below 0x20, 0x7F, `<`, `>` and `&` become `\u00XX`, in upper-case hex.
  - Every other byte, including bytes ≥ 0x80, is unchanged.
- **`compile`** has no recursion. Each pass is a forward loop:
  - **Reachability.** One backward marking loop per function. The roots are:
    - `update`: the values of all sets.
    - `subs`: the `active` nodes.
    - `view`: the nodes named by tokens and attributes. A text child that is a string literal is
      inlined and is not a root.
    - Each `Each` callback: its body's nodes.

    The operands of a marked node are marked. An operand that is not smaller than its node is
    ignored, not followed.
  - **Declarations.** `const tI = RHS;` for each marked node, in index order, with the
    right-hand side from the §6.2 table. Operands are always `tJ`.
    - The top of `view` declares the marked nodes with no item or index bit.
    - An `Each` callback declares only those that have one.
  - **`update`.** A `switch (tag)` with one `case` per arm. Each case returns
    `[{every field, in field order}, [effects]]`. The last `Set` of a field wins, unset fields
    are `m.NAME`, and `default: return [m, []];`.
  - **`view`.** One forward loop over the tokens, with an explicit stack of frames: element,
    `When`, `Each`, and a root. `When` becomes `(tC ? [...] : null)`. `Each` becomes
    `tL.map(function (item, index) {...; return {k: K, n: ELEM};})`.
  - **`subs`.** `[[ms, tA, tag], ...]`.
  - **The file.** `"use strict";` and then the IIFE wrapper `(function (C) { const P = C.prim; C.define(...); })(Cascabel);`.
  - **Totality.** Every table read is bounds-checked, and ranges are cut with `range_end`, so the
    code does not rely on `well_formed` to avoid panics. A malformed `Checked` gives wrong output,
    not a crash.

The output for the §8 counter (`compile(examples::counter())`) is the text of §6.1, except for
whitespace.

## Files

| Path | What |
|---|---|
| `src/lib.rt` | The crate. |
| `specs/Js.antt` | The JS subset as data: `JVal`, `JExpr`, `JDecl`, `JChild` (the vnodes of §6.3), `JProg`, `js_eval`/`run_decls`/`js_update`/`js_view`/`js_subs`, `VNode` + `vnode_html` (twin of the runtime's `html`), §6.2 integer meanings over ℤ (`clamp`, `tdiv`, `trem`, `decimal`, `pad2`), `js_escape`, `js_ident`, `print : JProg → List ℕ` (the exact bytes `src/lib.rt` emits), `Printed`. Imports only AnTT `std`/`native`. |
| `specs/Agrees.antt` | `embed`, `lower` (a hole), `Agrees c bytes = bytes ≡ print (lower c)`. Names client_expr's specs. **Not checked.** |
| `specs/Lib.antt` | Re-exports both. |
| `proofs/Safety.antt` | The literal lemma of §5, **proved**. |
| `proofs/Examples.antt` | 17 facts about the spec on concrete inputs, proved by `refl`. |
| `proofs/PrintCounter.antt` | Generated by `proxy/gen_print_counter.py`. Claims `print counter_prog ≡` the bytes that `compile` produced for the counter, **proved** by `refl`. |
| `proofs/Agreement.antt` | The theorem statements of §5.1 (`agree_node`, `agree_step`, `agree_view`, `agree_subs`, `compile_agrees`). Holes. **Not checked.** |
| `tests/gen_traces.rs` | `gen_traces OUTDIR`: writes `NAME.js` and the §9 traces for `counter`, `stopwatch` and a third island `notes`, which it builds through the public builder. |
| `check-with-rustc.sh` | The rustc-proxy check (below). |
| `check-specs.sh` | The standalone `antt` check (below). |
| `proxy/` | Proxy-only helpers, not deliverables. See the list after this table. |
| `BUILD.bazel` | `rattle_library(client_js)` and `rattle_binary(gen_traces)`. **Never run.** |

The `proxy/` helpers:

- `client_expr_stub.rs`: a stand-in for `client_expr` (§4), written before the real crate existed.
- `stub_runtime.js`: the 20-line-style stub of `Cascabel.prim`/`define` and pure `html`.
- `replay.js`: a trace replayer with the same checks as §9's `diff.js`.
- `self_check.rs`, `escape_check.js`: tests of the string escape.

`notes` (in `gen_traces.rs`) covers what the §8 examples leave out:

- a `Str` field with `<`, `"`, `&`, `'`, `\`, a control byte, U+2028 and non-ASCII text;
- `each_str` with `Key::Index` and item and index nodes;
- `When`;
- `on_input` (mode 1);
- `push`, `remove_at` and `nth` with out-of-range and negative indices;
- `len`, `is_empty` and `concat`;
- an argument of the wrong type for `ArgInt`/`ArgStr`.

## How to run the checks

```sh
cd $CASCABEL_ROOT/client/js
OUT=$CASCABEL_SCRATCH/client-js ./check-with-rustc.sh                        # stub client_expr
CLIENT_EXPR=real OUT=$CASCABEL_SCRATCH/client-js-real ./check-with-rustc.sh  # the real client/expr crate
OUT=$CASCABEL_SCRATCH/client-js ./check-specs.sh --no-cache                  # standalone antt
```

`check-with-rustc.sh` takes these steps:

1. It strips `core` and `client_js` with `../../proxy_strip.py` and applies `proxy/patch_core.py`.
2. It compiles everything with rustc, using either the stub or the real stripped `client_expr`.
3. It runs `self_check`.
4. It runs `gen_traces` into `$OUT/traces`.
5. With Node present, it does the following:
   - loads the escape literal and compares code units;
   - runs `node --check` on every island file;
   - prints the counter's HTML under the stub runtime;
   - replays every trace against `proxy/stub_runtime.js` and against `../runtime/runtime.js` if
     that file exists.

The script reads the sibling crates and never writes outside `$OUT`.

## Status: what actually ran (2026-12-18)

| Claim | Status | How |
|---|---|---|
| The crate compiles (as Rust) | rustc proxy only | `proxy_strip.py` and then rustc 1.98.1 (`--edition 2024`). No warnings in `client_js`. Compiled against the stub, and also against the **real** `client/expr/src/lib.rt` (stripped, read-only copy). Never compiled with Rattle: no `build/rattle` or `build/stage2/rattle` existed. |
| `push_js_string` is §5's escape | Tested (rustc proxy) | `self_check`: 7 exact cases, the safety property on all 256 single bytes and on 200 000 pseudo-random strings. |
| A literal round-trips through a JS engine | Ran (Node) | The 128 ASCII bytes plus `é😀` and U+2028 give the same 132 UTF-16 code units in Node v24.24.0. |
| The counter's file prints §8's HTML | Ran (Node) | Under the stub runtime: `<div class="counter"><button>-</button><span class="count">0</span><button>+</button><button disabled>reset</button></div>`. The file is §6.1 apart from whitespace. |
| Server and compiled JS agree on traces | Ran (Node + rustc proxy) | The six traces are listed after this table, 47 steps in all. Each was replayed against `proxy/stub_runtime.js` and against the runtime lane's `runtime.js`, both with my `replay.js` and with their own `test/diff.js`. All pass. |
| Mutation check | Ran | Changing `P.sub` to `P.add` in `counter.js`, or one digit of a trace, makes the replay fail. |
| `print` (spec) = `compile` output, on the counter | **Proved** (`antt`, `refl`) | `proofs/PrintCounter.antt`. Changing one byte of the expected text makes it fail. `lower` is hand-written for this one island. |
| Literal safety lemma (§5) | **Proved** (`antt`) | `js_escape-safe : lit_safe false (js_escape text) ≡ true`, by induction with `grind` for the byte step. A spec mutation that stops escaping `<` makes `grind` fail. Checked with `--no-cache` and the `nat` native extension enabled, which is trusted. |
| Spec well-typed and meaning what we say | Checked (`antt`) | `specs/Js.antt`: 151 declarations admitted, 0 rejected, 0 holes. `proofs/Examples.antt`: 17 `refl` facts (escape, `tdiv`/`trem` of negatives, `x/0`, clamp at MAX+1, `pad2`, `nth`/`removeAt` out of range, `vnode_html`). |
| `Agrees`, `lower`, the four agreement theorems | **Not checked; holes** | `specs/Agrees.antt` and `proofs/Agreement.antt` name client_expr's specs. Those exist now but differ in shape (next section). |
| Contracts and `#[total]` in `src/lib.rt` | **Drafted, never run** | No Rattle compiler. There is no `proofs/Invariants.antt` (loop invariants and measures) and no `proofs/Lib.antt` tactic line. |
| `BUILD.bazel` | **Never run** | |
| Headless Chromium | **Not run** by this lane | The runtime lane owns the browser test. |

The six traces:

| Trace | Steps |
|---|---|
| `counter` | 9 |
| `counter-saturate` | 4 |
| `counter-saturate-low` | 4 |
| `stopwatch` | 11 |
| `stopwatch-skew` | 5 |
| `notes` | 14 |

Taken together they cover every message of both islands, an unknown tag, saturation at
±MAX_INT, negative and huge `now`, the refresh effect, and late ticks.

The traces from the stub evaluator and from the real `client_expr` evaluator are **byte-identical**. (As of 2026-12-18 this no longer holds for `stopwatch.js`: the node numbering has drifted, the meaning has not, and replay still passes. See `../RATTLE-COMPILE.md`.)
These are two independent implementations. Their `stopwatch.js` differs only in node numbering,
because the two builders take a different order. The runtime lane's own fixtures
(`counter*.trace.json`, `stopwatch.trace.json`) also pass against this crate's compiled files.

## Deviations and open problems

1. **`Tag`/`VoidTag` lack `button`, `form` and `input`.** cascabel_core's `Tag` has no
   `Button`/`Form`, and `VoidTag` has no `Input`. The §8 examples need all three. The proxy adds
   them to a stripped copy only (`proxy/patch_core.py`, the same edit as client_expr's). The
   integrator has to decide this in `core/`. The core now also has `Html::script_src(&Href)`,
   which may already cover §7.2's `external_script`.
2. **Two integer types in the specs.** `specs/Js.antt` uses `native.Int`'s ℤ so it can be
   checked standalone. client_expr's specs and Rattle's contracts use `RattleGenerated.Prelude`'s
   ℤ. These are different types, so the contract `push_decimal … ensures out.new ≡ … specs.decimal n`
   will not elaborate as written. `embed` needs a conversion, or Js.antt has to move to the
   Prelude's ℤ, which can only be checked inside a Rattle build.
3. **The specs disagree in shape.** client_expr's specs have no `Checked` record (`eval_node`,
   `render` and the rest take raw lists). `specs/Agrees.antt` and `proofs/Agreement.antt` assume a
   `Checked`, `Model`, `well_formed`, `jenv` and `embed_*` that do not exist. They are statements
   only.
4. **`map` is not a `JExpr`.** §5.1 sketched it as one. Here an `Each` is the vnode child
   `c_each` (the only place `.map` is emitted), which keeps `js_eval` structural.
5. **`Agrees` is stated over bytes.** The contract writes `specs.Agrees c.now result`, as in the
   design. Whether a clause can see a `Js`'s private bytes as `result` is untested.
6. **The `Printed` ghost invariant is not established.** It is defined as a syntax-directed
   family (`f_expr`, `f_decls`, `f_child`, `f_update`, `f_prog`, `f_append`), but no constructor
   proves it.

## Trusted, not proved (DESIGN.md §5.1)

- A real engine runs `print p` as the spec's `js_eval` (`js_update` / `js_view` / `js_subs`)
  says. The spec is meant to be faithful to ECMAScript for this subset, over ℤ rather than
  doubles.
- The primitives in `runtime.js` compute the §6.2 integer functions on IEEE doubles. Within
  ±(2^53 − 1) this is evidenced by the Node traces and the design's 15M-case BigInt check.
- UTF-8 strings on the server correspond to JS strings in the browser (valid UTF-8 only).
- `runtime.js` itself: the patcher, events, timers and fetch.
- `JSON.parse` of `model_json`.
- The `nat` native extension of `antt`, which the proofs above ran with.

The differential traces are the evidence for these.
