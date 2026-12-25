#!/usr/bin/env bash
# Usage: ./run.sh [seconds] [connections]
# Runs each server in turn and load-tests it with wrk on the same machine.
#
# With everything sharing all cores, wrk is the bottleneck and every server
# looks the same. Pin the server to fewer cores to make it the bottleneck:
#   SERVER_CPUS=0 WRK_CPUS=1-3 ./run.sh
set -euo pipefail
cd "$(dirname "$0")"
SECONDS_PER_RUN="${1:-10}"
CONNECTIONS="${2:-64}"
URL=http://127.0.0.1:3000
SERVER_CPUS="${SERVER_CPUS:-}"
WRK_CPUS="${WRK_CPUS:-}"
# Command prefixes (arrays, so the server is started directly and $! is its pid).
server_pin=(); wrk_pin=()
[ -n "$SERVER_CPUS" ] && server_pin=(taskset -c "$SERVER_CPUS")
[ -n "$WRK_CPUS" ] && wrk_pin=(taskset -c "$WRK_CPUS")

cargo build --release --quiet

for server in axum core framework; do
    "${server_pin[@]}" ./target/release/"$server" >/dev/null 2>&1 &
    pid=$!
    sleep 1
    kill -0 "$pid" 2>/dev/null || { echo "$server failed to start (is port 3000 in use?)" >&2; exit 1; }
    "${wrk_pin[@]}" wrk -t2 -c"$CONNECTIONS" -d2s "$URL/plaintext" >/dev/null   # warm up
    for scenario in "plaintext|$URL/plaintext|" "path+json|$URL/users/42|" "json-body|$URL/echo|-s echo.lua"; do
        IFS='|' read -r name url extra <<<"$scenario"
        out=$("${wrk_pin[@]}" wrk -t2 -c"$CONNECTIONS" -d"${SECONDS_PER_RUN}s" --latency $extra "$url")
        rps=$(awk '/Requests\/sec/ {print $2}' <<<"$out")
        p50=$(awk '$1=="50%" {print $2}' <<<"$out")
        p99=$(awk '$1=="99%" {print $2}' <<<"$out")
        errors=$(grep -E 'Non-2xx|Socket errors' <<<"$out" || true)
        printf '%-10s %-10s %12s req/s   p50 %8s   p99 %8s  %s\n' "$server" "$name" "$rps" "$p50" "$p99" "$errors"
    done
    kill "$pid"
    wait "$pid" 2>/dev/null || true
done
