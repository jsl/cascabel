"""Short-input latency, peak memory, scratch and output dumps for one unicode/ folder.

Usage (with RATTLE and RATTLE_CHECKOUT set, on disk-backed storage; never a tmpfs):
  python3 -I measure_short.py UNICODE_DIR OUT_DIR CORPUS_DIR [REPS] [RUNS] [BATCHES]

UNICODE_DIR is a unicode/ folder (this tree or an export of an older commit). CORPUS_DIR holds the
files written by short_corpus.py. BATCHES is a comma-separated list (default "1,32").

For each build (dev and -O3) the script:
  - builds bench_short.rs (old API, always) and bench_short_new.rs (only when `bounded` exists);
  - writes one dump per corpus (OUT_DIR/dump-BUILD-CORPUS.bin, and dump-new-BUILD-CORPUS.bin)
    and checks it: the old-API transforms against CPython unicodedata, every checked_* call one
    byte under the item length refused, every bounded record equal to the unbounded function of
    the same name in the same tree, nfc against CPython. A mismatch stops the script. The dev
    and -O3 dumps must be byte-identical. compare_short.py compares the dumps of two trees;
  - runs every (corpus, mode, batch) RUNS times, each in a fresh process: the benchmark prints
    p50 and p95 of its ITEMS x REPS samples of per-call nanoseconds and the samples themselves;
    two peak memory figures per process: ru_maxrss (KiB) from os.wait4, which on Linux also
    carries this Python process's peak at fork (so it reads at least the parent's size), and the
    benchmark's own VmHWM (KiB), which starts at zero at exec and is the one to compare. The
    JSON keeps each run's percentiles and the percentiles of all runs' samples pooled, overall
    and per band of item input length (1-32, 33-128, 129+ bytes).
It also records, per corpus, the scratch the current engine allocates per call, computed from
the documented formula (16 bytes per decomposed scalar, none for ASCII input or Casefold) with D
counted by CPython, and the input and output byte lengths, so the three are reported apart.
Writes OUT_DIR/measurements-short.json.
"""

import json
import os
import statistics
import subprocess
import sys
import time
import unicodedata
import importlib.util
from pathlib import Path

_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", Path(__file__).resolve().parent / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)

HERE = Path(__file__).resolve().parent
OLD_MODES = ["read", "timer", "nfkc", "nfkc_casefold", "casefold", "checked_nfkc", "checked_nfkc_casefold",
             "is_other", "is_python_whitespace"]
NEW_MODES = ["read", "timer", "nfc", "bounded_nfc", "bounded_nfkc", "bounded_nfkc_casefold", "bounded_casefold",
             "bounded_utf8_nfkc"]
SCRATCH_ENTRY_BYTES = 16
# The fixed limits bench_short_new.rs passes (FORM).
FORM_MAX_INPUT_BYTES = 1024
FORM_MAX_OUTPUT_BYTES = 4096
# Bands of item input length in bytes, for the per-band percentiles.
BANDS = [("1-32", 1, 32), ("33-128", 33, 128), ("129+", 129, 1 << 30)]


def library_args(lib):
    return [
        "--library-crates", "core,os,access,heap,global,alloc,std",
        f"core={lib}/core/src/lib.rt", f"os={lib}/os/src/lib.rt,core",
        f"access={lib}/access/src/lib.rt,core,os", f"heap={lib}/heap/src/lib.rt,core,access,os",
        f"global={lib}/global/src/lib.rt,core", f"alloc={lib}/alloc/src/lib.rt,core,global",
        f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
    ]


def build(compiler, lib, crate_rs, bench_rs, output, flags):
    subprocess.run(
        [compiler, "build", "--unproved", *flags, "--crate-name", "unicode_bench", "--output", str(output),
         *library_args(lib), f"cascabel_unicode={crate_rs},core,std",
         f"unicode_bench={bench_rs},core,std,cascabel_unicode"],
        check=True, stdout=subprocess.DEVNULL)


