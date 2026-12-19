# Proof status: Cascabel islands on WebAssembly

Last run: 2026-12-19 (`rec/wasm-p8-p9`, on main a9f95bb). Everything below marked "checked" was accepted by the real
checker on this host, with no hole and no axiom of its own: either `antt` (standalone, `--no-cache`)
or a verified Rattle build (`./verify.sh` / `bazel build`, exit 0). Re-check everything from repo root:

```sh
VERIFY_STRICT=1 ./verify.sh //client/wasm:client_wasm //client/wasm:wasm_self_check //client/wasm:gen_wtraces \
    //client/wasm:interp_diff //client/wasm_spec:wasm_spec //client/wasm_spec:wasm_check \
    //client/wasm_spec:wasm_run //client/wasm_spec:wasm_spec_self_check
./client/wasm/proof-checks/check-proofs.sh                  # AnTT only
./client/wasm/proof-checks/check-proofs.sh --bazel --mutants  # + Rattle verified builds + 34 mutants
```

Also checked in `lane/wasm-p4`: `OUT=$CASCABEL_SCRATCH/wasm-p4/proofs/spec ./client/wasm_spec/check-specs.sh --no-cache` (exit 0).

**What the proofs are against.** The Wasm semantics is `client/wasm_spec/specs` (`Binary.antt`
`decode`, `Exec.antt` `exec`/`invoke`), which was transcribed by hand from Wasm 1.0. It is
trusted, not proved. The evidence that it says what the standard says is a test: it agrees with
V8 on the `wasm_spec` corpus. Nothing here is proved against SpecTec or WasmCert definitions.

The meaning of an island is `client/expr/specs/Lib.antt` (`op_add`, `clamp`, ...). The Rust
evaluator in `client_expr` has not been proved equal to those specs; that equivalence and the host
shim obligations H1–H7 (`client/WASM-DESIGN.md` §7.2) remain assumptions of the end-to-end claim.

## Four kinds of result

| Kind | What |
|---|---|
| (a) type-checks, no hole | all of `wasm_spec/specs` (the 4 derived rules of `Logic.antt` are proved in place) and all of `client/wasm/specs`, including the statement `Theorem.antt` (`Correct`, `Compiled`) |
| (b) lemmas checked by the verified build (and by `antt` in `check-proofs.sh`) | wasm_spec: `Logic` (P0), `Mono`, P1 (`lemmas/Codec`), P2 (`lemmas/ModuleCodec`, `lemmas/NestCodec`); client_wasm: P3 (`lemmas/Ints`, `lemmas/IntTriples`), P4 (`lemmas/Nodes`), P5 (`lemmas/Heap`), P6 (`lemmas/Commit`), P7 (`lemmas/BlobRoundTrip`, `specs/Dom`, `specs/View`, `lemmas/ViewAgrees`), P9a per scalar construct (`lemmas/Valid`) |
| (c) contracts of Rattle code proved in a verified build | `//client/wasm:client_wasm`, `:wasm_self_check`, `:gen_wtraces`, `:interp_diff`, `//client/wasm_spec:wasm_spec`, `:wasm_check`, `:wasm_run`, `:wasm_spec_self_check` (`./verify.sh`: `proved`, `Axioms: none`, `Unproved modules: none`), plus standalone `proof-checks/wasm_leb` and `proof-checks/wasm_encode` |
| (d) statements only, not proved | `Correct` / `Compiled` (`specs/Theorem.antt`): no contract in `src/` names them yet. P8, P9 beyond scalar nodes, `encode::encode` vs `ModuleCodec`, `read_stream` vs `Stream.read_stream`, blob/message code vs `Blob.antt`: see "Outstanding obligations" below |

*Note on `client/wasm/check-specs.sh`:* `client/expr/specs/Lib.antt` imports Bazel-only
`Rattle.cascabel_core` / `Rattle.client_expr.types` (`pub mod Facts`), so `client/wasm/check-specs.sh`
fails on unmodified specs that import `client/expr/specs`. `proof-checks/check-proofs.sh` extracts
`Lib.antt`'s pure-AnTT section verbatim into its scratch mount so `Ints.antt`, `IntTriples.antt`,
`BlobRoundTrip.antt`, `Nodes.antt`, `Heap.antt`, `Commit.antt`, `Dom.antt`, `View.antt`, and
`ViewAgrees.antt` check against the exact live definitions.

## Proved and checked

### P0 & Logic (`client/wasm_spec/specs/Logic.antt` + `proofs/Mono.antt` + `proofs/LogicProofs.antt`)

