#!/usr/bin/env python3
"""Keeps USAGE.md's code in step with examples/minimal.rs (which check-with-rattle.sh compiles
and runs). Each `// --- usage: NAME` ... `// --- usage: end NAME` region of the example is the
body of the ```rust block in USAGE.md that follows the line `<!-- usage: NAME -->`.

    sync-usage.py          rewrite USAGE.md from the example
    sync-usage.py --check  exit 1 if they differ
"""
import os, re, sys, textwrap
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ex = open(os.path.join(here, "examples/minimal.rs")).read()
regions = {m.group(1): textwrap.dedent(m.group(2)).strip("\n")
           for m in re.finditer(r"// --- usage: (\w+)\n(.*?)\n\s*// --- usage: end \1", ex, re.S)}
path = os.path.join(here, "USAGE.md")
doc = open(path).read()
def fill(m):
    name = m.group(1)
    if name not in regions:
        sys.exit("USAGE.md names a region the example does not have: " + name)
    return "<!-- usage: %s -->\n```rust\n%s\n```" % (name, regions[name])
new = re.sub(r"<!-- usage: (\w+) -->\n```rust\n(?:[^`]*?\n)?```", fill, doc, flags=re.S)
used = set(re.findall(r"<!-- usage: (\w+) -->", doc))
if used != set(regions):
    sys.exit("regions in the example but not in USAGE.md: %s" % sorted(set(regions) - used))
if "--check" in sys.argv:
    if new != doc:
        print("USAGE.md is out of step with examples/minimal.rs: run fetch/scripts/sync-usage.py"); sys.exit(1)
    print("USAGE.md code matches examples/minimal.rs (%d regions)" % len(regions))
else:
    open(path, "w").write(new)
