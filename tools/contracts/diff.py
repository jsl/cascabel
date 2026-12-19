#!/usr/bin/env python3
"""diff: the contract-only difference between two git revisions, for a reviewer.

Shows, per crate, what changed in public contracts (marks, signatures, clauses, ghost
invariants and models), in the spec definitions and constants they cite, in framework
declarations, and in what the build takes on trust. Bodies and proofs are left out; the files
whose code changed are only counted. Textual signs of weakening are flagged
"needs explicit approval":

- an `ensures` clause removed, or its text changed (the tool cannot tell stronger from weaker)
- a `requires` clause added or changed
- `#[total]` or `#[never_panics]` removed, or `#[partial]` added
- a ghost invariant removed or changed
- a public item removed
- a new BUILD axiom or unproved module, `proved = False` or `proves_on_build = False`
- a cited spec definition or constant changed (every contract citing it may mean something else)

Advisory, for local workflows: it is not a gate and not a proof that anything is stronger.

    python3 tools/contracts/diff.py REV_A REV_B core json        # Markdown to stdout
    python3 tools/contracts/diff.py main HEAD core --exit-code   # exit 1 if anything needs approval
    python3 tools/contracts/diff.py REV_A --worktree core        # REV_A against the files on disk
"""

from __future__ import annotations

import argparse
import difflib
import io
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import lock  # noqa: E402
import rattle_text as rt  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))


def scratch_root() -> str:
    """Never /tmp: $CONTRACT_TOOLS_TMP, else tools/contracts/.tmp (git-ignored)."""
    d = os.environ.get("CONTRACT_TOOLS_TMP") or os.path.join(HERE, ".tmp")
    os.makedirs(d, exist_ok=True)
    return d


def git(*args, cwd=None) -> bytes:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True).stdout


def repo_root(cwd=None) -> str:
    return git("rev-parse", "--show-toplevel", cwd=cwd).decode().strip()


def export(rev: str, paths: list, dest: str, root: str):
    """Write the files of `paths` at `rev` under `dest` (paths that don't exist at rev are skipped)."""
    present = [p for p in paths if subprocess.run(["git", "cat-file", "-e", f"{rev}:{p}"], cwd=root,
                                                  capture_output=True).returncode == 0]
    if not present:
        return
    data = git("archive", "--format=tar", rev, "--", *present, cwd=root)
    with tarfile.open(fileobj=io.BytesIO(data)) as tf:
        tf.extractall(dest, filter="data")


def _clauses(entry):
    it = entry.obj
    if it is None:
        return []
    return [(c.kind, c.name, rt.norm(c.text)) for c in it.clauses]


def weakening(old: dict, new: dict) -> list:
    """[(id, reason)] for textual signs of weakening between two compute() results."""
    flags = []
    for k in sorted(set(old) | set(new)):
        o, n = old.get(k), new.get(k)
        if o is not None and n is None and o.kind == "item":
            flags.append((k, "public item removed"))
            continue
        if o is None or n is None:
            continue
        if o.kind == "item" and o.own != n.own:
            oc, nc = _clauses(o), _clauses(n)
            for c in oc:
                if c[0] == "ensures" and c not in nc:
                    same_name = [x for x in nc if x[0] == "ensures" and x[1] == c[1] and c[1]]
                    flags.append((k, f"ensures {c[1] or '(unnamed)'} " + ("changed" if same_name else "removed")
                                  + f": `{c[2][:90]}`"))
                if c[0] == "ghost" and c not in nc:
                    flags.append((k, f"ghost invariant {c[1]} removed or changed"))
            for c in nc:
                if c[0] == "requires" and c not in oc:
                    flags.append((k, f"requires added or changed: `{c[2][:90]}`"))
            om, nm = set(o.obj.marks), set(n.obj.marks)
            for mark in ("total", "never_panics"):
                if any(mark in x for x in om) and not any(mark in x for x in nm):
                    flags.append((k, f"#[{mark}] removed"))
            if any("partial" in x for x in nm) and not any("partial" in x for x in om):
                flags.append((k, "#[partial] added"))
        if o.kind in ("spec", "type") and o.hash != n.hash:
            users = [e.key for e in new.values() if e.kind == "item" and (o.kind + ":" + o.key) in e.cites]
            flags.append((k, f"cited by {len(users)} public contract(s); they may now mean something else"))
        if o.kind == "crate" and o.key == "trust" and o.hash != n.hash:
            added = sorted(set(n.text.splitlines()) - set(o.text.splitlines()))
            for a in added:
                if a.startswith(("axiom", "unproved")) or a in ("proved = False", "proves_on_build = False"):
                    flags.append((k, f"BUILD now has `{a}`"))
        if o.kind == "crate" and o.key in ("allows", "ghost-imports") and o.hash != n.hash:
            ol, nl = set(o.text.splitlines()), set(n.text.splitlines())
            flags.append((k, f"{o.key} changed (+{len(nl - ol)} -{len(ol - nl)} lines): a name a clause "
                             "imports, or a new constructor in scope, can change what a clause means"))
    for k in sorted(set(new) - set(old)):
        e = new[k]
        if e.kind == "crate" and e.key == "trust":
            for a in e.text.splitlines():
                flags.append((k, f"BUILD now has `{a}`"))
    return flags


