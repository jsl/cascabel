#!/usr/bin/env bash
# Checks forms/specs/Lib.antt and forms/proofs/Sound.antt with the standalone `antt` binary,
# against db_schema's spec vocabulary read from the external cascabel-db checkout (copied into
# scratch; never edited). Only scratch is written.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabel_forms/antt ./forms/check-specs.sh [--no-cache]
#
# What it checks: every definition and statement is well-typed; the concrete `refl` instances
# compute. What it does NOT: `client_sound`, `client_sound_full`, `island_agrees` and
# `island_fires` are named holes, reported as such; nothing about them is proved.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabel_forms/antt}
db=${CASCABEL_DB:-$here/../db}
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
lib=${ANTT_LIB:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/../antt/lib}
case "$out" in /tmp/*|"${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}"/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
export ANTT_CACHE_DIR=${ANTT_CACHE_DIR:-$out/antt-cache}
d=$out/dbspec s=$out/formspec p=$out/fproofs
rm -rf "$d" "$s" "$p"; mkdir -p "$d/src" "$s/src" "$p/src"
cp "$db/schema/specs/Lib.antt" "$d/src/Lib.antt"
printf '{"name": "dbspec", "src": "src", "mounts": {"std": "%s", "native": "%s/native"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" > "$d/antt-project.json"
sed -e 's/Rattle\.db_schema\.specs/dbspec/' "$here/specs/Lib.antt" > "$s/src/Lib.antt"
printf '{"name": "formspec", "src": "src", "mounts": {"std": "%s", "native": "%s/native", "dbspec": "%s"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" "$d" > "$s/antt-project.json"
for f in Board Sound; do
    sed -e 's/Rattle\.db_schema\.specs/dbspec/' -e 's/Rattle\.cascabel_forms\.specs/formspec/' "$here/proofs/$f.antt" > "$p/src/$f.antt"
done
printf 'pub mod Board\npub mod Sound\n' > "$p/src/Lib.antt"
printf '{"name": "fproofs", "src": "src", "mounts": {"std": "%s", "native": "%s/native", "dbspec": "%s", "formspec": "%s"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" "$d" "$s" > "$p/antt-project.json"
set +e
"$antt" check "$@" "$p" 2>&1 | grep -E "/(formspec|fproofs)/src/|checked together" | grep -v warning
status=${PIPESTATUS[0]}
echo "antt exit status: $status (non-zero is expected while the three statements are holes)"
exit "$status"
