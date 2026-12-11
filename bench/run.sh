#!/usr/bin/env bash
# Builds every server in release mode, checks that they answer alike, and loads each one in turn
# with wrk. The settings come from the environment; the defaults suit a quick look:
#
#   WORKERS=4      threads (or workers) for each server
#   THREADS=4      wrk threads
#   CONNECTIONS=256
#   DURATION=15    seconds of each measured round
#   WARMUP=5       seconds of load before the rounds, not measured
#   ROUNDS=3       measured rounds of each scenario; the summary shows their median
#   SERVERS="hyper monet-tokio monet-compio axum actix"
#                  monet-tokio-tls and monet-compio-tls serve HTTPS, and are built only when listed
#   SCENARIOS="plaintext json path echo"
#   HOST=127.0.0.1 PORT=39720
#
# Every run goes to results/<date>-<host>/: the machine and the versions in meta.txt, wrk's own
# output for each round, every round in rounds.csv, and the medians in summary.md.
set -euo pipefail
cd "$(dirname "$0")"

WORKERS=${WORKERS:-4}
THREADS=${THREADS:-4}
CONNECTIONS=${CONNECTIONS:-256}
DURATION=${DURATION:-15}
WARMUP=${WARMUP:-5}
ROUNDS=${ROUNDS:-3}
SERVERS=${SERVERS:-"hyper monet-tokio monet-compio axum actix"}
SCENARIOS=${SCENARIOS:-"plaintext json path echo"}
HOST=${HOST:-127.0.0.1}
PORT=${PORT:-39720}
BIN=target/bench-bin

for tool in wrk curl cargo; do
    command -v "$tool" >/dev/null || { echo "run.sh needs $tool" >&2; exit 1; }
done

echo "== building the servers"
cargo build --release -q -p bench-hyper -p bench-axum -p bench-actix -p bench-monet
mkdir -p "$BIN"
for name in hyper axum actix; do cp "target/release/bench-$name" "$BIN/$name"; done
cp target/release/bench-monet "$BIN/monet-tokio"
cargo build --release -q -p bench-monet --features compio
cp target/release/bench-monet "$BIN/monet-compio"
if [[ " $SERVERS " == *-tls\ * ]]; then
    cargo build --release -q -p bench-monet --features tls
    cp target/release/bench-monet "$BIN/monet-tokio-tls"
    cargo build --release -q -p bench-monet --features compio,tls
    cp target/release/bench-monet "$BIN/monet-compio-tls"
fi

# On Linux, the servers get the first WORKERS cores, and wrk the THREADS cores after them, so that
# the load generator doesn't take CPU from the server it measures.
server_cpus="" client_cpus=""
if [[ "$(uname)" == Linux ]] && command -v taskset >/dev/null; then
    if (( $(nproc) < WORKERS + THREADS )); then
        echo "warning: $(nproc) cores is fewer than WORKERS + THREADS; wrk shares cores with the server" >&2
    else
        server_cpus="0-$((WORKERS - 1))"
        client_cpus="$WORKERS-$((WORKERS + THREADS - 1))"
    fi
else
    echo "warning: no taskset here, so the server and wrk share cores; use Linux for numbers to publish" >&2
fi
pinned() { local cpus=$1; shift; if [[ -n "$cpus" ]]; then taskset -c "$cpus" "$@"; else "$@"; fi; }

results="results/$(date +%Y%m%d-%H%M%S)-$(hostname -s)"
mkdir -p "$results/raw"

{
    echo "date:         $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "monet:        0.3.3"
    echo "axum:         0.8.9"
    echo "actix-web:    4.21.0"
    echo "rustc:        $(rustc -V)"
    echo "profile:      release, lto = fat, codegen-units = 1"
    echo "os:           $(uname -srm)"
    if [[ "$(uname)" == Darwin ]]; then
        echo "cpu:          $(sysctl -n machdep.cpu.brand_string), $(sysctl -n hw.ncpu) cores"
    else
        echo "cpu:          $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | xargs), $(nproc) cores"
        echo "governor:     $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2>/dev/null || echo unknown)"
    fi
    echo "wrk:          $(wrk -v 2>&1 | head -1)"
    echo "settings:     WORKERS=$WORKERS THREADS=$THREADS CONNECTIONS=$CONNECTIONS DURATION=${DURATION}s WARMUP=${WARMUP}s ROUNDS=$ROUNDS"
    echo "pinning:      server ${server_cpus:-none}, wrk ${client_cpus:-none}"
    echo "address:      $HOST:$PORT"
} > "$results/meta.txt"
cat "$results/meta.txt"

path_of() {
    case $1 in
        plaintext) echo /plaintext ;;
        json) echo /json ;;
        path) echo /users/42 ;;
        echo) echo /echo ;;
        *) echo "unknown scenario: $1" >&2; exit 1 ;;
    esac
}

# The `-tls` servers serve HTTPS, with a self-signed certificate that curl is told to accept.
base_of() { if [[ $1 == *-tls ]]; then echo "https://$HOST:$PORT"; else echo "http://$HOST:$PORT"; fi; }

# Each server must give the same answers, or the comparison means nothing.
check_answers() {
    local base=$1
    [[ "$(curl -sk "$base/plaintext")" == "Hello, World!" ]] &&
    [[ "$(curl -sk "$base/json")" == '{"message":"Hello, World!"}' ]] &&
    [[ "$(curl -sk "$base/users/42")" == "user 42" ]] &&
    [[ "$(curl -sk -X POST --data-binary ping "$base/echo")" == "ping" ]]
}

