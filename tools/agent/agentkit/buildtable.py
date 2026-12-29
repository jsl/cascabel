"""The crate and binary tables: read from the root `build.sh` (its `CRATES` array and its
`binary_line` cases, as text) and from a directory's `crates.txt`.

`crates.txt` holds, one per line, what the root `build.sh` would need for this directory:

    NAME PATH DEP...           PATH relative to the repository root
    crate NAME PATH DEP...     the same, said explicitly
    bin NAME PATH DEP...       a binary (build.sh's `binary_line`)
    # comment

Without `crate`/`bin`, a line whose PATH ends in `src/lib.rt` or `src/lib.rs` is a crate and
any other is a binary. Directives for the tools (ignored by an integrator copying lines):

    #! selfcheck NAME ARG...   run binary NAME with these arguments as its self-check
    #! expect NAME TEXT        the self-check's output must contain TEXT
"""

from __future__ import annotations

import os
import re
from dataclasses import dataclass, field

STD = ["core", "os", "access", "heap", "global", "alloc", "std"]


@dataclass
class Crate:
    name: str
    root: str            # absolute path of the crate root file
    deps: list
    origin: str = "build.sh"


@dataclass
class Binary:
    name: str
    root: str
    deps: list
    origin: str = "build.sh"
    args: list | None = None          # self-check arguments, when known
    expect: list = field(default_factory=list)


@dataclass
class Table:
    crates: dict                      # name -> Crate, in the order the lines were read (closure() orders)
    binaries: dict                    # name -> Binary
    library: str


def _subst(path: str, root: str, library: str, db: str) -> str:
    return (path.replace("$here", root).replace("${here}", root).replace("$lib", library)
            .replace("$db", db).replace("${db}", db))


def read_build_sh(root: str, library: str) -> Table:
    """The tables of `ROOT/build.sh`, with `$here`, `$lib`, `$db` expanded."""
    text = open(os.path.join(root, "build.sh"), encoding="utf-8").read()
    db = os.path.join(root, "db")
    crates = {}
    m = re.search(r"^CRATES=\(\n(.*?)^\)", text, re.S | re.M)
    if m:
        for ln in m.group(1).splitlines():
            q = re.match(r'\s*"([^"]+)"', ln)
            if not q:
                continue
            parts = q.group(1).split()
            crates[parts[0]] = Crate(parts[0], _subst(parts[1], root, library, db), parts[2:])
    binaries = {}
    bm_block = re.search(r"^binary_line\(\)\s*\{\n(.*?)^\}", text, re.S | re.M)
    if bm_block:
        for bm in re.finditer(r"^\s*(\w+)\)\s*echo \"([^\"]+)\"\s*;;", bm_block.group(1), re.M):
            parts = bm.group(2).split()
            binaries[bm.group(1)] = Binary(bm.group(1), _subst(parts[0], root, library, db), parts[1:])
    return Table(crates, binaries, library)


def read_crates_txt(directory: str, root: str, library: str = "") -> tuple:
    """(crates, binaries) declared in DIRECTORY/crates.txt; paths made absolute from ROOT."""
    path = os.path.join(directory, "crates.txt")
    crates, binaries = [], []
    if not os.path.exists(path):
        return crates, binaries
    args, expect = {}, {}
    for raw in open(path, encoding="utf-8").read().splitlines():
        ln = raw.strip()
        if ln.startswith("#!"):
            words = ln[2:].split()
            if len(words) >= 2 and words[0] == "selfcheck":
                args[words[1]] = words[2:]
            elif len(words) >= 3 and words[0] == "expect":
                expect.setdefault(words[1], []).append(ln.split(None, 3)[3] if len(ln.split(None, 3)) > 3 else "")
            continue
        if not ln or ln.startswith("#"):
            continue
        words = ln.split()
        kind = None
        if words[0] in ("crate", "bin", "binary"):
            kind, words = ("bin" if words[0] == "binary" else words[0]), words[1:]
        if len(words) < 2:
            raise ValueError(f"{path}: a line needs NAME PATH DEP...: {raw!r}")
        name, rel, deps = words[0], words[1], words[2:]
        rel = _subst(rel, root, library, os.path.join(root, "db"))   # crates.txt may copy build.sh's `$here/...`
        absolute = rel if os.path.isabs(rel) else os.path.join(root, rel)
        if kind is None:
            kind = "crate" if re.search(r"src/lib\.(rt|rs)$", rel) else "bin"
        if kind == "crate":
            crates.append(Crate(name, absolute, deps, origin="crates.txt"))
        else:
            binaries.append(Binary(name, absolute, deps, origin="crates.txt"))
    for b in binaries:
        if b.name in args:
            b.args = args[b.name]
        b.expect = expect.get(b.name, [])
    return crates, binaries


