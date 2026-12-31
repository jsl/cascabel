#!/usr/bin/env bash
# The verified build of targets of this checkout, for the check scripts of the libraries:
#   tools/evidence/proved-build.sh MODULE LOG TARGET...
# MODULE is a Bazel module that has the folders of this checkout, as links or as unchanged copies, or the checkout
# itself. LOG gets what Bazel says, and LOG.sources gets both the source digests (sources.py) and the SHA-256 of LOG:
# before a script writes the result into a file, it runs `sources.py check LOG.sources`. Only a successful build gets
# LOG.sources and a final exit record in LOG. BAZEL is the program (default bazel).
#
#   exit 0  proved: Bazel exits 0, says of every TARGET that it was built, and lists a proof of it and of each crate below
#   exit 1  Bazel refused the build, or failed
#   exit 2  no proof ran: no Bazel, no module, a module with other sources, a bazelrc that asks for less, a crate whose
#           proof is off (proved = False or proves_on_build = False), overlapping writer on LOG, or a source that
#           changed while Bazel ran
set -euo pipefail
unset CDPATH   # it could lead the next line into another checkout
root=$(cd "$(dirname "$0")/../.." && pwd)
[ $# -ge 3 ] || { echo "usage: proved-build.sh MODULE LOG TARGET..." >&2; exit 2; }
module=$1 log=$2; shift 2
case $PWD/$0/$module/$log in *$'\n'*) echo "proved-build.sh: refusing a path with a newline" >&2; exit 2 ;; esac   # $(pwd) drops one at the end and names the folder beside it
none() { echo "no proof ran: $1" >&2; exit 2; }
# One run at a time for a LOG. The lock is a file of its own that nothing removes: a lock on a removed file keeps
# nobody out. Bazel writes to a file of this run, which takes the name LOG only when it is complete, and LOG.sources
# records the SHA-256 of LOG so LOG and LOG.sources are always a verified pair from one run.
mkdir -p -- "$(dirname -- "$log")" || none "cannot make log directory for $log"
exec 9>>"$log.lock" || none "cannot open $log.lock"
python3 -B -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)' 2>/dev/null ||
    none "another run is writing $log"
rm -f -- "$log.sources" "$log"   # of an earlier run, safely inside the lock
mine=$(mktemp -- "$log.XXXXXXXX") || none "cannot create a log beside $log"
pending=
trap 'rm -f -- "$pending"; [ ! -e "$mine" ] || mv -fT -- "$mine" "$log"' EXIT   # a failure leaves its log, never LOG.sources
bazel=$(command -v -- "${BAZEL:-bazel}") || none "no Bazel at ${BAZEL:-bazel}"
case $bazel in /*) ;; */*) bazel=$PWD/$bazel ;; esac   # it is started in the module
[ -f "$module/MODULE.bazel" ] || none "no Bazel module at $module"
# no_sources DIR: DIR has no source file, except in Bazel packages of its own: Bazel fails if it needs one that is missing
no_sources() { [ -z "$(find "$1" -type d -exec test -e {}/BUILD.bazel \; -prune -o \( -name '*.rt' -o -name '*.rs' -o -name '*.antt' -o -name '*.bazel' -o -name '*.bzl' \) -print -quit)" ]; }
# same PATH: PATH in the module is that of this checkout: the same file or folder, or a copy in which
# no file differs, none is added, and no source file of a package that is there is missing (names that begin with a
# dot, and the status.json files, are not compared)
same() {
    local entry
    [ ! "$module/$1" -ef "$root/$1" ] || return 0
    [ "${1##*/}" != status.json ] || [ -d "$module/$1" ] || return 0   # the checks write it, and nothing is built from it
    if [ -d "$module/$1" ] && [ ! -L "$module/$1" ] && [ -d "$root/$1" ]; then
        for entry in "$module/$1"/*; do
            { [ ! -e "$entry" ] && [ ! -L "$entry" ]; } || same "$1/${entry##*/}" || return 1
        done
        for entry in "$root/$1"/*; do   # the module may lack a report or a log, not what Bazel builds from
            case $entry in *.rt|*.rs|*.antt|*.bazel|*.bzl) [ -e "$module/$1/${entry##*/}" ] || return 1 ;; esac
            { [ ! -d "$entry" ] || [ -d "$module/$1/${entry##*/}" ]; } || no_sources "$entry" || return 1
        done
    else
        [ -f "$module/$1" ] && [ -f "$root/$1" ] && cmp -s "$module/$1" "$root/$1"
    fi
}
folders=()
for folder in "$root"/*/; do
    folder=${folder%/}; folder=${folder##*/}
    case $folder in build|bazel-*) continue ;; esac   # what Bazel made
    { [ ! -e "$module/$folder" ] && [ ! -L "$module/$folder" ]; } || folders+=("$folder")
