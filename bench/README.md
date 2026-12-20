# Benchmarks

## How monet compares with other frameworks: this folder

This workspace serves the same four endpoints on plain hyper, monet on tokio, monet on compio,
axum, actix-web, salvo and poem. Each server is built with the same release profile.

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

### Choosing the platform and the backend

| command | on macOS | on Linux |
|---|---|---|
| `./run.sh` | runs on macOS, with monet on both tokio and compio | runs monet on tokio, with epoll |
| `./run.sh --platform linux` | runs in a Linux container, with monet on tokio and epoll | the same as `./run.sh` |
| `./run.sh --platform linux --backend io-uring` | runs in a Linux container, with monet on compio and io_uring | runs monet on compio, with io_uring |

`--backend` changes only monet. The other servers run on epoll either way, so that there is
something to compare with. To compare monet's two runtimes in one run, list them:

```sh
SERVERS="monet-tokio monet-compio" ./run.sh --platform linux
```

With compio on Linux, `run.sh` first starts its server on its own, and stops with an error if
io_uring isn't available. A container uses the kernel of the machine that runs it, or of Docker's
virtual machine on a Mac, so that kernel must support io_uring, whatever the image is.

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
