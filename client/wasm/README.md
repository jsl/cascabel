# client_wasm

Compiles a checked island (`client_expr::Checked`) to **one Wasm 1.0 module** (WASM-DESIGN.md
§2, §3, §5, §6, §9.2, §10). The module has no imports, one memory with min = max pages, six
mutable i32 globals, and exactly the exports `memory`, `mount`, `step` and `snapshot`. Each
step works in the inactive model region and commits by flipping one global, so a trap leaves
the old model in place. The crate also has the codecs for blobs, messages and command streams,
and `dom::Dom`, the model of what the shim does.

## Status (honest)

For later proof results, see [PROOF-STATUS.md](PROOF-STATUS.md). With the
[current compiler](../../docs/building.md), `./build.sh` enables run-time
bounds and integer overflow checks in `client_wasm` by default.

- **Built with real Rattle, unproved** (`rattle build --unproved`, compiler
  `$RATTLE_CHECKOUT/build/rattle`). Types and linearity are checked. Contracts are
  only layout-checked. That compiler omitted bounds checks in unproved plain Rattle.
- **Nothing is proved.** No proof run was attempted. The contracts in `src/*.rt` name specs
  (`specs.read_stream`, `specs.Correct`, ...) whose key parts are still holes.
- **Tested, with real output** (`./check-with-rattle.sh`, about 3 s):
  - `wasm_self_check` covers:
    - module shape: section ids exactly 1 3 5 6 7 10 11, min = max, the four exports, the header
    - blob round trips and refusals, and messages
    - `read_stream` refusals and `Dom` refusals
    - BadLimits, TooLarge, and Unsupported
    - `Refused(construct)` for islands with a call, reload, listen, record or error payload,
      or record / error read (both compilers, also with bad limits), and that counter and
      stopwatch still compile to the bytes they had before the merge (pinned FNV-1a 64)
  - `gen_wtraces` writes 9 modules (counter, stopwatch, lists and numtext, each in patch and
    rebuild form, plus lists-tiny) and 12 traces. `numtext` exercises `Utf8Len`, `IsInt` and
    `ToInt` on a message argument, a field and an Each item, with fixed edge cases and 300
    random texts. (The counts below this line predate numtext.) The `lists` island exercises Each with a When inside,
    nested Whens, a flag in the middle of an attribute list, Ints/Strs push/remove, and 600
    random steps.
  - `interp_diff` runs every trace × module (19 runs) under `client/wasm_spec`'s reference
    interpreter, then `read_stream` and `dom::Dom`. After every step it checks that the
    snapshot, html, timers, effects and dispatches equal `client_expr`'s. For example, lists-random
    on the patch module is 601 steps, 9007 commands and 159,851,381 Wasm instructions.
  - `node test/wrun.js` (Node v24.24.0, no shim) covers the same 19 runs under V8:
    - `WebAssembly.validate`, no imports, exact exports, the header and layout
    - the same checks against an independent JS model DOM
    - **command streams byte-identical to wasm_spec's on all 19 runs**
  - The lists-tiny trace checks that exhaustion traps and leaves the snapshot unchanged.
    `counter-invalid` and `stopwatch-invalid` check that a bad blob makes mount return
    0xFFFFFFFF.
- **rustc proxy** (`./check-with-rustc.sh`). This is not a Rattle build. The `.rt` sources
  have contracts stripped by the root `proxy_strip.py` and are compiled by rustc 1.98.1 with
  overflow and bounds checks. `wasm_self_check` passes, and all 17 modules and traces are
  byte-identical to the Rattle build's. So no silent out-of-bounds read or overflow occurs in
  the compiler on these inputs.
- **Specs** (`./check-specs.sh`, standalone antt; client_expr's and wasm_spec's specs are
  copied into one scratch project):

  | File | Status |
  |---|---|
  | `specs/Stream.antt` (Cmd, read_stream) | strict, 0 holes |
  | `specs/Layout.antt` (Limits, layout) | strict, 0 holes |
  | `proofs/StreamExamples.antt` | strict, by `refl` |
  | `proofs/LayoutExamples.antt` | strict, by `refl` |
  | `specs/Blob.antt` | 1 hole: `c_payloads`, because SChecked lacks message payloads |
  | `specs/Dom.antt` | 3 holes: `apply`, `html`, `handles`. Executable twin: `src/dom.rs` |
  | `specs/View.antt` | 5 holes: `build`, `Shows`, `view_handlers`, `html_agrees`, `handles_agree` |
  | `specs/Correct.antt` | 14 holes. The §4.5 record, with MountPost/StepPost as holes; also `nest` and FInstr (since replaced by the hole-free `specs/Theorem.antt` + `specs/Embed.antt`; see PROOF-STATUS.md) |
  | `proofs/BlobExamples.antt` | runs against Blob by `refl` on bytes the Rattle build produced |

  Mutating an expected value in an example makes antt reject it (checked).
- **Not run:** Bazel (`BUILD.bazel` is written but has never been run), and headless Chromium
  (V8 under Node only).

## Layout

`WASM-DESIGN.md` §2.3 is the source of truth here. The concrete choices are recorded in
`specs/Layout.antt`:
- the header at 0
- EMPTY at 64
- the payload table at 72
- interned static strings
- then in, out, region A, region B and the arena, each 8-aligned
- pages = ceil(end / 64 KiB)

