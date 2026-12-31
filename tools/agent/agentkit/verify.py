"""The verified build, through the root `verify.sh` (called, never edited), and what its
table and per-target logs say: verdict, failed step, blocking crate, axioms, unproved
modules, and the open goals of each function."""

from __future__ import annotations

import os
import re

from . import diag
from . import hostpaths as hp
from .rattlebuild import run

_RULE = re.compile(r"\b(rattle_\w+)\s*\(\s*(?:[^()]*?)\bname\s*=\s*\"([^\"]+)\"", re.S)


def module_root(directory: str) -> str | None:
    """The nearest folder at or above DIRECTORY with both MODULE.bazel and verify.sh."""
    d = os.path.abspath(directory)
    while True:
        if os.path.exists(os.path.join(d, "MODULE.bazel")) and os.path.exists(os.path.join(d, "verify.sh")):
            return d
        parent = os.path.dirname(d)
        if parent == d:
            return None
        d = parent


def targets_of(directory: str, root: str) -> list:
    """`//PKG:NAME` for every rattle_* rule in DIRECTORY/BUILD.bazel (comments removed)."""
    p = os.path.join(directory, "BUILD.bazel")
    if not os.path.exists(p):
        return []
    with open(p, encoding="utf-8") as fh:
        text = re.sub(r"#[^\n]*", "", fh.read())
    pkg = os.path.relpath(os.path.abspath(directory), root)
    if pkg == ".":
        pkg = ""
    return [f"//{pkg}:{m.group(2)}" for m in _RULE.finditer(text) if m.group(1) != "rattle_test"]


def log_path(logs: str, target: str) -> str:
    return os.path.join(logs, target.lstrip("/").replace("/", "_").replace(":", "_") + ".log")


def run_verify(root: str, targets: list, logs: str, checkout: str, timeout: int = 3600) -> dict:
    env = dict(os.environ, LOGS=logs, VERIFY_STRICT="0")   # so any other exit than 0 says that the table is no evidence
    if not env.get("RATTLE_CHECKOUT") and not os.path.exists(os.path.join(root, ".bazelrc.user")):
        env["RATTLE_CHECKOUT"] = checkout
    os.makedirs(logs, exist_ok=True)
    r = run([os.path.join(root, "verify.sh"), *targets], cwd=root, env=env, timeout=timeout)
    rows = diag.parse_verify_table(r["output"]) if r["exit"] == 0 else []
    crates = []
    diagnostics = []
    for row in rows:
        entry = {k: row[k] for k in ("target", "verdict", "failed_step", "blocked_by", "axioms", "unproved_modules", "seconds")}
        entry["crate"] = row["target"].split(":")[-1]
        entry["log"] = log_path(logs, row["target"])
        entry["open_goals"] = {}
        if row["verdict"] in ("fails", "blocked", "not_analysed") and os.path.exists(entry["log"]):
            text = open(entry["log"], encoding="utf-8", errors="replace").read()
            ds = diag.parse_rattle(text, root, tool="rattle")
            seen = set()
            for d in ds:
                key = (d.get("function"), d["message"], d.get("file"), d.get("line"))
                if key in seen:          # the .tests crate repeats the crate's goals
                    continue
                seen.add(key)
                d["target"] = d.get("target") or row["target"]
                diagnostics.append(d)
                if d.get("goals") is not None and d.get("target", row["target"]).startswith(row["target"]):
                    fn = d["function"]
                    have = entry["open_goals"].setdefault(fn, [])
                    for g in d["goals"]:
                        if not any(h["name"] == g["name"] and h["line"] == g["line"] for h in have):
                            have.append(g)
            if not ds and row["verdict"] == "not_analysed":
                m = re.search(r"^ERROR: (.*)$", text, re.M)
                diagnostics.append({"tool": "bazel", "severity": "error", "file": None, "line": None, "column": None,
                                    "code": None, "kind": "not-analysed", "message": m.group(1) if m else "not analysed",
                                    "hint": "Bazel could not analyse the target: check its BUILD.bazel labels.",
                                    "target": row["target"], "step": "analysis"})
        crates.append(entry)
    status = "passed"
    if r["exit"] not in (0,) or not rows:
        status = "error"
    elif any(c["verdict"] not in ("proved", "built_unproved") for c in crates):
        status = "failed"
    return {"status": status, "command": r["argv"], "exit": r["exit"], "seconds": r["seconds"], "crates": crates,
            "diagnostics": diagnostics, "output": r["output"]}


def shutdown(root: str) -> dict:
    return run([hp.bazel(), "shutdown"], cwd=root, timeout=120)
