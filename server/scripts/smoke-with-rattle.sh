#!/usr/bin/env bash
# Builds examples/hello (and with it the `cascabel` server crate, cascabel_core
# and cascabel_json) with real Rattle, `rattle build --unproved`; runs
# `hello --self-check`; then starts the server on 127.0.0.1:PORT and checks
# it over HTTP with curl: pages, the POST redirect, the fragment POST,
# escaping in HTML and JSON, foreign-Origin 403, oversize 413, and the
# malformed-request answers. Stops the server by PID. Exit 0 only if all pass.
#
# Usage: server/scripts/smoke-with-rattle.sh [PORT]   (default 4817)
# Env:   RATTLE (default build/rattle, else build/stage2/rattle),
#        RATTLE_LIBRARY, OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/compile/server/smoke),
#        RATTLE_FLAGS (default "--threads 8"; e.g. add -O3).
# Needs curl and bash's /dev/tcp. Nothing is written outside OUT.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
port=${1:-4817}
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
default=$checkout/build/rattle
[ -x "$default" ] || default=$checkout/build/stage2/rattle
export RATTLE=${RATTLE:-$default}
export RATTLE_LIBRARY=${RATTLE_LIBRARY:-$checkout/library}
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/compile/server/smoke}
export RATTLE_FLAGS=${RATTLE_FLAGS:---threads 8}
mkdir -p "$OUT"

# HELLO=/path/to/hello skips the build (server/check-with-rattle.sh builds hello itself
# and passes HELLO=$OUT/hello).
if [ -n "${HELLO:-}" ]; then
    [ "$HELLO" = "$OUT/hello" ] || cp "$HELLO" "$OUT/hello"
else
    "$here/build.sh" hello
fi
"$OUT/hello" --self-check

if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "port $port is in use"; exit 2
fi
PORT=$port HOST=127.0.0.1 "$OUT/hello" >"$OUT/server.log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT
for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break; sleep 0.1; done

base=http://127.0.0.1:$port
form='Content-Type: application/x-www-form-urlencoded'
failed=0
expect() { # NAME EXPECTED ACTUAL
    if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: expected [$2], got [$3]"; failed=1; fi
}
contains() { # NAME NEEDLE HAYSTACK
    case $3 in *"$2"*) echo "ok   $1" ;; *) echo "FAIL $1: [$2] not in [$3]"; failed=1 ;; esac
}
status() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
raw() { # first line of the answer to a raw request
    exec 3<>"/dev/tcp/127.0.0.1/$port"; printf "$1" >&3; timeout 5 head -1 <&3 | tr -d '\r'; exec 3>&-
}

home=$(curl -s "$base/")
contains "GET / is a document" '<!DOCTYPE html>' "$home"
contains "GET / typed link" 'href="/hello/world"' "$home"
expect "POST /notes redirects" "303 /notes/1" \
    "$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' -X POST -H "$form" \
        --data-urlencode 'title=<script>alert(1)</script>' --data-urlencode 'body="x" & <y>' "$base/notes" | sed "s#$base##")"
note=$(curl -s "$base/notes/1")
contains "note title escaped" '<h1>&lt;script&gt;alert(1)&lt;/script&gt;</h1>' "$note"
contains "note body escaped" '<pre>"x" &amp; &lt;y&gt;</pre>' "$note"
fragment=$(curl -s -X POST -H "$form" -H 'X-Cascabel-Fragment: 1' -d 'title=second' "$base/notes")
contains "fragment POST answers the table" '<table class="notes">' "$fragment"
contains "fragment table links note 2" 'href="/notes/2"' "$fragment"
contains "JSON escapes < > &" '"title":"\u003Cscript\u003Ealert(1)\u003C/script\u003E","body":"\"x\" \u0026 \u003Cy\u003E"' \
    "$(curl -s "$base/api/notes")"
contains "path parameter escaped" '<h1>Hello, &lt;img src=x&gt;!</h1>' "$(curl -s "$base/hello/%3Cimg%20src%3Dx%3E")"
expect "static script" 200 "$(status "$base/assets/app.js")"
expect "foreign Origin refused" 403 "$(status -X POST -H "$form" -H 'Origin: http://evil.example' -d 'title=x' "$base/notes")"
expect "cross-site Sec-Fetch-Site refused" 403 "$(status -X POST -H "$form" -H 'Sec-Fetch-Site: cross-site' -d 'title=x' "$base/notes")"
expect "same Origin accepted" 303 "$(status -X POST -H "$form" -H "Origin: $base" -d 'title=ok' "$base/notes")"
head -c 3000000 /dev/zero | tr '\0' a | sed 's/^/title=/' >"$OUT/big-body.txt"
expect "oversize body 413" 413 "$(status -X POST -H "$form" --data-binary @"$OUT/big-body.txt" "$base/notes")"
expect "oversize Content-Length 413" "HTTP/1.1 413 Content Too Large" \
    "$(raw "POST /notes HTTP/1.1\r\nHost: 127.0.0.1:$port\r\nContent-Length: 99999999999\r\n\r\n")"
expect "overflowing Content-Length 400" "HTTP/1.1 400 Bad Request" \
    "$(raw 'POST /notes HTTP/1.1\r\nHost: x\r\nContent-Length: 184467440737095516160\r\n\r\n')"
expect "chunked 501" "HTTP/1.1 501 Not Implemented" \
    "$(raw 'POST /notes HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n')"
expect "garbage 400" "HTTP/1.1 400 Bad Request" "$(raw 'GARBAGE\r\n\r\n')"
expect "HTTP/2.0 505" "HTTP/1.1 505 HTTP Version Not Supported" "$(raw 'GET / HTTP/2.0\r\n\r\n')"
expect "unknown path 404" 404 "$(status "$base/nope")"
expect "GET on a POST route 405" 405 "$(status "$base/notes")"
expect "dot-dot path 400" 400 "$(status --path-as-is "$base/notes/%2e%2e")"
expect "wrong content type 415" 415 "$(status -X POST -H 'Content-Type: text/plain' -d 'title=x' "$base/notes")"
expect "invalid UTF-8 form 400" 400 "$(status -X POST -H "$form" -d 'title=%FF%FE' "$base/notes")"
kill -0 "$pid" 2>/dev/null && echo "ok   server still running" || { echo "FAIL server died"; failed=1; }
kill "$pid"; wait "$pid" 2>/dev/null || true
trap - EXIT
[ $failed = 0 ] && echo "smoke: all passed" || { echo "smoke: FAILED"; exit 1; }
