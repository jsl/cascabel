#!/usr/bin/env bash
# Re-checks the proofs of PROOF-STATUS.md.
#
#   ./check-proofs.sh              AnTT only (seconds): wasm_spec specs + proofs/Codec.antt,
#                                  client_wasm Ints, Dom, View, ViewAgrees (strict),
#                                  IntTriples, BlobRoundTrip, Nodes, Heap, Commit, Valid (all strict)
#   ./check-proofs.sh --bazel      also the verified Rattle builds (Bazel)
#   ./check-proofs.sh --mutants    also breaks each proved artefact and requires a refusal
#
# Scratch output: $OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/proof/check). Nothing is written here.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
wasm=$(cd "$here/.." && pwd); spec=$(cd "$wasm/../wasm_spec" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/proof/check}
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
bazel=${BAZEL:-$(command -v bazel || true)}
bazel_on=0; mutants=0
for a in "$@"; do case $a in --bazel) bazel_on=1;; --mutants) mutants=1;; *) echo "unknown $a"; exit 2;; esac; done
mkdir -p "$out"; status=0
fail() { echo "FAIL: $*"; status=1; }

echo "== wasm_spec: specs and proofs (Examples, Codec), --no-cache"
OUT=$out/spec "$spec/check-specs.sh" --no-cache > "$out/spec.log" 2>&1 || fail "wasm_spec/check-specs.sh ($out/spec.log)"
grep -E "(Codec|Mono|ModuleCodec|NestCodec|Logic).antt: " "$out/spec/antt-check.log" | sed "s|$out/spec/||"
grep -qE "Codec\.antt: 25 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/spec/antt-check.log" \
    || fail "Codec.antt not fully admitted"
grep -qE "Mono\.antt: 5 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/spec/antt-check.log" \
    || fail "Mono.antt not fully admitted"
grep -qE "ModuleCodec\.antt: 133 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/spec/antt-check.log" \
    || fail "ModuleCodec.antt not fully admitted"
grep -qE "NestCodec\.antt: 24 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/spec/antt-check.log" \
    || fail "NestCodec.antt not fully admitted"
grep -qE "antt-specs/src/Logic\.antt: 55 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/spec/antt-check.log" \
    || fail "wasm_spec specs/Logic.antt (exec_mono, invoke_mono, triple_seq, triple_block) not fully admitted"

echo "== client_wasm: Ints, Dom, View, ViewAgrees (strict, --no-cache), IntTriples, BlobRoundTrip, Nodes, Heap, Commit, Valid (all strict)"
proj=$out/cw/project
logic=${RATTLE_LOGIC:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/logic}
rm -rf "$proj/src"; mkdir -p "$proj/src" "$out/cw/cache-ints"
cat > "$proj/antt-project.json" <<JSON
{
  "name": "CW",
  "src": "src",
  "mounts": {
    "RattleGenerated": "$logic/generated",
    "RattleIntegers": "$logic/semantics/integers",
    "native": "$logic/../../antt/lib/native",
    "std": "$logic/../../antt/lib"
  },
  "native-extensions": ["nat", "char", "string"]
}
JSON
ren() {
    sed -e 's/Rattle\.client_expr\.specs/CW.CExpr/g' \
        -e 's/Rattle\.client_wasm\.specs\.Lemmas\./CW./g' \
        -e 's/Rattle\.client_wasm\.specs\./CW./g' \
        -e 's/Rattle\.client_wasm\.proofs\./CW./g' \
        -e 's/Rattle\.wasm_spec\.specs\.\([A-Za-z]*\)/CW.W\1/g' \
        -e 's/Rattle\.wasm_spec\.proofs\.\([A-Za-z]*\)/CW.W\1/g' "$1" > "$2"
}
# client/expr/specs/Lib.antt imports Rattle.client_expr.types (Bazel-only); extract its
# verbatim pure-AnTT section here so standalone antt checks the exact same definitions.
python3 - "$wasm/../expr/specs/Lib.antt" "$proj/src/CExpr.antt" <<'PY'
import sys
s = open(sys.argv[1]).read()
i1 = s.index("from Prim.Native.Nat")
i2 = s.index("use Rattle.cascabel_core.specs")
i3 = s.index("from native.List use take, drop")
i4 = s.index("-- From the Rust values to the spec data")
open(sys.argv[2], "w").write(s[i1:i2] + "\n" + s[i3:i4])
PY
mods=(CExpr)
for f in Syntax Binary Valid Exec Logic Host; do
    ren "$spec/specs/$f.antt" "$proj/src/W$f.antt"; mods+=("W$f")
