"""check: one command for an app or crate folder. Builds it unproved, runs its self-checks
and must-not-compile demos, runs the verified build where a BUILD.bazel exists (through the
root verify.sh), runs the contract tools, and prints ONE report (JSON by default; schema in
tools/agent/REPORT.md and tools/agent/report.schema.json). The exit status is the gate.

    tools/agent/check DIR                 everything; JSON on stdout
    tools/agent/check DIR --fast          the unproved build, self-checks and demos only
    tools/agent/check DIR --only NAME     one crate or binary of DIR (repeatable)
    tools/agent/check DIR --md            the same report as Markdown
    tools/agent/check DIR --out FILE      also write the JSON report to FILE
    tools/agent/check DIR --write-status  also write DIR/status.json from this run
    tools/agent/check DIR --planted       run DIR/planted.json's bugs through the verified build

Exit status: 0 the gate passed; 1 it did not (a step failed); 2 usage or environment error, a `planted`
step that ended in `error`, or a source that changed during a run with --planted or --write-status.
"""

from __future__ import annotations

import argparse
import contextlib
import datetime
import errno
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

from . import buildtable as bt
from . import claims
from . import contracts as ct
from . import diag
from . import hostpaths as hp
from . import rattlebuild as rb
from . import verify as vf

SCHEMA = "cascabel-agent-check/1"
DEFAULT_CHECKOUT = hp.DEFAULT_CHECKOUT   # RATTLE_CHECKOUT overrides it (hostpaths.checkout)


def repo_root(directory: str) -> str | None:
    d = os.path.abspath(directory)
    while True:
        if os.path.exists(os.path.join(d, "build.sh")) and os.path.isdir(os.path.join(d, "tools")):
            return d
        parent = os.path.dirname(d)
        if parent == d:
            return None
        d = parent


def out_dir(root: str) -> str:
    out = os.environ.get("CASCABEL_AGENT_OUT") or os.environ.get("OUT") or os.path.join(root, "build", "agent")
    out = os.path.abspath(out)
    if hp.under_tmp(out):
        raise SystemExit("check: the output folder must not be under /tmp (RAM-backed); set CASCABEL_AGENT_OUT")
    return out


def rel(path: str | None, root: str) -> str | None:
    if not path:
        return path
    p = os.path.abspath(path) if os.path.isabs(path) else path
    return os.path.relpath(p, root) if os.path.isabs(p) and p.startswith(root) else path


# ----------------------------------------------------------------------------- steps

def step(name: str) -> dict:
    return {"name": name, "status": "skipped", "seconds": 0.0, "summary": "", "diagnostics": []}


def write_log(out, name, commands):
    """OUT/agent-logs/NAME: every command with its exit status and output."""
    log = os.path.join(out, "agent-logs", name)
    os.makedirs(os.path.dirname(log), exist_ok=True)
    with open(log, "w", encoding="utf-8") as fh:
        for c in commands:
            fh.write(f"$ {' '.join(map(str, c['argv']))}\n# exit {c['exit']} in {c['seconds']} s\n{c['output']}\n")
    return log


def run_build(s, root, directory, out, checkout, only, table=None):
    t = time.time()
    r = rb.build(root, directory, out, checkout, only, table=table)
    s["status"] = r["status"]
    s["seconds"] = round(time.time() - t, 2)
    s["crates"] = r["crates"]
    s["own_crates"] = r["own_crates"]
    s["binaries"] = r["binaries"]
    s["commands"] = [{"what": c["what"], "exit": c["exit"], "seconds": c["seconds"]} for c in r["commands"]]
    s["diagnostics"] = r["diagnostics"]
    if r["status"] == "passed":
        s["summary"] = f"{len(r['crates'])} crates stepped, {len(r['binaries'])} binaries linked (unproved: types and linearity only)"
    elif r["status"] == "skipped":
        s["summary"] = r.get("reason", "")
    else:
        s["summary"] = r.get("reason") or f"{len(r['diagnostics'])} compiler errors in {', '.join(r.get('failed', []))}"
    if r["table"].ignored:
        s["ignored_lines"] = [dict(x, file=rel(x["file"], root)) for x in r["table"].ignored]
    s["log"] = write_log(out, "build.log", r["commands"])
    return r


def run_with_fixture(b, argv, out, timeout):
    """One run of self-check B. Its `#! fixture` script first fills a new folder, which is
    `{fixture}` in ARGV and is removed afterwards; if the script fails, B does not run."""
    if not b.fixture:
        return rb.run(argv, cwd=out, timeout=timeout), None
    top = os.path.join(out, "agent-fixtures")
    os.makedirs(top, exist_ok=True)
    folder = tempfile.mkdtemp(prefix=b.name + "-", dir=top)
    try:
        made = rb.run([b.fixture, folder], cwd=out, timeout=timeout)
        if made["exit"] != 0:
            last = (made["output"].strip().splitlines() or ["(no output)"])[-1][:300]
            return made, f"not run: its fixture script {os.path.basename(b.fixture)} failed (exit {made['exit']}): {last}"
        return rb.run([a.replace("{fixture}", folder) for a in argv], cwd=out, timeout=timeout), None
    finally:
        shutil.rmtree(folder, ignore_errors=True)


def run_selfchecks(s, root, out, table, binaries):
    t = time.time()
    results = []
    for name in binaries:
        b = table.binaries[name]
        if not bt.is_selfcheck(b, root):
            continue
        args = bt.default_args(b, root)
        r, not_run = run_with_fixture(b, [os.path.join(out, name), *args], out, int(os.environ.get("CHECK_TIMEOUT", "900")))
        parsed = diag.parse_selfcheck(r["output"], b.count_lines) if not not_run else \
            {"checks": None, "failed": None, "failures": [not_run]}
        nothing = b.count_lines and not not_run and not parsed["checks"]   # it says it prints its checks
        if nothing:
            parsed["failures"].append(f"it printed no check to count (`#! count-lines`), exit {r['exit']}: "
                                      + (r["output"].strip().splitlines() or ["(no output)"])[-1][:300])
        elif parsed["checks"] == 0:
            parsed["failures"].append(f"it says that it made 0 checks, exit {r['exit']}")
        missing = [e for e in b.expect if e not in r["output"]]
        ok = r["exit"] == 0 and (parsed["failed"] or 0) == 0 and parsed["checks"] != 0 and not missing and not nothing
        log = os.path.join(out, "agent-logs", f"selfcheck-{name}.log")
        with open(log, "w", encoding="utf-8") as fh:
            fh.write(r["output"])
        results.append({"binary": name, "args": args, "exit": r["exit"], "seconds": r["seconds"], "passed": ok,
                        "checks": parsed["checks"], "failed": parsed["failed"], "failures": parsed["failures"],
                        "missing_expected": missing, "last_line": (r["output"].strip().splitlines() or [""])[-1][:300],
                        "log": log})
    s["results"] = results
    s["seconds"] = round(time.time() - t, 2)
    if not results:
        s["status"] = "skipped"
        s["summary"] = "no self-check binary for this folder"
    else:
        s["status"] = "passed" if all(x["passed"] for x in results) else "failed"
        n = sum(x["checks"] or 0 for x in results)
        bad = [x for x in results if not x["passed"]]
        uncounted = [x["binary"] for x in results if x["checks"] is None and not table.binaries[x["binary"]].count_lines
                     and x["failed"] is not None]
        s["summary"] = (f"{len(results)} self-check binaries, {n} counted checks, "
                        f"{sum(x['failed'] or 0 for x in results)} failed checks, {len(bad)} binaries failed"
                        + (f"; {', '.join(uncounted)} printed no `N checks, M failed` line (judged by exit status)" if uncounted else ""))


