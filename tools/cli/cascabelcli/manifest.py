"""The app manifest: a folder's `crates.txt`, read as a strict superset of the format
`tools/agent` and the root `build.sh` use, and the crate graph resolved from it.

Every line `tools/agent` accepts means the same here:

    [crate|bin|binary] NAME PATH DEP...    PATH from the repository root ($here, $lib, $db too)
    #! selfcheck NAME ARG...               self-check arguments (`skip`: only build)
    #! expect NAME TEXT                    the self-check must print TEXT
    #! count-lines, link, fixture, left-out    as in tools/agent/README.md
    # comment

Extensions, read only by `cascabel` (tools/agent passes over them, build.sh never sees
this file):

    $app / ${app} in PATH                  the folder holding this crates.txt (an app outside the
                                           checkout; such a file is then read by cascabel only)
    #! run NAME [ARG...]                   the binary `cascabel dev` runs, with its arguments
    #! port N                              the port `cascabel dev` gives it (env PORT)
    #! dev-env KEY=VALUE                   environment for `dev`/`migrate`; VALUE may be
                                           `random-hex:N` (N random bytes, hex, once per dev
                                           session) or `hex:TEXT` (TEXT's bytes, hex)
    #! watch PATH...                       more paths `dev` watches (from this folder)
    #! migrate NAME                        the binary `cascabel migrate` runs (default: run's)

A line's DEPs are the crates its root uses directly. The rest of the graph (every framework
crate below them, in a valid order) is resolved here from the root `build.sh` and every
library's own `crates.txt`, so an app never types a build order.
"""

from __future__ import annotations

import difflib
import os
import re
from dataclasses import dataclass, field

from agentkit import buildtable as bt

MANIFEST = "crates.txt"
KNOWN_DIRECTIVES = {"selfcheck", "expect", *bt.CLI_DIRECTIVES}
AGENT_DIRECTIVES = {"count-lines", "left-out", *bt.SCRIPT_DIRECTIVES}   # read by agentkit.buildtable, see resolve()
SKIP_DIRS = {".git", "build", "node_modules", "bazel-out", "samples", "fixtures", "templates", ".tmp", "broken"}


class ManifestError(Exception):
    """A problem with a manifest or the crate graph, with a stable code and a next action."""

    def __init__(self, code: str, message: str, next_action: str, **details):
        super().__init__(message)
        self.code = code
        self.message = message
        self.next = next_action
        self.details = details


@dataclass
class Entry:
    kind: str          # crate | bin
    name: str
    path: str          # as written
    root: str          # absolute
    deps: list
    file: str
    line: int


@dataclass
class Manifest:
    path: str                                   # absolute path of crates.txt (may not exist)
    directory: str
    exists: bool
    crates: list = field(default_factory=list)  # [Entry]
    binaries: list = field(default_factory=list)
    selfcheck: dict = field(default_factory=dict)
    expect: dict = field(default_factory=dict)
    run: list | None = None                     # [NAME, ARG...]
    port: int | None = None
    dev_env: list = field(default_factory=list)  # [(KEY, VALUE)]
    watch: list = field(default_factory=list)
    migrate: str | None = None
    warnings: list = field(default_factory=list)
    uses_app_paths: bool = False


def subst(path: str, root: str, library: str, app: str) -> str:
    p = path.replace("$app", app).replace("${app}", app)
    return bt._subst(p, root, library, os.path.join(root, "db"))


