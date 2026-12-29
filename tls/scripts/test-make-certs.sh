#!/usr/bin/env bash
# Tests that make-certs.sh never changes a file that is already there: it writes only into a folder that is
# new or empty, also when it made the files in it itself and when two runs start together, and it removes only its own
# folder. The last also of tls/client/check-with-rattle.sh, for the scripts that use own-folder.sh.
# Usage: tls/scripts/test-make-certs.sh OUT    (works in a new folder OUT/make-certs.XXXXXX, removed at the end;
# the folders for certificates have characters in their paths that the shell would expand)
# Refuses a path with a newline or a colon (exit 2) before it writes anything. Exit 3 if openssl is missing (skipped).
set -euo pipefail
unset CDPATH QUOTING_STYLE TEST_FAIL TEST_FILE TEST_BARRIER TEST_SWAP
make=$(cd "$(dirname "$0")" && pwd)/make-certs.sh
out=${1:?usage: test-make-certs.sh OUT}
case $out in /*) ;; *) out=$PWD/$out ;; esac   # not through $(pwd), which drops a newline at the end
case $out in *[$'\n':]*) echo "make-certs test: refusing a path with a newline or a colon" >&2; exit 2 ;; esac   # before anything is written; the test puts a folder of OUT into PATH
[ -z "${TEST_INNER:-}" ] || { echo "TEST_INNER is set: not refused" >&2; exit 9; }   # started by the test of the line above
command -v openssl >/dev/null || { echo "make-certs test: no openssl; skipped"; exit 3; }
mkdir -p "$out"; top=$(mktemp -d "$out/make-certs.XXXXXX"); trap 'rm -rf "$top"' EXIT
work="$top/a \$HOME \`echo x\` \$(echo y) 'q' \"d\" *"; mkdir "$work"
bad=0
count() { find "$1" -mindepth 1 -maxdepth 1 -printf x | wc -c; }   # entries of a folder, whatever their names are
verdict() { if [ "$2" = "$3" ]; then echo "ok   $1: $3"; else echo "FAIL $1: $3, wanted $2"; bad=1; fi; }
# With the times: a file that was made for a moment and removed changes the time of its folder.
state() { (cd "$1" && find . -printf '%p %y %l %T@\n' | LC_ALL=C sort && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum); }
run() { local status=0; "$make" "$1" > "$work/log" 2>&1 || status=$?
    if [ $status = 0 ]; then echo made; elif [ $status = 2 ] && grep -q 'is not empty' "$work/log"; then echo refused; else echo "failed (exit $status)"; fi; }
mine() { cmp -s "$1" <(echo mine) && echo mine || echo changed; }   # a file that is not from the script
keeps() {   # NAME DIR: refused, and nothing in DIR changed
    local before; before=$(state "$2"); verdict "$1" refused "$(run "$2")"
    [ "$(state "$2")" = "$before" ] && verdict "$1, the folder" unchanged unchanged || verdict "$1, the folder" unchanged changed
}
# -x509_strict wants an Authority Key Identifier, as Python 3.13 and later do.
good() { openssl verify -x509_strict -CAfile "$1/ca.pem" "$1/leaf.pem" "$1/other-leaf.pem" > /dev/null 2>&1 && ! openssl verify -CAfile "$1/other-ca.pem" "$1/leaf.pem" > /dev/null 2>&1 &&
    cmp -s <(find "$1" -mindepth 1 -maxdepth 1 -printf '%f\0' | LC_ALL=C sort -z) <(printf '%s\0' ca.key ca.pem chain.pem key.pem leaf.pem other-ca.key other-ca.pem other-chain.pem other-key.pem other-leaf.pem) && echo good || echo bad; }

for name in "a:b" "a"$'\n'"b" "a"$'\n'; do status=0; TEST_INNER=1 bash "$0" "$top/$name" > /dev/null 2>&1 || status=$?
    verdict "this test with OUT $(printf %q "$name")" "exit 2, 1 name" "exit $status, $(find "$top" -mindepth 1 -maxdepth 1 -printf x | wc -c) name"; done
verdict "a new folder" made "$(run "$work/new")"; verdict "its certificates" good "$(good "$work/new")"
mkdir "$work/empty"; verdict "an empty folder" made "$(run "$work/empty")"; verdict "its certificates" good "$(good "$work/empty")"
keeps "a second run" "$work/new"
verdict "empty openssl settings" made "$(OPENSSL_CONF=/dev/null run "$work/nosettings")"; verdict "its certificates" good "$(good "$work/nosettings")"
for style in shell-always c locale; do verdict "ls with QUOTING_STYLE=$style" made "$(QUOTING_STYLE=$style run "$work/$style")"; verdict "its certificates" good "$(good "$work/$style")"; done
mkdir "$work/previous" "$work/here"
verdict "a folder named -" "0, 10 and 0 files" "$(cd "$work/previous" && cd "$work/here" && export OLDPWD && status=0 && { "$make" - > /dev/null 2>&1 || status=$?; } && echo "$status, $(count ./-) and $(count "$work/previous") files")"
echo mine > "$work/new/key.pem"; keeps "a second run after key.pem was replaced" "$work/new"
echo mine > "$work/new/leaf.ext"; keeps "a second run with a file leaf.ext" "$work/new"
echo mine > "$work/target"; ln -sf "$work/target" "$work/new/ca.pem"; keeps "a second run with ca.pem as a link" "$work/new"
verdict "the target of the link" mine "$(mine "$work/target")"
mkdir "$work/marked"; : > "$work/marked/.cascabel-test-certificates"; echo mine > "$work/marked/ca.key"
keeps "a folder of version 0.2.2 with a key" "$work/marked"
for name in $'\n' $'\n\n' " " $'.making\n'; do rm -rf "$work/odd"; mkdir "$work/odd"; echo mine > "$work/odd/$name"; keeps "a folder that holds only $(printf %q "$name")" "$work/odd"; done
mkdir "$work/link"; ln -s "$work/target" "$work/link/ca.pem"; keeps "a folder that holds only a link" "$work/link"
# A name that appears while the script runs, a link to a folder or a file: a stand-in for openssl makes it. ca.key is put
# in place just before ca.pem, so a ca.key in the folder shows that the script came as far as the link.
mkdir "$top/bin" "$work/outside" "$work/late" "$work/latefile" "$work/early"
cat > "$top/bin/openssl" <<'EOF2'
#!/usr/bin/env bash
[ -z "${TEST_FAIL:-}" ] || exit 1
if [ -n "${TEST_SWAP:-}" ]; then   # once: TEST_SWAP is moved away, and somebody else's folder takes its place
    [ -e "$TEST_AWAY" ] || { mv "$TEST_SWAP" "$TEST_AWAY"; mkdir -p "$TEST_KEEP"; echo mine > "$TEST_KEEP/keep"; }; exec "$TEST_OPENSSL" "$@"
fi
if [ -n "${TEST_FILE:-}" ]; then [ -e "$TEST_FILE" ] || echo mine > "$TEST_FILE"; elif [ ! -L "$TEST_LINK" ]; then ln -s "$TEST_TARGET" "$TEST_LINK"; fi
exec "$TEST_OPENSSL" "$@"
EOF2
chmod +x "$top/bin/openssl"
export TEST_LINK="$work/late/ca.pem" TEST_TARGET="$work/outside"; TEST_OPENSSL=$(command -v openssl); export TEST_OPENSSL
placed() { if openssl pkey -in "$1/ca.key" -noout 2>/dev/null; then echo "ca.key placed"; else echo "no ca.key"; fi; }
verdict "a link that appears during the run" "failed (exit 1)" "$(PATH="$top/bin:$PATH" run "$work/late")"
verdict "the script came as far as the link" "ca.key placed" "$(placed "$work/late")"
verdict "the link" "$work/outside" "$(readlink "$work/late/ca.pem")"
verdict "the folder that it points to" "0 files" "$(count "$work/outside") files"
verdict "a file that appears during the run" "failed (exit 1)" "$(TEST_FILE="$work/latefile/ca.pem" PATH="$top/bin:$PATH" run "$work/latefile")"
verdict "the script came as far as the file" "ca.key placed" "$(placed "$work/latefile")"
verdict "the file" mine "$(mine "$work/latefile/ca.pem")"
verdict "openssl fails (control)" "failed (exit 1)" "$(TEST_FAIL=1 PATH="$top/bin:$PATH" run "$work/early")"
verdict "nothing is left then" "0 files" "$(count "$work/early") files"
# The clean-up removes only the folder that the run made, not one that has its path by then.
s=$work/swapped; mkdir "$s"; verdict "DIR is replaced during the run" "failed (exit 1)" "$(TEST_SWAP=$s TEST_AWAY=$s.away TEST_KEEP=$s/.making PATH="$top/bin:$PATH" run "$s")"
verdict "the .making of the other folder" "1 files, 1 files, mine" "$(count "$s") files, $(count "$s/.making") files, $(mine "$s/.making/keep")"
verdict "the folder that was moved away" good "$(good "$s.away")"
s=$work/swapped2; mkdir "$s"; verdict ".making is replaced during the run" made "$(TEST_SWAP=$s/.making TEST_AWAY=$s.away TEST_KEEP=$s/.making PATH="$top/bin:$PATH" run "$s")"
verdict "the .making of somebody else" "1 files, mine" "$(count "$s/.making") files, $(mine "$s/.making/keep")"; verdict "our .making, moved away" "0 files" "$(count "$s.away") files"
# The same for a script that uses the certificates: a stand-in for its program does nothing, or replaces the folder.
s=$work/client; mkdir "$s"
cat > "$s/tls_client_check" <<'EOF2'
#!/usr/bin/env bash
[ -n "${TEST_AWAY:-}" ] || exit 0
d=$(dirname "$1"); mv "$d" "$TEST_AWAY"; mkdir "$d"; echo mine > "$d/keep"
EOF2
chmod +x "$s/tls_client_check"; client() { OUT=$s SKIP_BUILD=1 "$(dirname "$make")/../client/check-with-rattle.sh" > "$work/log" 2>&1 && echo passed || echo failed; }
verdict "tls/client/check-with-rattle.sh" "passed, 0 files" "$(client), $(count "$s/tls") files"
verdict "the same, its folder replaced" "passed, 1 files" "$(TEST_AWAY=$s.away client), $(count "$s/tls") files"
verdict "the other folder" "1 files, mine" "$(count "$s/tls"/client-test-certs.*) files, $(mine "$s/tls"/client-test-certs.*/keep)"; verdict "our folder, moved away" "0 files" "$(count "$s.away") files"
# The folder is replaced just after it was made, before the script opens it: a stand-in for mkdir and mktemp makes the folder,
# moves it away and puts TEST_FOREIGN, or a link to it, in its place.
mkdir "$top/window"; cat > "$top/window/mkdir" <<'EOF2'
#!/usr/bin/env bash
PATH=$TEST_PATH; made=$("${0##*/}" "$@") || exit; [ -z "$made" ] || echo "$made"; made=${made:-${*: -1}}
case $made in .making | */client-test-certs.*) [ -e "$TEST_AWAY" ] || { mv "$made" "$TEST_AWAY"; if [ "$TEST_KIND" = link ]; then ln -s "$TEST_FOREIGN" "$made"; else mv "$TEST_FOREIGN" "$made"; fi; } ;; esac
EOF2
chmod +x "$top/window/mkdir"; cp "$top/window/mkdir" "$top/window/mktemp"; export TEST_PATH=$PATH
foreign() { local f; mkdir -p "$1/sub"; for f in keep ca.key ca.pem sub/deep; do echo mine > "$1/$f"; done; }
same() { [ "$1" = "$2" ] && echo unchanged || echo changed; }
for kind in folder link; do
    s=$work/window-$kind; mkdir "$s"; foreign "$s.foreign"; before=$(state "$s.foreign"); now=$s.foreign; [ $kind = link ] || now=$s/.making
    verdict ".making is replaced by a $kind before it is opened" "failed (exit 1)" "$(TEST_KIND=$kind TEST_AWAY=$s.away TEST_FOREIGN=$s.foreign PATH="$top/window:$PATH" run "$s")"
    verdict "the reason" "was replaced" "$(grep -o 'was replaced' "$work/log")"
    verdict "the folder of somebody else" unchanged "$(same "$before" "$(state "$now")")"; verdict "our .making, moved away" "0 files" "$(count "$s.away") files"
    rm -rf "$work/client/tls"; f=$work/client-$kind; foreign "$f"; before=$(state "$f")
    verdict "the folder of the client script is replaced by a $kind before it is opened" failed "$(s=$work/client; TEST_KIND=$kind TEST_AWAY=$f.away TEST_FOREIGN=$f PATH="$top/window:$PATH" client)"
    verdict "the reason" "was replaced" "$(grep -o 'was replaced' "$work/log")"
    [ $kind = link ] && now=$f || now=$(echo "$work/client/tls"/client-test-certs.*)
    verdict "the folder of somebody else" unchanged "$(same "$before" "$(state "$now")")"; verdict "our folder, moved away" "0 files" "$(count "$f.away") files"
