#!/usr/bin/env bash
# Everything for the {{name}} app: the unproved build with the real compiler, its self-check
# (`{{name}} --self-check`), and the contract tools on its declarations; prints the report.
# The app is Rust dialect, so there is no verified build of it: what it relies on is proved
# in the framework's crates (tools/agent/status lists them).
#
#   {{dir}}/check-with-rattle.sh          CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... to choose where builds go
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/{{up}}" && pwd)
exec "$root/tools/agent/check" "$here" --md "$@"
