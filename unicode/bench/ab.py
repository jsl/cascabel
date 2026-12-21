"""Paired, alternating latency and peak-memory comparison of unicode/ trees, with byte parity.

Usage (RATTLE and RATTLE_CHECKOUT set; OUT_DIR new, on disk-backed storage, never a tmpfs):
  python3 -I ab.py OUT_DIR NAME=UNICODE_DIR NAME=UNICODE_DIR [NAME=UNICODE_DIR ...]
      [--rounds N] [--cpu C] [--max-load L] [--short-reps R] [--long-reps R] [--builds dev,O3]
      [--long-bytes B] [--quick]

The first tree is the base; every other tree is compared with it. Each tree's tables are
generated with its own generate.py and ab.rs is built against it, dev and -O3, with the feature
`new_api` when its library has `bounded` (the modes of the later APIs run on the trees that have
them, and are compared with the first such tree). Then:

1. Parity. Every build of every tree dumps every function it has (ab.rs `dump`) on every
   corpus: the four short corpora item by item, and the MiB-scale corpora whole. Each record is
   reduced to its SHA-256; for every function that two trees both have, the digests must be
   equal, item by item, in every build, or the script stops before timing anything. Every build of
   every tree is also checked against CPython's unicodedata (needs CPython with Unicode 15.0.0
   data) for each of NFC, NFKC, NFD, NFKD, case folding and NFKC then case folding that it dumps,
   so a function only the later trees have is checked too. The digests and the number of records
   checked against CPython per build are written to parity.json.
2. Timing, in ROUNDS rounds. Each round reads the load average, then runs every configuration
   (build, corpus, mode) once per tree, the trees of one configuration back to back, in an order
   that rotates every round (A B, then B A, ...). Every run is a fresh process pinned to CPU C
   with taskset; it prints p50, p95 and its samples, and its own peak resident set (VmHWM). The
   load average is read again after the round. A round whose 1-minute load average, before or
   after, is above L is flagged and left out of the summary (it is still kept in rounds.jsonl).
3. Summary (summary.json, summary.txt): for every configuration and tree, the samples pooled
   over the kept rounds (n, p50, p95), the spread of the per-round p50 (min, median, max), the
   VmHWM (min, median, max), and for every tree other than the base the ratio of each statistic
   to the base and the per-round paired ratios of p50 (min, median, max). A ratio is only a
   difference when it lies outside the spread of the per-round ratios.

Corpora are written into OUT_DIR by short_corpus.py and corpus.py (fixed seeds): the short
corpora, the MiB-scale corpora (latin, mixed, marks, worst_fdfa) and, from corpus.py --scripts,
the MiB-scale script corpora (cjk, fullwidth, math_alnum), which run the same modes as latin. Nothing is ever
replaced: OUT_DIR must not exist (fresh.py).
"""

import argparse
import hashlib
import json
import os
import statistics
import subprocess
import sys
import time
import unicodedata
import importlib.util
from pathlib import Path

HERE = Path(__file__).resolve().parent
_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", HERE / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)

OLD_MODES = ["nfkc", "nfkc_casefold", "casefold", "checked_nfkc", "is_other"]
NEW_MODES = ["nfc", "nfd", "nfkd", "bounded_nfc", "bounded_nfkc", "bounded_nfkc_casefold", "bounded_utf8_nfkc",
             "bounded_nfkc_refuse", "canonical_key", "compatibility_key", "decimal_digit"]
# The MiB-scale corpora run fewer modes: each call takes from milliseconds to about a second.
LONG_OLD_MODES = ["nfkc", "nfkc_casefold", "casefold"]
LONG_NEW_MODES = ["nfc", "nfd", "bounded_nfkc", "bounded_nfkc_refuse"]
SHORT = ["ascii", "names", "marks", "mixed"]
LONG = ["latin", "mixed", "marks", "worst_fdfa"]
SCRIPTS = ["cjk", "fullwidth", "math_alnum"]  # corpus.py --scripts


def library_args(lib):
    return [
        "--library-crates", "core,os,access,heap,global,alloc,std",
        f"core={lib}/core/src/lib.rt", f"os={lib}/os/src/lib.rt,core",
        f"access={lib}/access/src/lib.rt,core,os", f"heap={lib}/heap/src/lib.rt,core,access,os",
        f"global={lib}/global/src/lib.rt,core", f"alloc={lib}/alloc/src/lib.rt,core,global",
        f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
    ]


def build(compiler, lib, crate_rs, output, flags, new_api):
    feature = ["--feature", "unicode_ab/new_api"] if new_api else []
    subprocess.run(
        [compiler, "build", "--unproved", *flags, *feature, "--crate-name", "unicode_ab", "--output", str(output),
         *library_args(lib), f"cascabel_unicode={crate_rs},core,std",
         f"unicode_ab={HERE / 'ab.rs'},core,std,cascabel_unicode"],
        check=True, stdout=subprocess.DEVNULL)


