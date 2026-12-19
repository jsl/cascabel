#!/usr/bin/env bash
# Two headless-Chromium tabs against the Rattle-built board (forms/tests/board_tabs.js).
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabel_forms/check ./forms/tests/board_tabs.sh
# BIN (default $OUT/board), PORT (default 4732), SESSION_KEY/DEMO_PASSWORD/BOARD_PASSWORD
# (default: fresh random ones), CHROME (Playwright's headless shell 1234),
# CHROME_LIBS (a directory with libnspr4/libnss3 if the host lacks them), NODE.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabel_forms/check}
export PORT=${PORT:-4732}
export BIN=${BIN:-$OUT/board}
export CHROME=${CHROME:-$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell | head -1)}
node=${NODE:-$(command -v node || true)}
# The board's required secrets: fresh for this run unless given; never printed.
hexof() { od -An -tx1 | tr -d ' \n'; }
export BOARD_PASSWORD=${BOARD_PASSWORD:-$(head -c 12 /dev/urandom | hexof)}
export DEMO_PASSWORD=${DEMO_PASSWORD:-$(printf '%s' "$BOARD_PASSWORD" | hexof)}
export SESSION_KEY=${SESSION_KEY:-$(head -c 32 /dev/urandom | hexof)}
if [[ -n "${CHROME_LIBS:-}" ]]; then export LD_LIBRARY_PATH="$CHROME_LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"; fi
[[ -x $BIN ]] || { echo "no board binary at $BIN (run forms/check-with-rattle.sh first)" >&2; exit 2; }
exec "$node" "$here/board_tabs.js"
