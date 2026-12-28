#!/usr/bin/env bash
# Writes a throwaway PKI for the tests into DIR (never committed): a test CA, a server
# certificate for localhost and 127.0.0.1 signed by it (chain.pem = leaf + CA, key.pem), and a
# second, unrelated CA (other-ca.pem) for the "untrusted root" tests. EC P-256, 2 days.
# Needs the openssl CLI. A CA certificate cannot serve as the leaf (webpki refuses
# CaUsedAsEndEntity), which is why there is a separate leaf.
#
# Usage: tls/scripts/make-certs.sh DIR
# DIR must be new or empty: this script changes no file that is already in DIR, not even one of
# its own. Name a new folder for each run, on a file system with hard links. scripts/test-make-certs.sh checks this.
# One case is not covered: a link that somebody puts into DIR/.making during the run is written through.
# It works in a folder DIR/.making and removes that at the end; own-folder.sh names the one case in which that is not its own.
set -euo pipefail
dir=${1:?usage: make-certs.sh DIR}
command -v openssl >/dev/null || { echo "make-certs: no openssl" >&2; exit 3; }
unset CDPATH
. "$(dirname -- "$0")/own-folder.sh"
case $dir in /*) ;; *) dir=./$dir ;; esac   # a folder named - is no option and not the previous folder
mkdir -p -- "$dir"
cd -- "$dir"; at=$PWD
taken() { echo "make-certs: $dir is not empty; name a new folder" >&2; exit 2; }
# One x for each entry, whatever its name is. A folder that cannot be listed is not taken for an empty one.
entries() { find . -mindepth 1 -maxdepth 1 -printf x || { echo "make-certs: cannot list $dir" >&2; exit 1; }; }
n=$(entries) || exit 1; [ -z "$n" ] || taken
exec {top}<.   # DIR is held open, and .making below: once a folder is open, no path can lead into one that took its place
if ! mkdir .making 2>/dev/null; then   # one run at a time: only one can make it
    n=$(entries) || exit 1; [ -z "$n" ] || taken
    echo "make-certs: cannot write to $dir" >&2; exit 1
fi
exec {own}<.making/; is_empty "$own" || { echo "make-certs: .making was replaced before it was opened" >&2; exit 1; }
trap 'cd -P "/dev/fd/$top" && drop_folder "$own" .making' EXIT
n=$(entries) || exit 1; [ "$n" = x ] || taken   # .making, and nothing else
cd -P "/dev/fd/$own"
ec() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1" 2>/dev/null; }
ec ca.key
openssl req -x509 -new -key ca.key -sha256 -days 2 -subj "/CN=Cascabel test CA" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "subjectKeyIdentifier=hash" -addext "keyUsage=critical,keyCertSign,cRLSign" -out ca.pem 2>/dev/null
ec key.pem
openssl req -new -key key.pem -subj "/CN=localhost" -out leaf.csr 2>/dev/null
printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" \
    "extendedKeyUsage=serverAuth" "authorityKeyIdentifier=keyid:always" "subjectAltName=DNS:localhost,DNS:localhost.test,IP:127.0.0.1" > leaf.ext
openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -sha256 -extfile leaf.ext -out leaf.pem 2>/dev/null
cat leaf.pem ca.pem > chain.pem
ec other-key.pem
openssl req -new -key other-key.pem -subj "/CN=other.example" -out other-leaf.csr 2>/dev/null
printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" \
    "extendedKeyUsage=serverAuth" "authorityKeyIdentifier=keyid:always" "subjectAltName=DNS:other.example" > other-leaf.ext
openssl x509 -req -in other-leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -sha256 -extfile other-leaf.ext -out other-leaf.pem 2>/dev/null
cat other-leaf.pem ca.pem > other-chain.pem
ec other-ca.key
openssl req -x509 -new -key other-ca.key -sha256 -days 2 -subj "/CN=Someone else's CA" \
    -addext "basicConstraints=critical,CA:TRUE" -out other-ca.pem 2>/dev/null
cd -P "/dev/fd/$top"
for f in ca.key ca.pem chain.pem key.pem leaf.pem other-ca.key other-ca.pem other-chain.pem other-key.pem other-leaf.pem; do
    ln -T "/dev/fd/$own/$f" $f   # fails if the name exists now, be it a file, a folder or a link
done
[ . -ef "$at" ] || { echo "make-certs: $dir was replaced during the run" >&2; exit 1; }
echo "certificates in $dir"
