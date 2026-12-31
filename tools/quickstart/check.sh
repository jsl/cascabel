#!/usr/bin/env bash
# Runs the commands printed in docs/quickstart.md, in order, and exits non-zero at the
# first one that fails. The commands are read from the page, so the two cannot differ:
# every `sh` block that follows a `<!-- check: NAME -->` line is run.
#
#   tools/quickstart/check.sh [EMPTY_DIR]    default: a new temporary directory
#
# It installs the page's system packages, uses the network, refuses to start if port 39279
# already answers and leaves its checkouts in the directory. Use a throwaway machine or container:
#
#   docker run --rm -v "$PWD:/cascabel:ro" ubuntu:24.04 /cascabel/tools/quickstart/check.sh
#
# Three things differ from typing the commands. Root without sudo runs `sudo COMMAND` as
# COMMAND. The `serve` block runs in the background, as the page's first terminal does.
# The `request` block's output must contain "Hello, world!".
# Before any step, the script exits 2 unless the page ends its compiler step with the hash
# check, in the form below; after that step it computes the file's hash itself.
# No proof is checked: the page's verified build is not one of these steps.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
page=$root/docs/quickstart.md
names="directory packages rattle compiler cascabel build serve request"

# block NAME: the commands of one marked block.
block() {
    awk -v mark="<!-- check: $1 -->" '
        $0 == mark { want = 1; next }
        want && $0 == "```sh" { inside = 1; want = 0; next }
        inside && $0 == "```" { exit }
        inside { print }' "$page"
}

marked=$(sed -n 's/^<!-- check: \(.*\) -->$/\1/p' "$page" | paste -sd' ')
[ "$marked" = "$names" ] || { echo "check: the page marks '$marked', expected '$names'" >&2; exit 2; }
for name in $names; do
    [ -n "$(block "$name")" ] || { echo "check: no commands for '$name' in the page" >&2; exit 2; }
done
# The page builds Cascabel v0.2.2. Its Rattle pin can differ from the one on main.
pin=3237c1496bb7566637d2bacf51c67d8c984d4e56
grep -Eq "^git -C rattle fetch .* $pin$" <<< "$(block rattle)" || {
    echo "check: the page does not fetch the Rattle commit for Cascabel v0.2.2" >&2; exit 2; }

# The compiler step must end with these lines, and must not call chmod before them.
compiler=rattle/rattle/build/rattle
hash=$(block compiler | sed -n 's/^echo "\([0-9a-f]\{64\}\)  .*/\1/p')
checked="echo \"$hash  $compiler\" | sha256sum -c &&
  chmod +x $compiler ||
  { rm -f $compiler; false; }"
download=$(block compiler)
[[ -n $hash && $download == *$'\n'"$checked" && ${download%"$checked"} != *chmod* ]] || {
    echo "check: the page does not check the compiler's SHA-256 before chmod, or does not remove a wrong file" >&2; exit 2; }

if [ "$(id -u)" = 0 ] && ! command -v sudo > /dev/null; then sudo() { "$@"; }; fi
dir=${1:-$(mktemp -d)}
mkdir -p "$dir"
[ -z "$(ls -A "$dir")" ] || { echo "check: $dir is not empty" >&2; exit 2; }
cd "$dir"

# Another program on the port could answer in the server's place.
port_answers() { (: < /dev/tcp/127.0.0.1/39279) 2> /dev/null; }
port_free() { ! port_answers || { echo "check: another program answers on port 39279" >&2; exit 2; }; }
port_free

server=
step=start
finish() {
    status=$?
    [ -z "$server" ] || kill "$server" 2> /dev/null || true
    [ "$status" = 0 ] || echo "== FAILED at '$step' (exit $status) after $SECONDS s"
}
trap finish EXIT

for step in $names; do
    commands=$(block "$step")
    begin=$SECONDS
    echo "== $step"
    echo "$commands" | sed 's/^/$ /'
    case $step in
        rattle)
            eval "$commands"
            [[ $(git -C rattle rev-parse HEAD) == "$pin" ]] || {
                echo "check: wrong Rattle checkout for Cascabel v0.2.2" >&2; exit 2; } ;;
        cascabel)
            eval "$commands"
            release_pin=$(sed -n 's/^ *commit = "\([0-9a-f]\{40\}\)".*/\1/p' MODULE.bazel)
            [[ $release_pin == "$pin" ]] || {
                echo "check: the cloned Cascabel MODULE.bazel pins a different Rattle commit" >&2; exit 2; } ;;
        serve)
            port_free
            eval "$commands &"
            server=$!
            for _ in $(seq 50); do
                kill -0 "$server" 2> /dev/null || { echo "check: the server stopped" >&2; exit 1; }
                port_answers && break
                sleep 0.2
            done ;;
        request)
            answer=$(eval "$commands")
            echo "$answer"
            kill -0 "$server" 2> /dev/null || { echo "check: the server stopped; another program answered" >&2; exit 1; }
            [[ $answer == *"Hello, world!"* ]] || { echo "check: no greeting in the page" >&2; exit 1; } ;;
        compiler)
            eval "$commands"
            # `command`: not a function that the page could define.
            [ "$(command sha256sum < "$compiler")" = "$hash  -" ] || { echo "check: the compiler does not have the page's hash" >&2; exit 1; } ;;
        *) eval "$commands" ;;
    esac
    echo "== $step: ok, $((SECONDS - begin)) s"
done
echo "== PASSED in $SECONDS s (unproved build: no proof was checked)"