## Deviations from the design (closest workable thing; no sibling interface changed)

1. **`ast::Instr` is flat.** It has Block/Loop/If/Else/End markers instead of §4.1's nested
   lists, and the encoder writes it linearly. `nest` (to wasm_spec's nested `Instr`) is
   wasm_spec's lemma `NestCodec.nest`, with `nest_encode` proved.
2. **Extra public items:**
   - `compile_rebuild`: same as `compile`, but every step rebuilds the view (INST_RESET plus
     a full build). This is a recovery and testing mode, and both forms are tested.
   - `decode_message`: the Rust twin of the spec function.
   - `dom::Dom::handles`.
3. **Unsupported:** an element with two attributes of the same name. **Refused(construct)**:
   `Call`, `Reload`, `listen`, `Rec`/`Err` payloads and `Rec*`/`ErrCode`/`ErrIssue` nodes
   (`refused`, a total check run before any code is generated; docs/wasm.md, "Not done").
4. **Attribute patching:** when any FLAG attribute of an element changes, the patch removes
   all its attributes and re-adds them in declaration order, so the attribute order (and so
   `html`) matches `render`. Otherwise it changes only the Dyn attributes that differ.
5. **Limits:**
   - BadLimits: any cap above 2^28, `in_cap` or `out_cap` below 24, `scratch_cap` or
     `model_cap` below 8, or `model_cap < 8 × fields`.
   - TooLarge: a memory above 1 GiB (16384 pages), so every address and every sum stays
     below 2^31.
6. **Messages:** an argument kind of 3 or more reads as "no argument". So does a kind that
   does not match the tag's declared payload, as long as the payload is in bounds.
   `snapshot` before `mount` returns 0xFFFFFFFF.
7. **Trace format:**
   - extra keys: `expect` ("invalid" or "trap"), `dispatches`, `wasm`, and the top-level
     `layout`
   - the interpreter's streams are written to `TRACE.MODULE.interp.json`
   - `test/wrun.js` is 88 lines, not about 60: it also does the byte-for-byte stream
     comparison
8. **Each patching is positional.** It patches common instances, then grows or shrinks at the
   end. There is no keyed or prefix/suffix matching, so removing the first item re-patches
   every later instance. Correct, but more commands than needed.

## Open problems

- **A Rattle miscompile (sign extension).** In the repro, `let x = (v as i32) as i64;
  out.push((x >> 56) as u8);` with `v = 0xFFFFFFFF` gives 0 where 0xFF is expected, and it
  does not reproduce when `x` is returned directly. The repro is in
  `$CASCABEL_SCRATCH/wasm/wasm/repro-cast/`. `encode::leb_s32` works around it with an
  explicit branch. This belongs in `RATTLE-FINDINGS.md`.
- Patch mode evaluates every node twice per Each instance (old and new). Fine at this size;
  a later version can evaluate only the nodes the body reads.
- Models holding invalid UTF-8 are stored and echoed byte for byte. They cannot round-trip
  through the JSON traces, and the shim can only write valid UTF-8.
- HTML details such as `&nbsp;` and browser attribute escaping are the shim lane's to check
  against `Dom.html`.
- The proofs. In order:
  - `Stream`'s `read_stream` contract, which is the easiest
  - Blob round trip
  - `html_agrees`
  - then `Correct`

## Files

| Path | What |
|---|---|
| `src/lib.rt` | public API (§9.2): `ABI_VERSION`, `ENTRY_BYTES`, `NONE`, `Limits`, `Layout`, `CompileError`, `Wasm`, `compile`, `encode_model`, `decode_model`, `encode_message`, `push_hex`, `Cmd`, `read_stream`, `dom` |
| `src/ast.rt`, `src/encode.rt` | the Wasm subset AST (flat) and its binary encoder (LEB128) |
| `src/lib_wasm.rt` | the 28 runtime helpers (alloc, arithmetic, strings, lists, blob codec, emit), and the code builder |
| `src/nodes.rt` | per-island `eval`: every node's value into an 8-byte slot frame |
| `src/view.rt` | build, remove and patch code for the view's tokens (Text, When, Each, attributes, handlers) |
| `src/link.rt` | layout, data segments, `mount`/`step`/`snapshot`/commit, and module assembly |
| `src/stream.rt`, `src/dom.rs` | `read_stream` and the DOM model |
| `tests/self_check.rs`, `tests/gen_wtraces.rs`, `tests/interp_diff.rs`, `test/wrun.js` | the checks above |
| `build.sh`, `check-with-rattle.sh`, `check-with-rustc.sh`, `check-specs.sh` | scripts. Output goes under `$CASCABEL_SCRATCH/wasm/wasm/` |

## Merging

Done at integration: the root `build.sh` lists this crate in `CRATES` and builds its binaries, and
the root `check-with-rattle.sh` runs them (see `../WASM-DESIGN.md` §13). The three-way test as
run there is `test/three_way.sh BUILD_DIR WORK_DIR [SEED...]`; `test/old_traces.js` converts the
JavaScript backend's evaluator traces for it.
