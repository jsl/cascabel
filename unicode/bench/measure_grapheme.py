"""Measure the optional grapheme crate: table bytes, binary bytes, throughput and peak RSS.

Usage (with RATTLE and RATTLE_CHECKOUT set, on disk-backed storage; never a tmpfs):
  python3 -I measure_grapheme.py UNICODE_DIR OUT_DIR CORPUS_DIR UCD_DIR [REPS] [RUNS]

UNICODE_DIR is a unicode/ folder with generate_grapheme.py. CORPUS_DIR holds the corpora written
by corpus.py; this script adds `emoji.txt` (ZWJ sequences, flags, modifiers, keycaps, about
1 MiB, fixed) in OUT_DIR/corpus-extra. UCD_DIR holds the two pinned property files.

- Throughput and peak RSS: every corpus and mode of bench_grapheme.rs, RUNS fresh processes of
  REPS repetitions, dev and -O3 builds (run_once from measure.py). The grapheme modes must agree
  with each other, and `scalars` with Python's count of scalars; a mismatch stops the script.
  Iteration allocates nothing, so each mode's peak RSS is reported next to the `read` floor.
  `next_every_64` is skipped on `marks` (one cluster of about 1 MiB), where repeated cursor calls
  are quadratic by design; the JSON has no entry for it there.
- Binary size delta: two probe programs that read standard input and print one number, the
  UTF-8 length (`probe_base`) or `grapheme_count` (`probe_grapheme`), built the same way. Their
  difference is what using the grapheme crate adds to a binary, code and table together.
- The binary of bench.rs (transforms only, generate.py output only) is built too, to show that
  consumers who do not use graphemes build the same binary as before.
"""

import json
import os
import importlib.util
from pathlib import Path
import random
import subprocess
import sys

_fresh_spec = importlib.util.spec_from_file_location("bench_fresh", Path(__file__).resolve().parent / "fresh.py")
fresh = importlib.util.module_from_spec(_fresh_spec)
sys.dont_write_bytecode = True  # loading fresh.py must leave no __pycache__ in the tree
_fresh_spec.loader.exec_module(fresh)

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True  # importing measure.py must leave no __pycache__ in the tree
sys.path.insert(0, str(HERE))
from measure import library_args, run_once, spread  # noqa: E402

MODES = ["read", "scalars", "count", "boundaries", "clusters", "lengths", "bounded_utf8", "next_every_64"]
EMOJI = ["\U0001f469\u200d\U0001f4bb ", "\U0001f468\u200d\U0001f469\u200d\U0001f467 ", "\U0001f44d\U0001f3fd ",
         "\U0001f1fa\U0001f1f8", "\U0001f1e9\U0001f1ea", "1\ufe0f\u20e3 ", "\u2764\ufe0f ", "a\u200db ",
         "\U0001f642 ", "Jose\u0301 "]
PROBE_BASE = """use std::io::Read;
fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    println!("{}", text.len());
}
"""
PROBE_GRAPHEME = """use std::io::Read;
fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    println!("{}", cascabel_unicode_grapheme::grapheme_count(&text));
}
"""


def build(compiler, lib, crates, name, source, output, flags):
    deps = ",".join(["core", "std", *[c.split("=")[0] for c in crates]])
    subprocess.run([compiler, "build", "--unproved", *flags, "--crate-name", name, "--output", str(output),
                    *library_args(lib), *[f"{c},core,std" for c in crates], f"{name}={source},{deps}"],
                   check=True, stdout=subprocess.DEVNULL)


