"""Short-input latency and peak memory of caseless matching, for this tree.

Usage (with RATTLE and RATTLE_CHECKOUT set, on disk-backed storage; never a tmpfs):
  python3 -I measure_short_caseless.py UNICODE_DIR OUT_DIR CORPUS_DIR [REPS] [RUNS] [BATCHES] [UCD_DIR]

CORPUS_DIR holds the files of short_corpus.py (the corpora of USAGE.md, Short inputs). The script
generates the tables, builds bench_short_caseless.rs (dev and -O3; with UCD_DIR also the opt-in
NFKC_CF tables and the feature nfkc_casefold, for the identifier modes) and runs every corpus,
mode and batch RUNS times, each in a fresh process, with the timing and memory reading of
measure_short.py (p50 and p95 per run and pooled; the benchmark's own VmHWM). Before timing, each
mode's total output on each corpus is checked: key lengths against CPython's NFD, NFKD and
str.casefold composed as in the definitions (D144 to D146; the identifier key is not checked
here, CPython has no NFKC_Casefold), match counts against equality of those keys. Writes
OUT_DIR/measurements-short-caseless.json.
"""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import unicodedata

_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", Path(__file__).resolve().parent / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("measure_short", HERE / "measure_short.py")
short = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(short)

MODES = ["read", "timer", "nfkc_casefold", "default_key", "canonical_key", "compatibility_key",
         "bounded_canonical_key", "bounded_compatibility_key", "default_match_self", "canonical_match_self",
         "compatibility_match_self", "canonical_match_next", "compatibility_match_next"]
IDENTIFIER_MODES = ["identifier_key", "identifier_match_self"]


def keys(text):
    nfd = unicodedata.normalize("NFD", text)
    return (text.casefold(), unicodedata.normalize("NFD", nfd.casefold()),
            unicodedata.normalize("NFKD", unicodedata.normalize("NFKD", nfd.casefold()).casefold()))


def expected(items):
    k = [keys(t) for t in items]
    nxt = k[1:] + k[:1]
    size = lambda i: sum(len(x[i].encode()) for x in k)
    return {"nfkc_casefold": sum(len(unicodedata.normalize("NFKC", t).casefold().encode()) for t in items),
            "default_key": size(0), "canonical_key": size(1), "compatibility_key": size(2),
            "bounded_canonical_key": size(1), "bounded_compatibility_key": size(2),
            "default_match_self": len(items), "canonical_match_self": len(items),
            "compatibility_match_self": len(items), "identifier_match_self": len(items),
            "canonical_match_next": sum(a[1] == b[1] for a, b in zip(k, nxt)),
            "compatibility_match_next": sum(a[2] == b[2] for a, b in zip(k, nxt))}


def main():
    unicode_dir, out, corpus_dir = (Path(a).resolve() for a in sys.argv[1:4])
    fresh.new_dir(out)
    reps = int(sys.argv[4]) if len(sys.argv) > 4 else 10
    runs = int(sys.argv[5]) if len(sys.argv) > 5 else 5
    batches = [int(b) for b in (sys.argv[6] if len(sys.argv) > 6 else "1").split(",")]
    ucd = Path(sys.argv[7]) if len(sys.argv) > 7 else None
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    gen = out / "gen"
    subprocess.run([sys.executable, str(unicode_dir / "generate.py"), str(gen)], check=True)
    modes = list(MODES)
    features = []
    if ucd:
        subprocess.run([sys.executable, "-I", str(unicode_dir / "generate_nfkc_casefold.py"), str(gen), str(ucd)],
                       check=True)
        features = ["--feature", "cascabel_unicode/nfkc_casefold", "--feature", "unicode_bench/nfkc_casefold"]
        modes += IDENTIFIER_MODES
    corpora = sorted(corpus_dir.glob("*.txt"))
    items = {c.stem: c.read_text(encoding="utf-8").split("\n")[:-1] for c in corpora}
    result = {"reps": reps, "runs": runs, "batches": batches, "modes": modes, "loadavg_start": os.getloadavg(),
              "clock_resolution_s": time.get_clock_info("monotonic").resolution, "builds": {}}
    for label, flags in [("dev", []), ("O3", ["-O3"])]:
        binary = out / f"unicode_bench_short_caseless.{label}"
        short.build(compiler, lib, gen / "lib.rs", HERE / "bench_short_caseless.rs", binary, flags + features)
        entry = {"binary_bytes": binary.stat().st_size, "runs": {}}
        for corpus in corpora:
            lengths = [len(t.encode()) for t in items[corpus.stem]]
            entry["runs"][corpus.stem] = short.timing(binary, corpus, modes, reps, runs, batches,
                                                      expected(items[corpus.stem]), lengths)
        result["builds"][label] = entry
    result["loadavg_end"] = os.getloadavg()
    (out / "measurements-short-caseless.json").write_text(json.dumps(result, indent=1, sort_keys=True))
    print("loadavg", result["loadavg_start"], result["loadavg_end"])


if __name__ == "__main__":
    main()
