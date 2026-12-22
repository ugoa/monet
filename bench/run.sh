#!/usr/bin/env bash
# Builds every server in release mode, checks that they answer alike, and loads each one in turn
# with wrk.
#
#   ./run.sh                     on Linux: in a container, unless this machine runs Linux
#   ./run.sh --platform native   on this machine, whatever it runs
#
# On Linux, monet runs on tokio, on compio with epoll, and on compio with io_uring, and ntex runs on
# tokio and on its own runtime with io_uring. The io_uring servers are left out with a warning where
# io_uring isn't available.
#
# The settings come from the environment; the defaults suit a quick look:
#
#   WORKERS=4      threads (or workers) for each server
#   THREADS=4      wrk threads
#   CONNECTIONS=256
#   DURATION=15    seconds of each measured round
#   WARMUP=5       seconds of load before the rounds, not measured
#   ROUNDS=3       measured rounds of each scenario; the summary shows their median
#   SERVERS="hyper monet-tokio monet-compio-epoll monet-compio-io-uring axum actix salvo poem
#            ntex-tokio ntex-io-uring"
#                  on macOS with --platform native, monet-compio takes the place of the two
#                  compio servers, and ntex-io-uring is left out.
#                  monet-tokio-tls and monet-compio-tls serve HTTPS, and are built only when listed
#   SCENARIOS="plaintext json path echo"
#   HOST=127.0.0.1 PORT=39720
#
# Every run goes to results/<local date and time>/: the machine and the versions in meta.txt, wrk's own
# output for each round, every round in rounds.csv, and the medians in summary.md.
set -euo pipefail
cd "$(dirname "$0")"

die() { echo "run.sh: $*" >&2; exit 1; }

platform=linux
while (( $# )); do
    case "$1 ${2-}" in
        "--platform native") platform=native ;;
        *) die "unknown option: $*; use [--platform native]" ;;
    esac
    shift 2
done

os=$(uname)
if [[ $os != Linux && $platform == linux ]]; then
    # io_uring needs an image for docker's own architecture, such as linux/arm64 on an Apple chip.
    image_platform=$(docker version --format '{{.Server.Os}}/{{.Server.Arch}}') ||
        die "needs a running docker for the Linux container; to run on this machine, use --platform native"
    docker build -q --platform "$image_platform" -t monet-bench - < Dockerfile > /dev/null
    # Docker's default seccomp profile blocks the io_uring system calls. The Linux build goes to a
    # volume, apart from the host's own target folder, and the volumes keep the build and the crates
    # between runs.
    exec docker run --rm --platform "$image_platform" --security-opt seccomp=unconfined \
        -v /etc/localtime:/etc/localtime:ro \
        -v "$PWD/..:/monet" \
        -v monet-bench-target:/monet/bench/target \
        -v monet-bench-cargo:/usr/local/cargo/registry \
        -e WORKERS -e THREADS -e CONNECTIONS -e DURATION -e WARMUP -e ROUNDS \
        -e SERVERS -e SCENARIOS -e HOST -e PORT \
        monet-bench ./run.sh
fi

compio=monet-compio ntex=ntex-tokio
if [[ $os == Linux ]]; then
    compio="monet-compio-epoll monet-compio-io-uring"
    ntex="ntex-tokio ntex-io-uring"
fi

WORKERS=${WORKERS:-4}
# For the servers with `#[tokio::main]`, which can't take the number from `--workers`.
export TOKIO_WORKER_THREADS=$WORKERS
THREADS=${THREADS:-4}
CONNECTIONS=${CONNECTIONS:-256}
DURATION=${DURATION:-15}
WARMUP=${WARMUP:-5}
ROUNDS=${ROUNDS:-3}
SERVERS=${SERVERS:-"hyper monet-tokio $compio axum actix salvo poem $ntex"}
SCENARIOS=${SCENARIOS:-"plaintext json path echo"}
HOST=${HOST:-127.0.0.1}
PORT=${PORT:-39720}
BIN=target/bench-bin

for tool in wrk curl cargo; do
    command -v "$tool" >/dev/null || die "needs $tool"
done

# On Linux, the servers get the first WORKERS cores, and wrk the THREADS cores after them, so that
# the load generator doesn't take CPU from the server it measures.
server_cpus="" client_cpus=""
if [[ $os == Linux ]] && command -v taskset >/dev/null; then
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

