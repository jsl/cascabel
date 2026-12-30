"""Parsers for what Rattle's tools print: the compiler (`rattle build`, `interface`, `bodies`,
and the `contracts`/`theorem` steps Bazel runs), the standalone `antt` checker, Bazel's own
ERROR lines, `verify.sh`'s table, and self-check summaries.

Every parser works on text, as printed. The formats were read off real output (fixtures in
tests/fixtures/); a format the parser does not know falls through as a diagnostic of kind
`error` with the raw message, never silently dropped. The proof checker, not this module,
is the authority on whether anything holds.
"""

from __future__ import annotations

import os
import re

# ----------------------------------------------------------------------------- the compiler

_HEAD = re.compile(r"^(error|warning)(?:\[(?P<code>[^\]]+)\])?: (?P<msg>.*)$")
_LOC = re.compile(r"^\s*-->\s*(?P<file>[^:\s][^:]*):(?P<line>\d+):(?P<col>\d+)\s*$")
_NOTE_AT = re.compile(r"^note: (?P<msg>.*?)(?: at (?P<file>[^:\s][^:]*):(?P<line>\d+):(?P<col>\d+))?\s*$")
_GOAL = re.compile(r"^\s{2,}goal (?P<name>[^\s,]+)(?:, line (?P<line>\d+))? : (?P<stmt>.*)$")
_FN_GOALS = re.compile(r"^`(?P<fn>[^`]+)` has goals that its tactic doesn't prove")
_BAZEL_STEP = re.compile(
    r"^ERROR: (?P<file>[^:]+):(?P<line>\d+):(?P<col>\d+): (?P<what>Checking|Compiling|Building|Linking|Typing)"
    r" the (?P<step>[a-z]+) of (?P<target>//\S+?) failed")
_DID_YOU_MEAN = re.compile(r"did you mean `([^`]+)`\??")

# Kinds, from the message text. Stable names: the JSON report and tests use them.
KINDS = [
    ("open-goals", re.compile(r"has goals that its tactic doesn't prove")),
    ("linearity", re.compile(r"can't be dropped is lost|can't be dropped")),
    ("type-mismatch", re.compile(r"^expected `.*`, found `.*`")),
    ("contract-name", re.compile(r"^`specs\.|^`types\.|module `Rattle\.[^`]*` has no `")),
    ("contract-layout", re.compile(r"antt text of several lines")),
    ("unresolved-name", re.compile(r"nothing named `[^`]*` is in scope|is not in scope")),
    ("private-field", re.compile(r"has no visible field")),
    ("no-method", re.compile(r"has no method")),
    ("missing-trait", re.compile(r"doesn't implement")),
    ("visibility", re.compile(r"less visible than")),
    ("dialect", re.compile(r"dialect")),
    ("include", re.compile(r"include_str!")),
]

HINTS = {
    "open-goals": "Read each goal: if the checker shows values that break it, the goal is false (fix the code, "
                  "its contract or an invariant; never weaken the contract). Otherwise give the loop an invariant, "
                  "strengthen a callee's ensures, or answer the goal in proofs/ with the text printed in the log.",
    "linearity": "A value whose type is not Drop is lost on this path: pass it on or consume it on every exit.",
    "type-mismatch": "The types disagree; the building block's type is the guarantee, so convert through its constructor.",
    "contract-name": "Clauses resolve names only at the contracts step: use `specs.NAME`, `types.MODULE-NAME` for a "
                     "submodule's constant, `types.Enum.Variant` for a variant.",
    "contract-layout": "AnTT text of several lines must start on the line below the `{`.",
    "unresolved-name": "Import or define the name; in AnTT add it to the file's `from .. use ..` block.",
    "private-field": "The field is private on purpose: build the value through its checking constructor.",
    "no-method": "The building block has no such method; the missing method is usually the guarantee "
                 "(e.g. a secure router has no unguarded registration).",
    "missing-trait": "The type does not implement the trait on purpose or needs a derive/bound.",
    "visibility": "A private type appears in a public signature: make both public or neither.",
}


def kind_of(message: str) -> str:
    for kind, rx in KINDS:
        if rx.search(message):
            return kind
    return "error"


def goal_at(goal: dict) -> str:
    return goal["name"] + (f", line {goal['line']}" if goal["line"] else "")


def _strip_root(path: str, root: str | None) -> str:
    if root and path.startswith(root.rstrip("/") + "/"):
        return path[len(root.rstrip("/")) + 1:]
    return path


