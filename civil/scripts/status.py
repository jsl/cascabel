#!/usr/bin/env python3
"""Writes civil/status.json from real results (run by civil/check-with-rattle.sh).

    status.py OUT_DIR

Reads, all from OUT_DIR:
  proof.log    output of `tools/evidence/proved-build.sh` for //civil:cascabel_civil and
               //civil/tz:cascabel_civil_tz (read only when PROOF=1, with paired proof.log.sources)
  mutate.log   output of scripts/mutate.py (its last line counts the mutants; read only when PROOF=1)
  check.log    output of civil_check (its last line counts the checks)
  broken.count how many civil/broken demos the compiler refused
Contracts are listed from the sources: every `requires`/`ensures` clause of a function in a
proved crate. They count as proved only when PROOF=1 and proof.log is a finished proved-build.sh
log for both targets; otherwise they are open.
"""
import hashlib, json, os, re, sys
out = sys.argv[1]
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def read(name):
    try:
        return open(os.path.join(out, name)).read()
    except OSError:
        return ""


def contracts(crate_dir):
    """(module::[Type::]fn, clause) for every contract clause, or `total` for a #[total] fn without one."""
    found = []
    src = os.path.join(here, crate_dir, "src")
    for f in sorted(os.listdir(src)):
        if not f.endswith(".rt"):
            continue
        mod = f[:-3]
        lines = open(os.path.join(src, f)).read().split("\n")
        impl = None
        i = 0
        while i < len(lines):
            line = lines[i]
            m = re.match(r"^impl\b.*?(\w+)\s*\{\s*$", line)
            if m:
                impl = m.group(1)
            if line.startswith("}"):
                impl = None
            m = re.match(r"^(\s*)(?:pub(?:\(crate\))? )?fn (\w+)", line)
            if m:
                name = m.group(2)
                qual = "%s::%s%s" % (mod, (impl + "::") if m.group(1) and impl else "", name)
                total = "#[total]" in lines[i - 1] or "#[total]" in lines[i - 2]
                sig = [line]
                j = i
                while not (sig[-1].rstrip().endswith("{") and not re.search(r"(requires|ensures)(\s+\w+)?\s*\{\s*$", sig[-1])) and j + 1 < len(lines):
                    j += 1
                    sig.append(lines[j])
                text = "\n".join(sig)
                clauses = re.findall(r"\b(requires|ensures)(\s+\w+)?\s*\{", text)
                for kind, label in clauses:
                    found.append((qual, kind + (label or "")))
                if total:
                    found.append((qual, "total (no panic, no overflow, terminates)"))
                i = j
            i += 1
    return found


fresh = os.environ.get("PROOF") == "1"   # logs of an earlier run say nothing about these sources
proof_path = os.path.join(out, "proof.log")
sources_path = proof_path + ".sources"
raw_proof = open(proof_path, "rb").read() if fresh and os.path.isfile(proof_path) else b""
proof = raw_proof.decode("utf-8", errors="replace")
paired_ok = False
if fresh and raw_proof and os.path.isfile(sources_path):
    s_lines = open(sources_path, encoding="utf-8", errors="replace").read().splitlines()
    log_digests = [ln[4:] for ln in s_lines if ln.startswith("log ")]
    paired_ok = len(log_digests) == 1 and hashlib.sha256(raw_proof).hexdigest() == log_digests[0]
proved_ok = (fresh
             and proof.endswith("\nproved-build.sh: bazel build exited 0\n")
             and paired_ok
             and "Target //civil:cascabel_civil up-to-date" in proof
             and "Target //civil/tz:cascabel_civil_tz up-to-date" in proof
             and "Build completed successfully" in proof)
items = ["%s %s" % c for c in contracts("") + [(("tz::" + a), b) for a, b in contracts("tz")]]
specs_ok = "0 not" in read("specs.log")
lemmas = ["specs/CivilFacts.antt: Hinnant day-number lemmas (leap_split, jan1, years_closed, months_hinnant, march1, days_of_injective, jan1_closed, week_one_closed, ...)"]
mm = re.search(r"mutants: (\d+) refused, (\d+) accepted", read("mutate.log") if fresh else "")
cm = re.search(r"civil_check: (\d+) passed, (\d+) failed \((\d+) reference lines\)", read("check.log"))
planted_bugs = {"refused": int(mm.group(1)), "accepted": int(mm.group(2))} if mm else "none run"
status = {
    "crate": "cascabel_civil",
    "crates": ["cascabel_civil", "cascabel_civil_tz", "cascabel_civil_shell"],
    "verified_build": "proved" if proved_ok else "not run or failed",
    "proved": (items + lemmas) if proved_ok else [],
    "open": ([] if proved_ok else items) + [
        "parsers are proved complete (every canonical text parses to its value) but not sound (accepting only what the grammar allows): tested",
        "Zone::from_local finds every instant that reads as the local time: tested against zoneinfo, each candidate verified at run time",
        "Zone::period_at agrees with tzdata after the table (the POSIX rule evaluation): tested against zoneinfo",
        "cascabel_civil_shell (Rust dialect): tested only",
    ],
    "tested": {
        "self_check_passed": int(cm.group(1)) if cm else 0,
        "self_check_failed": int(cm.group(2)) if cm else -1,
        "python_reference_lines": int(cm.group(3)) if cm else 0,
        "broken_refused": int(read("broken.count").strip() or 0),
        "planted_bugs": planted_bugs,
        "specs_standalone": "admitted" if specs_ok else "not run",
    },
    "axioms": [],
    "unproved_modules": [],
    "trusted": [
        "the Rattle compiler and checker, and AnTT",
        "the vendored tzdata table (generated by tz/scripts/gen_zones.py from the host's IANA TZif files)",
        "std::time::SystemTime in cascabel_civil_shell::now",
    ],
}
json.dump(status, open(os.path.join(here, "status.json"), "w"), indent=1, ensure_ascii=False)
open(os.path.join(here, "status.json"), "a").write("\n")
print("status.json: verified_build=%s, %d contracts, checks %s, mutants %s" % (
    status["verified_build"], len(items), status["tested"]["self_check_passed"], status["tested"]["planted_bugs"]))
