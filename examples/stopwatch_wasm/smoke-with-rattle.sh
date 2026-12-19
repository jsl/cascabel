#!/usr/bin/env bash
# Builds examples/stopwatch_wasm with real Rattle (../../build.sh, `rattle build --unproved`),
# runs `stopwatch_wasm --self-check`, then serves it on 127.0.0.1:PORT and checks it over HTTP
# with curl: the page (one script, the shim; no inline script; CSP with 'wasm-unsafe-eval' and
# nothing else loosened), shim.js (byte-identical to client/shim/src/shim.js), each island module
# (application/wasm, immutable, sandbox CSP, nosniff, SRI hash = sha256 of the served bytes,
# WebAssembly.validate, no imports, and the counter byte-identical to gen_wtraces's), the
# 404/400 paths, and POST /timer/stop. Stops the server by PID. Exit 0 only if every check passes.
#
#   examples/stopwatch_wasm/smoke-with-rattle.sh [PORT]      (default 4790)
#   Env: RATTLE, RATTLE_LIBRARY, RATTLE_FLAGS (as for build.sh), NODE,
#        OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/final/smoke). Writes only to OUT.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
port=${1:-4790}
node=${NODE:-$(command -v node || true)}
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/final/smoke}
mkdir -p "$OUT"

"$here/build.sh" stopwatch_wasm gen_wtraces > "$OUT/build.log"
tail -1 "$OUT/build.log"
"$OUT/stopwatch_wasm" --self-check
rm -rf "$OUT/wtraces"; mkdir -p "$OUT/wtraces"; "$OUT/gen_wtraces" "$OUT/wtraces" > /dev/null

if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "port $port is in use"; exit 2
fi
PORT=$port HOST=127.0.0.1 "$OUT/stopwatch_wasm" > "$OUT/server.log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT
for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break; sleep 0.1; done

base=http://127.0.0.1:$port
form='Content-Type: application/x-www-form-urlencoded'
failed=0
expect() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: expected [$2], got [$3]"; failed=1; fi; }
contains() { case $3 in *"$2"*) echo "ok   $1" ;; *) echo "FAIL $1: [$2] not in [${3:0:300}]"; failed=1 ;; esac; }
lacks() { case $3 in *"$2"*) echo "FAIL $1: [$2] present"; failed=1 ;; *) echo "ok   $1" ;; esac; }
status() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
hdr() { curl -s -D - -o /dev/null "$2" | tr -d '\r' | sed -n "s/^$1: //Ip" | head -1; }

csp="default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
page=$(curl -s "$base/")
expect "GET / status" 200 "$(status "$base/")"
expect "GET / CSP: 'wasm-unsafe-eval', no 'unsafe-eval'/'unsafe-inline'" "$csp" "$(hdr Content-Security-Policy "$base/")"
contains "page loads shim.js" '<script src="/_cascabel/shim.js" defer></script>' "$page"
expect "exactly 1 script element" 1 "$(grep -o '<script' <<< "$page" | wc -l)"
expect "no inline script body" 0 "$(grep -oE '<script[^>]*>[^<]' <<< "$page" | wc -l)"
expect "no on* attributes" 0 "$(grep -oiE '<[^>]* on[a-z]+=' <<< "$page" | wc -l)"
lacks "nothing of the JavaScript backend" 'runtime.js' "$page"
lacks "no replay script without CASCABEL_TEST_REPLAY" '/test/replay.js' "$page"

curl -s "$base/_cascabel/shim.js" -o "$OUT/served-shim.js"
cmp -s "$OUT/served-shim.js" "$here/client/shim/src/shim.js" && echo "ok   shim.js served byte-identical ($(wc -c < "$OUT/served-shim.js") bytes)" || { echo "FAIL shim.js differs"; failed=1; }
expect "shim.js content type" "text/javascript; charset=utf-8" "$(hdr Content-Type "$base/_cascabel/shim.js")"
expect "shim.js nosniff" "nosniff" "$(hdr X-Content-Type-Options "$base/_cascabel/shim.js")"

