#!/usr/bin/env bash
# Tests cpu-lifecycle.sh itself: after a good run, a build step that fails must fail the next run in
# the same OUT, whatever the good run left there. Each failing step is one that later steps could
# hide by using what the good run built.
# Also: what is in OUT stays as it is, even a folder with a name that the script uses or the compiler checkout itself.
# Usage: scripts/test-cpu-lifecycle.sh OUT [RATTLE_CHECKOUT]   (as cpu-lifecycle.sh; works in a new folder in OUT)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: test-cpu-lifecycle.sh OUT [RATTLE_CHECKOUT]}
real=$(realpath "${2:-${RATTLE_CHECKOUT:?}}")
mkdir -p "$out"; out=$(mktemp -d "$out/lifecycle-test.XXXXXX"); trap 'rm -rf "$out"' EXIT
# The checkout is OUT/rattle of the runs below: a name that the script uses for its own files.
mkdir -p "$out/run/rattle/build" "$out/bin" "$out/run/c-plain"
ln -s "$real/library" "$out/run/rattle/library"
echo "not yours" > "$out/run/c-plain/notes"; echo "not yours" > "$out/run/rattle-build.log"
# A compiler and a cc that fail for the one step named in BREAK.
cat > "$out/run/rattle/build/rattle" <<EOF
#!/usr/bin/env bash
name=; for ((i = 1; i < \$#; i++)); do [ "\${!i}" = --crate-name ] && { j=\$((i + 1)); name=\${!j}; }; done
[ "\${BREAK:-}" = "\$1 \$name" ] && { echo "planted failure: \$BREAK" >&2; exit 1; }
exec "$real/build/rattle" "\$@"
EOF
cat > "$out/bin/cc" <<EOF
#!/usr/bin/env bash
[ -n "\${BREAK:-}" ] && [ "\${BREAK#cc }" = "\$(basename "\${!#}")" ] && { echo "planted failure: \$BREAK" >&2; exit 1; }
exec "$(command -v cc)" "\$@"
EOF
chmod +x "$out/run/rattle/build/rattle" "$out/bin/cc"
run() { PATH="$out/bin:$PATH" BREAK=$1 "$here/scripts/cpu-lifecycle.sh" "$out/run" "$out/run/rattle" > "$out/log" 2>&1; }
others() { (cd "$out/run" && find . -path "./lifecycle.*" -prune -o \( -type f -o -type l \) -print | LC_ALL=C sort | while read -r f; do [ -L "$f" ] && echo "$f -> $(readlink "$f")" || sha256sum "$f"; done); }
before=$(others)
run "" || { cat "$out/log"; echo "FAIL: the good run"; exit 1; }
grep -q '^PASS Rattle fault control' "$out/log" || { cat "$out/log"; echo "FAIL: the good run skipped its Rattle part"; exit 1; }
cat "$out/log"
[ -z "$(find "$out/run" -maxdepth 1 -name "lifecycle.*")" ] || { echo "FAIL: a good run left its folder"; exit 1; }
for step in "object std" "interface fcos_native" "bodies fcos_native" "object fcos_native" "object fde_life" \
            "imports fde_life" "cc fcos_engine.o" "cc fdr_shim.o" "cc image" "link fde_life"; do
    if run "$step"; then echo "FAIL: passed although \"$step\" failed"; exit 1; fi
    if ! grep -q '^FAIL Rattle build' "$out/log" || ! grep -q "planted failure: $step" "$out/log" || grep -q '^PASS Rattle' "$out/log"; then
        cat "$out/log"; echo "FAIL: \"$step\" was not reported as a failed build"; exit 1
    fi
    echo "refused after a good run: $step"
done
[ "$(others)" = "$before" ] && [ "$(wc -l <<<"$before")" = 4 ] || { echo "FAIL: a run changed other files in OUT"; diff <(echo "$before") <(others); exit 1; }
echo "other files in OUT, among them the compiler checkout: unchanged"
echo "cpu-lifecycle test: all passed"
