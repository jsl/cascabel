"""Rustc proxy stripper for cascabel-db crates (DESIGN.md section 8).

    python3 proxy_strip.py SRC_DIR OUT_DIR

Copies each `.rs` file unchanged and writes each `.rt` file as `.rs` after removing what only
Rattle accepts, so the logic can be compiled and tested with rustc while no Rattle compiler
exists. This is a PROXY: it says nothing about Rattle's own rules or proofs.

Removed from `.rt` files:
- `// proxy:skip-begin` .. `// proxy:skip-end` regions (impl Model blocks, prove! blocks);
- `requires` / `ensures` clauses (one line each; a clause whose braces do not balance on its
  line is removed up to the line where they do);
- lines starting with `ghost ` (ghost fields and `ghost { .. };` imports);
- the attribute lines `#[total]`, `#[never_panics]`, `#[partial]`, `#![total]`, `#![targets(..)]`;
- `Drop` from derive lists (an emptied derive is removed).
`#![allow(dead_code, unused)]` is put first in the crate root (`lib.rt`/`lib.rs`).
Subdirectories are walked recursively.
"""
import os
import re
import sys

ATTRS = ("#[total]", "#[never_panics]", "#[partial]", "#![total]")


def balance(text):
    return text.count("{") - text.count("}")


def strip_rt(lines):
    kept = []
    skipping = False
    pending = 0  # unbalanced braces of a multi-line clause being removed
    for line in lines:
        s = line.strip()
        if skipping:
            if s == "// proxy:skip-end":
                skipping = False
            continue
        if s == "// proxy:skip-begin":
            skipping = True
            continue
        if pending > 0:
            pending += balance(s)
            continue
        if re.match(r"(requires|ensures)\b", s):
            pending = max(0, balance(s))
            continue
        if s.startswith("ghost "):
            continue
        if s in ATTRS or s.startswith("#![targets"):
            continue
        m = re.match(r"^(\s*)#\[derive\((.*)\)\]\s*$", line)
        if m:
            names = [n.strip() for n in m.group(2).split(",") if n.strip() and n.strip() != "Drop"]
            if not names:
                continue
            line = "%s#[derive(%s)]" % (m.group(1), ", ".join(names))
        kept.append(line.rstrip("\n"))
    if skipping:
        raise SystemExit("proxy_strip: unterminated proxy:skip-begin")
    return kept


def main():
    src, out = sys.argv[1], sys.argv[2]
    for root, _dirs, files in os.walk(src):
        rel = os.path.relpath(root, src)
        target = os.path.join(out, rel) if rel != "." else out
        os.makedirs(target, exist_ok=True)
        for name in sorted(files):
            path = os.path.join(root, name)
            if name.endswith(".rt"):
                kept = strip_rt(open(path, encoding="utf-8").read().splitlines())
                base = name[:-3] + ".rs"
            elif name.endswith(".rs"):
                kept = open(path, encoding="utf-8").read().splitlines()
                base = name
            else:
                continue
            if rel == "." and base == "lib.rs":
                kept.insert(0, "#![allow(dead_code, unused)]")
            with open(os.path.join(target, base), "w", encoding="utf-8") as f:
                f.write("\n".join(kept) + "\n")


if __name__ == "__main__":
    main()
