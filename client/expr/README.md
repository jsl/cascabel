> **Real Rattle (2026-12-18).** This crate now compiles with the real Rattle compiler in
> unproved mode (`rattle build --unproved`, no proofs, no Bazel), and its Rattle-built test
> binaries pass: run `check-with-rattle.sh`. Results and Rattle findings are in
> `../RATTLE-COMPILE.md`. Statements below that nothing was compiled by Rattle predate this.

> **Typed procedures, push and the wire (branch `next`, 2026-12-18).** This crate now carries the
> `client_expr` part of `../../DESIGN-SERVER-CALLS.md` (§2, §3, §11, §13). See "Server calls" below.
> Everything there was built with the real Rattle compiler in **unproved** mode and run; nothing is
> proved.

## Server calls: `wire`, `Call`, `Reload`, `listen` (DESIGN-SERVER-CALLS.md §2–§3)

### What was added

| Where | What |
|---|---|
| `src/wire.rt` (`pub mod wire`, plain Rattle) | `Bound`, `FieldShape`, `Shape` (`new`, `empty`, `fields`, `index_of`, `ty`), `shape_eq`, `WireCode`, `wire_code_name`, `WireIssue`, `Record` (`new`, `values`, `int`, `bool`, `str`, `ints`, `strs`), `record_json`, `ProcKind`, `ProcSig` (`new`, `name`, `kind`, `args`, `result`, `hash`, `path`), `ChanSig` (`new`, `name`, `event`, `hash`, `key`), `EVENTS_PATH`, `sig_text`, `chan_text`, `fnv1a_hex`, `MAX_FIELDS`, `MAX_STR_BYTES`, `MAX_LIST`, `ERR_*`. Extra: `wire::conforms(shape, values)`. Every function is `#[total]` (not enforced unproved). |
| `src/lib.rt`, stored form (§3.1) | `Payload::{Rec(u32), Err}`, `UnOp::{Utf8Len, IsInt, ToInt}`, `Node::{RecInt, RecBool, RecStr, RecInts, RecStrs, ErrCode, ErrIssue}`, `EffectSpec::{Call, Reload}`, `CallSpec`, `ListenSpec`, `Arg::{Rec, Err}`, `ErrArg`, `IssueText`, `MAX_CALLS`, `MAX_LISTENS`, `MAX_INT_DIGITS`. All appended after the existing variants, so no existing index moves. |
| `src/lib.rt`, builder (§3.2) | `MsgRec`, `MsgErr`, `CallArg`; `msg_rec`, `msg_err`, `rec_int/bool/str/ints/strs`, `err_code`, `err_issue`, `utf8_len`, `is_int`, `to_int`, `with_int/bool/str/ints/strs`, `call`, `reload`, `listen`. |
| `src/lib.rt`, checker (§3.3) | `CheckError::{BadCall, BadListen}` (appended); `Reload` target must be a slot (`BadEffect`); `Checked::{shapes, procs, chans, calls, call_args, listens}`. |
| `src/lib.rt`, evaluator (§3.4) | `Step.call_args` (**changed**: one field added), guarded `Call` (a false `when` is omitted), total `Rec*`/`Err*` reads, the three string operators, `active_listens`, `effects_json`; `effect_json` also renders `Reload`. |
| `src/examples.rs` (§3.6) | `save_lap_sig`, `laps_sig`, `stopwatch_laps(stop, laps)`, `echo_form`, plus `echo_sig` (the procedure `echo_form` calls). `counter`, `stopwatch`, `stopwatch_at` are untouched, byte for byte. |
| `specs/Lib.antt` | Twins `utf8_len`, `is_int_text`, `to_int_text` (wired into `SUn`/`eval_un`/`un_type` as `u_utf8_len`, `u_is_int`, `u_to_int`), `SBound`, `utf8_ok`, `conforms_field`, `conforms`, `fnv1a`, `hex16`. |
| `specs/Embed.antt` | Drafted `embed_bound`/`embed_shape` notes (comments; never checked). |
| `tests/self_check.rs` | +155 checks (259 total; the 104 old ones unchanged), `--prim-cases` gains a `#str` section, `--antt-examples` gains str_ops islands, `conforms` and hash theorems, new `--walk N`. |
| `proxy/prim_diff.js` | Checks the `#str` section against the `P.utf8len`/`P.isInt`/`P.toInt` formulas of §4. |
| `check-with-rattle.sh` | Rattle build + self-check + Node differential + antt (all `--no-cache`); last line `expr check: all passed`; exits 1 if Node or antt is missing. |
| `check-with-rustc.sh` | Also strips `src/wire.rt` for the proxy build. |

