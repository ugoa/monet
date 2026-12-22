# Benchmarks

## How monet compares with other frameworks: this folder

This workspace serves the same four endpoints on plain hyper, monet on tokio, monet on compio,
axum, actix-web, salvo, poem and ntex. Each server is built with the same release profile.

| endpoint | what it does |
|---|---|
| `GET /plaintext` | returns `Hello, World!` |
| `GET /json` | serializes `{"message":"Hello, World!"}` |
| `GET /users/{id}` | parses a path parameter and formats `user 42` |
| `POST /echo` | reads a 1 KiB body and sends it back |

`monet-tokio-tls` and `monet-compio-tls` serve the same endpoints over HTTPS, with a self-signed
certificate. wrk offers no ALPN, so they speak HTTP/1.1. They aren't in the default `SERVERS`, and
are built only when listed:

```sh
SERVERS="monet-tokio-tls monet-compio-tls" ./run.sh
```


`run.sh` builds the servers, checks that each gives the same answers, and loads each one in turn
with `wrk`. Its settings come from environment variables, which the top of the script lists:

```sh
./run.sh                                         # 4 workers, 256 connections, 3 rounds of 15 s
WORKERS=8 THREADS=8 CONNECTIONS=1024 ./run.sh
SERVERS="hyper monet-tokio" SCENARIOS=plaintext ./run.sh
```

Each run writes `results/<local date and time>/`, such as `results/20261220-141544/`, which holds:

- `meta.txt`: the versions of monet, the other frameworks and Rust, the machine and the settings;
- `raw/`: wrk's own output for every round, and each server's log;
- `rounds.csv`: every round's requests per second, p50 and p99 latency, and errors;
- `summary.md`: the median of the rounds for each server and scenario, with its throughput as a
  share of hyper's.

### Run benchmark

The benchmark runs on Linux. On macOS and other systems, `run.sh` starts a Linux container VM, which
needs a running Docker.

```sh
./run.sh                      # on Linux by default.
./run.sh --platform native    # on users own machine
```

`--platform native` needs `wrk`, `curl` and Rust on the machine.

Linux has two ways to wait for the network, epoll and io_uring, so monet runs there as three servers, and
ntex as two:

| server | runtime | backend |
|---|---|---|
| `monet-tokio` | tokio | epoll |
| `monet-compio-epoll` | compio | epoll |
| `monet-compio-io-uring` | compio | io_uring |
| `ntex-tokio` | tokio | epoll |
| `ntex-io-uring` | ntex's own | io_uring |

With `--platform native` on macOS, every server uses kqueue. `monet-compio` takes the place of the
two compio servers there, and `ntex-io-uring` is left out.

Where io_uring isn't available, `run.sh` warns and leaves out the two io_uring servers. ntex needs
Linux 6.1 or later for it.

The container runs without Docker's default seccomp profile, because that profile blocks the
io_uring system calls. The Linux build is kept in a Docker volume, apart from `target/`. On a Mac,
keep `WORKERS + THREADS` within the virtual machine's cores so that `run.sh` can pin them, and treat
the numbers as a comparison between servers rather than as absolute numbers.

## Making the numbers mean something

A run on a laptop is good for spotting large differences and for profiling. Before publishing
numbers, run them where they can be trusted and reproduced:

- **Use Linux on hardware that nothing else uses.** macOS ignores the core pinning that monet's
  workers ask for, and compio can only use io_uring on Linux.
- **Keep the load generator off the server's cores.** On Linux, `run.sh` pins the servers to the
  first `WORKERS` cores and wrk to the next `THREADS` cores with `taskset`. A second machine on a
  fast network is better still. The server's cores should be saturated and wrk's should not.
- **Fix the CPU frequency.** Set the `performance` governor and turn off turbo, and note whether
  SMT is on.
- **Run enough rounds.** Use at least 5 rounds of 30 seconds, and look at the spread in
  `rounds.csv`, not only the medians.
- **Check the errors column.** A server that fails requests quickly looks fast.
- **Publish everything.** Keep the whole results folder, along with this workspace at the same
  commit, so that anyone can rerun it.

wrk keeps a fixed number of connections busy, so under overload its latencies leave out the time
that requests wait before they're sent. For latency at a fixed request rate, use `wrk2` or
`oha -q`. For HTTP/2, use `h2load`.

## Profiling

The `profiling` profile is the release profile with debug symbols. On macOS,
[samply](https://github.com/mstange/samply) records a running server and opens the result in the
Firefox Profiler:

```sh
cargo build --profile profiling -p bench-monet
samply record target/profiling/bench-monet --port 39720 &
wrk -t4 -c256 -d20s http://127.0.0.1:39720/plaintext
```

On Linux, `perf record -g` followed by a flame graph does the same.