mapfile -t mods < <(grep -oE 'name="cascabel-wasm" value="[a-z_]+\.[0-9a-f]{16}"' <<< "$page" | sed 's/.*value="//; s/"$//')
mapfile -t sris < <(grep -oE 'name="cascabel-sri" value="sha256-[A-Za-z0-9+/=]+"' <<< "$page" | sed 's/.*value="//; s/"$//')
expect "two islands on the page" 2 "${#mods[@]}"
for k in "${!mods[@]}"; do
    m=${mods[$k]} url="$base/_cascabel/wasm/${mods[$k]}.wasm"
    curl -s "$url" -o "$OUT/served-$m.wasm"
    expect "$m.wasm status" 200 "$(status "$url")"
    expect "$m.wasm content type" "application/wasm" "$(hdr Content-Type "$url")"
    expect "$m.wasm cache" "public, max-age=31536000, immutable" "$(hdr Cache-Control "$url")"
    expect "$m.wasm CSP" "default-src 'none'; sandbox" "$(hdr Content-Security-Policy "$url")"
    expect "$m.wasm nosniff" "nosniff" "$(hdr X-Content-Type-Options "$url")"
    expect "$m.wasm SRI = sha256 of the served bytes" "${sris[$k]}" "sha256-$(openssl dgst -sha256 -binary "$OUT/served-$m.wasm" | base64 -w0)"
    expect "$m.wasm validates, 0 imports, 4 exports" "ok" "$("$node" -e 'const b = require("fs").readFileSync(process.argv[1]); const M = new WebAssembly.Module(b);
        console.log(WebAssembly.validate(b) && WebAssembly.Module.imports(M).length === 0 && WebAssembly.Module.exports(M).map((e) => e.name).join() === "memory,mount,step,snapshot" ? "ok" : "bad")' "$OUT/served-$m.wasm")"
    echo "     $m.wasm: $(wc -c < "$OUT/served-$m.wasm") bytes"
done
cm=$(printf "%s\n" "${mods[@]}" | grep "^counter\.")
cmp -s "$OUT/served-$cm.wasm" "$OUT/wtraces/counter.wasm" && echo "ok   counter module served = gen_wtraces's counter.wasm" || { echo "FAIL counter module differs from gen_wtraces"; failed=1; }
for p in /_cascabel/wasm/counter.wasm /_cascabel/wasm/counter.0000000000000000.wasm /_cascabel/runtime.js /_cascabel/islands/counter.js /test/replay.js /plain /nope; do
    expect "GET $p is 404" 404 "$(status "$base$p")"
done
expect "GET /_cascabel/wasm/..%2Fshim.js is 400" 400 "$(status "$base/_cascabel/wasm/..%2Fshim.js")"

frag=$(curl -s -D "$OUT/frag.h" -X POST -H "$form" -H 'X-Cascabel-Fragment: 1' -d 'elapsed_ms=3722000' "$base/timer/stop")
expect "fragment POST body" "<li>01:02:02</li>" "$frag"
contains "fragment POST status 200" "200" "$(head -1 "$OUT/frag.h")"
expect "plain POST is 303 to /" "303 /" "$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' -X POST -H "$form" -d 'elapsed_ms=1000' "$base/timer/stop" | sed "s#$base##")"
expect "foreign Origin is 403" 403 "$(status -X POST -H "$form" -H 'Origin: http://evil.example' -d 'elapsed_ms=1' "$base/timer/stop")"
expect "out-of-range elapsed is 400" 400 "$(status -X POST -H "$form" -d 'elapsed_ms=99999999999999' "$base/timer/stop")"
contains "page shows both saved runs" "<li>01:02:02</li><li>00:00:01</li>" "$(curl -s "$base/")"

kill "$pid"; wait "$pid" 2>/dev/null || true; trap - EXIT
if [ "$failed" = 0 ]; then echo "stopwatch_wasm smoke: all passed"; else echo "stopwatch_wasm smoke: FAILED"; exit 1; fi