### What ran (2026-12-18, real output)

`OUT=$CASCABEL_SCRATCH/next/expr ./check-with-rattle.sh` (compiler `$RATTLE_CHECKOUT/build/rattle`, `rattle build --unproved`, every crate from source; no stubs were needed: this crate depends only on `cascabel_core` and std):

```
note: this build checks no proof, so no theorem covers it
ok client_expr self-check: 259 checks passed
prim_diff: 200196 input pairs, 2802744 operator results, 0 mismatches, 0 negative zeros (node v24.24.0)
prim_diff strings: 200035 strings (56255 integer texts), 600105 operator results, 0 mismatches, 0 negative zeros
src/Examples.antt: 266 declaration(s) admitted, 0 rejected, 0 with holes; ...
ok antt: specs/Lib.antt and the generated Examples.antt check
src/Twins.antt: 19 declaration(s) admitted, 0 rejected, 2 with holes (admitted by their signatures: --allow-holes); ...
expr check: all passed
```

- **Hash vectors** (asserted first in the self-check): `fnv1a_hex(b"")` = `cbf29ce484222325`; the save_lap text and `save_lap_sig().hash()` = `7144cc62abb20877`; the laps text and `laps_sig().hash()` = `975604f5868c7ef3`; `sig_text`/`chan_text` give exactly the §2.3 texts. The spec twin `hex16 (fnv1a …)` computes the same three hashes (plus `echo` and `"a"`) by `refl` in the generated `Examples.antt`.
- **Old behaviour unchanged:** the 104 earlier checks pass; the integer section of `--prim-cases` is byte-identical to the pre-change build; the generated AnTT data of the old islands is identical (only the import list grew).
- **Mutation checks:** with `MAX_INT_DIGITS = 16` the self-check fails (`str ops "1000000000000000"`) and `prim_diff` reports 698 mismatches on 20,000 strings. Editing one expected byte of a hash theorem, or flipping one `conforms` result, in `Examples.antt` makes antt reject it (1 rejected).
- **Rattle vs bounds-checked build:** `check-with-rustc.sh` (rustc proxy, bounds and overflow checks on) passes the same 259 checks. `self_check --walk 100000` (a 200,000-message random walk over `stopwatch_laps` and `echo_form`, with mistyped, short and huge record payloads, error payloads with random issues, unknown tags) printed 220,805 lines, byte-identical between the Rattle binary and the rustc proxy binary (8,366 call effects and 16,677 reload effects among them). This is evidence, not a proof, that the new plain code never indexes out of range on those inputs.
- **Not run:** Bazel, Chromium, any proof or `contracts` step. The crate emits no JavaScript itself (the `P` formulas live in `client_js`/`client_runtime`); the only JavaScript run here is `proxy/prim_diff.js`.

### Choices and deviations (the design was silent or I tightened it)