done
s=$work/ownlink; mkdir "$s"
verdict ".making becomes a link to our own folder" made "$(TEST_KIND=link TEST_AWAY=$s.away TEST_FOREIGN=$s.away PATH="$top/window:$PATH" run "$s")"
verdict "the link stays, our folder is emptied" "$s.away, 0 files" "$(readlink "$s/.making"), $(count "$s.away") files"
if [ "$(id -u)" != 0 ]; then
    mkdir "$work/readonly"; chmod 555 "$work/readonly"; verdict "a folder without write permission" "failed (exit 1)" "$(run "$work/readonly")"; chmod 755 "$work/readonly"
    mkdir "$work/unlisted"; echo mine > "$work/unlisted/notes"; chmod 300 "$work/unlisted"; verdict "a folder that cannot be listed" "failed (exit 1)" "$(run "$work/unlisted")"
    verdict "the reason" "cannot list" "$(grep -o 'cannot list' "$work/log")"; chmod 755 "$work/unlisted"; verdict "that folder" "1 files, mine" "$(count "$work/unlisted") files, $(mine "$work/unlisted/notes")"
fi
# Two runs that both found the folder empty: a stand-in for mkdir holds each of them until both are at the line that
# makes .making, and again until both have tried it. It must work for exactly one of them.
cat > "$top/bin/mkdir" <<'EOF2'
#!/usr/bin/env bash
if [ -n "${TEST_BARRIER:-}" ] && [ "${*: -1}" = .making ]; then
    both() { for _ in $(seq 300); do [ "$(ls "$TEST_BARRIER" | grep -c "^$1")" -ge 2 ] && break; sleep 0.1; done; }
    : > "$TEST_BARRIER/there.$$"; both there
    status=0; "$TEST_MKDIR" "$@" || status=$?
    : > "$TEST_BARRIER/tried.$$.$status"; both tried
    exit $status