done
[ ${#folders[@]} != 0 ] || none "$module has no folder of $root"
unchanged() { local folder; for folder in "${folders[@]}"; do same "$folder" || none "$module/$folder is not $root/$folder$1"; done; }
pending=$(mktemp -- "$log.sources.XXXXXXXX") || none "cannot create a source list"
"${PYTHON:-python3}" -B "$root/tools/evidence/sources.py" save "$pending" "${folders[@]}" || none "the sources cannot be listed"
unchanged ""
# unproved TARGET: the crates that Bazel built for TARGET without a proof, a line for each. Bazel says "up-to-date" of
# them too. Below that line it lists the files that this build made: for TARGET and each crate below it the .rtb, and the
# .typing only if the build asked for its proof (it is the last step). So this holds however a BUILD file turned it off.
unproved() {
    local own=/${1#//}
    LC_ALL=C target="Target $1 up-to-date:" own=${own/:/\/} awk '
        $0 == ENVIRON["target"] { on = 1; next }
        !/^  / { on = 0 }
        on && sub(/\.rtb$/, "") { crate[substr($0, 3)] }
        on && sub(/\.typing$/, "") { proof[substr($0, 3)] }
        END {
            own = ENVIRON["own"]
            for (c in crate) {
                name = c; sub(/^.*(bazel-bin|\/bazel-out\/[^\/]*\/bin)\//, "", name)
                if (!(c in proof)) print name
                if (substr(c, length(c) - length(own) + 1) == own) found = 1
            }
            if (!found) print substr(own, 2) " (Bazel built something else for it)"
        }' "$mine"
}
# A bazelrc can ask for less than the proof, or for no build at all, and Bazel still exits 0.
status=0
(cd "$module" && "$bazel" build --color=no --curses=no --build --build_tag_filters= --nobuild_tests_only --run_validations \
    --output_groups=default --show_result=$# "$@") 9>&- > "$mine" 2>&1 || status=$?
"${PYTHON:-python3}" -B "$root/tools/evidence/sources.py" check "$pending" || none "a source changed while Bazel ran"   # also after a failure: it may be of that change
unchanged " any more"
[ $status = 0 ] || { echo "bazel build $*: exit $status (see $log)" >&2; exit 1; }
for target; do
    grep -qaF "Target $target up-to-date:" "$mine" || none "Bazel exits 0 without building $target (see $log and your bazelrc files)"
    open=$(unproved "$target" | sort) || none "cannot read what Bazel built for $target"
    [ -z "$open" ] || none "Bazel built $target without a proof of ${open//$'\n'/, } (see $log, and proved and proves_on_build in BUILD.bazel)"
done
printf '\nproved-build.sh: bazel build exited 0\n' >> "$mine" || none "cannot record the build result"
"${PYTHON:-python3}" -B "$root/tools/evidence/sources.py" bind "$pending" "$mine" || none "cannot bind the log digest"
mv -fT -- "$mine" "$log" || none "cannot save the log"
mv -fT -- "$pending" "$log.sources" || none "cannot save the source list"