- `exec_mono`, `invoke_mono`, `triple_seq`, `triple_block` are proved in `specs/Logic.antt` itself
  (statements unchanged; `proofs/LogicProofs.antt` re-exports them). `wasm_spec/check-specs.sh` now
  requires 0 holes, and `//client/wasm_spec:wasm_spec` and its three binaries are `proved` in the
  verified build (before: `FAILS (contracts)` / blocked). `//client/wasm:interp_diff` is therefore
  `proved` too. `proofs/Examples.antt` checks `decode` and `invoke` by `refl` on 3 modules.

### P1 & P2: LEB128, nested instructions, sections, and full module decode (`wasm_spec/lemmas/`, checked by the build)

1. **`Codec.antt`** (25 decls, 0 holes):
   - LEB128: `uleb_leb`, `u32_leb`, `sleb_pos`, `sleb_neg`, `s32_leb`, `s64_leb`, `leb_uk_fuel`, `leb_u_small`, `leb_u_big`.
   - Flat instructions: `instr_codec : Flat i → read_instr f (enc_flat i ++ rest) ≡ some (i , rest)`.
2. **`ModuleCodec.antt`** (133 decls, 0 holes):
   - Nested structured instructions: `instr_roundtrip` and `instrs_roundtrip` with fuel, covering
     `block`, `loop`, and `if_` / `else` / `end`, plus `expr_roundtrip`.
   - Function bodies: `rle_locals_expand`, `code_func_roundtrip`, `code_roundtrip`.
   - All 7 subset sections: `typesec_roundtrip`, `funcsec_roundtrip`, `memsec_roundtrip`,
     `globalsec_roundtrip`, `exportsec_roundtrip`, `codesec_roundtrip`, `datasec_roundtrip`,
     `zip_funcs_roundtrip`, `sections_roundtrip`, `module_sections_ok`, `module_of_enc`.
   - **Full module theorem**: `encode_decodes : (m : Module) → ValidEnc m → Decodes (enc_module m) m`.
3. **`NestCodec.antt`** (24 decls, 0 holes):
   - Connects the flat instruction representation (`FInstr`, matching `client/wasm/src/ast.rt::Instr`)
     and encoder (`enc_finstr`, matching `src/encode.rt::encode_instr`) to `ModuleCodec.enc_expr` via
     a spec-level `nest` folder:
     `nest_encode : All ValidFInstr fs → NoEmptyElse fs → nest fs ≡ some is → ValidList is × (enc_finstrs fs ++ (0x0B ∷ []) ≡ enc_expr is)`.
   - `NoEmptyElse` records that `enc_finstr f_else` emits `0x05` (matching `encode.rt`), whereas
     `ModuleCodec.enc_instr (if_ thn inil)` omits `0x05` when the else branch is empty (`inil`). Every
     `else_()` emitted by `client/wasm/src/` has a non-empty else branch.

### Real Rattle verified builds (kind c: `//client/wasm:client_wasm` + `wasm_leb` & `wasm_encode`, Bazel exit 0)

