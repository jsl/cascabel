#!/usr/bin/env bash
# Builds cascabel_crypto unproved with the real Rattle compiler and runs everything:
#   1. crypto_check: published vectors, differential cases, AEAD tampering, codecs, keys
#   2. crypto_example: the USAGE.md example (--review, a run with settings, a run without)
#   3. broken/*.rs: each must be refused with exactly one expected error
#   4. scripts/status.py: writes status.json from these results and proof-results.json
# The verified build is scripts/prove.sh (Bazel); this script does not run it.
#
#   OUT=/some/scratch/dir crypto/check-with-rattle.sh
# RATTLE (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle), RATTLE_CHECKOUT, OUT (default
# ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/out). Every binary is one `rattle build` from source.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
RATTLE=${RATTLE:-$checkout/build/rattle}
lib=$checkout/library
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/out}
mkdir -p "$out"
[ -x "$RATTLE" ] || { echo "no Rattle compiler at $RATTLE" >&2; exit 2; }

std=(core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os"
     heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core" alloc="$lib/alloc/src/lib.rt,core,global"
     std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os")
crypto="cascabel_crypto=$here/src/lib.rt,core,std"
authz="cascabel_authz=$root/authz/src/lib.rt,core,std"
json="cascabel_json=$root/json/src/lib.rt,core,std"
shell="cascabel_crypto_shell=$here/shell/src/lib.rs,core,std,cascabel_crypto,cascabel_json"
build() {   # NAME ROOT DIRECT-DEPS CRATE-ARGS...
    local name=$1 main=$2 deps=$3; shift 3
    "$RATTLE" build --unproved --crate-name "$name" --output "$out/$name" --library-crates core,os,access,heap,global,alloc,std \
        "${std[@]}" "$@" "$name=$main,core,std,$deps"
}

echo "== build (unproved): crypto_check, crypto_example"
build crypto_check "$here/tests/self_check.rs" cascabel_crypto,cascabel_authz "$crypto" "$authz" > "$out/build-check.log" 2>&1 ||
    { cat "$out/build-check.log" >&2; exit 1; }
build crypto_example "$here/examples/minimal.rs" cascabel_crypto,cascabel_crypto_shell "$crypto" "$json" "$shell" > "$out/build-example.log" 2>&1 ||
    { cat "$out/build-example.log" >&2; exit 1; }

echo "== crypto_check"
"$out/crypto_check"
"$out/crypto_check" --status > "$out/selfcheck.json"

echo "== crypto_example (the USAGE.md example)"
"$out/crypto_example" --review > "$out/review.txt"
grep -q '| session cookie | encrypt cookies | XChaCha20-Poly1305 | setting `COOKIE_KEY` | 32 bytes, base64url |' "$out/review.txt" &&
    grep -q '"source":{"setting":"WEBHOOK_SECRET"}' "$out/review.txt" || { echo "FAIL: --review" >&2; cat "$out/review.txt" >&2; exit 1; }
echo "--review: table and JSON"
key=$(python3 -c "import base64,os;print(base64.urlsafe_b64encode(os.urandom(32)).decode().rstrip('='))")
COOKIE_KEY=$key WEBHOOK_SECRET=whsec_example_0123456789 "$out/crypto_example" | tee "$out/example.txt"
grep -q "password verified" "$out/example.txt" || { echo "FAIL: example run" >&2; exit 1; }
set +e; env -u COOKIE_KEY -u WEBHOOK_SECRET "$out/crypto_example" > "$out/example-missing.txt" 2>&1; code=$?; set -e
[ "$code" = 1 ] && grep -q '^crypto.missing_setting:' "$out/example-missing.txt" || { echo "FAIL: missing setting (exit $code)" >&2; exit 1; }
echo "without settings: exit 1, $(cat "$out/example-missing.txt")"
set +e; COOKIE_KEY="$key=" WEBHOOK_SECRET=whsec_example_0123456789 "$out/crypto_example" > "$out/example-padded.txt" 2>&1; code=$?; set -e
[ "$code" = 1 ] && grep -q '^crypto.not_canonical:' "$out/example-padded.txt" || { echo "FAIL: padded key (exit $code)" >&2; exit 1; }
echo "a key written with padding: exit 1, $(cat "$out/example-padded.txt")"

echo "== broken/: what must not compile"
refused=0
refuse() {   # FILE PATTERN
    local file=$1 pattern=$2
    if build demo "$here/broken/$file" cascabel_crypto "$crypto" > "$out/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$file" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$out/demo.log")" = 1 ] && grep -qF "$pattern" "$out/demo.log" ||
        { echo "FAIL: broken/$file: expected one error with: $pattern" >&2; cat "$out/demo.log" >&2; exit 1; }
    echo "broken/$file: refused ($(grep -m1 '^error' "$out/demo.log"))"
    refused=$((refused + 1))
}
refuse compare_tag.rs '`Tag` doesn'"'"'t implement `LoosePartialEq<Tag>`'
refuse print_key.rs '`Key<32>` doesn'"'"'t implement `Display`'
refuse copy_key.rs '`Key<32>` has no method `clone`'
refuse reuse_nonce.rs 'this value may have been moved'
refuse fixed_nonce.rs '`Nonce` has no visible field `bytes`'
refuse counter_from_config.rs 'expected `FreshKey`, found `Key<32>`'
refuse wrong_purpose.rs 'expected `HmacKey`, found `XKey`'
echo "{\"broken_refused\": $refused}" > "$out/broken.json"

echo "== status.json"
python3 "$here/scripts/status.py" "$out/selfcheck.json" "$out/broken.json" > "$here/status.json"
cat "$here/status.json"
echo "crypto check: all passed"