# Demo headers (format documented in tools/agent/README.md, "Must-not-compile demos"). Each is
# a whole line: `//`, optional spaces or tabs, the lower-case keyword, a colon, the value.
# Only spaces and tabs are trimmed (never a newline: an empty `// expect:` must not swallow
# the next line).
_EXPECT = re.compile(r"^//[ \t]*expect:[ \t]*(\S.*?)[ \t]*$", re.M)
_DEPS = re.compile(r"^//[ \t]*deps:[ \t]*(\S.*?)[ \t]*$", re.M)
_ERRORS = re.compile(r"^//[ \t]*errors:[ \t]*(\d+)[ \t]*$", re.M)
# Anything that looks like a header line but is not one of the three forms above (wrong case,
# a space before the colon, an empty value, a non-number error count) is a header problem,
# never ignored.
_HEADERISH = re.compile(r"^//[ \t]*(expect|errors|deps)[ \t]*:.*$", re.M | re.I)

DEMO_STATUSES = ("refused", "accepted", "wrong-error", "unchecked", "bad-header", "error")


def demo_header(text: str) -> dict:
    """The `// expect:`, `// errors:`, `// deps:` lines of a demo, and every problem with them."""
    expects = _EXPECT.findall(text)
    errors = _ERRORS.findall(text)
    deps = _DEPS.findall(text)
    good = {m.group(0) for rx in (_EXPECT, _ERRORS, _DEPS) for m in rx.finditer(text)}
    problems = [f"malformed header line {ln.strip()!r} (the form is `// expect: TEXT`, `// errors: N`, `// deps: CRATE...`, lower case)"
                for ln in (m.group(0) for m in _HEADERISH.finditer(text)) if ln not in good]
    if len(errors) > 1:
        problems.append(f"{len(errors)} `// errors:` lines (at most one)")
    if len(deps) > 1:
        problems.append(f"{len(deps)} `// deps:` lines (at most one)")
    for e in expects:
        if len(e) < 4:
            problems.append(f"`// expect: {e}` is too short to identify an error (a placeholder?): give at least 4 characters of the compiler's message")
    if not expects and (errors or deps):
        problems.append("`// errors:`/`// deps:` without any `// expect:` line")
    return {"expect": expects, "errors": int(errors[0]) if errors else None,
            "deps": deps[0].split() if deps else None, "problems": problems}


def demo_files(directory: str) -> list:
    bdir = os.path.join(directory, "broken")
    if not os.path.isdir(bdir):
        return []
    return [os.path.join(bdir, f) for f in sorted(os.listdir(bdir)) if f.endswith((".rs", ".rt"))]


def demo_counts(results: list) -> dict:
    c = {k.replace("-", "_"): sum(1 for x in results if x["status"] == k) for k in DEMO_STATUSES}
    c["total"] = len(results)
    return c


def run_broken(s, root, directory, out, checkout, table, own_crates, built=()):
    """Every DIR/broken/*.rs|*.rt is accounted for. One with `// expect: TEXT` lines must be
    refused by the compiler with every TEXT in its output (and `// errors: N` errors, if given).
    One without a header is `unchecked` and one with a malformed header `bad-header`: both
    fail the step (a demo nobody checks is not evidence), and both are counted.
    BUILT are the crates the build step of this run stepped into OUT. Any other crate a demo
    needs is stepped here first; a demo whose dependency does not build is an `error`."""
    t = time.time()
    results = []
    crates, failed, why = [], set(), {}
    files = demo_files(directory)
    if files:
        b = rb.Builder(root, out, checkout)
        for path in files:
            f = os.path.basename(path)
            text = open(path, encoding="utf-8").read()
            h = demo_header(text)
            expects = h["expect"]
            if h["problems"]:
                results.append({"file": rel(path, root), "status": "bad-header", "expect": expects,
                                "reason": "; ".join(h["problems"])})
                continue
            if not expects:
                results.append({"file": rel(path, root), "status": "unchecked",
                                "reason": "no `// expect:` line: nothing says which error must refuse it"})
                continue
            deps = h["deps"] if h["deps"] is not None else ["core", "std"] + list(own_crates)
            src = path
            if f.endswith(".rt") and "fn main" not in text:
                src = os.path.join(out, "agent-logs", "broken-" + f)
                with open(src, "w", encoding="utf-8") as fh:
                    fh.write(text + "\nfn main() {}\n")
            try:
                below = bt.closure(table, deps)
            except (KeyError, ValueError) as e:
                results.append({"file": rel(path, root), "status": "error", "reason": str(e)})
                continue
            absent = [n for n in below if n not in bt.STD and n not in built and n not in crates and n not in failed]
            tried, ds = b.step_crates(table, absent, failed)
            crates += tried
            s["diagnostics"] += ds
            for n in tried:
                if n in failed:
                    why[n] = next((d["message"] for d in ds if d["crate"] == n and d["severity"] == "error"), "see the log")
            unusable = [n for n in below if n in why]   # the crates that fail, not those above them
            if unusable:
                results.append({"file": rel(path, root), "status": "error", "expect": expects,
                                "reason": "a crate it needs does not build: " + "; ".join(f"{n} ({why[n]})" for n in unusable)})
                continue
            argv = [b.rattle, "build", "--unproved", "--crate-name", "demo", "--output", os.path.join(out, "agent-demo"),
                    "--library-crates", rb.LIBRARY_CRATES, *[f"{n}={b.crates_dir}/{n}.rti" for n in below],
                    "demo=" + src + "".join("," + d for d in deps)]
            r = rb.run(argv)
            errors = len(re.findall(r"^error", r["output"], re.M))
            missing = [e for e in expects if e not in r["output"]]
            want = h["errors"]
            if r["exit"] == 0:
                status = "accepted"
            elif missing or (want is not None and errors != want):
                status = "wrong-error"
            else:
                status = "refused"
            first = next((ln for ln in r["output"].splitlines() if ln.startswith("error")), "")
            results.append({"file": rel(path, root), "status": status, "expect": expects, "missing": missing,
                            "errors": errors, "errors_expected": want, "first_error": first[:300],
                            "diagnostics": diag.parse_rattle(r["output"], root) if status == "wrong-error" else []})
        if crates:
            s["log"] = write_log(out, "broken-deps.log", b.commands)
    s["crates"] = crates
    s["results"] = results
    s["counts"] = c = demo_counts(results)
    s["seconds"] = round(time.time() - t, 2)
    if not results:
        s["status"] = "skipped"
        s["summary"] = "no must-not-compile demo (no broken/*.rs or broken/*.rt)"
        return
    s["status"] = "passed" if c["refused"] == c["total"] else "failed"
    others = [f"{c[k.replace('-', '_')]} {k}" for k in DEMO_STATUSES[1:] if c[k.replace("-", "_")]]
    s["summary"] = (f"{c['refused']} of {c['total']} must-not-compile demos refused with the expected error"
                    + (f"; {', '.join(others)}" if others else "")
                    + (f"; crates that do not build: {', '.join(why)}" if why else "")
                    + (f"; {len(crates)} more crates stepped for the demos" if crates else ""))


