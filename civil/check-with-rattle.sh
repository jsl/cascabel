#!/usr/bin/env bash
# Builds civil's three crates and its binaries with the real Rattle compiler, unproved
# (`rattle build --unproved`: types and linearity checked, contracts not), then runs everything:
# the self-check (with the Python reference sweep when python3 has zoneinfo), the example, the
# must-not-compile demos under broken/, and writes status.json from the real results.
#
#   OUT=/some/scratch/dir civil/check-with-rattle.sh
#
# RATTLE           the compiler (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle)
# RATTLE_CHECKOUT  its checkout's rattle folder (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle})
# OUT              where to write (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-civil/out); never in the checkout
# PROOF=1          also the verified build and the planted bugs, in the module LANE_MODULE; the check fails if they do
# Pattern: the root build.sh (per-crate interface/bodies/object, std built once per compiler).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)   # -P: also when it is started through the link in the module
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
RATTLE=${RATTLE:-$checkout/build/rattle}
lib=$checkout/library
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-civil/out}
crates=$out/crates
mkdir -p "$crates"
LIBRARY_CRATES=core,os,access,heap,global,alloc,std
STD_NAMES="core os access heap global alloc std"

# NAME ROOT DIRECT-DEPENDENCY... in dependency order (as in civil/crates.txt).
CRATES=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "heap $lib/heap/src/lib.rt core access os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "cascabel_json $root/json/src/lib.rt core std"
    "cascabel_civil $here/src/lib.rt core std"
    "cascabel_civil_tz $here/tz/src/lib.rt core std cascabel_civil"
    "cascabel_civil_shell $here/shell/src/lib.rs core std cascabel_json cascabel_civil cascabel_civil_tz"
)
declare -A ROOT DEPS CLOSURE
for line in "${CRATES[@]}"; do
    read -r name r deps <<< "$line"
    ROOT[$name]=$r; DEPS[$name]=${deps:-}
    closure=""; for d in ${deps:-}; do closure+=" $d ${CLOSURE[$d]}"; done
    CLOSURE[$name]=$(tr ' ' '\n' <<< "$closure" | awk 'NF && !seen[$0]++' | tr '\n' ' ')
done

step_crate() {
    local name=$1 d objects=()
    # Match build --unproved while reading source, as in ../build.sh.
    local front=(--lossy-casts "$name")
    [[ " $STD_NAMES " == *" $name "* ]] || front+=(--checks "$name")
    for d in ${DEPS[$name]}; do front+=(--interface "$crates/$d.rti" --codegen-interface "$crates/$d.rtc"); done
    local common=(--library-crates "$LIBRARY_CRATES" --crate-name "$name")
    "$RATTLE" interface "${common[@]}" --output "$crates/$name.rti" --codegen-output "$crates/$name.rtc" "${front[@]}" "${ROOT[$name]}"
    "$RATTLE" bodies "${common[@]}" --output "$crates/$name.rtb" --export-output "$crates/$name.rtg" "${front[@]}" "${ROOT[$name]}"
    if [[ " $STD_NAMES " == *" $name "* ]]; then
        for d in ${CLOSURE[$name]}; do objects+=("$crates/$d.rtb"); done
        "$RATTLE" object "${common[@]}" -O3 --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
    else
        for d in ${CLOSURE[$name]}; do objects+=("$crates/$d.rtg"); done
        "$RATTLE" object "${common[@]}" --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
    fi
}

# link NAME ROOT DIRECT-DEPS...: one binary against the stepped crates.
link() {
    local name=$1 r=$2; shift 2
    local want=" " d args=() spec="$name=$r"
    for d in "$@"; do want+="$d ${CLOSURE[$d]} "; spec+=",$d"; done
    for line in "${CRATES[@]}"; do n=${line%% *}; [[ $want == *" $n "* ]] && args+=("$n=$crates/$n.rti"); done
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$name" --output "$out/$name" \
        --library-crates "$LIBRARY_CRATES" "${args[@]}" "$spec"
}

stamp="$(stat -L -c '%s %Y' "$RATTLE") $RATTLE --lossy-casts $(find "$lib" -name '*.rt' -o -name '*.rs' | sort | xargs cat | cksum)"
if [ "$(cat "$crates/std.stamp" 2>/dev/null)" != "$stamp" ]; then
    echo "== standard library crates (once per compiler and library)"
    rm -f "$crates/std.stamp"
    for name in $STD_NAMES; do step_crate "$name"; done
    echo "$stamp" > "$crates/std.stamp"
fi
for name in ${ONLY_CRATES:-cascabel_json cascabel_civil cascabel_civil_tz cascabel_civil_shell}; do
    echo "== crate $name"
    step_crate "$name"
done
[ -n "${ONLY_CRATES:-}" ] && exit 0

