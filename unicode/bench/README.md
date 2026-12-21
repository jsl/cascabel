# Unicode adapter measurements

Measures generated table size, benchmark binary size, throughput and peak RSS, for this tree and
for a baseline `unicode/` folder, with the same script and the same corpus.

| File | Role |
| --- | --- |
| `fresh.py` | Creates every output directory or file only when it does not exist yet (exit 2 otherwise, nothing changed); used by every writer below. |
| `corpus.py` | Writes the synthetic corpora (fixed seed): `ascii`, `latin`, `mixed` (1 MiB each), plus two worst cases: `worst_fdfa` (U+FDFA repeated, the most scalars per input byte) and `marks` (one base letter and one long run of combining marks). With `--scripts` it writes instead `cjk`, `fullwidth` and `math_alnum` (1 MiB each, scalars drawn uniformly from CJK Unified Ideographs, Halfwidth and Fullwidth Forms U+FF01..U+FF5E and Mathematical Alphanumeric Symbols), which `ab.py` uses. |
| `bench.rs` | Uses only the APIs that existed at the baseline (`nfkc`, `nfkc_then_casefold`, `casefold`), so it builds against both trees. Its binary is the one used for the binary size delta. |
| `bench_new.rs` | `nfc`, `bounded` (all four transforms) and `bounded_utf8`. Built only when the library exports `bounded`. |
| `measure.py` | Generates the tables, builds both benchmarks (dev and `-O3`), runs every corpus and mode in fresh processes and writes `measurements.json`. Every output length is checked against CPython `unicodedata`. |
| `run.sh` | Measures the baseline and this tree alternately, several rounds each, into a new directory per run (`UNICODE_BENCH_OUT`, refused if it exists, or a new `unicode-measure-TIME-PID`). |
| `summarize.py` | Pools the rounds into one comparison JSON. |
| `bench_grapheme.rs` | The optional grapheme crate: count, both iterators, `text_lengths`, `bounded_text_lengths_utf8` and the cursor at every 64th offset. |
| `short_corpus.py` | Writes the short-input corpora (fixed seed): `ascii`, `names`, `marks`, `mixed`, 256 items each, one per line, 2 to 403 bytes: synthetic personal names and form fields. |
| `bench_short.rs` | Old API only (builds against both trees). Times each item's calls (p50/p95 per call) and dumps every old-API function's output on every item for byte parity. |
| `bench_short_new.rs` | `nfc`, `bounded` (all four transforms, one fixed form limit) and `bounded_utf8`, timed and dumped the same way. Built only when the library exports `bounded`. |
| `measure_short.py` | For one tree: generates, builds both short benchmarks (dev and `-O3`), checks the dumps against CPython and each other, runs every corpus, mode and batch size in fresh processes and writes `measurements-short.json` with p50/p95 (per run, pooled, per length band), peak RSS and the per-call input, output and computed scratch bytes. |
| `run_short.sh` | Measures the baseline and this tree alternately, then runs `compare_short.py`. |
| `compare_short.py` | Checks that every old-API dump of the current tree is byte-identical to the baseline's and pools the rounds into `summary-short.json`. Exits non-zero on any difference. |
| `bench_short_caseless.rs` | The caseless matching functions (keys, bounded keys, matches of equal and of unequal items; with the feature `nfkc_casefold` also the identifier modes) and `nfkc_then_casefold` for comparison, timed like `bench_short_new.rs`. |
| `measure_short_caseless.py` | For this tree: generates (with a UCD directory also the NFKC_CF tables), builds `bench_short_caseless.rs` (dev and `-O3`), checks every mode's total output against CPython, and runs every corpus and mode with the timing and memory reading of `measure_short.py`. Writes `measurements-short-caseless.json`. See USAGE.md, Caseless measurements. |
| `bench_word.rs` | The optional word crate: both iterators, `words`, `word_count`, `word_counts`, `bounded_word_counts_utf8` and the cursor at every 64th offset. |
| `measure_word.py` | Generates the word crate, builds `bench_word.rs`, two size probes and `bench.rs` (dev and `-O3`), runs every corpus and mode (plus fixed `prose` and `emoji` corpora) and writes `measurements-word.json`. The segment modes and the word modes must agree. See USAGE.md, Word measurements. |
| `measure_grapheme.py` | Generates both crates, builds `bench_grapheme.rs`, two size probes and `bench.rs` (dev and `-O3`), runs every corpus and mode (plus a fixed `emoji` corpus) and writes `measurements-grapheme.json`. The grapheme modes must agree with each other. See USAGE.md, Grapheme measurements. |
| `ab.rs` | Paired benchmark and parity dump for `ab.py`: per-call samples (p50/p95) and the process's own VmHWM for the old API, and with the feature `new_api` for `nfc`, `nfd`, `nfkd`, `bounded` (successful and refused early), `bounded_utf8`, the caseless keys and `decimal_digit_value`; `dump` writes every function's output on every item, bounded calls at several output limits included. Short corpora item by item, MiB-scale corpora whole. |
| `ab.py` | Alternating comparison of two or more trees in one session: byte parity of every function first (SHA-256 per record, and NFC/NFKC/NFD/NFKD/case folding against CPython in every build of every tree), then ROUNDS rounds in which every configuration runs once per tree, back to back, in an order that rotates each round, each run a fresh process pinned with `taskset`; the load average is read before and after each round and a round above `--max-load` is flagged and left out. Writes a new directory. |
| `ab_summary.py` | Pools the kept rounds of an `ab.py` run into `summary.json` and `summary.txt`: per configuration and tree n, p50, p95, the per-round p50 spread, VmHWM, and ratios to the first tree with the per-round paired ratios. With a load argument, or `--reference TREE` (ratios to TREE), it writes a separately named summary. |
| `cursor.rs` | Stepping through every grapheme cluster and word boundary after offset 1: `next_grapheme_boundary` / `next_word_boundary` once per boundary against the cursors `grapheme_boundaries_from` / `word_boundaries_from`, on Regional_Indicator runs, emoji with marks, Latin prose and Devanagari conjuncts; every way must visit the iterator's boundaries. |
| `cursor.py` | Generates the 15.0.0 (and, with `UNICODE_UPGRADE_UCD_DIR`, the 18.0.0) grapheme and word crates, builds `cursor.rs` (dev and `-O3`), runs each kind and size pinned with `taskset`, the four ways alternating by round, and writes `cursor.json` and `cursor.txt` (medians, spread, next/cursor ratio, load average per run) to a new directory. |

