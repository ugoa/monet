# Spawn Jobs and Tasks

Work outside a request:

- `monet::block_on` runs async setup, such as a migration, before the server starts.
- A server job runs once every worker has started: a future, an async function, or one that takes
  the `ShutdownHandle`. A graceful stop waits for it. Jobs run on the thread that calls `run`, so
  they can borrow from `main` and needn't be `Send`.
- A handler spawns a background task with `worker.spawn`: a future, or a closure that borrows the
  worker's state. It runs on that worker after the response has gone out.

monet logs each job and task as it starts and finishes.

## Usage

```sh
cargo run -p spawn-job
```

## Try it

A task runs on the worker that spawned it, so check its effect over the same connection:

```sh
curl 127.0.0.1:9527/fire
curl 127.0.0.1:9527/refresh 127.0.0.1:9527/status               # cache warmed: false
curl --rate 1/s 127.0.0.1:9527/refresh 127.0.0.1:9527/status    # cache warmed: true
```