def run(binary, corpus, args, cpu=None):
    command = [str(binary), *args]
    if cpu is not None:
        command = ["taskset", "-c", str(cpu), *command]
    with open(corpus, "rb") as f:
        done = subprocess.run(command, stdin=f, stdout=subprocess.PIPE)
    if done.returncode != 0:
        raise SystemExit(f"{binary.name} {' '.join(args)} < {corpus.name}: exit {done.returncode}")
    return done.stdout


def digests(data):
    """{(item, function): sha256 hex} of an ab.rs dump."""
    records, i = {}, 0
    while i < len(data):
        nl = data.index(b"\n", i)
        index, name, length = data[i:nl].decode().split(" ")
        start = nl + 1
        end = start + int(length)
        if data[end:end + 1] != b"\n":
            raise SystemExit("malformed dump")
        records[(int(index), name)] = hashlib.sha256(data[start:end]).hexdigest()
        i = end + 1
    return records


def cpython_check(records, items, label):
    sha = lambda s: hashlib.sha256(s.encode()).hexdigest()
    checked = 0
    for i, text in enumerate(items):
        want = {"nfkc": unicodedata.normalize("NFKC", text), "casefold": text.casefold(),
                "nfc": unicodedata.normalize("NFC", text), "nfd": unicodedata.normalize("NFD", text),
                "nfkd": unicodedata.normalize("NFKD", text)}
        want["nfkc_then_casefold"] = want["nfkc"].casefold()
        for name, value in want.items():
            if (i, name) in records:
                if records[(i, name)] != sha(value):
                    raise SystemExit(f"{label}: item {i} {name} differs from CPython")
                checked += 1
    return checked


def check_parity(per, items, label):
    """Check every build of every tree against CPython, then require equal digests for every
    function two builds share. PER maps (tree, build) to the digests of its dump. Returns the
    records checked against CPython per build and the number of record pairs compared."""
    checked = {f"{name}.{b}": cpython_check(records, items, f"{name}.{b} {label}")
               for (name, b), records in per.items()}
    compared = 0
    for (name, b), records in per.items():
        for (other, ob), other_records in per.items():
            if (other, ob) <= (name, b):
                continue
            common = set(records) & set(other_records)
            for key in sorted(common):
                if records[key] != other_records[key]:
                    raise SystemExit(f"parity: {label} item {key[0]} {key[1]}: {name}.{b} differs from {other}.{ob}")
            compared += len(common)
    return checked, compared


def loadavg():
    return list(os.getloadavg())


def percentile(sorted_values, p):
    rank = (len(sorted_values) * p + 99) // 100
    return sorted_values[max(rank, 1) - 1]