def read(directory: str, root: str, library: str) -> Manifest:
    """DIRECTORY/crates.txt. Raises ManifestError (code `manifest-syntax`) on a bad line."""
    directory = os.path.abspath(directory)
    path = os.path.join(directory, MANIFEST)
    m = Manifest(path=path, directory=directory, exists=os.path.exists(path))
    if not m.exists:
        return m
    lines = open(path, encoding="utf-8").read().splitlines()
    for no, raw in enumerate(lines, 1):
        ln = raw.strip()
        if ln.startswith("#!"):
            words = ln[2:].split()
            if not words:
                continue
            d = words[0]
            where = f"{os.path.relpath(path, root)}:{no}"
            if d == "selfcheck" and len(words) >= 2:
                m.selfcheck[words[1]] = words[2:]
            elif d == "expect" and len(words) >= 3:
                parts = ln.split(None, 3)
                m.expect.setdefault(words[1], []).append(parts[3] if len(parts) > 3 else "")
            elif d == "run" and len(words) >= 2:
                m.run = words[1:]
            elif d == "port" and len(words) == 2 and words[1].isdigit() and 0 < int(words[1]) < 65536:
                m.port = int(words[1])
            elif d == "dev-env" and len(words) >= 2 and "=" in words[1]:
                kv = ln[2:].strip()[len("dev-env"):].strip()
                k, v = kv.split("=", 1)
                if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", k):
                    raise ManifestError("manifest-syntax", f"{where}: `{k}` is not an environment variable name",
                                        f"fix {where}: the form is `#! dev-env KEY=VALUE`", file=path, line=no)
                m.dev_env.append((k, v))
            elif d == "watch" and len(words) >= 2:
                m.watch += [os.path.normpath(os.path.join(directory, w)) for w in words[1:]]
            elif d == "migrate" and len(words) == 2:
                m.migrate = words[1]
            elif d in KNOWN_DIRECTIVES:
                raise ManifestError("manifest-syntax", f"{where}: malformed `#! {d}` line: {raw.strip()!r}",
                                    f"fix {where} (tools/cli/README.md, Manifest format)", file=path, line=no)
            elif d not in AGENT_DIRECTIVES:
                m.warnings.append(f"{where}: unknown directive `#! {d}` (ignored)")
            continue
        if not ln or ln.startswith("#"):
            continue
        words = ln.split()
        kind = None
        if words[0] in ("crate", "bin", "binary"):
            kind, words = ("bin" if words[0] == "binary" else words[0]), words[1:]
        where = f"{os.path.relpath(path, root)}:{no}"
        if len(words) < 2:
            raise ManifestError("manifest-syntax", f"{where}: a line needs NAME PATH DEP...: {raw.strip()!r}",
                                f"fix {where}: write `crate NAME PATH DEP...` or `bin NAME PATH DEP...`", file=path, line=no)
        name, written, deps = words[0], words[1], words[2:]
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
            raise ManifestError("manifest-syntax", f"{where}: `{name}` is not a crate or binary name",
                                f"fix {where}: names are letters, digits and _", file=path, line=no)
        if "$app" in written or "${app}" in written:
            m.uses_app_paths = True
        p = subst(written, root, library, directory)
        absolute = p if os.path.isabs(p) else os.path.join(root, p)
        if kind is None:
            kind = "crate" if re.search(r"src/lib\.(rt|rs)$", p) else "bin"
        e = Entry(kind, name, written, os.path.normpath(absolute), deps, path, no)
        (m.crates if kind == "crate" else m.binaries).append(e)
    seen = {}
    for e in m.crates + m.binaries:
        if e.name in seen:
            raise ManifestError("duplicate-name", f"{os.path.relpath(path, root)}:{e.line}: `{e.name}` is declared twice "
                                f"(first on line {seen[e.name]})", f"remove one of the two `{e.name}` lines", file=path, line=e.line)
        seen[e.name] = e.line
    names = {e.name for e in m.binaries}
    for w, label in ((m.run[0] if m.run else None, "run"), (m.migrate, "migrate")):
        if w and w not in names:
            raise ManifestError("manifest-syntax", f"{os.path.relpath(path, root)}: `#! {label} {w}` names no `bin` line of this file",
                                f"declare `bin {w} PATH DEP...` or fix the `#! {label}` line", file=path)
    return m


def library_manifests(root: str, exclude: str | None = None) -> list:
    """Every crates.txt in the checkout except EXCLUDE's (the app's own) and scaffolding."""
    out = []
    ex = os.path.realpath(exclude) if exclude else None
    visited = set()
    # Follows symlinks (a scratch module is a folder of symlinks to a checkout), once per real folder.
    for cur, subdirs, files in os.walk(root, followlinks=True):
        real = os.path.realpath(cur)
        if real in visited:
            subdirs[:] = []
            continue
        visited.add(real)
        subdirs[:] = sorted(s for s in subdirs if s not in SKIP_DIRS and not s.startswith((".", "bazel-")))
        if MANIFEST in files and os.path.realpath(cur) != ex and os.path.realpath(cur) != os.path.realpath(root):
            out.append(cur)
    return out


