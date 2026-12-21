"""Stepping through every boundary: next_*_boundary once per boundary against the forward cursors.

Usage (RATTLE and RATTLE_CHECKOUT set; UNICODE_UCD_DIR with the 15.0.0 files, and
UNICODE_UPGRADE_UCD_DIR with the 18.0.0 files for the 18.0.0 crates; OUT_DIR new, on disk):
  python3 -I cursor.py OUT_DIR [--rounds N] [--cpu C] [--builds dev,O3]

Generates the 15.0.0 grapheme and word crates (generate.py, generate_grapheme.py, generate_word.py)
and, with UNICODE_UPGRADE_UCD_DIR, the 18.0.0 ones (generate_ucd.py --grapheme --word), checks
their table pins, builds cursor.rs against each (dev and -O3) and runs every (kind, size) in a
fresh process pinned with taskset, reading the load average before and after each run. In each
run the four ways alternate by round (cursor.rs). Writes OUT_DIR/cursor.json and cursor.txt:
per version, build, kind, size and way the boundaries visited and the median, min and max
nanoseconds over ROUNDS, and the ratio next / cursor. Refuses an existing OUT_DIR (fresh.py).
"""

import argparse
import json
import os
import subprocess
import sys
import time
import importlib.util
from pathlib import Path

HERE = Path(__file__).resolve().parent
UNICODE = HERE.parent
_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", HERE / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True
_fresh_spec.loader.exec_module(fresh)

SIZES = {"flags": [1000, 4000, 16000], "emoji": [1000, 4000, 16000], "prose": [4000, 16000, 64000],
         "conjunct": [1000, 4000, 16000]}


def library_args(lib):
    return [
        "--library-crates", "core,os,access,heap,global,alloc,std",
        f"core={lib}/core/src/lib.rt", f"os={lib}/os/src/lib.rt,core",
        f"access={lib}/access/src/lib.rt,core,os", f"heap={lib}/heap/src/lib.rt,core,access,os",
        f"global={lib}/global/src/lib.rt,core", f"alloc={lib}/alloc/src/lib.rt,core,global",
        f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os",
    ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("out")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--cpu", type=int, default=7)
    parser.add_argument("--builds", default="dev,O3")
    args = parser.parse_args()
    out = Path(args.out).resolve()
    fresh.new_dir(out)
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    ucd = os.environ["UNICODE_UCD_DIR"]
    upgrade = os.environ.get("UNICODE_UPGRADE_UCD_DIR")
    py = [sys.executable, "-I"]
    gens = {}
    g15 = out / "gen-15.0.0"
    subprocess.run(py + [str(UNICODE / "generate.py"), str(g15)], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(py + [str(UNICODE / "generate_grapheme.py"), str(g15), ucd], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(py + [str(UNICODE / "generate_word.py"), str(g15), ucd], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["sha256sum", "-c", "--quiet", str(UNICODE / "tests/data-grapheme.sha256"),
                    str(UNICODE / "tests/data-word.sha256")], cwd=g15, check=True)
    gens["15.0.0"] = g15
    if upgrade:
        g18 = out / "gen-18.0.0"
        subprocess.run(py + [str(UNICODE / "generate_ucd.py"), "18.0.0", str(g18), upgrade, "--grapheme", "--word"],
                       check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["sha256sum", "-c", "--quiet", str(UNICODE / "versions/18.0.0/tables-grapheme.sha256"),
                        str(UNICODE / "versions/18.0.0/tables-word.sha256")], cwd=g18, check=True)
        gens["18.0.0"] = g18
    builds = [b for b in args.builds.split(",") if b]
    result = {"rounds": args.rounds, "cpu": args.cpu, "nproc": os.cpu_count(), "builds": builds,
              "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "runs": []}
    lines = ["version build kind size bytes way boundaries median_us min_us max_us next/cursor load_before load_after"]
    for version, gen in gens.items():
        for b in builds:
            binary = out / f"unicode_cursor-{version}.{b}"
            subprocess.run([compiler, "build", "--unproved", *(["-O3"] if b == "O3" else []), "--crate-name",
                            "unicode_cursor", "--output", str(binary), *library_args(lib),
                            f"cascabel_unicode_grapheme={gen / 'grapheme.rs'},core,std",
                            f"cascabel_unicode_word={gen / 'word.rs'},core,std",
                            f"unicode_cursor={HERE / 'cursor.rs'},core,std,cascabel_unicode_grapheme,cascabel_unicode_word"],
                           check=True, stdout=subprocess.DEVNULL)
            for kind, sizes in SIZES.items():
                for size in sizes:
                    before = os.getloadavg()
                    done = subprocess.run(["taskset", "-c", str(args.cpu), str(binary), kind, str(size),
                                           str(args.rounds)], stdout=subprocess.PIPE, text=True, check=True)
                    after = os.getloadavg()
                    rows = {}
                    for line in done.stdout.splitlines():
                        k, s, nbytes, way, count, med, lo, hi, rounds = line.split()
                        rows[way] = {"bytes": int(nbytes), "boundaries": int(count), "median_ns": int(med),
                                     "min_ns": int(lo), "max_ns": int(hi)}
                    result["runs"].append({"version": version, "build": b, "kind": kind, "size": size,
                                           "loadavg_before": before, "loadavg_after": after, "ways": rows})
                    for way, r in rows.items():
                        seg = way.split("_")[0]
                        ratio = ""
                        if way.endswith("_next"):
                            ratio = f"{r['median_ns'] / max(1, rows[seg + '_cursor']['median_ns']):.1f}"
                        lines.append(f"{version} {b} {kind} {size} {r['bytes']} {way} {r['boundaries']} "
                                     f"{r['median_ns'] / 1000:.1f} {r['min_ns'] / 1000:.1f} {r['max_ns'] / 1000:.1f} "
                                     f"{ratio or '-'} {before[0]:.2f} {after[0]:.2f}")
                    print("\n".join(lines[-4:]), flush=True)
    result["finished"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    fresh.new_file(out / "cursor.json", json.dumps(result, indent=1, sort_keys=True))
    fresh.new_file(out / "cursor.txt", "\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
