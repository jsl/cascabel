#!/usr/bin/env python3
"""Checks that the code block after `<!-- usage: example -->` in USAGE.md is examples/minimal.rs."""
import os, sys
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
usage = open(os.path.join(here, "USAGE.md")).read()
example = open(os.path.join(here, "examples", "minimal.rs")).read()
marker = "<!-- usage: example -->\n```rust\n"
at = usage.find(marker)
if at < 0:
    sys.exit("sync-usage: USAGE.md has no example block")
start = at + len(marker)
end = usage.find("```\n", start)
if usage[start:end] != example:
    sys.exit("sync-usage: USAGE.md's example block differs from examples/minimal.rs")
print("sync-usage: USAGE.md example is examples/minimal.rs")
