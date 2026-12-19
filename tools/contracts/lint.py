#!/usr/bin/env python3
"""lint: textual checks for contracts that may say less than they seem.

Each check reads clause text, spec text and the BUILD file. Most are drawn from Rattle's
docs/THREAT_MODEL_DETAILS.md, "Contracts that mislead"; a few from Cascabel's docs/contracts.md
("Checking that a contract is strong enough"). Every check is a HEURISTIC over text: it can
miss a misleading contract and it can flag a sound one. It is not the proof checker.

    python3 tools/contracts/lint.py core json db/schema
    python3 tools/contracts/lint.py core --format md        # Markdown, as in samples/
    python3 tools/contracts/lint.py core --exit-code        # exit 1 if any `warn` finding

Levels: `warn` (likely a real problem, or a pattern the threat model says silently changes
meaning), `info` (worth a reviewer's look; often fine).
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from dataclasses import dataclass

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rattle_text as rt  # noqa: E402

# Words a clause may use bare: AnTT and Rattle-prelude names and constructors.
PRELUDE = {
    "Some", "None", "Ok", "Err", "true", "false", "result", "length", "cond", "not", "max", "min", "take",
    "drop", "record", "Type", "List", "Option", "Result", "Bool", "inl", "inr", "pos", "negsuc", "refl",
    "suc", "zero", "eqb", "leb", "ltb", "get_or", "self", "Self", "io", "λ", "ℕ", "ℤ", "⊤", "⊥", "[]",
}
PARSER_NAME = re.compile(r"(^|_)(parse|decode|split|scan|read|lex|find|match)(_|$)")
BOUND_SPEC = re.compile(r"bound|in_range|length|len\b|limit", re.I)
UNSIGNED = re.compile(r"^&?(mut\s+)?(u8|u16|u32|u64|u128|usize)$")
LOOKALIKE = re.compile(r"[\u0400-\u04FF\u0391\u0392\u0395\u0396\u0397\u0399\u039A\u039C\u039D\u039F\u03A1\u03A4\u03A5\u03A7\u03BF]")


@dataclass
class Finding:
    level: str
    check: str
    file: str
    line: int
    item: str
    message: str

    def text(self) -> str:
        return f"{self.file}:{self.line}: [{self.level}] {self.check}: {self.item}: {self.message}"


CHECKS = {
    "bare-constant": "A capitalized/ALL_CAPS name in a clause that is not `types.X`, `specs.X` or an import may bind a fresh variable (`Some LIMIT` matches any `Some`).",
    "suffixed-literal": "A literal with a suffix, a sign or quotes in a clause binds a variable when it is in a pattern (`Some 1u8`).",
    "dash-dash": "`--` in a clause starts an AnTT comment: the rest of the line is not part of the contract.",
    "caret": "`^` in a clause is a power, not xor.",
    "unspaced-operator": "An operator with no spaces around it is part of a name (`x∷[]`, `n+1` are single variables).",
    "new-in-requires": "A reference's `.new` in a precondition or invariant can make the contract empty.",
    "lookalike": "A non-Latin letter that looks Latin in a clause can name something other than it seems.",
    "struct-existential": "An existential over a struct ignores its invariant; state the invariant beside it.",
    "io-without-always": "`requires io`/`ensures io` outside `main` without `always io` allows any IO.",
    "display-impl": "An impl of `Display` can meet its contract by returning an error.",
    "unsatisfiable-requires": "A `requires` that looks unsatisfiable makes every body meet the contract.",
    "placeholder-spec": "The clause cites a spec defined as `⊥` (a placeholder): it cannot be proved, or is vacuous where assumed.",
    "bounds-only-ensures": "A parser/decoder whose `ensures` only bounds its output says nothing about what it parsed.",
    "no-contract": "A public function in a plain-Rattle file with no `requires`/`ensures`, whose result type carries no invariant.",
    "cites-nothing": "No clause cites `specs/`, a ghost import or a `types.` constant, and none pins `result` or `.new` exactly.",
    "spec-tactic": "A tactic such as `search` in a spec definition means whatever it found; the kernel checks only the type.",
    "build-trust": "BUILD takes something on trust (axioms, unproved modules, proved = False).",
}


def _clause_tokens(text: str):
    return re.findall(r"[^\s()\[\]{},;.]+", text)


def _bound_names(text: str) -> set:
    """Names bound in the clause by `(x : T)`, `λ x y.`, `∀ x`, `∃ x`."""
    out = set()
    for mm in re.finditer(r"\(\s*([^():]+?)\s*:", text):
        out.update(mm.group(1).split())
    for mm in re.finditer(r"[λ∀∃]\s*([^.,→]+)[.,]", text):
        out.update(mm.group(1).split())
    return out


def _params(sig: str) -> dict:
    mm = re.search(r"\((.*)\)", sig)
    out = {}
    if not mm:
        return out
    for p in mm.group(1).split(","):
        if ":" in p:
            n, t = p.split(":", 1)
            out[n.strip().replace("mut ", "")] = t.strip()
    return out


def lint_crate(crate_dir: str) -> list:
    crate = rt.CrateReader(crate_dir).read()
    specs = rt.Specs(crate_dir)
    build = rt.read_build(crate_dir)
    findings = []
    known = set(specs.by_name) | set(crate.ghost_imports) | PRELUDE
    invariant_types = {it.name for it in crate.all_items()
                       if it.kind in ("struct", "enum") and any(c.kind == "ghost" for c in it.clauses)}
    all_type_names = {it.name for it in crate.all_items() if it.kind in ("struct", "enum", "type", "union")}
    placeholder = {n for sd in specs.defs for n in sd.names[:1]
                   if re.search(r"=\s*⊥\s*$", sd.normalized()) or re.search(r"^\S+(\s+\S+)*\s*=\s*⊥$", sd.normalized().split(":")[-1].strip())}

    def add(level, check, it, line, msg):
        findings.append(Finding(level, check, crate.rel(it.file), line, it.qualname, msg))

    for it in crate.all_items():
        if it.kind in ("impl", "ghost_block"):
            if it.kind == "impl" and it.dialect == "rt" and re.search(r"\bDisplay\s+for\b", it.name) and \
                    any(k.clauses for k in it.children):
                add("info", "display-impl", it, it.line, CHECKS["display-impl"])
            continue
        params = _params(it.signature) if it.kind == "fn" else {}
        for c in it.clauses:
            text = c.text
            if c.kind == "ghost_use":
                continue
            bound = _bound_names(text)
            stripped = re.sub(r"\b(specs|types)\.[\w?'.-]+", " ", text)
            # bare-constant
            for tok in set(_clause_tokens(stripped)):
                if re.fullmatch(r"[A-Z][A-Z0-9_]+", tok) and tok not in known and tok not in bound \
                        and tok not in params:
                    add("warn", "bare-constant", it, c.line,
                        f"`{tok}` in `{c.kind}` is not `types.{tok}`: in a pattern it binds a fresh variable")
            for mm in re.finditer(r"\b(Some|Ok|Err|just|inl|inr)\s+([A-Z]\w*)\b", stripped):
                name = mm.group(2)
                if name not in known and name not in bound and name not in all_type_names \
                        and not re.fullmatch(r"[A-Z][A-Z0-9_]+", name):
                    add("warn", "bare-constant", it, c.line,
                        f"`{mm.group(0)}`: `{name}` is not a known constructor here, so it may bind a variable")
            # suffixed / signed / quoted literal
            for mm in re.finditer(r"(?<![\w.])(-?\d+(?:u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize)|'[^']'|(?<=\s)-\d+)\b", text):
                add("warn", "suffixed-literal", it, c.line, f"`{mm.group(1)}` in `{c.kind}`")
            if re.search(r"(?<![<\-])--(?![>\-])", text):
                add("warn", "dash-dash", it, c.line, f"`--` in `{c.kind}`: the rest of that line is a comment")
            if "^" in text:
                add("info", "caret", it, c.line, f"`^` in `{c.kind}` is a power")
            for mm in re.finditer(r"[\w\])](∷|\+\+|\+)[\w\[(]", stripped):
                add("warn", "unspaced-operator", it, c.line,
                    f"`{stripped[mm.start():mm.end()]}`: `{mm.group(1)}` with no spaces is part of a name")
            if c.kind in ("requires", "ghost") and re.search(r"\.new\b", text):
                add("warn", "new-in-requires", it, c.line, f"`.new` in `{c.kind}`")
            if LOOKALIKE.search(text):
                add("warn", "lookalike", it, c.line, f"non-Latin look-alike letter in `{c.kind}`: "
                    + ", ".join(sorted({f'U+{ord(ch):04X}' for ch in LOOKALIKE.findall(text)})))
            for mm in re.finditer(r"\(\s*(\w+)\s*:\s*types\.([\w-]+)\s*\)\s*×", text):
                t = mm.group(2).split("-")[-1]
                if t in invariant_types:
                    add("warn", "struct-existential", it, c.line,
                        f"`({mm.group(1)} : types.{mm.group(2)}) ×`: `{t}` has a ghost invariant that this ignores")
            if c.kind in ("requires", "ensures") and c.name.split()[:1] == ["io"] and it.name != "main" and \
                    not any(x.kind == "always" for x in it.clauses):
                add("warn", "io-without-always", it, c.line, f"`{c.kind} io` with no `always io`")
            if c.kind == "requires":
                t = rt.norm(text)
                bad = None
                if t in ("false", "⊥", "false ≡ true", "true ≡ false"):
                    bad = t
                for mm in re.finditer(r"\b(\w+)(?:\.now)?\s*<\s*0\b", t):
                    if UNSIGNED.match(params.get(mm.group(1), "")):
                        bad = mm.group(0)
                for mm in re.finditer(r"(\S+)\s*(<|≢)\s*(\S+)", t):
                    if mm.group(1) == mm.group(3):
                        bad = mm.group(0)
                if bad:
                    add("warn", "unsatisfiable-requires", it, c.line, f"`requires {{ {bad} }}` looks unsatisfiable")
            for tok in re.findall(r"\bspecs\.([\w?'-]+)", text):
                if tok in placeholder:
                    add("warn" if c.kind == "requires" else "info", "placeholder-spec", it, c.line,
                        f"`specs.{tok}` is defined as `⊥` (unspecified)")
        if it.kind == "fn":
            reqs = [c for c in it.clauses if c.kind == "requires"]
            for i, a in enumerate(reqs):
                for b in reqs[i + 1:]:
                    na, nb = rt.norm(a.text), rt.norm(b.text)
                    if re.sub(r"≡\s*true$", "≡ false", na) == nb or re.sub(r"≡\s*false$", "≡ true", na) == nb:
                        add("warn", "unsatisfiable-requires", it, b.line, f"`{na}` and `{nb}` contradict")
        if it.kind == "fn" and it.public and it.dialect == "rt":
            ens = [c for c in it.clauses if c.kind == "ensures"]
            reqs = [c for c in it.clauses if c.kind == "requires"]
            ret = it.signature.split("->", 1)[1] if "->" in it.signature else ""
            carries = [t for t in invariant_types if re.search(r"\b" + re.escape(t) + r"\b", ret)]
            if not ens and not reqs:
                if not carries and ret.strip() and not re.fullmatch(r"\s*&?(mut\s+)?(Self|self)\s*", ret):
                    add("info", "no-contract", it, it.line,
                        "no `requires`/`ensures`" + (" (only `#[total]`)" if it.total else "")
                        + f"; returns `{ret.strip()}`")
            if ens and PARSER_NAME.search(it.name):
                cit_any = False
                for c in ens:
                    sn, tn, gn = rt.clause_refs(c.text, crate.ghost_imports)
                    names = [n for n, _ in sn] + [crate.ghost_imports[g][1] for g in gn]
                    if any(not BOUND_SPEC.search(n) for n in names) or re.search(r"result\s*≡(?!\s*(Some|Ok|Err|None)\b)", c.text):
                        cit_any = True
                if not cit_any:
                    add("warn", "bounds-only-ensures", it, it.line,
                        "every `ensures` only bounds the output (lengths, offsets, limits); none says what was parsed")
            if ens:
                cites = False
                pins = False
                for c in ens + reqs:
                    sn, tn, gn = rt.clause_refs(c.text, crate.ghost_imports)
                    if sn or tn or gn:
                        cites = True
                    if re.match(r"\s*(result(\.now)?|\w+\.new)\s*≡", c.text):
                        pins = True
                if not cites and not pins:
                    add("info", "cites-nothing", it, it.line, CHECKS["cites-nothing"])
    for sd in specs.defs:
        if re.search(r"\b(search|by\s+search)\b", sd.normalized()):
            findings.append(Finding("info", "spec-tactic", os.path.relpath(sd.file, crate_dir), sd.line,
                                    f"specs.{sd.names[0]}", "uses `search`"))
    if build.path:
        lines = rt.trust_lines(build)
        if lines:
            findings.append(Finding("info", "build-trust", "BUILD.bazel", 1, build.name or "", "; ".join(lines)
                                    + ": contracts in unproved modules are not checked by `bazel build`"))
    else:
        findings.append(Finding("info", "build-trust", "(none)", 0, crate_dir, "no BUILD.bazel: nothing is proved"))
    findings.sort(key=lambda f: (f.file, f.line, f.check))
    return findings


def render_md(crate_dir: str, findings: list) -> str:
    out = [f"# Contract lint: `{crate_dir}`", "",
           "Generated by `tools/contracts/lint.py`. Every check is a heuristic over text "
           "(see `docs/contract-tools.md`); a finding is a prompt to read the contract, not a verdict.", ""]
    counts = {}
    for f in findings:
        counts[(f.level, f.check)] = counts.get((f.level, f.check), 0) + 1
    out += ["| Level | Check | Count | What it means |", "|---|---|---|---|"]
    for (lvl, chk), n in sorted(counts.items()):
        out.append(f"| {lvl} | `{chk}` | {n} | {CHECKS[chk]} |")
    out.append("")
    for lvl in ("warn", "info"):
        fs = [f for f in findings if f.level == lvl]
        if fs:
            out += [f"## {lvl}", ""]
            out += [f"- `{f.file}:{f.line}` `{f.check}` `{f.item}`: {f.message}" for f in fs]
            out.append("")
    return "\n".join(out).rstrip() + "\n"


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("crates", nargs="+")
    ap.add_argument("--format", choices=["text", "md"], default="text")
    ap.add_argument("--exit-code", action="store_true", help="exit 1 if any `warn` finding")
    ap.add_argument("--level", choices=["warn", "info"], default="info", help="lowest level to show")
    a = ap.parse_args(argv)
    any_warn = False
    for c in a.crates:
        fs = [f for f in lint_crate(c) if a.level == "info" or f.level == "warn"]
        any_warn |= any(f.level == "warn" for f in fs)
        if a.format == "md":
            sys.stdout.write(render_md(c.strip("/"), fs))
        else:
            for f in fs:
                print(f"{c.strip('/')}/{f.text()}")
            print(f"{c.strip('/')}: {sum(f.level == 'warn' for f in fs)} warn, {sum(f.level == 'info' for f in fs)} info")
    return 1 if (a.exit_code and any_warn) else 0


if __name__ == "__main__":
    sys.exit(main())