def run_contracts(s, crate_dirs, root, strict_lint):
    t = time.time()
    per = []
    for d in crate_dirs:
        try:
            per.append({"dir": rel(d, root), "surface": ct.surface_summary(d), "lint": ct.lint(d),
                        "lock": ct.lock_check(d), "trust": ct.build_trust(d)})
        except Exception as e:  # a tool crash is reported, never hidden
            per.append({"dir": rel(d, root), "error": f"{type(e).__name__}: {e}"})
    for p in per:
        for f in p.get("lint", []):
            f["file"] = rel(f["file"], root)
        if "lock" in p:
            p["lock"]["path"] = rel(p["lock"]["path"], root)
    s["crates"] = per
    s["seconds"] = round(time.time() - t, 2)
    warns = sum(1 for p in per for f in p.get("lint", []) if f["level"] == "warn")
    changed = sum(len(p["lock"]["changed"]) for p in per if "lock" in p)
    errors = [p for p in per if "error" in p]
    if not per:
        s["status"] = "skipped"
        s["summary"] = "no crate folder (src/) to read"
        return
    s["status"] = "failed" if (changed or errors or (strict_lint and warns)) else "passed"
    s["summary"] = (f"{len(per)} crates: {warns} lint warnings, "
                    f"{sum(1 for p in per if p.get('lock', {}).get('lock') == 'present')} with CONTRACTS.lock, "
                    f"{changed} contract changes against the lock")


def run_verified(s, root, directory, out, checkout, only):
    t = time.time()
    mroot = vf.module_root(directory)
    declared = targets = vf.targets_of(directory, mroot or root)
    if only:
        targets = [x for x in targets if x.split(":")[-1] in only]
    if mroot is None:
        s["summary"] = "no Bazel module with verify.sh above this folder"
        if targets:   # there is something to prove, and nothing to prove it with
            s["status"] = "error"
            s["summary"] += ", so its targets were not verified: " + ", ".join(x.split(":")[-1] for x in targets)
        return None
    if not targets:
        s["summary"] = ("--only chooses no Bazel target of this folder" if declared else
                        "no BUILD.bazel with a rattle rule in this folder") + ": nothing is proved"
        return None
    r = vf.run_verify(mroot, targets, os.path.join(out, "agent-logs", "verify"), checkout)
    s["status"] = r["status"]
    s["seconds"] = round(time.time() - t, 2)
    s["command"] = ["verify.sh", *targets]
    s["crates"] = r["crates"]
    for c in s["crates"]:
        c["log"] = rel(c["log"], root)
    s["diagnostics"] = r["diagnostics"]
    proved = sum(1 for c in r["crates"] if c["verdict"] == "proved")
    s["summary"] = f"{proved} of {len(r['crates'])} targets proved" if r["crates"] else \
        "verify.sh printed no table: " + (r["output"].strip().splitlines() or ["(no output)"])[-1][:200]
    return r


class PlantedError(RuntimeError):
    """tools/evidence/planted.py stops the run: a copy that is not as it was made, a source that changed, a module of another checkout."""


