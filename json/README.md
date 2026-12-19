# cascabel_json

> **Real Rattle update (2026-12-18).** The stage-2 Rattle compiler now builds this crate
> **unchanged** with `rattle build --unproved`; the Rattle-built self-check passes all 281 036
> checks, and `broken/early_return.rt` is **refused** with three linearity errors
> ("a value that can't be dropped is lost here"). Run `./check-with-rattle.sh`. Proofs are still
> unchecked, and an unproved build has no run-time bounds or overflow checks in plain Rattle.
> Details, timings and every finding: [RATTLE-COMPILE.md](RATTLE-COMPILE.md). Parts of the
> status text below predate this.

> **Integration update.** The server now uses this crate: `cascabel::json` re-exports `decode`,
> `Limits`, `Value` (= `Json`) and friends, `Cx::json()` decodes a request body with the default
> limits (415 for another content type, 400 with kind and offset), and `Response::json_value`
> writes a value with `encode`. The encoder's `\u00XX` escapes now use upper-case hex
> (`hex_digit` in `src/lib.rt` and `specs/Grammar.antt`), so it really matches
> `cascabel_core::push_json_string` byte for byte; it did not before (lower case). The specs and
> the four proof files were re-checked with antt after the change. The repo-wide
> `../check-with-rustc.sh` builds and self-checks this crate with the others.

A hardened JSON decoder (RFC 8259) and its matching encoder, written in plain Rattle as
crate `cascabel_json`. It is part of the Cascabel spike. It was built to rule out, by
types and contracts, the class of bug behind the December 2026 V8 `JSON.parse`
vulnerability. In that bug, rejecting deeply nested malformed input returned early on an
error path, left the parser's continuation stack inconsistent, and corrupted memory.

**Status: experimental spike.** No Rattle compiler was available during this work, so
nothing here has been built or proved by Rattle. Here is what was actually run:

- `antt` type-checked the specs and some of the proofs.
- rustc compiled the logic through a proxy, and a self-check ran on it.

