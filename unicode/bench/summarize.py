"""Combine the measurements.json files that run.sh writes into one comparison.

Usage: python3 -I summarize.py MEASURE_DIR [OUT_JSON]
MEASURE_DIR holds baseline-N/ and current-N/ folders (run.sh's $CASCABEL_SCRATCH/unicode-measure).
Throughput and peak RSS pool every run of every round per tree: min, median, max and the number
of samples. Rows whose throughput is not meaningful are marked, with the reason.
"""

import importlib.util
import json
import statistics
import sys
from pathlib import Path

_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", Path(__file__).resolve().parent / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)

# Rows where throughput measures no transform work. The peak RSS of these rows is still valid.
NOT_MEANINGFUL = {
    "read": "only reads the input; the floor for peak RSS, no transform",
}
ASCII_COPY = {"nfkc", "nfc", "bounded_nfc", "bounded_nfkc", "bounded_utf8_nfkc", "bounded_nfkc_refuse"}


def reason(corpus, mode):
    if mode in NOT_MEANINGFUL:
        return NOT_MEANINGFUL[mode]
    if corpus == "ascii" and mode in ASCII_COPY:
        return "ASCII fast path: the input is checked with is_ascii and copied (or refused), no normalization"
    return None


def pooled(values):
    values = [v for v in values if v is not None]
    if not values:
        return None
    return {"min": min(values), "median": statistics.median(values), "max": max(values), "n": len(values)}


def load(directory):
    return [json.loads((d / "measurements.json").read_text()) for d in sorted(directory)]


def rows(rounds, build, key):
    table = {}
    for r in rounds:
        for corpus, modes in r["builds"][build].get(key, {}).items():
            for mode, row in modes.items():
                cell = table.setdefault(f"{corpus}/{mode}", {"mib_per_s": [], "peak_rss_kib": [], "bytes_out": set()})
                cell["mib_per_s"] += [s["mib_per_s"] for s in row["samples"]]
                cell["peak_rss_kib"] += [s["peak_rss_kib"] for s in row["samples"]]
                cell["bytes_out"].add(row["bytes_out"])
    return {k: {"mib_per_s": pooled(v["mib_per_s"]), "peak_rss_kib": pooled(v["peak_rss_kib"]),
                "bytes_out": sorted(v["bytes_out"])} for k, v in table.items()}


def ratio(a, b):
    return b / a if a and b is not None else None


def main():
    if len(sys.argv) > 2:
        fresh.check_new(sys.argv[2])
    root = Path(sys.argv[1])
    base = load(root.glob("baseline-*"))
    cur = load(root.glob("current-*"))
    if not base or not cur:
        raise SystemExit("need baseline-N and current-N folders")
    summary = {
        "rounds": {"baseline": len(base), "current": len(cur)},
        "reps_per_run": sorted({r["reps_per_run"] for r in base + cur}),
        "runs_per_round": sorted({r["runs"] for r in base + cur}),
        "loadavg": {"baseline": [[r["loadavg_start"], r["loadavg_end"]] for r in base],
                    "current": [[r["loadavg_start"], r["loadavg_end"]] for r in cur]},
        "tables": {
            "baseline": base[0]["tables"], "current": cur[0]["tables"],
            "baseline_total": base[0]["table_bytes_total"], "current_total": cur[0]["table_bytes_total"],
            "delta_bytes": cur[0]["table_bytes_total"] - base[0]["table_bytes_total"],
        },
        "builds": {},
    }
    for build in cur[0]["builds"]:
        b_rows, c_rows = rows(base, build, "runs"), rows(cur, build, "runs")
        old_api = {}
        for key in sorted(set(b_rows) | set(c_rows)):
            corpus, mode = key.split("/")
            b, c = b_rows.get(key), c_rows.get(key)
            old_api[key] = {
                "baseline": b, "current": c,
                "median_throughput_ratio_current_over_baseline":
                    ratio(b and b["mib_per_s"] and b["mib_per_s"]["median"], c and c["mib_per_s"] and c["mib_per_s"]["median"]),
                "median_peak_rss_ratio_current_over_baseline":
                    ratio(b and b["peak_rss_kib"]["median"], c and c["peak_rss_kib"]["median"]),
                "throughput_not_meaningful": reason(corpus, mode),
            }
        new_api = {}
        for key, c in rows(cur, build, "runs_new").items():
            corpus, mode = key.split("/")
            new_api[key] = dict(c, throughput_not_meaningful=reason(corpus, mode))
        bb = {r["builds"][build]["binary_bytes"] for r in base}
        cb = {r["builds"][build]["binary_bytes"] for r in cur}
        summary["builds"][build] = {
            "bench_rs_binary_bytes": {"baseline": sorted(bb), "current": sorted(cb),
                                      "delta": (max(cb) - max(bb)) if len(bb) == len(cb) == 1 else None},
            "bench_new_rs_binary_bytes": sorted({r["builds"][build].get("binary_new_bytes") for r in cur}),
            "old_api_bench_rs": old_api,
            "new_api_bench_new_rs": new_api,
            "scratch_check_worst_fdfa": {
                "baseline_old_api": [r["builds"][build].get("scratch_check_worst_fdfa") for r in base],
                "current_old_api": [r["builds"][build].get("scratch_check_worst_fdfa") for r in cur],
                "current_bounded": [r["builds"][build].get("scratch_check_worst_fdfa_bounded") for r in cur],
            },
        }
    text = json.dumps(summary, indent=1, sort_keys=True)
    if len(sys.argv) > 2:
        fresh.new_file(sys.argv[2], text + "\n")
    print(text)


if __name__ == "__main__":
    main()
