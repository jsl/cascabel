#!/usr/bin/env bash
# Builds examples/todo (MemBackend and SQLite), runs --self-check on both, checks HTTP/Wasm
# routes with curl, then runs the two-tab headless Chromium + SQLite restart suite (tabs.js).
#
#   CHROME_LIBS=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/final/chrome-libs/root/usr/lib/x86_64-linux-gnu \
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/todo-example/out PORT=4791 PORT_SQLITE=4792 \
#   ./examples/todo/smoke-with-rattle.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/todo-example/out}
export OUT_SQLITE=${OUT_SQLITE:-${OUT}-sqlite}
export PORT=${PORT:-4791}
export PORT_SQLITE=${PORT_SQLITE:-4792}
export NODE=${NODE:-$(command -v node || true)}
export CHROME=${CHROME:-$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-1234/*/chrome-headless-shell | head -1)}
if [[ -n "${CHROME_LIBS:-}" ]]; then export LD_LIBRARY_PATH="$CHROME_LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"; fi
mkdir -p "$OUT" "$OUT_SQLITE"

OUT="$OUT" "$here/examples/todo/build.sh"
"$OUT/todo" --self-check
OUT="$OUT_SQLITE" "$here/examples/todo/build-sqlite.sh"

for p in "$PORT" "$PORT_SQLITE"; do
    if (exec 3<>"/dev/tcp/127.0.0.1/$p") 2>/dev/null; then
        echo "port $p is already in use" >&2; exit 2
    fi
done

# Brief HTTP/CSP/SRI/Wasm curl checks on PORT.
PORT=$PORT HOST=127.0.0.1 "$OUT/todo" > "$OUT/smoke-http.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null && break; sleep 0.1; done

base="http://127.0.0.1:$PORT"
failed=0
expect() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: expected [$2], got [$3]"; failed=1; fi; }
contains() { case $3 in *"$2"*) echo "ok   $1" ;; *) echo "FAIL $1: [$2] missing"; failed=1 ;; esac; }
status() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
hdr() { curl -s -D - -o /dev/null "$2" | tr -d '\r' | sed -n "s/^$1: //Ip" | head -1; }

csp="default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
page=$(curl -s "$base/")
expect "GET / status" 200 "$(status "$base/")"
expect "GET / CSP" "$csp" "$(hdr Content-Security-Policy "$base/")"
contains "page loads shim.js" '<script src="/_cascabel/shim.js" defer></script>' "$page"
expect "exactly 1 script element" 1 "$(grep -o '<script' <<< "$page" | wc -l)"
curl -s "$base/_cascabel/shim.js" -o "$OUT/served-shim.js"
cmp -s "$OUT/served-shim.js" "$here/client/shim/src/shim.js" && echo "ok   shim.js byte-identical" || { echo "FAIL shim.js differs"; failed=1; }

mapfile -t mods < <(grep -oE 'name="cascabel-wasm" value="[a-z_]+\.[0-9a-f]{16}"' <<< "$page" | sed 's/.*value="//; s/"$//')
mapfile -t sris < <(grep -oE 'name="cascabel-sri" value="sha256-[A-Za-z0-9+/=]+"' <<< "$page" | sed 's/.*value="//; s/"$//')
expect "2 initial islands on empty page" 2 "${#mods[@]}"
for k in "${!mods[@]}"; do
    m=${mods[$k]} url="$base/_cascabel/wasm/${mods[$k]}.wasm"
    curl -s "$url" -o "$OUT/served-$m.wasm"
    expect "$m.wasm status" 200 "$(status "$url")"
    expect "$m.wasm content type" "application/wasm" "$(hdr Content-Type "$url")"
    expect "$m.wasm SRI matches bytes" "${sris[$k]}" "sha256-$(openssl dgst -sha256 -binary "$OUT/served-$m.wasm" | base64 -w0)"
done
expect "GET /_cascabel/runtime.js is 404" 404 "$(status "$base/_cascabel/runtime.js")"

kill "$pid"; wait "$pid" 2>/dev/null || true; trap - EXIT
[ "$failed" = 0 ] || { echo "todo HTTP smoke: FAILED"; exit 1; }

# Two-tab Chromium test + SQLite persistence across restart.
BIN="$OUT/todo" BIN_SQLITE="$OUT_SQLITE/todo_sqlite" "$NODE" "$here/examples/todo/tabs.js"
echo "todo smoke-with-rattle: all passed"
