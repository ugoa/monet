<div align="center">
  <h1>Monet</h1>
  <p>
    <strong>Rust async web framework that frees you from Send + Sync + 'static pain</strong>
  </p>
  <p>

[![CI](https://github.com/ugoa/monet/actions/workflows/ci.yml/badge.svg)](https://github.com/ugoa/monet/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/monet)](https://crates.io/crates/monet)
![MSRV](https://img.shields.io/badge/rustc-1.95+-ab6000.svg)
  </p>
</div>


## Why Monet

In the Rust Async ecosystem, there is a long standing issue keeps hitting new beginners who want to try Rust
and Async application. Soon after the honeymoon period, they start to wonder, why there are so many
Arc<Mutex<T>> in my code? And after some digging, they learned about Tokio, the runtime library they
most likely used, and the spawn() API, the primary way to run a future force the future to Send + 'static
, which forces anything refered by the future also have to be Send and 'static, for a web application
that means most of the rerource: Db pool, cache, config, cookies..will have to also be Send and 'static.
Pretty soon user start to wrapped everything in Arc<Mutex> and think this is just the way how Rust does async.

It doesn't have to be this way.

There are mainly 2 factors causes this:
First is Tokio, the defacto async runtime in Rust, adapts a multi-threading work-stealing approach,
there are many appealing reasons behind it, but the biggest drawback is the futures it spawns are
required to be Send, or worse Send + Sync.
second factor is from Rust itself, the spawned futures runs at background managed by the runtime,
a future can outlive the code that spawned it, the application itself has no control of
when/how it would be end, to satisfy the borrow
checker of Rust, the 'static is requied, to tell the borrow checker these values contained by the
future will live forever.

Fortunely, the communitity has well awared this situation. Evan Schwartz's amazing post
[Async Rust can be a pleasure to work with] has comprehensively summarized the problem, its root
causes, possible solutions and the retionales.
No shame to say it, but Monet is a direct inspiration from this post, and after a year's effort
here is the first Rust framework that does not require the future to be Send or 'static anymore.

How monet achieve this is through a [thread-per-core], aka share-nothing architechture, with
[structured concurrency], it is multi-threaded, where each worker has its own runtime, router, state,
handlers, middlewares



Most async Rust web servers run on a work-stealing runtime, such as tokio's multi-threaded one. A
task can move to another thread at any `.await`, and a spawned task can outlive the code that
started it, so futures must be `Send + 'static`. In practice that means wrapping state in `Arc` and
`Mutex`, cloning the `Arc`s before every `async move`, and running into "future is not `Send`"
errors. The borrow checker, the part of Rust that should make this easy, is turned off.

In [Async Rust can be a pleasure to work with (without `Send + Sync + 'static`)][post],
Evan Schwartz argues that both bounds can go. A thread-per-core runtime keeps each future on the
thread that created it, so it doesn't need to be `Send`. Structured concurrency starts every future
in a scope that waits for it to finish, so the future can borrow instead of being `'static`. The
cost is coarser load balancing: work is spread per connection, not at every `.await`.

monet is a web framework built on those two ideas. Each worker is a thread pinned to a core, with
its own runtime, router and state, and a connection stays on the worker that accepted it. Handlers
take their state as plain references, so a worker's state can be a `Cell` or a `RefCell`, and only
what you choose to share between workers needs an `Arc`. A handler can run several futures at once
that borrow the same state, a background task can borrow its worker's state, a server task
can borrow locals from `main`, and a graceful shutdown waits for all of them before it exits.

```rust
use std::cell::Cell;

use monet::{Request, Router, State, router::get};

#[derive(Default)]
struct Visits(Cell<u64>);

async fn home(_req: Request, visits: &Visits) -> String {
    visits.0.set(visits.0.get() + 1);
    format!("{} visit(s) on this worker\n", visits.0.get())
}

fn main() {
    monet::Server::new(|| {
        let state = State::new().add(Visits::default());
        (Router::new().at("/", get(home)), state)
    })
    .bind("127.0.0.1:9527")
    .run();
}
```

## Performance

monet's throughput is on par with hyper, axum and actix-web: in our local runs it stays within 15%
of plain hyper on every endpoint. The [bench](bench) folder has the setup, the numbers, and a
script to run it on your own machine.

## Getting started

```toml
[dependencies]
monet = "0.4"
```

To run on compio instead of tokio:

```toml
monet = { version = "0.4", default-features = false, features = ["compio-rt"] }
```

## Features

- `tokio-rt`: runs monet on tokio, and is on by default.
- `compio-rt`: runs monet on compio, which uses io_uring on Linux.
- `websocket`: upgrades a request to a WebSocket with `req.into_websocket()`.
- `cookie`: reads request cookies with `req.cookie(name)`
- `multipart`: reads `multipart/form-data` field by field with `into_multipart`, or into a struct
  with `into_multipart_form`.
- `compression`: adds the `Compression` middleware, which compresses responses with Brotli,
  Zstandard, gzip or deflate.
- `http2`: serves HTTP/2 next to HTTP/1.1, including HTTP/2 without TLS (h2c).
- `tls`: serves HTTPS with rustls through `bind_tls`, and turns on `http2`.
- `grpc`: serves gRPC calls with plain handlers, with `req.into_grpc()` and `grpc::Reply`, and
  turns on `http2`.
- `view`: renders Jinja templates with `View::render` and `context!`, built on minijinja.

## Examples

You may checkout the [examples](examples/) folder on how to use monet.

Run one with `cargo run -p <name>`, and add `--features compio-rt` to run it on compio.

## License

MIT

[Async Rust can be a pleasure to work with](https://emschwartz.me/async-rust-can-be-a-pleasure-to-work-with-without-send-sync-static/)
[structured concurrency](https://blog.yoshuawuyts.com/tree-structured-concurrency/index)
[thread-per-core](https://without.boats/blog/thread-per-core/)
