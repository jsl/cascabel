#!/usr/bin/env bash
# Browser test (DESIGN.md §9.3): runs the Rattle-built example with CASCABEL_TEST_REPLAY=1,
# loads its home page in headless Chromium, and checks the PASS/FAIL lines that
# examples/stopwatch/src/replay.js writes into #replay-result. The page, the runtime, both
# island files and the refresh POST all go through the real Cascabel server (CSP
# `script-src 'self'` applies).
#
# CHANGED (DESIGN-SERVER-CALLS.md round): this used `--dump-dom --virtual-time-budget`. The
# page now holds a live event stream (the stopwatch listens on `laps`), and Chromium's virtual
# time does not advance while a fetch is pending, so that run never finished. It now drives
# one tab in real time over the DevTools protocol (test/two_tabs.js, MODE=replay) and polls
# #replay-result for DONE. The replay checks themselves are unchanged.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/client_runtime ./test/browser.sh   (needs $OUT/stopwatch)
# PORT (default 38517), CHROME, CHROME_LIBS (see two_tabs.sh).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-runtime}
export PORT=${PORT:-38517}
[[ -x "$OUT/stopwatch" ]] || { echo "build first: no $OUT/stopwatch"; exit 2; }
MODE=replay BIN="$OUT/stopwatch" OUT="$OUT/browser" "$here/two_tabs.sh"
echo "browser: all passed"
