<div align="center">
  <h1>Monet</h1>
  <p>
    <strong>Monet is a Rust based, share-nothing web framework with structured concurrency</strong>
  </p>
  <p>

[![CI](https://github.com/ugoa/monet/actions/workflows/ci.yml/badge.svg)](https://github.com/ugoa/monet/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/monet)](https://crates.io/crates/monet)
![MSRV](https://img.shields.io/badge/rustc-1.95+-ab6000.svg)
  </p>
</div>


## Why Monet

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
that borrow the same state, a background task can borrow its worker's state, a server job can
borrow locals from `main`, and a graceful shutdown waits for all of them before it exits.

[post]: https://emschwartz.me/async-rust-can-be-a-pleasure-to-work-with-without-send-sync-static

```rust
use std::cell::Cell;

use monet::{Request, Router, State, get};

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

Optional features: `ws`, `cookie`, `multipart`, `compression`, `http2`, `tls`, and `view` for
templates, which is on by default.

## Examples

You may checkout the the [examples](examples/) folder on how to use axum.

Run one with `cargo run -p <name>`, and add `--features compio` to run it on compio.

## License

MIT
