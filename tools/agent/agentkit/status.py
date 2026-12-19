"""status: every crate's proof and test status in one table and one JSON document, read from
each crate's `status.json` (written by `tools/agent/check --write-status` or a library's own
check script) and, where there is none, from the presence of `PROOF-STATUS.md` and
`BUILD.bazel`. Nothing here runs a build: a row says what the crate's files say and when
they were generated.

    tools/agent/status                 Markdown table of every crate in the checkout
    tools/agent/status --json          the same as JSON
    tools/agent/status DIR...          only these folders

Expected keys of status.json: crate, proved, open, tested, axioms, unproved_modules.
A missing or malformed file is reported as such, never guessed.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys

from . import buildtable as bt
from . import contracts as ct
from . import hostpaths as hp
from . import verify as vf
from .check import repo_root

KEYS = ("crate", "proved", "open", "tested", "axioms", "unproved_modules")
SKIP = {".git", "build", "node_modules", "bazel-out", "samples", "fixtures", "templates"}


def candidate_dirs(root: str) -> list:
    """Crate folders: those of build.sh's CRATES (outside the Rattle library), plus every
    folder holding a status.json, PROOF-STATUS.md or crates.txt."""
    dirs = []
    try:
        table = bt.read_build_sh(root, hp.library())
        for c in table.crates.values():
            if c.root.startswith(root + "/"):
                d = os.path.dirname(c.root)
                d = os.path.dirname(d) if os.path.basename(d) == "src" else d
                dirs.append(d)
    except OSError:
        pass
    for cur, subdirs, files in os.walk(root):
        subdirs[:] = [s for s in subdirs if s not in SKIP and not s.startswith(".")]
        if {"status.json", "PROOF-STATUS.md", "crates.txt"} & set(files):
            dirs.append(cur)
    seen, out = set(), []
    for d in dirs:
        d = os.path.abspath(d)
        if d not in seen and d != root:
            seen.add(d)
            out.append(d)
    return sorted(out)


def read_one(d: str, root: str, names: dict | None = None) -> dict:
    names = names or {}
    row = {"dir": os.path.relpath(d, root), "crate": None, "source": None, "verdict": None,
           "proved": None, "open": None, "tested": None, "axioms": None, "unproved_modules": None,
           "proof_status_md": os.path.exists(os.path.join(d, "PROOF-STATUS.md")),
           "build_file": os.path.exists(os.path.join(d, "BUILD.bazel")), "problems": []}
    sj = os.path.join(d, "status.json")
    if os.path.exists(sj):
        try:
            data = json.load(open(sj, encoding="utf-8"))
        except (ValueError, OSError) as e:
            row["problems"].append(f"status.json does not parse: {e}")
            data = None
        if isinstance(data, dict):
            row["source"] = "status.json"
            missing = [k for k in KEYS if k not in data]
            if missing:
                row["problems"].append("status.json lacks " + ", ".join(missing))
            for k in KEYS:
                if k in data:
                    row[k] = data[k]
            row["verdict"] = data.get("verdict")
            row["generated"] = data.get("generated") or data.get("date")
            row["commit"] = data.get("commit")
    if row["source"] is None:
        row["source"] = "PROOF-STATUS.md" if row["proof_status_md"] else "none"
        if row["proof_status_md"]:
            text = open(os.path.join(d, "PROOF-STATUS.md"), encoding="utf-8").read()
            row["planted_refused_md"] = len(re.findall(r"^\s*REFUSED\b", text, re.M))
            row["problems"].append("no status.json: read PROOF-STATUS.md (prose; axioms and unproved modules here are from BUILD.bazel)")
        else:
            row["problems"].append("no status.json or PROOF-STATUS.md")
        if not row["build_file"]:
            row["problems"].append("no BUILD.bazel: nothing in this folder is proved")
        else:
            trust = ct.build_trust(d)
            row["axioms"], row["unproved_modules"] = trust["axioms"], trust["unproved_modules"]
            if trust["proved_false"]:
                row["problems"].append("BUILD.bazel says proved = False")
        if row["crate"] is None:
            targets = vf.targets_of(d, root)
            row["crate"] = targets[0].split(":")[-1] if targets else names.get(os.path.abspath(d))
    return row


def _count(v):
    if v is None:
        return "?"
    if isinstance(v, list):
        return str(len(v))
    return str(v)


def _tested(t):
    if not isinstance(t, dict):
        return "?" if t is None else str(t)
    return ", ".join(f"{k} {v}" for k, v in t.items())


def render_md(rows: list) -> str:
    out = ["| Folder | Crate | Source | Verdict | Proved | Open | Tested | Axioms | Unproved modules | Problems |",
           "|---|---|---|---|---|---|---|---|---|---|"]
    for r in rows:
        out.append(f"| `{r['dir']}` | {r['crate'] or '?'} | {r['source']} | {r['verdict'] or '?'} | {_count(r['proved'])} | "
                   f"{_count(r['open'])} | {_tested(r['tested'])} | {', '.join(r['axioms']) if isinstance(r['axioms'], list) and r['axioms'] else ('none' if r['axioms'] == [] else '?')} | "
                   f"{', '.join(r['unproved_modules']) if isinstance(r['unproved_modules'], list) and r['unproved_modules'] else ('none' if r['unproved_modules'] == [] else '?')} | "
                   f"{'; '.join(r['problems']) or '-'} |")
    n = sum(1 for r in rows if r["source"] == "status.json")
    out += ["", f"{len(rows)} folders; {n} with status.json. A `?` is unknown, not zero. Only a verified build is "
                "evidence: run `tools/agent/check DIR --write-status` to refresh a row."]
    return "\n".join(out) + "\n"


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="tools/agent/status", description=__doc__.split("\n")[0])
    ap.add_argument("dirs", nargs="*")
    ap.add_argument("--json", action="store_true")
    a = ap.parse_args(argv)
    root = repo_root(a.dirs[0] if a.dirs else os.getcwd()) or repo_root(os.path.dirname(os.path.abspath(__file__)))
    if root is None:
        print("status: not inside a Cascabel checkout", file=sys.stderr)
        return 2
    dirs = [os.path.abspath(d) for d in a.dirs] if a.dirs else candidate_dirs(root)
    names = {}
    try:
        for c in bt.read_build_sh(root, hp.library()).crates.values():
            d = os.path.dirname(c.root)
            names[os.path.dirname(d) if os.path.basename(d) == "src" else d] = c.name
    except OSError:
        pass
    rows = [read_one(d, root, names) for d in dirs]
    if a.json:
        print(json.dumps({"schema": "cascabel-agent-status/1", "root": root, "crates": rows}, indent=2, ensure_ascii=False))
    else:
        sys.stdout.write(render_md(rows))
    return 0
