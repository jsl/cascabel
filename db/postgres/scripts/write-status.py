"""Rewrites the "tested" block of db/postgres/status.json from one check-with-rattle.sh run.

The repository convention is that a library's check script writes its status.json
(tools/libraries/table.py reads it). Every count in "tested" and the "tested_run" line that
says what that run did (date, whether the live suites, the TLS check and the planted bugs ran)
come from the arguments, that is from this one run; no tested claim is carried over from an
earlier run (a stale "tested_runs" text is removed). Everything else in the file ("proved",
"open", "axioms", "unproved_modules", ...) is carried over as committed: the check script runs
no Bazel, so it never writes a proved claim. PROOF-STATUS.md and status.json record the verified
build by hand.

    python3 scripts/write-status.py STATUS CHECKS OFFLINE LIVE TLS DEMOS REFUSED SKIPPED TOTAL
"""
import datetime
import json
import sys


def num(text):
    return None if text in ("", "null") else int(text)


def run_line(live, tls, refused, skipped, total):
    """What this run did, in one line, from its own results only."""
    day = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    parts = [day + ": one check-with-rattle.sh run"]
    parts.append("live suites ran" if live else "live suites skipped (no CASCABEL_PG_*)")
    parts.append(f"TLS check ran ({tls} checks)" if tls is not None else "TLS check skipped (no PG_TLS_BASE/PG_TLS_PKI)")
    if refused is None:
        parts.append("planted bugs not run")
    else:
        parts.append(f"planted bugs: {refused} refused, {skipped or 0} skipped, of {total}")
    return "; ".join(parts)


def main():
    path = sys.argv[1]
    checks, offline, live, tls, demos, refused, skipped, total = sys.argv[2:10]
    with open(path, encoding="utf-8") as fh:
        status = json.load(fh)
    status["tested"] = {
        "self_checks": num(checks),
        "offline_checks": num(offline),
        "live_suites_ran": live == "true",
        "tls_checks": num(tls),
        "must_not_compile": num(demos),
        "planted_bugs_refused_by_self_check": num(refused),
        "planted_bugs_skipped": num(skipped),
        "planted_bugs_total": num(total),
    }
    status.pop("tested_runs", None)
    status["tested_run"] = run_line(live == "true", num(tls), num(refused), num(skipped), num(total))
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(json.dumps(status, indent=1, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
