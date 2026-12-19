#!/usr/bin/env bash
# Live checks of the two demos, as built by ./build.sh (real Rattle, `--unproved`): each is
# served on a real socket and checked with curl, then driven in two headless-Chromium tabs.
#
#   OUT=/scratch/dir ./live-with-rattle.sh        (expects $OUT/stopwatch, $OUT/board and
#                                                 $OUT/server_check; run ./build.sh first)
#
# The board signs in first (POST /login as alice) and sends its session cookie on every
# request; its required secrets are fresh random values for each run. Then the board's
# access control, live (board_access): no session (303 / 401 / in-band denied), a member's
# admin-only delete (403), another account's card (404 with the bytes of a missing card), a
# changed cookie byte, an expired session (SESSION_TTL_SECONDS=2), sign-out, missing
# configuration (exit 1 listing the settings), and no secret in any response or log.
#
# Per demo (stopwatch: save_lap + laps; board: card_create + cards):
#   the page's CSP and that it has no inline script; a valid call (200); invalid arguments
#   (422 with typed issues); a foreign Origin (403); a stale signature hash (409 stale); an
#   unknown procedure (404); the event stream's headers; exactly one event after a write and
#   none after refused writes; a reconnect with Last-Event-ID replays exactly the missed
#   event. Then the WebSocket transport against `server_check --serve` (heartbeat 1 s):
#   server/scripts/ws_raw.js (hand-built frames on raw sockets: the handshake, its refusals,
#   ping/pong, in-band refusals, every malformed-frame close code, the idle timeout) and
#   server/scripts/ws_live.js (Node's WebSocket: same ids and payloads as SSE, replay, cap,
#   and runtime.js reconnecting, replaying, resyncing after a restart, and falling back to
#   EventSource). Then client/runtime/test/two_tabs.sh (stopwatch) and
#   forms/tests/board_tabs.sh (board), both now on WebSockets, unless SKIP_BROWSER=1. Last,
#   the back office (admin/examples/live.sh, $OUT/backoffice, a free port in 4950..5249).
#
# PORT_SW, PORT_BOARD, PORT_ACCESS (default 4761, 4762, 4767) for curl; PORT_SW_TABS, PORT_BOARD_TABS (4763,
# 4764) for Chromium; PORT_WS_RAW, PORT_WS_LIVE (4765, 4766) for the WebSocket checks.
# CHROME_LIBS: a directory with libnspr4/libnss3 if the host lacks them (default: the copy
# extracted under ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/*/chrome-libs, if there is one).
# Every server and curl started here is stopped by PID. Last line: `live: all passed`.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build}
live=$out/live
rm -rf "$live"; mkdir -p "$live"
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT
fail() { echo "live: FAIL $*" >&2; exit 1; }
ok() { echo "ok   $*"; }

# The board's secrets for this run (never printed; grepped for at the end).
hexof() { od -An -tx1 | tr -d ' \n'; }
board_password=$(head -c 12 /dev/urandom | hexof)
export SESSION_KEY=$(head -c 32 /dev/urandom | hexof)
export DEMO_PASSWORD=$(printf '%s' "$board_password" | hexof)
export BOARD_PASSWORD=$board_password

# sign_in BASE USER FILE: POST /login; prints the Cookie header value ("" if refused).
sign_in() {
    curl -s -D "$3" -o /dev/null -X POST --data-urlencode "user=$2" --data-urlencode "password=$board_password" "$1/login"
    tr -d '\r' < "$3" | sed -n 's/^Set-Cookie: \([^;]*\);.*/\1/p'
}

# token_of BASE COOKIE: the session's CSRF token, from the page's <meta name="cascabel-csrf">
# (what the client runtime sends on every write); "" without a live session.
token_of() {
    curl -s -H "Cookie: $2" "$1/" | grep -o '<meta name="cascabel-csrf" content="[0-9a-f]*">' | sed 's/.*content="//; s/">$//'
}

csp="default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"

