#!/usr/bin/env bash
# Checks that every foreign declaration in src/ffi.rt has the C type of its definition.
#
# Neither Rattle nor the linker compares an import's declaration with the C function it names:
# a wrong parameter type links and then misbehaves. This script writes one C prototype for each
# import of src/ffi.rt, by the rule Rattle's FFI lowering follows (a slice is a pointer then a
# length, `&mut u64` is a pointer), and compiles those prototypes in one translation unit with
# c/cascabel_sqlite.c and the vendored sqlite3.h. A C compiler refuses a declaration whose type
# conflicts with an earlier one, so a zero exit means all of them agree. It also requires the
# imports to be exactly SQLITE_AXIOMS of axioms.bzl, and compiles the file a second time without
# CASCABEL_SQLITE_HEADER, so that the SQLite prototypes copied into it for the system-library
# builds are checked against the vendored header too.
#
# Not a proof. It covers C types, not what a function does, and it trusts the type table below
# to state how Rattle passes each type (rattle/compiler/backend/abi/ffi/README.md). A type that
# is not in the table fails the check: add it only with that reference in hand.
#
#   scripts/abi-check.sh [SCRATCH]     SCRATCH defaults to ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite/abi
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite/abi}
[ -f "$here/vendor/sqlite3.h" ] || { echo "abi-check: missing $here/vendor/sqlite3.h (run scripts/fetch-sqlite.sh)" >&2; exit 2; }
mkdir -p "$scratch"
python3 -I - "$here/src/ffi.rt" "$here/axioms.bzl" "$scratch/prototypes.h" <<'PY'
import ast, re, sys
ffi, bzl, out = sys.argv[1:]
C = {"c_int": "int", "usize": "size_t", "u64": "uint64_t", "i64": "int64_t", "f64": "double",
     "&mut u64": "uint64_t *", "&[u8]": "const uint8_t *, size_t", "&mut [u8]": "uint8_t *, size_t"}
text = open(ffi).read()
# Every `fn` in the file must be read by the pattern below, or the check would skip it.
items = re.findall(r"^\s*pub (?:safe|unsafe) fn (\w+)\(([^)]*)\) -> ([^\n;{]+?)\s*;?\s*$", text, re.M)
assert len(items) == len(re.findall(r"\bfn\s+\w+\s*\(", text)), "a declaration in ffi.rt was not understood"
names = [name for name, _, _ in items]
assert len(names) == len(set(names)), "repeated import"
tree = ast.parse(open(bzl).read())
axioms = [ast.literal_eval(n.value) for n in tree.body
          if isinstance(n, ast.Assign) and n.targets[0].id == "SQLITE_AXIOMS"][0]
assert sorted(axioms) == sorted("db_sqlite::ffi::" + n for n in names), "ffi.rt and SQLITE_AXIOMS differ"
lines = []
for name, args, ret in items:
    types = [arg.split(": ", 1)[1].strip() for arg in args.split(", ") if arg.strip()]
    for t in types + [ret]:
        assert t in C, f"{name}: no reviewed C type for `{t}`"
    lines.append(f"extern {C[ret]} {name}({', '.join(C[t] for t in types) or 'void'});")
open(out, "w").write("\n".join(lines) + "\n")
print(f"abi-check: {len(lines)} declarations of src/ffi.rt, the same names as SQLITE_AXIOMS")
PY
for mode in header fallback; do
    {
        [ "$mode" = header ] && echo '#define CASCABEL_SQLITE_HEADER'
        echo "#include \"$here/c/cascabel_sqlite.c\""
        # In fallback mode the file declares SQLite's functions itself. Check those too.
        echo '#include "sqlite3.h"'
        echo "#include \"$scratch/prototypes.h\""
    } > "$scratch/abi-$mode.c"
    cc -std=c11 -fsyntax-only -Wall -Wextra -Werror -I"$here/vendor" "$scratch/abi-$mode.c"
    echo "abi-check: compatible with c/cascabel_sqlite.c and vendor/sqlite3.h ($mode prototypes)"
done
