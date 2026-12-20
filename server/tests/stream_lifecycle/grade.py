"""Grades RESULT lines against cases.json. Standard library only; run with `python3 -I`.

    python3 -I grade.py cases.json results.txt
    python3 -I grade.py --self-test

Each RESULT line says whether the case's *stated property* holds. The manifest says what
kind of property it is:

  guarantee  documented behaviour.          holds -> PASS        absent -> FAIL
  limit      documented limit an app must   holds -> LIMIT       absent -> LIMIT-CHANGED
             design around (not a guarantee
             about authorisation)
  gap        a desired change, not yet      holds -> XPASS       absent -> KNOWN-GAP
             provided by the framework

A KNOWN-GAP is never counted as a pass. Exit: 0 all guarantees pass and no gap is open;
3 guarantees pass but gaps are open; 1 FAIL or LIMIT-CHANGED; 2 XPASS (update the manifest
and the docs: a gap closed), a case that did not report, or an unknown case.
"""

import json
import sys


def grade(manifest, lines):
    cases = {c["id"]: c for c in manifest["cases"]}
    seen = {}
    for line in lines:
        if not line.startswith("RESULT "):
            continue
        parts = line.rstrip("\n").split(" ", 3)
        case, verdict = parts[1], parts[2]
        detail = parts[3] if len(parts) > 3 else ""
        seen[case] = (verdict, detail)
    counts = {}
    rows = []
    for cid, c in cases.items():
        kind = c["kind"]
        if cid not in seen:
            grade = "NOT-RUN"
        else:
            holds = seen[cid][0] == "holds"
            grade = {
                ("guarantee", True): "PASS", ("guarantee", False): "FAIL",
                ("limit", True): "LIMIT", ("limit", False): "LIMIT-CHANGED",
                ("gap", True): "XPASS", ("gap", False): "KNOWN-GAP",
            }[(kind, holds)]
        counts[grade] = counts.get(grade, 0) + 1
        rows.append((grade, cid, kind, c["title"], seen.get(cid, ("", ""))[1]))
    unknown = sorted(set(seen) - set(cases))
    width = max(len(r[0]) for r in rows)
    for grade, cid, kind, title, detail in rows:
        print("%-*s %-6s %-9s %s" % (width, grade, cid, kind, title))
        if grade not in ("PASS", "LIMIT"):
            print("%*s   observed: %s" % (width, "", detail))
    for u in unknown:
        print("UNKNOWN case %s (not in cases.json)" % u)
    order = ["PASS", "LIMIT", "KNOWN-GAP", "FAIL", "LIMIT-CHANGED", "XPASS", "NOT-RUN"]
    print("summary: " + ", ".join("%d %s" % (counts.get(k, 0), k) for k in order))
    if counts.get("FAIL") or counts.get("LIMIT-CHANGED"):
        print("result: FAILED (a documented guarantee or limit no longer holds)")
        return 1
    if counts.get("XPASS") or counts.get("NOT-RUN") or unknown:
        print("result: MANIFEST OUT OF DATE (a known gap closed, or a case did not run)")
        return 2
    if counts.get("KNOWN-GAP"):
        print("result: guarantees hold; %d KNOWN GAPS OPEN (not green)" % counts["KNOWN-GAP"])
        return 3
    print("result: all guarantees hold and no known gap is open")
    return 0


def self_test():
    """The grader itself: each outcome maps to its exit status, and a gap is never green."""
    m = {"cases": [{"id": "G", "kind": "guarantee", "title": "g"},
                   {"id": "L", "kind": "limit", "title": "l"},
                   {"id": "K", "kind": "gap", "title": "k"}]}
    rows = [
        (["RESULT G holds x", "RESULT L holds x", "RESULT K absent x"], 3, "open gap is not green"),
        (["RESULT G holds x", "RESULT L holds x", "RESULT K holds x"], 2, "closed gap must update the manifest"),
        (["RESULT G absent x", "RESULT L holds x", "RESULT K absent x"], 1, "broken guarantee fails"),
        (["RESULT G holds x", "RESULT L absent x", "RESULT K absent x"], 1, "changed limit fails"),
        (["RESULT G holds x", "RESULT K absent x"], 2, "a case that did not run"),
        (["RESULT G holds x", "RESULT L holds x", "RESULT K absent x", "RESULT Z holds x"], 2, "unknown case"),
    ]
    m0 = {"cases": m["cases"][:2]}
    bad = 0
    for lines, want, name in rows:
        got = grade(m, lines)
        if got != want:
            print("SELF-TEST FAIL %s: exit %d, want %d" % (name, got, want))
            bad += 1
    if grade(m0, ["RESULT G holds x", "RESULT L holds x"]) != 0:
        print("SELF-TEST FAIL: no gaps and all holding must exit 0")
        bad += 1
    print("grade self-test: %s" % ("all passed (7 checks)" if bad == 0 else "%d FAILED" % bad))
    return 1 if bad else 0


def main():
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    manifest = json.load(open(sys.argv[1]))
    return grade(manifest, open(sys.argv[2]).readlines())


if __name__ == "__main__":
    sys.exit(main())