# demo NAME BIN PORT ISLAND PROC CHAN GOOD BAD  (GOOD and BAD are JSON argument bodies)
demo() {
    local name=$1 bin=$2 port=$3 island=$4 proc=$5 chan=$6 good=$7 bad=$8
    local base=http://127.0.0.1:$port d=$live/$name
    mkdir -p "$d"
    [ -x "$bin" ] || fail "no binary $bin"
    if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then fail "port $port is in use"; fi
    HOST=127.0.0.1 PORT=$port "$bin" > "$d/server.log" 2>&1 &
    local server=$!
    pids+=("$server")
    for _ in $(seq 1 50); do curl -s -o /dev/null "$base/" && break; sleep 0.1; done
    echo "== $name: pid $server on $base"
    local auth=()
    if [ "$name" = board ]; then
        local cookie
        cookie=$(sign_in "$base" alice "$d/login.h")
        [ -n "$cookie" ] || fail "board: alice cannot sign in"
        auth=(-H "Cookie: $cookie" -H "X-Cascabel-Csrf: $(token_of "$base" "$cookie")")
        ok "board: signed in as alice (303, session cookie)"
    fi

    # The page: CSP, scripts only by src, no inline handlers.
    curl -s "${auth[@]}" -D "$d/page.h" -o "$d/page.html" "$base/"
    local got
    got=$(tr -d '\r' < "$d/page.h" | sed -n 's/^Content-Security-Policy: //Ip')
    [ "$got" = "$csp" ] || fail "$name CSP: $got"
    [ "$(grep -oE '<script[^>]*>[^<]' "$d/page.html" | wc -l)" = 0 ] || fail "$name: an inline script body"
    [ "$(grep -oiE '<[^>]* on[a-z]+=' "$d/page.html" | wc -l)" = 0 ] || fail "$name: an on* attribute"
    [ "$(grep -o '<script' "$d/page.html" | wc -l)" = "$(grep -oE '<script src="/_cascabel/[a-z_/]+\.js" defer></script>' "$d/page.html" | wc -l)" ] || fail "$name: a script without src"
    ok "$name page: CSP '$csp', $(grep -o '<script' "$d/page.html" | wc -l) scripts, all by src, no inline script, no on* attributes"

    # Hashes, from the compiled island the server serves.
    curl -s "${auth[@]}" "$base/_cascabel/islands/$island.js" > "$d/$island.js"
    local sig chash cursor0
    sig=$(grep -o "n: \"$proc\", u: \"/_cascabel/rpc/$proc\", w: 1, s: \"[0-9a-f]*\"" "$d/$island.js" | grep -o '[0-9a-f]\{16\}')
    [ -n "$sig" ] || fail "$name: no hash for $proc in $island.js"
    local listener=$island
    [ "$name" = board ] && listener=card_list && curl -s "$base/_cascabel/islands/card_list.js" > "$d/card_list.js"
    chash=$(grep -o "chans: \[{n: \"$chan\", s: \"[0-9a-f]*\"" "$d/$listener.js" | grep -o '[0-9a-f]\{16\}')
    [ -n "$chash" ] || fail "$name: no hash for channel $chan"
    cursor0=$(grep -o 'name="cascabel-cursor" content="[0-9.]*"' "$d/page.html" | grep -o '[0-9]*\.[0-9]*')
    ok "$name: $proc hash $sig, channel $chan hash $chash, page cursor $cursor0"

    call() {   # BODY [HASH] [NAME] [extra curl args...]
        local body=$1 h=${2:-$sig} p=${3:-$proc}; shift 3 || shift $#
        curl -s "${auth[@]}" -D "$d/call.h" -o "$d/body" -w '%{http_code}' -X POST -H 'Content-Type: application/json' \
            -H "X-Cascabel-Sig: $h" "$@" --data-binary "$body" "$base/_cascabel/rpc/$p"
    }

    # The stream, from the page's cursor: it must carry exactly one event (the valid write).
    curl -sN -i "${auth[@]}" "$base/_cascabel/events?ch=$chan.$chash&since=$cursor0" > "$d/stream.txt" &
    local sc=$!
    pids+=("$sc")
    sleep 0.4
    local code
    code=$(call "$good")
    [ "$code" = 200 ] && grep -q '^{"ok":{' "$d/body" || fail "$name valid call: $code $(cat "$d/body")"
    tr -d '\r' < "$d/call.h" | grep -qi '^Cache-Control: no-store$' || fail "$name: call reply not no-store"
    ok "$name valid $proc: 200 $(cat "$d/body")"
    code=$(call "$bad")
    [ "$code" = 422 ] && grep -q '^{"err":"invalid","issues":\[\[' "$d/body" || fail "$name invalid args: $code $(cat "$d/body")"
    ok "$name invalid args: 422 $(head -c 160 "$d/body")"
    code=$(call '{"nope":1}')
    [ "$code" = 422 ] || fail "$name wrong keys: $code"
    ok "$name unknown/missing keys: 422 $(head -c 120 "$d/body")"
    code=$(call "$good" "$sig" "$proc" -H 'Origin: http://evil.example')
    [ "$code" = 403 ] && [ "$(cat "$d/body")" = '{"err":"forbidden"}' ] || fail "$name foreign origin: $code $(cat "$d/body")"
    ok "$name foreign Origin: 403 $(cat "$d/body")"
    code=$(call "$good" 0000000000000000)
    [ "$code" = 409 ] && [ "$(cat "$d/body")" = '{"err":"stale"}' ] || fail "$name stale hash: $code $(cat "$d/body")"
    ok "$name stale signature hash: 409 $(cat "$d/body")"
    code=$(call "$good" "$sig" no_such_proc)
    [ "$code" = 404 ] || fail "$name unknown procedure: $code $(cat "$d/body")"
    ok "$name unknown procedure: 404 $(cat "$d/body")"
    sleep 0.8
    kill "$sc" 2>/dev/null || true; wait "$sc" 2>/dev/null || true
    tr -d '\r' < "$d/stream.txt" > "$d/stream.lf"
    grep -q '^HTTP/1.1 200 OK$' "$d/stream.lf" || fail "$name stream: no 200"
    grep -q '^Content-Type: text/event-stream$' "$d/stream.lf" || fail "$name stream: type"
    grep -q '^Cache-Control: no-store$' "$d/stream.lf" || fail "$name stream: no-store"
    grep -qi '^Content-Length' "$d/stream.lf" && fail "$name stream: has a Content-Length"
    local events
    events=$(grep -c "^event: c-$chan$" "$d/stream.lf" || true)
    [ "$events" = 1 ] || { cat "$d/stream.lf" >&2; fail "$name stream: $events c-$chan events, expected exactly 1"; }
    grep -q '^event: resync$' "$d/stream.lf" && fail "$name stream: an unexpected resync"
    local id1 data1
    id1=$(grep -B1 "^event: c-$chan$" "$d/stream.lf" | sed -n 's/^id: //p')
    data1=$(grep -A1 "^event: c-$chan$" "$d/stream.lf" | sed -n 's/^data: //p')
    ok "$name stream: 200 text/event-stream no-store, no Content-Length; one event (id $id1, $data1) after the write, none after the 5 refused calls"

    # Reconnect with Last-Event-ID = the page's cursor: the missed event, replayed exactly.
    curl -sN "${auth[@]}" -H "Last-Event-ID: $cursor0" "$base/_cascabel/events?ch=$chan.$chash" > "$d/replay.txt" &
    sc=$!; pids+=("$sc")
    sleep 0.8
    kill "$sc" 2>/dev/null || true; wait "$sc" 2>/dev/null || true
    got=$(tr -d '\r' < "$d/replay.txt")
    local want
    want=$(printf 'retry: 2000\n\nid: %s\nevent: c-%s\ndata: %s\n' "$id1" "$chan" "$data1")
    [ "${got:0:${#want}}" = "$want" ] || { printf '%s\n----\n%s\n' "$got" "$want" >&2; fail "$name replay"; }
    ok "$name reconnect with Last-Event-ID $cursor0: replayed id $id1 exactly, no resync"
    # ... and with the newest id: nothing to replay.
    curl -sN "${auth[@]}" -H "Last-Event-ID: $id1" "$base/_cascabel/events?ch=$chan.$chash" > "$d/replay2.txt" &
    sc=$!; pids+=("$sc")
    sleep 0.8
    kill "$sc" 2>/dev/null || true; wait "$sc" 2>/dev/null || true
    [ "$(tr -d '\r' < "$d/replay2.txt")" = "$(printf 'retry: 2000\n')" ] || { cat "$d/replay2.txt" >&2; fail "$name replay from newest"; }
    ok "$name reconnect with Last-Event-ID $id1: nothing replayed"
    # A stale channel hash is refused in band.
    got=$(curl -sN "${auth[@]}" --max-time 3 "$base/_cascabel/events?ch=$chan.0000000000000000" | tr -d '\r')
    [ "$got" = "$(printf 'retry: 2000\n\nevent: stale\ndata: 1')" ] || fail "$name stale channel: $got"
    ok "$name stale channel hash: in-band stale, stream closed by the server"

    kill "$server"; wait "$server" 2>/dev/null || true
    ok "$name: server stopped by pid $server"
}

