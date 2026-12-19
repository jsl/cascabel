#!/usr/bin/env bash
# Browser test (client/DESIGN.md §12): runs the Rattle-built `topics` example with
# CASCABEL_TEST_REPLAY=1 on its own port and loads its two pages in headless Chromium with
# virtual time; examples/topics/src/replay.js drives the select and the textarea with real DOM
# events and writes PASS/FAIL/DONE lines into #replay-result.
#   /       topic_notes on the JavaScript backend: labels, options, textarea value, and the
#           model-dependent reload of /topics/{topic}/live (typed path, 404 -> fail, no path ->
#           no request).
#   /wasm   topic_form on the WebAssembly backend through the shim (no reload).
# Everything goes through the real Cascabel server.
#
#   OUT=DIR PORT=4935 ./examples/topics/test/browser.sh    (needs $OUT/topics)
set -euo pipefail
out=${OUT:?set OUT to the build directory holding topics}
chrome=${CHROME:-$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell | head -1)}
libs=${CHROME_LIBS:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/final/chrome-libs/root/usr/lib/x86_64-linux-gnu}
port=${PORT:-4935}
export LD_LIBRARY_PATH="$libs${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
[[ -x "$out/topics" ]] || { echo "build first: no $out/topics"; exit 2; }
[[ -x "$chrome" ]] || { echo "no headless Chromium at $chrome"; exit 2; }
CASCABEL_TEST_REPLAY=1 HOST=127.0.0.1 PORT=$port "$out/topics" > "$out/topics-server.log" 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
for _ in $(seq 50); do curl -s -o /dev/null "http://127.0.0.1:$port/" && break; sleep 0.1; done
status=0
for page in / /wasm; do
    tag=$(tr -c 'a-z' '_' <<< "$page")
    rm -rf "$out/topics-profile$tag"; mkdir -p "$out/topics-profile$tag"
    "$chrome" --headless --no-sandbox --disable-gpu --user-data-dir="$out/topics-profile$tag" \
        --virtual-time-budget=30000 --dump-dom "http://127.0.0.1:$port$page" > "$out/topics-dom$tag.html" 2> "$out/topics-chrome$tag.log" || true
    result=$(tr '\n' '\r' < "$out/topics-dom$tag.html" | sed 's/.*id="replay-result">//; s/<\/div>.*//' | tr '\r' '\n' | sed '/^\s*$/d')
    echo "-- page $page"
    echo "$result"
    if grep -q "^DONE $page\$" <<< "$result" && ! grep -q '^FAIL' <<< "$result" && grep -q '^PASS' <<< "$result"; then
        echo "topics browser $page: all passed"
    else
        echo "topics browser $page: FAILED (dom in $out/topics-dom$tag.html)"
        status=1
    fi
done
exit $status