def place(d: dict) -> str:
    """FILE:LINE:COLUMN of diagnostic D as far as it has them: a script that failed has a file only."""
    return ":".join(str(d[k]) for k in ("file", "line", "column") if d.get(k) is not None) if d.get("file") else "(no location)"


def parse_rattle(text: str, root: str | None = None, tool: str = "rattle") -> list:
    """Diagnostics from compiler output (also when embedded in a Bazel log).

    Each `error:`/`warning:` line at column 0 starts one diagnostic; its first `-->` line
    gives the location; `note:` lines and `did you mean` become the hint; for an
    "has goals that its tactic doesn't prove" error every `goal NAME, line N : STATEMENT`
    line becomes an entry of `goals` (with the checker's first advice line and whether it
    printed values that break the goal). A derived function's statements have no place: its goals
    are printed without `, line N`, and their `line` is None."""
    out = []
    cur = None
    step = None
    target = None
    last_goal = None
    # Not splitlines(), which also splits at a U+2028 or a form feed: a source line that is shown can hold one, with any words after it
    for line in text.split("\n"):
        bm = _BAZEL_STEP.match(line)
        if bm:
            step, target = bm.group("step"), bm.group("target")
            continue
        hm = _HEAD.match(line)
        if hm:
            msg = hm.group("msg")
            if msg.startswith("Build did NOT complete") or msg.startswith("aborting"):
                continue
            cur = {
                "tool": tool, "severity": hm.group(1), "file": None, "line": None, "column": None,
                "code": hm.group("code"), "kind": kind_of(msg), "message": msg, "hint": None,
                "notes": [], "step": step, "target": target,
            }
            fm = _FN_GOALS.match(msg)
            if fm:
                cur["function"] = fm.group("fn")
                cur["goals"] = []
            dm = _DID_YOU_MEAN.search(msg)
            if dm:
                cur["hint"] = f"did you mean `{dm.group(1)}`?"
            out.append(cur)
            last_goal = None
            continue
        if cur is None:
            continue
        if re.match(r"^found \d+ errors?$", line) or line.startswith("Target ") or line.startswith("INFO:") \
                or line.startswith("ERROR:") or line.startswith("Use --"):
            cur = None
            last_goal = None
            continue
        lm = _LOC.match(line)
        if lm and cur["file"] is None:
            cur["file"] = _strip_root(lm.group("file"), root)
            cur["line"] = int(lm.group("line"))
            cur["column"] = int(lm.group("col"))
            continue
        nm = _NOTE_AT.match(line)
        if nm:
            note = nm.group("msg")
            if nm.group("file"):
                note += f" at {_strip_root(nm.group('file'), root)}:{nm.group('line')}:{nm.group('col')}"
            cur["notes"].append(note)
            continue
        gm = _GOAL.match(line)
        if gm and "goals" in cur:
            last_goal = {"name": gm.group("name"), "line": gm.group("line") and int(gm.group("line")), "statement": gm.group("stmt"),
                         "advice": None, "counterexample": False}
            cur["goals"].append(last_goal)
            continue
        if last_goal is not None:
            s = line.strip()
            if s.startswith("-- "):
                if last_goal["advice"] is None:
                    last_goal["advice"] = s[3:]
                if "the goal fails, where" in s or "values shown" in s:
                    last_goal["counterexample"] = True
            elif s and not s.startswith("--"):
                last_goal = None
    for d in out:
        if d["hint"] is None:
            if d["notes"]:
                d["hint"] = "; ".join(d["notes"])
            else:
                d["hint"] = HINTS.get(d["kind"])
        if not d["notes"]:
            del d["notes"]
    return out


# ----------------------------------------------------------------------------- `#! link` scripts

COMPILERS = ("rattle", "rustc")
# The line that ends a compiler's errors says which compiler it was. cargo prints rustc's errors
# with paths from the package's folder (or its workspace's), which its `Compiling` line names.
_RATTLE_END = re.compile(r"^found \d+ errors?$")
_RUSTC_END = re.compile(r"^error: (?:aborting due to|could not compile `(?P<crate>[^`]+)`)")
_COMPILING = re.compile(r"^\s*Compiling (?P<crate>\S+) v\S+ \((?P<dir>/.*)\)$")


