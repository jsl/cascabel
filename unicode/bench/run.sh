#!/usr/bin/env bash
# Measure this tree against a baseline unicode/ folder with the same script and corpus.
#   bash unicode/bench/run.sh BASELINE_UNICODE_DIR [REPS] [RUNS] [ROUNDS]
# BASELINE_UNICODE_DIR is a unicode/ folder exported from the base commit, for example
#   git archive <base> unicode | tar -x -C "$CASCABEL_SCRATCH/baseline"
# Needs RATTLE (or RATTLE_CHECKOUT) and CASCABEL_SCRATCH on disk-backed storage. The two trees
# are measured alternately, ROUNDS times each, so slow drift in host load hits both. Each round
# writes $UNICODE_BENCH_OUT (default: a new $CASCABEL_SCRATCH/unicode-measure-TIME-PID)/{baseline,current}-N/measurements.json.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
baseline=$(cd "${1:?baseline unicode/ folder}" && pwd)
reps=${2:-3}
runs=${3:-5}
rounds=${4:-2}
scratch=${CASCABEL_SCRATCH:?set CASCABEL_SCRATCH to a disk-backed directory}
case "$(stat -f -c %T "$scratch")" in tmpfs|ramfs) echo "CASCABEL_SCRATCH is on $(stat -f -c %T "$scratch")" >&2; exit 2 ;; esac
# Every run writes a new directory and never replaces an earlier measurement: the default name is
# unique, and an existing UNICODE_BENCH_OUT is refused before anything runs.
out=${UNICODE_BENCH_OUT:-"$scratch/unicode-measure-$(date -u +%Y%m%dT%H%M%SZ)-$$"}
if [ -e "$out" ]; then
    echo "bench: $out exists; a benchmark run writes a new directory and never replaces an earlier one (choose a new name)" >&2
    exit 2
fi
mkdir -p "$out"
echo "bench: writing $out"
export PYTHONDONTWRITEBYTECODE=1
python3 -I "$here/corpus.py" "$out/corpus"
for round in $(seq 1 "$rounds"); do
    for tree in baseline current; do
        dir=$baseline
        [ "$tree" = current ] && dir=$(dirname "$here")
        echo "== round $round: $tree"
        python3 -I "$here/measure.py" "$dir" "$out/$tree-$round" "$out/corpus" "$reps" "$runs"
    done
done
