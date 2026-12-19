"""Parsers for what Rattle's tools print: the compiler (`rattle build`, `interface`, `bodies`,
and the `contracts`/`theorem` steps Bazel runs), the standalone `antt` checker, Bazel's own
ERROR lines, `verify.sh`'s table, and self-check summaries.

Every parser works on text, as printed. The formats were read off real output (fixtures in
tests/fixtures/); a format the parser does not know falls through as a diagnostic of kind
`error` with the raw message, never silently dropped. The proof checker, not this module,
is the authority on whether anything holds.
"""

from __future__ import annotations

import re

# ----------------------------------------------------------------------------- the compiler

_HEAD = re.compile(r"^(error|warning)(?:\[(?P<code>[^\]]+)\])?: (?P<msg>.*)$")
_LOC = re.compile(r"^\s*-->\s*(?P<file>[^:\s][^:]*):(?P<line>\d+):(?P<col>\d+)\s*$")
_NOTE_AT = re.compile(r"^note: (?P<msg>.*?)(?: at (?P<file>[^:\s][^:]*):(?P<line>\d+):(?P<col>\d+))?\s*$")
_GOAL = re.compile(r"^\s{2,}goal (?P<name>[^\s,]+), line (?P<line>\d+) : (?P<stmt>.*)$")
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


def _strip_root(path: str, root: str | None) -> str:
    if root and path.startswith(root.rstrip("/") + "/"):
        return path[len(root.rstrip("/")) + 1:]
    return path


def parse_rattle(text: str, root: str | None = None, tool: str = "rattle") -> list:
    """Diagnostics from compiler output (also when embedded in a Bazel log).

    Each `error:`/`warning:` line at column 0 starts one diagnostic; its first `-->` line
    gives the location; `note:` lines and `did you mean` become the hint; for an
    "has goals that its tactic doesn't prove" error every `goal NAME, line N : STATEMENT`
    line becomes an entry of `goals` (with the checker's first advice line and whether it
    printed values that break the goal)."""
    out = []
    cur = None
    step = None
    target = None
    last_goal = None
    for raw in text.splitlines():
        line = raw.rstrip("\n")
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
            last_goal = {"name": gm.group("name"), "line": int(gm.group("line")), "statement": gm.group("stmt"),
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


def parse_selfcheck(text: str) -> dict:
    """Counted checks (`N checks, M failed`, summed over every such line; failing that, the
    libraries' `NAME: N passed, M failed` lines, N + M checks), `all passed`
    lines, and `FAIL ...` lines (first 20)."""
    checks = failed = 0
    seen = False
    for m in _COUNT.finditer(text):
        checks += int(m.group("checks")); failed += int(m.group("failed")); seen = True
    if not seen:
        for m in _PASSED.finditer(text):
            checks += int(m.group("passed")) + int(m.group("failed")); failed += int(m.group("failed")); seen = True
    fails = [ln.strip() for ln in text.splitlines() if re.match(r"^\s*FAIL\b", ln)]
    return {"checks": checks if seen else None, "failed": failed if seen else len(fails),
            "all_passed_line": bool(re.search(r"all passed", text)), "failures": fails[:20]}