def main():
    unicode_dir, out, corpus_dir, ucd = (Path(a).resolve() for a in sys.argv[1:5])
    fresh.new_dir(out)
    reps = int(sys.argv[5]) if len(sys.argv) > 5 else 3
    runs = int(sys.argv[6]) if len(sys.argv) > 6 else 5
    compiler = os.environ.get("RATTLE") or f"{os.environ['RATTLE_CHECKOUT']}/build/rattle"
    lib = os.environ.get("RATTLE_LIBRARY") or f"{os.environ['RATTLE_CHECKOUT']}/library"
    gen = out / "gen"
    subprocess.run([sys.executable, str(unicode_dir / "generate.py"), str(gen)], check=True)
    subprocess.run([sys.executable, str(unicode_dir / "generate_grapheme.py"), str(gen), str(ucd)], check=True)
    extra = out / "corpus-extra"
    extra.mkdir(parents=True, exist_ok=True)
    rng = random.Random(20261220)
    parts, length = [], 0
    while length < 1 << 20:
        piece = rng.choice(EMOJI)
        parts.append(piece)
        length += len(piece.encode())
    (extra / "emoji.txt").write_bytes("".join(parts).encode())
    corpora = sorted(corpus_dir.glob("*.txt")) + [extra / "emoji.txt"]
    for name, text in [("probe_base.rs", PROBE_BASE), ("probe_grapheme.rs", PROBE_GRAPHEME)]:
        (out / name).write_text(text)
    grapheme_crate = f"cascabel_unicode_grapheme={gen}/grapheme.rs"
    result = {"grapheme_table_bytes": (gen / "grapheme.txt").stat().st_size, "reps_per_run": reps, "runs": runs,
              "loadavg_start": os.getloadavg(), "builds": {}}
    for label, flags in [("dev", []), ("O3", ["-O3"])]:
        entry = {"runs": {}}
        sizes = {}
        for name, source, crates in [
            ("grapheme_bench", HERE / "bench_grapheme.rs", [grapheme_crate]),
            ("probe_base", out / "probe_base.rs", []),
            ("probe_grapheme", out / "probe_grapheme.rs", [grapheme_crate]),
            ("unicode_bench", HERE / "bench.rs", [f"cascabel_unicode={gen}/lib.rs"]),
        ]:
            binary = out / f"{name}.{label}"
            build(compiler, lib, crates, name, source, binary, flags)
            sizes[name] = binary.stat().st_size
        entry["binary_bytes"] = sizes
        entry["probe_delta_bytes"] = sizes["probe_grapheme"] - sizes["probe_base"]
        binary = out / f"grapheme_bench.{label}"
        for corpus in corpora:
            text = corpus.read_text(encoding="utf-8")
            per_mode = {}
            for mode in MODES:
                if mode == "next_every_64" and corpus.stem == "marks":
                    # One cluster of about 1 MiB: each call reads back and forward through it, so
                    # 16,384 calls cost time quadratic in its length (documented in grapheme.rs).
                    continue
                samples = [run_once(binary, corpus, mode, reps) for _ in range(runs)]
                outs = {s["bytes_out"] for s in samples}
                if len(outs) != 1:
                    raise SystemExit(f"{corpus.name} {mode}: results differ between runs: {sorted(outs)}")
                per_mode[mode] = {"result": outs.pop(), "mib_per_s": spread([s["mib_per_s"] for s in samples]),
                                  "peak_rss_kib": spread([s["peak_rss_kib"] for s in samples])}
            counts = {per_mode[m]["result"] for m in ("count", "boundaries", "clusters", "lengths", "bounded_utf8")}
            if len(counts) != 1:
                raise SystemExit(f"{corpus.name}: grapheme modes disagree: {counts}")
            if per_mode["scalars"]["result"] != len(text) or per_mode["read"]["result"] != len(text.encode()):
                raise SystemExit(f"{corpus.name}: scalar or byte count differs from Python")
            floor = per_mode["read"]["peak_rss_kib"]["max"]
            for mode in per_mode:
                per_mode[mode]["peak_minus_read_floor_kib"] = per_mode[mode]["peak_rss_kib"]["max"] - floor
            per_mode["lengths_triple"] = {"utf8_bytes": len(text.encode()), "scalars": len(text),
                                          "graphemes": per_mode["count"]["result"]}
            entry["runs"][corpus.stem] = per_mode
            print(f"{label} {corpus.stem}: " + ", ".join(
                f"{m} {per_mode[m]['mib_per_s']['median']:.1f} MiB/s (+{per_mode[m]['peak_minus_read_floor_kib']} KiB)"
                for m in MODES if m != "read" and m in per_mode) + f"; lengths {per_mode['lengths_triple']}", flush=True)
        result["builds"][label] = entry
        print(label, "binary bytes", json.dumps(sizes, sort_keys=True), "probe delta", entry["probe_delta_bytes"])
    result["loadavg_end"] = os.getloadavg()
    (out / "measurements-grapheme.json").write_text(json.dumps(result, indent=1, sort_keys=True))
    print("grapheme table bytes", result["grapheme_table_bytes"])


if __name__ == "__main__":
    main()
