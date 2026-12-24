"""Authoritative source-level module, export, and API reachability discovery for Rattle crates.

Resolves:
- private and public modules (`mod`, `pub mod`, inline blocks, file modules, `#[path = "..."]`)
- nested re-exports (`pub use hidden::sub::foo;`)
- grouped imports (`pub use a::{b, c::{d, e}};`, `self` inside groups)
- aliases and chained aliases (`pub use a::b as c;`)
- local and unresolved globs (`pub use a::*;`)
- cycles in module/use graphs (terminates cleanly at fixed point)
- duplicate export paths (one canonical definition with all `export_paths` recorded)
- public types, traits, inherent methods, and trait impl methods
- `#[cfg(...)]` conditional compilation (three-valued: active / inactive / unknown)
- `macro_rules!` and item-position macro invocations (marked incomplete rather than guessed)
- optional reconciliation against compiler `.rti` interface files or JSON export metadata

Standard library only. Does not execute macros, build scripts, or Bazel.
"""

from __future__ import annotations

import json
import os
import re
from dataclasses import dataclass, field

import rattle_text as rt

MAX_USE_DEPTH = 32
MAX_FIXED_POINT_ITERS = 128
MAX_REEXPORT_EXPANSIONS_PER_MOD = 64

_TARGET_DEFAULTS = {
    "x86_64-linux": {
        "target_arch": "x86_64",
        "target_os": "linux",
        "target_family": "unix",
        "target_pointer_width": "64",
        "target_env": "gnu",
        "unix": True,
    },
    "x86_64-unknown-linux-gnu": {
        "target_arch": "x86_64",
        "target_os": "linux",
        "target_family": "unix",
        "target_pointer_width": "64",
        "target_env": "gnu",
        "unix": True,
    },
    "x86_64-unknown-linux-musl": {
        "target_arch": "x86_64",
        "target_os": "linux",
        "target_family": "unix",
        "target_pointer_width": "64",
        "target_env": "musl",
        "unix": True,
    },
    "aarch64-linux": {
        "target_arch": "aarch64",
        "target_os": "linux",
        "target_family": "unix",
        "target_pointer_width": "64",
        "target_env": "gnu",
        "unix": True,
    },
    "aarch64-unknown-linux-gnu": {
        "target_arch": "aarch64",
        "target_os": "linux",
        "target_family": "unix",
        "target_pointer_width": "64",
        "target_env": "gnu",
        "unix": True,
    },
    "aarch64-apple-darwin": {
        "target_arch": "aarch64",
        "target_os": "macos",
        "target_family": "unix",
        "target_pointer_width": "64",
        "target_env": "",
        "unix": True,
    },
    "x86_64-apple-darwin": {
        "target_arch": "x86_64",
        "target_os": "macos",
        "target_family": "unix",
        "target_pointer_width": "64",
        "target_env": "",
        "unix": True,
    },
    "x86_64-pc-windows-msvc": {
        "target_arch": "x86_64",
        "target_os": "windows",
        "target_family": "windows",
        "target_pointer_width": "64",
        "target_env": "msvc",
        "windows": True,
    },
    "wasm32-unknown-unknown": {
        "target_arch": "wasm32",
        "target_os": "unknown",
        "target_family": "wasm",
        "target_pointer_width": "32",
        "target_env": "",
    },
}

_CFG_BARE_FLAGS = {"unix", "windows", "test", "debug_assertions"}

_ITEM_KW = re.compile(
    r"(?P<vis>pub(?:\s*\([^)]*\))?\s+)?"
    r"(?P<quals>(?:(?:const|unsafe|async|default|extern(?:\s*\"[^\"]*\")?)\s+)*)"
    r"(?P<kw>(?:fn|struct|enum|union|const|static|trait|impl|mod|type|use|ghost|extern\s+crate)\b|macro_rules!(?=\s|$))"
)

_MACRO_INVOC = re.compile(r"((?:[A-Za-z_]\w*::)*[A-Za-z_]\w*)\s*!\s*([(\[{])")
_TRUST_ATTR_NAMES = {"trusted", "trust", "axiom", "allow_unproved", "unproved", "assume"}
_EXTERNAL_TRAIT_NAMES = {
    "Clone", "Copy", "Drop", "Debug", "Display", "Default", "Eq", "PartialEq",
    "Ord", "PartialOrd", "Hash", "Send", "Sync", "Sized", "Unpin",
    "From", "Into", "TryFrom", "TryInto", "AsRef", "AsMut", "Deref", "DerefMut",
    "Iterator", "IntoIterator", "Index", "IndexMut", "Add", "Sub", "Mul", "Div",
    "Rem", "Neg", "Not", "BitAnd", "BitOr", "BitXor", "Shl", "Shr",
    "Error", "Fmt", "Write", "Read",
}


# ---------------------------------------------------------------------------
# cfg evaluation (three-valued: True, False, "unknown")
# ---------------------------------------------------------------------------

@dataclass
class CfgContext:
    target: str = "x86_64-linux"
    features: set[str] = field(default_factory=set)
    features_known: bool = False
    flags: dict[str, str | bool] = field(default_factory=dict)

    def lookup_kv(self, key: str, val: str):
        if key == "feature":
            if val in self.features:
                return True
            return False if self.features_known else "unknown"
        if key in self.flags:
            fv = self.flags[key]
            return (fv == val) if isinstance(fv, str) else "unknown"
        td = _TARGET_DEFAULTS.get(self.target)
        if td is None:
            return "unknown"
        if key in td and isinstance(td[key], str):
            return td[key] == val
        if key in ("target_os", "target_arch", "target_family", "target_pointer_width", "target_env"):
            return False
        return "unknown"

    def lookup_flag(self, flag: str):
        if flag in self.flags:
            return bool(self.flags[flag])
        if flag == "test":
            return False
        td = _TARGET_DEFAULTS.get(self.target)
        if td is not None and flag in _CFG_BARE_FLAGS:
            return bool(td.get(flag, False))
        return "unknown"

    def summary(self) -> dict:
        return {
            "target": self.target,
            "features": sorted(self.features),
            "features_known": self.features_known,
            "flags": {k: self.flags[k] for k in sorted(self.flags)},
        }


