#!/usr/bin/env bash
# Everything for crypto/fernet/ with the real Rattle compiler (unproved builds):
#   1. tools/agent/check --fast --write-status: build, fernet_check, fernet_example
#      --self-check, the broken/ demos; writes status.json from that run
#   2. the USAGE.md example: --review, a run with settings, a missing setting, a bad key
#   3. tests/cross_check.py against pyca/cryptography, if an interpreter has it (PY)
#   4. scripts/mutate.py: every planted bug must make the self-check fail
# No verified build: this crate has no proofs yet (PROOF-STATUS.md).
#
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... crypto/fernet/check-with-rattle.sh
# PY (default python3), CROSS_N (default 3000). Never under /tmp.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${CASCABEL_AGENT_OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/gaps/fernet/agent}
case "$out" in /tmp/*) echo "CASCABEL_AGENT_OUT must not be under /tmp" >&2; exit 2 ;; esac
export CASCABEL_AGENT_OUT=$out
mkdir -p "$out"

echo "== tools/agent/check --fast"
"$root/tools/agent/check" "$here" --fast --write-status --md --out "$out/fernet-report.json"

echo "== fernet_example (the USAGE.md example)"
ex=$out/fernet_example
"$ex" --review > "$out/review.txt"
grep -qF '| legacy card hints | read legacy Fernet data | Fernet (AES-128-CBC + HMAC-SHA-256) | setting `LEGACY_FERNET_KEYS` |' "$out/review.txt" &&
    grep -qF '| card hints | encrypt at rest | XChaCha20-Poly1305 | setting `FIELD_KEY` |' "$out/review.txt" ||
    { echo "FAIL: --review" >&2; cat "$out/review.txt" >&2; exit 1; }
echo "--review: one table with both declarations"
k1=$(python3 -c "import base64,os;print(base64.urlsafe_b64encode(os.urandom(32)).decode())")
k2=$(python3 -c "import base64,os;print(base64.urlsafe_b64encode(os.urandom(32)).decode())")
field=$(python3 -c "import base64,os;print(base64.urlsafe_b64encode(os.urandom(32)).decode().rstrip('='))")
LEGACY_FERNET_KEYS="$k1,$k2" FIELD_KEY=$field "$ex" | tee "$out/example.txt"
grep -q "with 2 legacy key(s)" "$out/example.txt" || { echo "FAIL: example run" >&2; exit 1; }
set +e; env -u LEGACY_FERNET_KEYS FIELD_KEY=$field "$ex" > "$out/example-missing.txt" 2>&1; code=$?; set -e
[ "$code" = 1 ] && grep -q '^fernet.missing_setting:' "$out/example-missing.txt" || { echo "FAIL: missing setting (exit $code)" >&2; exit 1; }
echo "without LEGACY_FERNET_KEYS: exit 1, $(cat "$out/example-missing.txt")"
set +e; LEGACY_FERNET_KEYS="${k1%=}" FIELD_KEY=$field "$ex" > "$out/example-bad.txt" 2>&1; code=$?; set -e
[ "$code" = 1 ] && grep -q '^fernet.bad_key:' "$out/example-bad.txt" || { echo "FAIL: unpadded key (exit $code)" >&2; exit 1; }
echo "a key without its padding: exit 1, $(cat "$out/example-bad.txt")"
set +e; LEGACY_FERNET_KEYS=$'\xff\xfe' FIELD_KEY=$field "$ex" > "$out/example-notutf8.txt" 2>&1; code=$?; set -e
[ "$code" = 1 ] && grep -q '^fernet.bad_key:' "$out/example-notutf8.txt" || { echo "FAIL: non-UTF-8 setting (exit $code): $(cat "$out/example-notutf8.txt")" >&2; exit 1; }
echo "a setting that is not UTF-8: exit 1, $(cat "$out/example-notutf8.txt")"

echo "== cross check against pyca/cryptography"
PY=${PY:-$(command -v python3 || true)}
if [ -x "$PY" ] && "$PY" -I -c "import cryptography" 2>/dev/null; then
    "$PY" -I "$here/tests/cross_check.py" "$out/fernet_check" "$out/cross" "${CROSS_N:-3000}"
else
    echo "SKIPPED: no interpreter with pyca/cryptography at $PY (no independent implementation)"
fi

echo "== planted bugs against the self-check"
OUT=$out/mutants python3 "$here/scripts/mutate.py"
echo "fernet check: all passed"
