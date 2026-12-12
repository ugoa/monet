# Logging

Every log target that monet writes to, in one small server. monet logs through
[`tracing`](https://docs.rs/tracing), so the app installs a subscriber; this one reads `RUST_LOG`.

| Target | Level | What |
|---|---|---|
| `monet::server` | info | start, listening addresses, signals, graceful stop, stopped |
| `monet::server::task` | info | each server task: started, finished, panicked |
| `monet::worker` | debug | each worker: ready, draining, stopped; error: a handler panicked |
| `monet::worker::task` | info | each background task: started, finished, panicked |
| `monet::request` | info | one line per request: method, path, status, time |
| `monet::rejection` | trace / error | a request a handler refused: 4xx at trace, 5xx at error |

Server task and worker task lines carry an `at` field with the place in the code that started
them, and each worker task gets a number, so its lines can be matched.

## Usage

```sh
cargo run -p logging
```

The server listens on `127.0.0.1:9527`. Without `RUST_LOG`, it shows `info`, and also
`monet::worker` at `debug` and `monet::rejection` at `trace`.

## Try it

```sh
curl 127.0.0.1:9527/signup        # 200, and a task that runs for 1s
curl 127.0.0.1:9527/users/7       # 200
curl 127.0.0.1:9527/users/abc     # 400, a rejection
curl 127.0.0.1:9527/crash         # 500, a handler panic
```

Then press Ctrl+C. The output, without timestamps:

```text
DEBUG monet::worker: worker 0 is ready
DEBUG monet::worker: worker 1 is ready
 INFO monet::server: listening on http://127.0.0.1:9527
 INFO monet::server: started 2 worker(s) on tokio; press Ctrl+C to stop
 INFO monet::server::task: server task started at=examples/logging/src/main.rs:55:6
 INFO monet::request: GET /signup 200 133.1µs
 INFO monet::worker::task: task 1 started at=examples/logging/src/main.rs:9:12
 INFO monet::request: GET /users/7 200 52.3µs
TRACE monet::rejection: Failed to deserialize the path parameters: id: invalid digit found in string status=400
 INFO monet::request: GET /users/abc 400 173.2µs
ERROR monet::worker: a handler panicked: the handler broke method=GET uri=/crash
 INFO monet::request: GET /crash 500 611.4µs
 INFO monet::server: stopping gracefully; signal again to stop now
 INFO monet::server: stopped accepting connections; waiting up to 30s for open ones and tasks
DEBUG monet::worker: worker 0 is draining 0 connection(s) and 0 task(s)
DEBUG monet::worker: worker 1 is draining 0 connection(s) and 1 task(s)
DEBUG monet::worker: worker 0 stopped
 INFO monet::server::task: server task finished in 372.9ms at=examples/logging/src/main.rs:55:6
 INFO monet::worker::task: task 1 finished in 1.0s at=examples/logging/src/main.rs:9:12
DEBUG monet::worker: worker 1 stopped
 INFO monet::server: stopped
```

The graceful stop waits for the task that is still running. Rust also prints the panic itself
to stderr, as it does for every panic.

## Filter

A target also covers the targets below it, and the most specific rule wins:

```sh
RUST_LOG=info cargo run -p logging                           # only the info lines
RUST_LOG=info,monet::worker::task=off cargo run -p logging   # no task lines
RUST_LOG=warn,monet::request=info cargo run -p logging       # only requests, warnings, errors
```
