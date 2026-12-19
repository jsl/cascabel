"""The contract tools (`tools/contracts/`: surface, lock --check, lint) on one crate folder,
called as Python functions and returned as data."""

from __future__ import annotations

import os
import sys

_HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.normpath(os.path.join(_HERE, "..", "..", "contracts")))

import lint as _lint  # noqa: E402
import lock as _lock  # noqa: E402
import rattle_text as rt  # noqa: E402


def dashed(item) -> str:
    """The name the theorem step gives a function: modules, `impl-TYPE`, name, joined by `-`
    (PROVING.md §5: `hours-impl-Hours-checked_add`)."""
    parts = list(item.module)
    if item.owner:
        parts += ["impl", item.owner]
    parts.append(item.name)
    return "-".join(parts)


def _all_items(crate) -> list:
    out = []
    for it in crate.items:
        out.append(it)
        out += list(it.children)
    return out


def contracted(crate_dir: str) -> list:
    """Every function or type in a `.rt` file that carries something a verified build checks:
    a `requires`/`ensures`, `#[total]`, or a ghost invariant. [(dashed, qualname, what)]."""
    crate = rt.CrateReader(crate_dir).read()
    out = []
    for it in _all_items(crate):
        if it.dialect != "rt":
            continue
        kinds = sorted({c.kind for c in it.clauses if c.kind in ("requires", "ensures", "ghost")})
        if it.kind == "fn" and (kinds or it.total):
            out.append((dashed(it), it.qualname, ", ".join(kinds + (["total"] if it.total else []))))
        elif it.kind == "struct" and "ghost" in kinds:
            out.append((dashed(it), it.qualname, "ghost invariant"))
    return out


def surface_summary(crate_dir: str) -> dict:
    crate = rt.CrateReader(crate_dir).read()
    fns = [it for it in _all_items(crate) if it.kind == "fn" and it.public]
    return {
        "public_functions": len(fns),
        "with_ensures": sum(1 for it in fns if any(c.kind == "ensures" for c in it.clauses)),
        "with_requires": sum(1 for it in fns if any(c.kind == "requires" for c in it.clauses)),
        "total": sum(1 for it in fns if it.total),
        "ghost_invariants": sum(1 for it in crate.items if it.kind == "struct" and any(c.kind == "ghost" for c in it.clauses)),
        "dialects": sorted({it.dialect for it in crate.items}),
    }


def lint(crate_dir: str) -> list:
    return [{"level": f.level, "check": f.check, "file": os.path.join(crate_dir, f.file) if f.file not in ("(none)",) else None,
             "line": f.line, "item": f.item, "message": f.message} for f in _lint.lint_crate(crate_dir)]


def lock_check(crate_dir: str) -> dict:
    path = os.path.join(crate_dir, "CONTRACTS.lock")
    if not os.path.exists(path):
        return {"lock": "absent", "path": path, "changed": []}
    new = _lock.compute(crate_dir)
    with open(path, encoding="utf-8") as fh:
        old = _lock.parse(fh.read())
    diffs = _lock.compare(old, new)
    return {"lock": "present", "path": path,
            "changed": [{"class": c, "key": k, "reason": why} for c, k, why in diffs]}


def build_trust(crate_dir: str) -> dict:
    b = rt.read_build(crate_dir)
    return {"build_file": bool(b.path), "axioms": b.axioms, "unproved_modules": b.unproved,
            "proved_false": b.proved == "False"}
