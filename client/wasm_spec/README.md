# `wasm_spec`: the semantics of the Wasm subset, and its executable twin

Crate `wasm_spec` is WASM-DESIGN.md §4.1–4.3 and §9.1. It holds:

- **`specs/*.antt`**: the Wasm 1.0 subset of §3 in AnTT:
  - `Syntax`: the abstract syntax.
  - `Binary`: `decode` and `Decodes`, the trusted reading of the binary format.
  - `Valid`: `valid`.
  - `Exec`: `Val`, `Store`, `Machine`, `Res`, `exec`, `instantiate`, `Outcome` and `invoke`.
  - `Logic`: `Runs` and `Triple`.
  - `Host`: `Import`, `HostMove` and `Respects`.
- **`src/lib.rs`**: the reference interpreter. It is written in the Rust dialect, clause for clause in the same order as the specs, with exactly the API of §9.1.
- **Tools**: `wasm_check` and `wasm_run`.
- **Tests**:
  - a hand-assembled corpus;
  - a differential test against V8 (`test/node_diff.js`);
  - a twin check of the interpreter against the AnTT definitions on that corpus (`test/antt_diff.js`).

The crate depends on `std` only and knows nothing about Cascabel.

**Nothing here is a proof.** Two kinds of checking happened:
- AnTT type-checked the specs.
- `refl` ran the AnTT definitions on concrete modules (`proofs/Examples.antt` and the generated `CorpusDiff.antt`).

`specs/Logic.antt` states four derived rules as named holes. They are not proved (see Status).

## Status (2026-12-18, everything below was run)

### Built with real Rattle, unproved

`./build.sh` runs `rattle build --unproved` with `$RATTLE_CHECKOUT/build/rattle`. It builds:
- the crate (`src/lib.rs`);
- three binaries: `wasm_check`, `wasm_run` and `wasm_spec_self_check`.

Output goes to `$CASCABEL_SCRATCH/wasm/spec/build`. The crate compiled unchanged under Rattle on the first attempt.

### Run: `./check-with-rattle.sh` ends with `wasm_spec check: all passed`

The real output of the last run, with the build lines left out:

```
== self-check (Rattle-built)
self-check: 36 checks passed
== corpus and differential, node v24.24.0
modules.js: 9 modules, 4566 calls, 61 rejected modules -> $CASCABEL_SCRATCH/wasm/spec/corpus
node_diff: 9 modules, 4566 calls (4561 also under V8 13.6.233.17-node.66), 38806 instructions run by wasm_run; 61 modules refused by wasm_check (27 of them valid Wasm outside the subset, 34 refused by V8 too)
node_diff: all agree
== the bytes pinned in proofs/Examples.antt
pinned bytes: 3 modules of Examples.antt are byte-identical to the corpus files (9 byte lists in the file)
== AnTT
check-specs: everything admitted except the 4 named holes of Logic.antt (exec_mono, invoke_mono, triple_seq, triple_block)
== AnTT twin check on the corpus
antt_diff: wrote 121 declarations (4566 calls) to $CASCABEL_SCRATCH/wasm/spec/antt-corpus/src/CorpusDiff.antt
antt-corpus/src/CorpusDiff.antt: 199 declaration(s) admitted, 0 rejected, 0 with holes
wasm_spec check: all passed
```

### Type-checked: `./check-specs.sh --no-cache`

This uses the standalone antt, `$RATTLE_CHECKOUT/build/cargo/release/antt`. The output:

```
antt-specs/src/Syntax.antt: 13 declaration(s) admitted, 0 rejected, 0 with holes
antt-specs/src/Binary.antt: 70 declaration(s) admitted, 0 rejected, 0 with holes
antt-specs/src/Valid.antt: 47 declaration(s) admitted, 0 rejected, 0 with holes
antt-specs/src/Exec.antt: 76 declaration(s) admitted, 0 rejected, 0 with holes
antt-specs/src/Host.antt: 6 declaration(s) admitted, 0 rejected, 0 with holes
antt-specs/src/Logic.antt: 3 declaration(s) admitted, 0 rejected, 4 with holes (4 holes)
antt-specs/src/Lib.antt: 0 declaration(s) admitted, 0 rejected, 0 with holes
antt-proofs/src/Examples.antt: 47 declaration(s) admitted, 0 rejected, 0 with holes
antt-proofs/antt-project.json: 4 libraries checked together: 130 module(s), 1 with errors, 3863 declaration(s) admitted, 4 not, in 0.77 s
```

The "1 with errors" and "4 not" are the four holes in `Logic.antt`. The script checks that nothing else is unfinished.

### What the checks establish

