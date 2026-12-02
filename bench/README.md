# Benchmarks

monet has two kinds of benchmark, and they answer different questions.

## What monet itself costs: `monet/benches/dispatch.rs`

These criterion benchmarks send requests through a `TestClient`, so no socket, HTTP parser or
runtime is part of the time. They measure routing, middleware, states, path parameters and JSON,
and they're meant to catch a change that makes monet slower:

```sh
cargo bench -p monet --bench dispatch -- --save-baseline before
# make the change
cargo bench -p monet --bench dispatch -- --baseline before
```

Criterion writes an HTML report to `target/criterion/report/index.html`.

## How monet compares with other frameworks: this folder

This workspace serves the same four endpoints on plain hyper, monet on tokio, monet on compio,
axum and actix-web. axum and actix-web are built from the sources in `../temp`, and every server
is built with the same release profile.

| endpoint | what it does |
|---|---|
| `GET /plaintext` | returns `Hello, World!` |
| `GET /json` | serializes `{"message":"Hello, World!"}` |
| `GET /users/{id}` | parses a path parameter and formats `user 42` |
| `POST /echo` | reads a 1 KiB body and sends it back |

Plain hyper routes with a `match` and has no framework at all, so it's the upper bound that the
frameworks are measured against.

To format this workspace, name its packages: `cargo fmt -p bench-hyper -p bench-monet -p bench-axum
-p bench-actix`. Plain `cargo fmt --all` would also reformat the axum and actix-web sources in
`../temp`, because they're path dependencies.

`run.sh` builds the servers, checks that each gives the same answers, and loads each one in turn
with `wrk`. Its settings come from environment variables, which the top of the script lists:

```sh
./run.sh                                         # 4 workers, 256 connections, 3 rounds of 15 s
WORKERS=8 THREADS=8 CONNECTIONS=1024 ./run.sh
SERVERS="hyper monet-tokio" SCENARIOS=plaintext ./run.sh
```

Each run writes `results/<date>-<host>/`, which holds:

- `meta.txt`: the commits of monet, axum and actix-web, the Rust version, the machine and the
  settings;
- `raw/`: wrk's own output for every round, and each server's log;
- `rounds.csv`: every round's requests per second, p50 and p99 latency, and errors;
- `summary.md`: the median of the rounds for each server and scenario, with its throughput as a
  share of hyper's.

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