def parse_script(text: str, root: str) -> list:
    """The errors in the output of a `#! link` script. TOOL is the program that printed each one:
    `rattle`, `rustc`, or `cargo` for an error in a Cargo file. FILE exists (from ROOT, or absolute
    outside it); a printed path that leads to no file is kept in the message only. An `error:` line of any other
    program is not here: the caller reports the script."""
    out, block, folders = [], [], {}

    def errors(tool):
        ds = [dict(d, tool=tool) for d in parse_rattle("\n".join(block)) if d["severity"] == "error"]
        for d in ds:
            d["hint"] = d["hint"] and d["hint"].replace(root.rstrip("/") + "/", "")
        return ds
    for line in text.splitlines():
        c = _COMPILING.match(line)
        if c:
            folders[c.group("crate")] = c.group("dir")
        end = _RUSTC_END.match(line)
        if not end and not _RATTLE_END.match(line):
            block.append(line)
            continue
        found = errors("rustc" if end else "rattle")
        if end and not found and not out:
            block.append(line)
            found = errors("rustc")
        first = folders.get(end.group("crate")) if end else None
        out += [_locate(d, block, root, [first] if first else list(folders.values())) for d in found]
        block = []
    out += [_locate(d, block, root, []) for d in errors("cargo")
            if d["file"] and os.path.basename(d["file"]) in ("Cargo.toml", "Cargo.lock")]
    return out


def _locate(d: dict, block: list, root: str, folders: list) -> dict:
    """D with the file that its printed path means: from ROOT, one of FOLDERS or a folder above
    it, whichever holds the source line that the compiler quoted."""
    if not d["file"]:
        return d
    at = next(i for i, ln in enumerate(block) if re.match(rf"\s*-->\s*{re.escape(d['file'])}:{d['line']}:{d['column']}\s*$", ln))
    quoted = None
    for ln in block[at + 1:]:
        m = re.match(rf"\s*{d['line']} \|(.*)", ln)
        if m or not ln.strip():   # a line that is cut short (`...`) cannot be compared
            quoted = m.group(1) if m and "..." not in ln else None
            break
    tops = []
    for folder in folders:
        while folder not in tops:
            tops.append(folder)
            folder = os.path.dirname(folder)
    for top in [root] + tops:
        path = os.path.normpath(os.path.join(top, d["file"]))   # D's own path when it is absolute
        if os.path.isfile(path) and _holds(path, d["line"], quoted):
            return dict(d, file=_strip_root(path, root))
    return dict(d, file=None, line=None, column=None, message=f"{d['message']} (printed for {d['file']}:{d['line']})")


def _holds(path: str, number: int, quoted: str | None) -> bool:
    """Whether PATH has a line NUMBER and, when the compiler quoted it, that line is QUOTED."""
    with open(path, encoding="utf-8", errors="replace") as fh:
        lines = fh.read().split("\n")
    if not 1 <= number <= len(lines):
        return False
    if quoted is None:
        return True
    words = quoted.split()
    return lines[number - 1].split() in (words, words[1:] if words[:1] == ["/"] else words)   # `/`: a span of several lines


# ----------------------------------------------------------------------------- syntax errors in .antt files

