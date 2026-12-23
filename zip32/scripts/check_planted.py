#!/usr/bin/env python3
"""Runs every falsified proof control in `zip32/planted.json` through Bazel verification
and reports the exact failing proof obligation / goal name for each bug.

Copies `zip32/` into a unique temporary subpackage inside `zip32/` (so no
files outside `zip32/` are touched) and removes it in `finally`.
"""

import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time
import tempfile


def parse_goals(text):
    """Extract failing proof obligation goal names and function/theorem context from Bazel/Rattle output."""
    goals = []
    cur_fn = None
    for line in text.splitlines():
        s = line.strip()
        m_fn = re.search(r"in\s+(?:function|theorem|lemma|def)\s+`?([A-Za-z0-9_.:-]+)`?", s)
        if m_fn:
            cur_fn = m_fn.group(1)
        m_g = re.search(r"(goal\s+[A-Za-z0-9_.:/-]+(?:\s*\([^)]*\))?)", s)
        if m_g and ("could not" in s.lower() or "failed" in s.lower() or "error" in s.lower() or "false" in s.lower() or "unproved" in s.lower()):
            goals.append(f"{cur_fn}: {m_g.group(1)}" if cur_fn else m_g.group(1))
        m_t = re.search(r"error(?:\[[^\]]+\])?:\s*(.+)", s)
        if m_t and not goals:
            goals.append(m_t.group(1))
    # Also look specifically for Rattle's theorem output lines
    rattle_goals = []
    for line in text.splitlines():
        s = line.strip()
        if re.match(r"^(?:error|Error|FAILED|✗)", s) or "goal " in s or "does not hold" in s or "failed to prove" in s or "could not prove" in s or "Unsolved" in s or "could not unify" in s or "type mismatch" in s or "unsolved" in s:
            rattle_goals.append(s)
    return goals, rattle_goals


