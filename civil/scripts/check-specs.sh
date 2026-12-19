#!/usr/bin/env bash
# Checks specs/Lib.antt and specs/CivilFacts.antt with the standalone AnTT binary, outside Bazel.
# Those files import only AnTT's own libraries, so no Rattle build is needed.
# Usage: civil/scripts/check-specs.sh [ANTT_BINARY] [RATTLE_CHECKOUT] [SCRATCH_DIR]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
antt=${1:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
rattle=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
scratch=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-civil/specs-check}
project=$scratch/antt-specs
rm -rf "$project" && mkdir -p "$project/src" "$scratch/antt-cache"
# Lib.antt imports the crate's types, so it is checked only by the Bazel build. Its pure
# modules (Calendar and the lemma files) import only AnTT's libraries.
{ echo "pub mod CivilFacts"; echo "pub mod Text"; cat "$here/specs/Calendar.antt"; } > "$project/src/Lib.antt"
cp "$here/specs/Text.antt" "$project/src/Text.antt"
sed 's/Rattle\.cascabel_civil\.specs\.Calendar/civil_specs/g' "$here/specs/CivilFacts.antt" > "$project/src/CivilFacts.antt"
cat > "$project/antt-project.json" <<JSON
{"name": "civil_specs", "mounts": {"std": "$rattle/antt/lib", "native": "$rattle/antt/lib/native"}, "native-extensions": ["nat"]}
JSON
cd "$project"
ANTT_CACHE_DIR=$scratch/antt-cache "$antt" check --no-cache src