def spread(values):
    return {"min": min(values), "median": statistics.median(values), "max": max(values)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("out")
    parser.add_argument("trees", nargs="+")
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument("--cpu", type=int, default=7)
    parser.add_argument("--max-load", type=float, default=4.0)
    parser.add_argument("--short-reps", type=int, default=10)
    parser.add_argument("--long-reps", type=int, default=3)
    parser.add_argument("--builds", default="dev,O3")
    parser.add_argument("--long-bytes", type=int, default=1 << 20)
    parser.add_argument("--quick", action="store_true", help="short corpora only (for a trial)")
    args = parser.parse_args()
    out = Path(args.out).resolve()
    fresh.new_dir(out)
    trees = []
    for spec in args.trees:
        name, _, path = spec.partition("=")
        trees.append((name, Path(path).resolve()))
    if len(trees) < 2 or len({n for n, _ in trees}) != len(trees):
        raise SystemExit("give at least two trees with distinct names")
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    builds = [b for b in args.builds.split(",") if b]
    env = {"python": sys.version, "unidata_version": unicodedata.unidata_version, "cpu": args.cpu,
           "max_load": args.max_load, "rounds": args.rounds, "short_reps": args.short_reps,
           "long_reps": args.long_reps, "builds": builds, "trees": {n: str(p) for n, p in trees},
           "tree_order": [n for n, _ in trees],
           "nproc": os.cpu_count(), "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
           "loadavg_start": loadavg()}
    subprocess.run([sys.executable, "-I", str(HERE / "short_corpus.py"), str(out / "corpus-short")], check=True)
    corpora = {("short", c): out / "corpus-short" / f"{c}.txt" for c in SHORT}
    if not args.quick:
        subprocess.run([sys.executable, "-I", str(HERE / "corpus.py"), str(out / "corpus-long"), str(args.long_bytes)],
                       check=True)
        corpora.update({("long", c): out / "corpus-long" / f"{c}.txt" for c in LONG})
        subprocess.run([sys.executable, "-I", str(HERE / "corpus.py"), "--scripts", str(out / "corpus-scripts"),
                        str(args.long_bytes)], check=True)
        corpora.update({("long", c): out / "corpus-scripts" / f"{c}.txt" for c in SCRIPTS})
    binaries, has_new = {}, {}
    for name, path in trees:
        gen = out / f"gen-{name}"
        subprocess.run([sys.executable, "-I", str(path / "generate.py"), str(gen)], check=True,
                       stdout=subprocess.DEVNULL)
        has_new[name] = "pub fn bounded(" in (gen / "lib.rs").read_text()
        for b in builds:
            binary = out / f"unicode_ab-{name}.{b}"
            build(compiler, lib, gen / "lib.rs", binary, ["-O3"] if b == "O3" else [], has_new[name])
            binaries[(name, b)] = binary
    env["has_new_api"] = has_new
    env["binary_bytes"] = {f"{n}.{b}": p.stat().st_size for (n, b), p in binaries.items()}

    # 1. Parity.
    parity = {}
    for (shape, cname), corpus in corpora.items():
        text = corpus.read_text(encoding="utf-8")
        items = [text] if shape == "long" else text.split("\n")[:-1]
        per = {}
        for (name, b), binary in binaries.items():
            records = digests(run(binary, corpus, ["dump", "whole" if shape == "long" else "items"]))
            per[(name, b)] = records
        checked, compared = check_parity(per, items, f"{shape}/{cname}")
        parity[f"{shape}/{cname}"] = {
            "items": len(items), "cpython_records_checked": checked, "record_pairs_compared": compared,
            "functions": {f"{n}.{b}": sorted({k[1] for k in r}) for (n, b), r in per.items()},
            "digests": {f"{n}.{b}": {f"{k[0]} {k[1]}": v for k, v in sorted(r.items())} for (n, b), r in per.items()},
        }
        print(f"parity {shape}/{cname}: {len(items)} items, {compared} record pairs equal, CPython checks per build "
              + ", ".join(f"{k} {v}" for k, v in checked.items()), flush=True)
    fresh.new_file(out / "parity.json", json.dumps(parity, indent=1, sort_keys=True))

    # 2. Timing.
    configs = []
    for b in builds:
        for (shape, cname), corpus in corpora.items():
            modes = (OLD_MODES if shape == "short" else LONG_OLD_MODES)[:]
            if any(has_new.values()):
                modes += NEW_MODES if shape == "short" else LONG_NEW_MODES
            if shape == "long" and cname == "worst_fdfa":
                modes = [m for m in modes if m in ("nfkc", "bounded_nfkc", "bounded_nfkc_refuse", "nfc")]
            for mode in modes:
                configs.append((b, shape, cname, mode))
    names = [n for n, _ in trees]
    rounds_file = out / "rounds.jsonl"
    fresh.check_new(rounds_file)
    with open(rounds_file, "x") as log:
        for r in range(args.rounds):
            order = names[r % len(names):] + names[:r % len(names)]
            before = loadavg()
            started = time.time()
            results = []
            for (b, shape, cname, mode) in configs:
                reps = args.short_reps if shape == "short" else args.long_reps
                for name in order:
                    if mode in NEW_MODES and not has_new[name]:
                        continue
                    data = run(binaries[(name, b)], corpora[(shape, cname)],
                               [mode, str(reps), "whole" if shape == "long" else "items"], cpu=args.cpu)
                    lines = data.decode().split("\n")
                    _, items, _, n, total, p50, p95, lo, hi, hwm = lines[0].split()
                    samples = [int(x) for x in lines[1:] if x]
                    if len(samples) != int(n):
                        raise SystemExit("sample count mismatch")
                    results.append({"tree": name, "build": b, "shape": shape, "corpus": cname, "mode": mode,
                                    "out": int(total), "p50_ns": int(p50), "p95_ns": int(p95), "hwm_kib": int(hwm),
                                    "samples": samples})
            after = loadavg()
            flagged = max(before[0], after[0]) > args.max_load
            log.write(json.dumps({"round": r, "order": order, "loadavg_before": before, "loadavg_after": after,
                                  "seconds": round(time.time() - started, 1), "flagged": flagged,
                                  "results": results}) + "\n")
            log.flush()
            print(f"round {r}: order {' '.join(order)}, load {before[0]:.2f} -> {after[0]:.2f}"
                  f"{' FLAGGED' if flagged else ''}, {time.time() - started:.0f} s", flush=True)
    env["loadavg_end"] = loadavg()
    env["finished"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    fresh.new_file(out / "environment.json", json.dumps(env, indent=1, sort_keys=True))
    subprocess.run([sys.executable, "-I", str(HERE / "ab_summary.py"), str(out)], check=True)


if __name__ == "__main__":
    main()
