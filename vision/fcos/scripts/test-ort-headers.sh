#!/usr/bin/env bash
# Tests that a production build of the engine never uses the test double tests/fake/onnxruntime_c_api.h, whatever
# the working folder, a relative ORT_INCLUDE or the environment put in its way. The real compiler runs on the real
# engine; Rattle and the last link are stand-ins, so this needs neither ONNX Runtime nor CUDA.
# Usage: scripts/test-ort-headers.sh OUT   (OUT absolute)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: test-ort-headers.sh OUT}
case $out in /*) ;; *) echo "OUT must be absolute" >&2; exit 2;; esac
mkdir -p "$out"; work=$(mktemp -d "$out/ort-headers.XXXXXX"); trap 'rm -rf "$work"' EXIT
fake=$here/tests/fake; bad=0
mkdir -p "$work/bin" "$work/lib" "$work/good" "$work/cwd/inc" "$work/library"
# A header for production builds that leaves its name in the object.
{ grep -v 'define FCOS_ORT_TEST_DOUBLE' "$fake/onnxruntime_c_api.h"
  echo 'static const char header_mark[] __attribute__((used)) = "production-header";'; } > "$work/good/onnxruntime_c_api.h"
# Stand-ins for the two programs that gpu-check.sh compares: they write what the environment says.
cat > "$work/bin/fde_d" <<'EOF'
#!/usr/bin/env bash
[ "${8:-}" = --misuse ] || printf %s "${RATTLE_GIVES-same}" > "$7"
EOF
cat > "$work/bin/fde_bench" <<'EOF'
#!/usr/bin/env bash
printf %s "$C_GIVES" > "$7"
EOF
cat > "$work/bin/rattle" <<EOF
#!/usr/bin/env bash
while [ \$# -gt 0 ]; do
    case \$1 in --output|--export-output) case \$2 in */fde_d) cp "$work/bin/fde_d" "\$2";; *) echo made > "\$2";; esac; shift;; esac; shift
done
EOF
cat > "$work/bin/cc" <<EOF
#!/usr/bin/env bash
case "\${!#}" in image) [ -z "\${EDIT:-}" ] || echo "// edited" >> "\$EDIT"; : > image; exit 0;;
    */fde_bench) echo "REACHED the build of fde_bench"; [ -n "\${C_GIVES+x}" ] || exit 77
        cp "$work/bin/fde_bench" "\${!#}"; exit 0;; esac
"$(command -v cc)" "\$@" || exit
case "\${!#}" in fcos_engine.o) cp fcos_engine.o "$work/engine.o";; esac
EOF
chmod +x "$work/bin/"*

verdict() {   # NAME WANT GOT
    if [ "$2" = "$3" ]; then echo "ok   $1: $3"; else echo "FAIL $1: $3, wanted $2"; sed 's/^/     /' "$work/log"; bad=1; fi
}
build() {   # NAME WANT(built|refused) ORT_INCLUDE [ENV...]; runs in $work/cwd
    local name=$1 want=$2 inc=$3 got; shift 3; rm -f "$work/engine.o"
    if (cd "$work/cwd" && env "$@" PATH="$work/bin:$PATH" "$here/scripts/build-ffi.sh" "$work/bin/rattle" "$work/library" "$work/build" "$inc" "$work/lib") > "$work/log" 2>&1
    then got="built with another header"; ! grep -q production-header "$work/engine.o" || got=built
    else got="failed for another reason"; ! grep -q REFUSED "$work/log" || got=refused; fi
    if [ "$got" = refused ] && [ -e "$work/build/fde_d" ]; then got="refused, but left fde_d"; fi
    verdict "$name" "$want" "$got"
}
# gpu-check.sh must stop before it runs an fde_d that these sources did not make. "accepted": it went on to the next
# step, the build of fde_bench, where the stand-in for cc says so and stops it with its own status.
gpu() { local got status=0; PATH="$work/bin:$PATH" "$1/scripts/gpu-check.sh" "$work/build" "$work/good" "$work/lib" none none 1 1 > "$work/log" 2>&1 || status=$?
    if [ $status = 77 ] && grep -qx 'REACHED the build of fde_bench' "$work/log" && ! grep -q REFUSED "$work/log"; then got=accepted
    elif [ $status = 1 ] && grep -q 'REFUSED: .*fde_d' "$work/log" && ! grep -q REACHED "$work/log"; then got=refused
    else got="failed for another reason (exit $status)"; fi; verdict "$2" "$3" "$got"; }
place() { rm -rf "$work/cwd" "$work/build"; mkdir -p "$work/cwd/inc" "$work/build/inc"; }
good=$work/good/onnxruntime_c_api.h double=$fake/onnxruntime_c_api.h

place; build "production header" built "$work/good"
place; build "test double" refused "$fake"
place; cp "$good" "$work/cwd/"; build "test double, production header in the working folder" refused "$fake"
place; cp "$double" "$work/cwd/"; build "production header, test double in the working folder" built "$work/good"
place; cp "$good" "$work/cwd/inc/"; cp "$double" "$work/build/inc/"; build "relative folder, test double under the same name in OUT" built inc
place; cp "$double" "$work/cwd/inc/"; cp "$good" "$work/build/inc/"; build "relative folder with the test double, production header in OUT" refused inc
place; build "production header, test double in CPATH" built "$work/good" CPATH="$fake"
place; build "no header" refused "$work/lib" CPATH="$work/good"

