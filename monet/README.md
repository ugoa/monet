<div align="center">
  <h1>Monet</h1>
  <p>
    <strong>Async Rust web, without <code>Arc&lt;Mutex&lt;T&gt;&gt;</code> everywhere</strong>
  </p>
  <p>

[![CI](https://github.com/ugoa/monet/actions/workflows/ci.yml/badge.svg)](https://github.com/ugoa/monet/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/monet)](https://crates.io/crates/monet)
![MSRV](https://img.shields.io/badge/rustc-1.95+-ab6000.svg)
  </p>
</div>

Monet is a Rust async web framework, built with a [thread-per-core](https://without.boats/blog/thread-per-core/)(aka shared-nothing) architecture
and [structured concurrency](https://blog.yoshuawuyts.com/tree-structured-concurrency/index). Besides its outstanding performance, it is batteries included, and
focuses on simplicity, explicitness and extensibility.

## Usage Example

```rust
use monet::{Path, Rendered, Request, Router, State, View, context, response::Result, router::get};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
struct Config {
    site_name: String,
    db_url: String,
}

struct Db {/* connections */}

#[derive(Serialize)]
struct Order {/* fields */}

impl Db {
    async fn connect(_url: &str) -> Self {
        todo!()
    }
    async fn orders(&self, _user_id: u64) -> Vec<Order> {
        todo!()
    }
}

#[derive(Deserialize)]
struct UserId {
    id: u64,
}

async fn orders(req: Request, db: &Db, config: &Config, view: &View) -> Result<Rendered> {
    let Path(UserId { id }) = req.path()?;
    let orders = db.orders(id).await;
    let site = &config.site_name;
    Ok(view.render("orders.html", context! { site, orders })?)
}

fn main() {
    let config = Config {
        site_name: "Shop".to_owned(),
        db_url: "postgres://localhost/shop".to_owned(),
    };
    let view = View::new("templates");

    monet::Server::new(async move || {
        let router = Router::new().at("/users/{id}/orders", get(orders));
        let state = State::new()
            .add(Db::connect(&config.db_url).await)
            .add(config.clone())
            .add(view.clone());
        (router, state)
    })
    .bind("127.0.0.1:9527")
    .workers(4)
    .run();
}
```

## Why Monet

There is a long-standing problem in async Rust that keeps hitting newcomers. Soon after the
honeymoon period, they start to wonder: why is there so much `Arc<Mutex<T>>` in my code? After some
digging, they find the cause in Tokio, the runtime they are most likely using. Its `spawn()`, the
primary way to run a future, requires the future to be `Send + 'static`. So the future must own
everything it uses, and all of it must be safe to move to another thread. In a web application,
that is most of your resources: the database pool, the cache, the config, and so on. Pretty soon you
wrap everything in `Arc<Mutex<T>>`, and think this is just how Rust does async.

It doesn't have to be this way.

Two factors cause this. The first is Tokio, the de facto async runtime in Rust. It uses a
multi-threaded, work-stealing scheduler. There are many good reasons for that design, but its
biggest drawback is that the futures it spawns must be `Send`, because another thread can steal
them. Any data that those futures share must then also be `Sync`.

The second factor is Rust itself. A spawned future runs in the background, managed by the runtime,
and it can outlive the code that spawned it. The borrow checker cannot know when the future will
end, so it requires `'static`: the future can only hold values that it owns, or references to
values that live forever.

Fortunately, the community is well aware of this. Evan Schwartz's excellent post
[Async Rust can be a pleasure to work with] sums up the problem thoroughly: its root causes, the
possible solutions and the reasoning behind them. I'm not shy to say it: Monet is directly
inspired by that post. After a year of work, here is a web framework that does not need `Send` or
`'static` anymore!

Monet does this with a [thread-per-core] (also called shared-nothing) architecture and
[structured concurrency]. It is multi-threaded, but each worker thread has its own runtime, router,
state, handlers and middleware. It uses [futures_concurrency] to keep futures scoped, and waits for
them to finish. The most visible gain, as the example above shows, is that handlers borrow state
directly, without the `Arc<Mutex<T>>` wrapping that most other frameworks require. State that all
workers must see, such as a global rate limiter, still lives behind an `Arc`; everything else is a
plain `&T`.

Besides this ergonomic gain, Monet runs on both Tokio and Compio (io_uring on Linux), and comes with
many other essential features to run a web application:

- HTTP/1.x and HTTP/2
- TLS
- Server-sent events (SSE)
- WebSocket
- gRPC
- Built-in middlewares, and your own with the `Middleware` trait
- Request parsers for JSON, forms, bytes and more
- Streaming multipart
- HTML template rendering
- Static files
- Routing
- The HTTP `QUERY` method
- Cookies
- Compression

## More Examples

Check out the [examples][monet-examples] directory for sample projects that show how to use Monet.

Run one with `cargo run -p <name>`, and add `--features compio-rt` to run it on Compio.

## Getting Started

```toml
[dependencies]
monet = "0.4"
```

To run on Compio instead of Tokio:

```toml
monet = { version = "0.4", default-features = false, features = ["compio-rt"] }
```

## Features

- `tokio-rt`: runs monet on tokio, and is on by default.
- `compio-rt`: runs monet on compio, which uses io_uring on Linux.
- `websocket`: upgrades a request to a WebSocket with `req.into_websocket()`.
- `cookie`: reads request cookies with `req.cookie(name)`.
- `multipart`: reads `multipart/form-data` field by field with `into_multipart`, or into a struct
  with `into_multipart_form`.
- `compression`: adds the `Compression` middleware, which compresses responses with Brotli,
  Zstandard, gzip or deflate.
- `http2`: serves HTTP/2 next to HTTP/1.1, including HTTP/2 without TLS (h2c).
- `tls`: serves HTTPS with rustls through `bind_tls`, and turns on `http2`.
- `grpc`: serves gRPC calls with plain handlers, with `req.into_grpc()` and `grpc::Reply`, and
  turns on `http2`.
- `view`: renders Jinja templates with `View::render` and `context!`, built on minijinja.

## Benchmarking

On average, Monet on tokio is on par with Actix-web, 47% faster than Axum, 83% faster than Poem,
and 116% faster than Salvo.

The results are from a Linux Docker image built on my machine: Darwin 27.0.0 arm64, Apple M2 Max,
12 cores.

The [benchmark] folder has the setup, the code, and a script to run it on your own machine.

```text
date:         2026-12-20T08:51:27Z
monet:        0.4.0
axum:         0.8.9
actix-web:    4.21.0
salvo:        1.3.0
poem:         3.1.12
rustc:        rustc 1.100.1 (20ddd0171 2026-11-25)
profile:      release, lto = fat, codegen-units = 1
os:           Linux 6.19.13-orbstack-gbd1dc07b8cf4 aarch64
cpu:          , 8 cores
governor:     performance
wrk:          wrk debian/4.1.0-3+b2 [epoll] Copyright (C) 2012 Will Glozer
settings:     WORKERS=4 THREADS=4 CONNECTIONS=256 DURATION=15s WARMUP=5s ROUNDS=3
pinning:      server 0-3, wrk 4-7
address:      127.0.0.1:39720
```

### plaintext (`/plaintext`)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 964269 | 100% | 230 us | 552 us | 0 |
| monet-tokio | 1198994 | 124% | 163 us | 356 us | 0 |
| monet-compio-epoll | 747003 | 77% | 306 us | 652 us | 0 |
| monet-compio-io-uring | 1001233 | 104% | 246 us | 367 us | 0 |
| axum | 663846 | 69% | 376 us | 745 us | 0 |
| actix | 1176200 | 122% | 191 us | 490 us | 0 |
| salvo | 566344 | 59% | 417 us | 1190 us | 0 |
| poem | 562774 | 58% | 433 us | 1040 us | 0 |

### json (`/json`)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 944484 | 100% | 237 us | 562 us | 0 |
| monet-tokio | 1153675 | 122% | 175 us | 388 us | 0 |
| monet-compio-epoll | 728442 | 77% | 324 us | 685 us | 0 |
| monet-compio-io-uring | 979873 | 104% | 248 us | 374 us | 0 |
| axum | 795179 | 84% | 302 us | 685 us | 0 |
| actix | 1176846 | 125% | 205 us | 261 us | 0 |
| salvo | 534902 | 57% | 443 us | 1290 us | 0 |
| poem | 543771 | 58% | 448 us | 1120 us | 0 |

### path (`/users/42`)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 942172 | 100% | 236 us | 563 us | 0 |
| monet-tokio | 1044046 | 111% | 206 us | 447 us | 0 |
| monet-compio-epoll | 678822 | 72% | 352 us | 741 us | 0 |
| monet-compio-io-uring | 904409 | 96% | 261 us | 486 us | 0 |
| axum | 721974 | 77% | 337 us | 728 us | 0 |
| actix | 1083814 | 115% | 224 us | 435 us | 0 |
| salvo | 475612 | 50% | 483 us | 1410 us | 0 |
| poem | 700651 | 74% | 345 us | 870 us | 0 |

### echo (`/echo`)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 888078 | 100% | 266 us | 621 us | 0 |
| monet-tokio | 1035439 | 117% | 198 us | 440 us | 0 |
| monet-compio-epoll | 661927 | 75% | 360 us | 758 us | 0 |
| monet-compio-io-uring | 875932 | 99% | 250 us | 950 us | 0 |
| axum | 836058 | 94% | 276 us | 649 us | 0 |
| actix | 969358 | 109% | 227 us | 496 us | 0 |
| salvo | 476471 | 54% | 496 us | 1520 us | 0 |
| poem | 629071 | 71% | 374 us | 1070 us | 0 |

[Async Rust can be a pleasure to work with]: https://emschwartz.me/async-rust-can-be-a-pleasure-to-work-with-without-send-sync-static/
[structured concurrency]: https://blog.yoshuawuyts.com/tree-structured-concurrency/index
[thread-per-core]: https://without.boats/blog/thread-per-core/
[futures_concurrency]: https://crates.io/crates/futures-concurrency
[monet-examples]: https://github.com/ugoa/monet/tree/main/examples
[benchmark]: https://github.com/ugoa/monet/tree/main/bench