demo stopwatch "$out/stopwatch" "${PORT_SW:-4761}" stopwatch save_lap laps \
    '{"elapsed_ms":61000}' '{"elapsed_ms":-5}'
demo board "$out/board" "${PORT_BOARD:-4762}" card_form card_create cards \
    '{"title":"Live card","body":"","lane":"doing","priority":"2","urgent":false,"start_day":"1","due_day":"3"}' \
    '{"title":"","body":"","lane":"later","priority":"9","urgent":false,"start_day":"5","due_day":"1"}'

board_access() {
    local port=$1 base=http://127.0.0.1:$1 d=$live/board-access
    mkdir -p "$d"
    if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then fail "port $port is in use"; fi
    # Missing configuration: refused before binding, every problem listed by name.
    set +e; env -u SESSION_KEY -u DEMO_PASSWORD HOST=127.0.0.1 PORT=$port "$out/board" > "$d/noconfig.log" 2>&1; local code=$?; set -e
    [ "$code" = 1 ] && grep -q '^  SESSION_KEY: required secret is not set$' "$d/noconfig.log" && grep -q '^  DEMO_PASSWORD: required secret is not set$' "$d/noconfig.log" ||
        { cat "$d/noconfig.log" >&2; fail "board without secrets: exit $code"; }
    ok "board without SESSION_KEY and DEMO_PASSWORD: exit 1, '$(head -1 "$d/noconfig.log")' + $(grep -c '^  ' "$d/noconfig.log") lines"
    HOST=127.0.0.1 PORT=$port SESSION_TTL_SECONDS=4 "$out/board" > "$d/server.log" 2>&1 &
    local server=$!
    pids+=("$server")
    for _ in $(seq 1 100); do curl -s -o /dev/null "$base/login" && break; sleep 0.1; done
    echo "== board access control: pid $server on $base (sessions last 4 s)"
    local h body status
    # No session.
    status=$(curl -s -D "$d/anon.h" -o /dev/null -w '%{http_code}' "$base/")
    [ "$status" = 303 ] && tr -d '\r' < "$d/anon.h" | grep -q '^Location: /login$' || fail "anonymous GET /: $status"
    ok "no session: GET / is 303 to /login"
    curl -s "$base/_cascabel/islands/card_form.js" > "$d/card_form.js"
    local create_sig delete_sig move_sig chash
    create_sig=$(grep -o 'u: "/_cascabel/rpc/card_create", w: 1, s: "[0-9a-f]*"' "$d/card_form.js" | grep -o '[0-9a-f]\{16\}')
    curl -s "$base/_cascabel/islands/card_actions.js" > "$d/card_actions.js"
    delete_sig=$(grep -o 'u: "/_cascabel/rpc/card_delete", w: 1, s: "[0-9a-f]*"' "$d/card_actions.js" | grep -o '[0-9a-f]\{16\}')
    move_sig=$(grep -o 'u: "/_cascabel/rpc/card_move", w: 1, s: "[0-9a-f]*"' "$d/card_actions.js" | grep -o '[0-9a-f]\{16\}')
    curl -s "$base/_cascabel/islands/card_list.js" > "$d/card_list.js"
    chash=$(grep -o 'chans: \[{n: "cards", s: "[0-9a-f]*"' "$d/card_list.js" | grep -o '[0-9a-f]\{16\}')
    [ -n "$create_sig" ] && [ -n "$delete_sig" ] && [ -n "$move_sig" ] && [ -n "$chash" ] || fail "access: hashes"
    rpc() {   # NAME HASH BODY [COOKIE]
        local extra=()
        [ -n "${4:-}" ] && extra=(-H "Cookie: $4" -H "X-Cascabel-Csrf: $(token_of "$base" "$4")")
        curl -s "${extra[@]}" -o "$d/body" -w '%{http_code}' -X POST -H 'Content-Type: application/json' -H "X-Cascabel-Sig: $2" \
            --data-binary "$3" "$base/_cascabel/rpc/$1"
    }
    status=$(rpc card_create "$create_sig" '{"title":"Anon","body":"","lane":"todo","priority":"1","urgent":false,"start_day":"","due_day":""}')
    [ "$status" = 401 ] && [ "$(cat "$d/body")" = '{"err":"unauthenticated"}' ] || fail "anonymous card_create: $status $(cat "$d/body")"
    ok "no session: card_create 401 $(cat "$d/body")"
    body=$(curl -sN --max-time 2 "$base/_cascabel/events?ch=cards.$chash" | tr -d '\r' || true)
    [ "$body" = "$(printf 'retry: 2000\n\nevent: denied\ndata: 1')" ] || fail "anonymous stream: $body"
    ok "no session: the event stream is refused in band (denied)"
    # Sign-ins: a wrong password, then alice (admin, account 1), bob (member, 1), carol (member, 2).
    status=$(curl -s -D "$d/wrong.h" -o /dev/null -w '%{http_code}' -X POST --data-urlencode "user=alice" --data-urlencode "password=not-it" "$base/login")
    [ "$status" = 303 ] && tr -d '\r' < "$d/wrong.h" | grep -q '^Location: /login?failed=1$' && ! grep -qi '^Set-Cookie' "$d/wrong.h" || fail "wrong password: $status"
    ok "wrong password: 303 back to the form, no cookie"
    local alice bob carol
    alice=$(sign_in "$base" alice "$d/alice.h"); bob=$(sign_in "$base" bob "$d/bob.h"); carol=$(sign_in "$base" carol "$d/carol.h")
    [ -n "$alice" ] && [ -n "$bob" ] && [ -n "$carol" ] || fail "sign-ins"
    h=$(tr -d '\r' < "$d/alice.h" | sed -n 's/^Set-Cookie: //p' | sed 's/=[0-9a-f]*;/=…;/')
    [ "$h" = "__Host-cascabel=…; Path=/; Max-Age=4; HttpOnly; Secure; SameSite=Lax" ] || fail "cookie flags: $h"
    ok "sign-in cookie: $h"
    status=$(rpc card_create "$create_sig" '{"title":"Alice live","body":"","lane":"todo","priority":"1","urgent":false,"start_day":"","due_day":""}' "$alice")
    [ "$status" = 200 ] || fail "alice card_create: $status $(cat "$d/body")"
    local id
    id=$(grep -o '"id":[0-9]*' "$d/body" | grep -o '[0-9]*')
    ok "alice creates card $id: 200"
    status=$(rpc card_delete "$delete_sig" "{\"id\":$id}" "$bob")
    [ "$status" = 403 ] && [ "$(cat "$d/body")" = '{"err":"forbidden"}' ] || fail "bob deletes: $status $(cat "$d/body")"
    ok "wrong role: bob (member) deleting card $id: 403 $(cat "$d/body")"
    status=$(rpc card_delete "$delete_sig" '{"id":999999}' "$carol"); cp "$d/body" "$d/missing"
    [ "$status" = 404 ] || fail "carol deletes a missing card: $status"
    status=$(rpc card_move "$move_sig" "{\"id\":$id,\"lane\":\"done\"}" "$carol")
    [ "$status" = 404 ] && cmp -s "$d/body" "$d/missing" || fail "carol moves account 1's card: $status $(cat "$d/body")"
    status=$(rpc card_delete "$delete_sig" "{\"id\":$id}" "$carol")
    [ "$status" = 404 ] && cmp -s "$d/body" "$d/missing" || fail "carol deletes account 1's card: $status $(cat "$d/body")"
    curl -s -H "Cookie: $carol" "$base/cards" > "$d/carol-cards.html"
    grep -q 'Alice live' "$d/carol-cards.html" && fail "carol's board shows account 1's card"
    ok "other account: carol's move and delete of card $id are 404 $(cat "$d/body"), byte for byte a missing card's; her board does not show it"
    # A changed cookie byte.
    local tampered
    tampered=$(printf '%s' "$alice" | sed 's/.$/\n/' | tr -d '\n'; [ "${alice: -1}" = 0 ] && printf 1 || printf 0)
    status=$(curl -s -o /dev/null -w '%{http_code}' -H "Cookie: $tampered" "$base/")
    [ "$status" = 303 ] || fail "tampered cookie: $status"
    status=$(rpc card_create "$create_sig" '{"title":"Tampered","body":"","lane":"todo","priority":"1","urgent":false,"start_day":"","due_day":""}' "$tampered")
    [ "$status" = 401 ] || fail "tampered cookie rpc: $status"
    ok "changed last cookie byte: page 303, procedure 401"
    # Sign-out revokes.
    curl -s -o /dev/null -X POST -H "Cookie: $bob" -H "X-Cascabel-Csrf: $(token_of "$base" "$bob")" "$base/logout"
    status=$(curl -s -o /dev/null -w '%{http_code}' -H "Cookie: $bob" "$base/")
    [ "$status" = 303 ] || fail "bob after sign-out: $status"
    ok "sign-out: bob's old cookie is refused (303)"
    # Expiry.
    status=$(curl -s -o /dev/null -w '%{http_code}' -H "Cookie: $alice" "$base/")
    [ "$status" = 200 ] || fail "alice before expiry: $status"
    sleep 5
    status=$(curl -s -o /dev/null -w '%{http_code}' -H "Cookie: $alice" "$base/")
    [ "$status" = 303 ] || fail "alice after expiry: $status"
    status=$(rpc card_delete "$delete_sig" "{\"id\":$id}" "$alice")
    [ "$status" = 401 ] || fail "alice rpc after expiry: $status"
    ok "expired session: 200 before, 303 (page) and 401 (procedure) after 5 s"
    kill "$server"; wait "$server" 2>/dev/null || true
    ok "board access: server stopped by pid $server"
}
board_access "${PORT_ACCESS:-4767}"