# Converts a wrk duration such as 512.00us, 1.23ms or 1.02s to microseconds.
to_us() {
    awk -v t="$1" 'BEGIN {
        n = t + 0
        if (t ~ /us$/) print n; else if (t ~ /ms$/) print n * 1000;
        else if (t ~ /m$/) print n * 60000000; else print n * 1000000 }'
}

echo "server,scenario,round,requests_per_sec,p50_us,p99_us,errors" > "$results/rounds.csv"

# Stops the running server, also when the script ends early.
pid=""
stop_server() {
    [[ -n "$pid" ]] || return 0
    kill -TERM "$pid" 2>/dev/null || true
    for _ in $(seq 100); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
    kill -KILL "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=""
}
trap stop_server EXIT

for server in $SERVERS; do
    if curl -sk -o /dev/null "http://$HOST:$PORT/" || curl -sk -o /dev/null "https://$HOST:$PORT/"; then
        echo "something already answers on $HOST:$PORT; set PORT to a free port" >&2
        exit 1
    fi
    echo "== $server"
    # Started directly rather than through `pinned`, so that `$!` is the server's own PID.
    server_cmd=("$BIN/$server" --host "$HOST" --port "$PORT" --workers "$WORKERS")
    if [[ -n "$server_cpus" ]]; then
        taskset -c "$server_cpus" "${server_cmd[@]}" > "$results/raw/$server.log" 2>&1 &
    else
        "${server_cmd[@]}" > "$results/raw/$server.log" 2>&1 &
    fi
    pid=$!
    base=$(base_of "$server")
    for _ in $(seq 100); do
        curl -sk -o /dev/null "$base/plaintext" && break
        sleep 0.1
    done
    if ! check_answers "$base"; then
        echo "$server doesn't give the expected answers" >&2
        exit 1
    fi
    for scenario in $SCENARIOS; do
        url="$base$(path_of "$scenario")"
        script=()
        [[ $scenario == echo ]] && script=(-s scripts/echo.lua)
        pinned "$client_cpus" wrk -t"$THREADS" -c"$CONNECTIONS" -d"${WARMUP}s" ${script[@]+"${script[@]}"} "$url" > /dev/null
        for round in $(seq "$ROUNDS"); do
            out="$results/raw/$server-$scenario-$round.txt"
            pinned "$client_cpus" wrk -t"$THREADS" -c"$CONNECTIONS" -d"${DURATION}s" --latency \
                ${script[@]+"${script[@]}"} "$url" > "$out"
            rps=$(awk '/^Requests\/sec:/ { print $2 }' "$out")
            p50=$(to_us "$(awk '$1 == "50%" { print $2 }' "$out")")
            p99=$(to_us "$(awk '$1 == "99%" { print $2 }' "$out")")
            errors=$(awk '/Non-2xx/ { n += $NF } /Socket errors/ { gsub(",", ""); n += $4 + $6 + $8 + $10 } END { print n + 0 }' "$out")
            echo "$server,$scenario,$round,$rps,$p50,$p99,$errors" >> "$results/rounds.csv"
            printf '   %-10s round %s: %10.0f req/s   p50 %8.0f us   p99 %8.0f us   errors %s\n' \
                "$scenario" "$round" "$rps" "$p50" "$p99" "$errors"
        done
    done
    stop_server
done

# The median of each scenario's rounds, for every server, and its throughput next to hyper's.
median() { sort -g | awk '{ v[NR] = $1 } END { print v[int((NR + 1) / 2)] }'; }
{
    echo "# Results"
    echo
    echo '```'
    cat "$results/meta.txt"
    echo '```'
    for scenario in $SCENARIOS; do
        echo
        echo "## $scenario ($(path_of "$scenario"))"
        echo
        echo "| server | req/s | vs hyper | p50 | p99 | errors |"
        echo "|---|---:|---:|---:|---:|---:|"
        base=$(awk -F, -v s="$scenario" '$1 == "hyper" && $2 == s { print $4 }' "$results/rounds.csv" | median)
        for server in $SERVERS; do
            rows=$(awk -F, -v sv="$server" -v s="$scenario" '$1 == sv && $2 == s' "$results/rounds.csv")
            rps=$(cut -d, -f4 <<< "$rows" | median)
            p50=$(cut -d, -f5 <<< "$rows" | median)
            p99=$(cut -d, -f6 <<< "$rows" | median)
            errors=$(cut -d, -f7 <<< "$rows" | awk '{ n += $1 } END { print n + 0 }')
            vs=$( [[ -n "$base" ]] && awk -v a="$rps" -v b="$base" 'BEGIN { printf "%.0f%%", 100 * a / b }' || echo "-")
            printf '| %s | %.0f | %s | %.0f us | %.0f us | %s |\n' "$server" "$rps" "$vs" "$p50" "$p99" "$errors"
        done
    done
    echo
    echo "wrk keeps a fixed number of connections busy, so under overload its latencies leave out"
    echo "the time requests wait to be sent. For latency at a fixed request rate, use wrk2 or oha."
} > "$results/summary.md"

echo
cat "$results/summary.md"
