"""Compare the short-input measurements of a baseline and the current tree.

Usage: python3 -I compare_short.py MEASURE_DIR [OUT_JSON]

MEASURE_DIR holds baseline-N/ and current-N/ folders written by measure_short.py (run_short.sh's
$CASCABEL_SCRATCH/unicode-measure-short). The script:
  - byte parity: every dump of every round and build of the current tree must be byte-identical
    to the baseline's dump of the same corpus (bench_short.rs dump: every old-API function on
    every corpus item). Any difference is listed per function and item, and the script exits
    non-zero after writing the JSON;
  - latency: for each corpus and mode, the median over all runs of all rounds of each run's p50
    and p95, with min and max, and the number of samples behind each run's percentiles;
  - peak memory: min, median and max over the same runs of the benchmark's own VmHWM, and of
    ru_maxrss from os.wait4 (which also carries the measuring Python's peak; see measure_short.py).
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


def parse_dump(data):
    records, i = {}, 0
    while i < len(data):
        nl = data.index(b"\n", i)
        index, name, length = data[i:nl].decode().split(" ")
        start = nl + 1
        records[(int(index), name)] = data[start:start + int(length)]
        i = start + int(length) + 1
    return records


def spread(values):
    return {"min": min(values), "median": statistics.median(values), "max": max(values), "n": len(values)}


def latency(folders, key):
    table = {}
    for folder in folders:
        m = json.loads((folder / "measurements-short.json").read_text())
        for build, entry in m["builds"].items():
            for corpus, modes in entry.get(key, {}).items():
                for mode, row in modes.items():
                    cell = table.setdefault(build, {}).setdefault(corpus, {}).setdefault(
                        mode, {"p50": [], "p95": [], "rss": [], "hwm": [], "samples": set(), "bands": {}})
                    cell["rss"] += [r["peak_rss_kib"] for r in row["per_run"]]
                    cell["hwm"] += [r["vm_hwm_kib"] for r in row["per_run"]]
                    if mode == "read":
                        continue
                    cell["p50"] += [r["p50_ns"] for r in row["per_run"]]
                    cell["p95"] += [r["p95_ns"] for r in row["per_run"]]
                    cell["samples"].add(row["per_run"][0]["samples"])
                    for band, b in row["bands"].items():
                        cell["bands"].setdefault(band, {"p50": [], "p95": [], "n": set()})
                        cell["bands"][band]["p50"].append(b["p50_ns"])
                        cell["bands"][band]["p95"].append(b["p95_ns"])
                        cell["bands"][band]["n"].add(b["n"] // row["runs"])
    out = {}
    for build, corpora in table.items():
        for corpus, modes in corpora.items():
            for mode, c in modes.items():
                row = {"peak_rss_kib_wait4": spread(c["rss"]), "vm_hwm_kib": spread(c["hwm"])}
                if c["p50"]:
                    row.update({"p50_ns": spread(c["p50"]), "p95_ns": spread(c["p95"]),
                                "samples_per_run": sorted(c["samples"]),
                                "bands": {band: {"p50_ns_median": statistics.median(v["p50"]),
                                                 "p95_ns_median": statistics.median(v["p95"]),
                                                 "samples_per_run": sorted(v["n"])}
                                          for band, v in c["bands"].items()}})
                out.setdefault(build, {}).setdefault(corpus, {})[mode] = row
    return out


def main():
    if len(sys.argv) > 2:
        fresh.check_new(sys.argv[2])
    root = Path(sys.argv[1])
    base = sorted(root.glob("baseline-*"))
    cur = sorted(root.glob("current-*"))
    if not base or not cur:
        raise SystemExit("need baseline-N and current-N folders")
    reference = {}
    for path in sorted(base[0].glob("dump-dev-*.bin")):
        reference[path.name[len("dump-dev-"):-len(".bin")]] = path.read_bytes()
    parity = {"compared_dumps": 0, "differences": []}
    for folder in base + cur:
        for path in sorted(folder.glob("dump-*.bin")):
            if path.name.startswith("dump-new-"):
                continue
            corpus = path.name.split("-", 2)[2][:-len(".bin")]
            data = path.read_bytes()
            parity["compared_dumps"] += 1
            if data != reference[corpus]:
                want, got = parse_dump(reference[corpus]), parse_dump(data)
                for k in sorted(set(want) | set(got)):
                    if want.get(k) != got.get(k):
                        parity["differences"].append({"dump": f"{folder.name}/{path.name}", "item": k[0], "function": k[1]})
    per_corpus = {}
    for corpus, data in reference.items():
        records = parse_dump(data)
        functions = {}
        for _, name in records:
            functions[name] = functions.get(name, 0) + 1
        per_corpus[corpus] = {"items": len({i for i, _ in records}), "records": len(records),
                              "dump_bytes": len(data), "records_per_function": functions}
    parity["per_corpus"] = per_corpus
    parity["byte_identical"] = not parity["differences"]
    meta = json.loads((cur[0] / "measurements-short.json").read_text())
    summary = {
        "rounds": {"baseline": len(base), "current": len(cur)},
        "clock_monotonic": meta["clock_monotonic"],
        "reps": meta["reps"], "runs_per_round": meta["runs"], "batches": meta["batches"],
        "form_limits": meta["form_limits"],
        "loadavg": {f.name: [json.loads((f / "measurements-short.json").read_text())[k]
                             for k in ("loadavg_start", "loadavg_end")] for f in base + cur},
        "sizes_current_formula": meta["sizes"],
        "parity_old_api": parity,
        "old_api": {"baseline": latency(base, "runs"), "current": latency(cur, "runs")},
        "new_api_current": latency(cur, "runs_new"),
    }
    text = json.dumps(summary, indent=1, sort_keys=True)
    if len(sys.argv) > 2:
        fresh.new_file(sys.argv[2], text + "\n")
    print(json.dumps({"parity_old_api": {k: v for k, v in parity.items() if k != "differences"},
                      "differences": parity["differences"][:20]}, indent=1, sort_keys=True))
    if parity["differences"]:
        raise SystemExit(f"{len(parity['differences'])} old-API records differ from the baseline")


if __name__ == "__main__":
    main()