echo "== WebSocket transport: raw frames (server_check --serve, heartbeat 1 s)"
node=${NODE:-$(command -v node || true)}
[ -x "$out/server_check" ] || fail "no binary $out/server_check"
port=${PORT_WS_RAW:-4765}
if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then fail "port $port is in use"; fi
"$out/server_check" --serve "$port" 1000 2> "$live/ws_raw.server.log" &
server=$!; pids+=("$server")
for _ in $(seq 1 50); do curl -s -o /dev/null "http://127.0.0.1:$port/" && break; sleep 0.1; done
"$node" "$here/server/scripts/ws_raw.js" "$port" | tee "$live/ws_raw.log" | grep -v '^ok ' || true
grep -q '^ws_raw: [0-9]* checks, 0 failed$' "$live/ws_raw.log" || fail "ws_raw.js (see $live/ws_raw.log)"
kill "$server"; wait "$server" 2>/dev/null || true
ok "$(tail -1 "$live/ws_raw.log"); server stopped by pid $server"
echo "== WebSocket transport: protocol, replay, cap, runtime reconnect and fallback"
port=${PORT_WS_LIVE:-4766}
if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then fail "port $port is in use"; fi
"$node" "$here/server/scripts/ws_live.js" "$out/server_check" "$port" "$here/client/runtime/src/runtime.js" \
    "$here/client/runtime/test/es_shim.js" | tee "$live/ws_live.log" | grep -v '^ok ' || true