echo "== link civil_check"
link civil_check "$here/tests/self_check.rs" core std cascabel_json cascabel_civil cascabel_civil_tz cascabel_civil_shell
echo "== link civil_example"
link civil_example "$here/examples/meeting.rs" core std cascabel_json cascabel_civil cascabel_civil_tz cascabel_civil_shell

echo "== USAGE.md quotes examples/meeting.rs exactly"
python3 - "$here" <<'PY'
import sys
here = sys.argv[1]
if open(here + "/examples/meeting.rs").read() not in open(here + "/USAGE.md").read():
    sys.exit("FAIL: USAGE.md does not quote examples/meeting.rs exactly")
PY

echo "== run civil_example"
"$out/civil_example" | tee "$out/example.log"
grep -q "local_time_skipped" "$out/example.log" || { echo "FAIL: the example did not refuse a skipped time" >&2; exit 1; }

echo "== run civil_check"
if python3 -I -c 'import zoneinfo; zoneinfo.ZoneInfo("Europe/Madrid")' 2> /dev/null; then
    python3 -I "$here/tests/reference.py" "$out/civil-reference.txt"
    "$out/civil_check" "$out/civil-reference.txt" | tee "$out/check.log"
else
    echo "(no python3 zoneinfo: running without the reference sweep)"
    "$out/civil_check" | tee "$out/check.log"
fi

echo "== what must not compile (civil/broken)"
refuse() {   # FILE PATTERN
    local file=$1 pattern=$2 args=()
    for line in "${CRATES[@]}"; do n=${line%% *}; args+=("$n=$crates/$n.rti"); done
    if "$RATTLE" build --unproved --crate-name demo --output "$out/demo" --library-crates "$LIBRARY_CRATES" \
        "${args[@]}" "demo=$here/broken/$file,core,std,cascabel_civil,cascabel_civil_tz" > "$out/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted civil/broken/$file" >&2; exit 1
    fi
    grep -qF -- "$pattern" "$out/demo.log" || { echo "FAIL: civil/broken/$file: expected an error with: $pattern" >&2; cat "$out/demo.log" >&2; exit 1; }
    echo "civil/broken/$file: refused ($(grep -m1 '^error' "$out/demo.log"))"
    broken_refused=$((broken_refused + 1))
}
broken_refused=0
refuse forge_date.rs '`Date` has no visible field `days`'
refuse local_as_instant.rs 'expected `Instant`, found `DateTime`'
refuse ignore_gap.rs 'cover `LocalResult::Gap`'
refuse forge_zone.rs '`Zone` has no visible field `name`'
echo "$broken_refused" > "$out/broken.count"

echo "== specs, standalone"
"$here/scripts/check-specs.sh" > "$out/specs.log" 2>&1 || { cat "$out/specs.log"; exit 1; }
tail -1 "$out/specs.log"

# The verdict (PROOF=1): the verified build of both proved crates, and the planted bugs. Each
# needs a lane module (see PROOF-STATUS.md); without PROOF=1 nothing is written down as proved.
if [ "${PROOF:-0}" = 1 ]; then
    echo "== bazel build (the verdict), from ${LANE_MODULE:?set LANE_MODULE}"
    rm -f "$out/mutate.log"   # proved-build.sh owns proof.log and proof.log.sources under proof.log.lock
    proof=0; "$root/tools/evidence/proved-build.sh" "$LANE_MODULE" "$out/proof.log" //civil:cascabel_civil //civil/tz:cascabel_civil_tz || proof=$?
    [ $proof != 2 ] || { echo "FAIL: no proof ran, so status.json is not written" >&2; exit 1; }
    mutate=0   # after a failed build no refusal counts, and status.py writes down that nothing is proved
    [ $proof != 0 ] || python3 "$here/scripts/mutate.py" > "$out/mutate.log" 2>&1 || mutate=$?
    [ ! -f "$out/proof.log" ] || tail -1 "$out/proof.log"
    [ ! -f "$out/mutate.log" ] || tail -1 "$out/mutate.log"
    [ $mutate -le 1 ] || { echo "FAIL: the planted bugs could not be tried, so status.json is not written" >&2; exit 1; }
fi
[ "${PROOF:-0}" != 1 ] || [ "$proof" != 0 ] || "${PYTHON:-python3}" "$root/tools/evidence/sources.py" check "$out/proof.log.sources" || { echo "FAIL: a source changed since the proof, so status.json is not written" >&2; exit 1; }
PROOF="${PROOF:-0}" python3 "$here/scripts/status.py" "$out"
if [ "${PROOF:-0}" = 1 ]; then
    [ "$proof" = 0 ] || { echo "FAIL: the verified build (see $out/proof.log)" >&2; exit 1; }
    [ "$mutate" = 0 ] || { echo "FAIL: the planted bugs (see $out/mutate.log)" >&2; exit 1; }
fi
