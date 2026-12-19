"""new: start a crate or an app in the house layout.

    tools/agent/new crate NAME [--dir PATH]    a plain-Rattle crate `cascabel_NAME` (default PATH: NAME)
    tools/agent/new app NAME [--dir PATH]      a minimal app on the secure router (default examples/NAME)
    ... --check                                 then run tools/agent/check on it (--fast for an app)

A crate has: src/lib.rt (a type with a private field and a ghost invariant, a checking
constructor, a total function with a real contract, errors with stable codes), specs/,
proofs/, BUILD.bazel, tests/self_check.rs (counted checks), broken/ (a must-not-compile
demo with its expected error), planted.json (three bugs the verified build must refuse),
check-with-rattle.sh, PROOF-STATUS.md, USAGE.md, crates.txt and a status.json that says
nothing has been checked yet. It builds and proves as generated.

An app has: src/main.rs with its declarations at the top (schema, policy, configuration,
routes, one procedure, one channel), its self-check and review modes, crates.txt,
check-with-rattle.sh and README.md. It builds and passes its self-check as generated.

The root files (build.sh, README.md, ...) are never edited: crates.txt holds the lines the
root build.sh needs, and tools/agent/check reads them meanwhile.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import re
import sys

from .check import repo_root

TEMPLATES = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "templates")
RESERVED = {"core", "json", "ws", "server", "db", "authz", "scope", "config", "forms", "client", "examples", "tools",
            "docs", "skills", "std", "alloc", "os", "heap", "global", "access", "build"}


def render(text: str, values: dict) -> str:
    for k, v in values.items():
        text = text.replace("{{" + k + "}}", v)
    left = re.findall(r"\{\{\w+\}\}", text)
    if left:
        raise ValueError(f"unfilled placeholders {sorted(set(left))}")
    return text


def instantiate(kind: str, target: str, values: dict) -> list:
    src = os.path.join(TEMPLATES, kind)
    written = []
    for cur, _, files in os.walk(src):
        for f in sorted(files):
            if f.endswith((".pyc",)):
                continue
            p = os.path.join(cur, f)
            relp = os.path.relpath(p, src)
            dst = os.path.join(target, relp)
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            with open(p, encoding="utf-8") as fh:
                text = render(fh.read(), values)
            with open(dst, "w", encoding="utf-8") as fh:
                fh.write(text)
            if os.access(p, os.X_OK):
                os.chmod(dst, 0o755)
            written.append(relp)
    return written


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="tools/agent/new", description=__doc__.split("\n")[0],
                                 formatter_class=argparse.RawDescriptionHelpFormatter, epilog=__doc__)
    ap.add_argument("kind", choices=["crate", "app"])
    ap.add_argument("name")
    ap.add_argument("--dir", help="where to create it (default: NAME for a crate, examples/NAME for an app)")
    ap.add_argument("--root", help="the checkout (default: the one holding this tool)")
    ap.add_argument("--port", type=int, default=4900, help="an app's default PORT (default 4900)")
    ap.add_argument("--check", action="store_true", help="run tools/agent/check on the result")
    a = ap.parse_args(argv)
    if not re.fullmatch(r"[a-z][a-z0-9_]{1,30}", a.name) or a.name in RESERVED:
        print(f"new: `{a.name}` is not a usable name (lower case, digits, _; 2 to 31 characters; not {sorted(RESERVED)})", file=sys.stderr)
        return 2
    root = os.path.abspath(a.root) if a.root else repo_root(os.path.dirname(os.path.abspath(__file__)))
    if root is None or not os.path.exists(os.path.join(root, "build.sh")):
        print("new: no Cascabel checkout (build.sh) found", file=sys.stderr)
        return 2
    target = os.path.abspath(os.path.join(root, a.dir) if a.dir and not os.path.isabs(a.dir) else
                             (a.dir or os.path.join(root, a.name if a.kind == "crate" else os.path.join("examples", a.name))))
    if not target.startswith(root + "/"):
        print(f"new: {target} is not inside the checkout {root}", file=sys.stderr)
        return 2
    if os.path.exists(target) and os.listdir(target):
        print(f"new: {target} exists and is not empty; nothing written", file=sys.stderr)
        return 2
    reldir = os.path.relpath(target, root)
    values = {"name": a.name, "crate": f"cascabel_{a.name}", "dir": reldir,
              "up": os.path.relpath(root, target), "date": datetime.date.today().isoformat(), "port": str(a.port)}
    written = instantiate(a.kind, target, values)
    if a.kind == "crate":
        status = {"crate": values["crate"], "proved": [], "open": ["(not checked yet: run " + reldir + "/check-with-rattle.sh)"],
                  "tested": {}, "axioms": [], "unproved_modules": [], "verdict": "not_run",
                  "generated_by": "tools/agent/new (placeholder until tools/agent/check --write-status runs)"}
        with open(os.path.join(target, "status.json"), "w", encoding="utf-8") as fh:
            json.dump(status, fh, indent=2)
            fh.write("\n")
        written.append("status.json")
    print(f"new {a.kind} `{a.name}` in {reldir}/:")
    for w in sorted(written):
        print(f"  {reldir}/{w}")
    if a.kind == "crate":
        print(f"\nDeclared: crate {values['crate']} ({reldir}/src/lib.rt), binary {a.name}_check, Bazel target //{reldir}:{values['crate']}.")
        print(f"Next: {reldir}/check-with-rattle.sh   (or tools/agent/check {reldir} --planted --write-status)")
    else:
        print(f"\nDeclared in {reldir}/src/main.rs: schema note_def, policy, config_decl, routes, procedure note_create, channel notes.")
        print(f"Next: {reldir}/check-with-rattle.sh   (or tools/agent/check {reldir})")
    print(f"For the root build.sh, an integrator merges {reldir}/crates.txt (tools/agent/check reads it meanwhile).")
    if a.check:
        from .check import main as check_main
        args = [target, "--md"] + (["--planted", "--write-status"] if a.kind == "crate" else [])
        return check_main(args)
    return 0
