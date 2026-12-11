#!/usr/bin/env bash
# Runs `run.sh` in a Linux container, so that monet-compio runs on io_uring. It takes the same
# settings as `run.sh`, and the results land in results/ as usual:
#
#   ./docker.sh
#   SERVERS="monet-tokio monet-compio" ROUNDS=5 DURATION=30 ./docker.sh
set -euo pipefail
cd "$(dirname "$0")"

docker build -q -t monet-bench - < Dockerfile > /dev/null

# Docker's default seccomp profile blocks the io_uring system calls, and on Linux compio has no
# other driver, so its server wouldn't start. The Linux build goes to a volume, apart from the
# host's own target folder, and the volumes keep the build and the crates between runs.
exec docker run --rm --security-opt seccomp=unconfined --hostname docker \
    -v "$PWD/..:/monet" \
    -v monet-bench-target:/monet/bench/target \
    -v monet-bench-cargo:/usr/local/cargo/registry \
    -e WORKERS -e THREADS -e CONNECTIONS -e DURATION -e WARMUP -e ROUNDS \
    -e SERVERS -e SCENARIOS -e HOST -e PORT \
    monet-bench ./run.sh
