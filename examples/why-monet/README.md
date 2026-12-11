# Why monet

The main ideas of monet in one small server:

- **Thread-per-core.** Each worker is a thread with its own runtime and its own `Visits`. A
  connection stays on the worker that accepted it.
- **State by reference.** `home` takes `&Visits`. Nothing else shares it, so it's a plain `Cell`,
  with no `Arc` or `Mutex`.
- **Borrowing instead of `'static`.** `dashboard` runs both `load`s at once, and both borrow
  `visits`. The task that it spawns borrows `Visits` too, and the server task borrows `started`
  from `main`.
- **Structured concurrency.** Ctrl-C waits for open requests, background tasks and the server task
  to finish, then exits.

## Usage

```sh
cargo run -p why-monet
```

## Try it

```sh
curl 127.0.0.1:9527/              # each new connection may land on another worker
curl 127.0.0.1:9527/ 127.0.0.1:9527/    # one connection, one worker: 1 visit, then 2
time curl 127.0.0.1:9527/dashboard      # 0.5 s, not 1 s: the two loads ran at once
```

Press Ctrl-C after `/dashboard`: the server waits for the background task and the server task's
cleanup before it exits.
