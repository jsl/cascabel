#!/usr/bin/env python3
"""Lists every function of the pure crate (src/*.rt) that carries a contract (`requires` or
`ensures`), and every type with a ghost invariant, as JSON: ["line::push_text", "metric::Buckets::observe",
"ghost line::Line", ...]; with --uncovered, the public functions that have no contract. Used by prove.sh to write status.json from the build's result."""
import json, os, re, sys
src = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "src")
uncovered = "--uncovered" in sys.argv   # public functions with no contract (proved safe only)
out = []
for name in sorted(os.listdir(src)):
    if not name.endswith(".rt"):
        continue
    module = name[:-3]
    text = open(os.path.join(src, name)).read()
    owner = None
    lines = text.splitlines()
    for i, line in enumerate(lines):
        m = re.match(r"impl(?:<[^>]*>)? (?:\w+ for )?(\w+)", line)
        if m:
            owner = m.group(1)
        if line.startswith("}"):
            owner = None
        m = re.match(r"\s*(?:pub(?:\(crate\))? )?fn (\w+)", line)
        if m:
            head = []
            for later in lines[i:i + 20]:
                head.append(later)
                if later.strip() == "{" or later.rstrip().endswith("{"):
                    break
            path = "::".join([module] + ([owner] if owner and line.startswith("    ") else []) + [m.group(1)])
            has = re.search(r"\b(requires|ensures)\b", "\n".join(head)) is not None
            public = re.match(r"\s*pub fn", line) is not None
            if has and not uncovered:
                out.append(path)
            if uncovered and public and not has:
                out.append(path)
        m = re.match(r"pub struct (\w+)", line)
        if m and not uncovered:
            body = text[text.index(line):].split("\n}", 1)[0]
            if "ghost " in body:
                out.append("ghost " + module + "::" + m.group(1))
print(json.dumps(out))