def evidence(name):
    """The module tools/evidence/NAME.py, by its path, and new each time: planted.py keeps the state of one run."""
    sys.dont_write_bytecode = True   # nothing new in the checkout
    path = os.path.join(os.path.dirname(os.path.realpath(__file__)), "../../evidence", name + ".py")
    spec = importlib.util.spec_from_file_location("evidence_" + name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def evidence_planted():
    planted = evidence("planted")

    def stop(why):   # its own prints to stdout, where the report goes, and ends the process
        raise PlantedError(why)
    planted.stop = stop
    return planted


def bazel_build(mroot, target, checkout, timeout=1800):
    argv = [hp.bazel(), "build"]
    if not os.path.exists(os.path.join(mroot, ".bazelrc.user")):
        argv.append("--override_module=rattle=" + (os.environ.get("RATTLE_CHECKOUT") or checkout))
    # As in verify.sh: a bazelrc can ask for less than the proof, or for no build at all, and Bazel still exits 0.
    argv += ["--build", "--build_tag_filters=", "--nobuild_tests_only", "--run_validations",
             "--output_groups=default", "--show_result=1", target]
    r = rb.run(argv, cwd=mroot, timeout=timeout)
    r["built"] = r["exit"] == 0 and f"Target {target} up-to-date" in r["output"]
    return r


# What stands under these folders of a crate is taken for its proofs. Rattle's rules let them and specs/ hold only .antt files, and no package
PROOF_FOLDERS = ("proofs", "lemmas")
# Goals of a function; those of a static or a constant, whose value must keep the invariants of its type
_UNANSWERED = re.compile(r"^`` has goals that proofs/ doesn't answer|^these invariants of its values aren't proved")
# In the words of an error, its quoted terms left out: a tactic found no proof
# (Not "`omega` can't prove `FIELD`", Rattle's words at a goal with named fields: they leave out whether `omega` met a bound.)
_NO_PROOF = re.compile(r"found no proof|finds no proof|does not follow|A deeper search would find nothing|the equations do not join")
# a proof of one thing stands where another is stated, where a sentence can begin
_ANOTHER = re.compile((r"(?:^|[—:;] )(?:expected type ``,? but this has type ``"
                       r"|this `` lands at index `` \(position \d+\) but the expected type (?:``, which is )?``,? has `` there)").replace(" ", r"\s+"), re.M)
# any word of a mismatch, wherever it stands
_MISMATCH = re.compile(r"this has type|lands at index")
# `rw` or `simp` leaves an equation whose sides differ. Of anything else that it leaves, the proof is still to be given
_LEFT = re.compile("has no last argument, so what it leaves must be a path whose two ends are equal, and `([^`]*)` is none".replace(" ", r"\s+"))
_EQUATION = re.compile(r"[^→×⊎↔≡]* ≡ [^→×⊎↔≡]*")
# the checker did not decide it; a tactic stopped at a bound, if only in its last attempt; an argument is missing or too many
_UNDECIDED = re.compile(r"may hold|[Ii]t stopped|[Nn]ot every way was tried|Not all was computed|this refusal may go"
                        r"|by (?:its|their) signatures? alone|got past this refusal|internal error|In its own words: `` stopped|and the goal `` is not one"
                        r"|a bound of its own|one of these bounds|past its bounds|stopped at its own limit|given up after|ran too long or too deep"
                        r"|was not multiplied out|did not find out|did not look at every field|the search (?:met|spent) the call's|still to try|had fitted|fitted, and the first"
                        r"|broken? off|than was tried|was left out: looking at it took"
                        r"|no value for it can make the two sides agree|the two types are identical|…\[\+\d+ bytes\]"
                        r"|this is a function: an argument may be missing|a function is wanted here: an argument may stand at the wrong place"
                        r"|explicit arguments? more than|this hole needs")
# The types of a mismatch as the error prints them, and what it says that they compute to
_TYPES = re.compile(r"(?:expected type|this has type) `([^`]*)`".replace(" ", r"\s+"))
_COMPUTED = re.compile(r"(?:the two types are|\(expected\) and|expected type `[^`]*`, which is) `([^`]*)`".replace(" ", r"\s+"))
# The names of the types of plain values that Rattle puts in scope in every clause (its Prelude), and String. No claim is one of these: an
# argument is missing, too many or misplaced. claims.py finds none of them in a crate either; this is a second guard, and need not be complete
_VALUES = "ℕ|ℤ|Bool|String|List|Option|Result|Poll"
# The sentence of `grind` with values that break the goal. It ends the search, and only the values, and advice, stand behind it
_VALUES_SHOWN = re.compile(r"`grind(?:_qf)?`: the goal does not follow")
# A term as an error quotes it; one that was cut (at 300 bytes or more) can end inside a text, with no closing quote
_TERM = re.compile(r'`(?:[^`"]|"(?:\\.|[^"\\`])*")*("(?:\\.|[^"\\`])*…)?`')


def _folder(path, package):
    """The folder of `package` itself (src, specs, proofs, ...) under which `path` stands, as the compiler names it from the
    module's root. None if it stands in no folder of the package, or is not written the shortest way."""
    parts, at = path.split("/"), package.split("/") if package else []
    return parts[len(at)] if parts[:len(at)] == at and len(parts) > len(at) + 1 and not {"", ".", ".."} & set(parts) else None


def _is_value_type(term):
    """Whether `term` is a type of plain values of Rattle's own: ℕ, ℤ, Bool, String, a List, an Option, a Result or
    a Poll of anything, one of these through a module's name, or a function, pair or sum of these alone."""
    term = re.sub(r"[^\s`(){}⦃⦄,:]+", lambda name: name[0].split(".")[-1], term)   # `P.ℕ` in a file that imports the module of ℕ as P
    top = claims.flat(term)
    signs = [m.start() for m in re.finditer("[→×⊎]", top)]
    if signs:   # each side of a sign, outside all brackets
        sides = [term[a + 1:b] for a, b in zip([-1, *signs], [*signs, len(term)])]
        return all(_is_value_type(x) for x in sides)
    if "\0" in top and not top.strip("\0 \n"):   # brackets around it, with a name in front if it is an argument: `(n : ℕ)`
        return all(_is_value_type(re.sub(r"^[^(){}:]* : ", "", term[m.start() + 1:m.end() - 1])) for m in re.finditer("\0+", top))
    return bool(re.fullmatch(rf"\s*(?:{_VALUES})\s*", term)
                or re.match(r"\s*(?:List|Option|Result|Poll)\s", top) and not re.search("[↔≡≢≤≥<>]", top))


def _readable(text):
    """The part of `text` in which it is certain where each quoted term ends: up to a term with a text in it that holds a
    backquote. Such a text can also look like a term that was cut, so then the part ends before the first of those."""
    at, cut = 0, None
    while (start := text.find("`", at)) >= 0:
        term = _TERM.match(text, start)
        if not term or term[1] and len(term[0].encode()) < 290:
            return text[:start if cut is None else cut]
        if term[1] and cut is None:
            cut = start
        at = term.end()
    return text


def _says_refused(text, tactic=False, crates=None, path=None):
    """Whether an error's own words say that the checker refused a proof; with `tactic`, that a tactic found its goal unproved,
    in an error that speaks of no mismatch. That the error stands where such words can count has to be known already.
    A mismatch of two types counts only if a claim or a type that a crate defines is concerned on both sides, as far as
    `crates` (a `claims.Crates`) finds in the sources, read from the file at `path` where the error stands; anything else can be a
    misplaced argument. Where the words do not decide, the answer is no."""
    text = re.split(r"That\s+run's\s+refusal:", text)[0]   # quoted from a trial run
    if _VALUES_SHOWN.search(_readable(text)):   # then the end that was cut off holds nothing that takes it back
        text = re.sub(r"…\[\+\d+ bytes\]\s*$", "", text)
    sure = _readable(text)
    lines = re.sub(r"`[^`]*`", "``", sure)
    words = " ".join(lines.split())
    if tactic:
        says = _NO_PROOF.search(words) and not _MISMATCH.search(words)
    else:
        left = _LEFT.search(sure)
        term = left and " ".join(left[1].split())
        another = _ANOTHER.search(lines)
        if another and not _concerns_claims(sure, lines, crates or claims.Crates(), path):
            return False
        says = _NO_PROOF.search(words) or another or term and _EQUATION.fullmatch(claims.flat(term)) and not re.search(r"(?<!\w)\?", term)
    return bool(says and not _UNDECIDED.search(words) and not _UNDECIDED.search(" ".join(text[len(sure):].split())))


def _concerns_claims(text, words, crates, path):
    """Whether each type of the mismatch in `text`, and each that it says one computes to, is a claim or has a crate's own type in
    it (`claims.Crates.concerns`). `words` is `text` without its quoted terms."""
    printed, computed = _TYPES.findall(text), _COMPUTED.findall(text)
    return (not any(_is_value_type(x) for x in printed + computed)
            and all(crates.concerns(x, path, words) for x in printed)
            and all(crates.concerns(x, path, words, computed=True) for x in computed))


def syntax_error(r, target):
    """The first error of a failed build that says that a file under proofs/, lemmas/ or specs/ of the target's crate cannot be read,
    or None. The unchanged copy was read, so the planted edit is the cause."""
    package = target[2:].split(":")[0]
    for text in re.split(r"^(?=error[:\[])", r["output"], flags=re.M)[1:]:
        at = re.match(r".*\n *--> ([^:\n]+):\d+:\d+\n", text)
        if at and _folder(at[1], package) in (*PROOF_FOLDERS, "specs") and diag.is_syntax_error(re.split(r"^found \d+ errors?$", text, flags=re.M)[0]):
            return text.split("\n", 1)[0].removeprefix("error: ")
    return None


def failed_proofs(r, target, prefix, edited=None, crates=None):
    """The proofs that the checker refused in `target` itself, by the names of "refused_by": the function of each open goal,
    `FILE: LINE` of a function with goals that proofs/ doesn't answer or of a static whose value is not proved to keep an
    invariant, or `FILE: LINE` of a refused line in proofs/, lemmas/ or specs/. `edited` is the file that the planted bug
    changed, from the module's root and written the shortest way; `crates` reads the sources of the changed copy and of the crates below it.
    Empty when the build failed in any other way: an error of another target or step, code that does not compile, a full disk, a
    killed or cut check, a time limit. Those say nothing about the contract. Empty also when a file under proofs/, lemmas/ or
    specs/ of the crate has a syntax error, whatever else failed: the goals beside it can be open only because the broken text no
    longer answers them.

    Only whole reports of the target's own proof steps are read: from Bazel's line that the step ended with 1 to the
    compiler's `found N errors`. In them, position decides proof against code, and wording decides refused against not refused:

    - The compiler's own message about open goals counts, wherever it points.
    - An error in a file under the crate's proofs/ or lemmas/ counts if it says, on the `error:` line or below the source,
      that a proof was refused (`_says_refused`).
    - An error in a file under the crate's specs/ counts if that file is not `edited` and a tactic says there that it found its
      goal unproved. Crates prove theorems in specs/ too, and the bug can change what those rest on. A mismatch does not count
      there: it can as well be ordinary code that no longer type-checks. Without `edited`, nothing in specs/ counts.
    - Nothing else counts, whatever it says. A refused proof is an ill-typed term like any other, and neither its words nor the
      names of its types tell it from ill-typed code, such as a bug can add to the file that it changes.

    So a theorem that is refused in the very specs/ file that the bug changes is missed, which fails the check. All that is
    refused under proofs/ and lemmas/ counts, also a definition there that proves nothing, and so does data that a tactic was
    to give in a specs/ file that the bug left alone. tools/agent/README.md lists what is not counted, and what is counted by
    definition."""
    if r["exit"] != 1 or syntax_error(r, target):
        return []
    package = target[2:].split(":")[0]
    found = []
    for report in re.finditer(r"^ERROR: .* the (?:contracts|theorem) of " + re.escape(target) + r" failed: \(Exit 1\).*\n"
                              r"((?:(?!ERROR: ).*\n)*?)found \d+ errors?$", r["output"], re.M):
        for text in re.split(r"^(?=error[:\[])", report[1], flags=re.M):
            for d in diag.parse_rattle(text):
                if d["severity"] != "error":   # a warning can stand before or after it
                    continue
                if d.get("goals"):
                    found.append(d["function"])
                    continue
                at = re.match(r".*\n *--> ([^:\n]+):\d+:\d+\n.*\n *\d+ \| (.*)\n.*\n((?: .*\n)*)", text)
                if not at:
                    continue
                own = "\n".join([d["message"], *(x.strip() for x in at[3].split("\n"))])
                folder = _folder(at[1], package)
                if (_UNANSWERED.search(re.sub(r"`[^`]*`", "``", d["message"]))
                        or folder in PROOF_FOLDERS and _says_refused(own, crates=crates, path=at[1])
                        or folder == "specs" and edited and at[1] != edited and _says_refused(own, tactic=True)):
                    found.append(f"{at[1].removeprefix(prefix)}: {at[2].strip()}")
    return found


def run_planted(s, root, directory, out, checkout):
    """DIR/planted.json: [{"name", "file", "old", "new", "refused_by"}]. Each is applied to a copy
    of DIR inside the module (build/agent-planted/). The verified build must prove the unchanged copy
    and refuse each bug: a proof of this crate must fail, the one that the optional "refused_by" names.
    The copy is an OwnCopy (tools/evidence/planted.py): what somebody else puts in its place is neither written to nor
    removed. The run then ends in `error`, without results, and so it does if a source changes or cannot be read."""
    t = time.time()
    path = os.path.join(directory, "planted.json")
    if not os.path.exists(path):
        s["summary"] = "no planted.json"
        return
    mroot = vf.module_root(directory)
    targets = vf.targets_of(directory, mroot) if mroot else []
    if not targets:
        s["summary"] = "no Bazel target to build the planted bugs with"
        return
    top = os.path.join(mroot, "build", "agent-planted")
    run = own = None
    results = []
    reading = "planted.json"
    try:
        with open(path, encoding="utf-8") as fh:
            bugs = json.load(fh)
        if not isinstance(bugs, list) or not all(isinstance(b, dict) and "name" in b and all(isinstance(b.get(k), str) for k in ("file", "old", "new"))
                                                 for b in bugs):
            raise PlantedError("planted.json is not a list of {name, file, old, new}")
        for b in bugs:
            if "refused_by" in b and not (isinstance(b["refused_by"], str) and b["refused_by"].strip()):
                raise PlantedError(f"planted.json: the refused_by of '{b['name']}' names no proof: give a name, or leave refused_by out")
        planted = evidence_planted()
        planted.watch(root)
        os.makedirs(top, exist_ok=True)
        run = planted.OwnCopy(tempfile.mktemp(prefix="run-", dir=top))
        prefix = f"build/agent-planted/{os.path.basename(run.path)}/"   # not from run.path, which is resolved: a link would give a label with `..`
        pkg = prefix + os.path.basename(os.path.abspath(directory))
        own = planted.OwnCopy(os.path.join(mroot, pkg))
        target = f"//{pkg}:{targets[0].split(':')[-1]}"

        def build():
            """The build, if before it and after it everything is as this run made or found it."""
            planted.same_module(mroot, root)
            r = bazel_build(mroot, target, checkout)
            planted.same_sources()
            planted.same_module(mroot, root)
            own.check()
            run.check()
            return r
        for bug in [None] + bugs:
            own.fill(directory, ignore=("tests", "broken", "status.json"))
            if bug is None:
                r = build()
                if not r["built"]:
                    s["status"] = "failed"
                    s["seconds"] = round(time.time() - t, 2)
                    s["summary"] = "no planted bug counted: the unchanged copy is not built and proved: " + r["output"][-300:]
                    return
                continue
            key = tuple(os.path.normpath(bug["file"]).split("/"))   # as in own.files, where no name is `..` or empty
            if key not in own.files:
                results.append({"name": bug["name"], "status": "did-not-apply"})
                continue
            reading = bug["file"]
            with open(key[-1], encoding="utf-8", opener=lambda n, flags: os.open(n, flags | os.O_NOFOLLOW, dir_fd=own.dirs[key[:-1]])) as fh:
                text = fh.read()
            if text.count(bug["old"]) != 1:
                results.append({"name": bug["name"], "status": "did-not-apply"})
                continue
            own.write("/".join(key), text.replace(bug["old"], bug["new"]))
            r = build()
            ds = diag.parse_rattle(r["output"], mroot)
            goals = [f"{d.get('function')}: goal {diag.goal_at(g)}" for d in ds for g in d.get("goals", [])]
            first = syntax_error(r, target) or (goals[0] if goals else next((d["message"] for d in ds), ""))
            edited = os.path.normpath(os.path.join(pkg, bug["file"]))
            proofs = failed_proofs(r, target, prefix, edited, claims.Crates(mroot, target))
            named = bug.get("refused_by", proofs[0] if proofs else None) in proofs
            status = "accepted" if r["built"] else "refused" if named else "invalid"
            results.append({"name": bug["name"], "status": status, "named": bug.get("refused_by"), "refused_by": proofs,
                            "first_goal_or_error": first[:300], "seconds": r["seconds"]})
    except (PlantedError, OSError, ValueError, RecursionError) as e:   # ValueError: no UTF-8, no JSON
        s["status"] = "error"
        s["seconds"] = round(time.time() - t, 2)
        s["summary"] = "stopped, nothing counted: " + ("" if isinstance(e, (PlantedError, OSError)) else f"{reading}: ") + str(e)
        s["results"] = []
        return
    finally:
        for made in (own, run):
            if made is not None:
                made.remove()
        if run is not None:
            try:
                os.removedirs(top)
            except OSError:
                pass
    s["results"] = results
    s["seconds"] = round(time.time() - t, 2)
    bad = [x for x in results if x["status"] != "refused"]
    s["status"] = "failed" if bad or not results else "passed"
    s["without_refused_by"] = sum("refused_by" not in b for b in bugs)
    s["summary"] = f"{len(results) - len(bad)} of {len(results)} planted bugs refused by the verified build" + (
        f"; {s['without_refused_by']} of {len(bugs)} entries have no refused_by, so any failed proof of the crate counts for them"
        if s["without_refused_by"] else "; every entry names its proof" if bugs else "")


# ----------------------------------------------------------------------------- proof status, actions

def proof_status(report, crate_dirs, root):
    """Per crate: verdict, failing step, blocking crate, axioms, unproved modules, open goals
    by function, and what is proved (every contracted function without an open goal, when
    the theorem step ran)."""
    ver = next((s for s in report["steps"] if s["name"] == "verify"), None)
    rows = {c["target"]: c for c in (ver or {}).get("crates", [])}
    # `cascabel verify` supplies a single directory and only the verify step.
    default_dir = crate_dirs[0] if len(crate_dirs) == 1 else root
    checked = os.path.join(root, report.get("target", default_dir))
    checked_real = os.path.realpath(checked)
    verified_module = os.path.realpath(vf.module_root(checked) or root)
    out = []
    for d in crate_dirs:
        build = ct.build_trust(d)
        # The verified build uses the spelling of the checked folder, including aliases.
        package = checked if os.path.realpath(d) == checked_real else d
        module = vf.module_root(package) or root
        target = next(iter(vf.targets_of(package, module)), None)
        name = target.split(":")[-1] if target else os.path.basename(d)
        row = rows.get(target) if os.path.realpath(module) == verified_module else None
        try:
            fns = ct.contracted(d)
        except Exception:
            fns = []
        entry = {"crate": name, "dir": rel(d, root), "verdict": "not_run", "failed_step": None, "blocked_by": [],
                 "axioms": build["axioms"], "unproved_modules": build["unproved_modules"], "open_goals": {},
                 "proved": [], "open": [], "contracted": [q for _, q, _ in fns]}
        if not build["build_file"]:
            entry["verdict"] = "no_build_file"
        if row:
            entry.update({k: row[k] for k in ("verdict", "failed_step", "blocked_by", "axioms", "unproved_modules", "open_goals")})
            entry["target"] = row["target"]
            by_dash = {dsh: q for dsh, q, _ in fns}
            if row["verdict"] == "proved":
                entry["proved"] = [q for _, q, _ in fns]
            elif row["verdict"] == "fails" and row["failed_step"] == "theorem":
                opened = set(row["open_goals"])
                entry["proved"] = [q for dsh, q, _ in fns if dsh not in opened]
                entry["open"] = [f"{by_dash.get(fn, fn)}: {', '.join(g['name'] for g in gs)}" for fn, gs in row["open_goals"].items()]
                if any(dg.get("kind") != "open-goals" for dg in ver["diagnostics"] if dg.get("target", "").startswith(row["target"])):
                    entry["proved"] = []
                    entry["open"].append("(theorem step also failed outside goals: see diagnostics; nothing counted as proved)")
            elif row["verdict"] == "fails":
                entry["open"] = [f"(whole crate) the {row['failed_step']} step failed: nothing is proved until it passes"]
            elif row["verdict"] == "blocked":
                entry["open"] = [f"(whole crate) blocked by {' '.join(row['blocked_by'])}"]
        out.append(entry)
    return out


def add_blocking(acts, code, text):
    """Before the actions that do not fail the gate: `cascabel check` reports the first one as the reason."""
    at = next((i for i, a in enumerate(acts) if a["action"] in ("ignored-line", "review-trust", "lint-warning", "adopt-lock")), len(acts))
    acts.insert(at, {"action": code, "text": text})


def next_actions(report) -> list:
    """[{action, text, ...}]: ACTION is a stable code (REPORT.md lists them), TEXT one line."""
    acts = []

    def add(code, text, **where):
        acts.append(dict({"action": code, "text": text}, **{k: v for k, v in where.items() if v is not None}))
    by = {s["name"]: s for s in report["steps"]}
    b = by.get("build")
    if b and b["status"] in ("failed", "error"):
        ds = [d for d in b["diagnostics"] if d["tool"] not in ("script", "cargo")]
        others = [d for d in b["diagnostics"] if d["tool"] in ("script", "cargo")]   # no compiler refused any code
        if ds:
            d = ds[0]
            where = f"{d.get('file')}:{d.get('line')}" if d.get("file") else f"({d['tool']} named no file)"
            add("fix-compile-error", f"fix {len(ds)} compiler error(s) first; the first: {where}: {d['message']}"
                        + (f" (hint: {d['hint']})" if d.get("hint") and d["hint"] not in d["message"] else ""),
                file=d.get("file"), line=d.get("line"), kind=d.get("kind"))
        for d in others:
            place = f"{d['file']}:{d['line']}" if d["file"] else "a Cargo file"
            add("fix-build-script", f"cargo refused {place}: {d['message']}" if d["tool"] == "cargo" else
                f"the script {d['file']}, which builds {d['binary'].replace(' ', ' and ')}, failed: {d['message']} (log: {b.get('log')})",
                file=d["file"], line=d["line"])
        if not ds and not others:
            add("fix-build", f"the unproved build failed: {b['summary']} (log: {b.get('log')})")
    sc = by.get("selfcheck")
    for x in (sc or {}).get("results", []):
        if not x["passed"]:
            why = x["failures"][0] if x["failures"] else (f"missing expected output {x['missing_expected'][0]!r}" if x["missing_expected"] else f"exit {x['exit']}: {x['last_line']}")
            add("fix-selfcheck", f"self-check {x['binary']} failed ({x['failed'] or 0} failed checks): {why}")
    for x in (b or {}).get("ignored_lines", []):
        add("ignored-line", f"{x['file']}:{x['line']}: `{x['text']}` does nothing: {x['why']}", file=x["file"], line=x["line"])
    for x in (by.get("broken") or {}).get("results", []):
        if x["status"] == "accepted":
            add("demo-accepted", f"{x['file']} compiled but must not: the type that was the guarantee no longer refuses it")
        elif x["status"] == "wrong-error":
            add("demo-wrong-error", f"{x['file']} was refused with another error than expected ({x['first_error']}); missing: {x['missing']}")
        elif x["status"] == "unchecked":
            add("demo-unchecked", f"{x['file']} has no `// expect: TEXT` line, so nothing checks why it is refused: "
                                  "build it, then add the error text it must be refused with (tools/agent/README.md)", file=x["file"])
        elif x["status"] == "bad-header":
            add("demo-bad-header", f"{x['file']}: {x['reason']}", file=x["file"])
        elif x["status"] == "error":
            add("demo-error", f"{x['file']} could not be built as a demo: {x['reason']}", file=x["file"])
    v = by.get("verify")
    for c in (v or {}).get("crates", []):
        if c["verdict"] == "fails":
            if c["open_goals"]:
                for fn, gs in c["open_goals"].items():
                    names = ", ".join(g["name"] + (f" (line {g['line']})" if g["line"] else "") for g in gs)
                    false = [g["name"] for g in gs if g.get("counterexample")]
                    d = next((d for d in v["diagnostics"] if d.get("function") == fn), {})
                    add("false-goal" if false else "open-goals", f"function {fn} has {len(gs)} open goal(s): {names}"
                        + (f"; the checker shows values that break {', '.join(false)}: fix the code or the contract (never weaken it)" if false
                           else "; add a loop invariant, strengthen a callee's ensures, or answer it in proofs/"),
                        function=fn, goals=[g["name"] for g in gs], file=d.get("file"), line=d.get("line"))
            else:
                d = next((d for d in v["diagnostics"] if d.get("target", "").startswith(c["target"])), None)
                add("step-fails", f"{c['target']}: the {c['failed_step']} step fails" + (f": {d.get('file')}:{d.get('line')}: {d['message']}" + (f" ({d['hint']})" if d.get("hint") and d["hint"] not in d["message"] else "") if d else f" (log: {c['log']})"))
        elif c["verdict"] == "blocked":
            add("blocked", f"{c['target']} is blocked by {' '.join(c['blocked_by'])}: fix that crate first")
        elif c["verdict"] == "not_analysed":
            add("not-analysed", f"{c['target']} is not analysed by Bazel: fix its BUILD.bazel labels (log: {c['log']})")
        if c["axioms"] or c["unproved_modules"]:
            add("review-trust", f"{c['target']} takes on trust axioms {c['axioms'] or 'none'} and unproved modules {c['unproved_modules'] or 'none'}: each needs a reviewed reason in PROOF-STATUS.md")
    if v and v["status"] == "error":
        add("verify-not-run", f"the verified build did not run: {v['summary']}")
    pl = by.get("planted") or {}
    if pl.get("status") == "error":
        add_blocking(acts, "tool-error", f"the planted bugs were not checked: {pl['summary']}")
    for x in pl.get("results", []):
        if x["status"] == "accepted":
            add("planted-accepted", f"planted bug '{x['name']}' was ACCEPTED by the verified build: the contract is too weak to rule it out; strengthen it")
        elif x["status"] == "invalid" and x["named"] is not None and x["refused_by"]:
            add("planted-invalid", f"planted bug '{x['name']}' was refused by {', '.join(x['refused_by'])}, not by {x['named']}, which its refused_by names: "
                                   "find out from the contract which of the two is wrong before you change the name")
        elif x["status"] == "invalid":
            add("planted-invalid", f"planted bug '{x['name']}' failed to build for a reason other than a proof goal: {x['first_goal_or_error'] or 'see the log'}")
        elif x["status"] == "did-not-apply":
            add("planted-stale", f"planted bug '{x['name']}' no longer applies: update planted.json to the current code")
    con = by.get("contracts")
    for p in (con or {}).get("crates", []):
        if "error" in p:
            add("tool-error", f"contract tools failed on {p['dir']}: {p['error']}")
            continue
        for c in p["lock"]["changed"]:
            add("review-contract-change", f"contract of {c['key']} {c['class']}" + (f" ({c['reason']})" if c["reason"] else "")
                        + f": needs review by a person; after approval run python3 tools/contracts/lock.py {p['dir']}")
        warns = [f for f in p["lint"] if f["level"] == "warn"]
        if warns:
            f = warns[0]
            add("lint-warning", f"lint: {len(warns)} warning(s) in {p['dir']}; first: {f['file']}:{f['line']} {f['check']} {f['item']}: {f['message']}")
        if p["lock"]["lock"] == "absent" and p["surface"]["with_ensures"]:
            add("adopt-lock", f"{p['dir']} has no CONTRACTS.lock: once a person approves its contracts, run python3 tools/contracts/lock.py {p['dir']}")
    return acts


# ----------------------------------------------------------------------------- report

def crate_dirs_of(directory, own_crates, table):
    dirs = []
    for n in own_crates:
        r = table.crates[n].root
        d = os.path.dirname(os.path.dirname(r)) if os.path.basename(os.path.dirname(r)) == "src" else os.path.dirname(r)
        if d not in dirs:
            dirs.append(d)
    if not dirs and os.path.isdir(os.path.join(directory, "src")):
        dirs.append(os.path.abspath(directory))
    return dirs


class SourceChanged(SystemExit):
    """A source is not what it was when the run began, so there is no report of it."""


def source_digests(root, out):
    """What the results of a run are of, without what the run itself puts into OUT. If OUT holds the checkout, that is only
    OUT/agent-logs, where run_broken writes sources: a check that left out all of OUT would see no source at all."""
    out, top = os.path.realpath(out) + os.sep, os.path.realpath(root) + os.sep
    own = tuple(d for d in (out, out + "agent-logs" + os.sep) if not top.startswith(d))
    return {p: d for p, d in evidence("sources").digests(["."], root).items() if not (top + p).startswith(own)}


def check(directory: str, fast=False, only=None, planted=False, strict_lint=False, write_status=False,
          root: str | None = None, table: bt.Table | None = None) -> dict:
    directory = os.path.abspath(directory)
    root = os.path.abspath(root) if root is not None else repo_root(directory)
    if root is None:
        raise SystemExit(f"check: {directory} is not inside a Cascabel checkout (no build.sh above it)")
    checkout = hp.checkout()
    out = out_dir(root)
    started = time.time()
    before = source_digests(root, out) if planted or write_status else None
    commit = subprocess.run(["git", "-C", root, "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip() or None
    report = {"schema": SCHEMA, "target": rel(directory, root), "root": root, "commit": commit,
              "started": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
              "mode": "fast" if fast else "full", "only": only or [], "out": out, "steps": []}
    sb = step("build")
    report["steps"].append(sb)
    r = run_build(sb, root, directory, out, checkout, only, table=table)
    table = r["table"]
    ss = step("selfcheck")
    report["steps"].append(ss)
    if sb["status"] in ("passed", "failed"):
        run_selfchecks(ss, root, out, table, r["binaries"])
        unbuilt = [b for b in r["own_binaries"] if b not in r["binaries"]]
        if unbuilt:
            ss["status"] = "failed" if ss["status"] == "passed" else ss["status"]
            ss["summary"] = (ss["summary"] + "; " if ss.get("results") else "") + f"not built, so not run: {', '.join(unbuilt)}"
    if table.left_out:
        ss["left_out"] = [dict(x, status="skipped") for x in table.left_out]
        names = ", ".join(x["what"] for x in table.left_out)
        ss["summary"] += ("; " if ss["summary"] else "") + f"skipped, not run by this command: {names}"
    sk = step("broken")
    report["steps"].append(sk)
    if sb["status"] == "passed":
        run_broken(sk, root, directory, out, checkout, table, r["own_crates"], built=r["crates"])
    elif sb["status"] == "failed":
        n = len(demo_files(directory))
        sk["summary"] = ("skipped: the unproved build failed, so the crates the demos link against are missing"
                         + (f"; {n} demos not run" if n else ""))
    else:
        n = len(demo_files(directory))
        sk["summary"] = f"skipped: nothing was built ({sb['summary']})" + (f"; {n} demos not run" if n else "")
    crate_dirs = crate_dirs_of(directory, r["own_crates"], table)
    sv = step("verify")
    report["steps"].append(sv)
    if fast:
        sv["summary"] = "skipped by --fast: nothing about contracts is known from this run"
    elif sb["status"] == "failed":
        sv["summary"] = "skipped: the unproved build failed; the verified build would stop at the same errors"
    else:
        run_verified(sv, root, directory, out, checkout, only)
    sp = step("planted")
    report["steps"].append(sp)
    if planted and not fast and sv["status"] == "passed":
        run_planted(sp, root, directory, out, checkout)
    elif planted:
        sp["summary"] = "skipped by --fast" if fast else "skipped: the unmutated crate must pass its verified build first"
    sc = step("contracts")
    report["steps"].append(sc)
    run_contracts(sc, crate_dirs, root, strict_lint)
    report["proof"] = proof_status(report, crate_dirs, root)
    report["diagnostics"] = [dict(d, step=d.get("step") or s["name"], phase=s["name"]) for s in report["steps"] for d in s["diagnostics"]]
    for d in report["diagnostics"]:
        d["file"] = rel(d.get("file"), root)
    con = next((s for s in report["steps"] if s["name"] == "contracts"), {})
    report["changed_contracts"] = [dict(c, dir=p["dir"]) for p in con.get("crates", []) if "lock" in p for c in p["lock"]["changed"]]
    report["lint"] = {"warn": sum(1 for p in con.get("crates", []) for f in p.get("lint", []) if f["level"] == "warn"),
                      "info": sum(1 for p in con.get("crates", []) for f in p.get("lint", []) if f["level"] == "info")}
    report["next_actions"] = next_actions(report)
    failed = [s["name"] for s in report["steps"] if s["status"] in ("failed", "error") or planted and s is sp and s["status"] == "skipped"]
    if planted and sp["status"] == "skipped":
        why = "; --only chooses no Bazel target of this folder" if only and sb["status"] == "passed" and sv["status"] == "skipped" and not fast else ""
        add_blocking(report["next_actions"], "step-fails", f"--planted was asked for, but no planted bug was built: {sp['summary']}{why}")
    skipped = "; ".join(f"{s['name']} skipped ({s['summary'] or 'not asked for'})" for s in report["steps"]
                        if s["status"] == "skipped" and s["name"] in ("verify", "selfcheck"))
    report["gate"] = {"passed": not failed and sb["status"] == "passed", "failed_steps": failed,
                      "proved_only_if_verify_ran": True,
                      "meaning": ("unproved build, self-checks and demos only (--fast): no contract was checked" if fast else
                                  "every step that ran passed" if not failed else "a step failed: see next_actions")
                      + (f"; {skipped}" if skipped and not fast else "")
                      + (f"; checks left out: {names}" if table.left_out else "")}
    if sb["status"] == "skipped":
        report["gate"]["passed"] = False
        report["gate"]["failed_steps"] = ["build"]
        report["next_actions"].insert(0, {"action": "nothing-to-build",
                                          "text": f"nothing to build: {sb['summary']}; add a crates.txt (tools/agent/new shows the layout)"})
    report["seconds"] = round(time.time() - started, 2)
    if before is not None and sp["status"] != "error":   # after an error the report says why nothing counts
        now = source_digests(root, out)
        changed = sorted(p for p in before.keys() | now.keys() if before.get(p) != now.get(p))
        if changed:
            raise SourceChanged("check: a source changed during this run, so its results count for nothing: " + ", ".join(map(ascii, changed[:5])))
    if write_status and sp["status"] != "error":
        write_status_json(report, directory, crate_dirs, root)
    return report


def write_whole(path, text):
    """TEXT goes to a new file beside PATH, which then takes its place: a reader, and a run that is stopped, find the old text or
    all of the new one. A link and what it leads to stay. What cannot be replaced, or would change its owner or group, is written in
    place. Not for --out: its caller may hold the file open, and would go on reading the old one."""
    def write(name, mode="w"):
        with open(name, mode, encoding="utf-8") as fh:
            fh.write(text)
    real, there = os.path.realpath(path), os.path.exists(path)
    folder = os.path.dirname(real)
    if there and not (os.path.isfile(path) and os.stat(path).st_uid == os.geteuid() and os.access(path, os.W_OK) and os.access(folder, os.W_OK)):
        return write(path)
    new = os.path.join(folder, f".agent-check.{os.urandom(8).hex()}")
    try:
        write(new, "x")   # not by mkstemp: a new file gets the rights that the umask gives
        if there:
            if os.stat(new).st_gid != os.stat(real).st_gid:
                return write(path)
            shutil.copymode(real, new)
        os.replace(new, real)
    except OSError as e:
        if e.errno != errno.EBUSY:   # a file that is a mount point of its own
            raise
        write(path)
    finally:
        with contextlib.suppress(FileNotFoundError):
            os.unlink(new)


def write_status_json(report, directory, crate_dirs, root):
    """Write DIR/status.json when the run reported a single proof entry for DIR."""
    path = os.path.join(directory, "status.json")
    checked = os.path.realpath(directory)
    matches = [p for p in report["proof"] if os.path.realpath(os.path.join(root, p["dir"])) == checked]
    if len(matches) != 1:
        print(f"check: --write-status skipped {path!r} (expected one proof entry for the checked folder, found {len(matches)})",
              file=sys.stderr)
        return
    main = matches[0]
    by = {s["name"]: s for s in report["steps"]}
    tested = {"selfcheck_binaries": len(by["selfcheck"].get("results", [])),
              "selfcheck_checks": sum(x["checks"] or 0 for x in by["selfcheck"].get("results", [])),
              "selfcheck_failed": sum(x["failed"] or 0 for x in by["selfcheck"].get("results", [])),
              "must_not_compile_refused": sum(1 for x in by["broken"].get("results", []) if x["status"] == "refused"),
              "must_not_compile_total": sum(1 for x in by["broken"].get("results", []) if x["status"] not in ("unchecked", "bad-header")),
              "must_not_compile_unchecked": sum(1 for x in by["broken"].get("results", []) if x["status"] in ("unchecked", "bad-header"))}
    if by["planted"].get("results"):
        tested["planted_refused"] = sum(1 for x in by["planted"]["results"] if x["status"] == "refused")
        tested["planted_total"] = len(by["planted"]["results"])
    open_ = list(main["open"])
    if main["verdict"] == "not_run":
        v = by["verify"]
        why = ("run tools/agent/check without --fast" if report["mode"] == "fast" else
               "verify.sh printed no row for this crate" if "command" in v else v["summary"])
        open_ = [f"(verified build not run in this report: {why})"]
    status = {"crate": main["crate"], "proved": main["proved"], "open": open_, "tested": tested,
              "axioms": main["axioms"], "unproved_modules": main["unproved_modules"],
              "verdict": main["verdict"], "commit": report["commit"], "generated_by": "tools/agent/check --write-status",
              "generated": report["started"]}
    if len(report["proof"]) > 1:
        status["other_crates"] = [{k: p[k] for k in ("crate", "verdict", "proved", "open", "axioms", "unproved_modules")}
                                  for p in report["proof"] if p is not main]
    write_whole(path, json.dumps(status, indent=2, ensure_ascii=False) + "\n")


def render_md(report) -> str:
    g = report["gate"]
    out = [f"# check `{report['target']}`: {'PASSED' if g['passed'] else 'FAILED'}", "",
           f"Commit {report['commit']}, {report['mode']} run, {report['seconds']} s. {g['meaning']}.", "",
           "| Step | Status | Seconds | Summary |", "|---|---|---|---|"]
    for s in report["steps"]:
        out.append(f"| {s['name']} | {s['status']} | {s['seconds']} | {s['summary'].replace('|', '/')} |")
    left_out = [x for s in report["steps"] for x in s.get("left_out", [])]
    if left_out:
        out += ["", "## Checks left out", ""] + [f"- {x['what']}: {x['why']}" for x in left_out]
    out += ["", "## Proof status", "", "| Crate | Verdict | Proved | Open | Axioms | Unproved modules |", "|---|---|---|---|---|---|"]
    for p in report["proof"]:
        verdict = p["verdict"] + (f" ({p['failed_step']})" if p["failed_step"] else "") + (f" by {' '.join(p['blocked_by'])}" if p["blocked_by"] else "")
        out.append(f"| `{p['crate']}` | {verdict} | {len(p['proved'])} of {len(p['contracted'])} | {'; '.join(p['open']) or '-'} | "
                   f"{', '.join(p['axioms']) or 'none'} | {', '.join(p['unproved_modules']) or 'none'} |")
    if report["diagnostics"]:
        out += ["", "## Diagnostics", ""]
        for d in report["diagnostics"][:40]:
            out.append(f"- [{d['phase']}/{d['kind']}] {diag.place(d)}: {d['message']}" + (f" -- {d['hint']}" if d.get("hint") else ""))
            for gl in d.get("goals", []) or []:
                line = f" line {gl['line']}" if gl["line"] else ""
                out.append(f"  - goal `{gl['name']}`{line}: {gl['statement'][:200]}")
    out += ["", "## Next actions", ""] + ([f"{i}. {a['text']}" for i, a in enumerate(report["next_actions"], 1)] or ["None."])
    return "\n".join(out) + "\n"


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="tools/agent/check", description=__doc__.split("\n")[0],
                                 formatter_class=argparse.RawDescriptionHelpFormatter, epilog=__doc__)
    ap.add_argument("dir", help="an app or crate folder")
    ap.add_argument("--fast", action="store_true", help="unproved build, self-checks and demos only")
    ap.add_argument("--only", action="append", default=[], help="a crate or binary name of DIR (repeatable)")
    fmt = ap.add_mutually_exclusive_group()
    fmt.add_argument("--json", action="store_true", help="JSON on stdout (the default)")
    fmt.add_argument("--md", action="store_true", help="Markdown on stdout")
    ap.add_argument("--out", help="also write the JSON report to this file")
    ap.add_argument("--planted", action="store_true", help="also build DIR/planted.json's bugs (each must be refused)")
    ap.add_argument("--strict-lint", action="store_true", help="a lint warning fails the gate")
    ap.add_argument("--write-status", action="store_true", help="write DIR/status.json from this run")
    ap.add_argument("--bazel-shutdown", action="store_true", help="stop this module's Bazel server afterwards")
    a = ap.parse_args(argv)
    if a.out and os.path.isfile(a.out):
        os.truncate(a.out, 0)   # no old report, however this run ends. A link and what it leads to stay
    if not os.path.isdir(a.dir):
        print(f"check: no folder {a.dir}", file=sys.stderr)
        return 2
    try:
        report = check(a.dir, fast=a.fast, only=a.only, planted=a.planted, strict_lint=a.strict_lint, write_status=a.write_status)
    except SourceChanged as e:
        print(e, file=sys.stderr)
        return 2
    if a.bazel_shutdown and not a.fast:
        mroot = vf.module_root(a.dir)
        if mroot:
            vf.shutdown(mroot)
    text = json.dumps(report, indent=2, ensure_ascii=False)
    if a.out:
        with open(a.out, "w", encoding="utf-8") as fh:
            fh.write(text + "\n")
    sys.stdout.write(render_md(report) if a.md else text + "\n")
    if any(s["name"] == "planted" and s["status"] == "error" for s in report["steps"]):
        return 2
    return 0 if report["gate"]["passed"] else 1
