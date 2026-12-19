#!/usr/bin/env bash
# Live test of procedures and the event stream against the Rattle-built
# `server_check --serve` (DESIGN-SERVER-CALLS.md §11 "Server"): curl on a real
# socket (curl -N on /_cascabel/events), then Node's sse_client.js. The server is
# stopped by its PID; so is every curl started here.
#
#   BIN=/path/to/server_check OUT=/scratch/dir [PORT=4711] ./live-with-rattle.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=${BIN:?set BIN to the Rattle-built server_check}
out=${OUT:?set OUT to a scratch directory}
port=${PORT:-4711}
node=${NODE:-$(command -v node || true)}
base=http://127.0.0.1:$port
live=$out/live
rm -rf "$live"; mkdir -p "$live"
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT
fail() { echo "live: FAIL $*" >&2; exit 1; }

"$bin" --serve "$port" 1000 2> "$live/server.log" &
server=$!
pids+=("$server")
for _ in $(seq 1 50); do curl -s -o /dev/null "$base/" && break; sleep 0.1; done
epoch=$(curl -s "$base/" | grep -o 'cursor [0-9]*\.[0-9]*' | cut -d' ' -f2 | cut -d. -f1)
[ -n "$epoch" ] || fail "no cursor on the page"
echo "live: server pid $server on $base, epoch $epoch"
key=laps.975604f5868c7ef3
sig=7144cc62abb20877
lap() { curl -s -o "$live/body" -w '%{http_code}' -X POST -H 'Content-Type: application/json' -H "X-Cascabel-Sig: ${2:-$sig}" --data-binary "$1" "$base/_cascabel/rpc/save_lap"; }

# 1. A listener with no cursor, three laps, two heartbeats.
curl -sN -i "$base/_cascabel/events?ch=$key" > "$live/a.txt" &
pids+=($!); a=$!
sleep 0.3
for n in 1 2 3; do
    code=$(lap "{\"elapsed_ms\":$((n * 1000))}")
    [ "$code" = 200 ] && [ "$(cat "$live/body")" = "{\"ok\":{\"count\":$n}}" ] || fail "lap $n: $code $(cat "$live/body")"
done
sleep 2.3
kill "$a" 2>/dev/null || true
tr -d '\r' < "$live/a.txt" > "$live/a.lf"
grep -q '^HTTP/1.1 200 OK$' "$live/a.lf" || fail "no 200"
grep -q '^Content-Type: text/event-stream$' "$live/a.lf" || fail "no event-stream type"
grep -q '^Cache-Control: no-store$' "$live/a.lf" || fail "no no-store"
grep -qi '^content-length' "$live/a.lf" && fail "stream has a Content-Length"
body=$(sed '1,/^$/d' "$live/a.lf")
want=$(printf 'retry: 2000\n\nid: %s.0\nevent: resync\ndata: 1\n\nid: %s.1\nevent: c-laps\ndata: {"count":1}\n\nid: %s.2\nevent: c-laps\ndata: {"count":2}\n\nid: %s.3\nevent: c-laps\ndata: {"count":3}\n\nid: %s.3\nevent: hb\ndata: 1' "$epoch" "$epoch" "$epoch" "$epoch" "$epoch")
[ "${body:0:${#want}}" = "$want" ] || { printf '%s\n----\n%s\n' "$body" "$want" >&2; fail "stream body"; }
hbs=$(grep -c '^event: hb$' "$live/a.lf")
[ "$hbs" -ge 2 ] || fail "expected 2 heartbeats, got $hbs"
echo "live: curl -N got retry, resync $epoch.0, c-laps $epoch.1..3 with counts 1..3, $hbs heartbeats at $epoch.3"

# 2. Reconnect with Last-Event-ID: exactly the missed events, then a heartbeat.
curl -sN -H "Last-Event-ID: $epoch.1" "$base/_cascabel/events?ch=$key&since=$epoch.0" > "$live/b.txt" &
pids+=($!); b=$!
sleep 1.4
kill "$b" 2>/dev/null || true
want=$(printf 'retry: 2000\n\nid: %s.2\nevent: c-laps\ndata: {"count":2}\n\nid: %s.3\nevent: c-laps\ndata: {"count":3}\n\nid: %s.3\nevent: hb\ndata: 1' "$epoch" "$epoch" "$epoch")
got=$(cat "$live/b.txt")
[ "${got:0:${#want}}" = "$want" ] || { printf '%s\n----\n%s\n' "$got" "$want" >&2; fail "replay"; }
echo "live: Last-Event-ID $epoch.1 replayed $epoch.2 and $epoch.3, then hb"