- **`//client/wasm:client_wasm`, `//client/wasm:wasm_self_check`, `//client/wasm:gen_wtraces`**
  (`VERIFY_STRICT=1 ./verify.sh`, verdict `proved`, `Axioms: none`, `Unproved modules: none`;
  `//client/wasm:client_wasm.dev -- --threads 8` passes its trial):
  - **All 9 crate modules** (`ast.rt`, `encode.rt`, `lib_wasm.rt`, `nodes.rt`, `view.rt`, `link.rt`,
    `stream.rt`, `lib.rt`, and Rust-dialect `dom.rs`) pass `contracts`, `theorem`, and `typing`
    with 0 holes and 0 axioms, elaborating `specs/{Lib,Layout,Blob,Stream,Dom,View,Encode,Embed,Theorem,Lemmas}.antt`,
    `lemmas/*.antt` (P3–P7, P9a) and `proofs/{Lib,Invariants,EncodeLoop,BlobExamples,LayoutExamples,StreamExamples}.antt`.
    That the lemmas are really checked was confirmed by breaking one (`lemmas/Ints.antt:61`):
    the contracts step of `//client/wasm:client_wasm` then fails.
  - **Safety, bounds, overflow, cast-range, and termination:** every slice/vector index, arithmetic
    operation, integer/pointer cast (`cast_unsigned` / `cast_signed`), shift width (`< 64`), and
    loop termination measure across the compiler is proved safe. Every pure helper, `encode.rt`,
    `stream.rt`, `ast.rt`, `lib_wasm.rt`, `Statics`, `link::{align8, push_u32, push_i64, payload_word,
    bytes_same, export}`, `view::{matching, push_arg, push_ref, cmd, event_code, attr_spec_name,
    attach, eval_instance, when_node_slice}`, `nodes::{clamp_const, is_ty, slot, addr, truth,
    slot_or_trap, addr_or_trap, truth_or_trap, ty_of_slice, rec_default, int_text}`, and
    `lib::{put_u32, put_i64, put_str, put_value, get_u32, get_i64, clamp_i, get_str,
    get_str_bounded, push_hex, hex_lower}` is proved `#[total]`.
    - *Note on `#[total]` for `Checked`/`Model` callers:* functions in `lib.rt`, `nodes.rt`,
      `view.rt`, and `link.rt` that call `client_expr::Checked` or `client_expr::Model` slice
      getters (`nodes()`, `tokens()`, `fields()`, etc.) omit `#[total]` because those getters in
      `client/expr/src/lib.rt` (outside `client/wasm/`) are not marked `#[total]`. Their loops
      and index/bounds/overflow obligations are still proved.
  - **Encoder functional contracts proved inside `client_wasm` (`src/encode.rt` + `specs/Encode.antt` + `proofs/EncodeLoop.antt`):**
    - `leb_u32`: `appends` (`specs.leb_u v`), `decodes` (`specs.U32Decodes v`), `#[total]`.
    - `leb_s64`: `appends` (`specs.leb_s_z v`), `decodes` (`specs.S64Decodes v`), `#[total]`.
    - `leb_s32`: `appends` (`specs.leb_s 32 v`), `decodes` (`specs.S32Decodes v`), `#[total]`.
    - `mem`: `appends` (`specs.enc_mem op offset`), `#[total]`.
    - `encode_instr` (all 32 `Instr` variants, all `u64` values `0..2^64-1`):
      `appends` (`specs.enc_instr i`), `decodes` (`specs.InstrDecodes i`), `#[total]`.
    - `encode`: `#[total]`, `8 ≤ length b` on `Ok b` (checks section/table `u32` bounds).
  - **Compiler layout & structural invariants proved inside `client_wasm`:**
    - `Layout` (`valid`: `pages ≤ 16384`, `24 ≤ in_cap`, `24 ≤ out_cap`, `in_ptr + in_cap ≤ 2^30`,
      `out_ptr + out_cap ≤ 2^30`), `Lay` (`bounds`: all regions `≤ 2^30`, `8 * fields ≤ model_cap`,
      `8 * nodes < 2^32`), `Statics` (`bounds`: `base + length bytes ≤ 2^30`), `Wasm` (`header`:
      `8 ≤ length bytes`), `compile` / `compile_rebuild` (`8 ≤ length w.bytes`,
      `w.layout.in_cap ≡ limits.in_cap`, `w.layout.out_cap ≡ limits.out_cap`),
      `view::matching` (`length result ≡ length tokens.now`), and `get_str` / `get_str_bounded`
      (`p.1 ≤ length b.now`).
  - *Downstream Bazel targets:* `//client/shim:client_shim` loads Shim and Examples through
    the spec and proof module headers. Its route handlers require `S: 'static`.
- **Standalone proof checks (`proof-checks/wasm_leb` & `proof-checks/wasm_encode`, Bazel exit 0):**
  retained verbatim for the 5 Bazel mutant checks in `check-proofs.sh --bazel --mutants`.
- *Limitation:* the functional contracts of `compile` (`Correct`), `encode` (`Decodes`),
  `read_stream`, `encode_model` / `decode_model` and `encode_message` / `decode_message` are NOT in
  `src/` (488a2bc removed the drafts, which named specs that did not exist). Their targets now exist
  as hole-free specs (`Theorem.antt`, `Embed.antt`, `Blob.antt`, `Stream.antt`), checked by the build
  as definitions only; "Outstanding obligations" below has the exact contract text and trial counts.

### P3: ALL integer helpers (`client/wasm/lemmas/Ints.antt`, 97 decls; `IntTriples.antt`, 19 decls)

All checked with 0 holes and 0 axioms, by the verified build and strictly by `check-proofs.sh`:

