#!/usr/bin/env bash
# Two tabs in headless Chromium against the stopwatch of DESIGN-SERVER-CALLS.md §9.2,
# driven over the DevTools protocol by test/two_tabs.js (see there for the checks).
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/client_runtime ./test/two_tabs.sh            # $OUT/stopwatch (Rattle-built)
#   MODE=fake OUT=... ./test/two_tabs.sh                                            # test/fake_server.js instead
#
# PORT (default 4723), CHROME (default: Playwright's headless shell 1234), NODE, BIN.
# The headless shell needs libnspr4/libnss3. This host has none installed, so CHROME_LIBS
# points at a directory that has them (e.g. extracted with `apt-get download libnspr4 libnss3`
# and `dpkg-deb -x` into scratch). Every process this starts is stopped by PID.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/client_runtime}
export MODE=${MODE:-rattle}
export PORT=${PORT:-4723}
export BIN=${BIN:-$OUT/stopwatch}
export CHROME=${CHROME:-$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell | head -1)}
node=${NODE:-$(command -v node || true)}
if [[ -n "${CHROME_LIBS:-}" ]]; then export LD_LIBRARY_PATH="$CHROME_LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"; fi
if [[ $MODE == rattle && ! -x $BIN ]]; then echo "no stopwatch binary at $BIN (build first)" >&2; exit 2; fi
exec "$node" "$here/two_tabs.js"
