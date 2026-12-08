#!/usr/bin/env bash
# Run s1-bench for every candidate model, unconstrained and under the reference
# limits (4 cores, 8 GB), and write one JSON line per run to eval-data/bench.v1.jsonl.
# Each line is tagged with "limits" and "pairs" so the report can tell runs apart.
set -euo pipefail

cd "$(dirname "$0")/../.."
cargo build --release -p skillvolution-system1 --example s1-bench

BIN=target/release/examples/s1-bench
ITEMS=eval-data/items.json
OUT=eval-data/bench.v1.jsonl
: > "$OUT"

# usage: run <limits|none> <model> <pairs>
run() {
    local limits=$1 model=$2 pairs=$3 line
    if [ "$limits" = limited ]; then
        line=$(RAYON_NUM_THREADS=4 systemd-run --user --scope --quiet -p MemoryMax=8G \
            taskset -c 0-3 "$BIN" --model "$model" --items "$ITEMS" --pairs "$pairs" --threads 4)
    else
        line=$("$BIN" --model "$model" --items "$ITEMS" --pairs "$pairs" --threads 4)
    fi
    echo "$line" | python3 -I -c 'import json,sys; d=json.loads(sys.stdin.read()); d.update(limits=sys.argv[1], pairs=int(sys.argv[2])); print(json.dumps(d))' "$limits" "$pairs" | tee -a "$OUT"
}

for limits in limited none; do
    for model in e5 granite; do run "$limits" "$model" 25; done
    for pairs in 25 15 10; do run "$limits" gte "$pairs"; done
    run "$limits" qwen3 25
done