@dataclass
class Resolved:
    table: bt.Table                 # what agentkit builds from: every crate, topologically ordered
    manifest: Manifest
    own_crates: list                # names of this folder's crates
    own_binaries: list
    order: list                     # the closure this folder needs, dependencies first (std included)
    origins: dict                   # crate -> "build.sh" | "lib/crates.txt" | "crates.txt"
    notes: list


def _topo(crates: dict, prefer: list) -> list:
    """Kahn's order over CRATES (name -> Crate), stable with PREFER's order. Unknown deps are
    left to the caller; a cycle raises."""
    index = {n: i for i, n in enumerate(prefer)}
    pending = {n: {d for d in c.deps if d in crates} for n, c in crates.items()}
    done, order = set(), []
    while pending:
        ready = sorted((n for n, ds in pending.items() if ds <= done), key=lambda n: index.get(n, len(index)))
        if not ready:
            cyc = sorted(pending)
            raise ManifestError("crate-cycle", f"the crates {', '.join(cyc[:8])} depend on each other in a cycle",
                                "remove the dependency that closes the cycle (a crate cannot depend on its users)",
                                crates=cyc)
        n = ready[0]
        order.append(n)
        done.add(n)
        del pending[n]
    return order


def resolve(directory: str, root: str, library: str) -> Resolved:
    """The crate table for DIRECTORY: build.sh's, then every library's crates.txt (which may
    be ahead of build.sh), then DIRECTORY's own crates.txt; ordered so dependencies come first.
    Raises ManifestError for an unknown crate, a missing source, a cycle or a clash."""
    m = read(directory, root, library)
    base = bt.read_build_sh(root, library)
    crates = dict(base.crates)
    origins = {n: "build.sh" for n in crates}
    notes = []
    claimed = {}
    for d in library_manifests(root, exclude=directory):
        try:
            lm = read(d, root, library)
        except ManifestError as e:
            notes.append(f"skipped {os.path.relpath(d, root)}/crates.txt: {e.message}")
            continue
        for e in lm.crates:
            rel = os.path.relpath(lm.path, root)
            if e.name in claimed and os.path.realpath(claimed[e.name][1]) != os.path.realpath(e.root):
                raise ManifestError("duplicate-crate", f"crate `{e.name}` is declared by {claimed[e.name][0]} and by {rel} with different roots",
                                    f"rename one of them or remove the stale line", crate=e.name)
            claimed[e.name] = (rel, e.root)
            if e.name in crates and origins[e.name] == "build.sh" and crates[e.name].deps != e.deps:
                notes.append(f"{e.name}: {rel} lists deps {' '.join(e.deps)} (build.sh: {' '.join(crates[e.name].deps)}); using {rel}")
            crates[e.name] = bt.Crate(e.name, e.root, e.deps, origin="crates.txt")
            origins[e.name] = rel
    for e in m.crates:
        crates[e.name] = bt.Crate(e.name, e.root, e.deps, origin="crates.txt")
        origins[e.name] = os.path.relpath(m.path, root) if m.path.startswith(root + "/") else m.path
    binaries = dict(base.binaries)
    try:
        declared = {b.name: b for b in bt.read_crates_txt(directory, root, library)[1]}
        left_out = bt.read_left_out(directory)
    except ValueError as e:
        raise ManifestError("manifest-syntax", str(e), "fix that line (tools/agent/README.md)", file=m.path)
    for e in m.binaries:
        b = bt.Binary(e.name, e.root, e.deps, origin="crates.txt")
        if e.name in m.selfcheck:
            b.args = m.selfcheck[e.name]
        b.expect = m.expect.get(e.name, [])
        b.count_lines, b.link, b.fixture = (getattr(declared[e.name], k) for k in ("count_lines", "link", "fixture"))
        binaries[e.name] = b
    # Own entries: the manifest's lines, or (a folder already in build.sh) build.sh's under it.
    tmp = bt.Table(crates, binaries, library)
    own_c = [e.name for e in m.crates] or [c.name for c in bt.crates_under(tmp, directory)]
    own_b = [e.name for e in m.binaries] or [b.name for b in bt.binaries_under(tmp, directory)]
    # Every dependency of what this folder needs must exist; say which line needs it.
    entries = {e.name: e for e in m.crates + m.binaries}
    want = list(own_c)
    for b in own_b:
        want += binaries[b].deps
    stack = [(d, n) for n in own_c for d in crates[n].deps] + [(d, b) for b in own_b for d in binaries[b].deps]
    seen = set()
    while stack:
        d, by = stack.pop()
        if d in seen:
            continue
        if d not in crates:
            e = entries.get(by)
            where = f"{os.path.relpath(e.file, root)}:{e.line}" if e else f"crate {by} ({origins.get(by, '?')})"
            close = difflib.get_close_matches(d, list(crates), n=3, cutoff=0.6)
            hint = f"did you mean {' or '.join('`' + c + '`' for c in close)}? " if close else ""
            raise ManifestError("unknown-crate", f"{where}: `{by}` depends on `{d}`, which no build.sh entry or crates.txt declares",
                                f"{hint}fix the dependency on {where}, or declare `crate {d} PATH DEP...` in a crates.txt",
                                crate=d, needed_by=by, file=e.file if e else None, line=e.line if e else None,
                                suggestions=close)
        seen.add(d)
        stack += [(x, d) for x in crates[d].deps]
    for n in seen | set(own_c):
        c = crates[n]
        if not os.path.exists(c.root):
            raise ManifestError("missing-source", f"crate `{n}` ({origins.get(n)}) has no root file {c.root}",
                                f"create {os.path.relpath(c.root, root) if c.root.startswith(root) else c.root} or fix its PATH",
                                crate=n, path=c.root)
    for b in own_b:
        if not os.path.exists(binaries[b].root):
            e = entries.get(b)
            raise ManifestError("missing-source", f"binary `{b}` has no root file {binaries[b].root}",
                                f"create it or fix its PATH" + (f" on {os.path.relpath(e.file, root)}:{e.line}" if e else ""),
                                binary=b, path=binaries[b].root)
    prefer = list(base.crates)
    needed = {n: crates[n] for n in seen | set(own_c)}
    order = _topo(needed, prefer)
    # The table agentkit builds from: needed crates in that order, then the rest (unused).
    rest = [n for n in crates if n not in needed]
    try:
        rest_order = _topo({n: crates[n] for n in rest}, prefer)
    except ManifestError:
        rest_order = rest   # an unrelated library's cycle is not this folder's problem
    ordered = {n: crates[n] for n in order + rest_order}
    table = bt.Table(ordered, binaries, library, left_out)
    used = set(order)
    notes = [x for x in notes if x.split(":")[0] in used or x.startswith("skipped")]
    return Resolved(table, m, own_c, own_b, order, {n: origins.get(n) for n in order}, notes + m.warnings)


def runnable(res: Resolved) -> tuple:
    """(NAME, ARGS) of the binary `dev` runs: `#! run`, else the only own binary that is not a
    `*check*` binary, else the binary named like the folder."""
    m = res.manifest
    if m.run:
        return m.run[0], m.run[1:]
    cands = [b for b in res.own_binaries if "check" not in b]
    base = os.path.basename(res.manifest.directory)
    if base in cands:
        return base, []
    if len(cands) == 1:
        return cands[0], []
    if not cands:
        raise ManifestError("no-runnable-binary", "this folder declares no binary to run",
                            "add `bin NAME PATH DEP...` and `#! run NAME` to crates.txt")
    raise ManifestError("ambiguous-binary", f"several binaries could run: {', '.join(cands)}",
                        f"add `#! run NAME` to crates.txt (one of {', '.join(cands)})")
