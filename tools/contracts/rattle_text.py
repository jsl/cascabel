"""Textual reader for Rattle crates: items, contract clauses, specs and build files.

This module reads source text. It is not the Rattle front end and it is not the proof
checker: it finds items and clauses by bracket matching over a copy of the source with
comments and string contents blanked out. Everything it reports is what the text says,
not what the compiler resolves a name to (see docs/contract-tools.md, "Limits").

Standard library only.
"""

from __future__ import annotations

import hashlib
import os
import re
from dataclasses import dataclass, field

CLAUSE_KEYWORDS = ("requires", "ensures", "total_if", "panics_only_if", "limited_to", "spec", "always")
MARK_ATTRS = ("total", "never_panics", "partial")


# ---------------------------------------------------------------------------
# Lexing: blank comments (and, in the masked copy, string contents)
# ---------------------------------------------------------------------------

_CHAR_LIT = re.compile(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^\\'\n])'")


@dataclass
class Lexed:
    text: str          # original
    nocomment: str     # comments blanked (newlines kept), strings kept
    masked: str        # comments and string/char contents blanked
    comments: list     # (start, end, text)


def _blank(s: str) -> str:
    return "".join("\n" if c == "\n" else " " for c in s)


def lex(text: str) -> Lexed:
    n = len(text)
    noc = list(text)
    msk = list(text)
    comments = []
    i = 0
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            comments.append((i, j, text[i:j]))
            noc[i:j] = msk[i:j] = list(_blank(text[i:j]))
            i = j
            continue
        if text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            comments.append((i, j, text[i:j]))
            noc[i:j] = msk[i:j] = list(_blank(text[i:j]))
            i = j
            continue
        m = re.match(r'b?r(#*)"', text[i:i + 40]) if c in "br" and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")) else None
        if m:
            close = '"' + m.group(1)
            start = i + m.end()
            j = text.find(close, start)
            j = n if j < 0 else j
            msk[start:j] = list(_blank(text[start:j]))
            i = j + len(close)
            continue
        if c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            msk[i + 1:j] = list(_blank(text[i + 1:j]))
            i = j + 1
            continue
        if c == "'":
            m = _CHAR_LIT.match(text, i)
            if m:
                msk[i + 1:m.end() - 1] = list(_blank(text[i + 1:m.end() - 1]))
                i = m.end()
                continue
        i += 1
    return Lexed(text, "".join(noc), "".join(msk), comments)


def match_close(m: str, i: int) -> int:
    """`m[i]` is an opening bracket; return the index just past its partner."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    stack = []
    j = i
    n = len(m)
    while j < n:
        c = m[j]
        if c in pairs:
            stack.append(pairs[c])
        elif c in ")]}":
            if stack:
                stack.pop()
            if not stack:
                return j + 1
        j += 1
    return n


def line_of(text: str, pos: int) -> int:
    return text.count("\n", 0, pos) + 1


def read_text(path: str) -> str:
    with open(path, encoding="utf-8") as fh:
        return fh.read()


def norm(s: str) -> str:
    return " ".join(s.split())


def sha(s: str) -> str:
    return hashlib.sha256(s.encode()).hexdigest()[:16]


# ---------------------------------------------------------------------------
# Items
# ---------------------------------------------------------------------------

@dataclass
class Clause:
    kind: str      # requires / ensures / ghost / model / ...
    name: str      # clause name, '' if unnamed
    text: str      # the AnTT text inside the braces (whitespace kept)
    line: int

    def render(self) -> str:
        head = self.kind + (" " + self.name if self.name else "")
        if self.kind in ("ghost",):
            return f"ghost {self.name}: {{ {norm(self.text)} }}"
        if self.kind == "model":
            return f"ghost {self.name} = {{ {norm(self.text)} }}"
        return f"{head} {{ {norm(self.text)} }}"


@dataclass
class Item:
    kind: str
    name: str
    module: tuple
    owner: str | None
    public: bool
    attrs: list
    docs: str
    signature: str
    clauses: list
    file: str
    line: int
    dialect: str
    start: int = 0
    end: int = 0
    body: tuple | None = None       # (start, end) of the body braces in the file text
    detail: str = ""                # struct/enum body, const value, impl header
    children: list = field(default_factory=list)

    @property
    def qualname(self) -> str:
        parts = list(self.module)
        if self.owner:
            parts.append(self.owner)
        parts.append(self.name)
        return "::".join(parts)

    @property
    def total(self) -> bool:
        return any(re.match(r"#\[\s*total\b", a) for a in self.attrs)

    @property
    def marks(self) -> list:
        out = []
        for a in self.attrs:
            m = re.match(r"#\[\s*(\w+)", a)
            if m and m.group(1) in MARK_ATTRS:
                out.append(norm(a))
        return out

    def contract_text(self) -> str:
        """The normalized reviewable text of the item: marks, signature, clauses."""
        parts = self.marks + ([norm(self.signature)] if self.signature else []) + [c.render() for c in self.clauses]
        if self.kind in ("struct", "enum", "const", "static", "type") and self.detail:
            parts.append(norm(self.detail))
        return "\n".join(parts)


_KW = re.compile(
    r"(?P<vis>pub(?:\s*\([^)]*\))?\s+)?"
    r"(?P<quals>(?:(?:const|unsafe|async|default|extern(?:\s*\"[^\"]*\")?)\s+)*)"
    r"(?P<kw>fn|struct|enum|union|const|static|trait|impl|mod|type|use|ghost|macro_rules!|extern\s+crate)\b"
)


def _doc_before(lexed: Lexed, pos: int) -> str:
    """Doc comments (`///`) directly above `pos`."""
    lines = []
    for (s, e, t) in reversed(lexed.comments):
        if e > pos:
            continue
        gap = lexed.text[e:pos]
        if re.sub(r"#!?\[[^\]]*\]", "", gap).strip():
            break
        if t.startswith("///") and not t.startswith("////"):
            lines.append(t[3:].strip())
            pos = s
        else:
            break
    return " ".join(reversed(lines))


class CrateReader:
    def __init__(self, root_dir: str):
        self.root_dir = os.path.abspath(root_dir)
        self.items: list[Item] = []
        self.inner_attrs: list = []
        self.ghost_imports: dict = {}   # alias -> (module, name)
        self.files: dict = {}           # path -> Lexed
        self.missing_modules: list = []

    # Root file of a crate directory
    @staticmethod
    def find_root(crate_dir: str) -> str | None:
        for f in ("src/lib.rt", "src/lib.rs", "src/main.rt", "src/main.rs"):
            p = os.path.join(crate_dir, f)
            if os.path.exists(p):
                return p
        return None

    def read(self) -> "CrateReader":
        root = self.find_root(self.root_dir)
        if root is None:
            raise FileNotFoundError(f"no src/lib.rt, lib.rs, main.rt or main.rs under {self.root_dir}")
        self._read_file(root, (), True)
        self._hide_private_trait_impls()
        return self

    def _hide_private_trait_impls(self):
        """Members of `impl Trait for T` are public only if `T` is not a private type of this crate."""
        types = {(it.module, it.name): it.public for it in self.all_items()
                 if it.kind in ("struct", "enum", "union", "type") and it.owner is None}
        for it in self.all_items():
            if it.kind == "impl" and " for " in f" {it.name} ":
                target = re.sub(r"<.*$", "", it.name.split(" for ", 1)[1]).strip().lstrip("&")
                if types.get((it.module, target)) is False:
                    it.public = False
                    for kid in it.children:
                        kid.public = False

    def _read_file(self, path: str, module: tuple, module_public: bool):
        with open(path, encoding="utf-8") as fh:
            text = fh.read()
        lexed = lex(text)
        self.files[path] = lexed
        dialect = "rt" if path.endswith(".rt") else "rs"
        self._parse_block(lexed, path, 0, len(text), module, None, module_public, dialect, None)

    def rel(self, path: str) -> str:
        return os.path.relpath(path, self.root_dir)

    def _parse_block(self, lx: Lexed, path, i, end, module, owner, public_ctx, dialect, parent):
        m = lx.masked
        out = []
        while i < end:
            while i < end and m[i].isspace():
                i += 1
            if i >= end:
                break
            if m.startswith("#![", i):
                j = match_close(m, i + 2)
                if parent is None and not module and owner is None:
                    self.inner_attrs.append(norm(lx.nocomment[i:j]))
                i = j
                continue
            attrs = []
            item_start = i
            while m.startswith("#[", i):
                j = match_close(m, i + 1)
                attrs.append(norm(lx.nocomment[i:j]))
                i = j
                while i < end and m[i].isspace():
                    i += 1
            kw = _KW.match(m, i)
            if not kw:
                # unknown text: skip to the next ';' or a matched block
                j = i
                while j < end and m[j] not in ";{":
                    j += 1
                if j < end and m[j] == "{":
                    j = match_close(m, j)
                i = j + 1
                continue
            vis = (kw.group("vis") or "").strip()
            is_pub = vis == "pub"
            kind = kw.group("kw")
            j = kw.end()
            docs = _doc_before(lx, item_start)
            line = line_of(lx.text, item_start)
            if kind == "fn":
                it, j = self._parse_fn(lx, path, item_start, j, end, kw, attrs, docs, line, module, owner, public_ctx, dialect, is_pub)
                out.append(it)
            elif kind in ("struct", "enum", "union"):
                nm = re.match(r"\s*(\w+)", m[j:])
                name = nm.group(1) if nm else "?"
                k = j
                while k < end and m[k] not in ";{(":
                    k += 1
                clauses = []
                if k < end and m[k] in "{(":
                    close = match_close(m, k)
                    if m[k] == "(":
                        while close < end and m[close] != ";":
                            close += 1
                        close += 1
                    body_text = lx.nocomment[k:close]
                    for g in re.finditer(r"\bghost\s+(\w+)\s*:\s*\{", m[k:close]):
                        bs = k + g.end() - 1
                        be = match_close(m, bs)
                        clauses.append(Clause("ghost", g.group(1), lx.nocomment[bs + 1:be - 1], line_of(lx.text, bs)))
                    j = close
                else:
                    body_text = ""
                    j = k + 1
                header = lx.nocomment[i:k]
                it = Item(kind, name, module, owner, is_pub and public_ctx, attrs, docs, norm(header), clauses,
                          path, line, dialect, item_start, j, None, norm(body_text))
                out.append(it)
            elif kind in ("const", "static", "type", "use", "extern crate"):
                k = j
                while k < end and m[k] != ";":
                    if m[k] in "{([":
                        k = match_close(m, k)
                        continue
                    k += 1
                txt = lx.nocomment[i:k]
                if kind == "use":
                    i = k + 1
                    continue
                nm = re.match(r"\s*(?:mut\s+)?(\w+)", m[j:])
                name = nm.group(1) if nm else "?"
                head, _, value = txt.partition("=")
                it = Item(kind, name, module, owner, is_pub and public_ctx, attrs, docs, norm(head), [], path, line,
                          dialect, item_start, k + 1, None, norm(value))
                out.append(it)
                j = k + 1
            elif kind == "ghost":
                k = j
                while k < end and m[k] not in ";{":
                    k += 1
                head = norm(lx.nocomment[j:k])
                if k < end and m[k] == "{":
                    close = match_close(m, k)
                    inner = lx.nocomment[k + 1:close - 1]
                    if not head:
                        self._ghost_block(inner)
                        out.append(Item("ghost_block", "ghost", module, owner, public_ctx, attrs, docs, "ghost { .. }",
                                        [Clause("ghost_use", "", inner, line)], path, line, dialect, item_start, close))
                    else:
                        gm = re.match(r"(\w[\w-]*)", head)
                        nm = gm.group(1) if gm else head
                        out.append(Item("ghost", nm, module, owner, public_ctx, attrs, docs, "",
                                        [Clause("model", nm, inner, line)], path, line, dialect, item_start, close))
                    k = close
                    while k < end and m[k].isspace():
                        k += 1
                    if k < end and m[k] == ";":
                        k += 1
                    j = k
                else:
                    out.append(Item("ghost", head.split(":")[0].strip(), module, owner, public_ctx, attrs, docs,
                                    f"ghost {head}", [], path, line, dialect, item_start, k + 1))
                    j = k + 1
            elif kind in ("impl", "trait"):
                k = j
                while k < end and m[k] != "{":
                    if m[k] == ";":
                        break
                    k += 1
                header = norm(lx.nocomment[i:k])
                if k >= end or m[k] == ";":
                    i = k + 1
                    continue
                close = match_close(m, k)
                if kind == "impl":
                    h = re.sub(r"^.*?\bimpl\b\s*(<[^{]*?>)?\s*", "", header)
                    h = re.sub(r"\s+where\b.*$", "", h)
                    own = norm(h)
                    trait_impl = " for " in f" {own} "
                    child_public = public_ctx
                    member_default_pub = trait_impl
                else:
                    nm = re.match(r"\s*(\w+)", m[j:])
                    own = nm.group(1) if nm else "?"
                    child_public = public_ctx and is_pub
                    member_default_pub = True
                it = Item(kind, own, module, owner, (is_pub or kind == "impl") and public_ctx, attrs, docs, header, [],
                          path, line, dialect, item_start, close)
                kids = self._parse_block(lx, path, k + 1, close - 1, module, own, child_public, dialect, it)
                if member_default_pub:
                    for kid in kids:
                        kid.public = child_public
                it.children = kids
                out.append(it)
                j = close
            elif kind == "mod":
                nm = re.match(r"\s*(\w+)", m[j:])
                name = nm.group(1) if nm else "?"
                k = j
                while k < end and m[k] not in ";{":
                    k += 1
                if k < end and m[k] == "{":
                    close = match_close(m, k)
                    self._parse_block(lx, path, k + 1, close - 1, module + (name,), None, public_ctx and is_pub,
                                      dialect, None)
                    j = close
                else:
                    self._load_module(path, module, name, public_ctx and is_pub)
                    j = k + 1
            elif kind == "macro_rules!":
                k = j
                while k < end and m[k] not in "{([":
                    k += 1
                j = match_close(m, k) if k < end else end
            else:
                j = j + 1
            if j <= i:
                raise RuntimeError(f"parser made no progress at {path}:{line_of(lx.text, i)}")
            i = j
        if parent is None:
            self.items.extend(out)
        return out

    def _load_module(self, from_path, module, name, public):
        base = os.path.dirname(from_path)
        stem = os.path.splitext(os.path.basename(from_path))[0]
        dirs = [base] if stem in ("lib", "main", "mod") else [os.path.join(base, stem)]
        for d in dirs:
            for cand in (f"{name}.rt", f"{name}.rs", f"{name}/mod.rt", f"{name}/mod.rs"):
                p = os.path.join(d, cand)
                if os.path.exists(p):
                    self._read_file(p, module + (name,), public)
                    return
        self.missing_modules.append("::".join(module + (name,)))

    def _parse_fn(self, lx, path, item_start, j, end, kw, attrs, docs, line, module, owner, public_ctx, dialect, is_pub):
        m = lx.masked
        nm = re.match(r"\s*(\w+)", m[j:])
        name = nm.group(1) if nm else "?"
        k = j + (nm.end() if nm else 0)
        # generics
        while k < end and m[k].isspace():
            k += 1
        if k < end and m[k] == "<":
            depth = 0
            while k < end:
                if m[k] == "<":
                    depth += 1
                elif m[k] == ">" and m[k - 1] != "-":
                    depth -= 1
                    if depth == 0:
                        k += 1
                        break
                k += 1
        while k < end and m[k] != "(":
            k += 1
        k = match_close(m, k)
        sig_end = k
        clauses = []
        body = None
        while k < end:
            while k < end and m[k].isspace():
                k += 1
            if k >= end:
                break
            if m[k] == "{":
                close = match_close(m, k)
                body = (k, close)
                k = close
                break
            if m[k] == ";":
                k += 1
                break
            w = re.match(r"(\w+)", m[k:])
            if w and w.group(1) in CLAUSE_KEYWORDS:
                h = k + w.end()
                q = h
                while q < end and m[q] not in "{;":
                    q += 1
                cname = norm(lx.nocomment[h:q])
                if q < end and m[q] == "{":
                    close = match_close(m, q)
                    clauses.append(Clause(w.group(1), cname, lx.nocomment[q + 1:close - 1], line_of(lx.text, k)))
                    k = close
                    continue
                clauses.append(Clause(w.group(1), cname, "", line_of(lx.text, k)))
                k = q
                continue
            # return type or where clause: up to the next clause keyword, '{' or ';' at depth 0
            q = k
            while q < end:
                if m[q] in "([":
                    q = match_close(m, q)
                    continue
                if m[q] in "{;":
                    break
                w2 = re.match(r"(\w+)", m[q:])
                if w2 and (q == 0 or not (m[q - 1].isalnum() or m[q - 1] == "_")):
                    if w2.group(1) in CLAUSE_KEYWORDS:
                        break
                    q += w2.end()
                    continue
                q += 1
            sig_end = q
            k = q
        sig = norm(lx.nocomment[item_start:sig_end])
        sig = re.sub(r"^(#\[[^\]]*\]\s*)+", "", sig)
        it = Item("fn", name, module, owner, is_pub and public_ctx, attrs, docs, sig, clauses, path, line, dialect,
                  item_start, k, body)
        return it, k

    def _ghost_block(self, inner: str):
        for mm in re.finditer(r"from\s+([\w.]+)\s+use\s+(.*?)(?=\bfrom\s|\Z)", inner, re.S):
            source = mm.group(1)
            for part in mm.group(2).split(","):
                part = norm(part)
                if not part:
                    continue
                pm = re.match(r"(\S+)(?:\s+as\s+(\S+))?$", part)
                if pm:
                    self.ghost_imports[pm.group(2) or pm.group(1)] = (source, pm.group(1))

    # Convenience views
    def all_items(self):
        def walk(items):
            for it in items:
                yield it
                yield from walk(it.children)
        yield from walk(self.items)

    def public_items(self):
        for it in self.all_items():
            if it.kind in ("impl",):
                continue
            if it.public and it.kind not in ("ghost_block",):
                yield it

    def find_type_item(self, name: str):
        """`types.X` or `types.mod-X` (as clauses write them)."""
        cands = [name]
        mod = ()
        if "-" in name:
            a, _, b = name.partition("-")
            mod, cands = (a,), [b]
        for it in self.items_all_cached():
            if it.kind in ("const", "static", "struct", "enum", "type", "union") and it.name in cands \
                    and it.owner is None and it.module == mod:
                return it
        return None

    _cache = None

    def items_all_cached(self):
        if self._cache is None:
            self._cache = list(self.all_items())
        return self._cache


# ---------------------------------------------------------------------------
# Specs (AnTT)
# ---------------------------------------------------------------------------

@dataclass
class SpecDef:
    names: list
    module: str
    file: str
    line: int
    text: str

    @property
    def key(self) -> str:
        return f"{self.module}.{self.names[0]}"

    def normalized(self) -> str:
        lines = [re.sub(r"(^|\s)--.*$", "", ln) for ln in self.text.splitlines()]
        return norm("\n".join(lines))


_SPEC_TOKEN = re.compile(r"[^\s()\[\]{},;]+")
_DECL = re.compile(
    r"^(?:abbrev\s+)?(?:pub\s+)?(?:(?:data|record|abbrev|def|theorem|lemma)\s+)?(?:pub\s+)?([^\s:()]+)\s*(?:\{[^}]*\}\s*)*:"
)


class Specs:
    def __init__(self, crate_dir: str):
        self.crate_dir = os.path.abspath(crate_dir)
        self.defs: list[SpecDef] = []
        self.by_name: dict = {}
        self.type_imports: dict = {}  # name in specs -> types-name
        d = os.path.join(self.crate_dir, "specs")
        if os.path.isdir(d):
            for rootd, _, files in os.walk(d):
                for f in sorted(files):
                    if f.endswith(".antt"):
                        self._read(os.path.join(rootd, f))
        for sd in self.defs:
            for n in sd.names:
                self.by_name.setdefault(n, []).append(sd)

    def _read(self, path):
        module = os.path.splitext(os.path.relpath(path, os.path.join(self.crate_dir, "specs")))[0].replace(os.sep, ".")
        with open(path, encoding="utf-8") as fh:
            lines = fh.read().splitlines()
        chunks = []
        cur = None
        for idx, ln in enumerate(lines):
            if ln.strip() == "" or ln.lstrip().startswith("--"):
                if cur is not None:
                    cur[1].append(ln)
                continue
            if not ln[0].isspace():
                cur = [idx + 1, [ln]]
                chunks.append(cur)
            elif cur is not None:
                cur[1].append(ln)
        current = None
        for (lineno, body) in chunks:
            first = body[0]
            text = "\n".join(body).rstrip()
            if re.match(r"^(pub\s+)?from\s", first):
                self._imports(text)
                continue
            if re.match(r"^(pub\s+)?mod\s", first) or first.startswith("open ") or first.startswith("import "):
                continue
            if re.match(r"^(abbrev\s+)?mutual\b", first):
                names = []
                for ln in body[1:]:
                    dm = re.match(r"^\s+(?:pub\s+)?(?:data\s+|record\s+)?([^\s:()]+)\s*(?:\{[^}]*\}\s*)*:", ln)
                    if dm and len(ln) - len(ln.lstrip()) <= 4:
                        names.append(dm.group(1))
                    elif dm:
                        names.append(dm.group(1))  # constructors / fields
                sd = SpecDef(_dedup(names) or ["mutual@%d" % lineno], module, path, lineno, text)
                self.defs.append(sd)
                current = sd
                continue
            dm = _DECL.match(first)
            if dm and (re.match(r"^(abbrev|pub|data|record|def|theorem|lemma)\b", first)):
                names = [dm.group(1)]
                if re.match(r"^(pub\s+)?(data|record)\b", first):
                    for ln in body[1:]:
                        cm = re.match(r"^\s+([^\s:()]+)\s*:", ln)
                        if cm:
                            names.append(cm.group(1))
                sd = SpecDef(names, module, path, lineno, text)
                self.defs.append(sd)
                current = sd
                continue
            head = first.split()[0]
            if current is not None and head in current.names:
                current.text += "\n" + text
                continue
            target = next((sd for sd in self.defs if sd.module == module and head in sd.names), None)
            if target is not None:
                target.text += "\n" + text
                current = target
                continue
            sd = SpecDef([head], module, path, lineno, text)
            self.defs.append(sd)
            current = sd

    def _imports(self, text):
        mm = re.match(r"^(?:pub\s+)?from\s+([\w.]+)\s+use\s+(.*)$", text, re.S)
        if not mm:
            return
        if mm.group(1).endswith(".types"):
            for part in mm.group(2).split(","):
                part = norm(part)
                pm = re.match(r"(\S+)(?:\s+as\s+(\S+))?$", part)
                if pm:
                    self.type_imports[pm.group(2) or pm.group(1)] = pm.group(1)

    def lookup(self, name: str, module_hint: str | None = None):
        c = self.by_name.get(name, [])
        if module_hint:
            for sd in c:
                if sd.module == module_hint:
                    return sd
        return c[0] if c else None

    def deps(self, sd: SpecDef):
        """Spec definitions and crate types that `sd` names directly."""
        defs, types = [], []
        own = set(sd.names)
        for tok in set(_SPEC_TOKEN.findall(sd.normalized())):
            for t in {tok, tok.split(".")[-1]}:
                if t in own:
                    continue
                other = self.lookup(t, sd.module) if t in self.by_name else None
                if other is not None and other is not sd:
                    defs.append(other)
                if t in self.type_imports:
                    types.append(self.type_imports[t])
        return _dedup_obj(defs), sorted(set(types))


def _dedup(xs):
    seen, out = set(), []
    for x in xs:
        if x not in seen:
            seen.add(x)
            out.append(x)
    return out


def _dedup_obj(xs):
    seen, out = set(), []
    for x in xs:
        if id(x) not in seen:
            seen.add(id(x))
            out.append(x)
    return out


# ---------------------------------------------------------------------------
# Citations from clauses
# ---------------------------------------------------------------------------

_SPECS_REF = re.compile(r"\bspecs\.([\w?'-]+(?:\.[\w?'-]+)*)")
_TYPES_REF = re.compile(r"\btypes\.([\w-]+)")


@dataclass
class Citations:
    specs: list          # SpecDef, transitive
    types: list          # Item (consts, structs, enums) cited by clauses or specs
    unresolved: list     # names written as specs.X / types.X that no definition matched
    external: list       # ghost-imported names from other crates


def clause_refs(text: str, ghost_imports: dict):
    """(spec names, type names, ghost-imported names) written in a clause."""
    specs_names = []
    for mm in _SPECS_REF.finditer(text):
        parts = mm.group(1).split(".")
        specs_names.append((parts[-1], parts[-2] if len(parts) > 1 else None))
    types_names = [mm.group(1) for mm in _TYPES_REF.finditer(text)]
    ghost = []
    stripped = _SPECS_REF.sub(" ", _TYPES_REF.sub(" ", text))
    for tok in set(_SPEC_TOKEN.findall(stripped)):
        for t in {tok, tok.split(".")[-1]}:
            if t in ghost_imports:
                ghost.append(t)
    return specs_names, types_names, sorted(set(ghost))


def cite(item: Item, crate: CrateReader, specs: Specs) -> Citations:
    texts = [c.text for c in item.clauses]
    direct_specs, direct_types, unresolved, external = [], [], [], []
    for t in texts:
        sn, tn, gn = clause_refs(t, crate.ghost_imports)
        for (name, mod) in sn:
            sd = specs.lookup(name, mod)
            if sd is None:
                if mod is not None and specs.lookup(mod) is None and any(d.module == mod for d in specs.defs):
                    continue  # `specs.Grammar` alone names a module
                if any(d.module == name for d in specs.defs):
                    continue
                unresolved.append("specs." + (mod + "." if mod else "") + name)
            else:
                direct_specs.append(sd)
        for tname in tn:
            ti = crate.find_type_item(tname)
            if ti is None:
                unresolved.append("types." + tname)
            else:
                direct_types.append(ti)
        for g in gn:
            source, orig = crate.ghost_imports[g]
            if ".specs" in source and _crate_of(source) == _crate_of_reader(crate, source):
                hint = source.split(".specs")[-1].strip(".") or None
                sd = specs.lookup(orig, hint)
                if sd is not None:
                    direct_specs.append(sd)
                    continue
            ti = crate.find_type_item(orig) if source.endswith(".types") else None
            if ti is not None:
                direct_types.append(ti)
            else:
                external.append(f"{source}.{orig}")
    # transitive closure over specs
    seen, order, stack = set(), [], list(direct_specs)
    while stack:
        sd = stack.pop()
        if id(sd) in seen:
            continue
        seen.add(id(sd))
        order.append(sd)
        ds, ts = specs.deps(sd)
        stack.extend(ds)
        for tname in ts:
            ti = crate.find_type_item(tname)
            if ti is not None:
                direct_types.append(ti)
    order.sort(key=lambda s: (s.module, s.line))
    types = _dedup_obj(direct_types)
    types.sort(key=lambda t: t.qualname)
    return Citations(order, types, sorted(set(unresolved)), sorted(set(external)))


def _crate_of(source: str) -> str:
    parts = source.split(".")
    return parts[1] if len(parts) > 1 and parts[0] == "Rattle" else source


def _crate_of_reader(crate: CrateReader, source: str) -> str:
    # A ghost import of `Rattle.<this crate>.specs...` cites this crate's specs. The crate's own
    # name is in its BUILD file; if that is missing, accept any `Rattle.X.specs` source whose
    # spec name resolves locally.
    b = read_build(crate.root_dir)
    return b.name if b.name else _crate_of(source)


# ---------------------------------------------------------------------------
# BUILD.bazel
# ---------------------------------------------------------------------------

@dataclass
class BuildInfo:
    path: str | None
    rule: str | None
    name: str | None
    axioms: list
    unproved: list
    proved: str | None           # "False" if set to False
    proves_on_build: str | None
    raw: str = ""


def _list_attr(text, attr):
    mm = re.search(attr + r"\s*=\s*\[(.*?)\]", text, re.S)
    if not mm:
        return []
    return re.findall(r"\"([^\"]*)\"", re.sub(r"#.*", "", mm.group(1)))


_BUILD_CACHE: dict = {}


def read_build(crate_dir: str) -> BuildInfo:
    crate_dir = os.path.abspath(crate_dir)
    if crate_dir in _BUILD_CACHE:
        return _BUILD_CACHE[crate_dir]
    p = os.path.join(crate_dir, "BUILD.bazel")
    if not os.path.exists(p):
        info = BuildInfo(None, None, None, [], [], None, None)
    else:
        raw = read_text(p)
        code = re.sub(r"#.*", "", raw)
        rm = re.search(r"(rattle_\w+)\s*\(", code)
        nm = re.search(r"\bname\s*=\s*\"([^\"]+)\"", code)
        pv = re.search(r"\bproved\s*=\s*(\w+)", code)
        pob = re.search(r"\bproves_on_build\s*=\s*(\w+)", code)
        info = BuildInfo(p, rm.group(1) if rm else None, nm.group(1) if nm else None, _list_attr(code, "axioms"),
                         _list_attr(code, "unproved"), pv.group(1) if pv else None, pob.group(1) if pob else None, raw)
    _BUILD_CACHE[crate_dir] = info
    return info


def trust_lines(info: BuildInfo) -> list:
    """What the build file takes on trust, as normalized lines (for hashing and diffing)."""
    out = [f"axiom {a}" for a in info.axioms] + [f"unproved {u}" for u in info.unproved]
    if info.proved is not None:
        out.append(f"proved = {info.proved}")
    if info.proves_on_build is not None:
        out.append(f"proves_on_build = {info.proves_on_build}")
    return out