# The words with which a sentence of the checker's reader begins (its lexer, its layout, its grammar, then its operators), quoted
# terms left out. The compiler prints no kind of error, so this is a list, read off the checker's source at the pinned revision.
_SYNTAX = re.compile(r"(?:^|— )(?:" + "|".join((
    # one thing is wanted and another stands there; of a mismatch it says "expected type" or "expected a type"
    r"expected (?!type\b|a type\b)",
    # layout
    r"this line(?:, at column| starts at column| is indented under the header| was read as a continuation| begins at a block that)",
    # characters, comments, names, numerals and texts
    r"[a-z][a-z -]* \(?U\+[0-9A-F]{4,6}\)?: |U\+[0-9A-F]{4,6} is not a character|unterminated block comment|unexpected character",
    r"`` (?:right after |begins a comment;|is one token, which opens )|a dot (?:is part of a qualified name|with a brace right after it)",
    r"an escape `` with no name|a `` with no `` before it|`` is a whole name, or a whole part|(?:``|a space) cannot stand in an escaped name|`` is no name, escaped or not",
    r"no name begins with ``|a name (?:such as `` is|with `` in it|with a mark|with the mark)|`` is no operator's name|`` reads as a qualified name",
    r"`` is read as a numeral|in a numeral each|a numeral's prefix|a numeral after a numeral|the numeral `` is too large for",
    r"this text has no closing quote|`` takes (?:two|one to six) hexadecimal digits|this is no Unicode scalar value|no such escape;",
    # brackets
    r"(?:this|the) ``(?: at \S+)? is (?:not|never) closed|this [^.:;]* closes nothing|the antt text that begins here never ends|`` is a name; ",
    r"in this place `` is a cofibration|[^.:;]* are separated by ``, not |a tuple has at least two components|several names go in parentheses",
    # declarations
    r"[^.:;]* cannot continue the (?:declaration|statement) here|this is neither a signature `` nor a definition|a signature declares a plain name",
    r"no declaration begins with|a (?:constructor|field) declares no level parameters|an axiom has no body|`` is written once|the marks are written in the order",
    r"`` stands in front of a |only a definition has a body|the `` line stands on a line of its own|`` takes only names|`` cannot appear in a `` block",
    r"a `` (?:block has at least one declaration|line stands at the top of|line in a block cannot)|this block (?:is empty|takes no)|to open a block again",
    r"a block (?:has|begins)|the file's own line takes|a file has one line for its parameters|the parameters of a whole module|a module is applied as in",
    r"to give a module another name|`` is for a record value|this list has no field to open|the list of a `` line takes no braces|a bare `` cannot stand",
    r"`` makes that module's parameters|in a record, `` stands directly under|a group follows its path|`` cannot follow ``: |in a file's header ``",
    r"`` (?:already opens the syntax|cannot name syntax|is reserved here: it opens the syntax)",
    # expressions
    r"`` is a reserved word|`` begins an import here|a hole cannot stand|an (?:implicit|instance) binder `` can only begin|[^.:;]* here needs parentheses",
    r"`` binds one name|in a statement of a `` block|this `` block has no statement|the last statement of a `` block|this `` (?:is not needed|has no statement)",
    r"`` cannot (?:follow a `` block|continue a Π telescope)|a projection is written right after|a binder's dot is followed|this is a record TYPE",
    r"outside a `` line, `` stands only|`` takes its cap before",
    # operators
    r"an operand is missing|this cannot continue the expression|no operator matches here|the expression on the left binds looser",
    r"[^.:;]* begins an application of [^.:;]* here, which must be|[^.:;]* is a name part of |this section (?:of|needs)|`` \(level \d+\) begins an operand",
    r"a Σ (?:binder|type) `` |a dependent pair type `` extends|non-associative operators|operators of one precedence level",
    r"an argument in braces or in `` follows|a restriction `` follows",
    # a signature whose definition was cut off, and a definition whose signature is lost
    r"`` is declared but not defined|this clause follows the signature of `` but does not define it|a definition needs its signature first",
)) + ")", re.M)


def is_syntax_error(diagnostic: str) -> bool:
    """Whether an error in an .antt file, as the compiler prints it from its `error:` line on, says that the text cannot be read:
    a broken token, line, bracket, declaration or expression, a signature whose definition is cut off, or a definition without one. No error of types is one."""
    lines = [x.strip() for x in re.sub(r"\Aerror(?:\[[^\]]*\])?: ", "", diagnostic).split("\n") if not re.match(r"\s*(?:\d+ *)?\||\s*-->", x)]
    return bool(_SYNTAX.search(re.sub(r"`[^`]*`", "``", "\n".join(lines))))


# ----------------------------------------------------------------------------- antt

_ANTT = re.compile(r"^(?P<file>[^\s:][^:]*\.antt):(?P<line>\d+):(?P<col>\d+): (?P<kind>[A-Za-z]+): (?P<msg>.*)$")
_ANTT_IN = re.compile(r"\(in `(?P<decl>[^`]+)`\)\s*$|^in `(?P<decl2>[^`]+)`:")


def parse_antt(text: str, root: str | None = None) -> list:
    """Diagnostics from `antt check`: `FILE:LINE:COL: Kind: message (in `decl`)`, with the
    indented lines below as the hint. `note` lines are attached to the diagnostic above."""
    out = []
    cur = None
    in_note = False
    for line in text.splitlines():
        m = _ANTT.match(line)
        if m:
            kind = m.group("kind")
            msg = m.group("msg")
            if kind == "note":
                if cur is not None:
                    cur.setdefault("notes", []).append(msg)
                    in_note = True
                continue
            decl = _ANTT_IN.search(msg)
            cur = {"tool": "antt", "severity": "error", "file": _strip_root(m.group("file"), root),
                   "line": int(m.group("line")), "column": int(m.group("col")), "code": kind,
                   "kind": "antt-" + re.sub(r"(?<!^)(?=[A-Z])", "-", kind).lower(),
                   "message": msg, "hint": None,
                   "declaration": (decl.group("decl") or decl.group("decl2")) if decl else None}
            in_note = False
            out.append(cur)
            continue
        if cur is not None and line.startswith("  ") and not line.startswith("   "):
            s = line.strip()
            if in_note:
                cur["notes"][-1] += " " + s
            elif cur["hint"] is None:
                cur["hint"] = s
            elif len(cur["hint"]) < 400:
                cur["hint"] += " " + s
            continue
        if cur is not None and not line.startswith(" "):
            cur = None
    for d in out:
        if d["hint"] is None:
            dm = _DID_YOU_MEAN.search(d["message"])
            d["hint"] = f"did you mean `{dm.group(1)}`?" if dm else None
    return out


