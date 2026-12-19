#!/usr/bin/env python3
"""Writes money/status.json from the results that check-with-rattle.sh just produced.

    python3 -I status.py MONEY_DIR OUT VERDICT CHECKS BROKEN_REFUSED AXIOMS UNPROVED

`proved` lists every function of src/*.rt (the crate root and its modules) that carries an `ensures` clause, and every
theorem of specs/Facts.antt and specs/RoundTrip.antt, but only when the verified build
(VERDICT) said `proved`; otherwise they are all `open`. `open` also lists the public
functions with no functional contract (the verified build covers their safety, bounds,
overflow and termination only). Counts come from OUT/sweep.json and OUT/mutants.json.
"""
import json, os, re, sys

money, out, verdict, checks, refused, axioms, unproved = sys.argv[1:8]


def functions(path):
    """(name, public, has_ensures) for each fn, with impl blocks as `Type::fn`."""
    lines = open(path).read().split("\n")
    result, owner = [], None
    for i, line in enumerate(lines):
        m = re.match(r"^impl(?:<[^>]*>)? (?:\w+ for )?(\w+)", line)
        if m:
            owner = m.group(1)
        elif re.match(r"^\S", line) and not line.startswith("}") and not line.startswith("//") and not line.startswith("#"):
            if not line.startswith("impl"):
                owner = None
        m = re.match(r"^\s*(pub )?fn (\w+)", line)
        if not m:
            continue
        j, ensures = i, False
        while j < len(lines) and not lines[j].rstrip().endswith("{") and not lines[j].strip() == "{":
            ensures = ensures or "ensures" in lines[j]
            j += 1
        ensures = ensures or "ensures" in lines[j]
        indented = line.startswith(" ")
        name = (owner + "::" if indented and owner else "") + m.group(2)
        result.append((name, bool(m.group(1)), ensures))
    return result


def theorems(path):
    return [m.group(1) for m in re.finditer(r"^pub ([\w-]+) :", open(path).read(), re.M)]


SRC_FILES = ["lib.rt", "decimal.rt", "text.rt", "currency.rt", "allocate.rt", "amount.rt", "tax.rt"]
fns = [f for name in SRC_FILES for f in functions(os.path.join(money, "src", name))]
specs = ["specs/Facts.antt: " + t for t in theorems(os.path.join(money, "specs", "Facts.antt"))]
specs += ["specs/RoundTrip.antt: " + t for t in theorems(os.path.join(money, "specs", "RoundTrip.antt"))]
contracted = [n for n, _, e in fns if e]
uncontracted = [n + ": no functional contract; safety, bounds, overflow and termination only" for n, p, e in fns if p and not e]

if verdict == "proved":
    proved, open_ = contracted + specs, uncontracted
else:
    proved, open_ = [], ["verified build: " + verdict] + contracted + specs + uncontracted

tested = {"self_check_checks": int(checks or 0), "must_not_compile_refused": int(refused)}
sweep = os.path.join(out, "sweep.json")
if os.path.exists(sweep):
    s = json.load(open(sweep))
    tested["python_decimal_sweep_cases"] = s["cases"]
    tested["python_decimal_sweep_mismatches"] = s["mismatches"]
mutants = os.path.join(out, "mutants.json")
if verdict == "proved" and os.path.exists(mutants):
    ms = json.load(open(mutants))
    tested["planted_bugs"] = len(ms)
    tested["planted_bugs_refused_by_verified_build"] = sum(1 for m in ms if m["refused"])

print(json.dumps({
    "crate": "cascabel_money",
    "verified_build": verdict,
    "proved": proved,
    "open": open_,
    "tested": tested,
    "axioms": [a for a in axioms.split(",") if a],
    "unproved_modules": [u for u in unproved.split(",") if u],
    "trusted": ["the Rattle compiler and checker, and AnTT",
                "cascabel_money_decl (Rust dialect: describe, db and form seams): tested only"],
}, indent=1))