def _udiff(a: str, b: str) -> list:
    return list(difflib.unified_diff(a.splitlines(), b.splitlines(), "old", "new", lineterm="", n=2))[2:]


def crate_report(name: str, old_dir: str | None, new_dir: str | None, code_files: list) -> tuple:
    def comp(d):
        if d is None or not os.path.isdir(d) or rt.CrateReader.find_root(d) is None:
            return {}
        rt._BUILD_CACHE.pop(os.path.abspath(d), None)
        return lock.compute(d)

    old, new = comp(old_dir), comp(new_dir)
    diffs = lock.compare(old, new)
    flags = weakening(old, new)
    out = [f"## `{name}`", ""]
    if not old:
        out += ["The crate does not exist at the old revision.", ""]
    if not new:
        out += ["The crate does not exist at the new revision.", ""]
    if not diffs:
        out += ["No contract changes."]
    if flags:
        out += ["### Needs explicit approval", "", "Textual signs of weakening. Each needs a stated reason, "
                "or a proof that the new contract implies the old one.", ""]
        out += [f"- `{k}`: {why}" for k, why in flags]
        out.append("")
    sections = {"added": [], "removed": [], "changed": []}
    for cls, k, why in diffs:
        sections[cls].append((k, why))
    for cls in ("changed", "added", "removed"):
        if not sections[cls]:
            continue
        out += [f"### {cls.capitalize()} ({len(sections[cls])})", ""]
        for k, why in sections[cls]:
            out.append(f"#### `{k}`" + (f" ({why})" if why else ""))
            out.append("")
            o, n = old.get(k), new.get(k)
            if cls == "changed":
                d = _udiff(o.text, n.text)
                if d:
                    out += ["```diff"] + d + ["```"]
                else:
                    out.append("Its own text is unchanged; see the cited entries above or below.")
            elif cls == "added" and n.text:
                out += ["```"] + n.text.splitlines() + ["```"]
            elif cls == "removed" and o.text:
                out += ["```"] + o.text.splitlines() + ["```"]
            out.append("")
    if code_files:
        out += ["### Code not shown", "",
                f"{len(code_files)} file(s) changed in this crate; only their contract text is shown above: "
                + ", ".join(f"`{f}`" for f in code_files[:30]) + (" ..." if len(code_files) > 30 else ""), ""]
    return out, flags


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("old", help="old revision")
    ap.add_argument("new", nargs="?", help="new revision (omit with --worktree)")
    ap.add_argument("crates", nargs="*", help="crate directories, relative to the repo root")
    ap.add_argument("--worktree", action="store_true", help="compare OLD with the files on disk")
    ap.add_argument("--exit-code", action="store_true", help="exit 1 if anything needs explicit approval")
    a = ap.parse_intermixed_args(argv)
    crates = list(a.crates)
    if a.worktree and a.new is not None:
        crates.insert(0, a.new)
        a.new = None
    if not crates:
        ap.error("name at least one crate directory")
    root = repo_root()
    tmp = tempfile.mkdtemp(prefix="diff-", dir=scratch_root())
    try:
        old_root = os.path.join(tmp, "old")
        export(a.old, crates, old_root, root)
        if a.worktree:
            new_root = root
            names = git("diff", "--name-only", a.old, "--", *crates, cwd=root).decode().split()
        else:
            new_root = os.path.join(tmp, "new")
            export(a.new, crates, new_root, root)
            names = git("diff", "--name-only", a.old, a.new, "--", *crates, cwd=root).decode().split()
        title = f"{a.old} → {'working tree' if a.worktree else a.new}"
        out = [f"# Contract diff: {title}", "",
               "Generated by `tools/contracts/diff.py`. Contract text only: bodies and proofs are left out. "
               "Advisory, not a gate: the flags below are textual, and only a verified build is evidence.", ""]
        all_flags = []
        for c in crates:
            c = c.strip("/")
            contract_files = [f for f in names if f.startswith(c + "/")]
            code = contract_files
            lines, flags = crate_report(c, os.path.join(old_root, c), os.path.join(new_root, c), code)
            out += lines
            all_flags += flags
        sys.stdout.write("\n".join(out).rstrip() + "\n")
        return 1 if (a.exit_code and all_flags) else 0
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