| Theorem (`Ints.antt` / `IntTriples.antt`) | What it proves against `client/expr/specs/Lib.antt` |
|---|---|
| `clamp_call`, `clamp_rep`, `clamp_triple` | `h_clamp` two compare-and-selects match `clamp z` on any in-i64 integer |
| `add_run`, `sub_run`, `add_triple`, `sub_triple` | `[i64.add; call h_clamp]` / `[i64.sub; call h_clamp]` match `op_add` / `op_sub`, no trap |
| `mul_run`, `mul_triple` | `h_mul` division-guarded saturation (0 fast path, sign check, `MAX` / `-MAX` clamp) matches `op_mul`, no trap |
| `div_run`, `div_triple` | `h_divrem Bin64.div_s` (`b = 0 → 0`, else truncated `i64.div_s`) matches `op_div`, no trap |
| `rem_run`, `rem_triple` | `h_divrem Bin64.rem_s` (`b = 0 → 0`, else truncated `i64.rem_s`) matches `op_rem`, no trap |
| `neg_run`, `neg_slot_run`, `neg_triple`, `neg_slot_triple` | `0 - a` (stack and `emit_slot` frame form) matches `op_neg` |
| `min_run`, `min_slot_run`, `min_triple`, `min_slot_triple` | compare-and-select (stack and `nodes.rt` frame-slot sequence) matches `op_min` |
| `max_run`, `max_slot_run`, `max_triple`, `max_slot_triple` | compare-and-select (stack and `nodes.rt` frame-slot sequence) matches `op_max` |
| `eq_run`..`ge_run`, `eq_triple`..`ge_triple` | all 6 signed i64 comparisons (`i64.rel; i64.extend_i32_u`) match `eqb_ℤ`/`ltb_ℤ`/`leb_ℤ` of `clamp` |
| `slot_run`, `slot_triple` | `HasSlot` (`local.get 0; i64.load (8 * j)`) loads local slot `j` cleanly |

### P4: Scalar expression node evaluation (`client/wasm/lemmas/Nodes.antt`, 95 decls)

Checked with 0 holes and 0 axioms (verified build; `antt --no-cache`, strict); composes with
`Logic.triple_seq` and P3's `Ints` / `IntTriples`:

- **`node_val_triple`**: for every scalar expression node (`Int`, `Bool`, `Field`, `Now`, `ArgInt`,
  `ItemInt`, `Index`, `Not`, `Neg`, `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Min`, `Max`, `Eq`, `Ne`,
  `Lt`, `Le`, `Gt`, `Ge`, `And`, `Or`, `If`), the instruction sequence emitted by `src/nodes.rt`
  (`emit_scalar_val`) pushes the exact `client/expr/specs.eval_node` representation onto the stack
  without trapping.
- **`node_slot_triple`**: `emit_scalar_slot` writes `val_rep (eval_node ...)` into frame slot
  `frame + 8*i` while preserving all earlier frame slots (`j < i`), model memory, locals, and globals.
- **`scalar_nodes_triple` & `eval_all_scalar_triple`**: forward-loop frame induction over any
  well-typed scalar node list (`ScalarNodesOk`), proving `emit_scalar_nodes` computes `eval_from`
  / `eval_all` into the frame while preserving model and non-frame memory.

### P5: Heap, string, list helpers, and region separation (`client/wasm/lemmas/Heap.antt`, 201 decls)

Checked with 0 holes and 0 axioms (verified build; `antt --no-cache`, strict):

- **Region separation invariants (`MemRegions`, `layout_regions_ok`, `MemPreservedOutside`)**:
  `Layout.layout fields static_end lim ≡ l_ok lay` implies static data `[0, static_end)`,
  `IN`, `OUT`, `region_a`, `region_b`, and the scratch bump arena `[arena, arena_end)` are
  ordered, pairwise `Disjoint`, and below `2^30`, yielding `static_disjoint_arena`,
  `active_a_disjoint_arena`, `active_b_disjoint_arena`, `region_a_disjoint_b`, `region_b_disjoint_a`,
  `static_disjoint_regions`, and `write_in_range_preserves_outside`.
