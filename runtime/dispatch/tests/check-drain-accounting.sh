#!/usr/bin/env bash
# Builds and runs the deterministic listener drain-accounting tests (both gated and ungated)
# against the crate internals with --feature drain_accounting_bin/drain_test so pub(crate)
# fault-injection seams are exercised with zero public API or CONTRACTS.lock changes.
#
#   OUT=/scratch/dir bash runtime/dispatch/tests/check-drain-accounting.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
cd "$root"
export OUT=${OUT:-$root/build}/drain-accounting
mkdir -p "$OUT"
REUSE=1 ./build.sh server_check
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
pkg="$OUT/drain_pkg"
rm -rf "$pkg"
mkdir -p "$pkg"
ln -s "$root/runtime/dispatch/src/pending.rt" "$pkg/pending.rt"
ln -s "$root/runtime/dispatch/src/pool.rs" "$pkg/pool.rs"
ln -s "$root/runtime/dispatch/src/listener.rs" "$pkg/listener.rs"
ln -s "$root/runtime/dispatch/tests/drain_accounting.rs" "$pkg/drain_accounting.rs"
cat > "$pkg/main.rs" <<'EOF'
pub mod pending;
pub mod pool;
pub use pending::{Pending, Poll};
pub use pool::{Dispatch, Completion};
pub mod listener;
mod drain_accounting;
fn main() {
    drain_accounting::run();
}
EOF
"$compiler" build --unproved --crate-name drain_accounting_bin \
    --feature drain_accounting_bin/drain_test \
    --library-crates core,os,access,global,alloc,heap,std \
    --output "$OUT/drain_accounting_bin" "${args[@]}" \
    "drain_accounting_bin=$pkg/main.rs,core,std,cascabel,cascabel_concurrency"
"$OUT/drain_accounting_bin"