# 3. In-band refusals close the stream by themselves.
got=$(curl -sN --max-time 3 "$base/_cascabel/events?ch=laps.0000000000000000")
[ "$got" = "$(printf 'retry: 2000\n\nevent: stale\ndata: 1')" ] || fail "stale: $got"
# secret's hash: FNV-1a of "chan 1 secret\ne n int 0 10\n" (computed with Python).
got=$(curl -sN --max-time 3 "$base/_cascabel/events?ch=$key&ch=secret.11f14bc7c99ad85d")
[ "$got" = "$(printf 'retry: 2000\n\nevent: denied\ndata: 1')" ] || fail "denied: $got"
code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 -H 'Origin: http://evil.example' "$base/_cascabel/events?ch=$key")
[ "$code" = 403 ] || fail "cross-origin stream: $code"
echo "live: stale and denied (in-band, closed by the server), cross-origin stream 403"

# 4. Procedure refusals over the socket.
[ "$(lap '{"elapsed_ms":5}' 0000000000000000)" = 409 ] && [ "$(cat "$live/body")" = '{"err":"stale"}' ] || fail "409 stale"
[ "$(lap '{"elapsed_ms":-1}')" = 422 ] || fail "422"
[ "$(lap '{"elapsed_ms":7}')" = 403 ] && [ "$(cat "$live/body")" = '{"err":"forbidden"}' ] || fail "handler 403"
[ "$(lap '{"elapsed_ms":10}')" = 500 ] && [ "$(cat "$live/body")" = '{"err":"internal"}' ] || fail "500"
code=$(curl -s -o "$live/body" -w '%{http_code}' -X POST -H 'Content-Type: text/plain' -H "X-Cascabel-Sig: $sig" --data-binary '{}' "$base/_cascabel/rpc/save_lap")
[ "$code" = 415 ] && [ "$(cat "$live/body")" = '{"err":"bad_request"}' ] || fail "415"
code=$(curl -s -o "$live/body" -w '%{http_code}' -X POST -H 'Content-Type: application/json' -H "X-Cascabel-Sig: $sig" -H 'Origin: http://evil.example' --data-binary '{"elapsed_ms":1}' "$base/_cascabel/rpc/save_lap")
[ "$code" = 403 ] && [ "$(cat "$live/body")" = '{"err":"forbidden"}' ] || fail "cross-origin call"
grep -q 'procedure error: secret detail' "$live/server.log" || fail "Internal message not logged"
echo "live: 409 stale, 422, 403 (handler and origin), 500 internal (message logged only), 415"

# 5. Capacity (the demo caps at 4 streams): four hold, the fifth gets 503; after the
#    four are killed, a heartbeat write fails and frees the slots.
#    A killed client is noticed at the second heartbeat write after it died (the first
#    write after a close still lands in the kernel buffer), so first let the streams of
#    steps 1-2 lapse.
sleep 2.5
holders=()
for i in 1 2 3 4; do curl -sN "$base/_cascabel/events?ch=$key" > /dev/null & pids+=($!); holders+=($!); done
sleep 0.4
code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "$base/_cascabel/events?ch=$key" || true)
[ "$code" = 503 ] || fail "fifth stream: $code"
for p in "${holders[@]}"; do kill "$p" 2>/dev/null || true; done
sleep 2.5
code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 1 "$base/_cascabel/events?ch=$key" || true)
[ "$code" = 200 ] || fail "after the holders died: $code"
echo "live: 4 streams held, 5th 503; dead clients freed within two heartbeats"

# 6. Node: fetch streaming as an EventSource stand-in, plus calls like runtime.js.
if [ -x "$node" ]; then
    sleep 1.5
    "$node" "$here/sse_client.js" "$base"
    # The client runtime's own call and push code (another lane's runtime.js and
    # es_shim.js), when present, against this server.
    rt=$here/../../client/runtime/src/runtime.js
    shim=$here/../../client/runtime/test/es_shim.js
    if [ -f "$rt" ] && [ -f "$shim" ] && grep -q '_push' "$rt"; then
        "$node" "$here/runtime_against_server.js" "$rt" "$shim" "$base"
    else
        echo "live: client/runtime runtime.js/es_shim.js with _call/_push not present: runtime_against_server.js not run"
    fi
else
    echo "live: Node not found, sse_client.js not run"
fi

threads=$(ls /proc/"$server"/task | wc -l)
kill "$server"
wait "$server" 2>/dev/null || true
echo "live: server stopped by pid ($threads threads at the end)"
echo "live: all passed"