- **Core heap/string/list helpers (`Triple`s against `lib_wasm.rt` code patterns)**:
  - `alloc_triple` & `alloc_exhausted` / `alloc_exhausted_seq`: bump pointer allocation
    (`HasAlloc`), returning old `$bump` cleanly when `bump + n ≤ arena_end` and trapping iff
    exhausted while preserving memory outside.
  - `copy_triple`, `streq_triple`, `concat_triple` & `concat_exhausted`: byte copy (`HasCopy`),
    string equality (`HasStrEq` matching `bytes_eq`), and string concatenation (`HasConcat`,
    preserving `StrAt` / `IntsAt` / `StrsAt` outside the allocated slice or trapping on OOM).
  - `num_triple` & `num_exhausted`: integer formatting (`HasNum`), matching `show` / `pad2` (`pad2_z`).
  - `nth_i_triple`, `nth_s_triple`, `push_i_triple` / `push_i_exhausted`, `push_s_triple` /
    `push_s_exhausted`, `remove_oob_triple`, `remove_exhausted`, `remove_i_triple`, `remove_s_triple`:
    list read/append/removal against `remove_at` and list representation predicates (`IntsAt`, `StrsAt`).

### P6: Atomic two-region step commit (`client/wasm/lemmas/Commit.antt`, 168 decls)

Checked with 0 holes and 0 axioms (verified build; `antt --no-cache`, strict)
(reuses `Heap.antt`'s `MemRegions`, `MemPreservedOutside`, and `copy_triple`):

- **Commit & active-model invariant (`HoldsModel`, `HasCommit`, `HasCommitHelpers`)**:
  Models `lib_wasm.rt`'s `h_mres`, `h_cpstr`, `h_cpints`, `h_cpstrs` (`mres_triple` / `mres_trap`,
  `cpstr_triple` / `cpstr_trap`, `cpints_triple` / `cpints_trap`, `cpstrs_triple` / `cpstrs_trap`)
  and `link.rt`'s `gen_commit` sequence (`commit_body` ending in `global.set G_CUR`).
- **`commit_fits_triple`**: when `FitsCommit lim c m_new` holds and `SrcModelAt` holds for
  `m_new` cleanly disjoint from the inactive region `dst = InactiveOf hm.cur lay`, `call f`
  copies `m_new` into `dst`, flips `$cur` to `dst` as its final instruction, preserves all memory
  outside `[dst, dst + lim.model_cap)`, preserves `StaticOk`, and establishes `HoldsModel` for
  `m_new`.
- **`commit_trap_preserves_holds`**: when `m_new` overflows the inactive region
  (`lim.model_cap - 8 * length (SChecked.ftys c) < fields_commit_bytes (SChecked.ftys c) m_new`),
  execution traps inside the field-copy loop before `global.set G_CUR`, leaving `$cur ≡ hm.cur`
  unchanged, memory preserved outside `[dst, dst + lim.model_cap)`, and `HoldsModel` intact for
  the OLD model `m_old`.
- **`arena_or_out_preserves_holds`**: any write inside `[arena, arena_end)` or
  `[out_ptr, out_ptr + out_cap)` preserving `$cur`, `$bump ∈ [arena, arena_end]`, and
  `6 ≤ length s.globals` preserves `HoldsModel` for the active model `m`.

### P7 (DOM & view model): `Dom.antt` (66 decls), `View.antt` (33 decls), `lemmas/ViewAgrees.antt` (198 decls)

All three files pass `antt check --no-cache` with 0 holes and 0 axioms anywhere in their closure:

- **`client/wasm/specs/Dom.antt`** (66 decls): pure-AnTT executable twin of `client/wasm/src/dom.rs`
  (`apply`, `apply_all`, `html`, `handles`, `SEffect`), using `CExpr.escape_text` and
  `CExpr.escape_attribute`.
- **`client/wasm/specs/View.antt`** (33 decls): pure-AnTT twin of `client/wasm/src/view.rt`'s
  canonical DOM stream (`build_with`, `build`, `dom_of`), handler extraction (`view_handlers_with`,
  `view_handlers`), `Shows` record, and `view_well_formed` strengthening (`CExpr.well_formed c`,
  `length c.toks < 4096`, and `toks_view_ok c.toks`).
- **`client/wasm/lemmas/ViewAgrees.antt`** (198 decls):
  - `html_agrees : view_well_formed c ≡ true → html (dom_of c m) ≡ render_checked c m []`
  - `handles_agree_with : view_well_formed c ≡ true → handles (apply_all (build_with on_at c m) empty) ≡ view_handlers_with on_at c m`
  - `handles_agree : view_well_formed c ≡ true → handles (dom_of c m) ≡ view_handlers c m`

### P7 (blob round-trip): `client/wasm/lemmas/BlobRoundTrip.antt` (23 decls)

Checked with 0 holes and 0 axioms (verified build; `antt --no-cache`, strict). `specs/Blob.antt` has no
hole any more: the message twins take the payload codes as an argument (`Embed.antt` `c_payloads`):

