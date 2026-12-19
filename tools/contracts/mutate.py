#!/usr/bin/env python3
"""mutate: mutation testing of function bodies against their contracts.

For each chosen function it generates small mutants of the body (operator swaps, off-by-one
literals, `&&`/`||` swaps, a dropped guard, a dropped update, an early return), and for each
mutant runs the crate's verified build in a Bazel lane module (see
docs/building.md). A mutant the build ACCEPTS survived: either the
contract is too weak to tell it from the original, or the mutant is equivalent to it. Every
survivor needs a person to decide which.

The crate is copied into the lane module first and only the copy is mutated: the repository
is never edited. The original is restored after every mutant.

    # list the mutants only (no build)
    python3 tools/contracts/mutate.py core --fn push_text_escaped --list
    # run them: MODULE is a Bazel module folder whose BUILD path for the copy is SUBDIR
    python3 tools/contracts/mutate.py core --module $CASCABEL_SCRATCH/lanes/X/module \\
        --subdir core --target //core:cascabel_core --fn push_text_escaped --fn split_lines \\
        --report out.md --log out.jsonl

Outcomes: `killed` (the build refused it with an open proof goal), `invalid` (refused with an
error and no open goal: it did not compile, the crate's existing proofs/ no longer fit the body,
or a tactic stopped; it says nothing definite about the contract), `survived` (exit 0),
`timeout`. Kill rate = killed / (killed + survived).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rattle_text as rt  # noqa: E402

BAZEL = "bazel"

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


def build(module, target, timeout) -> tuple:
    t = time.time()
    try:
        r = subprocess.run([BAZEL, "build", target], cwd=module, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return "timeout", "", time.time() - t
    out = (r.stdout or "") + (r.stderr or "")
    return r.returncode, out, time.time() - t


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


def classify(code, out) -> tuple:
    """(outcome, detail, kinds, goal names). Outcome: killed / invalid / survived / timeout."""
    if code == "timeout":
        return "timeout", "", [], []
    if code == 0:
        return "survived", "", [], []
    goals = [ln.strip() for ln in out.splitlines() if re.match(r"\s*goal\s", ln)]
    if goals or "doesn't prove" in out or "has goals" in out:
        names = [g.split()[1].rstrip(",") for g in goals if len(g.split()) > 1]
        kinds = sorted({goal_kind(n) for n in names})
        first = goals[0] if goals else next((ln for ln in out.splitlines() if "goal" in ln), "")
        return "killed", first[:300], kinds, names
    errs = [ln.strip() for ln in out.splitlines() if re.match(r"\s*error", ln)]
    return "invalid", (errs[0] if errs else out.strip().splitlines()[-1] if out.strip() else "")[:300], [], []


def report(crate_dir, results, baseline_s, cmd) -> str:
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
           "with an error but no open goal (it did not compile, the existing proofs/ no longer fit, or a "
           "tactic stopped) says nothing definite about the contract.", "",
           f"Command: `{cmd}`", "",
           f"Baseline (unmutated) build: exit 0 in {baseline_s:.1f} s.", "",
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
    ap.add_argument("--log", help="append one JSON line per mutant here")
    ap.add_argument("--from-log", help="only render the report from a JSON-lines log of an earlier run")
    ap.add_argument("--baseline-seconds", type=float, default=0.0, help="with --from-log: the baseline time")
    a = ap.parse_args(argv)
    if a.from_log:
        results = []
        with open(a.from_log, encoding="utf-8") as fh:
            for ln in fh:
                d = json.loads(ln)
                m = Mutant(d["fn"], d["op"], 0, 0, d["repl"], d["orig"], d["line"])
                m.outcome, m.detail, m.seconds, m.kinds = d["outcome"], d["detail"], d["seconds"], d.get("kinds", [])
                if "goals" in d:
                    m.kinds = sorted({goal_kind(n) for n in d["goals"]})
                elif m.kinds == ["proof"] and re.match(r"goal \S*(smaller|measure)", m.detail):
                    m.kinds = ["totality"]  # logs written before the totality kind: the first goal says so
                results.append(m)
        cmd = "python3 tools/contracts/mutate.py " + " ".join(f"--fn {f}" for f in dict.fromkeys(m.fn for m in results))
        text = report(a.crate, results, a.baseline_seconds, cmd + " ...")
        if a.report:
            with open(a.report, "w", encoding="utf-8") as fh:
                fh.write(text)
        else:
            sys.stdout.write(text)
        return 0
    if not a.fn:
        ap.error("name at least one --fn")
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
    copy = os.path.join(a.module, a.subdir)
    if os.path.islink(copy):
        ap.error(f"{copy} is a symlink; mutate needs a copy it may edit")
    if os.path.exists(copy):
        shutil.rmtree(copy)
    shutil.copytree(a.crate, copy, symlinks=False)
    code, out, base_s = build(a.module, a.target, a.timeout)
    if code != 0:
        print(f"baseline build failed (exit {code}); nothing to measure\n{out[-2000:]}", file=sys.stderr)
        return 2
    print(f"baseline: exit 0 in {base_s:.1f} s", flush=True)
    results = []
    logf = open(a.log, "a", encoding="utf-8") if a.log else None
    try:
        for f, ms in per_file.items():
            target_file = os.path.join(copy, crate.rel(f))
            original = crate.files[f].text
            for m in ms:
                with open(target_file, "w", encoding="utf-8") as fh:
                    fh.write(m.apply(original))
                try:
                    code, out, secs = build(a.module, a.target, a.timeout)
                finally:
                    with open(target_file, "w", encoding="utf-8") as fh:
                        fh.write(original)
                m.outcome, m.detail, m.kinds, goals = classify(code, out)
                m.seconds = secs
                results.append(m)
                print(f"{m.outcome:8} {','.join(m.kinds):16} {secs:6.1f}s {m.fn}: {m.describe()}", flush=True)
                if logf:
                    logf.write(json.dumps({"fn": m.fn, "op": m.op, "line": m.line, "orig": m.orig, "repl": m.repl,
                                           "outcome": m.outcome, "kinds": m.kinds, "goals": goals, "detail": m.detail, "seconds": round(secs, 1)}) + "\n")
                    logf.flush()
    finally:
        if logf:
            logf.close()
    # the copy is back to the original; confirm the build still passes
    code, _, _ = build(a.module, a.target, a.timeout)
    print(f"restored copy builds: exit {code}")
    cmd = "python3 tools/contracts/mutate.py " + " ".join(sys.argv[1:] if argv is None else argv)
    text = report(a.crate, results, base_s, cmd)
    if a.report:
        with open(a.report, "w", encoding="utf-8") as fh:
            fh.write(text)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
