"""The unproved build, as the root `build.sh` does it, for any directory.

The standard library crates are left to `build.sh` itself (it keeps them in `$OUT/crates`
with a stamp per compiler and library), so they are built once and shared with every other
use of the same OUT. Every other crate is stepped here the way `build.sh` steps it
(`interface`, `bodies`, `object`), and binaries are linked against the `.rti` files, so a
directory that is not yet in `build.sh` (a new crate, an app, a lane's library) builds the
same way it will once its `crates.txt` lines are merged. A binary that joins foreign code is
built by the script its `#! link` line names.
"""

from __future__ import annotations

import os
import subprocess
import time

from . import buildtable as bt
from . import diag
from . import hostpaths as hp

LIBRARY_CRATES = ",".join(bt.STD)


def compiler(checkout: str) -> str:
    r = os.environ.get("RATTLE")
    if r:
        return r
    p = os.path.join(checkout, "build", "rattle")
    return p if os.path.exists(p) else os.path.join(checkout, "build", "stage2", "rattle")


def run(argv: list, cwd: str | None = None, env: dict | None = None, timeout: int = 1800) -> dict:
    t = time.time()
    try:
        r = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout)
        code, output = r.returncode, (r.stdout or "") + (r.stderr or "")
    except subprocess.TimeoutExpired as e:
        code, output = "timeout", ((e.stdout or b"").decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or ""))
    except OSError as e:
        code, output = "error", str(e)
    return {"argv": argv, "exit": code, "seconds": round(time.time() - t, 2), "output": output}


class Builder:
    def __init__(self, root: str, out: str, checkout: str):
        self.root = root
        self.out = out
        self.crates_dir = os.path.join(out, "crates")
        self.checkout = checkout
        self.library = hp.library(checkout)
        self.rattle = compiler(checkout)
        self.commands = []

    def _record(self, what: str, res: dict) -> dict:
        res["what"] = what
        self.commands.append(res)
        return res

    def ensure_std(self) -> dict:
        """`OUT=... ./build.sh core_check`: the standard library (once per compiler) and the
        smallest binary. Its own output is kept for the log."""
        env = dict(os.environ, OUT=self.out)
        return self._record("build.sh core_check (standard library)", run([os.path.join(self.root, "build.sh"), "core_check"], env=env))

    def step_crate(self, table: bt.Table, name: str) -> list:
        c = table.crates[name]
        # build.sh handles the standard library. Every other crate gets both build --unproved defaults.
        front = ["--lossy-casts", name, "--checks", name]
        for d in c.deps:
            front += ["--interface", f"{self.crates_dir}/{d}.rti", "--codegen-interface", f"{self.crates_dir}/{d}.rtc"]
        common = ["--library-crates", LIBRARY_CRATES, "--crate-name", name]
        results = []
        steps = [
            ("interface", [self.rattle, "interface", *common, "--output", f"{self.crates_dir}/{name}.rti",
                           "--codegen-output", f"{self.crates_dir}/{name}.rtc", *front, c.root]),
            ("bodies", [self.rattle, "bodies", *common, "--output", f"{self.crates_dir}/{name}.rtb",
                        "--export-output", f"{self.crates_dir}/{name}.rtg", *front, c.root]),
        ]
        objects = [f"{self.crates_dir}/{d}.rtg" for d in bt.closure(table, c.deps)]
        steps.append(("object", [self.rattle, "object", *common, "--output", f"{self.crates_dir}/{name}.rts",
                                 f"{self.crates_dir}/{name}.rtb", *objects]))
        for step, argv in steps:
            r = self._record(f"{step} {name}", run(argv))
            results.append(r)
            if r["exit"] != 0:
                break
        return results

    def step_crates(self, table: bt.Table, names: list, failed: set) -> tuple:
        """Steps NAMES (dependencies first); one that needs a crate in FAILED is not tried. Adds
        every crate that has no usable output to FAILED. Returns (crates tried, diagnostics)."""
        tried, diagnostics = [], []
        for n in names:
            if any(d in failed for d in bt.closure(table, table.crates[n].deps)):
                failed.add(n)
                continue
            steps = self.step_crate(table, n)
            tried.append(n)
            for r in steps:
                if r["exit"] != 0:
                    failed.add(n)
                    ds = diag.parse_rattle(r["output"], self.root)
                    for d in ds:
                        d["crate"] = n
                        d["step"] = r["what"].split()[0]
                    diagnostics += ds or [{"tool": "rattle", "severity": "error", "file": None, "line": None,
                                           "column": None, "code": None, "kind": "error",
                                           "message": (r["output"].strip().splitlines() or ["(no output)"])[-1],
                                           "hint": None, "crate": n, "step": r["what"].split()[0]}]
        return tried, diagnostics

    def link(self, table: bt.Table, b: bt.Binary) -> dict:
        below = bt.closure(table, b.deps)
        args = [f"{n}={self.crates_dir}/{n}.rti" for n in below]
        spec = f"{b.name}={b.root}" + "".join("," + d for d in b.deps)
        flags = os.environ.get("RATTLE_FLAGS", "").split()
        argv = [self.rattle, "build", "--unproved", *flags, "--crate-name", b.name, "--output",
                os.path.join(self.out, b.name), "--library-crates", LIBRARY_CRATES, *args, spec]
        return self._record(f"link {b.name}", run(argv))

    def link_by_script(self, script: str, names: list) -> dict:
        """`SCRIPT NAME...` with OUT: the binaries of one `#! link` script. Exit 0 without one of
        them is a failure: an older file of that name is removed first. A folder of that name
        (OUT/crates, OUT/agent-logs) is not: the script is not started."""
        what = f"link {' '.join(names)} ({os.path.relpath(script, self.root)})"
        folders = [n for n in names if os.path.isdir(os.path.join(self.out, n)) and not os.path.islink(os.path.join(self.out, n))]
        if folders:
            why = f"not started: the output folder holds a folder named {', '.join(folders)}; give the binary another name"
            return self._record(what, {"argv": [script, *names], "exit": "error", "seconds": 0.0, "output": why, "why": why})
        for n in names:
            if os.path.lexists(os.path.join(self.out, n)):
                os.remove(os.path.join(self.out, n))
        env = dict(os.environ, OUT=self.out, RATTLE=self.rattle, RATTLE_CHECKOUT=self.checkout)
        r = run([script, *names], cwd=self.root, env=env)
        r["why"] = f"exit {r['exit']}: " + (r["output"].strip().splitlines() or ["(no output)"])[-1]
        absent = [n for n in names if not os.path.isfile(os.path.join(self.out, n))]
        if r["exit"] == 0 and absent:
            r["exit"], r["why"] = "error", f"it exited 0 but did not write {', '.join(absent)}"
        return self._record(what, r)