def _split_top_level_commas(text: str) -> list[str]:
    parts, depth, start = [], 0, 0
    in_str = False
    i = 0
    while i < len(text):
        c = text[i]
        if in_str:
            if c == "\\":
                i += 2
                continue
            if c == '"':
                in_str = False
        else:
            if c == '"':
                in_str = True
            elif c in "([{":
                depth += 1
            elif c in ")]}":
                depth = max(0, depth - 1)
            elif c == "," and depth == 0:
                seg = text[start:i].strip()
                if seg:
                    parts.append(seg)
                start = i + 1
        i += 1
    tail = text[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def eval_cfg_expr(expr: str, ctx: CfgContext):
    """Evaluate a Rust/Rattle cfg(...) expression returning True, False, or 'unknown'."""
    s = expr.strip()
    if not s:
        return "unknown"
    m = re.match(r"^(all|any|not)\s*\((.*)\)$", s, re.S)
    if m:
        op, inner = m.group(1), m.group(2)
        args = _split_top_level_commas(inner)
        if op == "not":
            if len(args) != 1:
                return "unknown"
            v = eval_cfg_expr(args[0], ctx)
            return "unknown" if v == "unknown" else (not v)
        vals = [eval_cfg_expr(a, ctx) for a in args]
        if op == "all":
            if any(v is False for v in vals):
                return False
            if any(v == "unknown" for v in vals):
                return "unknown"
            return True
        if op == "any":
            if any(v is True for v in vals):
                return True
            if any(v == "unknown" for v in vals):
                return "unknown"
            return False
    mkv = re.match(r'^([A-Za-z_]\w*)\s*=\s*"((?:[^"\\]|\\.)*)"$', s)
    if mkv:
        return ctx.lookup_kv(mkv.group(1), mkv.group(2))
    if re.fullmatch(r"[A-Za-z_]\w*", s):
        return ctx.lookup_flag(s)
    return "unknown"


def _eval_attrs_cfg(attrs: list[str], ctx: CfgContext) -> tuple[bool | str, list[str], list[str]]:
    """Return (cfg_state, unknown_cfg_exprs, cfg_attr_notes)."""
    state: bool | str = True
    unknowns: list[str] = []
    cfg_attrs: list[str] = []
    for a in attrs:
        m = re.match(r"^#!?\[\s*cfg\s*\((.*)\)\s*\]$", a, re.S)
        if m:
            expr = rt.norm(m.group(1))
            val = eval_cfg_expr(expr, ctx)
            if val is False:
                return False, unknowns, cfg_attrs
            if val == "unknown":
                state = "unknown"
                unknowns.append(expr)
            continue
        ma = re.match(r"^#!?\[\s*cfg_attr\s*\((.*)\)\s*\]$", a, re.S)
        if ma:
            parts = _split_top_level_commas(ma.group(1))
            if parts:
                expr = rt.norm(parts[0])
                val = eval_cfg_expr(expr, ctx)
                if val is not False:
                    cfg_attrs.append(rt.norm(a))
                    if val == "unknown":
                        state = "unknown"
                        unknowns.append(expr)
    return state, unknowns, cfg_attrs


def _extract_path_attr(attrs: list[str]) -> str | None:
    for a in attrs:
        m = re.match(r'^#\[\s*path\s*=\s*"((?:[^"\\]|\\.)*)"\s*\]$', a)
        if m:
            return m.group(1)
    return None


def _item_trust_markers(attrs: list[str], quals: str, dialect: str, header: str = "") -> list[str]:
    markers: list[str] = []
    if dialect == "rs":
        markers.append("rust-dialect")
    if re.search(r"\bextern\b", quals):
        me = re.search(r'extern\s*"([^"]+)"', quals)
        markers.append(f"extern:{me.group(1)}" if me else "extern")
    if re.search(r"\bunsafe\b", quals):
        markers.append("unsafe")
    for a in attrs:
        m = re.match(r"#\[\s*(\w+)", a)
        if not m:
            continue
        name = m.group(1)
        if name in _TRUST_ATTR_NAMES:
            markers.append(rt.norm(a))
        elif name == "partial":
            markers.append("partial")
    if header and re.search(r"\bunsafe\s+(trait|impl)\b", header):
        if "unsafe" not in markers:
            markers.append("unsafe")
    return sorted(set(markers))


def _item_totality(attrs: list[str], dialect: str) -> str:
    has_total = any(re.match(r"#\[\s*total\b", a) for a in attrs)
    has_partial = any(re.match(r"#\[\s*partial\b", a) for a in attrs)
    if has_partial:
        return "partial"
    if has_total:
        return "total"
    if dialect == "rs":
        return "unknown"
    return "unknown"


# ---------------------------------------------------------------------------
# `use` tree parsing
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class UseLeaf:
    segments: tuple[str, ...]
    alias: str | None
    is_glob: bool
    is_self: bool
    is_underscore: bool
    leading_colons: bool
    raw: str

    @property
    def export_name(self) -> str | None:
        if self.is_glob or self.is_underscore:
            return None
        if self.alias:
            return self.alias
        if self.is_self:
            return self.segments[-1] if self.segments else None
        return self.segments[-1] if self.segments else None


def _parse_use_tree(text: str, prefix: tuple[str, ...] = (), leading_colons: bool = False, depth: int = 0) -> list[UseLeaf]:
    """Parse a Rust/Rattle `use` tree (after the `use` keyword, without trailing `;`)."""
    if depth > MAX_USE_DEPTH:
        return [UseLeaf(prefix, None, False, False, False, leading_colons, rt.norm(text))]
    s = text.strip()
    if not s:
        return []
    if s.startswith("::") and not prefix:
        leading_colons = True
        s = s[2:].strip()

    # Check if there is a top-level `{ ... }` group
    if s.startswith("{"):
        close = rt.match_close(s, 0)
        inner = s[1:close - 1]
        leaves: list[UseLeaf] = []
        for part in _split_top_level_commas(inner):
            leaves.extend(_parse_use_tree(part, prefix, leading_colons, depth + 1))
        return leaves

    # Find first `{` at depth 0
    brace = -1
    for idx, ch in enumerate(s):
        if ch == "{":
            brace = idx
            break
    if brace >= 0:
        head = s[:brace].strip()
        if head.endswith("::"):
            head = head[:-2].strip()
        seg_parts = tuple(p.strip() for p in head.split("::") if p.strip())
        close = rt.match_close(s, brace)
        inner = s[brace + 1:close - 1]
        leaves = []
        for part in _split_top_level_commas(inner):
            leaves.extend(_parse_use_tree(part, prefix + seg_parts, leading_colons, depth + 1))
        return leaves

    # Check `as alias`
    alias = None
    is_underscore = False
    ma = re.match(r"^(.*?)\s+as\s+(\S+)\s*$", s, re.S)
    if ma:
        s = ma.group(1).strip()
        alias_tok = ma.group(2).strip()
        if alias_tok == "_":
            is_underscore = True
        else:
            alias = alias_tok

    if s == "self":
        return [UseLeaf(prefix, alias, False, True, is_underscore, leading_colons, rt.norm(text))]
    if s == "*":
        return [UseLeaf(prefix, None, True, False, False, leading_colons, rt.norm(text))]
    if s.endswith("::*"):
        base = tuple(p.strip() for p in s[:-3].split("::") if p.strip())
        return [UseLeaf(prefix + base, None, True, False, False, leading_colons, rt.norm(text))]

    seg_parts = tuple(p.strip() for p in s.split("::") if p.strip())
    if seg_parts and seg_parts[-1] == "self":
        return [UseLeaf(prefix + seg_parts[:-1], alias, False, True, is_underscore, leading_colons, rt.norm(text))]
    return [UseLeaf(prefix + seg_parts, alias, False, False, is_underscore, leading_colons, rt.norm(text))]


# ---------------------------------------------------------------------------
# Data model for discovery
# ---------------------------------------------------------------------------

def _strip_impl_generics(header: str) -> str:
    """Strip leading qualifiers, `impl`, and a balanced `<...>` generic parameter list."""
    m = re.search(r"\bimpl\b\s*", header)
    if not m:
        return header.strip()
    rest = header[m.end():].lstrip()
    if rest.startswith("<"):
        depth = 0
        i = 0
        while i < len(rest):
            ch = rest[i]
            if ch == "<":
                depth += 1
            elif ch == ">" and (i == 0 or rest[i - 1] != "-"):
                depth -= 1
                if depth == 0:
                    rest = rest[i + 1:].lstrip()
                    break
            i += 1
    return rest


def _split_top_level_for(own: str) -> tuple[str, str] | None:
    """Split `Trait<...> for Type<...>` on ` for ` at angle/paren depth 0."""
    depth = 0
    i = 0
    n = len(own)
    while i < n:
        ch = own[i]
        if ch in "<([":
            depth += 1
        elif ch in ">)]":
            if ch == ">" and i > 0 and own[i - 1] == "-":
                i += 1
                continue
            depth = max(0, depth - 1)
        elif depth == 0 and own.startswith(" for ", i):
            return own[:i].strip(), own[i + 5:].strip()
        i += 1
    return None


def _strip_generics(type_name: str) -> str:
    s = type_name.strip()
    while s.startswith("&"):
        s = s[1:].strip()
        if s.startswith("'"):
            s = re.sub(r"^'\w+\s*", "", s)
        if s.startswith("mut "):
            s = s[4:].strip()
    s = re.sub(r"<.*$", "", s).strip()
    return s


def _namespace_of(kind: str) -> str | None:
    if kind in ("struct", "enum", "union", "trait", "type"):
        return "type"
    if kind in ("fn", "const", "static"):
        return "value"
    return None


@dataclass
class DiscoveredItem:
    canonical_id: str
    kind: str                    # fn, trait_method, struct, enum, union, const, static, type, trait, impl, ghost, ghost_block
    name: str
    module: tuple[str, ...]
    owner: str | None            # None for top-level, impl header for methods
    owner_type: str | None       # bare type name (stripped generics) for inherent/trait impl methods
    impl_trait: str | None       # trait name for `impl Trait for Type`, else None
    declared_pub: bool           # declared `pub` in its enclosing scope
    defined_public: bool         # public within its module (even if enclosing module is private)
    reachable_api: bool = False  # reachable from crate root public export graph
    export_paths: set[str] = field(default_factory=set)
    attrs: list[str] = field(default_factory=list)
    quals: str = ""
    signature: str = ""
    clauses: list[rt.Clause] = field(default_factory=list)
    file: str = ""
    line: int = 0
    dialect: str = "rt"
    detail: str = ""
    cfg_state: bool | str = True
    trust_markers: list[str] = field(default_factory=list)
    totality: str = "unknown"
    children: list["DiscoveredItem"] = field(default_factory=list)
    rt_item: rt.Item | None = None


@dataclass
class UseStmt:
    module: tuple[str, ...]
    leaves: list[UseLeaf]
    is_pub: bool
    vis: str
    cfg_state: bool | str
    file: str
    line: int
    raw: str


@dataclass
class UnknownExport:
    kind: str
    path: str
    file: str
    line: int
    reason: str
    cfg_scope: str = ""

    def to_dict(self) -> dict:
        d = {
            "kind": self.kind,
            "path": self.path,
            "file": self.file,
            "line": self.line,
            "reason": self.reason,
        }
        if self.cfg_scope:
            d["cfg_scope"] = self.cfg_scope
        return d


@dataclass
class ModuleInfo:
    path: tuple[str, ...]
    file: str
    dialect: str
    declared_pub: bool
    items: list[DiscoveredItem] = field(default_factory=list)
    submodules: dict[str, tuple[tuple[str, ...], bool]] = field(default_factory=dict)
    use_stmts: list[UseStmt] = field(default_factory=list)
    local_defs: dict[str, dict[str, set[tuple[str, object]]]] = field(
        default_factory=lambda: {"mod": {}, "type": {}, "value": {}}
    )
    pub_exports: dict[str, dict[str, set[tuple[str, object]]]] = field(
        default_factory=lambda: {"mod": {}, "type": {}, "value": {}}
    )
    all_imports: dict[str, dict[str, set[tuple[str, object]]]] = field(
        default_factory=lambda: {"mod": {}, "type": {}, "value": {}}
    )


@dataclass
class DiscoveryResult:
    crate_dir: str
    crate_name: str
    root_file: str | None
    cfg_context: CfgContext
    files: dict[str, rt.Lexed]
    inner_attrs: list[str]
    ghost_imports: dict[str, tuple[str, str]]
    modules: dict[tuple[str, ...], ModuleInfo]
    items_by_id: dict[str, DiscoveredItem]
    all_items: list[DiscoveredItem]
    unknown_exports: list[UnknownExport]
    incomplete_reasons: list[str]
    missing_modules: list[str]
    macro_definitions: list[dict]
    macro_invocations: list[dict]
    unresolved_uses: list[dict]
    cfg_unknowns: list[dict]
    cycle_notes: list[str]
    scan_completeness: str       # complete | incomplete | unavailable
    enumeration_completeness: str = ""  # complete | incomplete | unavailable
    reconciliation: dict = field(default_factory=dict)

    def rel(self, path: str) -> str:
        return os.path.relpath(path, self.crate_dir)


# ---------------------------------------------------------------------------
# Discovery engine
# ---------------------------------------------------------------------------

class ApiDiscoverer:
    def __init__(self, crate_dir: str, cfg_context: CfgContext | None = None):
        self.crate_dir = os.path.abspath(crate_dir)
        self.cfg_context = cfg_context or CfgContext()
        self.build = rt.read_build(self.crate_dir)
        self.crate_name = self.build.name or os.path.basename(self.crate_dir)
        self.files: dict[str, rt.Lexed] = {}
        self.inner_attrs: list[str] = []
        self.ghost_imports: dict[str, tuple[str, str]] = {}
        self.modules: dict[tuple[str, ...], ModuleInfo] = {}
        self.items_by_id: dict[str, DiscoveredItem] = {}
        self.all_items: list[DiscoveredItem] = []
        self.all_impls: list[DiscoveredItem] = []
        self.use_stmts: list[UseStmt] = []
        self.unknown_exports: list[UnknownExport] = []
        self.incomplete_reasons: list[str] = []
        self.missing_modules: list[str] = []
        self.macro_definitions: list[dict] = []
        self.macro_invocations: list[dict] = []
        self.unresolved_uses: list[dict] = []
        self.cfg_unknowns: list[dict] = []
        self.cycle_notes: list[str] = []
        self._seen_id_counts: dict[str, int] = {}
        self._active_files: set[str] = set()
        self._loaded_files_by_mod: dict[tuple[str, ...], str] = {}

    def _rel(self, path: str) -> str:
        return os.path.relpath(path, self.crate_dir) if path else ""

    def _unique_id(self, base: str) -> str:
        n = self._seen_id_counts.get(base, 0) + 1
        self._seen_id_counts[base] = n
        return base if n == 1 else f"{base} #{n}"

    def _add_unknown(self, kind: str, path: str, file_path: str, line: int, reason: str, cfg_scope: str = ""):
        self.unknown_exports.append(UnknownExport(kind, path, self._rel(file_path), line, reason, cfg_scope))
        if reason not in self.incomplete_reasons:
            self.incomplete_reasons.append(reason)

    def _ensure_module(self, mod_path: tuple[str, ...], file_path: str, dialect: str, declared_pub: bool) -> ModuleInfo:
        mod = self.modules.get(mod_path)
        if mod is None:
            mod = ModuleInfo(mod_path, file_path, dialect, declared_pub)
            self.modules[mod_path] = mod
        else:
            if declared_pub:
                mod.declared_pub = True
        return mod

    def discover(self) -> DiscoveryResult:
        root = rt.CrateReader.find_root(self.crate_dir)
        if root is None:
            self._add_unknown("missing_root", self.crate_name, self.crate_dir, 0,
                              "missing crate root (src/lib.rt, src/lib.rs, src/main.rt, or src/main.rs)")
            return DiscoveryResult(
                crate_dir=self.crate_dir,
                crate_name=self.crate_name,
                root_file=None,
                cfg_context=self.cfg_context,
                files=self.files,
                inner_attrs=self.inner_attrs,
                ghost_imports=self.ghost_imports,
                modules=self.modules,
                items_by_id=self.items_by_id,
                all_items=self.all_items,
                unknown_exports=self.unknown_exports,
                incomplete_reasons=self.incomplete_reasons,
                missing_modules=self.missing_modules,
                macro_definitions=self.macro_definitions,
                macro_invocations=self.macro_invocations,
                unresolved_uses=self.unresolved_uses,
                cfg_unknowns=self.cfg_unknowns,
                cycle_notes=self.cycle_notes,
                scan_completeness="unavailable",
                enumeration_completeness="unavailable",
            )

        self._read_file(root, (), True)
        self._resolve_exports()
        self._compute_reachability()

        completeness = "incomplete" if self.unknown_exports or self.incomplete_reasons else "complete"
        return DiscoveryResult(
            crate_dir=self.crate_dir,
            crate_name=self.crate_name,
            root_file=self._rel(root),
            cfg_context=self.cfg_context,
            files=self.files,
            inner_attrs=self.inner_attrs,
            ghost_imports=self.ghost_imports,
            modules=self.modules,
            items_by_id=self.items_by_id,
            all_items=self.all_items,
            unknown_exports=self.unknown_exports,
            incomplete_reasons=sorted(set(self.incomplete_reasons)),
            missing_modules=sorted(set(self.missing_modules)),
            macro_definitions=self.macro_definitions,
            macro_invocations=self.macro_invocations,
            unresolved_uses=self.unresolved_uses,
            cfg_unknowns=self.cfg_unknowns,
            cycle_notes=self.cycle_notes,
            scan_completeness=completeness,
            enumeration_completeness=completeness,
        )

    def _read_file(self, path: str, mod_path: tuple[str, ...], declared_pub: bool):
        abs_path = os.path.abspath(path)
        if abs_path in self._active_files:
            note = f"module file cycle at {self._rel(abs_path)}"
            if note not in self.cycle_notes:
                self.cycle_notes.append(note)
            return
        if mod_path in self._loaded_files_by_mod and self._loaded_files_by_mod[mod_path] == abs_path:
            return
        self._active_files.add(abs_path)
        self._loaded_files_by_mod[mod_path] = abs_path
        try:
            with open(abs_path, encoding="utf-8", errors="replace") as fh:
                text = fh.read()
            lx = rt.lex(text)
            self.files[abs_path] = lx
            dialect = "rt" if abs_path.endswith(".rt") else "rs"
            mod = self._ensure_module(mod_path, abs_path, dialect, declared_pub)
            self._parse_block(lx, abs_path, 0, len(text), mod, None, None, None, dialect, None, True)
        finally:
            self._active_files.discard(abs_path)

    def _register_local(self, mod: ModuleInfo, ns: str, name: str, ref: tuple[str, object], is_pub: bool):
        mod.local_defs[ns].setdefault(name, set()).add(ref)
        mod.all_imports[ns].setdefault(name, set()).add(ref)
        if is_pub:
            mod.pub_exports[ns].setdefault(name, set()).add(ref)

    def _parse_block(
        self,
        lx: rt.Lexed,
        path: str,
        i: int,
        end: int,
        mod: ModuleInfo,
        owner: str | None,
        owner_type: str | None,
        impl_trait: str | None,
        dialect: str,
        parent: DiscoveredItem | None,
        ctx_active: bool,
    ) -> list[DiscoveredItem]:
        m = lx.masked
        out: list[DiscoveredItem] = []
        while i < end:
            while i < end and m[i].isspace():
                i += 1
            if i >= end:
                break
            if m.startswith("#![", i):
                j = rt.match_close(m, i + 2)
                attr_txt = rt.norm(lx.nocomment[i:j])
                # A .rt module can explicitly select Rust dialect. Limit this
                # override to the current block, including inline modules.
                if re.fullmatch(r"#!\[\s*dialect\s*\(\s*Rust\s*\)\s*\]", attr_txt):
                    dialect = "rs"
                if parent is None and owner is None and not mod.path:
                    self.inner_attrs.append(attr_txt)
                cfg_state, unk_cfgs, cfg_attrs = _eval_attrs_cfg([attr_txt], self.cfg_context)
                if cfg_state == "unknown":
                    for expr in unk_cfgs:
                        self.cfg_unknowns.append({
                            "expr": expr, "file": self._rel(path), "line": rt.line_of(lx.text, i),
                            "scope": "::".join(mod.path) or "(root)",
                        })
                        self._add_unknown("unknown_cfg", expr, path, rt.line_of(lx.text, i),
                                          f"unknown #![cfg({expr})] for target {self.cfg_context.target}",
                                          cfg_scope=self.cfg_context.target)
                elif cfg_state is False:
                    return out
                i = j
                continue

            attrs: list[str] = []
            item_start = i
            while m.startswith("#[", i):
                j = rt.match_close(m, i + 1)
                attrs.append(rt.norm(lx.nocomment[i:j]))
                i = j
                while i < end and m[i].isspace():
                    i += 1

            line = rt.line_of(lx.text, item_start)
            cfg_state, unk_cfgs, cfg_attrs = _eval_attrs_cfg(attrs, self.cfg_context)
            item_active = ctx_active and (cfg_state is not False)

            kw = _ITEM_KW.match(m, i)
            if not kw:
                # Check for item-position macro invocation like `foo!(...)`, `foo!{...}`, `foo![...]`
                mac = _MACRO_INVOC.match(m, i)
                if mac:
                    mac_name = mac.group(1)
                    open_pos = mac.end() - 1
                    close = rt.match_close(m, open_pos)
                    j = close
                    while j < end and m[j].isspace():
                        j += 1
                    if j < end and m[j] == ";":
                        j += 1
                    if item_active:
                        rec = {
                            "name": mac_name,
                            "module": "::".join(mod.path) or "(root)",
                            "file": self._rel(path),
                            "line": line,
                            "raw": rt.norm(lx.nocomment[item_start:min(j, item_start + 120)]),
                        }
                        self.macro_invocations.append(rec)
                        self._add_unknown(
                            "unexpanded_macro",
                            f"{'::'.join(mod.path) + '::' if mod.path else ''}{mac_name}!",
                            path, line,
                            f"unexpanded macro invocation `{mac_name}!` may define or re-export public items",
                        )
                    i = j
                    continue

                # Skip unknown statement / block
                j = i
                while j < end and m[j] not in ";{":
                    j += 1
                if j < end and m[j] == "{":
                    j = rt.match_close(m, j)
                i = j + 1
                continue

            vis = (kw.group("vis") or "").strip()
            is_pub = vis == "pub"
            quals = rt.norm(lx.nocomment[kw.start("quals"):kw.end("quals")])
            kind = kw.group("kw")
            j = kw.end()

            if cfg_state is False:
                # Still skip cleanly over the disabled item
                i = self._skip_item(m, kind, j, end)
                continue

            if cfg_state == "unknown":
                scope_label = "::".join(mod.path) or "(root)"
                for expr in unk_cfgs:
                    self.cfg_unknowns.append({
                        "expr": expr, "file": self._rel(path), "line": line, "scope": scope_label,
                    })
                    self._add_unknown(
                        "unknown_cfg",
                        f"{scope_label}::{kind}@line{line}",
                        path, line,
                        f"unknown #[cfg({expr})] for target {self.cfg_context.target}",
                        cfg_scope=self.cfg_context.target,
                    )
            if cfg_attrs:
                for ca in cfg_attrs:
                    self._add_unknown(
                        "unknown_cfg_attr",
                        f"{'::'.join(mod.path) or '(root)'}::{kind}@line{line}",
                        path, line,
                        f"unresolved conditional attribute `{ca}`",
                        cfg_scope=self.cfg_context.target,
                    )

            if kind == "fn":
                it, j = self._parse_fn(lx, path, item_start, j, end, quals, attrs, line, mod,
                                       owner, owner_type, impl_trait, dialect, is_pub, parent, cfg_state)
                out.append(it)
            elif kind in ("struct", "enum", "union"):
                it, j = self._parse_adt(lx, path, item_start, j, end, kind, quals, attrs, line, mod,
                                        owner, dialect, is_pub, cfg_state)
                out.append(it)
            elif kind == "use":
                j = self._parse_use(lx, path, item_start, j, end, mod, vis, is_pub, cfg_state, line)
            elif kind in ("const", "static", "type", "extern crate"):
                it, j = self._parse_simple_item(lx, path, item_start, j, end, kind, quals, attrs, line, mod,
                                                owner, owner_type, impl_trait, dialect, is_pub, cfg_state)
                if it is not None:
                    out.append(it)
            elif kind == "ghost":
                it, j = self._parse_ghost(lx, path, item_start, j, end, attrs, line, mod, owner, dialect, is_pub, cfg_state)
                if it is not None:
                    out.append(it)
            elif kind in ("impl", "trait"):
                it, j = self._parse_impl_or_trait(lx, path, item_start, j, end, kind, quals, attrs, line, mod,
                                                  dialect, is_pub, cfg_state)
                if it is not None:
                    out.append(it)
            elif kind == "mod":
                j = self._parse_mod(lx, path, j, end, attrs, mod, is_pub, dialect, line, cfg_state)
            elif kind == "macro_rules!":
                nm = re.match(r"\s*(\w+)", m[j:])
                mname = nm.group(1) if nm else "?"
                k = j
                while k < end and m[k] not in "{([":
                    k += 1
                j = rt.match_close(m, k) if k < end else end
                exported = any("macro_export" in a for a in attrs)
                self.macro_definitions.append({
                    "name": mname,
                    "module": "::".join(mod.path) or "(root)",
                    "file": self._rel(path),
                    "line": line,
                    "macro_export": exported,
                })
                if exported:
                    self._add_unknown(
                        "macro_export",
                        mname,
                        path, line,
                        f"#[macro_export] macro `{mname}` is not expanded by static source scanner",
                    )
            else:
                j = j + 1

            if j <= i:
                raise RuntimeError(f"api_discovery made no progress at {path}:{rt.line_of(lx.text, i)}")
            i = j

        if parent is None:
            mod.items.extend(out)
        return out

    def _skip_item(self, m: str, kind: str, j: int, end: int) -> int:
        if kind in ("use", "const", "static", "type", "extern crate"):
            k = j
            while k < end and m[k] != ";":
                if m[k] in "{([":
                    k = rt.match_close(m, k)
                    continue
                k += 1
            return min(k + 1, end)
        k = j
        while k < end and m[k] not in ";{":
            if m[k] in "([":
                k = rt.match_close(m, k)
                continue
            k += 1
        if k < end and m[k] == "{":
            return rt.match_close(m, k)
        return min(k + 1, end)

    def _parse_use(self, lx, path, item_start, j, end, mod: ModuleInfo, vis: str, is_pub: bool, cfg_state, line: int) -> int:
        m = lx.masked
        k = j
        while k < end and m[k] != ";":
            if m[k] in "{([":
                k = rt.match_close(m, k)
                continue
            k += 1
        raw_tree = lx.nocomment[j:k]
        leaves = _parse_use_tree(raw_tree)
        self.use_stmts.append(UseStmt(mod.path, leaves, is_pub, vis, cfg_state, path, line, rt.norm(lx.nocomment[item_start:k])))
        return min(k + 1, end)

    def _parse_mod(self, lx, path, j, end, attrs, mod: ModuleInfo, is_pub: bool, dialect: str, line: int, cfg_state) -> int:
        m = lx.masked
        nm = re.match(r"\s*(\w+)", m[j:])
        name = nm.group(1) if nm else "?"
        k = j
        while k < end and m[k] not in ";{":
            k += 1
        child_path = mod.path + (name,)
        if k < end and m[k] == "{":
            close = rt.match_close(m, k)
            child_mod = self._ensure_module(child_path, path, dialect, is_pub)
            mod.submodules[name] = (child_path, is_pub)
            self._register_local(mod, "mod", name, ("mod", child_path), is_pub)
            self._parse_block(lx, path, k + 1, close - 1, child_mod, None, None, None, dialect, None, cfg_state is not False)
            return close
        # External file module
        mod.submodules[name] = (child_path, is_pub)
        self._register_local(mod, "mod", name, ("mod", child_path), is_pub)
        explicit_path = _extract_path_attr(attrs)
        base = os.path.dirname(path)
        stem = os.path.splitext(os.path.basename(path))[0]
        found = None
        if explicit_path:
            cand = os.path.join(base, explicit_path)
            if os.path.exists(cand):
                found = cand
        else:
            dirs = [base] if stem in ("lib", "main", "mod") else [os.path.join(base, stem)]
            for d in dirs:
                for rel_cand in (f"{name}.rt", f"{name}.rs", f"{name}/mod.rt", f"{name}/mod.rs"):
                    p = os.path.join(d, rel_cand)
                    if os.path.exists(p):
                        found = p
                        break
                if found:
                    break
        if found:
            self._read_file(found, child_path, is_pub)
        else:
            fq = "::".join(child_path)
            self.missing_modules.append(fq)
            self._add_unknown("missing_module", fq, path, line, f"declared module `{fq}` file not found")
        return min(k + 1, end)

    def _parse_fn(self, lx, path, item_start, j, end, quals, attrs, line, mod: ModuleInfo,
                  owner, owner_type, impl_trait, dialect, is_pub, parent, cfg_state):
        m = lx.masked
        nm = re.match(r"\s*(\w+)", m[j:])
        name = nm.group(1) if nm else "?"
        k = j + (nm.end() if nm else 0)
        while k < end and m[k].isspace():
            k += 1
        if k < end and m[k] == "<":
            depth = 0
            while k < end:
                if m[k] == "<":
                    depth += 1
                elif m[k] == ">" and (k == 0 or m[k - 1] != "-"):
                    depth -= 1
                    if depth == 0:
                        k += 1
                        break
                k += 1
        while k < end and k < end and m[k] not in "(;{":
            k += 1
        if k < end and m[k] == "(":
            k = rt.match_close(m, k)
        sig_end = k
        clauses: list[rt.Clause] = []
        body = None
        while k < end:
            while k < end and m[k].isspace():
                k += 1
            if k >= end:
                break
            if m[k] == "{":
                close = rt.match_close(m, k)
                body = (k, close)
                k = close
                break
            if m[k] == ";":
                k += 1
                break
            w = re.match(r"(\w+)", m[k:])
            if w and w.group(1) in rt.CLAUSE_KEYWORDS:
                h = k + w.end()
                q = h
                while q < end and m[q] not in "{;":
                    q += 1
                cname = rt.norm(lx.nocomment[h:q])
                if q < end and m[q] == "{":
                    close = rt.match_close(m, q)
                    clauses.append(rt.Clause(w.group(1), cname, lx.nocomment[q + 1:close - 1], rt.line_of(lx.text, k)))
                    k = close
                    continue
                clauses.append(rt.Clause(w.group(1), cname, "", rt.line_of(lx.text, k)))
                k = q
                continue
            q = k
            while q < end:
                if m[q] in "([":
                    q = rt.match_close(m, q)
                    continue
                if m[q] in "{;":
                    break
                w2 = re.match(r"(\w+)", m[q:])
                if w2 and (q == 0 or not (m[q - 1].isalnum() or m[q - 1] == "_")):
                    if w2.group(1) in rt.CLAUSE_KEYWORDS:
                        break
                    q += w2.end()
                    continue
                q += 1
            sig_end = q
            k = q
        sig = rt.norm(lx.nocomment[item_start:sig_end])
        sig = re.sub(r"^(#\[[^\]]*\]\s*)+", "", sig)

        is_trait_method = parent is not None and parent.kind == "trait"
        is_trait_impl_method = impl_trait is not None
        item_kind = "trait_method" if is_trait_method else "fn"
        defined_pub = is_pub or is_trait_method or is_trait_impl_method

        parts = list(mod.path)
        if owner:
            parts.append(owner)
        parts.append(name)
        cid = self._unique_id("::".join(parts))

        trust = _item_trust_markers(attrs, quals, dialect)
        totality = _item_totality(attrs, dialect)
        rt_it = rt.Item(
            "fn", name, mod.path, owner, defined_pub, attrs, "", sig, clauses,
            path, line, dialect, item_start, k, body,
        )
        it = DiscoveredItem(
            canonical_id=cid,
            kind=item_kind,
            name=name,
            module=mod.path,
            owner=owner,
            owner_type=owner_type,
            impl_trait=impl_trait,
            declared_pub=is_pub,
            defined_public=defined_pub,
            attrs=attrs,
            quals=quals,
            signature=sig,
            clauses=clauses,
            file=path,
            line=line,
            dialect=dialect,
            cfg_state=cfg_state,
            trust_markers=trust,
            totality=totality,
            rt_item=rt_it,
        )
        self.items_by_id[cid] = it
        self.all_items.append(it)
        if owner is None:
            self._register_local(mod, "value", name, ("item", cid), defined_pub)
        return it, k

    def _parse_adt(self, lx, path, item_start, j, end, kind, quals, attrs, line, mod: ModuleInfo,
                   owner, dialect, is_pub, cfg_state):
        m = lx.masked
        nm = re.match(r"\s*(\w+)", m[j:])
        name = nm.group(1) if nm else "?"
        k = j
        while k < end and m[k] not in ";{(":
            k += 1
        clauses: list[rt.Clause] = []
        if k < end and m[k] in "{(":
            close = rt.match_close(m, k)
            if m[k] == "(":
                while close < end and m[close] != ";":
                    close += 1
                close = min(close + 1, end)
            body_text = lx.nocomment[k:close]
            for g in re.finditer(r"\bghost\s+(\w+)\s*:\s*\{", m[k:close]):
                bs = k + g.end() - 1
                be = rt.match_close(m, bs)
                clauses.append(rt.Clause("ghost", g.group(1), lx.nocomment[bs + 1:be - 1], rt.line_of(lx.text, bs)))
            j = close
        else:
            body_text = ""
            j = min(k + 1, end)
        header = rt.norm(lx.nocomment[item_start:k])
        header = re.sub(r"^(#\[[^\]]*\]\s*)+", "", header)
        parts = list(mod.path) + ([owner] if owner else []) + [name]
        cid = self._unique_id("::".join(parts))
        trust = _item_trust_markers(attrs, quals, dialect)
        rt_it = rt.Item(kind, name, mod.path, owner, is_pub, attrs, "", header, clauses,
                        path, line, dialect, item_start, j, None, rt.norm(body_text))
        it = DiscoveredItem(
            canonical_id=cid,
            kind=kind,
            name=name,
            module=mod.path,
            owner=owner,
            owner_type=None,
            impl_trait=None,
            declared_pub=is_pub,
            defined_public=is_pub,
            attrs=attrs,
            quals=quals,
            signature=header,
            clauses=clauses,
            file=path,
            line=line,
            dialect=dialect,
            detail=rt.norm(body_text),
            cfg_state=cfg_state,
            trust_markers=trust,
            rt_item=rt_it,
        )
        self.items_by_id[cid] = it
        self.all_items.append(it)
        if owner is None:
            self._register_local(mod, "type", name, ("item", cid), is_pub)
        return it, j

    def _parse_simple_item(self, lx, path, item_start, j, end, kind, quals, attrs, line, mod: ModuleInfo,
                           owner, owner_type, impl_trait, dialect, is_pub, cfg_state):
        m = lx.masked
        k = j
        while k < end and m[k] != ";":
            if m[k] in "{([":
                k = rt.match_close(m, k)
                continue
            k += 1
        if kind == "extern crate":
            return None, min(k + 1, end)
        txt = lx.nocomment[item_start:k]
        nm = re.match(r"\s*(?:mut\s+)?(\w+)", m[j:])
        name = nm.group(1) if nm else "?"
        head, _, value = txt.partition("=")
        head = re.sub(r"^(#\[[^\]]*\]\s*)+", "", rt.norm(head))
        parts = list(mod.path) + ([owner] if owner else []) + [name]
        cid = self._unique_id("::".join(parts))
        trust = _item_trust_markers(attrs, quals, dialect)
        if dialect == "rs" and "include_str!" in lx.nocomment[j:k]:
            if "include_str!" not in trust:
                trust.append("include_str!")
                trust.sort()
        rt_it = rt.Item(kind, name, mod.path, owner, is_pub, attrs, "", head, [],
                        path, line, dialect, item_start, min(k + 1, end), None, rt.norm(value))
        it = DiscoveredItem(
            canonical_id=cid,
            kind=kind,
            name=name,
            module=mod.path,
            owner=owner,
            owner_type=owner_type,
            impl_trait=impl_trait,
            declared_pub=is_pub,
            defined_public=is_pub,
            attrs=attrs,
            quals=quals,
            signature=head,
            file=path,
            line=line,
            dialect=dialect,
            detail=rt.norm(value),
            cfg_state=cfg_state,
            trust_markers=trust,
            rt_item=rt_it,
        )
        self.items_by_id[cid] = it
        self.all_items.append(it)
        ns = _namespace_of(kind)
        if owner is None and ns:
            self._register_local(mod, ns, name, ("item", cid), is_pub)
        return it, min(k + 1, end)

    def _parse_ghost(self, lx, path, item_start, j, end, attrs, line, mod: ModuleInfo, owner, dialect, is_pub, cfg_state):
        m = lx.masked
        k = j
        while k < end and m[k] not in ";{":
            k += 1
        head = rt.norm(lx.nocomment[j:k])
        if k < end and m[k] == "{":
            close = rt.match_close(m, k)
            inner = lx.nocomment[k + 1:close - 1]
            if not head:
                for mm in re.finditer(r"from\s+([\w.]+)\s+use\s+(.*?)(?=\bfrom\s|\Z)", inner, re.S):
                    source = mm.group(1)
                    for part in mm.group(2).split(","):
                        part = rt.norm(part)
                        if not part:
                            continue
                        pm = re.match(r"(\S+)(?:\s+as\s+(\S+))?$", part)
                        if pm:
                            self.ghost_imports[pm.group(2) or pm.group(1)] = (source, pm.group(1))
                it = DiscoveredItem(
                    canonical_id=self._unique_id("::".join(list(mod.path) + ["ghost"])),
                    kind="ghost_block", name="ghost", module=mod.path, owner=owner,
                    owner_type=None, impl_trait=None, declared_pub=False, defined_public=False,
                    attrs=attrs, signature="ghost { .. }",
                    clauses=[rt.Clause("ghost_use", "", inner, line)],
                    file=path, line=line, dialect=dialect, cfg_state=cfg_state,
                )
            else:
                gm = re.match(r"(\w[\w-]*)", head)
                nm = gm.group(1) if gm else head
                cid = self._unique_id("::".join(list(mod.path) + ([owner] if owner else []) + [nm]))
                it = DiscoveredItem(
                    canonical_id=cid, kind="ghost", name=nm, module=mod.path, owner=owner,
                    owner_type=None, impl_trait=None, declared_pub=is_pub, defined_public=is_pub,
                    attrs=attrs, clauses=[rt.Clause("model", nm, inner, line)],
                    file=path, line=line, dialect=dialect, cfg_state=cfg_state,
                )
            k = close
            while k < end and m[k].isspace():
                k += 1
            if k < end and m[k] == ";":
                k += 1
            self.all_items.append(it)
            return it, k
        return None, min(k + 1, end)

    def _parse_impl_or_trait(self, lx, path, item_start, j, end, kind, quals, attrs, line, mod: ModuleInfo,
                             dialect, is_pub, cfg_state):
        m = lx.masked
        k = j
        while k < end and m[k] != "{":
            if m[k] == ";":
                break
            k += 1
        header = rt.norm(lx.nocomment[item_start:k])
        header = re.sub(r"^(#\[[^\]]*\]\s*)+", "", header)
        if k >= end or m[k] == ";":
            return None, min(k + 1, end)
        close = rt.match_close(m, k)
        if kind == "impl":
            h = _strip_impl_generics(header)
            h = re.sub(r"\s+where\b.*$", "", h)
            own = rt.norm(h)
            split = _split_top_level_for(own)
            if split is not None:
                tr_part, ty_part = split
                impl_trait = _strip_generics(tr_part)
                owner_type = _strip_generics(ty_part)
            else:
                impl_trait = None
                owner_type = _strip_generics(own)
            cid = self._unique_id("::".join(list(mod.path) + [own]))
            it = DiscoveredItem(
                canonical_id=cid, kind="impl", name=own, module=mod.path, owner=None,
                owner_type=owner_type, impl_trait=impl_trait, declared_pub=False,
                defined_public=False, attrs=attrs, quals=quals, signature=header,
                file=path, line=line, dialect=dialect, cfg_state=cfg_state,
                trust_markers=_item_trust_markers(attrs, quals, dialect, header),
            )
            kids = self._parse_block(lx, path, k + 1, close - 1, mod, own, owner_type, impl_trait, dialect, it, cfg_state is not False)
            it.children = kids
            self.all_impls.append(it)
            self.all_items.append(it)
            return it, close

        nm = re.match(r"\s*(\w+)", m[j:])
        own = nm.group(1) if nm else "?"
        cid = self._unique_id("::".join(list(mod.path) + [own]))
        it = DiscoveredItem(
            canonical_id=cid, kind="trait", name=own, module=mod.path, owner=None,
            owner_type=None, impl_trait=None, declared_pub=is_pub, defined_public=is_pub,
            attrs=attrs, quals=quals, signature=header, file=path, line=line,
            dialect=dialect, cfg_state=cfg_state,
            trust_markers=_item_trust_markers(attrs, quals, dialect, header),
        )
        kids = self._parse_block(lx, path, k + 1, close - 1, mod, own, own, None, dialect, it, cfg_state is not False)
        it.children = kids
        self.items_by_id[cid] = it
        self.all_items.append(it)
        self._register_local(mod, "type", own, ("item", cid), is_pub)
        return it, close

    # -----------------------------------------------------------------------
    # Fixed-point `use` / `pub use` export graph resolution
    # -----------------------------------------------------------------------

    def _resolve_path(self, mod: ModuleInfo, segments: tuple[str, ...], allow_private_import: bool = True) -> dict[str, set[tuple[str, object]]]:
        """Resolve a path relative to `mod`, returning {ns: set of TargetRef}."""
        out: dict[str, set[tuple[str, object]]] = {"mod": set(), "type": set(), "value": set()}
        if not segments:
            out["mod"].add(("mod", mod.path))
            return out

        first = segments[0]
        rest = segments[1:]
        current_mods: set[tuple[str, ...]] = set()
        if first == "crate":
            current_mods.add(())
        elif first == "self":
            current_mods.add(mod.path)
        elif first == "super":
            cur = mod.path
            if not cur:
                return out
            cur = cur[:-1]
            idx_r = 0
            while idx_r < len(rest) and rest[idx_r] == "super":
                if not cur:
                    return out
                cur = cur[:-1]
                idx_r += 1
            rest = rest[idx_r:]
            current_mods.add(cur)
        else:
            # First look in local defs / imports of `mod`
            src_maps = (mod.all_imports,) if allow_private_import else (mod.pub_exports,)
            if not rest:
                for sm in src_maps:
                    for ns in ("mod", "type", "value"):
                        out[ns].update(sm[ns].get(first, ()))
                return out
            for sm in src_maps:
                for kind, ref in sm["mod"].get(first, ()):
                    if kind == "mod":
                        current_mods.add(ref)
            if not current_mods and first in mod.submodules:
                current_mods.add(mod.submodules[first][0])
            if not current_mods and first == self.crate_name:
                current_mods.add(())

        if not rest:
            for mp in current_mods:
                out["mod"].add(("mod", mp))
            return out

        # Walk intermediate segments
        for seg in rest[:-1]:
            nxt: set[tuple[str, ...]] = set()
            for mp in current_mods:
                if seg == "self":
                    nxt.add(mp)
                    continue
                if seg == "super":
                    if mp:
                        nxt.add(mp[:-1])
                    continue
                mobj = self.modules.get(mp)
                if mobj is None:
                    continue
                for kind, ref in mobj.pub_exports["mod"].get(seg, ()):
                    if kind == "mod":
                        nxt.add(ref)
                if not nxt and seg in mobj.submodules:
                    nxt.add(mobj.submodules[seg][0])
            current_mods = nxt
            if not current_mods:
                return out

        last = rest[-1]
        for mp in current_mods:
            mobj = self.modules.get(mp)
            if mobj is None:
                continue
            for ns in ("mod", "type", "value"):
                out[ns].update(mobj.pub_exports[ns].get(last, ()))
            if allow_private_import and not out["mod"] and last in mobj.submodules:
                out["mod"].add(("mod", mobj.submodules[last][0]))
        return out

    def _resolve_exports(self):
        iters = min(MAX_FIXED_POINT_ITERS, max(64, len(self.modules) * 8 + 16))
        converged = False
        for _ in range(iters):
            changed = False
            for us in self.use_stmts:
                mod = self.modules.get(us.module)
                if mod is None or us.cfg_state is False:
                    continue
                for leaf in us.leaves:
                    if leaf.is_underscore:
                        continue
                    resolved = self._resolve_path(mod, leaf.segments, allow_private_import=True)
                    if leaf.is_glob:
                        for kind, target_mod_path in list(resolved["mod"]):
                            if kind != "mod":
                                continue
                            tmod = self.modules.get(target_mod_path)
                            if tmod is None:
                                continue
                            for ns in ("mod", "type", "value"):
                                for ename, refs in tmod.pub_exports[ns].items():
                                    for ref in refs:
                                        if ref not in mod.all_imports[ns].get(ename, ()):
                                            mod.all_imports[ns].setdefault(ename, set()).add(ref)
                                            changed = True
                                        if us.is_pub and ref not in mod.pub_exports[ns].get(ename, ()):
                                            mod.pub_exports[ns].setdefault(ename, set()).add(ref)
                                            changed = True
                    else:
                        ename = leaf.export_name
                        if not ename:
                            continue
                        for ns in ("mod", "type", "value"):
                            for ref in resolved[ns]:
                                if ref not in mod.all_imports[ns].get(ename, ()):
                                    mod.all_imports[ns].setdefault(ename, set()).add(ref)
                                    changed = True
                                if us.is_pub and ref not in mod.pub_exports[ns].get(ename, ()):
                                    mod.pub_exports[ns].setdefault(ename, set()).add(ref)
                                    changed = True
            if not changed:
                converged = True
                break
        if not converged:
            self._add_unknown(
                "fixed_point_limit",
                self.crate_name,
                self._loaded_files_by_mod.get((), self.crate_dir),
                0,
                f"export resolution fixed-point limit ({iters} iterations) reached before convergence",
            )

        # Audit unresolved `use` leaves after convergence
        for us in self.use_stmts:
            mod = self.modules.get(us.module)
            if mod is None or us.cfg_state is False:
                continue
            for leaf in us.leaves:
                if leaf.is_underscore:
                    continue
                resolved = self._resolve_path(mod, leaf.segments, allow_private_import=True)
                if leaf.is_glob:
                    mod_targets = [ref for kind, ref in resolved["mod"] if kind == "mod" and ref in self.modules]
                    if not mod_targets:
                        rec = {
                            "path": "::".join(leaf.segments) + "::*",
                            "module": "::".join(us.module) or "(root)",
                            "is_pub": us.is_pub,
                            "is_glob": True,
                            "file": self._rel(us.file),
                            "line": us.line,
                        }
                        self.unresolved_uses.append(rec)
                        if us.is_pub:
                            self._add_unknown(
                                "unresolved_glob",
                                rec["path"],
                                us.file, us.line,
                                f"unresolved public glob re-export `{rec['path']}`",
                            )
                else:
                    found_any = any(resolved[ns] for ns in ("mod", "type", "value"))
                    if not found_any:
                        rec = {
                            "path": "::".join(leaf.segments),
                            "module": "::".join(us.module) or "(root)",
                            "is_pub": us.is_pub,
                            "is_glob": False,
                            "file": self._rel(us.file),
                            "line": us.line,
                        }
                        self.unresolved_uses.append(rec)
                        if us.is_pub:
                            self._add_unknown(
                                "unresolved_reexport",
                                rec["path"],
                                us.file, us.line,
                                f"unresolved public re-export `{rec['path']}`",
                            )

    # -----------------------------------------------------------------------
    # Reachability from crate root `()`
    # -----------------------------------------------------------------------

    def _compute_reachability(self):
        root_mod = self.modules.get(())
        if root_mod is None:
            return

        # BFS over (mod_path, export_prefix_tuple, active_mod_stack)
        # Prevents cycles while still recording distinct non-cyclic alias paths.
        queue: list[tuple[tuple[str, ...], tuple[str, ...], frozenset[tuple[str, ...]]]] = [((), (), frozenset({()}))]
        seen_mod_prefixes: dict[tuple[str, ...], set[tuple[str, ...]]] = {(): {()}}
        reachable_types: dict[str, DiscoveredItem] = {}
        reachable_traits: dict[str, DiscoveredItem] = {}

        while queue:
            mp, prefix, active = queue.pop(0)
            mod = self.modules.get(mp)
            if mod is None:
                continue
            for ns in ("type", "value"):
                for ename, refs in sorted(mod.pub_exports[ns].items()):
                    epath = "::".join(prefix + (ename,))
                    for kind, target in refs:
                        if kind != "item":
                            continue
                        it = self.items_by_id.get(target)
                        if it is None:
                            continue
                        it.reachable_api = True
                        it.export_paths.add(epath)
                        if it.kind in ("struct", "enum", "union", "type"):
                            reachable_types[it.canonical_id] = it
                        elif it.kind == "trait":
                            reachable_traits[it.canonical_id] = it
                            for kid in it.children:
                                kid.reachable_api = True
                                kid.export_paths.add(f"{epath}::{kid.name}")
            for ename, refs in sorted(mod.pub_exports["mod"].items()):
                for kind, child_mp in refs:
                    if kind != "mod":
                        continue
                    if child_mp in active:
                        note = f"re-export module cycle: {'::'.join(mp) or '(root)'} -> {'::'.join(child_mp) or '(root)'}"
                        if note not in self.cycle_notes:
                            self.cycle_notes.append(note)
                        continue
                    new_prefix = prefix + (ename,)
                    seen = seen_mod_prefixes.setdefault(child_mp, set())
                    if new_prefix in seen:
                        continue
                    if len(seen) >= MAX_REEXPORT_EXPANSIONS_PER_MOD:
                        self._add_unknown(
                            "expansion_limit",
                            "::".join(new_prefix),
                            mod.file,
                            0,
                            f"re-export expansion cap ({MAX_REEXPORT_EXPANSIONS_PER_MOD}) reached for module `{'::'.join(child_mp) or '(root)'}`",
                        )
                        continue
                    seen.add(new_prefix)
                    queue.append((child_mp, new_prefix, active | {child_mp}))

        # Resolve inherent and trait impl methods against local types (including root types impl'd in submodules)
        all_local_types: dict[tuple[tuple[str, ...], str], list[DiscoveredItem]] = {}
        by_bare_name: dict[str, list[DiscoveredItem]] = {}
        for it in self.all_items:
            if it.kind in ("struct", "enum", "union", "type"):
                all_local_types.setdefault((it.module, it.name), []).append(it)
                by_bare_name.setdefault(it.name, []).append(it)

        def find_target_type(mod_path: tuple[str, ...], bare_name: str) -> DiscoveredItem | None:
            # 1. Exact same module
            cands = all_local_types.get((mod_path, bare_name))
            if cands:
                return cands[0]
            # 2. Imported in `mod_path`
            mod = self.modules.get(mod_path)
            if mod is not None:
                for kind, ref in mod.all_imports["type"].get(bare_name, ()):
                    if kind == "item":
                        ti = self.items_by_id.get(ref)
                        if ti is not None and ti.kind in ("struct", "enum", "union", "type"):
                            return ti
            # 3. Root module (e.g. `impl<C> Money<C>` written in `src/amount.rt`)
            root_cands = all_local_types.get(((), bare_name))
            if root_cands:
                return root_cands[0]
            # 4. Unique type anywhere in crate? Only if unambiguous.
            # (Otherwise treat as external/unresolved.)
            return None

        for impl_it in self.all_impls:
            bare = impl_it.owner_type or ""
            last_seg = bare.split("::")[-1]
            target_item = find_target_type(impl_it.module, last_seg)
            if impl_it.impl_trait is None:
                # Inherent impl
                if target_item is not None and target_item.reachable_api:
                    for kid in impl_it.children:
                        if kid.declared_pub:
                            kid.reachable_api = True
                            for tep in target_item.export_paths:
                                kid.export_paths.add(f"{tep}::{kid.name}")
                elif target_item is None and last_seg:
                    # External/unknown inherent impl target — keep private unless local pub
                    pass
            else:
                # Trait impl: `impl Trait for Type`
                if target_item is not None and not target_item.defined_public:
                    # Private local type: hide trait impl methods
                    for kid in impl_it.children:
                        kid.defined_public = False
                        kid.reachable_api = False
                elif target_item is not None and target_item.reachable_api:
                    for kid in impl_it.children:
                        kid.defined_public = True
                        kid.reachable_api = True
                        for tep in target_item.export_paths:
                            kid.export_paths.add(f"{tep}::{kid.name}")
                elif target_item is None:
                    # External/primitive target type: reachable if trait is local & reachable or external standard trait
                    tr_last = impl_it.impl_trait.split("::")[-1]
                    tr_reachable = any(
                        t.name == tr_last and t.reachable_api for t in reachable_traits.values()
                    )
                    if tr_reachable or tr_last in _EXTERNAL_TRAIT_NAMES:
                        for kid in impl_it.children:
                            kid.defined_public = True
                            kid.reachable_api = True
                            mod_prefix = "::".join(impl_it.module)
                            ep = f"{mod_prefix}::{impl_it.name}::{kid.name}" if mod_prefix else f"{impl_it.name}::{kid.name}"
                            kid.export_paths.add(ep)


# ---------------------------------------------------------------------------
# Optional compiler interface reconciliation (.rti binary or JSON metadata)
# ---------------------------------------------------------------------------

def _read_u8(data: bytes, pos: int) -> tuple[int, int]:
    if pos + 1 > len(data):
        raise ValueError("unexpected EOF reading u8")
    return data[pos], pos + 1


def _read_bytes(data: bytes, pos: int, n: int) -> tuple[bytes, int]:
    if pos + n > len(data):
        raise ValueError("unexpected EOF reading bytes")
    return data[pos:pos + n], pos + n


def parse_rti_interface(path: str) -> dict:
    """Best-effort read-only parser for Rattle binary `.rti` interface files.

    Verifies the `rattle <hash> interface\\n` magic header and extracts the crate name,
    exported names, and canonical item paths. Because `.rti` is a binary compiler format,
    any unexpected layout returns `status: "unavailable"` instead of crashing or guessing.
    """
    try:
        with open(path, "rb") as fh:
            data = fh.read()
    except OSError as exc:
        return {"status": "unavailable", "source": "rattle-rti", "reason": f"cannot read {path}: {exc}"}

    nl = data.find(b"\n")
    if nl < 0 or nl > 80:
        return {"status": "unavailable", "source": "rattle-rti", "reason": "missing .rti header line"}
    header = data[:nl].decode("ascii", errors="replace")
    mh = re.fullmatch(r"rattle ([0-9a-f]+) interface", header)
    if not mh:
        return {"status": "unavailable", "source": "rattle-rti", "reason": f"unrecognized .rti header: {header!r}"}
    fmt_ver = mh.group(1)

    # Extract clean crate-prefixed canonical paths and export names conservatively.
    # Offset after header: u64 count/flags (8B), tag (1B), len-prefixed crate name.
    pos = nl + 1
    if pos + 10 > len(data):
        return {"status": "unavailable", "source": "rattle-rti", "format_version": fmt_ver, "reason": "truncated .rti body"}
    try:
        pos += 8  # u64
        _tag, pos = _read_u8(data, pos)
        cname_len, pos = _read_u8(data, pos)
        cname_raw, pos = _read_bytes(data, pos, cname_len)
        crate_name = cname_raw.decode("utf-8")
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", crate_name):
            raise ValueError(f"unexpected crate name {crate_name!r}")
    except (ValueError, UnicodeDecodeError) as exc:
        return {"status": "unavailable", "source": "rattle-rti", "format_version": fmt_ver, "reason": str(exc)}

    # Scan for export table right after the repeated crate name header.
    exports: list[str] = []
    canonical_items: list[str] = []
    export_table_parsed = False

    pat = re.escape(crate_name.encode("utf-8")) + rb"\x01\x00\x00(.)"
    m_exp = re.search(pat, data[pos:pos + 128], re.S)
    if m_exp:
        count = m_exp.group(1)[0]
        epos = pos + m_exp.end()
        parsed_ok = True
        for _ in range(count):
            # 8B module DefId, u8 name_len, name, 2B kind/vis tag, 8B target DefId, optional 0x00 trailing byte
            if epos + 9 > len(data):
                parsed_ok = False
                break
            epos += 8
            nlen = data[epos]
            epos += 1
            if epos + nlen > len(data):
                parsed_ok = False
                break
            try:
                ename = data[epos:epos + nlen].decode("utf-8")
            except UnicodeDecodeError:
                parsed_ok = False
                break
            if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", ename):
                parsed_ok = False
                break
            exports.append(ename)
            epos += nlen
            if epos + 10 > len(data):
                parsed_ok = False
                break
            epos += 2 + 8
            if epos < len(data) and data[epos] == 0x00:
                epos += 1
        if parsed_ok:
            export_table_parsed = True
        else:
            exports = []

    if not export_table_parsed:
        return {
            "status": "unavailable",
            "source": "rattle-rti",
            "format_version": fmt_ver,
            "crate_name": crate_name,
            "exports": [],
            "canonical_items": [],
            "reason": "export table missing or unparseable in binary .rti interface",
        }

    # Scan for canonical paths `<crate>::...` (handles both length-prefixed and packed string tables)
    prefix_bytes = (crate_name + "::").encode("utf-8")
    idx = 0
    while True:
        found = data.find(prefix_bytes, idx)
        if found < 0:
            break
        end = found + len(prefix_bytes)
        while end < len(data):
            nxt = data.find(prefix_bytes, end)
            if nxt == end:
                break
            b = data[end]
            if (48 <= b <= 57) or (65 <= b <= 90) or (97 <= b <= 122) or b in (95, 58, 45):
                end += 1
            else:
                break
        cand = data[found:end].decode("ascii", errors="ignore")
        if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_-]*)+", cand):
            canonical_items.append(cand)
        idx = max(end, found + len(prefix_bytes))

    return {
        "status": "parsed",
        "source": "rattle-rti",
        "format_version": fmt_ver,
        "crate_name": crate_name,
        "exports": sorted(set(exports)),
        "canonical_items": sorted(set(canonical_items)),
        "reason": "best-effort parse of binary .rti interface (crate header, export names, canonical paths)",
    }


