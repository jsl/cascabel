"""Measure the Unicode adapter: table bytes, binary bytes, throughput and peak RSS.

Usage (with RATTLE and RATTLE_CHECKOUT set, on disk-backed storage; never a tmpfs):
  python3 -I measure.py UNICODE_DIR OUT_DIR CORPUS_DIR [REPS] [RUNS]

UNICODE_DIR is a unicode/ folder (generate.py, src/lib.rs): this tree, or an export of an older
commit, so the same script measures both. OUT_DIR receives the generated crate, the benchmark
binaries and measurements.json. CORPUS_DIR holds the *.txt files written by corpus.py.

Every (build, corpus, mode) is run RUNS times, each in a fresh process that repeats the transform
REPS times; the JSON keeps every run plus min, median and max. bench.rs (baseline APIs only) is
always built; bench_new.rs (nfc, bounded, bounded_utf8) only when the library exports `bounded`.
Peak RSS is the child's ru_maxrss (KiB) from getrusage(RUSAGE_CHILDREN), read in a fresh Python
process per run so earlier children do not count (the host may have no /usr/bin/time).

Every output length is checked against CPython's unicodedata (the same source the tables are
generated from); a mismatch stops the script.

For the worst-case corpus the script records the documented scratch bound of `bounded`
(16 bytes per decomposed scalar, at most MAX_SCALARS_PER_INPUT_BYTE = 6 scalars per input byte)
next to the measured peak RSS above the `read` floor.
"""

import json
import os
import statistics
import subprocess
import sys
import unicodedata
import importlib.util
from pathlib import Path

HERE = Path(__file__).resolve().parent
_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", HERE / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)
OLD_MODES = ["read", "nfkc", "nfkc_casefold", "casefold"]
NEW_MODES = ["read", "nfc", "bounded_nfc", "bounded_nfkc", "bounded_nfkc_casefold", "bounded_casefold",
             "bounded_utf8_nfkc", "bounded_nfkc_refuse"]
SCRATCH_ENTRY_BYTES = 16
MAX_SCALARS_PER_INPUT_BYTE = 6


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


RUN_ONE = """
import resource, subprocess, sys
with open(sys.argv[2], 'rb') as f:
    out = subprocess.run([sys.argv[1], sys.argv[3], sys.argv[4]], stdin=f, stdout=subprocess.PIPE, check=True).stdout
print(out.decode().strip(), resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
"""


def run_once(binary, corpus, mode, reps):
    line = subprocess.run([sys.executable, "-I", "-c", RUN_ONE, str(binary), str(corpus), mode, str(reps)],
                          stdout=subprocess.PIPE, check=True).stdout.decode().split()
    _, size, reps_, out, nanos, rss = line
    seconds = int(nanos) / 1e9
    return {"bytes_in": int(size), "bytes_out": int(out) // int(reps_), "seconds": seconds,
            "mib_per_s": int(size) * int(reps_) / seconds / (1 << 20) if seconds else None,
            "peak_rss_kib": int(rss)}


def spread(values):
    values = [v for v in values if v is not None]
    return {"min": min(values), "median": statistics.median(values), "max": max(values)} if values else None


def expected_bytes(text):
    nfkc = unicodedata.normalize("NFKC", text)
    return {
        "read": len(text.encode()),
        "nfkc": len(nfkc.encode()),
        "nfkc_casefold": len(nfkc.casefold().encode()),
        "casefold": len(text.casefold().encode()),
        "nfc": len(unicodedata.normalize("NFC", text).encode()),
        "bounded_nfc": len(unicodedata.normalize("NFC", text).encode()),
        "bounded_nfkc": len(nfkc.encode()),
        "bounded_utf8_nfkc": len(nfkc.encode()),
        "bounded_nfkc_casefold": len(nfkc.casefold().encode()),
        "bounded_casefold": len(text.casefold().encode()),
        "bounded_nfkc_refuse": 0,
    }


def measure(binary, corpus, modes, reps, runs, expected):
    result = {}
    for mode in modes:
        samples = [run_once(binary, corpus, mode, reps) for _ in range(runs)]
        out = {s["bytes_out"] for s in samples}
        if out != {expected[mode]}:
            raise SystemExit(f"{binary.name} {corpus.name} {mode}: output bytes {sorted(out)}, "
                             f"CPython gives {expected[mode]}")
        result[mode] = {
            "bytes_in": samples[0]["bytes_in"], "bytes_out": expected[mode], "reps": reps,
            "mib_per_s": spread([s["mib_per_s"] for s in samples]),
            "peak_rss_kib": spread([s["peak_rss_kib"] for s in samples]),
            "samples": [{k: s[k] for k in ("seconds", "mib_per_s", "peak_rss_kib")} for s in samples],
        }
        print(f"{binary.name} {corpus.stem}/{mode}: MiB/s {result[mode]['mib_per_s']} "
              f"RSS KiB {result[mode]['peak_rss_kib']}", flush=True)
    return result