done
ren "$spec/proofs/LogicProofs.antt" "$proj/src/WLogicProofs.antt"; mods+=("WLogicProofs")
# Embed.antt and Theorem.antt name Rust types (Rattle.client_expr.types, Rattle.client_wasm.types),
# which only a Rattle build has: they are checked by `bazel build //client/wasm:client_wasm`.
for f in "$wasm"/specs/*.antt "$wasm"/lemmas/*.antt "$wasm"/proofs/*.antt; do
    b=$(basename "$f" .antt)
    case $b in Lib|Lemmas|Embed|Theorem) continue;; esac
    ren "$f" "$proj/src/$b.antt"; mods+=("$b")
done
: > "$proj/src/Lib.antt"
for m in "${mods[@]}"; do printf 'pub mod %s\n' "$m" >> "$proj/src/Lib.antt"; done
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/Ints.antt) > "$out/ints.log" 2>&1 \
    && grep -E "^src/Ints.antt: " "$out/ints.log" | cut -c1-90 || fail "Ints.antt ($out/ints.log)"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/Dom.antt) > "$out/dom.log" 2>&1 \
    || fail "Dom.antt ($out/dom.log)"
grep -E "^src/Dom.antt: " "$out/dom.log" | cut -c1-90
grep -qE "^src/Dom.antt: 66 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/dom.log" \
    || fail "Dom.antt not fully admitted"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/View.antt) > "$out/view.log" 2>&1 \
    || fail "View.antt ($out/view.log)"
grep -E "^src/View.antt: " "$out/view.log" | cut -c1-90
grep -qE "^src/View.antt: 33 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/view.log" \
    || fail "View.antt not fully admitted"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/ViewAgrees.antt) > "$out/view-agrees.log" 2>&1 \
    || fail "ViewAgrees.antt ($out/view-agrees.log)"
grep -E "^src/ViewAgrees.antt: " "$out/view-agrees.log" | cut -c1-90
grep -qE "^src/ViewAgrees.antt: 198 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/view-agrees.log" \
    || fail "ViewAgrees.antt not fully admitted"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/IntTriples.antt) > "$out/triples.log" 2>&1 \
    || fail "IntTriples.antt ($out/triples.log)"
grep -E "^src/IntTriples.antt: " "$out/triples.log" | cut -c1-90
grep -qE "^src/IntTriples.antt: 19 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/triples.log" \
    || fail "IntTriples.antt has holes or errors of its own"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/BlobRoundTrip.antt) > "$out/blob-roundtrip.log" 2>&1 \
    || fail "BlobRoundTrip.antt ($out/blob-roundtrip.log)"
grep -E "^src/BlobRoundTrip.antt: " "$out/blob-roundtrip.log" | cut -c1-90
grep -qE "^src/BlobRoundTrip.antt: 23 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/blob-roundtrip.log" \
    || fail "BlobRoundTrip.antt has holes or errors of its own"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/Nodes.antt) > "$out/nodes.log" 2>&1 \
    || fail "Nodes.antt ($out/nodes.log)"
grep -E "^src/Nodes.antt: " "$out/nodes.log" | cut -c1-90
grep -qE "^src/Nodes.antt: 95 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/nodes.log" \
    || fail "Nodes.antt has holes or errors of its own"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/Heap.antt) > "$out/heap.log" 2>&1 \
    || fail "Heap.antt ($out/heap.log)"
grep -E "^src/Heap.antt: " "$out/heap.log" | cut -c1-90
grep -qE "^src/Heap.antt: 201 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/heap.log" \
    || fail "Heap.antt has holes or errors of its own"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/Commit.antt) > "$out/commit.log" 2>&1 \
    || fail "Commit.antt ($out/commit.log)"
grep -E "^src/Commit.antt: " "$out/commit.log" | cut -c1-90
grep -qE "^src/Commit.antt: 168 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/commit.log" \
    || fail "Commit.antt has holes or errors of its own"
(cd "$proj" && ANTT_CACHE_DIR="$out/cw/cache-ints" "$antt" check --no-cache src/Valid.antt) > "$out/valid.log" 2>&1 \
    || fail "Valid.antt ($out/valid.log)"
grep -E "^src/Valid.antt: " "$out/valid.log" | cut -c1-90
grep -qE "^src/Valid.antt: 22 declaration\(s\) admitted, 0 rejected, 0 with holes" "$out/valid.log" \
    || fail "Valid.antt not fully admitted"

if [ $bazel_on = 1 ]; then
    echo "== wasm_leb & wasm_encode: verified Rattle builds (bazel build)"
    for crate in wasm_leb wasm_encode; do
        m=$out/$crate; rm -rf "$m/src" "$m/specs" "$m/proofs"; mkdir -p "$m"
        cp -r "$here/$crate/src" "$here/$crate/specs" "$here/$crate/proofs" "$m/"
        cp "$here/$crate/MODULE.bazel.txt" "$m/MODULE.bazel"; cp "$here/$crate/BUILD.bazel.txt" "$m/BUILD.bazel"
        cp "$here/$crate/bazelrc.txt" "$m/.bazelrc"; cp "$here/$crate/bazelversion.txt" "$m/.bazelversion"
        printf 'common --override_module=rattle=%s\n' "${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}" > "$m/user.bazelrc"
        (cd "$m" && "$bazel" build //:"$crate") > "$out/$crate.log" 2>&1 && echo "bazel build //:$crate: exit 0" \
            || fail "bazel build //:$crate ($out/$crate.log)"
    done
fi

if [ $mutants = 1 ]; then
    echo "== mutants (each must be refused)"
    refuse() {  # refuse NAME FILE SED-EXPR CHECKCMD...
        local name=$1 file=$2 expr=$3; shift 3
        cp "$file" "$file.orig"; sed -i "$expr" "$file"
        if cmp -s "$file" "$file.orig"; then fail "mutant $name: the edit did not apply"
        elif "$@" > "$out/mutant-$name.log" 2>&1; then fail "mutant $name was ACCEPTED"
        else echo "refused: $name ($(grep -oE '[A-Za-z]+: in `[^`]*`|Checking the theorem of [^ ]* failed|error: [^\n]*' "$out/mutant-$name.log" | head -1))"; fi
        mv "$file.orig" "$file"
    }
    sp=$out/spec/antt-proofs
    chk_spec() { (cd "$sp" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/Codec.antt); }
    chk_spec_mod() { (cd "$sp" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/ModuleCodec.antt); }
    chk_spec_nest() { (cd "$sp" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/NestCodec.antt); }
    chk_spec_mono() { (cd "$sp" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/Mono.antt); }
    refuse leb-continuation "$sp/src/Codec.antt" 's/((n % 128 + 128) ∷ leb_uk f/((n % 128 + 127) ∷ leb_uk f/' chk_spec
    refuse sleb-negative "$sp/src/Codec.antt" 's/sbyte ng b = cond ng (127 - b) b/sbyte ng b = cond ng (128 - b) b/' chk_spec
    refuse opcode-i64.add "$sp/src/Codec.antt" 's/enc_flat (i64_bin Bin64.add) = 0x7C/enc_flat (i64_bin Bin64.add) = 0x7D/' chk_spec
    refuse export-func-tag "$sp/src/ModuleCodec.antt" 's/enc_exportdesc (func x) = 0x00/enc_exportdesc (func x) = 0x01/' chk_spec_mod
    refuse nest-block-tag "$sp/src/NestCodec.antt" 's/enc_finstr f_block = 0x02/enc_finstr f_block = 0x03/' chk_spec_nest
    refuse mono-start "$sp/src/Mono.antt" 's/^run_mono zero (suc k) m c r e nt = rw zero-add (start (ready c) r _ e nt)/run_mono zero (suc k) m c r e nt = rw zero-add e/' chk_spec_mono
    chk_ints() { (cd "$proj" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/Ints.antt); }
    refuse add-emits-sub "$proj/src/Ints.antt" 's/exec 15 m (i64_bin Bin64.add ∷ call f/exec 15 m (i64_bin Bin64.sub ∷ call f/' chk_ints
    refuse clamp-lt-to-gt "$proj/src/Ints.antt" 's/i64_rel Rel64.lt_s ∷ select ∷ \[\]/i64_rel Rel64.gt_s ∷ select ∷ []/' chk_ints
    refuse clamp-bound-off-by-one "$proj/src/Ints.antt" 's/^MAX = 9007199254740991/MAX = 9007199254740992/' chk_ints
    refuse mul-overflow-sign "$proj/src/Ints.antt" 's/if_ (list_instrs (i64_const (w64 - MAX)/if_ (list_instrs (i64_const MAX/' chk_ints
    refuse div-zero-guard "$proj/src/Ints.antt" 's/local_get 1 ∷ i64_eqz ∷ if_ (list_instrs (i64_const 0/local_get 1 ∷ i64_eqz ∷ if_ (list_instrs (i64_const 1/' chk_ints
    refuse lt-rel-to-le "$proj/src/Ints.antt" 's/i64_rel Rel64.lt_s ∷ i64_extend_i32_u/i64_rel Rel64.le_s ∷ i64_extend_i32_u/' chk_ints
    chk_blob() { (cd "$proj" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/BlobRoundTrip.antt); }
    refuse blob-bool-tag "$proj/src/Blob.antt" 's/encode_value (v_bool b) = cond b (1 ∷ \[\]) (0 ∷ \[\])/encode_value (v_bool b) = cond b (2 ∷ []) (0 ∷ [])/' chk_blob
    refuse blob-z-of-u64 "$proj/src/Blob.antt" 's/z_of_u64 v = cond (ltb v two63) (pos v) (negsuc (two64 - suc v))/z_of_u64 v = cond (ltb v two63) (pos v) (negsuc (two64 - v))/' chk_blob
    chk_nodes() { (cd "$proj" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/Nodes.antt); }
    refuse nodes-if-select-order "$proj/src/Nodes.antt" 's/emit_scalar_val f_clamp f_mul f_div f_rem (n_if k a b) = slot_body a ++ slot_body b/emit_scalar_val f_clamp f_mul f_div f_rem (n_if k a b) = slot_body b ++ slot_body a/' chk_nodes
    refuse nodes-and-to-or "$proj/src/Nodes.antt" 's/emit_scalar_val f_clamp f_mul f_div f_rem (n_bin b_and a b) = truth_body a ++ truth_body b ++ (i32_bin Bin32.and/emit_scalar_val f_clamp f_mul f_div f_rem (n_bin b_and a b) = truth_body a ++ truth_body b ++ (i32_bin Bin32.or/' chk_nodes
    refuse nodes-not-eqz "$proj/src/Nodes.antt" 's/emit_scalar_val f_clamp f_mul f_div f_rem (n_un u_not a) = slot_body a ++ (i64_eqz/emit_scalar_val f_clamp f_mul f_div f_rem (n_un u_not a) = slot_body a ++ (i32_eqz/' chk_nodes
    chk_heap() { (cd "$proj" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/Heap.antt); }
    refuse heap-alloc-gt-to-ge "$proj/src/Heap.antt" 's/local_get 0 ∷ i32_const arena_end ∷ local_get 1 ∷ i32_bin Bin32.sub ∷ i32_rel Rel32.gt_u/local_get 0 ∷ i32_const arena_end ∷ local_get 1 ∷ i32_bin Bin32.sub ∷ i32_rel Rel32.ge_u/' chk_heap
    refuse heap-streq-eq-const "$proj/src/Heap.antt" 's/local_get 0 ∷ local_get 1 ∷ i32_rel Rel32.eq/local_get 0 ∷ local_get 1 ∷ i32_rel Rel32.ne/' chk_heap
    chk_commit() { (cd "$proj" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/Commit.antt); }
    refuse commit-drop-flip "$proj/src/Commit.antt" 's/commit_flip_instrs = local_get 1 ∷ global_set G_CUR ∷ \[\]/commit_flip_instrs = []/' chk_commit
    chk_view_agrees() { (cd "$proj" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/ViewAgrees.antt); }
    refuse dom-bare-flag-eq "$proj/src/Dom.antt" 's/cond a\.bare \[\] ((61 ∷ 34/cond a.bare (61 ∷ []) ((61 ∷ 34/' chk_view_agrees
    refuse view-handler-idx-zero "$proj/src/View.antt" 's/build_attr on_at vals r tok idx a ++ build_attrs on_at vals r tok (suc idx) rest/build_attr on_at vals r tok idx a ++ build_attrs on_at vals r tok idx rest/' chk_view_agrees
    refuse view-drop-root "$proj/src/View.antt" 's/++ (c_root 0 ∷ \[\])/++ []/' chk_view_agrees
    chk_valid() { (cd "$proj" && ANTT_CACHE_DIR="$out/mut-cache" "$antt" check --no-cache src/Valid.antt); }
    refuse valid-field-local-i64 "$proj/src/Valid.antt" 's/  pub l1 : nth 1 (Ctx.locals c) ≡ some i32/  pub l1 : nth 1 (Ctx.locals c) ≡ some i64/' chk_valid
    refuse valid-mul-unary "$proj/src/Valid.antt" 's/^ft2 = record { params = i64 ∷ i64 ∷ \[\] ; results = i64 ∷ \[\] }/ft2 = record { params = i64 ∷ [] ; results = i64 ∷ [] }/' chk_valid
    refuse valid-and-to-i64 "$proj/src/Nodes.antt" 's/truth_body a ++ truth_body b ++ (i32_bin Bin32.and ∷ i64_extend_i32_u ∷ \[\])/truth_body a ++ truth_body b ++ (i64_bin Bin64.add ∷ i64_extend_i32_u ∷ [])/' chk_valid
    refuse valid-no-offset-bound "$proj/src/Valid.antt" 's/^NodeOffs (n_field f) = Off f/NodeOffs (n_field f) = Unit/' chk_valid
    if [ $bazel_on = 1 ]; then
        chk_leb() { (cd "$out/wasm_leb" && "$bazel" build //:wasm_leb); }
        chk_enc() { (cd "$out/wasm_encode" && "$bazel" build //:wasm_encode); }
        refuse leb_u32-or-64 "$out/wasm_leb/src/lib.rt" 's/out.push(b | 128);/out.push(b | 64);/' chk_leb
        refuse leb_u32-shift-6 "$out/wasm_leb/src/lib.rt" 's/x = x >> 7;/x = x >> 6;/' chk_leb
        refuse leb_s64-sign-bit "$out/wasm_encode/src/lib.rt" 's/let sign = (b & 64) != 0;/let sign = (b \& 32) != 0;/' chk_enc
        refuse encode_instr-i32-tag "$out/wasm_encode/src/lib.rt" 's/Instr::I32Const(v) => { out.push(0x41);/Instr::I32Const(v) => { out.push(0x42);/' chk_enc
        refuse encode_instr-i64-mask "$out/wasm_encode/src/lib.rt" 's/v & 0x7FFF_FFFF_FFFF_FFFF/v \& 0x3FFF_FFFF_FFFF_FFFF/' chk_enc
        # The real src/encode.rt, inside client_wasm (its full verified build is `./verify.sh
        # //client/wasm:client_wasm`; a `.dev` trial limited to one function is faster): it must
        # pass unmutated and fail mutated.
        root=$(cd "$wasm/../.." && pwd)
        chk_cw() { (cd "$root" && "$bazel" run //client/wasm:client_wasm.dev -- --threads 4 --only "$1"); }
        chk_cw encode-leb_u32 > "$out/cw-leb-base.log" 2>&1 || fail "client_wasm trial --only encode-leb_u32 (unmutated)"
        chk_cw encode-encode_instr > "$out/cw-instr-base.log" 2>&1 || fail "client_wasm trial --only encode-encode_instr (unmutated)"
        refuse_cw() {  # like refuse, but keeps the backup out of src/ (Bazel globs src/**)
            local name=$1 file=$2 expr=$3; shift 3
            cp "$file" "$out/cw-backup"; sed -i "$expr" "$file"
            if cmp -s "$file" "$out/cw-backup"; then fail "mutant $name: the edit did not apply"
            elif "$@" > "$out/mutant-$name.log" 2>&1; then fail "mutant $name was ACCEPTED"
            else echo "refused: $name ($(grep -oE 'goal [a-z-]+|error: `[^`]*`' "$out/mutant-$name.log" | head -1))"; fi
            cp "$out/cw-backup" "$file"
        }
        refuse_cw cw-leb_u32-or-64 "$wasm/src/encode.rt" 's/out.push(b | 128);/out.push(b | 64);/' chk_cw encode-leb_u32
        refuse_cw cw-encode_instr-i32-tag "$wasm/src/encode.rt" 's/Instr::I32Const(v) => { out.push(0x41);/Instr::I32Const(v) => { out.push(0x42);/' chk_cw encode-encode_instr
    fi
fi
if [ $bazel_on = 1 ]; then
    (cd "$out/wasm_leb" && "$bazel" shutdown) >/dev/null 2>&1
    (cd "$out/wasm_encode" && "$bazel" shutdown) >/dev/null 2>&1
fi
[ $status = 0 ] && echo "check-proofs: all passed" || echo "check-proofs: FAILED"
exit $status
