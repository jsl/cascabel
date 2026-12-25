#!/usr/bin/env bash
# Writes a throwaway PKI for the tests into DIR (never committed): a test CA, a server
# certificate for localhost and 127.0.0.1 signed by it (chain.pem = leaf + CA, key.pem), and a
# second, unrelated CA (other-ca.pem) for the "untrusted root" tests. EC P-256, 2 days.
# Needs the openssl CLI. A CA certificate cannot serve as the leaf (webpki refuses
# CaUsedAsEndEntity), which is why there is a separate leaf.
#
# Usage: tls/scripts/make-certs.sh DIR
# DIR must be new, empty, or a folder that this script filled before (it then holds the file
# .cascabel-test-certificates): it replaces only its own keys, never yours.
set -euo pipefail
dir=${1:?usage: make-certs.sh DIR}
command -v openssl >/dev/null || { echo "make-certs: no openssl" >&2; exit 3; }
mkdir -p "$dir"
cd "$dir"
mark=.cascabel-test-certificates
if [ ! -f "$mark" ] && [ -n "$(ls -A)" ]; then
    echo "make-certs: $dir is not empty and not made by this script; name a new folder" >&2; exit 2
fi
: > "$mark"
ec() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1" 2>/dev/null; }
ec ca.key
openssl req -x509 -new -key ca.key -sha256 -days 2 -subj "/CN=Cascabel test CA" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" -out ca.pem 2>/dev/null
ec key.pem
openssl req -new -key key.pem -subj "/CN=localhost" -out leaf.csr 2>/dev/null
printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" \
    "extendedKeyUsage=serverAuth" "subjectAltName=DNS:localhost,DNS:localhost.test,IP:127.0.0.1" > leaf.ext
openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -sha256 -extfile leaf.ext -out leaf.pem 2>/dev/null
cat leaf.pem ca.pem > chain.pem
ec other-key.pem
openssl req -new -key other-key.pem -subj "/CN=other.example" -out other-leaf.csr 2>/dev/null
printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" \
    "extendedKeyUsage=serverAuth" "subjectAltName=DNS:other.example" > other-leaf.ext
openssl x509 -req -in other-leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -sha256 -extfile other-leaf.ext -out other-leaf.pem 2>/dev/null
cat other-leaf.pem ca.pem > other-chain.pem
ec other-ca.key
openssl req -x509 -new -key other-ca.key -sha256 -days 2 -subj "/CN=Someone else's CA" \
    -addext "basicConstraints=critical,CA:TRUE" -out other-ca.pem 2>/dev/null
rm -f leaf.csr leaf.ext other-leaf.csr other-leaf.ext ca.srl
echo "certificates in $dir"
