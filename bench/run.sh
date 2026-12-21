#!/usr/bin/env bash
# Gateway overhead: Rust vs Python, same mock provider, same load.
#
# 1. Load the mock provider directly (the floor).
# 2. Load it through the Rust gateway.
# 3. Load it through the Python gateway (FastAPI + uvicorn, 2 workers).
# Overhead = gateway latency minus direct latency. Memory = resident set size
# of the gateway process(es) right after the load.
#
#   bench/run.sh [concurrency] [seconds]
set -euo pipefail
cd "$(dirname "$0")/.."

CONC=${1:-32}
SECS=${2:-15}
BIN=target/release
PY=${PYTHON:-bench/.venv/bin/python}
OUT=bench/raw
mkdir -p "$OUT"
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; wait 2>/dev/null || true; }
trap cleanup EXIT

wait_up() { for _ in $(seq 100); do curl -sf "$1" >/dev/null && return 0; sleep 0.1; done; echo "not up: $1"; exit 1; }
rss_kb() { local t=0; for p in "$@"; do t=$((t + $(awk '/VmRSS/{print $2}' /proc/"$p"/status))); done; echo "$t"; }

MOCK_LISTEN=127.0.0.1:9001 "$BIN/mock-llm" 2>/dev/null & pids+=($!)
wait_up http://127.0.0.1:9001/healthz

echo "direct: mock provider, $CONC clients, ${SECS}s"
"$BIN/loadgen" http://127.0.0.1:9001/v1/chat/completions "$CONC" "$SECS" > "$OUT/direct.json"

echo "rust gateway"
RUST_LOG=warn "$BIN/agent-gateway" bench/gateway.bench.toml & gw=$!; pids+=($gw)
wait_up http://127.0.0.1:8080/healthz
"$BIN/loadgen" http://127.0.0.1:8080/v1/chat/completions "$CONC" "$SECS" bench-key > "$OUT/rust.json"
echo "{\"rss_kb\": $(rss_kb "$gw")}" > "$OUT/rust_mem.json"
kill "$gw"

echo "python gateway (uvicorn, 2 workers)"
GATEWAY_CONFIG=bench/gateway.bench.toml "$PY" -m uvicorn bench.py_gateway:app \
  --port 8090 --workers 2 --log-level error --no-access-log & py=$!; pids+=($py)
wait_up http://127.0.0.1:8090/healthz
"$BIN/loadgen" http://127.0.0.1:8090/v1/chat/completions "$CONC" "$SECS" bench-key > "$OUT/python.json"
echo "{\"rss_kb\": $(rss_kb "$py" $(pgrep -P "$py" | tr '\n' ' '))}" > "$OUT/python_mem.json"

"$PY" bench/summarise.py "$CONC" "$SECS"