place; build "production header again" built "$work/good"
gpu "$here" "GPU check of a new fde_d" accepted
cp -r "$here" "$work/edited"; echo "// edited" >> "$work/edited/c/fcos_post.c"
gpu "$work/edited" "GPU check after an edit without a build" refused
# The rest of gpu-check.sh, with stand-ins for both programs.
compare() { local got status=0; local name=$1 want=$2 ref=$3; shift 3
    env "$@" PATH="$work/bin:$PATH" "$here/scripts/gpu-check.sh" "$work/build" "$work/good" "$work/lib" none none 1 1 ${ref:+"$ref"} > "$work/log" 2>&1 || status=$?
    got="exit $status: $(grep -E '^(PASS|FAIL) ' "$work/log" | cut -d' ' -f1-3 | paste -sd,)"; verdict "$name" "$want" "$got"; }
compare "same output" "exit 0: PASS rattle ==,PASS misuse" "" C_GIVES=same
compare "other output" "exit 1: FAIL rattle !=,PASS misuse" "" C_GIVES=other
compare "no output from either" "exit 1: FAIL rattle !=,PASS misuse" "" C_GIVES= RATTLE_GIVES=
printf same > "$work/build/rattle.bin"
compare "a reference in OUT, still equal" "exit 0: PASS rattle ==,PASS misuse,PASS == reference" "$work/build/rattle.bin" C_GIVES=same
compare "a reference in OUT, no longer equal" "exit 1: PASS rattle ==,PASS misuse,FAIL != reference" "$work/build/rattle.bin" C_GIVES=new RATTLE_GIVES=new
echo old >> "$work/build/fde_d"; gpu "$here" "GPU check of another fde_d" refused
gpu "$work/no-such-copy" "GPU check that cannot start" "failed for another reason (exit 127)"

# A refused build leaves the last good one, which is still made from these sources.
kept() { local got=changed; [ "$(cd "$work/build" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum)" != "$before" ] || got=unchanged; verdict "$1" unchanged "$got"; }
place; build "production header, once more" built "$work/good"
# Other files in OUT, with the names of build products, are not this script's.
mkdir -p "$work/build/mine/sub"; for f in other.rti other.rto image imports.o fcos_post.o mine/sub/core.rtg; do echo "not yours" > "$work/build/$f"; done
before=$(cd "$work/build" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum)
(cd "$work/cwd" && PATH="$work/bin:$PATH" "$here/scripts/build-ffi.sh" "$work/bin/rattle" "$work/library" "$work/build" "$fake" "$work/lib") > "$work/log" 2>&1 || true
kept "files in OUT after a refused build"; gpu "$here" "GPU check after a refused build" accepted
build "a second build among other files" built "$work/good"; kept "files in OUT after a second build"
cp -r "$here" "$work/busy"
if (cd "$work/cwd" && EDIT="$work/busy/c/fcos_post.c" PATH="$work/bin:$PATH" "$work/busy/scripts/build-ffi.sh" "$work/bin/rattle" "$work/library" "$work/build" "$work/good" "$work/lib") > "$work/log" 2>&1
then verdict "a source edited during the build" refused built
elif grep -q 'REFUSED: a source changed' "$work/log"; then verdict "a source edited during the build" refused refused
else verdict "a source edited during the build" refused "failed for another reason"; fi
kept "files in OUT after an edit during the build"
# An fde_d of somebody else, and one that is a link, are not replaced.
place; echo "not yours" > "$work/build/fde_d"; before=$(cd "$work/build" && find . -type f -print0 | xargs -0 sha256sum)
build "an fde_d without fde_d.inputs" "refused, but left fde_d" "$work/good"; kept "that fde_d"
place; echo "not yours" > "$work/build/fde_d.inputs"; before=$(cd "$work/build" && find . -type f -print0 | xargs -0 sha256sum)
build "an fde_d.inputs without fde_d" refused "$work/good"; kept "that fde_d.inputs"
place; echo "not yours" > "$work/target"; : > "$work/build/fde_d"; ln -s "$work/target" "$work/build/fde_d.inputs"
build "an fde_d.inputs that is a link" "refused, but left fde_d" "$work/good"
place; echo "not yours" > "$work/target"; ln -s "$work/target" "$work/build/fde_d"; echo x > "$work/build/fde_d.inputs"
build "an fde_d that is a link" "refused, but left fde_d" "$work/good"
if [ "$(cat "$work/target")" = "not yours" ]; then verdict "the target of the link" unchanged unchanged; else verdict "the target of the link" unchanged changed; fi

# The engine refuses by itself, without any script.
compile() { local name=$1 want=$2; shift 2
    if cc -std=gnu11 -fsyntax-only "$@" "$here/c/fcos_engine.c" > "$work/log" 2>&1; then verdict "$name" "$want" built
    elif grep -q REFUSED "$work/log"; then verdict "$name" "$want" refused; else verdict "$name" "$want" "failed for another reason"; fi; }
compile "engine alone, production header" built -I "$work/good"
compile "engine alone, test double" refused -I "$fake"
compile "engine alone, test double before the production header" refused -I "$fake" -I "$work/good"
compile "engine as a CPU test, test double" built -DFCOS_CPU_TEST_BUILD -I "$fake"
compile "engine as a CPU test, production header" refused -DFCOS_CPU_TEST_BUILD -I "$work/good"
[ $bad = 0 ] && echo "ORT header test: all passed"
exit $bad