See [Status](#status) for the exact list.

## Layout

| Path | What it is |
|---|---|
| `src/lib.rt` | The crate. Plain Rattle (no dialect), with every public function `#[total]`. It holds the decoder, the encoder, `Number` with checked i64/u64 conversion, and `dispose`. |
| `specs/Grammar.antt` | The AnTT spec. It covers the JSON value type `JValue`, the grammar as an inductive relation (`Val`, `Elems`, `Membs`), numbers, escapes with surrogate pairs, strict UTF-8, `Limits`, `Accepts`, `Rejects` and the encoder `encode`. It imports only AnTT's `std` and `native`. |
| `proofs/Examples.antt` | 17 facts about the spec on concrete inputs, proved by computation. Example: `[1]` is accepted as the array of the number 1. |
| `proofs/Strings.antt` | Proved: `encode_string s` is a string literal that decodes back to `s`. |
| `proofs/Encoder.antt` | Proved: the encoder's text is accepted as the value it encodes. |
| `proofs/RoundTrip.antt` | The round-trip theorem `decode_encode`. It is proved from `round_trip` (proved) and `unambiguous` (**open**). |
| `proofs/Invariants.antt`, `proofs/Lib.antt` | Loop invariants, measures and the default tactic for the crate's generated goals. **Drafted and never run.** |
| `broken/early_return.rt` | A deliberately broken variant that the type system must reject. Rattle does (3 linearity errors); `check-with-rattle.sh` asserts it. |
| `tests/selfcheck.rs` | The self-check corpus, fuzzer and reference decoder, run through the rustc proxy. |
| `demo/main.rs` | A small Rust-dialect program over the crate. |
| `check-with-rustc.sh`, `proxy_strip.py` | The rustc proxy. It handles multi-line clauses, `ghost` blocks and `impl Model`, and runs the self-check and the demo. |
| `build.sh` | The unproved Rattle build of the crate and the demo. It follows `../build.sh`. |
| `check-with-rattle.sh` | Real Rattle, unproved: builds and runs the self-check and demo, builds the bench, and requires `broken/early_return.rt` to be refused with exactly 3 linearity errors. |
| `bench/main.rs` | Decode/encode throughput on a ~1 MB document, and a 1 000 000-rejection loop for watching memory. Not part of the crate. |
| `RATTLE-COMPILE.md` | What real Rattle said: findings, mutants, timings, sizes. |
| `BUILD.bazel` | `rattle_library(name = "cascabel_json")`. |

## API

```rust
pub fn decode(input: &[u8]) -> Result<Json, Error>                  // default Limits
pub fn decode_with(input: &[u8], limits: Limits) -> Result<Json, Error>
pub fn encode(value: &Json) -> Vec<u8>                              // no whitespace
pub fn push_string(out: &mut Vec<u8>, text: &[u8])                  // one JSON string
pub fn dispose(value: Json)                                         // frees any depth, constant stack

pub enum Json { Null, Bool(bool), Number(Number), Str(Vec<u8>), Array(Vec<Json>), Object(Vec<Member>) }
pub struct Member { pub key: Vec<u8>, pub value: Json }
pub struct Number { /* private: exact RFC 8259 text, ghost invariant number_ok */ }
impl Number { parse, from_u64, from_i64, text, as_u64, as_i64 }

pub struct Limits { pub max_depth, pub max_input, pub max_number_len, pub max_container_len, pub duplicate_keys }
pub enum DuplicateKeys { Reject, KeepAll }
pub struct Error { pub offset: usize, pub kind: ErrorKind }   // offset ≤ input length
```

`Limits::new()` gives these defaults:

| Limit | Default |
|---|---|
| `max_depth` | 64 |
| `max_input` | 1 MiB |
| `max_number_len` | 64 bytes |
| `max_container_len` | 65 536 |
| `duplicate_keys` | `Reject` |

Each limit has a `with_*` setter.

**Policies:**

- **Numbers** keep their exact text, with no floats and no rounding. `as_u64` and `as_i64` are checked conversions of integer-form text only, so `1e2` and `1.0` give `None`, and `-0` gives `Some(0)` for i64.
- **Strings and keys** are decoded bytes, and a decoded one is always valid strict UTF-8.
- **Duplicate keys** are compared as decoded bytes, so `"a"` equals `"\u0061"`. With `Reject` (the default), the error points at the first member that repeats an earlier key. With `KeepAll`, every member is kept in order.
- **Trailing data** is refused: only whitespace may follow the value.
- **Whitespace** is RFC 8259's four bytes. A BOM or a form feed is an error.

**The encoder** escapes exactly as `cascabel_core::push_json_string` does, so it matches `server/src/json.rs`:

- `"` and `\` are escaped.
- Control bytes are escaped. `\n`, `\r` and `\t` use their short forms; the rest use `\u00XX`.
- `<`, `>`, `&` and DEL are escaped as `\u00XX`, so the output is safe inside HTML.
- Every other byte passes through.

The spec's `json_escape` is a copy of core's `specs.json_escape`.

Differences from the server's `Json`:

- Numbers are a single exact-text `Number`, not `Int`/`UInt`/`Float`. Use `Number::from_i64` or `Number::from_u64`.
- Strings are `Vec<u8>`.

## How the bug class is ruled out

1. **No recursion on input structure.**
   - `decode_with` is one loop over the input, with an explicit `Stack` of open containers.
   - The encoder (`encode`), the freeing code (`dispose`) and the duplicate-key sort are iterative too.
   - Contracts never rule out stack overflow, so this is by construction.
   - The self-check decodes, encodes and frees a 200 000-deep document on a thread with a 256 KiB stack. It also refuses a malformed 200 000-deep document at the right offset on that same thread.
2. **Bounds are in the contract.**
   - `Accepts lim input v` (in `specs/Grammar.antt`) includes `length input ≤ max_input`, `depth v ≤ max_depth`, and the per-node limits in `ok_nodes`: number text length, container length, and distinct keys under `Reject`.
   - A document over any bound is outside `Accepts`, so the decoder must refuse it.
   - The stack's ghost invariant is `length frames ≤ limit`.
3. **Stack frames are linear.**
   - `Frame` (`Array`, `Object`, and `Member` for a pending member) is neither `Drop` nor `Copy`.
   - `Stack` holds a `Vec<Frame>`, so it is linear too.
   - Every path out of `decode_with` must hand the stack to one of two methods:
     - `Stack::finish`, which `requires { frames ≡ [] }`;
     - `Stack::unwind`, which pops every frame and passes it to `discard`. `discard` destructures each frame and drops its contents.
   - All error paths go through `fail(stack, offset, kind)`, which takes the stack **by value**.
   - A popped frame must be pushed back, closed into a value, or discarded.
   - When `push` refuses at the depth bound, it returns the frame as `Err(frame)`, and the caller must consume it.
4. **LIFO only through `push`/`pop`.** No other code touches `frames`. The contracts are:
   - `push`: `Ok → frames.new ≡ frames.old ++ [frame]`, and `Err back → back ≡ frame × unchanged × full`.
   - `pop`: `Some f → frames.old ≡ frames.new ++ [f]`, and `None → frames.old ≡ []`.
5. **The error contract:**

   ```
   ensures accepted { (v : JValue) → result ≡ Ok v → Accepts limits input.now v }
   ensures rejected { (e : Error) → result ≡ Err e → (e.offset ≤ length input.now) × Rejects limits input.now }
   ```

   - `Rejects` says that **no** value at all is accepted.
   - No partial value can escape in two senses:
     - By type: `Err` carries only an `Error`, which is an offset and a kind.
     - By linearity: every frame was discarded, together with the values inside it.

### What Rattle checks, and what the rustc proxy can't

`broken/early_return.rt` holds three deliberately broken functions written against the same design:

1. **The V8 shape.** It returns `Err` on a too-deep input without unwinding the stack. The linear `stack` goes out of scope at the `return`.
2. **A mismatched close.** It matches the popped frame with `Some(_)` and returns an error, so the linear `Frame` is neither bound nor consumed.
3. **A frame popped "to look".** It returns early before pushing the frame back, so the linear `top` goes out of scope.

Per GUIDE.md, linear values that go out of scope are refused at type checking. That also holds in `rattle build --unproved`, which skips proofs but not types.

**This rejection has not been observed.** No Rattle compiler binary existed during this work: `build/rattle` and `build/stage2/rattle` were absent because the bootstrap was still running. The rustc proxy **accepts** `broken/early_return.rt` (checked: `proxy_strip.py` on it, then `rustc --crate-type lib` exits 0). rustc lets any value drop silently, and that is exactly the gap. The self-check can't test linearity either.

A proved Rattle build would add these guarantees on top of linearity:

- **Totality.** It needs the measures in `proofs/Invariants.antt`. The main loop's measure is `length input - pos`, and `step`'s contract says every `Continue` or `Complete` moves past `pos`.
- **No panics.** Every index, `+`, `-` and `as` is an obligation.
- **The `accepted` and `rejected` clauses.**

## The spec and the round trip

`specs/Grammar.antt` defines the following:

- **Values.** `JValue`, `JItems` and `JMembers` form a `mutual` block. This is the model of `Json`, through `impl Model for Json`.
- **Numbers.** `number_ok` is a state machine over the bytes, one structural function per grammar state.
- **Strings.**
  - `char_step` reads one raw byte or escape.
  - `unicode_escape` and `low_after` handle `\uXXXX`. A high surrogate must be followed by `\u` and a low one, and a lone low surrogate is refused.
  - `unescape` decodes a string body. It is fuel-based, with the body's length as the fuel.
  - `valid_utf8` is strict Unicode Table 3-7: no overlong forms, no encoded surrogates, nothing above U+10FFFF.
  - `StringText t s`: `t` is a whole literal, quotes included, that decodes to `s`.
- **The grammar.** `Val t v` says the exact text `t` is a value meaning `v`. `Elems` and `Membs` make the whitespace inside containers explicit.
- **`Limits`, `default_limits`, `depth`, `ok_nodes`, `Accepts`, `Rejects`.**
- **The encoder.** `encode`, `encode_string`, `json_escape`, and `Encodable lim v`. `Encodable` means `v` is well-formed (valid number text and UTF-8 strings) and within the limits once encoded.

The round-trip theorem is in `proofs/RoundTrip.antt`:

```
decode_encode :
    (lim : Limits) (v : JValue) → Encodable lim v
    → (r : Option JValue)
    → ((w : JValue) → r ≡ some w → Accepts lim (encode v) w)   -- decode_with's `accepted`
    → (r ≡ none → Rejects lim (encode v))                     -- decode_with's `rejected`
    → r ≡ some v
```

In words: whatever `decode_with` returns on `encode v` has to be `Ok v`. It is **proved** from two lemmas:

- `round_trip`, **proved** in `Encoder.antt` by mutual induction over the value. It uses `Strings.antt`'s `encode_string-text`, which shows that escaping and then unescaping gives the bytes back.
- `unambiguous`, which says the grammar gives each text at most one value. It is **open** (`?unambiguous`).

## Status

| Claim | Evidence | How it was checked |
|---|---|---|
| `specs/Grammar.antt` is well-typed AnTT | Checked | Standalone `antt check` (`$RATTLE_CHECKOUT/build/cargo/release/antt`), also with `--no-cache`: 77 declarations admitted, 0 rejected. A scratch project points `src` at `specs/`. |
| The spec means what we say on concrete inputs (17 facts) | Proved | `antt`: `proofs/Examples.antt`, no holes. Covers numbers, surrogate pairs, lone surrogates, strict UTF-8, the encoder escaping `<`, and `Accepts` of `[1]`. |
| Escape, then unescape, gives the bytes back | Proved | `antt`: `proofs/Strings.antt`, no holes. |
| The encoder's text is accepted as `v` (`round_trip`) | Proved | `antt`: `proofs/Encoder.antt`, no holes. |
| decode (encode v) = Ok v (`decode_encode`) | Proved from `round_trip` plus `unambiguous` | `antt --allow-holes`: `proofs/RoundTrip.antt`. **`unambiguous` is open.** |
| The logic is right on a corpus, every prefix, fuzz and round trips | Tested | The rustc proxy (`check-with-rustc.sh`, rustc 1.98.1, overflow checks and debug assertions on): 281 036 checks pass. Details in the next table. |
| Frames and the stack are linear, so no early return can leak or drop them | **Checked by Rattle** (type checker, unproved build) | `broken/early_return.rt` is refused with 3 linearity errors; so are 5 of 7 mutants of `src/lib.rt` (early `return Err`, `?`, `Some(_)`, a forgotten `Err(back)`, an empty `unwind` loop). Not caught without proofs: `finish` on a non-empty stack (leaks, a `requires`), and `panic!` with a live stack (`#[total]`). See RATTLE-COMPILE.md. |
| `#[total]`: no panics, termination | Drafted | The measures and invariants in `proofs/Invariants.antt` have never been run. Under the proxy, overflow and out-of-bounds would have panicked in the tests, and none did. |
| `decode_with`'s `accepted` and `rejected`, `parse_string`, `scan_number` and `encode` contracts | Drafted, **not proved** | The main missing piece is the prefix invariant `Consumed` of the `'scan` loop (a hole in `Invariants.antt`), plus `unambiguous`. |
| The file compiles with Rattle at all | **Compiles, unproved, unchanged** | Stage-2 `rattle build --unproved`; the Rattle-built self-check passes all 281 036 checks and the demo prints the same as the proxy's. An unproved build checks only the layout of contract text, so the open points (`types.X` names in clauses, `impl Model` through `Vec`, `given` field names) are still unverified until a `contracts`/proved build. |

The self-check in `tests/selfcheck.rs` covers:

| Area | What it checks |
|---|---|
| Valid documents | 68 checks. |
| Invalid documents | 164 checks, each with the exact error kind and offset. They include all the bad escapes, lone and misordered surrogates, overlong forms, encoded surrogates, above U+10FFFF, truncated UTF-8, a BOM, form feed, trailing data, mismatched brackets, and the bad number forms. |
| Limits | Depth 64 is accepted and 65 is refused at offset 64. A million unclosed `[` and 1000 nested `{"a":` are refused at the bound. Also covered: configurable depth including 0, input size, number length (1000-digit numbers are refused by default and kept exactly when allowed), container length, and duplicate-key offsets. 65 536-key objects take about 30 ms, because the duplicate check sorts keys in O(n log n). |
| Number conversions | `as_u64` and `as_i64` at every boundary, `from_u64` and `from_i64`, and `Number::parse`. |
| Every proper prefix | 8 documents. Every proper prefix must fail with `UnexpectedEnd` at exactly the prefix's length. |
| Round trips | 20 000 generated values with random UTF-8 (controls, specials, every plane). Checks `decode(encode v) == v`, that the output is valid UTF-8 with no raw `<`, `>` or `&`, and that the output is canonical. |
| Fuzz | 200 000 mutated or random inputs under 6 limit settings, each compared with a reference decoder. The reference is written separately, clause by clause, from `specs/Grammar.antt`. About 3 100 of the inputs are accepted. |
| Constant stack | The 256 KiB-thread test described above. |

As a mutation check, four single-line bugs were injected into a scratch copy of the stripped code: a depth off-by-one, accepting a lone low surrogate, dropping the `ED` lead-byte rule, and a number-length off-by-one. Each made the self-check fail, with 4 to 55 failures.

## Running the checks

```sh
# rustc proxy: strip, compile with overflow checks, run the self-check and the demo
OUT=$CASCABEL_SCRATCH/json/proxy ./check-with-rustc.sh

# Specs, standalone. A scratch antt project whose "src" is this specs/ folder, mounting
# std and native:
#   {"name": "jspec", "src": "<this>/specs",
#    "mounts": {"std": "<rattle>/antt/lib", "native": "<rattle>/antt/lib/native"},
#    "native-extensions": ["nat"]}
antt check <that project dir>

# Standalone proofs: copy proofs/{Examples,Strings,Encoder,RoundTrip}.antt into a second
# project that mounts the first one as `jspec`, rewriting `Rattle.cascabel_json.specs.Grammar`
# to `jspec.Grammar` and `Rattle.cascabel_json.crate.proofs.` to `<project>.`, then:
antt check --allow-holes <that project dir>   # one hole: unambiguous

# Real Rattle, unproved: self-check, demo, bench, and the broken file must be refused
OUT=$CASCABEL_SCRATCH/compile/json/check ./check-with-rattle.sh
RATTLE=... RATTLE_LIBRARY=... ./build.sh       # unproved build of the demo only
bazel build //json:cascabel_json               # proved build, from Cascabel's MODULE.bazel
```

## Open items

- **`unambiguous`.** Each text has at most one value. Its proof needs prefix-freeness of value texts: no value's text is a proper prefix of another's when followed by `,`, `]`, `}` or whitespace.
- **The decoder's correctness proof.** This means the `Consumed` prefix invariant of `'scan`, the per-step preservation lemmas, and the `parse_string` and `scan_number` contracts against `StringText` and `number_ok`.
- **Derived `Drop` recursion.** The derived `Drop` of `Json` recurses once per level. Decoded values are at most `max_depth` deep, so that is bounded. Deep values built by other code should be freed with `dispose`.
- **No UTF-8 invariant on `Json::Str`.** It is a plain `Vec<u8>`. User-built strings can be invalid UTF-8, and then the round trip needs `Encodable`, which requires valid UTF-8. A private `Text` type with a ghost `valid_utf8` invariant would close this.
- **Wiring into the rest of Cascabel.** The root `build.sh`, `check-with-rustc.sh` and `MODULE.bazel` don't mention this crate yet. That is left to the integrator, and this lane only wrote inside `json/`.