def scratch_check(runs, text, empty_floor):
    """Documented scratch bound of `bounded` against measured peak RSS (KiB).

    `read_floor` is the peak RSS of reading this input and doing nothing else; it includes
    memory the reader freed again, which the allocator may reuse, so peak minus read_floor can
    come out below the scratch actually written. `empty_floor` is the peak RSS of reading an empty
    input. The check: peak <= read_floor + documented scratch bound + output bytes. It also
    records peak - empty_floor next to the exact scratch size; that difference can come out
    below the scratch when the scratch reuses pages already resident at the floor, so it shows
    how much of the scratch RSS saw, not a pass or fail.
    """
    n = len(text.encode())
    d_nfkd = len(unicodedata.normalize("NFKD", text))
    floor = runs["read"]["peak_rss_kib"]["max"]
    check = {
        "input_bytes": n,
        "decomposed_scalars_nfkd": d_nfkd,
        "documented_scratch_bound_bytes": SCRATCH_ENTRY_BYTES * MAX_SCALARS_PER_INPUT_BYTE * n,
        "scratch_bytes_exact": SCRATCH_ENTRY_BYTES * d_nfkd,
        "read_floor_peak_rss_kib_max": floor,
        "empty_input_peak_rss_kib_max": empty_floor,
    }
    for mode in ("bounded_nfkc_refuse", "bounded_nfkc", "nfkc"):
        if mode in runs:
            peak = runs[mode]["peak_rss_kib"]["max"]
            output = runs[mode]["bytes_out"]
            bound_kib = floor + (check["documented_scratch_bound_bytes"] + output) / 1024
            check[mode] = {"peak_rss_kib_max": peak, "output_bytes": output,
                           "read_floor_plus_scratch_bound_plus_output_kib": bound_kib,
                           "within_bound": peak <= bound_kib,
                           "peak_minus_empty_floor_kib": peak - empty_floor,
                           "scratch_exact_kib": check["scratch_bytes_exact"] / 1024}
    return check


def main():
    unicode_dir, out, corpus_dir = (Path(a).resolve() for a in sys.argv[1:4])
    fresh.new_dir(out)
    reps = int(sys.argv[4]) if len(sys.argv) > 4 else 3
    runs = int(sys.argv[5]) if len(sys.argv) > 5 else 5
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    gen = out / "gen"
    subprocess.run([sys.executable, str(unicode_dir / "generate.py"), str(gen)], check=True)
    has_new = "pub fn bounded(" in (gen / "lib.rs").read_text()
    tables = {p.name: p.stat().st_size for p in sorted(gen.iterdir()) if p.suffix == ".txt"}
    corpora = sorted(corpus_dir.glob("*.txt"))
    texts = {c.stem: c.read_text(encoding="utf-8") for c in corpora}
    expected = {name: expected_bytes(text) for name, text in texts.items()}
    result = {"tables": tables, "table_bytes_total": sum(tables.values()), "has_new_api": has_new,
              "reps_per_run": reps, "runs": runs, "loadavg_start": os.getloadavg(), "builds": {}}
    for label, flags in [("dev", []), ("O3", ["-O3"])]:
        binary = out / f"unicode_bench.{label}"
        build(compiler, lib, gen / "lib.rs", HERE / "bench.rs", binary, flags)
        entry = {"binary_bytes": binary.stat().st_size, "runs": {}}
        if has_new:
            binary_new = out / f"unicode_bench_new.{label}"
            build(compiler, lib, gen / "lib.rs", HERE / "bench_new.rs", binary_new, flags)
            entry["binary_new_bytes"] = binary_new.stat().st_size
            entry["runs_new"] = {}
        for corpus in corpora:
            entry["runs"][corpus.stem] = measure(binary, corpus, OLD_MODES, reps, runs, expected[corpus.stem])
            if has_new:
                entry["runs_new"][corpus.stem] = measure(binary_new, corpus, NEW_MODES, reps, runs,
                                                         expected[corpus.stem])
        empty = out / "empty.input"
        empty.write_bytes(b"")
        empty_floor = max(run_once(binary, empty, "read", 1)["peak_rss_kib"] for _ in range(runs))
        entry["empty_input_peak_rss_kib_max"] = empty_floor
        if "worst_fdfa" in texts:
            # The old API has no documented bound; its nfkc is recorded for comparison only.
            entry["scratch_check_worst_fdfa"] = scratch_check(entry["runs"]["worst_fdfa"], texts["worst_fdfa"],
                                                              empty_floor)
            if has_new:
                entry["scratch_check_worst_fdfa_bounded"] = scratch_check(
                    entry["runs_new"]["worst_fdfa"], texts["worst_fdfa"], empty_floor)
        result["builds"][label] = entry
    result["loadavg_end"] = os.getloadavg()
    (out / "measurements.json").write_text(json.dumps(result, indent=1, sort_keys=True))
    print(json.dumps({k: v for k, v in result.items() if k != "builds"}, indent=1, sort_keys=True))
    for label, entry in result["builds"].items():
        print(label, "binary_bytes", entry["binary_bytes"], "binary_new_bytes", entry.get("binary_new_bytes"))
        for key in ("scratch_check_worst_fdfa", "scratch_check_worst_fdfa_bounded"):
            if key in entry:
                print(label, key, json.dumps(entry[key], sort_keys=True))


if __name__ == "__main__":
    main()
