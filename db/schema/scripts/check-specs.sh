#!/usr/bin/env bash
# Checks specs/Lib.antt and proofs/SpecFacts.antt with the standalone AnTT binary, outside Bazel.
# This needs no Rattle compiler: those files import only AnTT's own libraries.
# Usage: scripts/check-specs.sh [ANTT_BINARY] [RATTLE_CHECKOUT] [SCRATCH_DIR]
# Writes only under SCRATCH_DIR (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_schema).
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
antt=${1:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
rattle=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
scratch=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_schema}
project=$scratch/antt-specs
rm -rf "$project" && mkdir -p "$project/src" "$scratch/antt-cache"
{ echo "pub mod Facts"; cat "$here/specs/Lib.antt"; } > "$project/src/Lib.antt"
sed 's/^from Rattle\.db_schema\.specs use/from db_schema_specs use/' "$here/proofs/SpecFacts.antt" > "$project/src/Facts.antt"
cat > "$project/antt-project.json" <<JSON
{"name": "db_schema_specs", "mounts": {"std": "$rattle/antt/lib", "native": "$rattle/antt/lib/native"}, "native-extensions": ["nat"]}
JSON
cd "$project"
ANTT_CACHE_DIR=$scratch/antt-cache "$antt" check --no-cache ${ANTT_FLAGS:-} src
