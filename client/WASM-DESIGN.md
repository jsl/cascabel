# Cascabel client side on WebAssembly

**Status (2026-12-18): implemented in unproved builds; nothing proved.** The three crates of §9 exist (`client/wasm_spec`, `client/wasm`, `client/shim`), are in the root `build.sh`, and the stopwatch demo runs on them (`examples/stopwatch_wasm`). Every build is `rattle build --unproved`. Where the implementation departs from this document, §13 says so; the per-crate `README.md` files hold the details. The text below is the design as written before implementation (what was run while writing it is in §0.2). `client/DESIGN.md` (islands compiled to JavaScript) stays the description of `client/expr`, `client/js` and `client/runtime`, none of which this design modifies.

## 0. Decision, in one page

Humans review contracts; the app is generated; nobody should need to read produced code. So the statement "what runs in the browser computes what the island means" has to be a theorem about a language with a mechanised official semantics. JavaScript has none; WebAssembly does. We therefore compile a checked island to **one WebAssembly module with no imports**, and keep one small fixed JavaScript file (the **shim**) for the things Wasm cannot do.

1. **Everything that computes is in the module**: `update`, expression evaluation, the view, *the diff between the old and the new view*, subscription selection and its diff, effect description, validation and decoding of the initial model, persistence of the model between messages, and (after the `next` branch merges) validation of procedure replies and channel events.
2. **The module is a closed function on its own memory.** It imports nothing. The shim writes input bytes into one region of linear memory, calls an export, and reads a **command stream** from another region. Each command is one DOM call, one timer call or one network effect. The shim has no arithmetic, no diff, no model and no parser.
3. **The emitted code is Wasm 1.0 (MVP)**: `i32`/`i64` integers and one fixed-size linear memory. No floats, tables, imports, start function, `memory.grow`, or any post-MVP feature (§3).
4. **The theorem** (§4.5) is the contract of `client_wasm::compile`: the bytes decode to a valid module which, mounted on any model and stepped on any message under our AnTT semantics of that Wasm subset, leaves exactly the model `client/expr/specs` gives, emits exactly its effects and timers, and emits DOM commands that turn the DOM for the old model into the DOM for the new one, where that DOM serialises to the bytes the server renders.
5. **Trusted JavaScript drops from 298 lines plus all generated code to a shim of at most 200 lines** that contains no logic the theorem depends on beyond "do the one call each command names" (§7).

### 0.1 Alternatives rejected

