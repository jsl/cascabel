#!/usr/bin/env bash
# Builds hello_tls, tls_self_check and tls_client (tls/scripts/build.sh), makes a throwaway PKI
# (make-certs.sh), runs the in-memory self-check, then serves hello_tls on 127.0.0.1:PORT and
# checks it from outside: curl with and without the CA, openssl s_client (TLS 1.3 and 1.2), a
# TLS 1.1-only client, plain-text garbage, an idle connection before and after the handshake,
# a 4 MiB body, concurrent clients, a POST, and the cascabel_tls client with a wrong name and
# an untrusted root. Stops every process it started, by PID. Exit 0 only if all pass.
#
# Usage: tls/scripts/test-hello-tls.sh [PORT]     (default 4711; 4701-4704 are taken here)
# Env:   OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/tls/build), SKIP_BUILD=1 to reuse binaries.
# Exit 3 if cargo, curl or openssl is missing (skipped).
set -uo pipefail
tls=$(cd "$(dirname "$0")/.." && pwd)
port=${1:-4711}
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/tls/build}
mkdir -p "$OUT/tls"
for tool in curl openssl python3; do
    command -v $tool >/dev/null || { echo "tls test: no $tool; skipped"; exit 3; }
done
if [ "${SKIP_BUILD:-0}" != 1 ]; then
    "$tls/scripts/build.sh" hello_tls tls_self_check tls_client >"$OUT/tls-build.log" 2>&1
    status=$?
    [ $status = 3 ] && { echo "tls test: build skipped (no cargo or crates)"; exit 3; }
    [ $status = 0 ] || { tail -30 "$OUT/tls-build.log"; echo "tls test: build failed"; exit 1; }
fi
. "$tls/scripts/own-folder.sh"
new_folder "$OUT/tls/test-certs.XXXXXX" || exit 1; pki=$folder; trap 'drop_folder "$folder_fd" "$pki"' EXIT
"$tls/scripts/make-certs.sh" "$pki" >/dev/null || { echo "tls test: make-certs.sh failed"; exit 1; }

failed=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; failed=1; }
check() { # NAME CONDITION-EXIT-STATUS DETAIL
    if [ "$2" = 0 ]; then ok "$1"; else bad "$1: $3"; fi
}

echo "== in-memory self-check"
"$OUT/tls_self_check" "$pki/chain.pem" "$pki/key.pem" "$pki/ca.pem" "$pki/other-ca.pem" | tail -1 | grep -q "all passed"
check "tls_self_check" $? "see tls_self_check output"

if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then echo "port $port is in use"; exit 2; fi
log=$OUT/tls/server.log
TLS_HANDSHAKE_MS=2000 TLS_IO_MS=30000 PORT=$port HOST=127.0.0.1 "$OUT/hello_tls" "$pki/chain.pem" "$pki/key.pem" >"$log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true; drop_folder "$folder_fd" "$pki"' EXIT
for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break; sleep 0.1; done
base=https://localhost:$port
resolve=(--resolve "localhost:$port:127.0.0.1")
echo "== live server pid $pid on $base"

out=$(curl -sS -v --cacert "$pki/ca.pem" "${resolve[@]}" "$base/" 2>&1)
echo "$out" | grep -q "Notes over TLS" && echo "$out" | grep -q "SSL connection using TLSv1.3"
check "curl --cacert: page over TLS 1.3" $? "$(echo "$out" | grep -E 'SSL|HTTP/' | head -3)"

curl -sS --cacert "$pki/ca.pem" "${resolve[@]}" "$base/" -o /dev/null 2>/dev/null
plain=$?
curl -sS "${resolve[@]}" "$base/" -o /dev/null 2>"$OUT/tls/nocacert.err"
code=$?
[ $plain = 0 ] && [ $code = 60 ]
check "curl without the CA is refused (exit 60)" $? "exit $code: $(cat "$OUT/tls/nocacert.err")"

curl -sS --cacert "$pki/ca.pem" "https://127.0.0.1:$port/hello/tls" 2>/dev/null | grep -q "Hello, tls!"
check "curl by IP address (SAN IP)" $? ""

