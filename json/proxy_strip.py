# Turns plain-Rattle src/lib.rt into Rust for the rustc PROXY check (check-with-rustc.sh).
# Not part of any Rattle build. It removes what rustc can't read: contract clauses
# (`requires`/`ensures`, also over several lines), `ghost` imports, fields and members,
# `impl Model` blocks, `#[total]`, `#![targets]`, and `Drop` in derives. It prepends a
# shim for `Vec::destroy_empty`, whose Rattle contract `requires { length self ≡ 0 }` it
# turns into a run-time assertion. Linearity, totality and proofs are NOT checked by this.
import re, sys

SHIM = """#![allow(dead_code, unused_variables, unused_mut, unused_assignments, unused_labels, clippy::all)]
// rustc-proxy shim: Rattle's `Vec::destroy_empty` frees an empty vector of linear values.
trait DestroyEmpty { fn destroy_empty(self); }
impl<T> DestroyEmpty for Vec<T> {
    fn destroy_empty(self) { assert!(self.is_empty(), "destroy_empty on a non-empty Vec"); }
}
"""

def balance(text):
    return text.count("{") - text.count("}")

lines = open(sys.argv[1]).read().split("\n")
out = []
i = 0
while i < len(lines):
    line = lines[i]
    s = line.strip()
    starts_block = (
        s.startswith(("ensures", "requires", "ghost ", "ghost{"))
        or s.startswith("impl Model for")
    )
    if starts_block:
        depth = balance(line)
        i += 1
        while depth > 0 and i < len(lines):
            depth += balance(lines[i])
            i += 1
        continue
    if s.startswith("#[total]") or s.startswith("#![targets") or s == "use core::marker::Model;":
        i += 1
        continue
    line = line.replace("#[derive(Drop, Clone)]", "#[derive(Clone)]")
    if s == "#[derive(Drop)]":
        i += 1
        continue
    out.append(line)
    i += 1
open(sys.argv[2], "w").write(SHIM + "\n".join(out))
