#!/usr/bin/env bash
# Builds `pg_tls_check` (tests/tls_check.rs) against the TLS build of db_postgres: the crate
# compiled from shell/src/lib_tls.rs (lib.rs's modules plus `tls`, which links rustls by way of
# cascabel_tls; the TLS seam stays crate-private). `rattle build` alone cannot join foreign code, so this
# follows tls/scripts/build.sh: that script first builds the standard library, Cascabel's crates,
# cascabel_tls and the Rust shims into $OUT; then, per crate here, `rattle interface` / `bodies` /
# `object`, and for the binary `imports`, a rustc image, and `rattle link --unproved --image`.
# Match the unproved build defaults. Contracts remain unproved (PROOF-STATUS.md).
#
#   db/postgres/scripts/build-tls.sh            (OUT default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/tls)
#
# Env: OUT, PG_DIR (the db/postgres folder to build from; scripts/planted.sh uses a copy),
#      TLS_BASE (a finished tls/scripts/build.sh output to reuse; default $OUT; implies SKIP_TLS
#      when it differs from $OUT; only this script's crates are written under $OUT), RATTLE, RATTLE_CHECKOUT, CARGO/RUSTC (as tls/scripts/build.sh; cargo builds tls/rust
#      offline from its Cargo.lock, so the crates must be in the local registry or a vendored
#      CARGO_HOME), SKIP_TLS=1 to reuse a finished tls/scripts/build.sh run in $OUT.
# For TLS_BASE or SKIP_TLS=1, rebuild the base in a fresh folder if the compiler or flags change.
# Exit 3 when tls/scripts/build.sh skipped (no cargo or crates): the caller may skip.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$here/../.." && pwd)
here=${PG_DIR:-$here}
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
export RATTLE
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/tls}
case "$OUT" in /tmp/*) echo "build-tls: refusing /tmp (RAM-backed)" >&2; exit 2 ;; esac
cargo=${CARGO:-$(command -v cargo || echo "$HOME/.cargo/bin/cargo")}
if [ -n "${RUSTC:-}" ]; then
    rustc=$RUSTC
    [ -x "$rustc" ] || { echo "build-tls: RUSTC=$rustc is not an executable" >&2; exit 3; }
else
    rustc=$(dirname "$cargo")/rustc
    [ -x "$rustc" ] || rustc=$(command -v rustc || true)
fi
# The final image is linked by rustc (and the TLS base by cargo): without one, say so and exit 3.
[ -n "$rustc" ] && [ -x "$rustc" ] || {
    echo "build-tls: no rustc (none on PATH, none next to cargo at $cargo); set RUSTC (and CARGO) to the toolchain that built the TLS base" >&2
    exit 3
}
release=${RELEASE:-1}
rustc_opt=(-C opt-level=3)
[ "$release" = 1 ] || rustc_opt=(-C opt-level=0)
profile=release
[ "$release" = 1 ] || profile=debug

base=${TLS_BASE:-$OUT}
[ "$base" = "$OUT" ] || SKIP_TLS=1
mkdir -p "$OUT"
# 0-3. Standard library, Cascabel, cascabel_tls and its shims (tls/scripts/build.sh).
if [ "${SKIP_TLS:-0}" != 1 ]; then
    status=0
    "$repo/tls/scripts/build.sh" tls_self_check > "$OUT.tls-build.log" 2>&1 || status=$?
    if [ "$status" = 3 ]; then echo "build-tls: tls/scripts/build.sh skipped (no cargo or crates)" >&2; exit 3; fi
    if [ "$status" != 0 ]; then tail -20 "$OUT.tls-build.log" >&2; exit "$status"; fi
fi
crates=$base/crates
tlsout=$base/tls
pgcrates=$OUT/pg-crates
mkdir -p "$pgcrates"
deps=$tlsout/cargo-target/$profile/deps
[ -f "$tlsout/libcascabel_tls_shims.rlib" ] || { echo "build-tls: no shims in $tlsout" >&2; exit 2; }

LIBRARY_CRATES=core,os,access,heap,global,alloc,std
STD="core os access heap global alloc std"
CASCABEL="cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel"
declare -A ROOT
ROOT[db_schema]=$repo/db/schema/src/lib.rt
ROOT[db_query]=$repo/db/query/src/lib.rt
ROOT[db_postgres_wire]=$here/src/lib.rt
ROOT[db_postgres]=$here/shell/src/lib_tls.rs
ROOT[pg_tls_check]=$here/tests/tls_check.rs
OURS="db_schema db_query db_postgres_wire db_postgres"
ALL="$STD $CASCABEL cascabel_tls_pure cascabel_tls_ffi cascabel_tls $OURS"

# lib_tls.rs is lib.rs plus `mod tls;` and `pub use tls::PgTlsRoots;`: the module and re-export
# lines must otherwise be identical, so both builds compile the same code.
decls() { grep -E '^(pub )?(mod|use) ' "$1" | grep -v -E '^(mod tls;|pub use tls::PgTlsRoots;)$' || true; }
if [ "$(decls "$here/shell/src/lib.rs")" != "$(decls "$here/shell/src/lib_tls.rs")" ] \
    || ! grep -qx 'mod tls;' "$here/shell/src/lib_tls.rs" || ! grep -qx 'pub use tls::PgTlsRoots;' "$here/shell/src/lib_tls.rs"; then
    echo "build-tls: shell/src/lib_tls.rs must declare exactly lib.rs's modules and re-exports plus mod tls / pub use tls::PgTlsRoots" >&2
    exit 2
fi

at() { # the folder holding crate $1's outputs
    case " $OURS " in *" $1 "*) echo "$pgcrates" ;; *) echo "$crates" ;; esac
}
interfaces() { # the interface options for every crate before $1 in ALL
    local d
    for d in $ALL; do
        [ "$d" = "$1" ] && break
        printf -- '--interface\n%s\n--codegen-interface\n%s\n' "$(at "$d")/$d.rti" "$(at "$d")/$d.rtc"
    done
}

for name in $OURS; do
    mapfile -t below < <(interfaces "$name")
    below+=(--lossy-casts "$name" --checks "$name")
    common=(--library-crates "$LIBRARY_CRATES" --crate-name "$name")
    "$RATTLE" interface "${common[@]}" --output "$pgcrates/$name.rti" --codegen-output "$pgcrates/$name.rtc" "${below[@]}" "${ROOT[$name]}"
    "$RATTLE" bodies "${common[@]}" --output "$pgcrates/$name.rtb" --export-output "$pgcrates/$name.rtg" "${below[@]}" "${ROOT[$name]}"
    exports=()
    for d in $ALL; do [ "$d" = "$name" ] && break; exports+=("$(at "$d")/$d.rtg"); done
    "$RATTLE" object "${common[@]}" --output "$pgcrates/$name.rts" "$pgcrates/$name.rtb" "${exports[@]}"
done

binary=pg_tls_check
dir=$OUT/$binary.d
mkdir -p "$dir"
all_interfaces=(); all_exports=(); all_objects=()
for d in $ALL; do
    all_interfaces+=(--interface "$(at "$d")/$d.rti" --codegen-interface "$(at "$d")/$d.rtc")
    all_exports+=("$(at "$d")/$d.rtg")
    all_objects+=("$(at "$d")/$d.rts")
done
common=(--library-crates "$LIBRARY_CRATES" --crate-name "$binary")
"$RATTLE" bodies "${common[@]}" --lossy-casts "$binary" --checks "$binary" \
    --output "$dir/$binary.rtb" --export-output "$dir/$binary.rtg" "${all_interfaces[@]}" "${ROOT[$binary]}"
"$RATTLE" object "${common[@]}" --output "$dir/$binary.rts" "$dir/$binary.rtb" "${all_exports[@]}"
"$RATTLE" imports "${common[@]}" --output "$dir/imports.o" "${all_objects[@]}" "$dir/$binary.rts"
printf '%s\n' '#![no_main]' \
    '#[link(name = "imports.o", kind = "static", modifiers = "+verbatim")] unsafe extern "C" {}' \
    'extern crate cascabel_tls_shims;' > "$dir/image_root.rs"
"$rustc" --edition 2024 --crate-type bin --crate-name image "${rustc_opt[@]}" \
    -L "native=$dir" -L "dependency=$deps" -L "dependency=$tlsout" \
    --extern "cascabel_tls_shims=$tlsout/libcascabel_tls_shims.rlib" \
    "$dir/image_root.rs" -o "$dir/image"
image=$dir/image
if command -v strip >/dev/null; then strip -o "$dir/image.stripped" "$dir/image"; image=$dir/image.stripped; fi
"$RATTLE" link --unproved "${common[@]}" --foreign-stack "${FOREIGN_STACK:-1048576}" --output "$OUT/$binary" \
    --image "$image" "${all_objects[@]}" "$dir/$binary.rts"
chmod +x "$OUT/$binary"
echo "built $OUT/$binary"