| Alternative | Why not |
|---|---|
| Keep compiling to JavaScript, improve the proofs | The agreement theorem would stay relative to our own hand-written model of a JavaScript subset and of IEEE doubles; no mechanised ECMAScript exists to check it against. |
| Module imports DOM operations (`createElement`, `setAttribute`, …) and calls them one at a time (the Leptos/Dioxus/Yew shape) | Every import needs a host contract and re-entrancy reasoning (the Iris-Wasm problem), handles become host state the module must track, and each call crosses the boundary. With a command stream the module has **zero** imports, so its behaviour is a function of its memory and arguments and no host model is needed to state what it computes. The same shim code exists either way; in the stream design it is called by a loop instead of by Wasm. |
| Module emits the whole new view each time; the shim diffs it against the DOM (today's `patchKids`) | The diff is the most intricate code in `runtime.js` (keyed reuse, moves, adoption) and would stay unproved JavaScript. Islands are first-order with a *static* token stream, so the diff can be generated: the module evaluates the view's values under the old and the new model and emits only what changed. No shadow DOM is kept; the only state is the model. |
| Module keeps a shadow tree and allocates node ids | Adds hidden state to the theorem (`∃ ids`). With model-to-model patching the DOM is a pure function `dom_of c m` of the model, node references are computed from token and instance indices, and "rebuild from the model" is always available as recovery. |
| Strings as JS strings via the JS string builtins (`wasm:js-string`) | Needs `externref` (Wasm 2.0/3.0), makes every string operation a host call outside the semantics, and reintroduces UTF-16. Strings are UTF-8 bytes in linear memory, as in `client/expr/specs` (`List ℕ`). |
| Wasm GC types for lists and strings | Post-MVP, much larger semantics, not in WasmCert/Iris-Wasm's proved core. The language is total and first-order, so a per-step arena needs no collector (CertiCoq-Wasm makes the same choice with a bump pointer). |
| `i64` parameters at the JS boundary | They surface as `BigInt`. Every export takes and returns `i32`; wider data crosses in memory. |
| Island interpreted by a fixed Wasm interpreter (island as data) | One fixed module would be proved once, but the theorem would then be about an interpreter loop, which is harder than straight-line code per node, and the fixed part still needs most of §5. Revisit if module size matters. |

### 0.2 What was checked for this document

- **Subset module under V8.** A 162-byte module assembled by hand (`$CASCABEL_SCRATCH/wasm/design/exp/mk.js`, a scratch file, not part of the repo) with exactly the sections of §3.3, no imports, `i64` arithmetic, `select`, `block`/`loop`/`br_if`, a mutable global and a data segment: `WebAssembly.validate` true; ran under Node v24; `memory.grow` on a `min = max` memory refused (`RangeError`); a trap (`unreachable`) raised `WebAssembly.RuntimeError`, **kept the store made before it**, and left the instance usable. So a trap does not roll memory back: atomic steps are our job (§2.4).
- **Headless Chromium 151** (`chromium_headless_shell-1234`, with `LD_LIBRARY_PATH=$CASCABEL_SCRATCH/features/final/chrome-libs/root/usr/lib/x86_64-linux-gnu`), page served with a CSP header:
  - `script-src 'self'`: `WebAssembly.instantiateStreaming` fails with `CompileError`. With `script-src 'self' 'wasm-unsafe-eval'` it runs, and `eval` still throws `EvalError`.
  - `Content-Type: application/wasm; charset=utf-8` and `application/octet-stream` are both refused ("Incorrect response MIME type"); only the bare `application/wasm` works. (Wasm Web API: "extra parameters are not allowed".)
  - `instantiateStreaming(fetch(url, {integrity: "sha256-…"}), {})` works with the right hash; a wrong hash makes the fetch fail (`TypeError`).
  - `TextEncoder.encodeInto("a\uD800b")` writes `61 EF BF BD 62`: a lone surrogate becomes U+FFFD, so the shim can only put valid UTF-8 into memory.
- **Sources read**: the Wasm 3.0 announcement (17 Sept 2025; first edition produced with SpecTec); the Wasm JS API and Web API drafts; CSP3 (`'wasm-unsafe-eval'` is a `script-src` source expression that allows Wasm byte compilation and not string evaluation); the opcode index of the core spec (every opcode in §3.2); CertiCoq-Wasm (CPP 2025: bump allocation with a global high-water mark, no GC, verified down to WasmCert's AST, **binary printing not verified**); Iris-Wasm (PLDI 2023: Wasm 1.0, modules verified separately and composed through a host language with the JS API's core operations; robust safety for modules linked with unknown code); the SpecTec adoption post and the Imperial project page (a Rocq backend exists; type soundness was ported from WasmCert for Wasm 1.0 and is reported for 2.0; scaling to the full language was still in progress in the March 2025 post).
- **Correction to the brief**: the "wasm column" in Rattle is one column of the vector-operation table in `rattle/logic/semantics/README.md` ("no backend targets these"). There is no Wasm semantics or backend in the Rattle checkout to reuse; §4 is new.
- `examples/exprc` (sources, specs, proofs, README) was read in full; §4 and §11 follow its shape.

## 1. Vocabulary

- **Module**: the `.wasm` file for one island. **Instance**: one instantiation, one per island wrapper on a page.
- **Shim**: `client/shim/src/shim.js`, the only JavaScript.
- **IN region / OUT region**: two fixed ranges of the module's memory. The shim writes only IN; the module writes OUT.
- **Blob**: the position-independent byte encoding of values (§5.1). **Message**: the bytes the shim writes for one event (§5.2). **Stream**: the commands of one call (§6).
- **Ref**: a 32-bit name for a DOM node, computed from a token index and an `Each` instance (§6.1).
- **`dom_of c m`**: the DOM (in our model, §4.4) of island `c` at model `m`.

## 2. The boundary

### 2.1 Who does what

| Concern | Module (compiled, in the theorem) | Shim (fixed, trusted) |
|---|---|---|
| Initial model | validates the blob, clamps ints, stores it | hex-decodes one hidden input into IN |
| `update` | all of it | writes `(tag, now, argument)` into IN |
| View | builds it at mount; afterwards computes old and new values and emits only the changes | applies each command with one DOM call |
| Events | the handler table is emitted as `ON` commands | three delegated listeners; finds the handler; writes the message |
| Subscriptions | which are active, and the change since the old model | `setInterval` / `clearInterval` |
| Effects | which fire, with which ids, tags and argument records | `fetch`, `EventSource`, swapping a server fragment into a slot |
| Strings | UTF-8 bytes | `TextDecoder` out, `TextEncoder.encodeInto` in |
| Time | clamps `now` | `Date.now()` |

### 2.2 Exports (exactly)

```
memory                      the linear memory
mount(len: i32) -> i32      IN[0 .. len) is a model blob. Valid: stores the model, writes the build stream, returns its
                            entry count. Invalid, or already mounted: returns 0xFFFFFFFF and changes nothing.
step(len: i32) -> i32       IN[0 .. len) is a message. Returns the entry count of the stream. Not mounted: 0xFFFFFFFF.
snapshot() -> i32           writes the current model's blob at out_ptr and returns its length in bytes (tests, later persistence).
```

No other export, no import, no start function. Results are unsigned; the shim reads them with `>>> 0`.

### 2.3 Memory (exactly what the shim and tests may rely on)

The memory section declares `min = max`, so the size never changes and `memory.buffer` is never detached. A data segment initialises a **header** at address 0, which the module never writes:

| Offset | u32 LE | |
|---|---|---|
| 0 | `0x31425343` | the bytes `43 53 42 31`, "CSB1" |
| 4 | 1 | ABI version of this document |
| 8 | `in_ptr` | start of IN |
| 12 | `in_cap` | bytes |
| 16 | `out_ptr` | start of OUT |
| 20 | `out_cap` | bytes; a stream has at most `out_cap / 24` entries |
| 24 | number of fields | |
| 28 | number of messages | |
| 32–63 | 0 | reserved |

Everything else (static strings and tables, two model regions, the scratch arena) is the compiler's own layout (§9.2 recommends one). `in_ptr` and `out_ptr` are multiples of 8.

### 2.4 State, memory management and limits

- **State.** Between calls the module's state is: the current model (in one of two model regions), a "mounted" flag and a "which region" flag. Nothing else persists.
- **Arena per call.** Each call resets a bump pointer to the start of the scratch arena. Every string and list a step creates is allocated there and never freed. Values are flat (a list of strings is depth 2), so there is no collector and no reference counting.
- **Atomic commit.** At the end of a step the new model is deep-copied into the *inactive* model region, and the last instruction that changes state flips the region flag. A step that traps before that leaves the old model intact (checked: traps do not undo stores, so nothing before the flip may write the active region).
- **Exhaustion is a trap.** If the arena, the inactive model region or OUT cannot hold what a step needs, the module executes `unreachable`. That is the only trap an emitted module can reach (theorem, §4.5). The shim then stops the island (§7.2 H6).
- **Limits as contracts.**

| Limit | Default | Where it is enforced | In the theorem as |
|---|---|---|---|
| memory size | `min = max` pages, computed from the four caps | the engine, at validation and instantiation | `valid module`, memory limits |
| `in_cap` | 65536 | shim refuses a larger message; module checks `len ≤ in_cap` | `decode_message` is total on any bytes |
| `out_cap` | 262144 (10922 entries) | module traps | `Fits` |
| `model_cap` (each of two) | 262144 | module traps on commit; a `mount` that does not fit traps or returns invalid, and stays unmounted | `Fits`, `Fits-mount` |
| `scratch_cap` | 1048576 | module traps | `Fits` |
| instances per `Each` | below 2^20 − 1 | follows from `model_cap ≤ 4 MiB` (a list element costs at least 8 bytes) | side condition of `Limits` |
| steps | every loop is bounded by a length stored in memory | proved termination | `Runs` is total; an explicit bound `fuel ≤ step_bound c lim` is a stretch goal |

## 3. The Wasm subset

Wasm 1.0 core. Section numbers below refer to the W3C Wasm 1.0 core specification.

### 3.1 Values and how the island's types map onto them

| Island type | In a value slot (8 bytes) | Heap object |
|---|---|---|
| `Int` | `i64`, always in ±(2^53 − 1) | |
| `Bool` | `i64` 0 or 1 | |
| `Str` | address | `[len: u32][len bytes of UTF-8]` |
| `Ints` | address | `[n: u32][n × i64]` |
| `Strs` | address | `[n: u32][n × u32 address of a Str object]` |

Integers, with `MAX = 9007199254740991` and the invariant that every `Int` in memory is in range (so every `i64` operation below is exact):

| Node | Emitted (in words) | Never traps because |
|---|---|---|
| `Add` `Sub` | `i64.add`/`i64.sub`, then clamp with two compare-and-`select` | the exact result is within ±2^54 |
| `Mul` | if either is 0: 0; else if `|a| > MAX / |b|` (`i64.div_s` on magnitudes): ±MAX by sign; else `i64.mul` | the divisor is non-zero; no product is formed that could wrap |
| `Div` `Rem` | if `b = 0`: 0; else `i64.div_s` / `i64.rem_s` | `b ≠ 0`, and `a ≠ −2^63` by the invariant |
| `Neg` | `0 − a` | |
| `Min` `Max` | compare and `select` | |
| comparisons | `i64.lt_s` … | |
| `Show` `Pad2` | a loop of `i64.div_s`/`i64.rem_s` by 10 on the magnitude, into the arena | |

`i64.rem_s` has the sign of the dividend, which is what the Rust evaluator's `%` does; the proof lane must confirm that AnTT's `%ℤ` in `client/expr/specs` is the same truncated remainder. Strings are compared and concatenated byte by byte; lists are copied on `Push` and `RemoveAt`.

**This removes the JavaScript-number assumption.** Today's agreement statement rests on unproved claims that `runtime.js`'s primitives compute the integer functions on IEEE doubles, and that UTF-16 strings correspond to UTF-8 ones. With Wasm there is no double anywhere, and a string is the same byte list on both sides. The only number that crosses from JavaScript is `now`, written as an `i64`.

### 3.2 Instructions (exactly these; opcodes checked against the spec's index)

| Group | Instructions (opcode) |
|---|---|
| Control | `unreachable` 00, `block` 02, `loop` 03, `if` 04, `else` 05, `end` 0B, `br` 0C, `br_if` 0D, `return` 0F, `call` 10 |
| Parametric | `drop` 1A, `select` 1B |
| Variables | `local.get` 20, `local.set` 21, `local.tee` 22, `global.get` 23, `global.set` 24 |
| Memory | `i32.load` 28, `i64.load` 29, `i32.load8_u` 2D, `i32.store` 36, `i64.store` 37, `i32.store8` 3A |
| Constants | `i32.const` 41, `i64.const` 42 |
| `i32` | `eqz` 45, `eq` 46, `ne` 47, `lt_u` 49, `gt_u` 4B, `le_u` 4D, `ge_u` 4F, `add` 6A, `sub` 6B, `mul` 6C, `and` 71, `or` 72 |
| `i64` | `eqz` 50, `eq` 51, `ne` 52, `lt_s` 53, `gt_s` 55, `le_s` 57, `ge_s` 59, `add` 7C, `sub` 7D, `mul` 7E, `div_s` 7F, `rem_s` 81 |
| Conversions | `i32.wrap_i64` A7, `i64.extend_i32_u` AD |

Restrictions: every block type is empty (`40`), so `block`, `loop` and `if` take and leave nothing and results go through locals; every memory instruction has alignment hint 0 (always valid, no effect on meaning) and a `u32` offset; no `br_table`, `call_indirect`, `nop`, `memory.size`, `memory.grow`, floats, sign-extension operators or anything post-MVP.

### 3.3 Module and binary format (exactly)

```
00 61 73 6D 01 00 00 00
1  type      vec(functype)      functype = 60 vec(valtype) vec(valtype); valtype: i32 = 7F, i64 = 7E; at most one result
3  function  vec(typeidx)
5  memory    one entry: 01 min max, with min = max
6  global    vec(7F 01 41 sleb32 0B)                 mutable i32 globals with a constant initialiser; never exported
7  export    vec(name desc)                          desc: 00 funcidx, or 02 00 (memory 0)
10 code      vec(size func)                          func = vec(n valtype) instr* 0B
11 data      vec(00 41 sleb32(offset) 0B vec(byte))  active segments of memory 0
```

Each section is `id`, `u32` byte size, contents; sections appear in this order; a section whose vector is empty is omitted; there is no import (2), table (4), start (8), element (9), custom (0) or data-count (12) section. Integers are LEB128: `u32` unsigned; the immediates of `i32.const` and `i64.const` are **signed** (`41 63` is −29, not 99; this bit us in §0.2). The encoder emits the shortest form; the decoder accepts what the spec accepts (at most 5 bytes for 32 bits, 10 for 64, unused bits correct).

### 3.4 Validation rules the module must meet (spec §3)

Every index is in range (types, functions, locals, globals, labels); the operand stack types check for each instruction with empty block types, including the unreachable-code rule after `br`, `return` and `unreachable`; each function body leaves exactly its result; `global.set` only on mutable globals; memory instructions need the memory and an alignment not above the natural one (ours is 0); the memory's `min ≤ max ≤ 65536`; data-segment offsets are constant expressions; export names are distinct. Whether a data segment fits the memory is checked at instantiation (spec §4.5.4), not validation; the compiler must make them fit.

## 4. Semantics and theorem

Everything in §4.1 to §4.3 is crate `wasm_spec` and knows nothing about Cascabel, so it is what a later Rattle-to-Wasm backend reuses. §4.4 and §4.5 are `client_wasm`'s own specs. Bytes are `List ℕ`, as in the existing specs. Names in this section are **exact**; bodies are the lane's to write.

### 4.1 `wasm_spec/specs/Syntax.antt`, `Binary.antt`, `Valid.antt`

```antt
data ValType = i32 | i64
data Rel32 = eq | ne | lt_u | gt_u | le_u | ge_u          data Bin32 = add | sub | mul | and | or
data Rel64 = eq | ne | lt_s | gt_s | le_s | ge_s          data Bin64 = add | sub | mul | div_s | rem_s
data Instr =
    unreachable | block (List Instr) | loop (List Instr) | if_ (List Instr) (List Instr)
  | br ℕ | br_if ℕ | return_ | call ℕ | drop | select
  | local_get ℕ | local_set ℕ | local_tee ℕ | global_get ℕ | global_set ℕ
  | i32_load ℕ | i64_load ℕ | i32_load8_u ℕ | i32_store ℕ | i64_store ℕ | i32_store8 ℕ      -- the offset
  | i32_const ℕ | i64_const ℕ                              -- the value as an unsigned number below 2^32 / 2^64
  | i32_eqz | i32_rel Rel32 | i32_bin Bin32 | i64_eqz | i64_rel Rel64 | i64_bin Bin64
  | i32_wrap_i64 | i64_extend_i32_u
record FuncType { params : List ValType ; results : List ValType }
record Func     { type : ℕ ; locals : List ValType ; body : List Instr }
data ExportDesc = func ℕ | memory
record Module   { types : List FuncType ; funcs : List Func ; pages : ℕ ; globals : List ℕ      -- initial values
                ; exports : List (List ℕ × ExportDesc) ; datas : List (ℕ × List ℕ) }            -- (offset, bytes)

decode  : List ℕ → Option Module                -- §3.3, by structural recursion on the bytes (fuel = their length)
Decodes : List ℕ → Module → Type 0              -- Decodes bytes m = (decode bytes ≡ Some m)
valid   : Module → Bool                         -- §3.4
```

`Module` has no field for imports: a module with an import section does not decode. `decode` is the **trusted reading of the binary format**; the encoder (in `client_wasm`) is proved against it, as `exprc`'s assembler is proved against the x86 model's decoder. Two lanes write the two directions independently, which is itself a check.

### 4.2 `wasm_spec/specs/Exec.antt`: a definitional interpreter

```antt
data Val = v32 ℕ | v64 ℕ                                    -- unsigned representatives
record Store   { mem : List ℕ ; globals : List Val }        -- mem has exactly pages × 65536 bytes
record Machine { stack : List Val ; locals : List Val ; store : Store }
data Res = done Machine | branch ℕ Machine | returned Machine | trap Store | stuck | timeout

exec        : (fuel : ℕ) → Module → List Instr → Machine → Res      -- one unit of fuel per instruction executed
instantiate : Module → Option Store                                  -- zeroed memory, data segments, globals; None if a segment does not fit
data Outcome = returns Store (List Val) | traps Store | diverges | wrong
invoke      : (fuel : ℕ) → Module → Store → (export : List ℕ) → List Val → Outcome
```

- **Why an interpreter and not a small-step relation.** It computes, so the spec can be tested by `refl` on real modules and has an executable twin (the reference interpreter of §9.1) that is run against V8. Hoare rules for sequences, `block`, `loop` and `call` are *derived lemmas*. `branch n` is the usual break signal: `block` turns `branch 0` into `done`, `loop` re-enters on `branch 0`, both decrement an outer `branch (suc n)`.
- **`stuck`** is what the official semantics leaves undefined (a type error at run time). It is distinct from `trap`, so the theorem does not silently depend on validity; `valid` is a separate conjunct.
- **Structured for a later mechanical check.** `Syntax` uses the spec's abstract syntax (§2) constructor for constructor, `valid` its typing rules (§3), `exec` its reduction rules (§4.4) with the same case split, and each clause carries the spec's rule name in a comment. The intended later step is to state, in Rocq, that this interpreter restricted to valid modules of the subset refines the reduction relation that SpecTec generates (or WasmCert-Coq's, whose verified interpreter has this shape). Until then our transcription is trusted and tested (§10).
- Numeric operations are on `ℕ` modulo 2^32 or 2^64 with signed views for `lt_s`, `div_s`, `rem_s`; loads and stores are little-endian over `mem` and trap out of range; `div_s` and `rem_s` trap on a zero divisor and `div_s` on overflow, as in spec §4.3.2.

### 4.3 `wasm_spec/specs/Logic.antt` and `Host.antt`

```antt
-- Total correctness of one call: it terminates, without fuel running out, and Q holds of how it ended.
Runs : Module → Store → (export : List ℕ) → List Val → (Q : Outcome → Type 0) → Type 0
Runs m s f args Q = (fuel : ℕ) × (o : Outcome) × (invoke fuel m s f args ≡ o) × Settled o × Q o     -- Settled: returns or traps
-- Inside a function (what the compiler's per-construct contracts use, as exprc's `Triple`):
Triple : Module → (P : Machine → Type 0) → List Instr → (Q : Machine → Machine → Type 0) → Type 0
```

**The host model, in the Iris-Wasm spirit.** Iris-Wasm gives each import a specification and proves a module correct against any host that meets them; a module with unknown imports keeps its invariants because it can only be affected through what it exports. We take the degenerate and strongest case now and keep the general shape for later:

```antt
record Import { module : List ℕ ; name : List ℕ ; type : FuncType ; Contract : HostContract }   -- for Rattle-to-Wasm; unused now
-- What an embedder may do to an instance between calls.
data HostMove = write (at : ℕ) (bytes : List ℕ) | call (export : List ℕ) (args : List Val)
Respects : (writable : ℕ → Bool) → List HostMove → Type 0      -- every write lies inside `writable`; calls are not nested
```

For an island module the import list is empty, so there is nothing to assume about host *functions*. What is assumed of the shim is only `Respects` with `writable` = the IN region, plus that it applies the stream as §6 says. The module's own guarantee needs no assumption: by `decode` it has no imports, so a call can affect nothing outside its memory, its globals and its result.

### 4.4 `client_wasm/specs`: blobs, streams and the DOM model

```antt
-- Blob.antt (§5): total, pure.
encode_values  : List SValue → List ℕ
decode_model   : (tys : List STy) → List ℕ → Option (List SValue)       -- exact length; ints clamped; a Bool byte is 0 or 1
decode_message : SChecked → List ℕ → SMessage                           -- total: malformed bytes read as an unknown tag
-- Stream.antt (§6)
data Cmd = …one constructor per row of §6.2, with strings as List ℕ…
read_stream : (mem : List ℕ) → (out_ptr count : ℕ) → Option (List Cmd)  -- follows string addresses into mem
-- Dom.antt: what the shim's interpreter does, as a function. This file is the specification of shim.js.
record Dom { … a table from refs to nodes, the root, each node's tag, text, attributes, properties, handlers, children … }
apply   : Cmd → Dom → Dom
html    : Dom → List ℕ                         -- serialisation from the root; empty text nodes contribute nothing
handles : Dom → List (ℕ × ℕ × ℕ × ℕ)           -- (ref, event, tag, mode) of reachable elements, in document order
timers  : List Cmd → List Bool → List Bool     effects : List Cmd → List SEffect     dispatches : List Cmd → List ℕ
-- View.antt: the DOM an island has at a model, defined by the canonical build stream.
build   : SChecked → List SValue → List Cmd
dom_of  : SChecked → List SValue → Dom         -- apply-all (build c m) empty
Shows   : SChecked → List SValue → Dom → Type 0   -- the reachable tree and its ref table are those of dom_of c m
```

Two lemmas tie the DOM model to what reviewers already read; they are pure AnTT, need no Wasm, and are proved once:

```antt
html_agrees    : well_formed c → html (dom_of c m) ≡ render c m []          -- the server's bytes (client/expr/specs)
handles_agree  : well_formed c → handles (dom_of c m) ≡ view_handlers c m     -- which element sends which message
```

### 4.5 The theorem

```antt
record Correct (c : SChecked) (lim : Limits) (bytes : List ℕ) : Type 0 where
  module  : Module
  decodes : Decodes bytes module                 -- the file is this module (and so has no imports)
  valid   : valid module ≡ true                  -- a conforming engine accepts it
  start   : (s : Store) × (instantiate module ≡ Some s) × Header lim s × Unmounted s
  mounts  : (s : Store) (blob : List ℕ) → Unmounted s → Input s blob →
            Runs module s "mount" [ v32 (length blob) ] λ o.
              case decode_model c.ftys blob of
                None   → Returned o none × Same s o
                Some m → (Fits-mount c lim m → Returned o (count cmds) × Holds c m o.store × Stream o cmds
                                               × (cmds ≡ build c m ++ start_cmds c m))
                         × (¬ Fits-mount c lim m → (Trapped o ⊎ Returned o none) × Unmounted o.store)
  steps   : (s : Store) (m : List SValue) (inb : List ℕ) (D : Dom) → Holds c m s → Input s inb → Shows c m D →
            let msg = decode_message c inb ; r = specs.step c m msg in
            Runs module s "step" [ v32 (length inb) ] λ o.
                (Fits c lim m msg → Returned o (count cmds) × Holds c r.model o.store × Stream o cmds
                    × Shows c r.model (apply-all (dom_cmds cmds) D)
                    × (timers cmds (active c m) ≡ active c r.model)
                    × (effects cmds ≡ r.effects))
              × (¬ Fits c lim m msg → Trapped o × Holds c m o.store)
```

`compile`'s contract is `ensures { specs.Correct c.now limits result }` (through the embedding of `Checked` that `client/expr/specs/Embed.antt` drafts). In words: **for every checked island, every model and every input the shim can write, running the emitted file under the Wasm semantics leaves exactly the model that `client/expr/specs.step` gives, emits exactly its effects and timer changes, and emits DOM commands after which the page shows what the server would render for the new model; if a step does not fit the declared limits the module traps and the old state stands.** `Holds c m s` says that store `s` has the header and static data intact, is mounted, and holds `m` in its active model region; `Input s b` that `b` lies at `in_ptr`; `Stream o cmds` that `read_stream` of the final memory at `out_ptr` gives `cmds`; `start_cmds` are the `TIMER` commands of the initially active subscriptions and the `DISPATCH` of `on_mount`.

The stream of a *step* is specified by what it does (`Shows … (apply-all …)`), not by equality with one diff algorithm, so reviewers read `apply` and `render`, never a diff, and the compiler may improve its patches without changing the contract. The stream of a *mount* is `build`, exactly.

| Proved (when the proofs exist; today nothing is) | Assumed |
|---|---|
| The file decodes to the intended module (`Decodes`) | Our `decode`, `valid`, `exec` say what the Wasm 1.0 standard says for this subset |
| The module validates | The browser's engine implements that standard |
| Mount and step compute the spec's model, effects, timers and a DOM that shows `render`'s bytes | The shim performs each command as `Dom.apply` models it and respects §7.2 |
| No trap except declared exhaustion; termination; atomic steps | The browser's DOM, `TextDecoder`/`TextEncoder`, `fetch`, timers |
| `html_agrees`, `handles_agree`, blob round trip | AnTT, the Rattle toolchain and the x86/Linux model for the server-side compiler (Rattle's `THREAT_MODEL.md`) |
| | `client/expr`'s own contracts (evaluator ≡ `specs.step`, `render`), which are still unproved |

## 5. Bytes that cross the boundary (exactly)

All integers little-endian.

### 5.1 Blob

| Value | Encoding |
|---|---|
| `Int` | 8 bytes, two's complement |
| `Bool` | 1 byte, 0 or 1 |
| `Str` | `u32` length, then the bytes |
| `Ints` | `u32` count, then count × 8 bytes |
| `Strs` | `u32` count, then each string as a `Str` |

A **model blob** is the fields' values in declaration order, concatenated; a **record blob** (procedure arguments, replies, channel events) is a shape's fields in shape order. Decoding fails unless the bytes are consumed exactly, every length stays inside the blob and every `Bool` byte is 0 or 1; an out-of-range `Int` is clamped, as `Checked::model` does. UTF-8 validity is not checked: strings are opaque bytes to the module, and `TextDecoder` replaces what is malformed.

### 5.2 Message (written by the shim at `in_ptr`)

| Offset | Field |
|---|---|
| 0 | `tag: u32` |
| 4 | `kind: u32` — 0 none, 1 `Int`, 2 `Str`, 3 record, 4 error |
| 8 | `now: i64` — `Date.now()` |
| 16 | payload: kind 1: 8 bytes; kind 2: a `Str`; kind 3: a record blob of the message's shape; kind 4: `code: i64`, `u32` count, then count × three `Str`s (field, code, message) |

`step(len)` gets the total length. A message shorter than 16 bytes, longer than `in_cap`, with an unknown tag or with a payload that overruns `len` is a no-op (model unchanged, empty stream). A payload whose kind does not fit the message's declared payload, or (kinds 3, 4) fails the shape's bounds, reads as "no argument", exactly as `ArgInt`/`ArgStr` read 0 and `""` today. Kinds 3 and 4 are reserved until `next` merges (§8.2).

### 5.3 The page

`client_shim::embed` emits, for each island:

```html
<div class="cascabel-wasm">
  <input type="hidden" name="cascabel-wasm" value="NAME.HASH16" autocomplete="off">
  <input type="hidden" name="cascabel-sri" value="sha256-BASE64" autocomplete="off">
  <input type="hidden" name="cascabel-model" value="LOWERCASE HEX OF THE MODEL BLOB" autocomplete="off">
  …the view's root element, rendered by client_expr::render (unchanged)…
</div>
```

`HASH16` is the first 16 hex digits of the SHA-256 of the module, which is served at `/_cascabel/wasm/NAME.HASH16.wasm`. Class and input names differ from the JavaScript runtime's so both can be on one page during the transition.

## 6. The command stream (exactly)

A stream is `count` entries at `out_ptr`. Each entry is 24 bytes: six `u32` words `[op, a, b, c, d, e]`; unused words are 0. A **string** argument is the address of a `Str` object (`[len: u32][bytes]`) anywhere in memory, valid until the next call. `NONE` is `0xFFFFFFFF` (a message tag that is "none").

### 6.1 Refs

`ref = inst × 4096 + tok`. `tok` is the index of the token that creates the node (`MAX_NODES` is 4096). `inst` is 0 for a node outside every `Each`, and `k + 1` for a node in instance `k` of its `Each` (there is no nested `Each`). The shim keeps `tbl[tok][inst]`, an array of arrays. Token to node: `Open`, `Void`, `Slot` create an element; `Text` creates a text node; an `EndWhen` or `EndEach` token names an **anchor**, an empty text node that stays in place after the block's content so that content can be inserted before it. Anchors and empty text nodes are invisible in `innerHTML`, so in the DOM model the built tree serialises to the server's bytes. (A real browser writes a boolean attribute as `disabled=""`, so the browser test compares against the server's HTML after the browser has parsed and re-serialised it.)

### 6.2 Commands

| op | Name | a, b, c, d, e | The shim does |
|---|---|---|---|
| 1 | `ELEM` | ref, tag (string), kind | `tbl[ref] = createElement(tag)`; kind 1 marks a slot |
| 2 | `TEXT` | ref, text | `tbl[ref] = createTextNode(text)` |
| 3 | `ATTR` | ref, name, value | `setAttribute(name, value)`; if name is `value` and the element's `value` property differs, set it |
| 4 | `FLAG` | ref, name, on | `toggleAttribute(name, on ≠ 0)`; for `checked` and `selected` also set the property |
| 5 | `ON` | ref, event, tag, mode | record on the element: event (0 click, 1 input, 2 submit) sends message `tag`; mode 1 sends the element's value as a `Str` |
| 6 | `APPEND` | parent, ref | `tbl[parent].appendChild(tbl[ref])` |
| 7 | `BEFORE` | next, ref | `tbl[next].parentNode.insertBefore(tbl[ref], tbl[next])` |
| 8 | `REMOVE` | ref | `tbl[ref].remove()` |
| 9 | `SETTEXT` | ref, text | `tbl[ref].data = text` |
| 10 | `INST_INS` | lo, hi, k | for each token `lo ≤ t < hi`: insert an empty entry at instance `k` (`tbl[t].splice(k + 1, 0, undefined)`) |
| 11 | `INST_DEL` | lo, hi, k | for each `t`: `tbl[t].splice(k + 1, 1)` |
| 12 | `INST_RESET` | lo, hi | for each `t`: `tbl[t].length = 1` |
| 13 | `ROOT` | ref | replace the island's current root element by `tbl[ref]`; first move into each new slot element the children of the old element with the same `id` |
| 14 | `TIMER` | index, ms, tag | start interval `index` (clearing any earlier one) that sends `tag` |
| 15 | `UNTIMER` | index | clear interval `index` |
| 16 | `DISPATCH` | tag | after this stream, send message `tag` with no argument |
| 17 | `REFRESH` | form id, target id, ok, fail | as `client/DESIGN.md` §7.1: POST the form, put the fragment into the slot, mount islands inside it, send `ok` or `fail` |
| 18 | `CALL` | path, signature hash, body (address of `[len][record blob]`), ok, fail | reserved (§8.2) |
| 19 | `RELOAD` | target id, href, ok, fail | reserved |
| 20 | `LISTEN` | index, `NAME.HASH`, tag, resync | reserved |
| 21 | `UNLISTEN` | index | reserved |

The shim applies entries in order and treats an unknown op as an error (H6). Element order in a stream: an element's `ATTR`/`FLAG`/`ON` and its children's commands come before the `APPEND` or `BEFORE` that attaches it, so nodes are built detached.

### 6.3 What the module emits (the compiler's freedom, within the theorem)

- **Mount**: `build c m`: for each token in order, create the node, set static and dynamic attributes, attach to its parent with `APPEND`; a true `When` builds its content then its anchor, a false one only its anchor; an `Each` builds each instance (`INST_INS` then the body with `inst = k + 1`) then its anchor; finally `ROOT`. Then the start commands.
- **Step**: evaluate the view's nodes under the old model and under the new one. For each dynamic site compare the two values and emit `SETTEXT`, `ATTR` or `FLAG` only if they differ. `When`: both true, patch inside; became true, build the content and `BEFORE` each of its top-level nodes at the anchor; became false, `REMOVE` each top-level node and `INST_RESET` every `Each` inside. For both `Each` key kinds the Wasm patcher retains only the equal prefix of scalar values. It removes the old suffix in reverse order and builds the new suffix before the anchor. This resets focus and uncontrolled inputs from the first changed record. Supply distinct immutable record IDs for stateful rows. Equal values at the same position are indistinguishable. A reorder can consume more output capacity than a positional text patch.

Removing or resetting list instances invalidates outstanding REFRESH responses for the whole island. A fresh request can populate its slot again. This conservative rule also discards unrelated pending form refreshes on that island. RPC and push have their own semantics. The full rebuild renderer resets all controls on each update, including before reading a submitted form. The incremental renderer preserves edits on unchanged rows. Run `client/shim/test/identity.sh` with OUT pointing to a build containing gen_wtraces for the real Chromium trace. This is behavioral evidence.
- A step may always fall back to `INST_RESET` everything, `build`, `ROOT`. That is correct under §4.5 and loses only focus and caret, so it is the compiler lane's first milestone and its escape hatch.
- Subscriptions: `TIMER` when a subscription's `active` goes false to true, `UNTIMER` for true to false. Effects follow, in the arm's order.

## 7. Trusted base, before and after

| | Today (`client/js` + `client/runtime`) | With Wasm |
|---|---|---|
| Hand-written JavaScript | `runtime.js`, 298 lines: integer primitives on doubles, vnode normalisation, HTML serialiser, adoption, keyed diff, events, timers, refresh | `shim.js`, **hard limit 200 lines of at most 100 columns** (the check script fails above it); the part without `CALL`/`RELOAD`/`LISTEN` at most 140. No arithmetic, no diff, no model, no JSON |
| Generated code | JavaScript text per island; unverified, and unverifiable against any official semantics | A Wasm module; the theorem of §4.5 is about its bytes |
| Language semantics relied on | All of ECMAScript as V8/SpiderMonkey/JSC implement it; our own model of a subset | About 50 MVP integer and memory instructions whose official semantics is mechanised (WasmCert, SpecTec); our AnTT transcription of them until it is checked against those |
| Numbers | IEEE doubles assumed to model integers below 2^53 | `i64`; no assumption |
| Strings | UTF-16 in the browser, UTF-8 on the server; assumed to correspond | UTF-8 bytes on both sides; `TextEncoder`/`TextDecoder` at the edge |
| Model transport | `JSON.parse` of a hidden input | hex of a blob, validated by compiled code |
| Browser | JS engine, DOM, `fetch`, timers | Wasm engine (the MVP subset is its oldest and most tested part), DOM, `fetch`, timers, the small JS the shim uses |
| CSP | `script-src 'self'` | `script-src 'self' 'wasm-unsafe-eval'`: allows compiling Wasm bytes, not `eval` (both checked, §0.2) |
| Proof tools | AnTT; nothing proved | AnTT; nothing proved **yet** (§11 is the order) |

### 7.1 Serving and integrity

- **Module**: `GET /_cascabel/wasm/NAME.HASH16.wasm`, status 200, `Content-Type: application/wasm` with no parameter (required, §0.2), `Cache-Control: public, max-age=31536000, immutable` (the name contains the hash), the static sandbox CSP, and Cascabel's `X-Content-Type-Options: nosniff`. A request whose hash is not the current one gets 404.
- **Integrity**: the server computes the SHA-256 of each module at start-up; the page carries `sha256-BASE64` (§5.3); the shim loads with `WebAssembly.compileStreaming(fetch(url, {integrity, credentials: "same-origin"}))`, once per URL, then `WebAssembly.instantiate(module, {})` per island. This binds a page to the exact module its model blob was encoded for (a stale cached module cannot meet a new model layout) and makes a module altered between server and browser fail to load. It is defence in depth and version binding, not part of the theorem.
- **Shim**: `GET /_cascabel/shim.js`, `text/javascript`, loaded by one `Html::script_src` tag. An `integrity` attribute on that tag needs a new constructor in `cascabel_core`; recorded as follow-up, not done here.
- **CSP**: `server/src/http.rs`'s `HTML_CSP` has no `'wasm-unsafe-eval'` and existing crates are not edited in this workflow. `client_shim::allow_wasm(Response) -> Response` replaces the header on a page response, so an app serves island pages through `.get` handlers for now. **Follow-up at merge (one line):** add `'wasm-unsafe-eval'` to `HTML_CSP`, after which `.page` and layouts work. It widens nothing for an attacker who cannot already run script: only same-origin script can call the Wasm API.
- **No fallback by default.** If Wasm is unavailable or the module fails to load, the page stays as the server rendered it and the shim logs one error.

### 7.2 What the shim must do (the assumptions of §4.5, as review points)

- **H1** Instantiate with an empty import object; read `in_ptr`, `in_cap`, `out_ptr` from the header; refuse a module whose magic or version differ.
- **H2** Write only inside `[in_ptr, in_ptr + in_cap)`, and only between calls.
- **H3** One call at a time; apply the whole stream, in order, before the next call. `DISPATCH`, timers and effect completions queue their messages.
- **H4** Each command does exactly its row of §6.2, on the node the table gives.
- **H5** A message's `tag` comes only from an `ON`, `TIMER`, `DISPATCH` or effect command; `now` is `Date.now()`; a `Str` payload is the element's value encoded by `TextEncoder.encodeInto`, and an event whose value does not fit is dropped with a warning.
- **H6** Fail-stop: if a call throws (a trap) or a command fails, clear the island's timers, send it nothing more, and log one error. Never continue on a half-applied stream.
- **H7** No `eval`, no `new Function`, no `innerHTML` except a same-origin `text/html` fragment into a slot, no dynamic `import`.

## 8. Fit with the rest

### 8.1 First paint
Unchanged: the server evaluates the island with `client_expr::render` and sends HTML. At mount the shim builds the DOM from the stream and swaps it for the server's root (`ROOT`), keeping each slot's server-rendered children. By `html_agrees` the swap changes nothing visible. Cost: focus, and text typed into an input before the module loaded, are lost at mount. Hydrating the existing nodes instead is a shim-only refinement (a second interpretation of the same build stream) and a non-goal now.

### 8.2 Typed procedures, push and forms (branch `next`, `DESIGN-SERVER-CALLS.md`)
The `next` design's effects and messages cross as stream entries and message kinds already reserved here:

| `next` | Here |
|---|---|
| `Call { call, ok, fail }` with guard `when` and evaluated arguments | the module evaluates `when`; if true it writes the argument **record blob** into the arena and emits `CALL` |
| reply `{"ok": …}` / error | the shim passes the response body to `step` as kind 3 (record blob) or kind 4 (error); the module checks it against the shape's bounds. `next`'s compiled JavaScript validators (`dec`, `P.vInt`, …) become compiled Wasm, inside the theorem. A transport failure is kind 4 with code 5 and no issues, written by the shim |
| `Reload` | `RELOAD`, handled like `REFRESH` with a GET |
| `listen` / `active_listens` | `LISTEN` / `UNLISTEN`, diffed like timers; one `EventSource` per page in the shim; each event's data is passed as kind 3 |
| `Utf8Len`, `IsInt`, `ToInt`, `RecInt` …, `ErrCode`, `ErrIssue` | byte loops in the module. `Utf8Len` is the string's length: the surrogate-pair arithmetic of `P.utf8len` disappears, and §3.5 of that design ("strings are well-formed") holds by construction |

**One change is needed on `next` at merge, and it is not made here:** the shim has no JSON. So the server must also speak record blobs: `client_expr::wire` gains `record_blob(&Shape, &Record) -> Vec<u8>` and `record_from_blob` (total, plain Rattle, a round-trip theorem that is an easy first proof); the procedure route accepts and answers `application/vnd.cascabel.record` beside JSON; event-stream `data:` lines carry the blob in hex when the subscriber asked for it. JSON stays for the JavaScript backend and for non-browser clients. Until then `client_wasm` implements `Refresh` only and refuses (`CompileError::Unsupported`) an island that uses the new effects.

**Forms.** Schema-derived client checks are island expressions, so they compile like any other node. Server and client now evaluate the same checks on the same bytes; the one-directional theorem of that design is unaffected.

### 8.3 The JavaScript backend
`client/js` and `client/runtime` stay in the tree, unchanged, as a **second oracle**: the differential tests become three-way (evaluator, JavaScript, Wasm). They are not a production fallback (serving both doubles the trusted base). Retire them in two steps: stop serving them once the Wasm path passes the browser test on every example including `next`'s; delete them, with `specs/Js.antt` and its drafted agreement statements, once layers P1 to P4 of §11 are proved, since from then the Wasm path has more evidence than the JavaScript one ever had.

## 9. The three crates (interfaces are exact)

| Crate | Folder | Language | Depends on | Scratch, ports |
|---|---|---|---|---|
| `wasm_spec` | `client/wasm_spec/` | `specs/*.antt`; reference interpreter in the Rust dialect (`src/lib.rs`) | `std` only | `$CASCABEL_SCRATCH/wasm/spec/`, 4751 |
| `client_wasm` | `client/wasm/` | plain Rattle (`src/*.rt`) + `specs/` + `proofs/`; test binaries in the Rust dialect | `client_expr`, `cascabel_core`, `std`; tests also `wasm_spec` | `…/wasm/wasm/`, 4752–4753 |
| `client_shim` | `client/shim/` | `src/shim.js` + Rust dialect (`src/lib.rs`) | `cascabel`, `cascabel_core`, `client_expr`, `client_wasm`, `std` | `…/wasm/shim/`, 4754–4759 |

The interface between `wasm_spec` and `client_wasm` is the **Wasm binary format** and the AnTT names of §4, not shared Rattle types: the compiler owns its AST and encoder, the spec crate owns its decoder, validator and interpreter. Each crate has `src/`, `specs/Lib.antt`, `proofs/`, `BUILD.bazel`, a `README.md` with an honest Status, and its own `build.sh`/`check-with-rattle.sh` modelled on the root ones (unproved builds, `OUT` under the scratch folder above; the root `build.sh` table is not edited, so list the three `CRATES` lines to add at merge in your README). Ports 4701–4704, 4721–4729 and 4741 belong to others.

### 9.1 `wasm_spec`

`specs/`: `Syntax`, `Binary`, `Valid`, `Exec`, `Logic`, `Host` as in §4.1 to §4.3, checked standalone with `antt check` the way `client/js/check-specs.sh` does, plus `proofs/Examples.antt` that runs `decode` and `invoke` by `refl` on at least two real modules.

The reference interpreter is the executable twin of those files, written clause for clause in the same order. It is in the Rust dialect on purpose: an unproved plain-Rattle build has no bounds checks, and a test oracle must fail loudly.

```rust
#[derive(Clone, Copy, PartialEq, Debug)] pub enum Val { I32(u32), I64(u64) }
#[derive(Clone, PartialEq, Debug)] pub enum DecodeError { BadHeader, Truncated, BadLeb, BadSection(u8), SectionOrder(u8), Unsupported(u8), BadType, Trailing }
#[derive(Clone, PartialEq, Debug)] pub enum ValidateError { BadIndex, TypeMismatch { func: u32 }, BadMemory, BadGlobal, BadExport }
#[derive(Clone, PartialEq, Debug)] pub enum InstantiateError { Invalid(ValidateError), DataOutOfRange }
#[derive(Clone, Copy, PartialEq, Debug)] pub enum Trap { Unreachable, OutOfBounds, DivideByZero, Overflow }
#[derive(Clone, PartialEq, Debug)] pub enum Outcome { Returned(Vec<Val>), Trapped(Trap), OutOfFuel, NoSuchExport, BadArguments }

pub struct Module { /* the decoded module, fields private */ }
pub fn decode(bytes: &[u8]) -> Result<Module, DecodeError>;        // exactly the subset of §3; anything else is an error
pub fn validate(module: &Module) -> Result<(), ValidateError>;     // §3.4
impl Module { pub fn pages(&self) -> u32;  pub fn exports(&self) -> Vec<(String, bool)>;  /* (name, is_function) */ }

pub struct Instance { /* module, memory: Vec<u8>, globals, executed: u64 */ }
pub fn instantiate(module: Module) -> Result<Instance, InstantiateError>;      // validates first
impl Instance {
    /// Runs an exported function. `fuel` is the number of instructions it may execute; what is left is written back.
    pub fn invoke(&mut self, export: &str, args: &[Val], fuel: &mut u64) -> Outcome;
    pub fn memory(&self) -> &[u8];
    pub fn write(&mut self, at: u32, bytes: &[u8]) -> bool;         // false, and no change, if out of range
    pub fn executed(&self) -> u64;                                  // instructions executed so far, over all calls
}
```

Binaries (Rust dialect): `wasm_check FILE` prints `valid` or the error and exits 0 or 1; `wasm_run FILE EXPORT [ARG…] [--write AT HEX] [--dump AT LEN] [--fuel N]` prints the outcome, the dumped bytes in hex and the instruction count. Tests: hand-assembled modules for every instruction of §3.2 and every trap; every rejected construct (an import section, a float opcode, `memory.grow`, a non-empty block type, `min ≠ max`); and `test/node_diff.js`, which runs the same module and calls under Node's `WebAssembly` and compares results, traps and the dumped memory with `wasm_run`. Stretch: the official test suite's `.wast` files restricted to these instructions.

### 9.2 `client_wasm`

```rattle
pub const ABI_VERSION: u32 = 1;   pub const ENTRY_BYTES: u32 = 24;   pub const NONE: u32 = 0xFFFF_FFFF;
#[derive(Clone, Copy)] pub struct Limits { pub in_cap: u32, pub out_cap: u32, pub model_cap: u32, pub scratch_cap: u32 }
impl Limits { pub const DEFAULT: Limits = Limits { in_cap: 65536, out_cap: 262144, model_cap: 262144, scratch_cap: 1048576 }; }
#[derive(Clone, Copy)] pub struct Layout { pub pages: u32, pub in_ptr: u32, pub in_cap: u32, pub out_ptr: u32, pub out_cap: u32 }
#[derive(Clone, Copy)] pub enum CompileError { BadLimits, TooLarge, Unsupported }

/// The bytes of a module. The fields are private and only `compile` builds one, so a `Wasm` value is always
/// the output of the compiler for some checked island: nothing else can be served as a module.
#[derive(Drop)] pub struct Wasm { bytes: Vec<u8>, layout: Layout, ghost correct: { specs.Compiled bytes } }
impl Wasm { pub fn as_bytes(&self) -> &[u8];  pub fn into_bytes(self) -> Vec<u8>;  pub fn layout(&self) -> Layout }

#[total] pub fn compile(c: &Checked, limits: Limits) -> Result<Wasm, CompileError>
    ensures { (w : _) → result ≡ Ok w → specs.Correct (embed c.now) limits w.bytes }

// The server's side of §5, and the twins of specs/Blob.antt.
#[total] pub fn encode_model(c: &Checked, m: &Model) -> Vec<u8>
#[total] pub fn decode_model(c: &Checked, blob: &[u8]) -> Option<Model>
#[total] pub fn encode_message(c: &Checked, msg: &Message) -> Vec<u8>
#[total] pub fn push_hex(out: &mut Vec<u8>, bytes: &[u8])                 // lower-case

// Reading a stream back (tests, tools): the twin of specs/Stream.antt and specs/Dom.antt.
#[derive(Drop, Clone)] pub enum Cmd { Elem { node: u32, tag: Vec<u8>, slot: bool }, Text { node: u32, text: Vec<u8> }, /* … one per row of §6.2 … */ }
#[total] pub fn read_stream(memory: &[u8], out_ptr: u32, count: u32) -> Option<Vec<Cmd>>
pub mod dom {                                                             // a model DOM, not a browser
    #[derive(Drop)] pub struct Dom { /* private */ }
    impl Dom { pub fn new() -> Dom;  pub fn apply(&mut self, cmd: &Cmd) -> bool;      // false: the command was impossible
               pub fn html(&self) -> Vec<u8>;  pub fn timers(&self) -> Vec<bool>;
               pub fn take_effects(&mut self) -> Vec<Cmd>;  pub fn take_dispatches(&mut self) -> Vec<u32> } }
```

Inside the crate: `ast.rt` (`Instr`, `Func`, `Module`, mirroring §4.1 name for name, with `impl Model` onto the AnTT types), `encode.rt` (`leb_u32`, `leb_s32`, `leb_s64`, `encode_instr`, `encode(&Module) -> Vec<u8>` with `ensures { wspec.Decodes result (model module) }`), `lib_wasm.rt` (the fixed helper functions every module carries, each a constant instruction list with one `Triple`: `alloc`, `clamp`, `sat_mul`, `str_eq`, `concat`, `show`, `pad2`, list copy/push/remove/nth, `emit`, `commit_value`, `decode_value`, `encode_value`), `nodes.rt` (one instruction sequence per expression node), `view.rt` (build and patch), `link.rt` (header, data segments, exports, `mount`/`step`/`snapshot`). No recursion: forward loops over `nodes()` and `tokens()`, as in `client/js`.

Recommended internal conventions (the lane may change them; `specs/Layout.antt` must say what it chose):
- **Value frames.** Node `i`'s value lives in the 8-byte slot `frame + 8·i` of a frame in the arena; each node compiles to "compute from operand slots, `i64.store` into my slot" and leaves the operand stack empty. A frame is evaluated per context: `update` (old model + message), view under the old model, view under the new model, and per `Each` instance. This is what makes the per-node contract one `Triple` with one frame invariant.
- **Model regions.** A region starts with one 8-byte slot per field, followed by the objects those slots point to. `Field(f)` is one `i64.load`.
- **Globals.** `$bump` (arena pointer), `$cur` (address of the active model region; 0 before mount). `global.set $cur` is the commit.
- **Functions.** One Wasm function per export, per arm, per view block (root, each `When`, each `Each` body) in a build and a patch variant, plus the helpers. Dispatch on `tag` by a chain of `if`.
- **Static data.** Every string of the island (tags, attribute names, ids, hrefs, literals) is a `Str` object in a data segment; the field-type table and (later) shape tables follow.

Milestones, each passing the tests of §10 before the next: (1) encoder and a module with only the header and a `mount` that returns invalid; (2) scalar nodes and `step` with full rebuild; (3) strings and lists; (4) fine patches for text, attributes and flags; (5) `When` and `Each` patches; (6) `snapshot`, timers, `Refresh`.

### 9.3 `client_shim`

`src/shim.js`: one file, `"use strict"`, no dependency, within the budget of §7, meeting H1 to H7. It defines one global, `CascabelWasm`, with exactly:

```
CascabelWasm.mountAll(root)                    mount every `.cascabel-wasm` under root (called once on DOMContentLoaded)
CascabelWasm.attach(instance, wrapper, blob)   tests: mount an already-instantiated module on a wrapper element with a model blob (Uint8Array); returns the island
CascabelWasm.send(island, tag, kind, payload)  tests: write a message (payload: null, a number or BigInt, a string, or a Uint8Array) and run one step
```

and ends with `if (typeof module === "object") module.exports = CascabelWasm;`. It must load in Node without a DOM (guard `document`), so the differential test can drive it against a model DOM.

```rust
pub const SHIM_JS: &str = include_str!("shim.js");
pub const WASM_HTML_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

/// Compiled modules plus the shim. Build once at start-up and keep in the app state.
pub struct WasmIslands { /* per island: Name, Wasm, the 32-byte digest */ }
#[derive(Debug)] pub enum AddError { Duplicate(Name), Compile(CompileError) }
impl WasmIslands {
    pub fn new() -> WasmIslands;
    pub fn try_add(&mut self, island: &Checked) -> Result<(), AddError>;      // compile with Limits::DEFAULT
    pub fn try_add_with(&mut self, island: &Checked, limits: Limits) -> Result<(), AddError>;
    pub fn add(&mut self, island: &Checked);                                  // panics on an error
    /// `file` is `NAME.HASH16.wasm`; a wrong name or hash is 404.
    pub fn respond(&self, file: &str) -> Result<Response, Error>;
    pub fn file_name(&self, name: &Name) -> Option<String>;                   // NAME.HASH16.wasm
    pub fn integrity(&self, name: &Name) -> Option<String>;                   // sha256-BASE64
}
pub trait HasWasmIslands { fn wasm_islands(&self) -> &WasmIslands; }
/// Adds `GET /_cascabel/shim.js` and `GET /_cascabel/wasm/{file}` (typed routes, as client_runtime does).
pub fn routes<S: HasWasmIslands>(builder: RouterBuilder<S>) -> RouterBuilder<S>;
pub fn shim_href() -> Href;
pub fn scripts() -> Html;                                                     // one `Html::script_src(&shim_href())`
/// The markup of §5.3. `None` if the island was not added.
pub fn embed(islands: &WasmIslands, island: &Checked, model: &Model, slots: Vec<Html>) -> Option<Html>;
/// Replaces the response's Content-Security-Policy by WASM_HTML_CSP (§7.1).
pub fn allow_wasm(response: Response) -> Response;
pub fn sha256(bytes: &[u8]) -> [u8; 32];                                      // FIPS 180-4; tested on its published vectors
pub fn base64(bytes: &[u8]) -> String;                                        // RFC 4648, padded
```

`respond` builds the module response with `Response::new(200)` and explicit headers (`StaticType` has no Wasm entry and is not edited): the headers of §7.1 exactly. Also in this lane: `examples/stopwatch_wasm/` (a **new** example folder, written as `wasm_counter` and renamed at integration: the counter and stopwatch islands of `client_expr::examples` served through `.get` handlers wrapped in `allow_wasm`, with `--self-check` for routes and headers).

## 10. Tests

Same island, same messages, three executors of the same module and one evaluator; all must agree.

1. **Traces** (`client_wasm` owns `tests/gen_wtraces.rs`, Rust dialect): `gen_wtraces OUTDIR` writes, for `counter`, `stopwatch` and one island with strings, lists, `When` and `Each`: `NAME.wasm`, and `NAME.wtrace.json`:
   ```json
   {"island":"counter","layout":{"in_ptr":…,"in_cap":…,"out_ptr":…,"out_cap":…},"steps":[
     {"in":"HEX of the model blob","call":"mount","model":"HEX of encode_model","html":"<div …>","subs":[],"effects":[]},
     {"in":"HEX of encode_message","call":"step","model":"HEX","html":"…","subs":[],"effects":[["refresh","save","entries",-1,-1]]}]}
   ```
   `model`, `html`, `subs` and `effects` come from `client_expr` (`step`, `render` with no slots, `active_subs`, `effect_json` as JSON values). Include every message of each island, an unknown tag, a truncated message, saturation at ±`MAX_INT`, a negative `now`, strings with `<"&` and a multi-byte character, lists growing and shrinking, a `When` toggling both ways, an invalid model blob (expect `mount` to return `0xFFFFFFFF`), and one step that exceeds a deliberately tiny `Limits` (expect a trap and an unchanged `snapshot`).
2. **Reference interpreter** (`client_wasm/tests/interp_diff.rs`): runs each trace under `wasm_spec::Instance` with fuel 10^9, applies each stream to `dom::Dom`, and checks after every step: `snapshot` equals `model`; `Dom::html` equals `html`; `Dom::timers` equals `subs`; the effect commands equal `effects`. It also writes each step's raw stream bytes to `NAME.interp.json`.
3. **Node** (`client_shim/test/wdiff.js`): `node wdiff.js shim.js NAME.wasm NAME.wtrace.json [NAME.interp.json]`: instantiates with Node's `WebAssembly`, drives the **real shim** through `attach`/`send` against a small model `document` written for the test, and checks the same four things; with the fourth argument it also checks that V8 produced byte-identical streams to the reference interpreter. That last check is the evidence that our semantics and the engine agree on these modules.
4. **Validity**: every generated module passes `WebAssembly.validate` and `wasm_check`.
5. **Browser** (`client_shim/test/browser.sh`): the `stopwatch_wasm` example served by Cascabel on its own port, loaded in headless Chromium (`chromium_headless_shell-1234`, `--virtual-time-budget`, the `LD_LIBRARY_PATH` of §0.2), with a replay script served as a same-origin file that clicks, waits for ticks, and compares `outerHTML` of each island root with the server's render for the same model, parsed through a `<template>` and re-serialised so that both sides use the browser's attribute spelling (the harness is modelled on `client/runtime/test/browser.sh`). It must also show that the page without `'wasm-unsafe-eval'` stays inert and logs one error.
6. **Until the other crates exist.** `client_wasm` tests under Node with a 60-line harness of its own (no shim) and, if `wasm_spec` is absent, skips (2) and says so. `client_shim` tests against a fixture module assembled by a small Node script in `test/` (header, data segment, a `mount` and a `step` that write canned entries). `wasm_spec` tests against hand-assembled modules. Every README says which of these actually ran.

Everything is built in **unproved** mode unless a README says a proof build ran and shows its output.

## 11. Proof plan (the `exprc` shape)

`exprc` states one theorem as the contract of `compile`, gives each emitting function a contract about what its code does when run on the machine model, proves the encoder against the model's decoder, and composes. Here the machine model is `wasm_spec/specs`. Layers, in order; each is useful alone:

| | What | Kind |
|---|---|---|
| P0 | `wasm_spec/specs` type-check standalone; `decode` and `invoke` run by `refl` on real modules | checked specs, no Rattle |
| P1 | LEB128: `decode_u32 (encode_u32 n ++ rest) ≡ Some (n, rest)`, and the signed forms | pure AnTT, then the contract of `leb_u32` in a **verified** build of the encoder alone (the first real Rattle proof here) |
| P2 | `encode_instr` against `decode`, then functions, sections, `Decodes (encode m) m` | `exprc`'s `Assembler`/`Elf` analogue |
| P3 | The integer helpers as `Triple`s: clamp, saturating add/sub/mul, div, rem, min, max compute `op_add` … of `client/expr/specs` on in-range `i64`s | pure AnTT over instruction lists; closes the "JS numbers" assumption |
| P4 | Scalar nodes: the code for node `i` stores `eval_node` of it; a forward-loop invariant over `nodes()` gives the frame | `exprc`'s `evaluate` analogue |
| P5 | Heap helpers: `alloc`, `str_eq`, `concat`, `show`, lists | separation of arena, model regions, static data |
| P6 | `step`'s model part and commit: `Holds c m → … → Holds c (step c m msg).model` | |
| P7 | Blob round trip; `html_agrees`, `handles_agree` | pure AnTT |
| P8 | Streams: mount is `build`; a step's stream `Shows` the new model | |
| P9 | `valid module`; termination; the only trap is exhaustion | |

Cut from the end. Anything not proved stays a **named hole with its statement**, listed in the README; never weaken a statement to make it check. Follow `docs/building.md` for verified builds, check `free -g` first, and keep a run under about 10 GiB.

## 12. Later: compiling Rattle itself to Wasm

What carries over unchanged: `wasm_spec` (syntax, binary decoder, validator, interpreter and its executable twin, the derived program logic), the encoder and its round-trip proof, the test harness against V8, and the serving and integrity path. What grows: the instruction subset (`call_indirect` and tables for function pointers, `br_table`, the remaining integer operators, `memory.grow`, floats), and the host model: a Rattle program needs imports, so `Host.antt`'s `Import` contracts become live, playing the role the Linux system-call `World` plays in the x86 theorem (Iris-Wasm is the template for stating them). What is new and large: lowering MIR's control-flow graphs to structured control, a shadow stack in linear memory for address-taken locals, a 32-bit `usize` target and a `std` without Linux system calls, and porting the backend's refinement proof to a second machine. Islands would then be ordinary Rattle functions, and this document's compiler becomes one front end among others on the same back end.

**Non-goals now.** Compiling Rattle to Wasm; any post-MVP Wasm feature; imports; hydrating server-rendered nodes; keyed moves; sharing one runtime module between islands (each module carries its helpers; a few kilobytes); a production JavaScript fallback; proving the shim or the engine; checking our semantics against SpecTec or WasmCert mechanically (planned, §4.2); client-side routing, history, animation; the `next` branch's effects before it merges.

## 13. Integration record: deviations from this document

Recorded when the three lanes were merged on branch `wasm`. Smaller deviations are in each crate's `README.md` ("Deviations").

**Integration itself**

- The root `build.sh` lists `wasm_spec`, `client_wasm` and `client_shim` in `CRATES` and builds eight more binaries: `wasm_check`, `wasm_run`, `wasm_spec_self_check`, `wasm_self_check`, `gen_wtraces`, `interp_diff`, `shim_self_check`, `stopwatch_wasm`. `client/shim/build.sh` now delegates to it. `client/wasm/build.sh` and `client/wasm_spec/build.sh` stay per-crate scripts (every crate from source, the `client/js` shape).
- The shim lane's stub `client_wasm` (`client/shim/stub/`) is deleted: the shim builds only against the real compiler. Its hand-assembled fixture modules stay as a regression test of the shim alone.
- `examples/wasm_counter` is renamed `examples/stopwatch_wasm`: the same two islands as `examples/stopwatch` (`examples::counter`, `examples::stopwatch_at(stop route)`), compiled to Wasm. It has its own `smoke-with-rattle.sh`.
- The three-way test (§10) is `client/wasm/test/three_way.sh`. It also runs the JavaScript backend's existing evaluator traces (`gen_traces` output and `client/runtime/test/fixtures`, converted by `client/wasm/test/old_traces.js`), and `gen_wtraces OUTDIR SEED` reseeds the random walks; a `counter-random` walk was added. The old traces record no `dispatches`, so `interp_diff` and `wrun.js` skip that one comparison when a trace has no `dispatches` key. Islands with no compiled module (`notes`, `echo`) are skipped.
- `server/src/http.rs`'s `HTML_CSP` is **not** changed (§7.1 follow-up stays open). Island pages are served through `.get` handlers wrapped in `client_shim::allow_wasm`.
- At the merge into `main` (which carries `DESIGN-SERVER-CALLS.md`), the refusal of §8.2 is `CompileError::Refused(Construct)` rather than `Unsupported`. It names the construct (`Call`, `Reload`, `Listen`, `RecordPayload`, `ErrorPayload`, `RecordRead`, `ErrorRead`), and `client_wasm::refused` decides it before code generation. `Utf8Len`, `IsInt` and `ToInt` are compiled; the record nodes are not. `HTML_CSP` was again left unchanged, on purpose: see docs/wasm.md, "CSP".

**From the lanes (summarised)**

- `wasm_spec`: `Instrs` beside `List Instr` (AnTT refuses nested recursion); `exec` is an abstract machine with label and activation frames rather than the big-step sketch of §4.2 (same `Res` constructors, one unit of fuel per instruction); `decode` is stricter than §3.3 (alignment 0 only, a memory section required, at most 50000 locals); the AnTT `trap` keeps only the store, so trap kinds are compared only between the Rust twin and V8.
- `client_wasm`: `ast::Instr` is flat (block/loop/if/else/end markers); the conversion `nest` to `wasm_spec`'s nested form is a named hole. Extra public items `compile_rebuild`, `decode_message`, `dom::Dom::handles`. Duplicate attribute names are `Unsupported`. When a flag attribute changes, all attributes of that element are re-emitted in declaration order. `Each` is patched positionally (no keys). The stream reader and the DOM model are executable (`src/stream.rt`, `src/dom.rs`); `Dom.apply`, `html`, `View.build`, `Shows` and the post-conditions of `Correct.antt` are holes.
- `client_shim`: ops 18–21 (`CALL`, `RELOAD`, `LISTEN`, `UNLISTEN`) are not implemented and fail-stop as unknown ops; `client_wasm` refuses islands that would need them. One error is logged per island, not per page, when a module cannot load. A flag attribute toggled off and on moves to the end of the attribute list in the browser (the module re-emits the whole list, so the DOM ends equal to `render`). `shim.js` is served without integrity or a hashed URL.
- A Rattle code-generation difference found by the `client_wasm` lane (a sign-extending cast whose high byte read back as 0) is worked around in `encode::leb_s32` and recorded in `RATTLE-FINDINGS.md`.