# Starts a server, and fails unless it gives the expected answers.
start_server() {
    local server=$1 log=$2 base server_cmd
    if curl -sk -o /dev/null "http://$HOST:$PORT/" || curl -sk -o /dev/null "https://$HOST:$PORT/"; then
        die "something already answers on $HOST:$PORT; set PORT to a free port"
    fi
    # Started directly rather than through `pinned`, so that `$!` is the server's own PID.
    server_cmd=("$BIN/$server" --host "$HOST" --port "$PORT" --workers "$WORKERS")
    if [[ -n "$server_cpus" ]]; then
        taskset -c "$server_cpus" "${server_cmd[@]}" > "$log" 2>&1 &
    else
        "${server_cmd[@]}" > "$log" 2>&1 &
    fi
    pid=$!
    base=$(base_of "$server")
    for _ in $(seq 100); do
        curl -sk -o /dev/null "$base/plaintext" && break
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.1
    done
    check_answers "$base"
}

echo "== building the servers"
mkdir -p "$BIN"
cargo build --release -q -p bench-monet --features compio
if [[ $os == Linux ]]; then
    cp target/release/bench-monet "$BIN/monet-compio-io-uring"
    cargo build --release -q -p bench-monet --features epoll
    cp target/release/bench-monet "$BIN/monet-compio-epoll"
else
    cp target/release/bench-monet "$BIN/monet-compio"
fi
cargo build --release -q -p bench-hyper -p bench-axum -p bench-actix -p bench-monet
# On their own, because a joint build gives every server the features that one turns on in a shared
# crate: salvo and poem turn on HTTP/2 in hyper, and ntex changes several smaller crates.
cargo build --release -q -p bench-salvo
cargo build --release -q -p bench-poem
if [[ $os == Linux ]]; then
    cargo build --release -q -p bench-ntex --no-default-features --features io-uring
    cp target/release/bench-ntex "$BIN/ntex-io-uring"
fi
cargo build --release -q -p bench-ntex
cp target/release/bench-ntex "$BIN/ntex-tokio"
for name in hyper axum actix salvo poem; do cp "target/release/bench-$name" "$BIN/$name"; done
cp target/release/bench-monet "$BIN/monet-tokio"
if [[ " $SERVERS " == *-tls\ * ]]; then
    cargo build --release -q -p bench-monet --features tls
    cp target/release/bench-monet "$BIN/monet-tokio-tls"
    cargo build --release -q -p bench-monet --features compio,tls
    cp target/release/bench-monet "$BIN/monet-compio-tls"
fi

for server in monet-compio-io-uring ntex-io-uring; do
    [[ $os == Linux && " $SERVERS " == *" $server "* ]] || continue
    if ! start_server "$server" "$BIN/$server.log"; then
        echo "warning: $server can't start, so it is left out: Linux $(uname -r) doesn't support the io_uring it needs, or a setting blocks it, such as the kernel.io_uring_disabled sysctl or a container's seccomp profile; see $BIN/$server.log" >&2
        SERVERS=" $SERVERS "
        SERVERS=${SERVERS/ $server / }
    fi
    stop_server
done

results="results/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$results/raw"

{
    echo "date:         $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "monet:        0.5.0"
    echo "axum:         0.8.9"
    echo "actix-web:    4.21.0"
    echo "salvo:        1.3.0"
    echo "poem:         3.1.12"
    echo "ntex:         4.13.3"
    echo "rustc:        $(rustc -V)"
    echo "profile:      release, lto = fat, codegen-units = 1"
    echo "os:           $(uname -srm)"
    if [[ $os == Darwin ]]; then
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

# Converts a wrk duration such as 512.00us, 1.23ms or 1.02s to microseconds.
to_us() {
    awk -v t="$1" 'BEGIN {
        n = t + 0
        if (t ~ /us$/) print n; else if (t ~ /ms$/) print n * 1000;
        else if (t ~ /m$/) print n * 60000000; else print n * 1000000 }'
}

echo "server,scenario,round,requests_per_sec,p50_us,p99_us,errors" > "$results/rounds.csv"

for server in $SERVERS; do
    echo "== $server"
    start_server "$server" "$results/raw/$server.log" ||
        { cat "$results/raw/$server.log" >&2; die "$server doesn't give the expected answers"; }
    base=$(base_of "$server")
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