def build(root: str, directory: str, out: str, checkout: str, only: list | None = None,
          table: bt.Table | None = None) -> dict:
    """Builds DIRECTORY's crates and binaries unproved. Returns
    {status, commands, diagnostics, binaries: [names built], crates: [names stepped], table}."""
    os.makedirs(out, exist_ok=True)
    if table is None:
        try:
            table = bt.merged(root, hp.library(checkout), directory)
        except ValueError as e:   # a malformed or refused line of its crates.txt: nothing is built or run
            return {"status": "error", "reason": str(e), "commands": [], "diagnostics": [], "binaries": [], "crates": [],
                    "own_crates": [], "own_binaries": [], "table": bt.read_build_sh(root, hp.library(checkout))}
    own_crates = [c.name for c in bt.crates_under(table, directory)]
    own_bins = bt.binaries_under(table, directory)
    if only:
        own_crates = [c for c in own_crates if c in only]
        own_bins = [b for b in own_bins if b.name in only or any(o in b.deps for o in only)]
    b = Builder(root, out, checkout)
    res = {"status": "passed", "commands": b.commands, "diagnostics": [], "binaries": [], "crates": [],
           "own_crates": own_crates, "own_binaries": [x.name for x in own_bins], "table": table}
    if not own_crates and not own_bins:
        res["status"] = "skipped"
        res["reason"] = "no crate or binary under this directory in build.sh or its crates.txt"
        return res
    std = b.ensure_std()
    if std["exit"] != 0:
        res["status"] = "error"
        res["diagnostics"] += diag.parse_rattle(std["output"], root)
        res["reason"] = "build.sh core_check failed (the standard library or cascabel_core)"
        return res
    want = list(own_crates)
    for x in own_bins:
        want += x.deps
    try:
        names = [n for n in bt.closure(table, want) if n not in bt.STD]
    except (KeyError, ValueError) as e:
        res["status"] = "error"
        res["reason"] = str(e)
        return res
    failed = set()
    res["crates"], res["diagnostics"] = b.step_crates(table, names, failed)
    scripted, script_failures = {}, []
    for x in own_bins:
        if any(d in failed for d in bt.closure(table, x.deps)):
            continue
        if x.link:
            scripted.setdefault(x.link, []).append(x.name)
            continue
        r = b.link(table, x)
        if r["exit"] != 0:
            failed.add(x.name)
            ds = diag.parse_rattle(r["output"], root)
            for d in ds:
                d["binary"] = x.name
                d["step"] = "link"
            res["diagnostics"] += ds
        else:
            res["binaries"].append(x.name)
    for script, names in scripted.items():
        r = b.link_by_script(script, names)
        if r["exit"] == 0:
            res["binaries"] += names
            continue
        ds = diag.parse_script(r["output"], root)
        if any(d["tool"] in diag.COMPILERS for d in ds):
            failed.update(names)
        else:   # cargo is missing, a crate is not here, ...: say what failed, not that code does not compile
            name = os.path.relpath(script, root) if bt.is_inside(script, root) else script
            script_failures.append((names, f"the script {name}, which builds {' and '.join(names)}, failed: {r['why']}"))
            ds.append({"tool": "script", "severity": "error", "file": name, "line": None, "column": None,
                       "code": None, "kind": "error", "message": r["why"], "hint": None})
        res["diagnostics"] += [dict(d, binary=" ".join(names), step="link") for d in ds]
    if script_failures:
        n = sum(d["tool"] in diag.COMPILERS for d in res["diagnostics"])
        res["reason"] = "; ".join(([f"{n} compiler errors in {', '.join(sorted(failed))}"] if failed else [])
                                  + [text for _, text in script_failures])
        failed.update(n for names, _ in script_failures for n in names)
    if failed:
        res["status"] = "failed"
        res["failed"] = sorted(failed)
    return res
