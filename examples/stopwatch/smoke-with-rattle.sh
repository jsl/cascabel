#!/usr/bin/env bash
# Builds examples/stopwatch with real Rattle (../../build.sh, `rattle build --unproved`),
# runs `stopwatch --self-check`, checks that `--duplicate-island` dies with the panic,
# then serves it on 127.0.0.1:PORT and checks it over HTTP with curl: the page, its CSP
# and scripts, runtime.js and the compiled islands (byte-compared with the files they
# come from), the 404/400 paths, and POST /timer/stop as a fragment, a 303 and a
# cross-origin 403. Stops the server by PID. Exit 0 only if every check passes.
#
#   examples/stopwatch/smoke-with-rattle.sh [PORT]      (default 4823)
#   Env: RATTLE, RATTLE_LIBRARY, RATTLE_FLAGS (as for build.sh),
#        OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/compile/stopwatch/smoke). Writes only to OUT.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
port=${1:-4823}
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/compile/stopwatch/smoke}
mkdir -p "$OUT"

"$here/build.sh" stopwatch gen_traces
"$OUT/stopwatch" --self-check
if (ulimit -c 0; "$OUT/stopwatch" --duplicate-island) > "$OUT/duplicate.log" 2>&1; then
    echo "FAIL: --duplicate-island exited 0"; exit 1
fi
grep -q 'added twice' "$OUT/duplicate.log" && echo "ok   --duplicate-island panics (process aborted)"
rm -rf "$OUT/traces"; mkdir -p "$OUT/traces"; "$OUT/gen_traces" "$OUT/traces" > /dev/null

if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "port $port is in use"; exit 2
fi
PORT=$port HOST=127.0.0.1 "$OUT/stopwatch" > "$OUT/server.log" 2>&1 &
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

csp="default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
page=$(curl -s "$base/")
expect "GET / status" 200 "$(status "$base/")"
expect "GET / CSP (no unsafe-inline/eval)" "$csp" "$(hdr Content-Security-Policy "$base/")"
contains "page loads runtime.js" '<script src="/_cascabel/runtime.js" defer></script>' "$page"
contains "page loads counter.js" '<script src="/_cascabel/islands/counter.js" defer></script>' "$page"
contains "page loads stopwatch.js" '<script src="/_cascabel/islands/stopwatch.js" defer></script>' "$page"
expect "exactly 3 script elements" 3 "$(grep -o '<script' <<< "$page" | wc -l)"
expect "no inline script body" 0 "$(grep -oE '<script[^>]*>[^<]' <<< "$page" | wc -l)"
expect "no on* attributes" 0 "$(grep -oiE '<[^>]* on[a-z]+=' <<< "$page" | wc -l)"
contains "stopwatch island placeholder" '<input type="hidden" name="cascabel-island" value="stopwatch" autocomplete="off">' "$page"
lacks "no replay script without CASCABEL_TEST_REPLAY" '/test/replay.js' "$page"

curl -s "$base/_cascabel/runtime.js" -o "$OUT/served-runtime.js"
cmp -s "$OUT/served-runtime.js" "$here/client/runtime/src/runtime.js" && echo "ok   runtime.js served byte-identical ($(wc -c < "$OUT/served-runtime.js") bytes)" || { echo "FAIL runtime.js differs"; failed=1; }
expect "runtime.js content type" "text/javascript; charset=utf-8" "$(hdr Content-Type "$base/_cascabel/runtime.js")"
expect "runtime.js no-cache" "no-cache" "$(hdr Cache-Control "$base/_cascabel/runtime.js")"
expect "runtime.js nosniff" "nosniff" "$(hdr X-Content-Type-Options "$base/_cascabel/runtime.js")"
for island in counter stopwatch; do
    curl -s "$base/_cascabel/islands/$island.js" -o "$OUT/served-$island.js"
    want=$island; [ "$island" = stopwatch ] && want=stopwatch_laps   # the stopwatch serves examples::stopwatch_laps
    cmp -s "$OUT/served-$island.js" "$OUT/traces/$want.js" && echo "ok   $island.js served = gen_traces output ($want.js)" || { echo "FAIL $island.js differs from gen_traces $want.js"; failed=1; }
done
for p in /_cascabel/islands/nope.js /_cascabel/islands/Counter.js /_cascabel/islands/counter /test/replay.js /nope; do
    expect "GET $p is 404" 404 "$(status "$base$p")"
done
expect "GET /_cascabel/islands/..%2Fruntime.js is 400" 400 "$(status "$base/_cascabel/islands/..%2Fruntime.js")"

frag=$(curl -s -D "$OUT/frag.h" -X POST -H "$form" -H 'X-Cascabel-Fragment: 1' -d 'elapsed_ms=3722000' "$base/timer/stop")
expect "fragment POST body" "<li>01:02:02</li>" "$frag"
contains "fragment POST status 200" "200" "$(head -1 "$OUT/frag.h")"
contains "fragment X-Cascabel-Location" "X-Cascabel-Location: /" "$(tr -d '\r' < "$OUT/frag.h")"
contains "fragment Vary" "Vary: X-Cascabel-Fragment" "$(tr -d '\r' < "$OUT/frag.h")"
expect "plain POST is 303 to /" "303 /" "$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' -X POST -H "$form" -d 'elapsed_ms=1000' "$base/timer/stop" | sed "s#$base##")"
expect "foreign Origin is 403" 403 "$(status -X POST -H "$form" -H 'Origin: http://evil.example' -d 'elapsed_ms=1' "$base/timer/stop")"
expect "out-of-range elapsed is 400" 400 "$(status -X POST -H "$form" -d 'elapsed_ms=99999999999999' "$base/timer/stop")"
expect "missing elapsed is 400" 400 "$(status -X POST -H "$form" -d 'x=1' "$base/timer/stop")"
expect "GET /timer/stop is 405" 405 "$(status "$base/timer/stop")"
contains "page shows both saved runs" "<li>01:02:02</li><li>00:00:01</li>" "$(curl -s "$base/")"

kill "$pid"; wait "$pid" 2>/dev/null || true; trap - EXIT
if [ "$failed" = 0 ]; then echo "stopwatch smoke: all passed"; else echo "stopwatch smoke: FAILED"; exit 1; fi