def run(binary, corpus, args):
    with open(corpus, "rb") as f:
        child = subprocess.Popen([str(binary), *args], stdin=f, stdout=subprocess.PIPE)
        out = child.stdout.read()
        _, status, usage = os.wait4(child.pid, 0)
    if os.waitstatus_to_exitcode(status) != 0:
        raise SystemExit(f"{binary.name} {' '.join(args)} < {corpus.name}: exit {os.waitstatus_to_exitcode(status)}")
    return out, usage.ru_maxrss


def parse_dump(data):
    records, i = {}, 0
    while i < len(data):
        nl = data.index(b"\n", i)
        index, name, length = data[i:nl].decode().split(" ")
        start = nl + 1
        end = start + int(length)
        if data[end:end + 1] != b"\n":
            raise SystemExit("malformed dump")
        records[(int(index), name)] = data[start:end]
        i = end + 1
    return records


def check_old_dump(records, items, label):
    for i, text in enumerate(items):
        nfkc = unicodedata.normalize("NFKC", text)
        want = {"nfkc": nfkc, "nfkc_then_casefold": nfkc.casefold(), "casefold": text.casefold(),
                "checked_nfkc": nfkc, "checked_nfkc_then_casefold": nfkc.casefold()}
        for name, value in want.items():
            if records[(i, name)] != value.encode():
                raise SystemExit(f"{label}: item {i} {name} differs from CPython")
        for name in ("checked_nfkc_under", "checked_nfkc_then_casefold_under"):
            if records[(i, name)] != b"Err":
                raise SystemExit(f"{label}: item {i} {name} was not refused one byte under its length")
    names = sorted({name for _, name in records})
    return {"items": len(items), "records": len(records), "functions": names}


def check_new_dump(new, old, items, label):
    same = {"bounded_nfkc": "nfkc", "bounded_nfkc_then_casefold": "nfkc_then_casefold",
            "bounded_casefold": "casefold", "bounded_utf8_nfkc": "nfkc"}
    for i, text in enumerate(items):
        nfc = unicodedata.normalize("NFC", text).encode()
        if new[(i, "nfc")] != nfc or new[(i, "bounded_nfc")] != nfc:
            raise SystemExit(f"{label}: item {i} nfc or bounded Nfc differs from CPython")
        for name, old_name in same.items():
            if new[(i, name)] != old[(i, old_name)]:
                raise SystemExit(f"{label}: item {i} {name} differs from {old_name}")
    return {"items": len(items), "records": len(new)}


def stats(values):
    return {"min": min(values), "median": statistics.median(values), "mean": statistics.fmean(values),
            "max": max(values), "total": sum(values)}


def sizes(items):
    """Input, output and computed scratch bytes per call, for the current engine's formula."""
    rows = {"input_bytes": [len(t.encode()) for t in items]}
    d_nfd = [0 if t.isascii() else len(unicodedata.normalize("NFD", t)) for t in items]
    d_nfkd = [0 if t.isascii() else len(unicodedata.normalize("NFKD", t)) for t in items]
    rows["decomposed_scalars_nfd"] = d_nfd
    rows["decomposed_scalars_nfkd"] = d_nfkd
    rows["scratch_bytes_nfc"] = [SCRATCH_ENTRY_BYTES * d for d in d_nfd]
    rows["scratch_bytes_nfkc"] = [SCRATCH_ENTRY_BYTES * d for d in d_nfkd]
    rows["output_bytes_nfc"] = [len(unicodedata.normalize("NFC", t).encode()) for t in items]
    rows["output_bytes_nfkc"] = [len(unicodedata.normalize("NFKC", t).encode()) for t in items]
    rows["output_bytes_nfkc_casefold"] = [len(unicodedata.normalize("NFKC", t).casefold().encode()) for t in items]
    rows["output_bytes_casefold"] = [len(t.casefold().encode()) for t in items]
    over = [i for i, t in enumerate(items) if len(t.encode()) > FORM_MAX_INPUT_BYTES
            or rows["output_bytes_nfkc_casefold"][i] > FORM_MAX_OUTPUT_BYTES]
    if over:
        raise SystemExit(f"items {over} do not fit the FORM limits of bench_short_new.rs")
    summary = {k: stats(v) for k, v in rows.items()}
    summary["ascii_items"] = sum(t.isascii() for t in items)
    summary["scalars"] = stats([len(t) for t in items])
    summary["band_items"] = {band: sum(lo <= n <= hi for n in rows["input_bytes"]) for band, lo, hi in BANDS}
    return summary


