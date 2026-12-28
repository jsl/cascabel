#!/usr/bin/env bash
# Rough local measurements of the TLS building block (docs/tls.md, "Measurements"): binary sizes
# with and without TLS, the crates linked and their versions, the size of our wrapper, handshake
# latency and transfer speed against hello_tls on 127.0.0.1. Run after test-hello-tls.sh (it
# reuses $OUT/hello and $OUT/hello_tls). Makes its own certificates and removes them. Stops the server it
# starts, by PID.
#
# Usage: tls/scripts/measure.sh [PORT]   (default 4713)
set -uo pipefail
tls=$(cd "$(dirname "$0")/.." && pwd)
port=${1:-4713}
OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/tls/build}
. "$tls/scripts/own-folder.sh"
new_folder "$OUT/tls/measure-certs.XXXXXX" || exit 1; pki=$folder; trap 'drop_folder "$folder_fd" "$pki"' EXIT
"$tls/scripts/make-certs.sh" "$pki" >/dev/null || { echo "measure: make-certs.sh failed" >&2; exit 1; }
cargo=${CARGO:-$(command -v cargo || echo "$HOME/.cargo/bin/cargo")}

echo "== sizes (bytes)"
for f in "$OUT/hello" "$OUT/hello_tls" "$OUT/tls/hello_tls/image" "$OUT/tls/hello_tls/image.stripped"; do
    [ -f "$f" ] && printf '%-70s %10s\n' "$f" "$(stat -c %s "$f")"
done
echo "(hello_tls is joined to the stripped image unless STRIP=0; a joined file cannot be stripped itself)"

echo "== crates linked into the image (normal dependencies, x86_64 Linux)"
"$cargo" tree --offline --locked --manifest-path "$tls/rust/Cargo.toml" -e normal --target x86_64-unknown-linux-gnu \
    --prefix none 2>/dev/null | sed 's/ (\*)//' | sort -u
echo "== every crate, build-only ones included (cc, shlex, find-msvc-tools compile ring's C and assembly)"
"$cargo" tree --offline --locked --manifest-path "$tls/rust/Cargo.toml" -e normal,build --target x86_64-unknown-linux-gnu \
    --prefix none 2>/dev/null | sed 's/ (\*)//' | sort -u

echo "== our code (lines, wc -l)"
wc -l "$tls/rust/src/lib.rs" "$tls/ffi/src/lib.rt" "$tls/pure/src/lib.rt" "$tls/src/lib.rs" "$tls/src/check.rs"
echo "unsafe in the wrapper: $(grep -c 'unsafe' "$tls/rust/src/lib.rs") mentions (forbid(unsafe_code) is set)"

if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then echo "port $port is in use"; exit 2; fi
PORT=$port "$OUT/hello_tls" "$pki/chain.pem" "$pki/key.pem" >"$OUT/tls/measure.log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true; drop_folder "$folder_fd" "$pki"' EXIT
for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break; sleep 0.1; done
resolve=(--resolve "localhost:$port:127.0.0.1")
base=https://localhost:$port

echo "== handshake: curl's time_appconnect - time_connect, 200 sequential connections (ms)"
for i in $(seq 200); do
    curl -s -o /dev/null --cacert "$pki/ca.pem" "${resolve[@]}" -w '%{time_connect} %{time_appconnect}\n' "$base/hello/x"
done | awk '{print ($2 - $1) * 1000}' | sort -n | awk '{a[NR]=$1} END {printf "min %.2f  median %.2f  p90 %.2f  max %.2f\n", a[1], a[int(NR/2)], a[int(NR*0.9)], a[NR]}'

echo "== full handshakes per second (openssl s_time -new, 5 s, TLS 1.3)"
timeout 20 openssl s_time -connect "127.0.0.1:$port" -new -time 5 -CAfile "$pki/ca.pem" 2>/dev/null | grep -E "connections in|connections/user" | head -2

echo "== transfer: GET /big (4 MiB), 10 sequential"
echo "   whole request (includes the handler building 4 MiB byte by byte), and after the first byte"
echo "   (an upper bound: the socket buffers already hold part of the body by then)"
for i in $(seq 10); do
    curl -s -o /dev/null --cacert "$pki/ca.pem" "${resolve[@]}" -w '%{size_download} %{time_connect} %{time_starttransfer} %{time_total}\n' "$base/big"
done | awk '{b += $1; w += ($4 - $2); t += ($4 - $3)} END {printf "%.0f MiB: whole %.0f MiB/s, after first byte %.0f MiB/s\n", b / 1048576, b / 1048576 / w, b / 1048576 / t}'

kill $pid 2>/dev/null
wait $pid 2>/dev/null
trap 'drop_folder "$folder_fd" "$pki"' EXIT
