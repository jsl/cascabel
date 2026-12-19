#!/usr/bin/env bash
# Browser test (client/WASM-DESIGN.md §10.5): runs the Rattle-built `stopwatch_wasm` example with
# CASCABEL_TEST_REPLAY=1 on its own port, loads it in headless Chromium with virtual time, and
# reads the PASS/FAIL/DONE lines that examples/stopwatch_wasm/src/replay.js writes into
# #replay-result. Two pages:
#   /       CSP with 'wasm-unsafe-eval' (client_shim::allow_wasm): both islands mount from the
#           served modules (SRI-checked fetch, empty import object), are clicked and ticked,
#           the stopwatch's REFRESH posts to the server, and each root's outerHTML is compared
#           with the server's render parsed through a <template>.
#   /plain  the server's default HTML_CSP (script-src 'self'): Wasm compilation is refused,
#           the page stays as the server rendered it, one error is logged per island.
# Everything goes through the real Cascabel server.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim/build ./test/browser.sh     (after ./build.sh)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim/build}
chrome=${CHROME:-$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell | head -1)}
libs=${CHROME_LIBS:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/final/chrome-libs/root/usr/lib/x86_64-linux-gnu}
port=${PORT:-4754}
export LD_LIBRARY_PATH="$libs${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
[[ -x "$out/stopwatch_wasm" ]] || { echo "build first: ./build.sh"; exit 2; }
[[ -x "$chrome" ]] || { echo "no headless Chromium at $chrome"; exit 2; }
CASCABEL_TEST_REPLAY=1 HOST=127.0.0.1 PORT=$port "$out/stopwatch_wasm" > "$out/browser-server.log" 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
for _ in $(seq 50); do curl -s -o /dev/null "http://127.0.0.1:$port/" && break; sleep 0.1; done
echo "== $("$chrome" --version 2>/dev/null || echo chrome-headless-shell)"
status=0
for page in / /plain; do
    tag=$(tr -c 'a-z' '_' <<< "$page")
    rm -rf "$out/chrome-profile$tag"; mkdir -p "$out/chrome-profile$tag"
    "$chrome" --headless --no-sandbox --disable-gpu --user-data-dir="$out/chrome-profile$tag" \
        --virtual-time-budget=30000 --dump-dom "http://127.0.0.1:$port$page" > "$out/dom$tag.html" 2> "$out/chrome$tag.log" || true
    result=$(tr '\n' '\r' < "$out/dom$tag.html" | sed 's/.*id="replay-result">//; s/<\/div>.*//' | tr '\r' '\n' | sed '/^\s*$/d')
    echo "-- page $page"
    echo "$result"
    if grep -q "^DONE $page\$" <<< "$result" && ! grep -q '^FAIL' <<< "$result" && grep -q '^PASS' <<< "$result"; then
        echo "browser $page: all passed"
    else
        echo "browser $page: FAILED"; status=1
    fi
done
echo "-- server log:"; cat "$out/browser-server.log"
exit $status