- Covers all 5 island value types (`Int` in ±MAX_INT, `Bool`, `Str`, `Ints`, `Strs` with `u32`-bounded
  lengths) via `dec_u32_roundtrip`, `dec_int_roundtrip`, `dec_bool_roundtrip`, `dec_str_roundtrip`,
  `dec_ints_roundtrip`, `dec_strs_roundtrip`, and `dec_value_roundtrip`.
- Full model/record value lists: `dec_values_roundtrip` and
  `decode_model_roundtrip` / `decode_values_roundtrip : ValuesOk tys vs → decode_values tys (encode_values vs) ≡ Some vs`.

### P9a, per construct: scalar node code is valid (`client/wasm/lemmas/Valid.antt`, 22 decls)

Checked with 0 holes and 0 axioms (verified build; `antt --no-cache`, strict). Against wasm_spec's
validator (`Valid.antt` `check` / `check_list`), in any function context with the eval function's
locals and the integer helpers' signatures (`EvalCtxOk`):

- `scalar_val_valid`: for every node `ScalarNodeOk` admits (the 25 scalar nodes of P4), the code
  `emit_scalar_val` emits validates and pushes exactly one `i64`.
- `scalar_slot_valid`: a frame slot write (`emit_scalar_slot`) leaves the operand stack as it found it.
- `scalar_nodes_valid`: so does a whole forward list of scalar nodes (`emit_scalar_nodes`), by
  `check_list_append` / `seq_at`.

A new island node kind adds one case to `scalar_val_valid` only if `ScalarNodeOk` admits it (that is,
if P4 lowers it as a scalar node); otherwise the existing `absurd` catch-alls cover it (lines 197–199).
The control tokens of islands-forms are view tokens (`STok`), not nodes, and add nothing here; their
cases in `ViewAgrees.antt` are `absurd` (86cd9f5).

### The statement (`specs/Theorem.antt`, `specs/Embed.antt`): checked, not proved

`Correct c limits bytes` is a hole-free statement of §4.5 (decoding and validity, the §2.3 header,
`mount` / `step` / snapshot behaviour with the atomic commit); `Compiled bytes` is its existential
form. `Embed.antt` gives the Rust-to-spec embeddings it needs (`embed_limits`, `embed_model`,
`embed_message`, `c_tys`, `c_payloads`, `embed_cmds`, and `model`, the AnTT twin of a `src/ast.rt`
`Module` through `NestCodec.nest`). They replace the drafted `specs/Correct.antt` (15 holes). Effects
(REFRESH / CALL / RELOAD) and listens are NOT in the statement: `client_expr`'s specs have no twin
for them (`SChecked.arm_effects` is `[]` in `embed_checked`, and there is no `active_listens`).

### Negative controls (`--mutants`, 34/34 refused)

`check-proofs.sh --bazel --mutants` breaks Codec (`+127`, `128 - b`, `i64.add` opcode), ModuleCodec
(`exportdesc` func tag), NestCodec (`f_block` opcode), Mono (`run_mono`), Ints (`add` -> `sub`,
`clamp` `lt_s` -> `gt_s`, `MAX + 1`, `mul_body` overflow sign, `div_body` zero guard `1`,
`lt` -> `le`), BlobRoundTrip (`v_bool` tag `2`, `z_of_u64` off-by-one), Nodes (`If` branch swap,
`And` -> `Or`, `Not` `i64_eqz` -> `i32_eqz`), Heap (`alloc` `gt_u` -> `ge_u`, `str_eq` `eq` -> `ne`),
Commit (drop `global.set G_CUR` flip), Dom (`bare` attribute flag emits `=`), View (`build_attrs`
drops `suc idx`, `build_with` drops `c_root 0`), `wasm_leb` (`b | 64`, `x >> 6`), and `wasm_encode`
(`(b & 32) != 0` in `leb_s64`, `I32Const` tag `0x42`, `I64Const` mask `0x3FFF_FFFF_FFFF_FFFF`),
Valid (`l1` local `i64`, `h_mul` unary, `And` emits `i64.add`, no offset bound for `Field`), and the
real `src/encode.rt` inside `client_wasm` (`.dev` trial `--only`: `leb_u32` `b | 64`, `I32Const` tag
`0x42`). Every mutant is refused (2026-12-19, `rec/wasm-p8-p9`).

## Bugs and findings