def main():
    zip32_dir = pathlib.Path(__file__).resolve().parent.parent
    repo_root = zip32_dir.parent
    planted_path = zip32_dir / "planted.json"
    bugs = json.loads(planted_path.read_text(encoding="utf-8"))

    # Add tools/agent to sys.path so we can reuse Rattle's exact diagnostic parser if present
    agent_dir = repo_root / "tools" / "agent"
    diag = None
    if agent_dir.is_dir():
        sys.path.insert(0, str(agent_dir))
        try:
            from agentkit import diag as _diag
            diag = _diag
        except Exception:
            diag = None

    bazel = os.environ.get("BAZEL") or "bazel"
    rattle_checkout = os.environ.get("RATTLE_CHECKOUT")
    owned = tempfile.TemporaryDirectory(prefix="planted_tmp", dir=zip32_dir)
    tmp_pkg = pathlib.Path(owned.name) / "case"
    target = f"//zip32/{tmp_pkg.parent.name}/case:shed_zip32"

    results = []
    passed = 0
    failed = 0
    t_all = time.time()

    try:
        for idx, bug in enumerate(bugs, 1):
            shutil.rmtree(tmp_pkg, ignore_errors=True)
            shutil.copytree(
                zip32_dir,
                tmp_pkg,
                ignore=shutil.ignore_patterns("tests", "broken", "scripts", "planted_tmp*", "status.json"),
            )
            p = tmp_pkg / bug["file"]
            text = p.read_text(encoding="utf-8")
            count = text.count(bug["old"])
            if count != 1:
                failed += 1
                results.append((idx, bug["name"], "did-not-apply", f"old matched {count} times", 0.0))
                print(f"[{idx:02d}/{len(bugs):02d}] DID-NOT-APPLY {bug['name']} (count={count})")
                continue
            p.write_text(text.replace(bug["old"], bug["new"]), encoding="utf-8")

            argv = [bazel, "build", "--keep_going"]
            if rattle_checkout:
                argv.append(f"--override_module=rattle={rattle_checkout}")
            argv.append(target)

            t0 = time.time()
            proc = subprocess.run(argv, cwd=str(repo_root), capture_output=True, text=True, timeout=600)
            elapsed = time.time() - t0
            out = proc.stdout + "\n" + proc.stderr

            if proc.returncode == 0:
                failed += 1
                results.append((idx, bug["name"], "ACCEPTED", "build exited 0!", elapsed))
                print(f"[{idx:02d}/{len(bugs):02d}] ACCEPTED {bug['name']} ({elapsed:.2f}s)")
                continue

            if "missing input file '@@rattle+//:build/rattle'" in out:
                print(f"ERROR: Bazel missing rattle compiler (set RATTLE_CHECKOUT)", file=sys.stderr)
                sys.exit(2)

            # Strict falsified-proof-control gate:
            # 1. Fail on ANY missing field, missing export, syntax/parse error, or elaboration mismatch.
            # 2. Require at least one real logical proof `goal` failure parsed from Rattle's theorem output.
            elaboration_red_flags = [
                ("missing-field", "has no field"),
                ("missing-export", "has no `"),
                ("missing-decl", " has no "),
                ("witness-mismatch", "application type mismatch"),
                ("witness-type-mismatch", "type mismatch"),
                ("synth-failure", "failed to synthesize"),
                ("syntax-error", "unexpected token"),
                ("parse-error", "parse error"),
                ("record-value-mismatch", "record {value :"),
            ]
            bad_reasons = [label for label, needle in elaboration_red_flags if needle in out.lower()]

            parsed_goals = []
            if diag is not None:
                ds = diag.parse_rattle(out, str(repo_root))
                for d in ds:
                    fn = d.get("function") or ""
                    for g in d.get("goals", []):
                        parsed_goals.append(f"{fn}: goal {g['name']} (line {g['line']})")

            # Also accept clean logical tactic failures inside `proofs/*.antt` (e.g. `grind` counterexample)
            if not parsed_goals:
                lines = out.splitlines()
                for li, ln in enumerate(lines):
                    m_loc = re.search(r"-->\s*\S*/?(proofs/[^:]+:\d+:\d+)", ln)
                    if m_loc:
                        loc = m_loc.group(1)
                        # Look ahead a few lines for the exact `the goal fails, ...` counterexample
                        detail = ""
                        for lj in range(li + 1, min(li + 8, len(lines))):
                            m_fail = re.search(r"(the goal fails,[^\n]+)", lines[lj])
                            if m_fail:
                                detail = m_fail.group(1).strip()
                                break
                            if "`grind` found no proof" in lines[lj]:
                                detail = lines[lj].strip()
                        if detail:
                            parsed_goals.append(f"{loc}: {detail}")

            if bad_reasons:
                failed += 1
                status = f"INVALID({','.join(bad_reasons)})"
                # Capture first offending line for diagnostics
                first_bad = ""
                for line in out.splitlines():
                    ll = line.lower()
                    if any(needle in ll for _, needle in elaboration_red_flags):
                        first_bad = line.strip()
                        break
                all_goals_str = first_bad or "; ".join(parsed_goals[:4])
            elif not parsed_goals:
                fallback_goals, raw_lines = parse_goals(out)
                failed += 1
                status = "INVALID(no-goal)"
                all_goals_str = fallback_goals[0] if fallback_goals else (raw_lines[0] if raw_lines else "non-zero exit without logical proof goal")
            else:
                passed += 1
                status = "REFUSED"
                all_goals_str = "; ".join(parsed_goals[:4])

            results.append((idx, bug["name"], status, all_goals_str, elapsed))
            print(f"[{idx:02d}/{len(bugs):02d}] {status} {bug['name']} ({elapsed:.2f}s) -> {all_goals_str}")
    finally:
        owned.cleanup()

    total_s = time.time() - t_all
    print(f"\nplanted: {passed} refused, {failed} failed ({len(bugs)} total) in {total_s:.2f}s")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
