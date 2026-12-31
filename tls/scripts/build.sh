#!/usr/bin/env bash
# Builds Rattle binaries that link cascabel_tls, and with it rustls, by the route of
# rattle/compiler/backend/abi/ffi/README.md ("Rust" and "Building"). `rattle build` alone cannot
# join foreign code, so this does the steps by hand:
#
#   0. the root ./build.sh builds the standard library and Cascabel's crates into $OUT/crates;
#   1. cargo builds tls/rust (cascabel_tls_rs, rustls, ring...) offline from Cargo.lock;
#   2. per crate, `rattle interface` / `bodies` / `object` for cascabel_tls_pure, cascabel_tls_ffi,
#      cascabel_tls and the binary, as the root build.sh does for the others;
#   3. `rattle shims` writes the Rust shims for cascabel_tls_ffi's `extern "Rust"` block, and rustc
#      compiles them as a crate against cascabel_tls_rs;
#   4. `rattle imports` writes imports.o (the adapters and `main`) for the binary;
#   5. rustc links the image from a `#![no_main]` root that names imports.o and the shims crate;
#   6. `rattle link --unproved --image image` joins the Rattle program to the image.
#
# Usage: tls/scripts/build.sh [BINARY...]     default: hello_tls tls_self_check tls_client tls_client_check
# Env:   OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/tls/build), RATTLE, RATTLE_CHECKOUT,
#        CARGO (default cargo on PATH or ~/.cargo/bin/cargo), FOREIGN_STACK (bytes, default 1 MiB),
#        RELEASE (1, default: cargo --release and rustc -O for the image; 0: debug),
#        STRIP (1, default: strip the image before the link; 0: keep its symbols)
# Exit 3 when cargo is missing or the crates cannot be fetched (the caller may skip).
set -euo pipefail
tls=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$tls/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
export RATTLE
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/tls/build}
cargo=${CARGO:-$(command -v cargo || echo "$HOME/.cargo/bin/cargo")}
rustc=${RUSTC:-$(dirname "$cargo")/rustc}
[ -x "$rustc" ] || rustc=$(command -v rustc || true)
foreign_stack=${FOREIGN_STACK:-1048576}
release=${RELEASE:-1}
strip=${STRIP:-1}
targets=("$@")
[ ${#targets[@]} -gt 0 ] || targets=(hello_tls tls_self_check tls_client tls_client_check)

need_client=0
for t in "${targets[@]}"; do
    [ "$t" = tls_client_check ] && need_client=1
done

if [ ! -x "$cargo" ] || [ -z "$rustc" ]; then
    echo "tls: no cargo/rustc; skipped" >&2
    exit 3
fi

# 0. The standard library and Cascabel's crates (cascabel and everything below it).
base_bins=(hello)
if [[ " ${targets[*]} " == *" bounded_listener "* ]]; then base_bins+=(dispatch_check); fi
[ "$need_client" = 1 ] && base_bins+=(fetch_check mail_check)
WITH_TLS=0 "$repo/build.sh" "${base_bins[@]}" >/dev/null
crates=$OUT/crates
tlsout=$OUT/tls
mkdir -p "$tlsout"

# 1. The foreign crates. Offline and locked: every version and checksum is in Cargo.lock.
target=$tlsout/cargo-target
profile=release
cargo_flags=(--offline --locked)
[ "$release" = 1 ] && cargo_flags+=(--release) || profile=debug
echo "== cargo build ${cargo_flags[*]} (tls/rust)"
# Only crates that are missing here are a reason to skip; any other failure is an error.
if ! fetched=$("$cargo" fetch --offline --locked --target x86_64-unknown-linux-gnu --manifest-path "$tls/rust/Cargo.toml" 2>&1); then
    printf '%s\n' "$fetched" >&2
    # cargo says "no matching package" for a crate that is missing here and for a wrong name in Cargo.toml.
    crate=$(sed -n 's/^error: no matching package named `\([^`]*\)`.*/\1/p' <<<"$fetched" | head -n 1)
    if grep -q 'but --offline was specified' <<<"$fetched" ||
        { [ -n "$crate" ] && grep -qxF "name = \"$crate\"" "$tls/rust/Cargo.lock"; }; then
        echo "tls: crates of tls/rust/Cargo.lock are not in the local registry; skipped" >&2; exit 3
    fi
    echo "tls: cargo fetch for tls/rust failed" >&2; exit 1
fi
CARGO_TARGET_DIR=$target "$cargo" build "${cargo_flags[@]}" --manifest-path "$tls/rust/Cargo.toml" || {
    echo "tls: cargo build of tls/rust failed" >&2; exit 1; }
deps=$target/$profile/deps
wrapper=$target/$profile/libcascabel_tls_rs.rlib
rustc_opt=(-C opt-level=3)
[ "$release" = 1 ] || rustc_opt=(-C opt-level=0)

LIBRARY_CRATES=core,os,access,heap,global,alloc,std
STD="core os access heap global alloc std"
CASCABEL="cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel"
CLIENT_DEPS="cascabel_observe cascabel_mail cascabel_mailer cascabel_fetch cascabel_webhook cascabel_fetch_shell"
# name root direct-dependencies
declare -A ROOT DEPS
ROOT[cascabel_tls_pure]=$tls/pure/src/lib.rt;      DEPS[cascabel_tls_pure]="core std"
ROOT[cascabel_tls_ffi]=$tls/ffi/src/lib.rt;        DEPS[cascabel_tls_ffi]="core std"
ROOT[cascabel_tls]=$tls/src/lib.rs;                DEPS[cascabel_tls]="core std cascabel cascabel_tls_pure cascabel_tls_ffi"
ROOT[cascabel_tls_client]=$tls/client/src/lib.rs;  DEPS[cascabel_tls_client]="core std cascabel_fetch cascabel_fetch_shell cascabel_mail cascabel_mailer cascabel_tls_pure cascabel_tls"
ROOT[hello_tls]=$repo/examples/hello_tls/src/main.rs
ROOT[bounded_listener]=$repo/runtime/dispatch/tests/listener.rs
ROOT[tls_self_check]=$tls/tests/self_check.rs
ROOT[tls_client]=$tls/tests/client.rs
ROOT[tls_client_check]=$tls/client/tests/client_check.rs
# Every crate below the core TLS binaries, dependencies first.
BELOW="$STD $CASCABEL cascabel_tls_pure cascabel_tls_ffi cascabel_tls"
ALL_BELOW="$STD $CASCABEL $CLIENT_DEPS cascabel_tls_pure cascabel_tls_ffi cascabel_tls cascabel_tls_client"

interfaces() { # the interface options for every crate below $1 in $2
    local target=$1 list=$2 d
    for d in $list; do
        [ "$d" = "$target" ] && break
        printf -- '--interface\n%s\n--codegen-interface\n%s\n' "$crates/$d.rti" "$crates/$d.rtc"
    done
}

# 2. Our crates (interface, bodies, object), against the crates already built.
tls_crates=(cascabel_tls_pure cascabel_tls_ffi cascabel_tls)
[ "$need_client" = 1 ] && tls_crates+=(cascabel_tls_client)
for name in "${tls_crates[@]}"; do
    echo "== crate $name"
    crate_list="$BELOW"
    [ "$name" = cascabel_tls_client ] && crate_list="$ALL_BELOW"
    mapfile -t front < <(interfaces "$name" "$crate_list")
    front+=(--lossy-casts "$name" --checks "$name")
    common=(--library-crates "$LIBRARY_CRATES" --crate-name "$name")
    "$RATTLE" interface "${common[@]}" --output "$crates/$name.rti" --codegen-output "$crates/$name.rtc" "${front[@]}" "${ROOT[$name]}"
    "$RATTLE" bodies "${common[@]}" --output "$crates/$name.rtb" --export-output "$crates/$name.rtg" "${front[@]}" "${ROOT[$name]}"
    exports=()
    for d in $crate_list; do [ "$d" = "$name" ] && break; exports+=("$crates/$d.rtg"); done
    "$RATTLE" object "${common[@]}" --output "$crates/$name.rts" "$crates/$name.rtb" "${exports[@]}"
done

# 3. The shims of cascabel_tls_ffi's extern "Rust" block, compiled against the wrapper crate.
mapfile -t below < <(interfaces cascabel_tls_ffi "$BELOW")
"$RATTLE" shims --library-crates "$LIBRARY_CRATES" --crate-name cascabel_tls_ffi --output "$tlsout/cascabel_tls_shims.rs" \
    "${below[@]}" "${ROOT[cascabel_tls_ffi]}"
"$rustc" --edition 2024 --crate-type rlib --crate-name cascabel_tls_shims "${rustc_opt[@]}" \
    -L "dependency=$deps" --extern "cascabel_tls_rs=$wrapper" \
    "$tlsout/cascabel_tls_shims.rs" -o "$tlsout/libcascabel_tls_shims.rlib"

for binary in "${targets[@]}"; do
    [ -n "${ROOT[$binary]:-}" ] || { echo "unknown binary $binary" >&2; exit 2; }
    echo "== binary $binary"
    dir=$tlsout/$binary
    mkdir -p "$dir"
    bin_below="$BELOW"
    [ "$binary" = bounded_listener ] && bin_below="$BELOW cascabel_dispatch"
    [ "$binary" = tls_client_check ] && bin_below="$ALL_BELOW"
    all_interfaces=()
    all_exports=()
    all_objects=()
    for d in $bin_below; do
        all_interfaces+=(--interface "$crates/$d.rti" --codegen-interface "$crates/$d.rtc")
        all_exports+=("$crates/$d.rtg")
        all_objects+=("$crates/$d.rts")
    done
    common=(--library-crates "$LIBRARY_CRATES" --crate-name "$binary")
    "$RATTLE" bodies "${common[@]}" --lossy-casts "$binary" --checks "$binary" \
        --output "$dir/$binary.rtb" --export-output "$dir/$binary.rtg" "${all_interfaces[@]}" "${ROOT[$binary]}"
    "$RATTLE" object "${common[@]}" --output "$dir/$binary.rts" "$dir/$binary.rtb" "${all_exports[@]}"
    # 4. The adapters for every import of every crate in the program, and `main`.
    "$RATTLE" imports "${common[@]}" --output "$dir/imports.o" "${all_objects[@]}" "$dir/$binary.rts"
    # 5. The image: Rust's toolchain links rustls, ring, Rust's std, libc and the imports.
    printf '%s\n' '#![no_main]' \
        '#[link(name = "imports.o", kind = "static", modifiers = "+verbatim")] unsafe extern "C" {}' \
        'extern crate cascabel_tls_shims;' > "$dir/image_root.rs"
    "$rustc" --edition 2024 --crate-type bin --crate-name image "${rustc_opt[@]}" \
        -L "native=$dir" -L "dependency=$deps" -L "dependency=$tlsout" \
        --extern "cascabel_tls_shims=$tlsout/libcascabel_tls_shims.rlib" \
        "$dir/image_root.rs" -o "$dir/image"
    # A joined program cannot be stripped, so strip the image (ffi/README.md): 8.5 MB -> 2.0 MB.
    image=$dir/image
    if [ "$strip" = 1 ] && command -v strip >/dev/null; then
        strip -o "$dir/image.stripped" "$dir/image"
        image=$dir/image.stripped
    fi
    # 6. Join the program to the image.
    "$RATTLE" link --unproved "${common[@]}" --foreign-stack "$foreign_stack" --output "$OUT/$binary" \
        --image "$image" "${all_objects[@]}" "$dir/$binary.rts"
    chmod +x "$OUT/$binary"
    echo "built $OUT/$binary"
done
