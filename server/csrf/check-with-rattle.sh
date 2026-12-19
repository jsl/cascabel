#!/usr/bin/env bash
# Everything for server/csrf/ (cascabel_csrf): the unproved build, the self-check, the
# must-not-compile demos, the verified build (through the root verify.sh), the planted bugs,
# and the contract tools; writes status.json from the results and prints the report.
#
#   server/csrf/check-with-rattle.sh            everything (Markdown report)
#   FAST=1 server/csrf/check-with-rattle.sh     unproved build, self-check and demos only
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... ...        where builds and logs go (never /tmp)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
if [ "${FAST:-0}" = 1 ]; then
    exec "$root/tools/agent/check" "$here" --fast --md "$@"
fi
exec "$root/tools/agent/check" "$here" --planted --write-status --md "$@"
