# Spawn Server and Worker Tasks

Three ways to run work outside a request:

- `monet::block_on` runs async setup, such as a migration, before the server starts.
- `Server::spawn` runs a server task once every worker has started: a future, an async function,
  or one that takes the `Control`. A graceful stop waits for it. Server tasks run on the thread
  that calls `run`, so they can borrow from `main` and don't need to be `Send`.
- A handler spawns a background task with `worker.spawn`: a future, or a closure that borrows the
  worker's state. It runs on that worker after the response has gone out.

monet logs every server task and worker task as it starts and finishes.

## Usage

```sh
cargo run -p spawn-background-tasks
```

## Try it

A task runs on the worker that spawned it, so its effect shows up on the same connection:

```sh
curl 127.0.0.1:9527/fire
curl 127.0.0.1:9527/refresh 127.0.0.1:9527/status               # cache warmed: false
curl --rate 1/s 127.0.0.1:9527/refresh 127.0.0.1:9527/status    # cache warmed: true
```
