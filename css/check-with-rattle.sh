#!/usr/bin/env bash
# Everything for css/: the USAGE.md parity check, the unproved build with the real compiler,
# the self-check, the must-not-compile demos, the verified build (through the root verify.sh),
# the planted bugs, and the contract tools (css/ and css/html/); writes status.json from the
# results and prints the report. The browser check is separate: css/tests/browser_check.sh.
#
#   css/check-with-rattle.sh            everything (Markdown report)
#   FAST=1 css/check-with-rattle.sh     unproved build, self-check and demos only
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... ...        where builds and logs go (never /tmp)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
# USAGE.md shows examples/app.css and examples/minimal.rs exactly.
usage_block() { awk -v lang="$1" '/^## A complete example/{f=1} f&&$0=="```"lang{p=1; next} p&&/^```$/{exit} p' "$here/USAGE.md"; }
cmp -s <(usage_block css) "$here/examples/app.css" && cmp -s <(usage_block rust) "$here/examples/minimal.rs" ||
    { echo "FAIL: USAGE.md does not show examples/app.css and examples/minimal.rs exactly" >&2; exit 1; }
echo "USAGE.md shows examples/app.css and examples/minimal.rs exactly"
if [ "${FAST:-0}" = 1 ]; then
    exec "$root/tools/agent/check" "$here" --fast --md "$@"
fi
# css/html (cascabel_css_html, the seam to core::Attrs) has its own BUILD.bazel and planted.json:
# its full check first (it writes css/html/status.json), then everything for css/.
"$root/tools/agent/check" "$here/html" --planted --write-status --md
exec "$root/tools/agent/check" "$here" --planted --write-status --md "$@"
