#!/usr/bin/env python3
"""mutate: mutation testing of function bodies against their contracts.

For each chosen function it generates small mutants of the body (operator swaps, off-by-one
literals, `&&`/`||` swaps, a dropped guard, a dropped update, an early return), and for each
mutant runs the crate's verified build in a Bazel lane module (see
docs/building.md). A mutant the build ACCEPTS survived: either the
contract is too weak to tell it from the original, or the mutant is equivalent to it. Every
survivor needs a person to decide which.

The crate is copied into the lane module first and only the copy is mutated: the repository
is never edited. The original is restored after every mutant, and the copy is removed at the end.
The folder SUBDIR must not exist in the module yet, and TARGET must be a target of that copy.

    # list the mutants only (no build)
    python3 tools/contracts/mutate.py core --fn push_text_escaped --list
    # run them: MODULE is a Bazel module folder whose BUILD path for the copy is SUBDIR
    python3 tools/contracts/mutate.py core --module $CASCABEL_SCRATCH/lanes/X/module \\
        --subdir core --target //core:cascabel_core --fn push_text_escaped --fn split_lines \\
        --report out.md --log out.jsonl

Outcomes: `killed` (Bazel ended with 1 and names an open goal in TARGET's own contracts or theorem
step), `invalid` (refused in any other way: it did not compile, the crate's existing proofs/ no
longer fit the body, or a tactic stopped; it says nothing definite about the contract), `survived`
(exit 0, and Bazel names TARGET as built), `timeout`. Kill rate = killed / (killed + survived).

The script ends with 2, and writes no report, if TARGET does not prove the mutated files, if a build
names only failures of other targets, if a source changes during the run, or if the restored copy
does not build at the end. What it cannot see is listed in tools/evidence/planted.py.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import time

_HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[0:0] = [_HERE, os.path.join(_HERE, "..", "evidence"), os.path.join(_HERE, "..", "agent")]

import planted  # noqa: E402
import rattle_text as rt  # noqa: E402
from agentkit import diag  # noqa: E402

BAZEL = "bazel"
KEPT = 4000   # characters of a build's output that the log keeps for each mutant

SWAPS = [(" < ", " <= "), (" <= ", " < "), (" > ", " >= "), (" >= ", " > "), (" == ", " != "),
         (" != ", " == "), (" && ", " || "), (" || ", " && "), (" + ", " - "), (" - ", " + ")]


class Mutant:
    def __init__(self, fn, op, start, end, repl, orig, line):
        self.fn, self.op, self.start, self.end, self.repl, self.orig, self.line = fn, op, start, end, repl, orig, line
        self.outcome, self.detail, self.seconds, self.kinds = None, "", 0.0, []

    def describe(self):
        return f"{self.op} at line {self.line}: `{rt.norm(self.orig)}` → `{rt.norm(self.repl)}`"

    def apply(self, text):
        return text[:self.start] + self.repl + text[self.end:]


def _default_return(ret: str) -> list:
    r = rt.norm(ret)
    if r == "":
        return ["return;"]
    if r == "bool":
        return ["return true;", "return false;"]
    if r.startswith("Option<"):
        return ["return None;"]
    if r.startswith("Vec<"):
        return ["return Vec::new();"]
    if re.fullmatch(r"u8|u16|u32|u64|usize|i64|i32", r):
        return ["return 0;"]
    return []


def mutants_for(item: rt.Item, text: str, masked: str) -> list:
    bs, be = item.body
    out = []
    ln = lambda p: rt.line_of(text, p)  # noqa: E731
    body_m = masked[bs:be]
    # 1. operator swaps (binary operators written with spaces, as rustfmt does)
    for a, b in SWAPS:
        for mm in re.finditer(re.escape(a), body_m):
            p = bs + mm.start()
            if a.strip() in ("<", ">") and re.match(r"\s*[A-Z&\[(]", masked[p + len(a):p + len(a) + 2]) and \
                    re.search(r"[A-Z]\w*$", masked[:p]):
                continue  # a generic, not a comparison
            out.append(Mutant(item.qualname, f"swap `{a.strip()}`→`{b.strip()}`", p, p + len(a), b, a, ln(p)))
    # 2. off-by-one on integer literals in comparisons, arithmetic and pushes
    for mm in re.finditer(r"(?<![\w.])(\d+)(?![\w.])", body_m):
        p = bs + mm.start()
        before = masked[max(bs, p - 4):p]
        if not re.search(r"(==|!=|<=|>=|<|>|\+|-|\(|\[|=)\s*$", before):
            continue
        n = int(mm.group(1))
        out.append(Mutant(item.qualname, "literal +1", p, p + len(mm.group(1)), str(n + 1), mm.group(1), ln(p)))
        if n > 0:
            out.append(Mutant(item.qualname, "literal -1", p, p + len(mm.group(1)), str(n - 1), mm.group(1), ln(p)))
    # 3. negation dropped
    for mm in re.finditer(r"\bif\s+!(?!=)", body_m):
        p = bs + mm.start()
        out.append(Mutant(item.qualname, "drop `!`", p, p + mm.end() - mm.start(), "if ", masked[p:p + mm.end() - mm.start()], ln(p)))
    # 4. guards: an `if` whose block returns early, with its condition made false
    for mm in re.finditer(r"\bif\s+", body_m):
        p = bs + mm.end()
        q = p
        while q < be and masked[q] != "{":
            if masked[q] in "([":
                q = rt.match_close(masked, q)
                continue
            q += 1
        if q >= be:
            continue
        close = rt.match_close(masked, q)
        if re.search(r"\breturn\b", masked[q:close]):
            out.append(Mutant(item.qualname, "drop guard (condition false)", p, q, "false ", text[p:q], ln(p)))
    # 5. drop an update: a statement that pushes or assigns
    for mm in re.finditer(r"(?m)^[ \t]*((?:\w+\.)*(?:push|push_all|insert)\s*\(|\w+(?:\.\w+)*\s*(?:\+=|-=)\s*)[^;{}]*;[ \t]*\n", body_m):
        p = bs + mm.start()
        e = bs + mm.end()
        out.append(Mutant(item.qualname, "drop statement", p, e, "", text[p:e], ln(p)))
    # 6. true <-> false
    for mm in re.finditer(r"\b(true|false)\b", body_m):
        p = bs + mm.start()
        repl = "false" if mm.group(1) == "true" else "true"
        out.append(Mutant(item.qualname, f"`{mm.group(1)}`→`{repl}`", p, p + len(mm.group(1)), repl, mm.group(1), ln(p)))
    # 7. early return at the top of the body
    ret = item.signature.split("->", 1)[1] if "->" in item.signature else ""
    ret = re.split(r"\b(requires|ensures)\b", ret)[0]
    for r in _default_return(ret):
        p = bs + 1
        out.append(Mutant(item.qualname, f"early `{r}`", p, p, f"\n    {r}", "", ln(p)))
    # de-duplicate identical edits
    seen, uniq = set(), []
    for m in out:
        k = (m.start, m.end, m.repl)
        if k not in seen:
            seen.add(k)
            uniq.append(m)
    uniq.sort(key=lambda m: (m.start, m.op))
    return uniq


def sample(ms: list, n: int) -> list:
    if n <= 0 or len(ms) <= n:
        return ms
    step = len(ms) / n
    return [ms[int(i * step)] for i in range(n)]


def checkout_of(crate) -> str:
    """The checkout that CRATE is in: the nearest folder with a MODULE.bazel, else the checkout of this tool."""
    at = os.path.realpath(crate)
    while not os.path.exists(os.path.join(at, "MODULE.bazel")):
        if os.path.dirname(at) == at:
            return planted.sources.ROOT
        at = os.path.dirname(at)
    return at


def sources_of(crate) -> dict:
    """The digests of every source file of the crate: its specs, proofs and build file too, not only the mutated files."""
    return planted.sources.digests(["."], os.path.realpath(crate))


def build(module, target, timeout, root) -> tuple:
    """(exit status or "timeout", output, seconds). See planted.build for what ends the script with 2."""
    t = time.time()
    try:
        code, out = planted.build(BAZEL, module, target, timeout=timeout, root=root)
    except subprocess.TimeoutExpired:
        return "timeout", "", time.time() - t
    return code, out, time.time() - t


def require_inputs(module, target, paths, timeout):
    """Ends the script with 2 unless TARGET has a theorem of its own that reads every file in PATHS (those that will
    be mutated). Only its own actions count: the proof of a dependency is not a proof of TARGET."""
    def has_theorem(query):
        try:
            r = subprocess.run([BAZEL, "aquery", "--output=jsonproto", query], cwd=module, capture_output=True, text=True,
                               errors="replace", timeout=timeout)
            if r.returncode != 0:
                planted.stop(f"cannot read the actions of {target}: Bazel ended with {r.returncode}\n{r.stderr[-2000:]}")
            graph = json.loads(r.stdout)   # {} if there is no such action
            labels = {x["id"]: x["label"] for x in graph.get("targets", [])}
            return any(x["mnemonic"] == "RattleTheorem" and labels[x["targetId"]] == target for x in graph.get("actions", []))
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError, AttributeError) as e:
            planted.stop(f"cannot read the actions of {target}: {type(e).__name__}: {e}")
    theorem = f'mnemonic("RattleTheorem", {target})'
    if not has_theorem(theorem):
        planted.stop(f"{target} has no theorem of its own, so its build shows nothing about a contract")
    for path in paths:
        if not has_theorem(f'inputs("^{re.escape(path)}$", {theorem})'):
            planted.stop(f"the theorem of {target} does not read {path}")


def goal_kind(name: str) -> str:
    """What a failed goal says about the mutant (goal names as PROVING.md §5 describes them)."""
    if re.search(r"overflow|underflow|bounds|index|div|shift|cast|panic|unreachable", name):
        return "safety"
    if re.search(r"smaller|measure|decreas|terminat", name):
        return "totality"
    if re.search(r"^returns|clause|requires|ensures", name):
        return "contract"
    if re.search(r"^loop-|invariant|-init$|-preserved|given", name):
        return "proof"
    return "other"


def classify(code, out, target) -> tuple:
    """(outcome, detail, kinds, goal names, steps, text). Outcome: killed / invalid / survived / timeout. Only an open
    goal in TARGET's own contracts or theorem step, with exit 1, is a kill; STEPS and TEXT are the steps that it is from
    and what the build printed for them. Ends the script with 2 if the build names only failures of other targets."""
    if code == "timeout":
        return "timeout", "", [], [], [], ""
    if code == 0:
        return "survived", "", [], [], [], ""
    # Each ERROR line of Bazel begins the output of another action.
    blocks = re.split(r"(?m)^(?=ERROR:)", re.sub(r"\x1b\[[0-9;]*m", "", out))
    errors = [(d, text) for text in blocks for d in diag.parse_rattle(text) if d["severity"] == "error" and d["target"]]
    ours = [(d, text) for d, text in errors if d["target"] == target]
    if errors and not ours:
        planted.stop(f"the build names a failure of {errors[0][0]['target']} and none of {target}, so it says nothing about the mutant")
    counted = [(d, text) for d, text in ours if d["step"] in ("contracts", "theorem") and d.get("goals")]
    if code == 1 and counted:
        goals = [g for d, _ in counted for g in d["goals"]]
        names = [g["name"] for g in goals]
        line = f", line {goals[0]['line']}" if goals[0]["line"] else ""   # a derived function has none
        first = f"goal {names[0]}{line} : {goals[0]['statement']}"
        return ("killed", first[:300], sorted({goal_kind(n) for n in names}), names, sorted({d["step"] for d, _ in counted}),
                "".join(dict.fromkeys(text for _, text in counted)))
    if ours:
        return ("invalid", ("error: " + ours[0][0]["message"])[:300], [], [], sorted({d["step"] for d, _ in ours}),
                "".join(dict.fromkeys(text for _, text in ours)))
    return "invalid", (out.strip().splitlines() or [""])[-1][:300], [], [], [], out


def kept(text, module) -> str:
    """TEXT for the log: without the path of the module, and not longer than KEPT."""
    text = text.replace(os.path.realpath(module) + "/", "")
    return text if len(text) <= KEPT else text[:KEPT] + f"\n[cut here: {len(text) - KEPT} more characters]"


def read_log(path, crate) -> tuple:
    """(what the first line says of the run, the results). Ends the script with 2 unless PATH is the log of one complete
    run on CRATE as it is now."""
    try:
        with open(path, encoding="utf-8") as fh:
            lines = [json.loads(ln) for ln in fh]
        if len(lines) < 3 or "run" not in lines[0] or "end" not in lines[-1]:
            planted.stop(f"{path} is not the log of one complete run that names its crate and target")
        run, rows = lines[0]["run"], lines[1:-1]
        if os.path.normpath(run["crate"]) != os.path.normpath(crate):
            planted.stop(f"{path} is of a run on {run['crate']}, not on {crate}")
        if lines[-1]["end"] != {"mutants": len(rows), "restored": 0} or any(d.get("target") != run["target"] for d in rows):
            planted.stop(f"{path} is not the log of one complete run: its last line is {lines[-1]}, after {len(rows)} mutants")
        now = sources_of(crate)
        changed = sorted(p for p in run["sources"].keys() | now.keys() if run["sources"].get(p) != now.get(p))
        if changed:
            planted.stop(f"{path} is of a run on other sources than {crate} has now: {', '.join(changed[:5])}")
        results = []
        for d in rows:
            m = Mutant(d["fn"], d["op"], 0, 0, d["repl"], d["orig"], d["line"])
            m.outcome, m.detail, m.seconds = d["outcome"], d["detail"], d["seconds"]
            m.kinds = sorted({goal_kind(n) for n in d["goals"]})
            results.append(m)
        run["baseline_seconds"], run["command"]   # the report needs them
        return run, results
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as e:
        planted.stop(f"cannot read {path} as the log of a run: {type(e).__name__}: {e}")


def report(crate_dir, results, run) -> str:
    killed = [m for m in results if m.outcome == "killed"]
    surv = [m for m in results if m.outcome == "survived"]
    inval = [m for m in results if m.outcome == "invalid"]
    to = [m for m in results if m.outcome == "timeout"]
    rate = (len(killed) / (len(killed) + len(surv))) if (killed or surv) else 0.0
    proof_only = [m for m in killed if m.kinds and set(m.kinds) <= {"proof", "other"}]
    strict = len(killed) - len(proof_only)
    srate = (strict / (len(killed) + len(surv))) if (killed or surv) else 0.0
    out = [f"# Mutation run: `{crate_dir}`", "",
           "Generated by `tools/contracts/mutate.py`. Each mutant was built with the crate's verified build; "
           "a survivor is a mutant that build accepted. Survivors are either equivalent to the original or "
           "show a contract too weak to tell them apart: each needs a person's judgment. A mutant refused "
           "without an open goal in the target's own proof (it did not compile, the existing proofs/ no longer fit, or a "
           "tactic stopped) says nothing definite about the contract.", "",
           f"Command: `{run['command']}`", "",
           f"Target: `{run['target']}`. The crate has {len(run['sources'])} source files; the SHA-256 of the sorted list of their "
           f"digests is `{hashlib.sha256(json.dumps(run['sources'], sort_keys=True).encode()).hexdigest()}`. Its dependencies and "
           "the compiler are not in that list.", "",
           f"Baseline (unmutated) build: exit 0 in {run['baseline_seconds']:.1f} s. The restored copy after the last mutant: exit 0.", "",
           "A kill is *by the contract* when a failed goal is a `returns`/clause/`requires` goal, *by safety* when "
           "it is an overflow or bounds goal, *by totality* when it is a termination measure (`#[total]`), and *by the proof only* when every failed goal is a loop invariant "
           "or other proof step written for the original body. Such a mutant may break the contract (the "
           "invariant is where the break first shows) or may meet it with a different proof; this build "
           "cannot tell. The strict rate leaves those out, so the true rate lies between the two.", "",
           "| Mutants | Killed | of which by the proof only | Survived | Refused without a goal | Timeout | Kill rate | Strict kill rate |",
           "|---|---|---|---|---|---|---|---|",
           f"| {len(results)} | {len(killed)} | {len(proof_only)} | {len(surv)} | {len(inval)} | {len(to)} | {rate:.0%} | {srate:.0%} |", ""]
    fns = []
    for m in results:
        if m.fn not in fns:
            fns.append(m.fn)
    out += ["| Function | Mutants | Killed | Survived | Refused without a goal |", "|---|---|---|---|---|"]
    for f in fns:
        ms = [m for m in results if m.fn == f]
        out.append(f"| `{f}` | {len(ms)} | {sum(m.outcome == 'killed' for m in ms)} | "
                   f"{sum(m.outcome == 'survived' for m in ms)} | {sum(m.outcome == 'invalid' for m in ms)} |")
    out.append("")
    if surv:
        out += ["## Survivors", ""]
        out += [f"- `{m.fn}`: {m.describe()}" for m in surv]
        out.append("")
    if proof_only:
        out += ["## Killed only by the proof", "", "Every failed goal was a step of the original proof (a loop "
                "invariant, say). Worth a second look: with a new proof these might survive.", ""]
        out += [f"- `{m.fn}`: {m.describe()}: {m.detail[:140]}" for m in proof_only]
        out.append("")
    out += ["## Every mutant", "", "| Function | Mutant | Outcome | Failed goal kinds | Seconds | First goal or error |",
            "|---|---|---|---|---|---|"]
    for m in results:
        d = m.detail.replace("|", "\\|").replace("`", "'")
        out.append(f"| `{m.fn}` | {m.describe().replace('|', chr(92) + '|')} | {m.outcome} | {', '.join(m.kinds)} | "
                   f"{m.seconds:.1f} | {d[:160]} |")
    return "\n".join(out) + "\n"


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("crate", help="crate directory in the repository (read only)")
    ap.add_argument("--fn", action="append", default=[], help="function (name or Owner::name); repeatable")
    ap.add_argument("--list", action="store_true", help="only list the mutants")
    ap.add_argument("--module", help="Bazel module folder (lane) to build in")
    ap.add_argument("--subdir", help="folder of the crate copy inside the module, e.g. core")
    ap.add_argument("--target", help="Bazel target, e.g. //core:cascabel_core")
    ap.add_argument("--max", type=int, default=0, help="at most this many mutants per function (evenly sampled)")
    ap.add_argument("--timeout", type=int, default=900)
    ap.add_argument("--report", help="write the Markdown report here")
    ap.add_argument("--log", help="write the run here as JSON lines; the file must not exist yet")
    ap.add_argument("--from-log", help="only render the report again from the log of a complete run on the same sources")
    a = ap.parse_args(argv)
    if a.from_log:
        run, results = read_log(a.from_log, a.crate)
        return write_report(a, results, run)
    if not a.fn:
        ap.error("name at least one --fn")
    root = checkout_of(a.crate)
    planted.watch(root)      # it can be another checkout than that of this tool
    planted.watch(a.crate)   # it can be in a folder of the checkout that is not looked at
    before = sources_of(a.crate)
    crate = rt.CrateReader(a.crate).read()
    chosen = []
    for want in a.fn:
        hits = [it for it in crate.all_items() if it.kind == "fn" and it.body and
                (it.qualname == want or it.name == want or it.qualname.endswith("::" + want))]
        if len(hits) != 1:
            print(f"--fn {want}: {len(hits)} matches ({', '.join(h.qualname for h in hits)})", file=sys.stderr)
            return 2
        chosen.append(hits[0])
    per_file = {}
    for it in chosen:
        lx = crate.files[it.file]
        ms = sample(mutants_for(it, lx.text, lx.masked), a.max)
        per_file.setdefault(it.file, []).extend(ms)
    if a.list:
        for f, ms in per_file.items():
            for m in ms:
                print(f"{crate.rel(f)}: {m.fn}: {m.describe()}")
        print(f"{sum(len(v) for v in per_file.values())} mutants")
        return 0
    if not (a.module and a.subdir and a.target):
        ap.error("--module, --subdir and --target are needed to run the builds")
    subdir = os.path.normpath(a.subdir)
    if not re.fullmatch(r"//[\w./-]+:[\w./-]+", a.target) or a.target[2:].split(":")[0] != subdir:
        ap.error(f"--target must be //{subdir}:NAME, a target of the copy in --subdir")
    copy = os.path.join(a.module, subdir)
    if os.path.realpath(copy) != os.path.join(os.path.realpath(a.module), subdir):
        ap.error(f"{copy} is a symlink or behind one; mutate needs a copy it may edit")
    if a.log and os.path.lexists(a.log):
        ap.error(f"{a.log} exists; a log holds one run")
    if not any(per_file.values()):
        planted.stop("there is no mutant of these functions")
    run = {"crate": a.crate, "target": a.target, "sources": before,
           "command": "python3 tools/contracts/mutate.py " + " ".join(sys.argv[1:] if argv is None else argv)}
    os.makedirs(os.path.dirname(copy), exist_ok=True)
    own = planted.OwnCopy(copy)   # stops if there is anything at that path; removes the copy at the end of the script
    return measure(a, run, own, crate, per_file, root)


def measure(a, run, own, crate, per_file, root) -> int:
    """Builds the unchanged copy, every mutant and the unchanged copy again, and writes the log and the report."""
    own.fill(a.crate)
    require_inputs(a.module, a.target, [os.path.normpath(a.subdir) + "/" + crate.rel(f) for f, ms in per_file.items() if ms], a.timeout)
    code, out, base_s = build(a.module, a.target, a.timeout, root)
    if code != 0:
        print(f"baseline build failed (exit {code}); nothing to measure\n{out[-2000:]}", file=sys.stderr)
        return 2
    print(f"baseline: exit 0 in {base_s:.1f} s", flush=True)
    run["baseline_seconds"] = round(base_s, 1)
    results = []
    try:
        logf = open(a.log, "x", encoding="utf-8") if a.log else None
    except OSError as e:
        planted.stop(f"cannot make the log {a.log}: {e.strerror}. A log holds one run")

    def log(entry):
        if logf:
            logf.write(json.dumps(entry) + "\n")
            logf.flush()
    try:
        log({"run": run})
        for f, ms in per_file.items():
            original = crate.files[f].text
            for m in ms:
                own.write(crate.rel(f), m.apply(original))
                code, out, secs = build(a.module, a.target, a.timeout, root)
                own.write(crate.rel(f), original)
                m.outcome, m.detail, m.kinds, goals, steps, text = classify(code, out, a.target)
                m.seconds = round(secs, 1)
                results.append(m)
                print(f"{m.outcome:8} {','.join(m.kinds):16} {secs:6.1f}s {m.fn}: {m.describe()}", flush=True)
                log({"fn": m.fn, "op": m.op, "line": m.line, "orig": m.orig, "repl": m.repl, "outcome": m.outcome, "kinds": m.kinds,
                     "goals": goals, "detail": m.detail, "seconds": m.seconds, "target": a.target, "steps": steps,
                     "output": kept(text, a.module), "output_sha256": hashlib.sha256(out.encode()).hexdigest()})
        # the copy is back to the original; confirm the build still passes
        code, out, _ = build(a.module, a.target, a.timeout, root)
        print(f"restored copy builds: exit {code}")
        log({"end": {"mutants": len(results), "restored": code}})
    finally:
        if logf:
            logf.close()
    if code != 0:
        planted.stop(f"no report: the restored copy does not build, so the refusals can be of something else than the mutants\n{out[-2000:]}")
    return write_report(a, results, run)


def write_report(a, results, run) -> int:
    text = report(a.crate, results, run)
    if a.report:
        with open(a.report, "w", encoding="utf-8") as fh:
            fh.write(text)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