- **Strengthenings discovered while proving P7-DOM (`View.antt`):**
  1. `client/expr`'s AST predicate `CExpr.well_formed` alone does not rule out unmatched/cross-element
     view tokens, duplicate attributes on one element, nested `each` blocks, multiple element roots in
     an `each` item, `slot` inside control blocks, or token counts `≥ 4096` (`MAX_NODES` in `dom.rs`
     and `inst * 4096 + tok` ref encoding). Those checks live in `client_expr::check_view` /
     `view::duplicate_attr_names` / compiler limits, so `View.antt` formalizes their conjunction as
     `view_well_formed` (strictly strengthening the precondition on `html_agrees` and `handles_agree`
     rather than weakening `html_agrees`/`handles_agree`).
  2. `SAttr.s_on` erases `(event, tag, mode)` metadata in `client/expr/specs/Lib.antt`; `View.antt`
     parameterizes `build_with` / `view_handlers_with` by `on_at : ℕ → ℕ → ℕ × ℕ × ℕ` so
     `handles_agree_with` proves handler preservation for arbitrary metadata (including colliding event
     tags that overwrite via `handler_set`), with `handles_agree` instantiating the default.
- **Fixed in `lane/wasm-p4` — `client/wasm/src/encode.rt:105` cast obligation:**
  Previously `Instr::I64Const(v) => { out.push(0x42); leb_s64(out, v as i64); }` performed an
  unguarded `v as i64` cast violating Rattle's `InRange(i64)` obligation for `v >= 2^63`. Fixed in
  both `src/encode.rt` and `proof-checks/wasm_encode/src/lib.rt` using
  `(((v & 0x7FFF_FFFF_FFFF_FFFF) as i64) - half) - half` when `v >= 0x8000_0000_0000_0000`,
  removing `requires i64_fits` from `wasm_encode::encode_instr`. Verified with `bazel build //:wasm_encode`,
  byte-identical dev vs `-O3` modules across all 15 generated modules, `wasm_self_check`, and `three_way.sh`.
- **Previously noted findings:** `src/encode.rt`'s commented/old `leb_u32` contract names non-existent
  `specs.decode_u32` / `specs.leb_u` (fixed in `wasm_leb` and `wasm_encode`); `NoEmptyElse` in
  `NestCodec.antt` (since `ModuleCodec` only emits `0x05` for non-empty else).

## Outstanding obligations (recalculated against main a9f95bb, 2026-12-19)

Main's verdict for `client_wasm` covers memory safety, bounds, overflow, casts, the termination of
the functions marked `#[total]`, the encoder's functional contracts (`leb_*`, `mem`,
`encode_instr`), and the layout invariants listed above. It does NOT cover any functional statement
about the emitted module. What stands between it and each target is below.

The counts come from **trial runs** (`bazel run //client/wasm:client_wasm.dev -- --threads 8`) with
the contract added temporarily to `src/` and then removed. They count the goals the default tactic
does not close with the loop invariants that exist today. **They are trial numbers, not verdicts**:
a `returns` goal at the end of a loop is usually closed by writing a functional loop invariant, which
brings its own `init` / `preserved` goals that this count does not show.

### (a) The full correctness theorem: `compile` ensures `Correct`

Contract (on `compile` and `compile_rebuild`):
`ensures { (w : _) → result ≡ Ok w → specs.Correct c.now (specs.embed_limits limits) w.bytes }`

Trial: 1 open goal each (`returns`, lines 186 / 195): the whole theorem, since nothing below
`compile` states anything it could use. Discharging it needs, in this order:

1. `encode` ensures `(b : _) → result ≡ Ok b → (mm : _) → specs.model m.now ≡ Some mm → specs.Decodes b mm`
   (trial: 1 goal, `returns-clause-unnamed-2`, line 349). Needs per-section loop invariants in
   `encode` and `code_entry` that track the `ModuleCodec` encoding, and `NestCodec.nest_encode` for
   function bodies (`NoEmptyElse` holds for every `else_()` emitted).
2. `link` produces a `Module` whose `model` is `Some` and is valid (P9a, module level; see (c)).
3. The mount/step/snapshot behaviour: compose P4 (`Nodes`), P5 (`Heap`), P6 (`Commit`), P7
   (`ViewAgrees`) along the code `link.rt` generates (`gen_mount`, `gen_step`, `gen_commit`,
   `gen_snapshot`), which needs an AnTT model of `link.rt`'s output; and P8 (below).