grep -q '^ws_live: [0-9]* checks, 0 failed$' "$live/ws_live.log" || fail "ws_live.js (see $live/ws_live.log)"
ok "$(tail -1 "$live/ws_live.log")"

if [ -z "${CHROME_LIBS:-}" ] && ! ldconfig -p 2>/dev/null | grep -q libnss3; then
    CHROME_LIBS=$(ls -d ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/*/chrome-libs/root/usr/lib/x86_64-linux-gnu 2>/dev/null | head -1 || true)
    [ -n "$CHROME_LIBS" ] && export CHROME_LIBS && echo "CHROME_LIBS=$CHROME_LIBS"
fi
if [ "${SKIP_BROWSER:-0}" = 1 ]; then
    echo "SKIPPED (SKIP_BROWSER=1): the two-tab Chromium tests were not run"
else
    echo "== two tabs, headless Chromium: stopwatch"
    MODE=rattle PORT=${PORT_SW_TABS:-4763} BIN="$out/stopwatch" OUT="$live/stopwatch-tabs" "$here/client/runtime/test/two_tabs.sh"
    echo "== two tabs, headless Chromium: board"
    PORT=${PORT_BOARD_TABS:-4764} BIN="$out/board" OUT="$live/board-tabs" "$here/forms/tests/board_tabs.sh"
fi
echo "== the back office (admin/examples/live.sh: curl over a real socket, port 4950..5249)"
[ -x "$out/backoffice" ] || fail "no $out/backoffice (run ./build.sh first)"
OUT="$out" "$here/admin/examples/live.sh" > "$live/admin-live.log" 2>&1 || { cat "$live/admin-live.log" >&2; fail "admin/examples/live.sh"; }
grep -q 'live: [0-9]* checks, 0 failed' "$live/admin-live.log" || { cat "$live/admin-live.log" >&2; fail "admin/examples/live.sh: no clean result line"; }
ok "back office: $(tail -1 "$live/admin-live.log")"
# No secret in any response, header, page, server log or browser profile file of this run.
leaks=$(grep -rlaF -e "$SESSION_KEY" -e "$DEMO_PASSWORD" -e "$board_password" "$live" 2>/dev/null || true)
[ -z "$leaks" ] || fail "a secret appears in: $leaks"
ok "no secret (SESSION_KEY, DEMO_PASSWORD, the password) in any of $(find "$live" -type f | wc -l) saved responses, headers and logs"

echo "live: all passed"
