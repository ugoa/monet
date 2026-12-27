# Logging

Every log target that monet writes to, in one small server. monet logs through
[`tracing`](https://docs.rs/tracing), so the app installs a subscriber, and this one reads
`RUST_LOG`.

| Target | Level | What |
|---|---|---|
| `monet::server` | info | start, listening addresses, signals, graceful stop, stopped |
| `monet::server::task` | info | each server task: started, finished, panicked |
| `monet::worker` | debug | each worker: ready, draining, stopped; error: a handler panicked |
| `monet::worker::task` | info | each background task: started, finished, panicked |
| `monet::request` | info | one line per request: method, path, status, time |
| `monet::span` | info | the span around each request, not a line of its own |
| `monet::rejection` | trace / error | a request a handler refused: 4xx at trace, 5xx at error |

Server task and worker task lines carry an `at` field with the place in the code that started
them, and each worker task gets a number, so its lines can be matched.

Every line logged while a request is handled, by monet or by the app, starts with the request's
span. Its `id` is the worker's number plus that worker's count of requests, so the lines of one
request are easy to pick out from the others. The span also records the `status`, for subscribers
that export spans, such as OpenTelemetry. Worker tasks and streamed bodies run outside of it.

## Request ids

The routes are wrapped in `RequestId`, which adds a `request_id` to the span. If a proxy already
gave the request an `x-request-id`, that one is used; otherwise a new one is made. Either way it's
sent back in the response, so what a client saw can be matched with the logs. The only response
without one is the `500` from `/crash`, because monet answers a panicked handler from outside the
middleware.

## Usage

```sh
cargo run -p logging
```

The server listens on `127.0.0.1:9527`. Without `RUST_LOG`, it shows `info`, and also
`monet::worker` at `debug` and `monet::rejection` at `trace`.

## Try it

```sh
curl 127.0.0.1:9527/signup        # 200, and a task that runs for 1s
curl -i -H 'x-request-id: abc-123' 127.0.0.1:9527/users/7   # 200, with an id from a proxy
curl -i 127.0.0.1:9527/users/abc  # 400, a rejection, with a new x-request-id
curl 127.0.0.1:9527/crash         # 500, a handler panic
```

Then press Ctrl+C. The output, without timestamps:

```text
DEBUG monet::worker: worker 0 is ready
DEBUG monet::worker: worker 1 is ready
 INFO monet::server: listening on http://127.0.0.1:9527
 INFO monet::server: started 2 worker(s) on tokio
 INFO monet::server::task: server task started at=examples/logging/src/main.rs:54:6
 INFO request{id=1-1 method=GET path=/signup request_id=93c7275d41f9c0a9-1}: monet::request: GET /signup 200 82.5µs
 INFO monet::worker::task: task 1 started at=examples/logging/src/main.rs:12:12
 INFO request{id=0-1 method=GET path=/users/7 request_id=abc-123}: logging: loading user 7
 INFO request{id=0-1 method=GET path=/users/7 request_id=abc-123}: monet::request: GET /users/7 200 183.5µs
TRACE request{id=1-2 method=GET path=/users/abc request_id=93c7275d41f9c0a9-2}: monet::rejection: Failed to deserialize the path parameters: id: invalid digit found in string status=400
 INFO request{id=1-2 method=GET path=/users/abc request_id=93c7275d41f9c0a9-2}: monet::request: GET /users/abc 400 97.5µs
ERROR request{id=0-2 method=GET path=/crash request_id=01ff3914c449de6a-1}: monet::worker: a handler panicked: the handler broke method=GET path=/crash
 INFO request{id=0-2 method=GET path=/crash request_id=01ff3914c449de6a-1}: monet::request: GET /crash 500 365.4µs
 INFO monet::server: stopping gracefully; signal again to stop now
 INFO monet::server: stopped accepting connections; waiting up to 30s for open ones and tasks
DEBUG monet::worker: worker 0 is draining 0 connection(s) and 0 task(s)
DEBUG monet::worker: worker 1 is draining 0 connection(s) and 1 task(s)
DEBUG monet::worker: worker 0 stopped
 INFO monet::server::task: server task finished in 557.2ms at=examples/logging/src/main.rs:54:6
 INFO monet::worker::task: task 1 finished in 1.0s at=examples/logging/src/main.rs:12:12
DEBUG monet::worker: worker 1 stopped
 INFO monet::server: stopped
```

The graceful stop waits for the task that's still running. Rust also prints the panic itself to
stderr, as it does for every panic.

## Filter

A target also covers the targets below it, and the most specific rule wins. The request span is
filtered like a line at `info`, so a filter for the app alone, or for `warn`, needs
`monet::span=info` to keep it:

```sh
RUST_LOG=info cargo run -p logging                           # only the info lines
RUST_LOG=info,monet::worker::task=off cargo run -p logging   # no task lines
RUST_LOG=info,monet::span=off cargo run -p logging           # no request span
RUST_LOG=logging=info,monet::span=info cargo run -p logging  # only the app, with the request span
RUST_LOG=warn,monet::request=info cargo run -p logging       # only requests, warnings, errors
```