def percentile(sorted_values, p):
    """Nearest rank, the same rule as the benchmarks: the smallest sample with at least p% of the
    samples at or below it."""
    rank = (len(sorted_values) * p + 99) // 100
    return sorted_values[max(rank, 1) - 1]


def pooled(values):
    values = sorted(values)
    return {"n": len(values), "p50_ns": percentile(values, 50), "p95_ns": percentile(values, 95),
            "min_ns": values[0], "max_ns": values[-1]}


def timing(binary, corpus, modes, reps, runs, batches, expected_out, lengths):
    """Each (mode, batch) runs RUNS fresh processes. Per run: the benchmark's own p50 and p95 of
    its ITEMS x REPS samples, and peak RSS. Pooled: p50 and p95 of all RUNS x ITEMS x REPS
    samples, overall and per input-length band of the item."""
    result = {}
    for mode in modes:
        for batch in batches if mode != "read" else [1]:
            per_run, raw = [], []
            for _ in range(runs):
                out, rss = run(binary, corpus, [mode, str(reps), str(batch)])
                lines = out.decode().split("\n")
                _, items, _, _, n, total, p50, p95, lo, hi, hwm = lines[0].split()
                if mode in expected_out and int(total) != expected_out[mode]:
                    raise SystemExit(f"{binary.name} {corpus.name} {mode}: output {total}, CPython {expected_out[mode]}")
                samples = [int(x) for x in lines[1:] if x]
                if mode != "read":
                    if len(samples) != int(n) or len(samples) != int(items) * reps:
                        raise SystemExit(f"{binary.name} {corpus.name} {mode}: {len(samples)} samples, expected {n}")
                    check = pooled(samples)
                    if (check["p50_ns"], check["p95_ns"]) != (int(p50), int(p95)):
                        raise SystemExit(f"{binary.name} {corpus.name} {mode}: percentiles disagree")
                raw += samples
                per_run.append({"p50_ns": int(p50), "p95_ns": int(p95), "min_ns": int(lo), "max_ns": int(hi),
                                "samples": int(n), "peak_rss_kib": rss, "vm_hwm_kib": int(hwm)})
            row = {"mode": mode, "batch": batch, "reps": reps, "items": int(items), "runs": runs,
                   "peak_rss_kib": spread([r["peak_rss_kib"] for r in per_run]),
                   "vm_hwm_kib": spread([r["vm_hwm_kib"] for r in per_run]), "per_run": per_run}
            if mode != "read":
                row["per_run_p50_ns"] = spread([r["p50_ns"] for r in per_run])
                row["per_run_p95_ns"] = spread([r["p95_ns"] for r in per_run])
                row["pooled"] = pooled(raw)
                row["bands"] = {}
                for band, lo_b, hi_b in BANDS:
                    picked = [ns for k, ns in enumerate(raw) if lo_b <= lengths[k % len(lengths)] <= hi_b]
                    if picked:
                        row["bands"][band] = pooled(picked)
            key = "read" if mode == "read" else f"{mode}@{batch}"
            result[key] = row
            print(f"{binary.name} {corpus.stem}/{key}: pooled {row.get('pooled')} RSS {row['peak_rss_kib']} "
                  f"VmHWM {row['vm_hwm_kib']}",
                  flush=True)
    return result


def spread(values):
    return {"min": min(values), "median": statistics.median(values), "max": max(values)}


