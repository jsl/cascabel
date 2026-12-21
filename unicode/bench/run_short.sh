#!/usr/bin/env bash
# Short-input latency, peak memory and old-API byte parity: this tree against a baseline unicode/
# folder, with the same scripts and corpus.
#   bash unicode/bench/run_short.sh BASELINE_UNICODE_DIR [REPS] [RUNS] [ROUNDS] [BATCHES]
# BASELINE_UNICODE_DIR is a unicode/ folder exported from the base commit, for example
#   git archive <base> unicode | tar -x -C "$CASCABEL_SCRATCH/baseline"
# Needs RATTLE (or RATTLE_CHECKOUT) and CASCABEL_SCRATCH on disk-backed storage. The trees are
# measured alternately, ROUNDS times each. Each round writes
# $UNICODE_BENCH_OUT (default: a new $CASCABEL_SCRATCH/unicode-measure-short-TIME-PID)/
# {baseline,current}-N/measurements-short.json and the
# dumps; compare_short.py then checks byte parity and writes the summary.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
baseline=$(cd "${1:?baseline unicode/ folder}" && pwd)
reps=${2:-10}
runs=${3:-5}
rounds=${4:-2}
batches=${5:-1,16}
scratch=${CASCABEL_SCRATCH:?set CASCABEL_SCRATCH to a disk-backed directory}
case "$(stat -f -c %T "$scratch")" in tmpfs|ramfs) echo "CASCABEL_SCRATCH is on $(stat -f -c %T "$scratch")" >&2; exit 2 ;; esac
# Every run writes a new directory and never replaces an earlier measurement: the default name is
# unique, and an existing UNICODE_BENCH_OUT is refused before anything runs.
out=${UNICODE_BENCH_OUT:-"$scratch/unicode-measure-short-$(date -u +%Y%m%dT%H%M%SZ)-$$"}
if [ -e "$out" ]; then
    echo "bench: $out exists; a benchmark run writes a new directory and never replaces an earlier one (choose a new name)" >&2
    exit 2
fi
mkdir -p "$out"
echo "bench: writing $out"
export PYTHONDONTWRITEBYTECODE=1
python3 -I "$here/short_corpus.py" "$out/corpus"
for round in $(seq 1 "$rounds"); do
    for tree in baseline current; do
        dir=$baseline
        [ "$tree" = current ] && dir=$(dirname "$here")
        echo "== round $round: $tree"
        python3 -I "$here/measure_short.py" "$dir" "$out/$tree-$round" "$out/corpus" "$reps" "$runs" "$batches"
    done
done
python3 -I "$here/compare_short.py" "$out" "$out/summary-short.json"