- **`proofs/Examples.antt` (by `refl`)**:
  - `decode` of WASM-DESIGN.md §0.2's 162-byte seed is exactly the module written out in the file, and `valid` of it is `true`.
  - `invoke` of `step(40)` returns 7 after exactly **342** instructions. With 341 it `diverges`. It leaves 15 at 16 and 4096 at 0.
  - `boom(0)` traps, and the store `E3 FF FF FF` that it made before the trap **persists**.
  - A second module, `ex2.wasm`:
    - `fact 5 = 120` in exactly 46 instructions, and `fact 20` is right;
    - `-7 div_s 2` truncates;
    - `MIN div_s -1` traps;
    - a store before a divide-by-zero trap persists;
    - an argument of the wrong type gives `wrong`.
  - `decode` gives `none` for an import section, alignment 2, a bad signed LEB, and `min ≠ max`. It accepts over-long LEB forms and UTF-8 export names.
  - The Rust self-check asserts the same numbers (342, 341, 15, `E3 FF FF FF`), and V8 gives the same results.
- **`test/node_diff.js` (V8 against the Rattle-built `wasm_run`)**: every call agrees on the result values, the trap kind and the dumped memory. That is 4561 calls on 9 modules:
  - every numeric instruction on a grid of 12 i32 and 16 i64 values;
  - every control instruction;
  - loads and stores of every width at the page boundary and with offsets;
  - data segments;
  - a 0-page memory and a 2-page memory;
  - host writes;
  - long LEB forms;
  - all sections present but empty.

  Every trap was produced and compared: `unreachable`, out-of-bounds load and store (an out-of-bounds store writes nothing), `div_s`/`rem_s` by zero, and `div_s` overflow. Stores made before a trap persist, and the instance stays usable after it.

  Five calls are checked against written expectations only, because V8 cannot express them: fuel exhaustion, and arguments of the wrong arity or type, which the JS API coerces.

  The test also checks all 61 refused modules against the exact `wasm_check` message and `WebAssembly.validate`:
  - 27 are valid Wasm outside the subset, which V8 accepts. Examples: import, table, start, element, custom and data-count sections, f32, `memory.grow`, `memory.size`, `nop`, `br_table`, `i32.div_s`, sign-extension, align 2, non-empty block types, `min ≠ max`, no maximum, no memory, two memories, immutable or i64 globals, a global export, two results, an f64 parameter, and data out of range at instantiation.
  - 34 are malformed or invalid, and V8 refuses them too.

  A tampered `wasm_run` output was detected (4 failures, exit 1).
- **`test/antt_diff.js` (the AnTT definitions against the Rattle-built twin)**: this generates `CorpusDiff.antt` and checks it by `refl`. It covers:
  - for all 61 refused modules: `decode ≡ none`, `valid ≡ false` or `instantiate ≡ none`, as `wasm_check` said;
  - for all 9 accepted modules: `valid ≡ true`;
  - every one of the **4566 calls** played in order on one store with `invoke`. The AnTT gives the same values, the same trap / out-of-fuel / never-started outcome and the same dumped bytes as `wasm_run`. The calls include `sum(1000)`, `deep(1000)` and the 16×16 grids.

  Trap kinds are not compared, because the AnTT `trap` keeps only the store. Corrupting one expected value (500500 → 500501, or a dumped byte) makes the check fail with `TypeMismatch`.
- **Together**, AnTT `exec` (by `refl`), the Rattle-built `wasm_spec` and V8 agree on every call of the corpus. This is evidence that our transcription matches the engine on these modules. It is not a proof that it matches the standard.

### Not done

- **No proof.**
  - `Logic.antt`'s `exec_mono`, `invoke_mono`, `triple_seq` and `triple_block` are statements with holes.
  - No Rattle contract names these specs yet: `wasm_spec` is a Rust-dialect test oracle.
  - No verified or Bazel build was run. `BUILD.bazel` is written but has not been run.
- **No check against SpecTec or WasmCert** (planned, WASM-DESIGN.md §4.2). The rule names in the comments (`[§4.4.5 br]` and so on) are there to make that comparison possible.
- **The official `.wast` test suite (stretch) was not run.** There is no `wast2json`/`wabt` on this host, and none was installed.
- **Not run in a browser.** Headless Chromium uses the same V8 family; the shim lane runs the browser test.

## Deviations from WASM-DESIGN.md (all names of §4.1–4.3 and §9.1 are kept)