def antt_summary(text: str) -> dict:
    """The counts on antt's per-file lines: admitted, rejected, holes."""
    adm = rej = holes = 0
    for m in re.finditer(r"^(?!/)\S+\.antt: (\d+) declaration\(s\) admitted, (\d+) rejected, (\d+) with holes", text, re.M):
        adm += int(m.group(1)); rej += int(m.group(2)); holes += int(m.group(3))
    return {"admitted": adm, "rejected": rej, "with_holes": holes}


# ----------------------------------------------------------------------------- verify.sh

_ROW = re.compile(r"^\| `(?P<target>//[^`]+)` \| (?P<verdict>[^|]+?) \| (?P<axioms>[^|]*?) \| (?P<unproved>[^|]*?) \| (?P<secs>\d+)s \|$")


def parse_verify_table(text: str) -> list:
    """Rows of `verify.sh`'s table: target, verdict, failed step, blocked by, axioms,
    unproved modules, seconds."""
    rows = []
    for line in text.splitlines():
        m = _ROW.match(line.strip())
        if not m:
            continue
        v = m.group("verdict").strip()
        row = {"target": m.group("target"), "verdict_text": v, "verdict": "unknown", "failed_step": None,
               "blocked_by": [], "axioms": _words(m.group("axioms")), "unproved_modules": _words(m.group("unproved")),
               "seconds": int(m.group("secs"))}
        if v == "proved":
            row["verdict"] = "proved"
        elif v.startswith("built unproved"):
            row["verdict"] = "built_unproved"
        elif v.startswith("FAILS"):
            row["verdict"] = "fails"
            fm = re.match(r"FAILS \(([^)]*)\)", v)
            row["failed_step"] = fm.group(1) if fm else None
        elif v.startswith("blocked by"):
            row["verdict"] = "blocked"
            row["blocked_by"] = [w for w in v[len("blocked by"):].split() if w]
        elif v.startswith("not analysed"):
            row["verdict"] = "not_analysed"
        rows.append(row)
    return rows


def _words(cell: str) -> list:
    cell = cell.strip()
    if not cell or cell == "none":
        return []
    return [w for w in cell.split(",") if w]


# ----------------------------------------------------------------------------- self-checks

_COUNT = re.compile(r"(?P<checks>\d+) checks?, (?P<failed>\d+) failed")
# The libraries' summary line, `NAME: N passed, M failed[, K skipped]`, at the start of a line
# (indented per-group lines such as crypto's `  errors   3 passed   0 failed` are not totals).
_PASSED = re.compile(r"^[A-Za-z_][\w-]*: (?P<passed>\d+) passed, (?P<failed>\d+) failed\b", re.M)


def parse_selfcheck(text: str, count_lines: bool = False) -> dict:
    """Counted checks (`N checks, M failed`, summed over every such line; failing that, the
    libraries' `NAME: N passed, M failed` lines, N + M checks; failing both, with COUNT_LINES,
    one check for each line that starts with `ok ` and each `FAIL` line), `all passed`
    lines, and `FAIL ...` lines (first 20). With COUNT_LINES every `FAIL` line is a failed check,
    also beside a total that does not count it."""
    checks = failed = 0
    seen = False
    for m in _COUNT.finditer(text):
        checks += int(m.group("checks")); failed += int(m.group("failed")); seen = True
    if not seen:
        for m in _PASSED.finditer(text):
            checks += int(m.group("passed")) + int(m.group("failed")); failed += int(m.group("failed")); seen = True
    fails = [ln.strip() for ln in text.splitlines() if re.match(r"^\s*FAIL\b", ln)]
    if count_lines:
        if not seen:
            checks = len(re.findall(r"^ok ", text, re.M)) + len(fails)
            seen = checks > 0
        failed = max(failed, len(fails))
    return {"checks": checks if seen else None, "failed": failed if seen else len(fails),
            "all_passed_line": bool(re.search(r"all passed", text)), "failures": fails[:20]}