out=$(echo | timeout 10 openssl s_client -connect "127.0.0.1:$port" -servername localhost -CAfile "$pki/ca.pem" 2>&1)
echo "$out" | grep -q "Verify return code: 0 (ok)" && echo "$out" | grep -q "TLSv1.3"
check "openssl s_client: verified, TLS 1.3" $? "$(echo "$out" | grep -E 'Verify|Protocol|New,' | head -3)"

out=$(echo | timeout 10 openssl s_client -tls1_2 -connect "127.0.0.1:$port" -servername localhost -CAfile "$pki/ca.pem" 2>&1)
echo "$out" | grep -q "Verify return code: 0 (ok)" && echo "$out" | grep -qE "TLSv1.2"
check "openssl s_client -tls1_2: TLS 1.2 also served" $? "$(echo "$out" | grep -E 'Verify|Protocol|New,' | head -3)"

before=$(grep -c "tls handshake failed: tls error 11" "$log")
out=$(echo | timeout 10 openssl s_client -tls1_1 -cipher 'DEFAULT:@SECLEVEL=0' -connect "127.0.0.1:$port" -servername localhost 2>&1)
sleep 0.3
after=$(grep -c "tls handshake failed: tls error 11" "$log")
# s_client prints "Verify return code: 0" even when the handshake fails, so look for the alert.
echo "$out" | grep -q "alert handshake failure" && [ "$after" -gt "$before" ]
check "a TLS 1.1-only client is refused (server: INCOMPATIBLE)" $? "$(echo "$out" | grep -iE 'alert|error' | head -2) / log: $(tail -2 "$log")"
curl -s --tlsv1.1 --tls-max 1.1 --cacert "$pki/ca.pem" "${resolve[@]}" "$base/" -o /dev/null 2>/dev/null
code=$?
[ $code != 0 ]
check "curl --tls-max 1.1 is refused (exit $code)" $? ""

# Plain-text garbage, in one write (cat; printf of bash 5.3 writes line by line, and the server may close after the
# first line): the server answers with an alert at most, closes, and keeps serving.
start=$(date +%s%N)
reply=$(timeout 5 bash -c "exec 3<>/dev/tcp/127.0.0.1/$port; cat <<<\$'GET / HTTP/1.1\r\nHost: x\r\n\r' >&3; od -An -tx1 -N 16 <&3" 2>/dev/null)
status=$?
ms=$(( ($(date +%s%N) - start) / 1000000 ))
[ $status = 0 ] && ! echo "$reply" | grep -q "48 54 54 50"
check "garbage: closed in ${ms} ms with no HTTP answer (got: ${reply:-nothing})" $? "status $status"
curl -sS --cacert "$pki/ca.pem" "${resolve[@]}" "$base/" | grep -q "Notes over TLS"
check "still serving after garbage" $? ""

# Idle before the handshake: dropped after TLS_HANDSHAKE_MS (2 s here).
start=$(date +%s%N)
timeout 15 bash -c "exec 3<>/dev/tcp/127.0.0.1/$port; cat <&3 >/dev/null" 2>/dev/null
status=$?
ms=$(( ($(date +%s%N) - start) / 1000000 ))
[ $status = 0 ] && [ $ms -ge 1800 ] && [ $ms -le 5000 ]
check "idle before the handshake: closed after ${ms} ms (limit 2000)" $? "status $status"
grep -q "tls error 42" "$log"
check "server logged HANDSHAKE_TIMEOUT" $? "$(tail -2 "$log")"

# Idle after the handshake, part way through a request: the server's 10 s read limit.
# The time is taken when the first line arrives (the client side stays open for 20 s).
start=$(date +%s%N)
out=$( (printf 'GET / HTTP/1.1\r\nHost: localhost\r\n'; sleep 20) | timeout 25 openssl s_client -quiet -connect "127.0.0.1:$port" \
    -servername localhost -CAfile "$pki/ca.pem" 2>/dev/null | { read -r line; echo "$(date +%s%N) $line"; cat >/dev/null; })