def expected_totals(items):
    nfkc = [unicodedata.normalize("NFKC", t) for t in items]
    total = lambda xs: sum(len(x.encode()) for x in xs)
    return {
        "nfkc": total(nfkc), "checked_nfkc": total(nfkc), "bounded_nfkc": total(nfkc),
        "bounded_utf8_nfkc": total(nfkc),
        "nfkc_casefold": total(x.casefold() for x in nfkc), "checked_nfkc_casefold": total(x.casefold() for x in nfkc),
        "bounded_nfkc_casefold": total(x.casefold() for x in nfkc),
        "casefold": total(t.casefold() for t in items), "bounded_casefold": total(t.casefold() for t in items),
        "nfc": total(unicodedata.normalize("NFC", t) for t in items),
        "bounded_nfc": total(unicodedata.normalize("NFC", t) for t in items),
        "is_python_whitespace": sum(c.isspace() for t in items for c in t),
    }


def main():
    unicode_dir, out, corpus_dir = (Path(a).resolve() for a in sys.argv[1:4])
    fresh.new_dir(out)
    reps = int(sys.argv[4]) if len(sys.argv) > 4 else 20
    runs = int(sys.argv[5]) if len(sys.argv) > 5 else 5
    batches = [int(b) for b in (sys.argv[6] if len(sys.argv) > 6 else "1,32").split(",")]
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    gen = out / "gen"
    subprocess.run([sys.executable, str(unicode_dir / "generate.py"), str(gen)], check=True)
    has_new = "pub fn bounded(" in (gen / "lib.rs").read_text()
    corpora = sorted(corpus_dir.glob("*.txt"))
    items = {c.stem: c.read_text(encoding="utf-8").split("\n")[:-1] for c in corpora}
    clock = time.get_clock_info("monotonic")
    result = {"has_new_api": has_new, "reps": reps, "runs": runs, "batches": batches,
              "clock_monotonic": {"implementation": clock.implementation, "resolution_s": clock.resolution},
              "loadavg_start": os.getloadavg(), "sizes": {k: sizes(v) for k, v in items.items()},
              "form_limits": {"max_input_bytes": FORM_MAX_INPUT_BYTES, "max_output_bytes": FORM_MAX_OUTPUT_BYTES},
              "builds": {}}
    dumps = {}
    for label, flags in [("dev", []), ("O3", ["-O3"])]:
        binary = out / f"unicode_bench_short.{label}"
        build(compiler, lib, gen / "lib.rs", HERE / "bench_short.rs", binary, flags)
        entry = {"binary_bytes": binary.stat().st_size, "dumps": {}, "runs": {}}
        if has_new:
            binary_new = out / f"unicode_bench_short_new.{label}"
            build(compiler, lib, gen / "lib.rs", HERE / "bench_short_new.rs", binary_new, flags)
            entry["binary_new_bytes"] = binary_new.stat().st_size
            entry["runs_new"] = {}
            entry["dumps_new"] = {}
        for corpus in corpora:
            name = corpus.stem
            data, _ = run(binary, corpus, ["dump"])
            (out / f"dump-{label}-{name}.bin").write_bytes(data)
            old = parse_dump(data)
            entry["dumps"][name] = check_old_dump(old, items[name], f"{label} {name}")
            if dumps.setdefault(("old", name), data) != data:
                raise SystemExit(f"{name}: dev and -O3 dumps differ")
            if has_new:
                data_new, _ = run(binary_new, corpus, ["dump"])
                (out / f"dump-new-{label}-{name}.bin").write_bytes(data_new)
                entry["dumps_new"][name] = check_new_dump(parse_dump(data_new), old, items[name], f"{label} {name}")
                if dumps.setdefault(("new", name), data_new) != data_new:
                    raise SystemExit(f"{name}: dev and -O3 dumps of the new API differ")
            expected = expected_totals(items[name])
            lengths = [len(t.encode()) for t in items[name]]
            entry["runs"][name] = timing(binary, corpus, OLD_MODES, reps, runs, batches, expected, lengths)
            if has_new:
                entry["runs_new"][name] = timing(binary_new, corpus, NEW_MODES, reps, runs, batches, expected, lengths)
        result["builds"][label] = entry
    result["loadavg_end"] = os.getloadavg()
    (out / "measurements-short.json").write_text(json.dumps(result, indent=1, sort_keys=True))
    print("loadavg", result["loadavg_start"], result["loadavg_end"])


if __name__ == "__main__":
    main()
