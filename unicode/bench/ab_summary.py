"""Summary of an ab.py run: python3 -I ab_summary.py RUN_DIR [MAX_LOAD] [--reference TREE]

Reads RUN_DIR/rounds.jsonl and environment.json and writes RUN_DIR/summary.json and summary.txt
(new files; an existing one is refused, see fresh.py). With MAX_LOAD it writes
summary-load-MAX_LOAD.json and .txt instead, flagging rounds against that load average. With
--reference TREE the ratios are to TREE where it ran the row (summary-ref-TREE.*).

Per configuration (build, shape/corpus, mode) and tree, over the rounds that are not flagged:
  n           pooled sample count (rounds x items x reps)
  p50, p95    nearest-rank percentiles of the pooled samples, in nanoseconds
  r50         per-round p50: min / median / max (the spread between rounds)
  hwm         peak resident set of the run's process (VmHWM, KiB): min / median / max
and, for every tree but the reference (the first tree listed that ran the configuration: the
base, or for a mode the base lacks the first tree that has it), the ratios tree / reference of the pooled p50 and p95
and of the median hwm, and the per-round paired p50 ratios (min / median / max): each round's
p50 of the tree divided by the same round's p50 of the reference.
"""

import json
import statistics
import sys
import importlib.util
from pathlib import Path

HERE = Path(__file__).resolve().parent
_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", HERE / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True
_fresh_spec.loader.exec_module(fresh)


def percentile(sorted_values, p):
    rank = (len(sorted_values) * p + 99) // 100
    return sorted_values[max(rank, 1) - 1]


def spread(values):
    return {"min": min(values), "median": statistics.median(values), "max": max(values)}


def main():
    argv = sys.argv[1:]
    reference_name = None
    if "--reference" in argv:
        i = argv.index("--reference")
        reference_name = argv[i + 1]
        del argv[i:i + 2]
    run = Path(argv[0])
    max_load = float(argv[1]) if len(argv) > 1 else None
    suffix = ("" if max_load is None else f"-load-{max_load:g}") + ("" if reference_name is None else
                                                                    f"-ref-{reference_name}")
    for name in (f"summary{suffix}.json", f"summary{suffix}.txt"):
        fresh.check_new(run / name)
    env = json.loads((run / "environment.json").read_text())
    names = env["tree_order"]  # environment.json sorts its keys; this list keeps the order given
    if reference_name is not None:
        if reference_name not in names:
            raise SystemExit(f"no tree {reference_name}")
        names = [reference_name] + [n for n in names if n != reference_name]
    base = names[0]
    rounds = [json.loads(line) for line in (run / "rounds.jsonl").read_text().splitlines()]
    for r in rounds:
        if max_load is not None:
            r["flagged"] = max(r["loadavg_before"][0], r["loadavg_after"][0]) > max_load
    kept = [r for r in rounds if not r["flagged"]]
    table = {}
    for r in kept:
        for x in r["results"]:
            key = (x["build"], f"{x['shape']}/{x['corpus']}", x["mode"])
            cell = table.setdefault(key, {}).setdefault(x["tree"], {"samples": [], "r50": [], "hwm": [], "rounds": []})
            cell["samples"] += x["samples"]
            cell["r50"].append(x["p50_ns"])
            cell["hwm"].append(x["hwm_kib"])
            cell["rounds"].append(r["round"])
    summary = {"rounds": len(rounds), "kept_rounds": len(kept),
               "flagged_rounds": [r["round"] for r in rounds if r["flagged"]],
               "loadavg_1min_kept": spread([max(r["loadavg_before"][0], r["loadavg_after"][0]) for r in kept])
               if kept else None,
               "loadavg_1min_all": spread([max(r["loadavg_before"][0], r["loadavg_after"][0]) for r in rounds]),
               "max_load": max_load if max_load is not None else env["max_load"], "base": base, "configs": []}
    lines = [f"ab summary: {run.name}; base {base}; rounds {len(rounds)}, kept {len(kept)}, flagged "
             f"{summary['flagged_rounds']}; 1-min load of kept rounds {summary['loadavg_1min_kept']}",
             "times in microseconds (us); hwm in KiB; ratio = tree / reference (the first tree in "
             f"{names} that ran the row); paired = per-round p50 ratios min/median/max",
             ""]
    header = (f"{'build':5} {'corpus':17} {'mode':22} {'tree':8} {'n':>6} {'p50':>10} {'p95':>10} "
              f"{'r50 min/med/max':>28} {'hwm med (min-max)':>20} {'p50 x':>6} {'p95 x':>6} {'hwm x':>6} "
              f"{'paired min/med/max':>20}")
    lines.append(header)
    for key in sorted(table):
        cells = table[key]
        entry = {"build": key[0], "corpus": key[1], "mode": key[2], "trees": {}}
        for name in names:
            if name not in cells:
                continue
            c = cells[name]
            s = sorted(c["samples"])
            t = {"n": len(s), "p50_ns": percentile(s, 50), "p95_ns": percentile(s, 95),
                 "round_p50_ns": spread(c["r50"]), "hwm_kib": spread(c["hwm"])}
            reference = next(n for n in names if n in cells)
            if name != reference:
                b = cells[reference]
                bs = sorted(b["samples"])
                bp50, bp95, bhwm = percentile(bs, 50), percentile(bs, 95), statistics.median(b["hwm"])
                paired = [x / y for x, y in zip(c["r50"], b["r50"]) if y]
                t["reference"] = reference
                t["ratio_p50"] = t["p50_ns"] / bp50 if bp50 else None
                t["ratio_p95"] = t["p95_ns"] / bp95 if bp95 else None
                t["ratio_hwm"] = t["hwm_kib"]["median"] / bhwm if bhwm else None
                t["paired_p50_ratio"] = spread(paired) if paired else None
            entry["trees"][name] = t
            us = lambda ns: f"{ns / 1000:.2f}"
            r50 = t["round_p50_ns"]
            hwm = t["hwm_kib"]
            ratio = lambda k: f"{t[k]:.3f}" if t.get(k) is not None else "-"
            paired = t.get("paired_p50_ratio")
            ptxt = f"{paired['min']:.2f}/{paired['median']:.2f}/{paired['max']:.2f}" if paired else "-"
            lines.append(f"{key[0]:5} {key[1]:17} {key[2]:22} {name:8} {t['n']:>6} {us(t['p50_ns']):>10} "
                         f"{us(t['p95_ns']):>10} {us(r50['min']) + '/' + us(r50['median']) + '/' + us(r50['max']):>28} "
                         f"{str(hwm['median']) + ' (' + str(hwm['min']) + '-' + str(hwm['max']) + ')':>20} "
                         f"{ratio('ratio_p50'):>6} {ratio('ratio_p95'):>6} {ratio('ratio_hwm'):>6} {ptxt:>20}")
        summary["configs"].append(entry)
    fresh.new_file(run / f"summary{suffix}.json", json.dumps(summary, indent=1, sort_keys=True))
    fresh.new_file(run / f"summary{suffix}.txt", "\n".join(lines) + "\n")
    print("\n".join(lines[:3]))
    print(f"wrote {run / f'summary{suffix}.txt'}")


if __name__ == "__main__":
    main()