ms=$(( (${out%% *} - start) / 1000000 ))
out=${out#* }
echo "$out" | grep -q "408" && [ $ms -ge 9000 ] && [ $ms -le 15000 ]
check "slow request after the handshake: 408 after ${ms} ms (limit 10000)" $? "got [$out]"

# A multi-megabyte body, byte for byte.
expected=$(python3 -c '
import hashlib
n = 4 * 1024 * 1024 + 7
print(hashlib.sha256(bytes(((i * 31 + i // 4096) % 251) for i in range(n))).hexdigest())')
got=$(curl -sS --cacert "$pki/ca.pem" "${resolve[@]}" "$base/big" | sha256sum | cut -d' ' -f1)
[ "$got" = "$expected" ]
check "4 MiB body intact (sha256)" $? "got $got want $expected"

# Concurrent clients.
pids=()
for i in $(seq 40); do
    curl -sS --cacert "$pki/ca.pem" "${resolve[@]}" "$base/hello/c$i" -o "$pki/c$i.out" 2>/dev/null &
    pids+=($!)
done
all=0
for i in $(seq 40); do
    wait "${pids[$((i - 1))]}" || all=1
    grep -q "Hello, c$i!" "$pki/c$i.out" || all=1
done
check "40 concurrent clients" $all ""
pids=()
for i in $(seq 8); do
    curl -sS --cacert "$pki/ca.pem" "${resolve[@]}" "$base/big" 2>/dev/null | sha256sum | cut -d' ' -f1 >"$pki/b$i.sum" &
    pids+=($!)
done
all=0
for i in $(seq 8); do wait "${pids[$((i - 1))]}"; [ "$(cat "$pki/b$i.sum")" = "$expected" ] || all=1; done
check "8 concurrent 4 MiB bodies intact" $all ""

# A POST, through the same origin rules as plain HTTP.
code=$(curl -sS --cacert "$pki/ca.pem" "${resolve[@]}" -o /dev/null -w '%{http_code}' -X POST \
    -H 'Content-Type: application/x-www-form-urlencoded' -H "Origin: $base" --data '' "$base/notes")
json=$(curl -sS --cacert "$pki/ca.pem" "${resolve[@]}" "$base/api/notes")
[ "$code" = 303 ] && echo "$json" | grep -q '"note 1"'
check "POST /notes: 303, then the note is listed" $? "code $code json $json"

# After its reply the server reads on, so a client that still sends gets the reply whole.
python3 -B "$tls/../server/scripts/close_after_reply.py" --tls "$port" "$pki/ca.pem"
check "close after reply" $? "see above"

# The cascabel_tls client.
out=$("$OUT/tls_client" "$pki/ca.pem" 127.0.0.1 "$port" localhost /hello/client)
echo "$out" | grep -q "version 0x0304 status 200"
check "cascabel_tls client: verified, TLS 1.3, 200 ($out)" $? ""
out=$("$OUT/tls_client" "$pki/ca.pem" 127.0.0.1 "$port" localhost /big)
[ "$out" = "version 0x0304 status 200 bytes 4194311" ]
check "cascabel_tls client: 4 MiB body ($out)" $? ""
out=$("$OUT/tls_client" "$pki/ca.pem" 127.0.0.1 "$port" example.com /)
echo "$out" | grep -q "^error 21 "
check "cascabel_tls client: wrong hostname refused ($out)" $? ""
out=$("$OUT/tls_client" "$pki/other-ca.pem" 127.0.0.1 "$port" localhost /)
echo "$out" | grep -q "^error 20 "
check "cascabel_tls client: untrusted CA refused ($out)" $? ""

kill -0 $pid 2>/dev/null
check "server alive at the end" $? ""
kill $pid 2>/dev/null
wait $pid 2>/dev/null
trap 'drop_folder "$folder_fd" "$pki"' EXIT
echo "server log: $(grep -c 'tls handshake failed' "$log") failed handshakes logged, e.g.:"
grep "tls handshake failed" "$log" | sort | uniq -c | sort -rn | head -6
if [ $failed = 0 ]; then echo "tls test: all passed"; else echo "tls test: FAILED"; fi
exit $failed