## Running

```sh
export CASCABEL_SCRATCH=...   # disk-backed, never a tmpfs
export TMPDIR="$CASCABEL_SCRATCH/tmp"
export RATTLE=... RATTLE_CHECKOUT=...
git archive <base-commit> unicode | tar -x -C "$CASCABEL_SCRATCH/baseline"
bash unicode/bench/run.sh "$CASCABEL_SCRATCH/baseline/unicode" 3 5 2   # REPS RUNS ROUNDS
# run.sh prints "bench: writing DIR", a new directory for this run (or set UNICODE_BENCH_OUT)
python3 -I unicode/bench/summarize.py DIR DIR/summary.json
```

No benchmark output is ever replaced: every writer here refuses an existing output directory or
file with exit 2 and changes nothing (`fresh.py`; `tests/bench_refusal.py` checks all fourteen).

Short inputs (see USAGE.md, Short inputs):

```sh
bash unicode/bench/run_short.sh "$CASCABEL_SCRATCH/baseline/unicode" 10 5 2 1,16   # REPS RUNS ROUNDS BATCHES
```

Caseless matching on the short-input corpora (see USAGE.md, Caseless measurements):

```sh
run_dir="$CASCABEL_SCRATCH/caseless-bench-$(date -u +%Y%m%dT%H%M%SZ)"   # new for every run
python3 -I unicode/bench/short_corpus.py "$run_dir/corpus"
python3 -I unicode/bench/measure_short_caseless.py unicode "$run_dir/run" \
    "$run_dir/corpus" 10 5 1 "$UNICODE_UCD_DIR"   # REPS RUNS BATCHES [UCD_DIR]
```

## Reading the numbers

- Peak RSS is `ru_maxrss` of the benchmark process from `getrusage(RUSAGE_CHILDREN)`, read in a
  fresh Python process per run. It is the peak of the whole process: runtime, the input buffer,
  the read buffers freed again, the transform's scratch and its output.
- On Linux, `ru_maxrss` of a child also carries the peak of the process that forked it (here a
  fresh Python of about 10 to 12 MiB), so `measure.py` and `measure_grapheme.py` cannot show a
  peak below that, and their floors are mostly the Python. The short benchmarks print their own
  `VmHWM` from `/proc/self/status`, which starts at zero at exec; compare those.
- The `read` mode only reads the input. Its throughput means nothing; its peak RSS is the floor.
- On `ascii`, `nfkc`, `nfc` and the bounded NFC/NFKC modes take the ASCII fast path: the input is
  checked with `is_ascii` and copied. Their throughput measures a copy, not normalization.
- Throughput depends on host load. `run.sh` alternates the trees to spread drift over both, and
  `measurements.json` records the load average at start and end; compare medians, and treat
  differences inside the min to max spread as noise.

## The intermediate allocation bound of `bounded`

`src/lib.rs` documents it: a normalizing transform allocates one scratch vector of exactly D
entries of 16 bytes, where D is the number of decomposed scalars and
D <= `MAX_SCALARS_PER_INPUT_BYTE` (6) x `max_input_bytes` and D <= 4 x `max_output_bytes` (a
larger D is refused before the scratch exists); the output is allocated once, after its length is
checked against `max_output_bytes`. `worst_fdfa` reaches D = 6 x input bytes (U+FDFA:
3 bytes, 18 scalars under NFKD). `measure.py` records, for that corpus, peak RSS against the
`read` floor plus 96 bytes per input byte plus the output bytes (the check), and peak RSS above
the empty-input floor next to the exact scratch size. The second is not a pass or fail: the
scratch can reuse pages already resident at the floor, so it can come out below the scratch. The
`bounded_nfkc_refuse` mode sets `max_output_bytes` to 0, so it is refused before the scratch is
allocated and its peak should stay near the floor (tests/alloc.py checks this and a 65,536-byte
output limit as a test, plus refusals after the early check, which do allocate the scratch). This
is an empirical check on one input, not a proof of the bound.