def merged(root: str, library: str, directory: str | None) -> Table:
    """build.sh's tables plus DIRECTORY's crates.txt (a crates.txt entry replaces a
    build.sh entry of the same name, so a directory can be checked before it is merged)."""
    t = read_build_sh(root, library)
    if directory:
        cs, bs = read_crates_txt(directory, root, library)
        for c in cs:
            t.crates.pop(c.name, None)
            t.crates[c.name] = c
        for b in bs:
            t.binaries[b.name] = b
    return t


def closure(table: Table, deps: list) -> list:
    """Every crate DEPS need, dependencies first; otherwise in table order. The table's own order
    is not enough: a crates.txt that repeats a crate moves it behind the crates that need it.
    KeyError for a crate that is not in the table, ValueError for a dependency cycle."""
    want = set()
    stack = list(deps)
    while stack:
        d = stack.pop()
        if d in want:
            continue
        if d not in table.crates:
            raise KeyError(f"unknown crate `{d}` (not in build.sh's CRATES nor in crates.txt)")
        want.add(d)
        stack.extend(table.crates[d].deps)
    order, open_ = {}, []

    def place(n):
        if n in order:
            return
        if n in open_:
            raise ValueError("crates depend on each other: " + " -> ".join(open_[open_.index(n):] + [n]))
        open_.append(n)
        for d in table.crates[n].deps:
            place(d)
        open_.pop()
        order[n] = None
    for n in table.crates:
        if n in want:
            place(n)
    return list(order)


def binaries_under(table: Table, directory: str) -> list:
    """The binaries whose root file lies under DIRECTORY."""
    d = os.path.realpath(directory).rstrip("/") + "/"
    return [b for b in table.binaries.values() if os.path.realpath(b.root).startswith(d)]


def crates_under(table: Table, directory: str) -> list:
    d = os.path.realpath(directory).rstrip("/") + "/"
    return [c for c in table.crates.values() if os.path.realpath(c.root).startswith(d)]


def is_selfcheck(b: Binary, root: str) -> bool:
    """Whether check runs B: every binary a crates.txt declares (unless `#! selfcheck NAME
    skip`), and of build.sh's binaries those named like a check and the examples' apps
    (`--self-check`). Others (demos, benchmarks, trace generators) are only built."""
    if b.args == ["skip"]:
        return False
    if b.origin == "crates.txt":
        return True
    rel = os.path.relpath(b.root, root)
    return "check" in b.name or (rel.startswith("examples/") and rel.endswith("src/main.rs"))


def default_args(b: Binary, root: str) -> list:
    """Self-check arguments: as declared (`#! selfcheck`), else `--self-check` for an app's
    `src/main.rs` (the examples' convention), else none (tests/self_check.rs, check/main.rs)."""
    if b.args is not None:
        return list(b.args)
    rel = os.path.relpath(b.root, root)
    if rel.endswith("src/main.rs") and not rel.startswith(("json/", "core/")):
        return ["--self-check"]
    return []