1. **`Instrs` beside `List Instr`.** AnTT refuses nested recursion (`NestedRecursion: nested recursion is not supported: here Instr stands inside another type, List Instr`). So `block`, `loop` and `if_` carry `Instrs`, a copy of `List Instr` declared in the same `mutual` block, with `inil` and `icons`. `instrs_list` and `list_instrs` convert between the two. `Func.body`, `exec`'s argument and everything else keep `List Instr`.
2. **Qualified constructors.** `eq`, `ne`, `add`, `sub` and `mul` exist in two types each. Where both are in scope they are written `Rel32.eq`, `Bin64.add` and so on.
3. **`exec` is an abstract machine.** It keeps the instructions left in the current block, the block's operand stack, the locals, the store, and a stack of frames for the spec's `label_n{…}` and `frame_n{F}`.
   - This is not the big-step recursion that §4.2 sketches. With exact per-instruction fuel, that recursion would not be structural in AnTT. This machine recurses on fuel alone.
   - `exec` still returns `done`, `branch n`, `returned`, `trap`, `stuck` or `timeout` as specified. One unit of fuel is spent per instruction executed. Administrative steps, such as leaving a block or a function, are free.
   - A block's leftover values pass through its `end`, as in the spec's `label` rule. A function's `end` requires exactly its arity, as in the `frame` rule.
4. **Decode choices.** `decode` follows §3.3 strictly and also refuses some things the standard would accept:
   - an alignment hint other than 0. The AST forgets alignment, so `valid` could not check it;
   - a module with no memory section. `Module.pages` is not optional;
   - immutable or i64 globals, because there is no field for them;
   - more than 50000 locals in a function. This is the JS API's implementation limit; the core spec's limit is 2^32.

   It also checks the spec's own rules:
   - names must be UTF-8 (overlong forms and surrogates are refused);
   - the memory index must be 0;
   - there can be at most one result.
5. **`stuck` panics in Rust.** Every `Instance` holds a validated module, so the reference interpreter panics ("wasm_spec: stuck: …") where the AnTT returns `stuck`. The AnTT `wrong` is `NoSuchExport` or `BadArguments` in Rust. Rust also keeps the trap kind (`Trap`), which the AnTT does not.
6. **`ValidateError::BadGlobal` is never returned.** Every decoded global is `mut i32` with a u32 value. The variant is kept for the §9.1 API.
7. **Extras.**
   - `Exec.antt` adds `store_write`, `store_read`, `returned_vals` and `final_store`, which the examples use.
   - `Host.antt` adds `play`, which runs a list of `HostMove`s.
   - `wasm_run` accepts `--then EXPORT [ARG…]`, so a test can make several calls on one instance. Arguments are written `i32:N` or `i64:N`.
   - `wasm_check` also instantiates, so a data segment out of range is reported as `instantiate: DataOutOfRange`.

## Files

| Path | What |
|---|---|
| `specs/Syntax.antt` | `ValType`, `Rel32`, `Bin32`, `Rel64`, `Bin64`, `Instr` (+ `Instrs`), `FuncType`, `Func`, `ExportDesc`, `Module` (no import field) |
| `specs/Binary.antt` | `decode`, `Decodes`; LEB128 per §5.2.2 (signed for the constants), names, sections |
| `specs/Valid.antt` | `valid`, the algorithmic typing of the spec's Appendix §7.3 with empty block types |
| `specs/Exec.antt` | `Val`, `Store`, `Machine`, `Res`, `exec`, `instantiate`, `Outcome`, `invoke` |
| `specs/Logic.antt` | `Settled`, `Runs`, `Triple`; four derived rules as holes |
| `specs/Host.antt` | `HostContract`, `Import`, `HostMove`, `Respects`, `play` |
| `specs/Lib.antt` | the crate's spec root |
| `proofs/Examples.antt` | `refl` runs on the seed, `ex2.wasm` and corpus files |
| `src/lib.rs` | the reference interpreter (§9.1 API) |
| `tools/wasm_check.rs`, `tools/wasm_run.rs` | the two tools |
| `tests/self_check.rs` | `wasm_spec_self_check`: 36 checks with written expectations |
| `test/asm.js`, `test/modules.js` | the hand assembler and the corpus |
| `test/node_diff.js` | V8 against `wasm_run`/`wasm_check` |
| `test/antt_diff.js` | the AnTT specs against `wasm_run`/`wasm_check` |
| `build.sh`, `check-specs.sh`, `check-with-rattle.sh`, `BUILD.bazel` | build and checks |

## Commands

```
./build.sh                         # rattle build --unproved: wasm_check wasm_run wasm_spec_self_check
./check-specs.sh [--no-cache]      # standalone antt on specs/ and proofs/
./check-with-rattle.sh             # everything above, plus corpus, node_diff, pinned bytes, antt_diff
OUT=$CASCABEL_SCRATCH/wasm/spec # default scratch for all of them (never /tmp, never the Rattle checkout)
```

```
wasm_check FILE
wasm_run FILE EXPORT [ARG…] [--write AT HEX] [--dump AT LEN] [--fuel N] [--then EXPORT [ARG…] …]
```

## Merging

Done at integration: the root `build.sh` lists this crate in `CRATES` and builds its binaries, and
the root `check-with-rattle.sh` runs them (see `../WASM-DESIGN.md` §13).