4. The blob / message functions (they are what `Theorem.antt` reads with `decode_model` /
   `decode_message`); trial counts with the old branch's contracts:
   - `encode_model` ensures `result ≡ specs.encode_values (specs.embed_model m.now)`: 1 goal.
   - `decode_model` ensures `specs.embed_opt_model result ≡ specs.decode_model (specs.c_tys c.now) blob.now`: 11 goals.
   - `encode_message` ensures `specs.kind_of (specs.embed_message msg.now).arg ≤ 2 → specs.decode_message (specs.c_payloads c.now) result ≡ specs.fit_message (specs.c_payloads c.now) (specs.embed_message msg.now)`: 1 goal.
   - `decode_message` ensures `specs.bytes_kind bytes.now ≤ 2 → specs.embed_message result ≡ specs.decode_message (specs.c_payloads c.now) bytes.now`: 4 goals.
   The `kind ≤ 2` hypothesis is deliberate: without it both contracts are false, because
   `Blob.antt` reads message kinds 3 (record) and 4 (error) as no argument while `src/lib.rt` decodes
   them. Removing it needs twins of `client_expr::wire::record_from_blob` and issue decoding.
5. Effects and listens are not in `Correct` yet (no `client_expr` twin); adding them strengthens
   the statement and adds obligations.

### (b) P8: stream equality

`read_stream` ensures `specs.embed_cmds result ≡ specs.read_stream memory.now out_ptr count`:
trial 3 goals (`returns-then-end-len`, `returns-in-None`, `returns`, lines 161–172); needs a loop
invariant relating `out` to `Stream.read_stream` on the entries read so far, and a `read_entry`
contract. The semantic half of P8, that the stream emitted by `mount` IS `View.build_with` and that
`step`'s stream carries a DOM showing the old model to one showing the new, is inside `Correct`
(`MountedPost`, `StepPost`) and has no separate statement: it needs (a).3.

### (c) P9a beyond scalar nodes, and module-level validity

Proved: every scalar node (`lemmas/Valid.antt`). Open, each a statement still to write:
string and list nodes (`Concat`, `Push`, `RemoveAt`, `Nth`, `Utf8Len`, `IsInt`, `ToInt`, and
`ByteAt` once forms-computed lands), record and error reads, the view (`gen_build`, `gen_patch`,
`gen_remove`), `step`, `commit` and the helper function bodies of `lib_wasm.rt`, and the module-level
`valid` (types, exports, data segments, globals), which needs the AnTT model of `link.rt` from (a).3.
No trial count: there is no contract to try until those statements exist.

### (d) P9b termination and exhaustion

Not stated. `Theorem.antt` takes the prover-chosen resource predicates `Fits` / `FitsMount`; P9b is
the lemma that they hold below explicit size bounds (model size, token count, list lengths), and
that the only trap is exhaustion. On the Rust side, the compiler functions that 488a2bc left without
`#[total]` (37 functions; they had `#[total]` in the unproved build before) are a separate,
smaller obligation. Trial with `#[total]` added back to all 37: 406 open goals in 26 functions
(the other 11 closed or were not reached), of which 158 are `-ends` / `-allowed` goals that
exist only because the `client_expr::Checked` / `Model` slice getters are not `#[total]`
(a change in `client/expr`, outside this folder). Per function (open goals, of which getter goals):
`link-gen_step` 71 (24), `link-datas` 35 (2), `view-duplicate_attr_names` 28 (4), `decode_message`
25 (8), `encode_message` 23 (8), `decode_model` 21 (4), `link-collect_shapes` 20 (4),
`view-patch_attrs` 18 (4), `nodes-gen_eval` 17 (12), `nodes-rec_read` 15 (4), `link-start_listens`
14 (8), `view-build_attrs` 14 (4), `link-link` 13 (4), `link-collect_statics` 12 (12),
`link-gen_mount` 11 (4), `link-gen_commit` 9 (4), `link-gen_snapshot` 9 (4), `link-start_timers` 9 (4),
`refused` 8 (8), `link-layout` 6 (6), `view-build_attr` 6 (6), `view-gen_build` 6, `view-gen_patch` 6,
`view-gen_patch_fn` 6, `encode_model` 2 (2), `view-node_ty` 2 (2); and `view-gen_remove` needs two
loop measures (`loop-i-measure`, `loop-i-2-measure`) in `proofs/Invariants.antt`.

### Assumptions (unchanged)

Shim obligations H1–H7 (`client/WASM-DESIGN.md` §7.2, `Host.antt`), and `client_expr`'s Rust
evaluator `≡` `client/expr/specs/Lib.antt`. The wasm_spec semantics is trusted (see the top).
