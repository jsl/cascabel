#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../../.."
export OUT=${OUT:-$PWD/build}
dir=$(mktemp -d "$OUT/identity.XXXXXXXX")
chrome=${CHROME:-$(ls "$HOME"/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell | head -1)}
libs=${CHROME_LIBS:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/final/chrome-libs/root/usr/lib/x86_64-linux-gnu}
"$OUT/gen_wtraces" "$dir" > "$dir/generation.log"
for variant in identity identity.rebuild; do
    {
        echo '<!DOCTYPE html><section><div></div></section><script>'
        cat client/shim/src/shim.js
        printf 'const moduleBytes="%s"; const variant="%s"; const trace=' "$(base64 -w0 "$dir/$variant.wasm")" "$variant"
        cat "$dir/identity.wtrace.json"
        echo ';'
        cat client/shim/test/identity.js
        echo '</script>'
    } > "$dir/test.html"
    LD_LIBRARY_PATH="$libs${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" "$chrome" --headless --no-sandbox \
      --disable-gpu --user-data-dir="$dir/profile" --virtual-time-budget=3000 --dump-dom \
      "file://$dir/test.html" > "$dir/$variant.html" 2>"$dir/$variant.log"
    grep -F '<body>PASS identity</body>' "$dir/$variant.html" || { tail -c 220 "$dir/$variant.html"; exit 1; }
done