fi
exec "$TEST_MKDIR" "$@"
EOF2
chmod +x "$top/bin/mkdir"; rm "$top/bin/openssl"; TEST_MKDIR=$(command -v mkdir); export TEST_MKDIR
mkdir "$work/barrier"; pids=()
for j in 1 2; do { status=0; TEST_BARRIER="$work/barrier" PATH="$top/bin:$PATH" "$make" "$work/both" > "$work/both.$j" 2>&1 || status=$?; echo "$status" > "$work/both.$j.status"; } & pids+=($!); done; wait "${pids[@]}"
verdict "two runs at the lock" "2 there, 2 tried, 1 has it, exit 0 2, good" "$(ls "$work/barrier" | grep -c there) there, $(ls "$work/barrier" | grep -c tried) tried, $(ls "$work/barrier" | grep -c 'tried.*[.]0$') has it, exit $(sort "$work"/both.?.status | tr '\n' ' ' | sed 's/ $//'), $(good "$work/both")"
# Together: at most one run fills the folder, and what it holds is one run's work.
for i in 1 2 3 4 5; do
    pids=(); for j in 1 2 3; do { "$make" "$work/race$i" > "$work/race$i.$j" 2>&1 && echo made > "$work/race$i.$j.made" || true; } & pids+=($!); done; wait "${pids[@]}"
    verdict "three runs together ($i)" "1 good" "$(find "$work" -maxdepth 1 -name "race$i.*.made" -printf x | wc -c) $(good "$work/race$i")"
done
[ $bad = 0 ] && echo "make-certs test: all passed"
exit $bad