def load_interface_metadata(path: str) -> dict:
    """Load compiler interface metadata from either JSON or binary `.rti`."""
    if path.endswith(".json"):
        try:
            with open(path, encoding="utf-8") as fh:
                doc = json.load(fh)
        except (OSError, json.JSONDecodeError) as exc:
            return {"status": "unavailable", "source": "json-interface", "reason": str(exc)}
        if not isinstance(doc, dict) or "exports" not in doc or not isinstance(doc.get("exports"), list):
            return {
                "status": "unavailable",
                "source": "json-interface",
                "format_version": str(doc.get("schema", "unknown")) if isinstance(doc, dict) else None,
                "reason": "JSON interface metadata missing required `exports` list",
            }
        exports = sorted({str(x) for x in doc.get("exports", [])})
        canon = sorted({str(x) for x in doc.get("canonical_items", [])})
        return {
            "status": "parsed",
            "source": "json-interface",
            "format_version": str(doc.get("schema", "unknown")),
            "crate_name": str(doc.get("crate", "")),
            "exports": exports,
            "canonical_items": canon,
            "reason": "loaded structured compiler interface metadata JSON",
        }
    return parse_rti_interface(path)


def reconcile_with_interface(result: DiscoveryResult, interface_path: str | None) -> dict:
    """Reconcile source-discovered reachable exports against compiler interface metadata."""
    if not interface_path:
        return {
            "status": "unavailable",
            "source": "none",
            "format_version": None,
            "compiler_exports": [],
            "compiler_canonical_items": [],
            "missing_from_source": [],
            "missing_from_compiler": [],
            "reason": "no compiler interface metadata (.rti or JSON) supplied",
        }

    meta = load_interface_metadata(interface_path)
    if meta.get("status") != "parsed":
        return {
            "status": "unavailable",
            "source": meta.get("source", "unknown"),
            "format_version": meta.get("format_version"),
            "compiler_exports": [],
            "compiler_canonical_items": [],
            "missing_from_source": [],
            "missing_from_compiler": [],
            "reason": meta.get("reason", "interface unavailable"),
        }

    # Source root-level export names (functions, types, consts, statics, traits)
    source_root_exports: set[str] = set()
    source_canonical_bare: set[str] = set()
    for it in result.all_items:
        if it.kind in ("impl", "ghost_block", "ghost"):
            continue
        if it.reachable_api:
            source_canonical_bare.add(it.canonical_id)
            for ep in it.export_paths:
                if "::" not in ep:
                    source_root_exports.add(ep)

    compiler_exports = set(meta.get("exports", []))
    compiler_canon_raw = meta.get("canonical_items", [])
    # Strip crate prefix `<crate>::` when comparing to source canonical_id
    cname = meta.get("crate_name") or result.crate_name
    cprefix = f"{cname}::"
    compiler_canon_norm = {
        c[len(cprefix):] if c.startswith(cprefix) else c
        for c in compiler_canon_raw
        # Filter module-only records and impl header records that aren't callable/data items
        if c != cname and "::impl-" not in c
    }

    missing_from_source = sorted(compiler_exports - source_root_exports)
    missing_from_compiler = sorted(source_root_exports - compiler_exports)

    if missing_from_source or missing_from_compiler:
        for ename in missing_from_source:
            reason = f"missing_from_source:{ename}"
            result.unknown_exports.append(UnknownExport(
                "interface_mismatch", ename, os.path.basename(interface_path), 0,
                f"{reason}: compiler interface exports `{ename}` which source discovery did not find",
            ))
            if reason not in result.incomplete_reasons:
                result.incomplete_reasons.append(reason)
        for ename in missing_from_compiler:
            reason = f"compiler_interface_disagreement:missing_from_compiler:{ename}"
            result.unknown_exports.append(UnknownExport(
                "interface_mismatch", ename, os.path.basename(interface_path), 0,
                f"{reason}: source discovery exports `{ename}` which compiler interface omitted",
            ))
            if reason not in result.incomplete_reasons:
                result.incomplete_reasons.append(reason)
        result.incomplete_reasons.sort()
        if result.enumeration_completeness != "unavailable":
            result.enumeration_completeness = "incomplete"
        if result.scan_completeness != "unavailable":
            result.scan_completeness = "incomplete"
        status = "mismatch"
    else:
        status = "reconciled"

    return {
        "status": status,
        "source": meta["source"],
        "format_version": meta.get("format_version"),
        "compiler_exports": sorted(compiler_exports),
        "compiler_canonical_items": sorted(compiler_canon_norm),
        "missing_from_source": missing_from_source,
        "missing_from_compiler": missing_from_compiler,
        "reason": meta.get("reason", ""),
    }


def discover_crate(
    crate_dir: str,
    cfg_context: CfgContext | None = None,
    interface_path: str | None = None,
) -> DiscoveryResult:
    res = ApiDiscoverer(crate_dir, cfg_context).discover()
    res.reconciliation = reconcile_with_interface(res, interface_path)
    return res