- `Record::new` refuses a `Str` that is not strict UTF-8 as `wrong_type` (the design only assumes decoded input is UTF-8). One issue per field: the first problem; for lists `too_many` before element bounds. A wrong value count gives `required` on `""` and then the per-field issues of the common prefix.
- `rec_*` and `err_*` also check that the handle's message really has that payload (a foreign handle is `BadHandle`, as for `arg_int`).
- `call`: a `fail` handle whose message is not `Payload::Err` is `BadCall`, but one out of range is `BadHandle`; a `when` or argument needing more than `NEED_MSG` is `BadCall` (`IllTyped`/`BadHandle` keep their names).
- `listen`: a second `listen` of any channel with the same name is `BadListen` (covers "the same channel twice" and "one name, two hashes"); a `resync` message with a payload is `BadEvent`. `chans()` is in `listen` order (one per listen).
- Check order in `finish`: … subscriptions and mount, then calls, then listens, then the view, then effects.
- `effect_json` of a `Call` (no step, so no arguments) prints `["call",K,null,OK,FAIL]`; use `effects_json` for a step.
- `effects_json`'s argument object is written from the evaluated values without checking them against the shape (`wire::push_object`): the client sends what the user typed and the server validates; `record_json` is the same writer applied to a `Record`.
- `stopwatch_laps`: view order is the old children, then `Lap` button, `<span class="laps">`, `<ol id="lap_list">` slot (so `render` takes the `entries` slot first, `lap_list` second). The call argument is the displayed elapsed time (`banked + running part` from the model's `now`). `lap_resync` is message 9 with no payload.
- `Record::new(..).unwrap()` does not compile in the Rust dialect (`WireIssue` has no `Debug`, and plain Rattle only allows the `Drop`/`Clone`/`Copy` derives): callers use `.ok().unwrap()` or `match`.

### Contracts and specs (all drafted, none proved)

- Contracts added in `src/wire.rt` (`field_issue`, `conforms`, `Record::new` with the design's text, `fnv1a_hex`) and in `src/lib.rt` (`int_text_ok`, `int_text_value`, `utf8_len_of`). Each clause is on one line (for `proxy_strip.py`). They name `specs.embed_shape`/`embed_bound`, which `specs/Embed.antt` only sketches in comments.
- The twins of the three operators and of `conforms`/`fnv1a`/`hex16` type-check and agree with the Rust code on the generated examples (9 str_ops islands, 9 `conforms` cases, 5 hashes), by `refl`. That is a differential check, not a theorem for all inputs.
- **Open:** `specs/Lib.antt`'s `SNode`/`SArg`/`step` do not model `Rec*`/`Err*` nodes, record/error arguments or guarded calls, so the `step` contract does not cover islands that use them (`--antt-examples` panics rather than emit a wrong twin for them). `well_formed` says nothing about calls or listens.

### Notes for the sibling lanes

- Exhaustive matches on `Payload`, `UnOp`, `Node`, `EffectSpec`, `Arg` or `CheckError`, and struct literals of `Step`, need the new arms/field.
- `Payload::Rec(k)` indexes `Checked::shapes()`; a `Call`'s `K` in `effects_json` is the `procs()` index (`calls()[call].proc`), and `step`'s `call_args[k]` belongs to the k-th `Call` present in `effects`.

# client_expr

> **Integration update.** This crate is now built together with the real sibling crates by the
> repo-wide `../../check-with-rustc.sh` (see the root `README.md`, Status). Since this README was
> written: `cascabel_core` has `Tag::Button`, `Tag::Form` and `VoidTag::Input`, so
> `proxy/patch_core.py` is gone; `client_runtime`'s stub crates are gone; the stopwatch example
> moved to `../../examples/stopwatch`; `cascabel_json` now escapes with upper-case hex like the
> core. Statements below about stubs, the patch script or missing tags describe the state
> before integration.

Cascabel islands as checked values (`../DESIGN.md` §4). An app builds an island (a model, messages, arms, subscriptions and a view) through `Builder`. `finish` checks it once and returns `Checked`, which is the only input that `step`, `render` and `client_js::compile` accept. Expressions are a flat arena of `Copy` nodes, and the view is a balanced token stream. Checking, evaluation and rendering are forward loops with explicit stacks bounded by `MAX_DEPTH`, and nothing recurses.

## Layout

| Path | What it is |
|---|---|
| `src/lib.rt` | The crate, in plain Rattle: §4.1 stored types (exact), `Name`, `Value`, handles, `Builder`, `finish` with every §4.4 check, the evaluator (`step`, `active_subs`), `render`, `model_json`, `effect_json`. |
| `src/examples.rs` | `examples::counter()` and `examples::stopwatch()`, exactly as in §8 (Rust dialect). The counter's nodes are t0..t6 and then the three literals. |
| `specs/Lib.antt` | The twins: `clamp`, the §6.2 operators over ℤ, `show`, `pad2`, `name_ok`, `eval_node`, `eval_all`, `step`, `active`, `render`, the typing twin `node_type`, and `well_formed` (only its node part). They are defined over spec-side data (`SNode`, `SValue`, `STok`, `SChecked`). |
| `specs/Embed.antt` | Maps Rust values to that spec data, for the contracts. A draft (see Status). |
| `proofs/Twins.antt` | Lemmas about the twins. |
| `proofs/Lib.antt`, `proofs/Invariants.antt` | The proof root and the loop invariants for a Rattle build. Drafts. |
| `tests/self_check.rs` | A test binary in the Rust dialect: `--self-check`, `--prim-cases N` and `--antt-examples`. |
| `proxy/prim_diff.js` | A Node differential test: the server's operators against the JavaScript formulas of §6.2. |
| `check-with-rustc.sh` | Runs all of the checks below. |
| `BUILD.bazel` | A `rattle_library`. Never run. |

## API

The API is exactly §4 of the design. A short version:

```rust
let mut b = Builder::new(Name::new(b"counter").unwrap());
let count = b.field_int(Name::new(b"count").unwrap());
let inc = b.msg(Name::new(b"inc").unwrap());
let t0 = b.get_int(count);
let one = b.int(1);
let next = b.add(t0, one);
let set = b.set_int(count, next);
b.on(inc.tag(), vec![set], vec![]);
let click = b.on_click(inc);
let label = b.show(t0);
let text = b.text(label);
let view = b.el(Tag::Button, vec![click], vec![text]);
let island: Checked = b.finish(view)?;              // Err(CheckError::…) otherwise
let m = island.model(vec![Value::Int(0)]).unwrap(); // typed, ints clamped
let s = step(&island, &m, &Message { tag: 0, arg: Arg::None, now: 1000 });
let html: Html = render(&island, &s.model, vec![]); // only through Html/Attrs constructors
let json = model_json(&island, &s.model);           // {"count":1}
```

Semantics follow the design:

- Ints are clamped to ±`MAX_INT` wherever they enter: literals are checked, and model values, `now` and arguments are clamped. Arithmetic saturates. `Mul` compares against `MAX_INT / |b|` and never overflows `i64`. Division truncates, `x/0 = 0` and `x%0 = 0`.
- An unknown tag leaves the model unchanged with no effects. Sets read the old model, and the last set of a field wins. A missing or mistyped argument reads as 0 or `""`. `Nth` out of range gives 0 or `""`. `RemoveAt` out of range leaves the list unchanged.
- Attributes keep declaration order. `On` renders nothing, and `Id` renders as `id`. A false `When` renders nothing. `Each` re-runs its body's token range once per element, with the item and index set. The k-th `Slot` gets `slots[k]`.

## How to run the checks

```sh
OUT=$CASCABEL_SCRATCH/client-expr ./check-with-rustc.sh
```

The script does four things, and exits non-zero if any check fails.

1. **rustc proxy build.** It strips the core and `src/lib.rt` with `../../proxy_strip.py`, patches the stripped core with `proxy/patch_core.py`, and compiles three crates with rustc (edition 2024): `cascabel_core`, `client_expr` and the `self_check` binary.
2. **`self_check --self-check`.** 104 checks:
   - §8's golden counter HTML.
   - The stopwatch's full first render and the 01:02:02 trace (start at 1000, tick at 3723500, then stop, which gives `["refresh","save","entries",-1,-1]`).
   - Mount and skew, a negative `now`, `i64::MIN` clamping, saturation at ±`MAX_INT`, and an unknown tag.
   - Rows of the §6.2 table.
   - Lists and `Each`: `each_int` and `each_str`, a `When` inside an `Each`, escaping of `<"&é>` in JSON and HTML, and `Nth` and `RemoveAt` out of range.
   - Every `CheckError` variant, including `MAX_DEPTH` and `MAX_DEPTH + 1`.
   - `Name` rules and `Checked::model` refusals.
3. **Node differential (`proxy/prim_diff.js`).** `self_check --prim-cases 200000` prints the server's results for 196 edge pairs and 200,000 pseudo-random pairs over 14 operators. Node v24.24.0 (`node`) recomputes each result with the §6.2 formulas on doubles and compares with `Object.is`.
4. **antt.** The script builds a scratch AnTT project under `$OUT/antt` that mounts the real `RattleGenerated.Prelude` and `RattleIntegers` from the Rattle checkout (read-only). It then runs three checks:
   - `specs/Lib.antt` must type-check.
   - `proofs/Twins.antt` is checked with `--allow-holes`.
   - `self_check --antt-examples` writes `$OUT/antt/src/Examples.antt`, which states one theorem per fact, each proved by `refl`. For the islands counter, counter at `MAX_INT`, two stopwatch traces, the lists island and three ops cases, the facts are:
     - `well_formed` holds.
     - The spec's `step` gives the same model and effect indices as the Rust `step`, at every message of the trace, including the unknown tag 99.
     - `render_checked` gives exactly the bytes of the Rust `render`.
     - `active` matches `active_subs`.

## What ran (2026-12-18)

- **rustc proxy:** all three crates compile with no warnings. The self-check printed `ok client_expr self-check: 104 checks passed (rustc proxy build)`.
- **Node v24.24.0:** `prim_diff: 200196 input pairs, 2802744 operator results, 0 mismatches, 0 negative zeros`.
- **antt** (`$RATTLE_CHECKOUT/build/cargo/release/antt`, standalone):
  - `specs/Lib.antt` type-checks.
  - `Examples.antt`: 144 declarations admitted, 0 rejected, 0 holes. I edited one expected byte by hand and the check rejected it with exit 1, so `refl` really computes.
  - `proofs/Twins.antt`: 19 admitted, 2 with holes (`clamp_in_range` and `clamp_identity`, stated but not proved). These are proved:
    - `x/0 = 0` and `x%0 = 0` for every `x`.
    - Saturation at both ends, truncation, the sign of the remainder, `pad2(-5)` and `show(-MAX)`.
    - The name edge cases.
    - Refusal of an ill-typed node and of a forward operand.
    - `eval_from_length`, by induction.
- **Not run:** the Rattle compiler, Bazel, Chromium. `$RATTLE_CHECKOUT/build/rattle` and `build/stage2/rattle` did not exist, so nothing here was compiled by Rattle and no contract is proved. The crate emits no JavaScript of its own, so there was nothing to run in a browser.

## Status: what is and is not established

- **Established, by the proxy and Node:** the logic matches §4, §6.2 and §8 on everything listed above.
- **Established, by antt:** the twins in `specs/Lib.antt` agree with the Rust code on the example islands and traces. This is a differential check between the code and its spec, not a proof for all inputs.
- **Not established:**
  - Rattle's own rules: linearity, `#[total]`, and the arithmetic and indexing goals. Some library calls were never checked against Rattle's library (`Vec::reverse`, `Option::is_none`, `for x in vec` by value, `&[]` as an empty slice).
  - The contracts in `src/lib.rt`. They are stated through `specs/Embed.antt`, which cannot be checked without a Rattle build because it needs the generated `types` module. The guessed constructor names in it are guesses.
  - `well_formed` in `specs/Lib.antt` states only the node part: ordering and typing. The needs, arm, subscription, view, event and effect rules are enforced by `finish` and tested, but not yet stated as a spec.
  - `render`'s main loop has no termination measure, because it jumps back at `EndEach`.
- The contract clauses differ in form from the design's §4.5 text. For example, `step` ensures `embed_step result ≡ specs.step (embed_checked c) …` instead of `result ≡ specs.step c.now …`, because the twins are defined over spec data.

## Deviations and choices the design left open

- **`cascabel_core` lacks three tags that §8 needs (integrator).** The core's `Tag` has no `Button` or `Form`, and its `VoidTag` has no `Input`; in the core, `<button>` and `<input>` exist only as `Node<InForm>`. The §4.1 enums use the core's `Tag`/`VoidTag`, so the islands cannot be expressed until the integrator adds `Tag::Button`, `Tag::Form` and `VoidTag::Input`, with their `tag_name`/`void_tag_name` arms and `IsMarkup` productions. Until then:
  - `proxy/patch_core.py` adds them only to the proxy's stripped copy of the core. `core/` was not edited, and the patch does nothing once the core has them.
  - `finish`'s `BadEffect` check matches on `Tag::Form`.
  - The `client_js` lane's proxy stub assumes the same three variants.
- **The script tag is already there.** The core already has `Html::script_src(&Href)`, which emits `<script src="…" defer></script>`, so the `Html::external_script` change requested in §7.2 seems to exist under that name.
- **Choices where §4.4 is silent:**
  - A second `on_mount` call is recorded as `DuplicateArm`.
  - An `id()` inside an `Each` is `DuplicateId`, since it would repeat once per item.
  - A subscription or mount message with a payload is `BadEvent`.
  - `ok`/`fail` tags out of range are `BadHandle`.
  - `arg_int`/`arg_str` with a handle whose message has the wrong payload (a foreign handle) is `BadHandle`.
  - An `Each` body may be one `Open … Close` element or one `Void` element.
- **Error precedence:** `TooLarge`, then the first error the builder recorded, then names, nodes, arms, subscriptions and mount, view, and effects.
- **Model values:** `Ints` elements are clamped too, both in `Checked::model` and when a field is read.
