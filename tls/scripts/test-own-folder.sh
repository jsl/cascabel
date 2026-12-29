#!/usr/bin/env bash
# Tests own-folder.sh: every case in which new_folder refuses reaches the caller, which chooses its own exit status, and
# drop_folder removes only what is in the folder that new_folder made. Each case runs three times: with bash as it starts,
# with POSIXLY_CORRECT set, and as bash --posix. In the last two, a failed redirection of a plain exec would end the caller.
# The owner of a folder is not checked, and an empty folder that takes the name is accepted (own-folder.sh says so).
# Usage: tls/scripts/test-own-folder.sh OUT    (works in a new folder OUT/own-folder.XXXXXX, removed at the end)
# Refuses a path with a newline or a colon (exit 2) before it writes anything.
set -euo pipefail
unset CDPATH POSIXLY_CORRECT TEST_KIND TEST_SWAP
scripts=$(cd "$(dirname "$0")" && pwd)
out=${1:?usage: test-own-folder.sh OUT}
case $out in /*) ;; *) out=$PWD/$out ;; esac
case $out in *[$'\n':]*) echo "own-folder test: refusing a path with a newline or a colon" >&2; exit 2 ;; esac   # a folder of OUT goes into PATH
mkdir -p "$out"; top=$(mktemp -d "$out/own-folder.XXXXXX"); trap 'chmod -R u+rwx "$top"; rm -rf "$top"' EXIT
bad=0
verdict() { if [ "$2" = "$3" ]; then echo "ok   $1: $3"; else echo "FAIL $1: $3, wanted $2"; bad=1; fi; }
state() { (cd "$1" && find . -printf '%p %y %m %l %T@\n' | LC_ALL=C sort); }
kept() { [ "$(state "$1")" = "$2" ] && echo unchanged || echo changed; }
count() { [ -d "$1" ] || { echo "no folder, 0"; return; }; find "$1" -mindepth 1 -maxdepth 1 -printf x | wc -c; }   # our folder must still be there

# A caller: it ends with 7 if new_folder refuses. Else it fills the folder, runs TEST_SWAP and cleans up.
cat > "$top/caller" <<'EOF2'
set -euo pipefail
. "$TEST_SCRIPTS/own-folder.sh"
if shopt -qo posix; then echo posix; else echo plain; fi > "$TEST_CASE/mode"
new_folder "$1" || { echo refused; exit 7; }
: > "$folder/file"; : > "$folder/.hidden"; mkdir "$folder/sub"; : > "$folder/sub/"$'odd\nname'
echo "$folder" > "$TEST_CASE/path"
eval "${TEST_SWAP:-}"
drop_folder "$folder_fd" "$folder"
echo dropped
EOF2
# A stand-in for mktemp: the folder is moved away as soon as it is made, and something else takes its place.
mkdir "$top/bin"; cat > "$top/bin/mktemp" <<'EOF2'
#!/usr/bin/env bash
PATH=$TEST_PATH; made=$(mktemp "$@") || exit; echo "$made"; mv "$made" "$TEST_CASE/away"
case $TEST_KIND in
    nothing) ;;
    file) echo mine > "$made" ;;
    "folder with a file") mv "$TEST_CASE/foreign" "$made" ;;
    "folder without read permission") mv "$TEST_CASE/foreign" "$made"; chmod 300 "$made" ;;
    "link to a folder with a file") ln -s "$TEST_CASE/foreign" "$made" ;;
    "link to a file") ln -s "$TEST_CASE/foreign/keep" "$made" ;;
    "link to nothing") ln -s "$TEST_CASE/none" "$made" ;;
    *) echo "stand-in for mktemp: $TEST_KIND" >&2; exit 9 ;;
esac
EOF2
mkdir "$top/nofind"; printf '%s\n' '#!/usr/bin/env bash' 'exit 1' > "$top/nofind/find"; chmod +x "$top/bin/mktemp" "$top/nofind/find"
export TEST_SCRIPTS=$scripts TEST_PATH=$PATH
number=0
new_case() { number=$((number + 1)); export TEST_CASE=$top/$number; mkdir -p "$TEST_CASE/in" "$TEST_CASE/foreign"; echo mine > "$TEST_CASE/foreign/keep"; before=$(state "$TEST_CASE/foreign"); }
start() {   # HOW COMMAND [ARGUMENT...]: its output on one line, and its exit status
    local how=$1 status=0; shift
    case $how in
        plain) bash "$@" ;;
        POSIXLY_CORRECT) POSIXLY_CORRECT=1 bash "$@" ;;
        --posix) bash --posix "$@" ;;
    esac > "$TEST_CASE/log" 2> "$TEST_CASE/errors" || status=$?
    echo "$(tr '\n' ' ' < "$TEST_CASE/log")exit $status"
}
caller() { start "$1" "$top/caller" "${2:-$TEST_CASE/in/own.XXXXXX}"; }

kinds=(nothing file "folder with a file" "link to a folder with a file" "link to a file" "link to nothing")
[ "$(id -u)" = 0 ] || kinds+=("folder without read permission")   # root can read it
for how in plain POSIXLY_CORRECT --posix; do
    mode=posix; [ $how != plain ] || mode=plain
    new_case; verdict "$how: a new folder, filled and dropped" "dropped exit 0" "$(caller $how)"
    verdict "$how: the shell" $mode "$(cat "$TEST_CASE/mode")"; verdict "$how: what is left" 0 "$(count "$TEST_CASE/in")"
    new_case; verdict "$how: mktemp fails" "refused exit 7" "$(caller $how "$TEST_CASE/none/own.XXXXXX")"
    new_case; verdict "$how: the folder cannot be listed" "refused exit 7" "$(PATH="$top/nofind:$PATH" caller $how)"
    for kind in "${kinds[@]}"; do
        new_case; verdict "$how: replaced before it is opened: $kind" "refused exit 7" "$(TEST_KIND=$kind PATH="$top/bin:$PATH" caller $how)"
        now=$TEST_CASE/foreign
        case $kind in "folder "*) now=$(echo "$TEST_CASE/in"/own.*) ;; esac
        [ "$kind" != "folder without read permission" ] || { chmod --reference="$TEST_CASE/in" "$now"; }
        verdict "$how: the folder of somebody else" unchanged "$(kept "$now" "$before")"
        [ "$kind" != file ] || verdict "$how: the file of somebody else" mine "$(cat "$TEST_CASE/in"/own.*)"
    done
    # During the run: drop_folder empties our folder, wherever it is, and removes nothing else.
    new_case; verdict "$how: moved away during the run" "dropped exit 0" "$(TEST_SWAP='mv "$folder" "$TEST_CASE/away"' caller $how)"
    verdict "$how: our folder" "0 entries" "$(count "$TEST_CASE/away") entries"
    new_case; verdict "$how: another folder in its place during the run" "dropped exit 0" "$(TEST_SWAP='mv "$folder" "$TEST_CASE/away"; mv "$TEST_CASE/foreign" "$folder"' caller $how)"
    verdict "$how: our folder" "0 entries" "$(count "$TEST_CASE/away") entries"; verdict "$how: the other folder" unchanged "$(kept "$(cat "$TEST_CASE/path")" "$before")"
    new_case; verdict "$how: a link to another folder in its place during the run" "dropped exit 0" "$(TEST_SWAP='mv "$folder" "$TEST_CASE/away"; ln -s "$TEST_CASE/foreign" "$folder"' caller $how)"
    verdict "$how: our folder" "0 entries" "$(count "$TEST_CASE/away") entries"; verdict "$how: the other folder" unchanged "$(kept "$TEST_CASE/foreign" "$before")"
    new_case; verdict "$how: a link to our own folder in its place during the run" "dropped exit 0" "$(TEST_SWAP='mv "$folder" "$TEST_CASE/away"; ln -s "$TEST_CASE/away" "$folder"' caller $how)"
    verdict "$how: our folder, and the link" "0 entries, $TEST_CASE/away" "$(count "$TEST_CASE/away") entries, $(readlink "$(cat "$TEST_CASE/path")")"
done
[ $bad = 0 ] && echo "own-folder test: all passed"
exit $bad
