"""build: the unproved build of one folder (its crates.txt, or build.sh's entries under it),
the way the root build.sh does it. Prints one line per step; diagnostics as JSON with --json.

    tools/agent/build DIR [--only NAME] [--json]

OUT (or CASCABEL_AGENT_OUT) is the output folder (default ROOT/build/agent); never /tmp.
Exit status: 0 built, 1 a step failed, 2 usage or environment error.
"""

from __future__ import annotations

import argparse
import json
import os
import sys

from . import rattlebuild as rb
from .check import DEFAULT_CHECKOUT, out_dir, rel, repo_root


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="tools/agent/build", description=__doc__.split("\n")[0])
    ap.add_argument("dir")
    ap.add_argument("--only", action="append", default=[])
    ap.add_argument("--json", action="store_true")
    a = ap.parse_args(argv)
    root = repo_root(a.dir)
    if root is None or not os.path.isdir(a.dir):
        print(f"build: {a.dir} is not a folder inside a Cascabel checkout", file=sys.stderr)
        return 2
    out = out_dir(root)
    r = rb.build(root, os.path.abspath(a.dir), out, os.environ.get("RATTLE_CHECKOUT") or DEFAULT_CHECKOUT, a.only)
    for x in r["table"].ignored:
        print(f"build: {rel(x['file'], root)}:{x['line']}: `{x['text']}` does nothing: {x['why']}", file=sys.stderr)
    if a.json:
        print(json.dumps({"status": r["status"], "binaries": r["binaries"], "crates": r["crates"], "out": out,
                          "diagnostics": r["diagnostics"]}, indent=2, ensure_ascii=False))
    else:
        for c in r["commands"]:
            print(f"{'ok  ' if c['exit'] == 0 else 'FAIL'} {c['what']} ({c['seconds']} s)")
            if c["exit"] != 0:
                print(c["output"].rstrip())
        for b in r["binaries"]:
            print(f"built {os.path.join(out, b)}")
        print(f"build: {r['status']}" + (f" ({r.get('reason')})" if r.get("reason") else ""))
    return 0 if r["status"] == "passed" else (2 if r["status"] == "error" else 1)
