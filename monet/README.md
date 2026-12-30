<div align="center">
  <h1>Monet</h1>
  <p>
    <strong>Async Rust web, without <code>Arc&lt;Mutex&lt;T&gt;&gt;</code> everywhere</strong>
  </p>
  <p>

[![CI](https://github.com/ugoa/monet/actions/workflows/ci.yml/badge.svg)](https://github.com/ugoa/monet/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/monet)](https://crates.io/crates/monet)
![MSRV](https://img.shields.io/badge/rustc-1.95+-ab6000.svg)
[![Documentation](https://docs.rs/monet/badge.svg?version=0.6.1)](https://docs.rs/monet/0.6.1)
  </p>
</div>

Monet is a Rust async web framework, built with [thread-per-core](https://without.boats/blog/thread-per-core/)(aka shared-nothing) architecture
and [structured concurrency](https://blog.yoshuawuyts.com/tree-structured-concurrency/index). Besides its outstanding performance, it is batteries included, and
focuses on simplicity, explicitness and extensibility.

## Usage

```rust
use monet::{
    Path, Rendered, Request, Router, State, View, context, response::Result, router::get
};
use serde::{Deserialize, Serialize};

fn main() {
    let view = View::new("templates");

    monet::Server::new(async move || {
        let router = Router::new().at("/users/{id}/orders", get(orders));

        let config = Config {
            site_name: "Shop".to_owned(),
            db_url: "postgres://localhost/shop".to_owned(),
        };

        let state = State::new()
            .add(Db::connect(&config.db_url).await)
            .add(config)
            .add(view.clone());

        (router, state)
    })
    .bind("127.0.0.1:9527")
    .workers(4)
    .run();
}

async fn orders(req: Request, db: &Db, config: &Config, view: &View) -> Result<Rendered> {
    let Path(UserId { id }) = req.path()?;
    let orders = db.orders(id).await;
    let site = &config.site_name;
    Ok(view.render("orders.html", context! { site, orders })?)
}

#[derive(Clone)]
struct Config { site_name: String, db_url: String }

#[derive(Deserialize)]
struct UserId { id: u64 }

#[derive(Serialize)]
struct Order;

struct Db;

impl Db {
    async fn connect(_url: &str) -> Self { todo!() }

    async fn orders(&self, _user_id: u64) -> Vec<Order> { todo!() }
}
```

## Why Monet

Async Rust has a long-standing problem that keeps catching newcomers. After the honeymoon period,
the same question comes up: why is there so much `Arc<Mutex<T>>` in the code? The database pool,
the cache, the config: pretty much everything ends up wrapped, and it starts to feel like that's
just how async Rust works.

Well, there are mainly two factors behind it. The first is Tokio, the de facto async runtime. Its
scheduler is multi-threaded and work-stealing, so an idle thread can steal a future from a busy one.
There are good reasons for that design, but it means every spawned future must be `Send`, and
anything those futures share must be `Sync`.

The second is Rust itself. A spawned future runs in the background and can outlive the code that
spawned it. The borrow checker can't tell when it will end, so it asks for `'static`: the future
may only hold what it owns, or references to things that live forever.

Put the two together, and a handler can't simply borrow the database pool. It has to own a handle
that's safe to share across threads, which means an `Arc`, plus a `Mutex` for anything that
changes.

The community knows this well. Evan Schwartz's excellent post [Async Rust can be a pleasure to work
with] lays it all out, and Monet is directly inspired by it. After a yearlong effort, I am happy to
report that Monet, as a web framework needs neither `Send` nor `'static`, is ready for public
review!

Monet achieves this through a [thread-per-core] (also called shared-nothing) architecture, combined
with [structured concurrency]. It is multi-threaded, but each worker thread has its own runtime,
router, state, handlers and middleware, and futures never move between threads.
[futures_concurrency] keeps every future scoped to its worker, which waits for all of them to
finish, so nothing outlives the state it borrows. That's why the handler in the example above can
simply take `&Db` and `&Config`. All state is a plain `&T`. Only state that all workers share needs
an `Arc`.

## Features

Besides the ergonomic gain, Monet runs on both Tokio and Compio (io_uring on Linux), and comes with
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
monet = "0.6"
```

To run on Compio instead of Tokio:

```toml
monet = { version = "0.6", features = ["compio-rt"] }
```

## Feature Flags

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

## Benchmarks

The [benchmark] folder has the setup, the code, and a script to run it on your own machine.

On average, Monet on tokio is on par with [Actix-web], 55% faster than [Axum], 78% faster than
[Poem], and 147% faster than [Salvo]. It is 6% slower than [ntex] on tokio, and 11% slower than
ntex on its own io_uring runtime.

<details>
<summary>Full benchmark results</summary>

The below results are from a Linux Docker image built on my machine: Darwin 27.0.0 arm64,
Apple M2 Max, 12 cores.

```text
date:         2026-12-20T14:57:52Z
monet:        0.4.1
axum:         0.8.9
actix-web:    4.21.0
salvo:        1.3.0
poem:         3.1.12
ntex:         4.13.3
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
| hyper | 951434 | 100% | 231 us | 586 us | 0 |
| monet-tokio | 1157593 | 122% | 167 us | 465 us | 0 |
| monet-compio-epoll | 736563 | 77% | 311 us | 689 us | 0 |
| monet-compio-io-uring | 986478 | 104% | 221 us | 539 us | 0 |
| axum | 692661 | 73% | 348 us | 735 us | 0 |
| actix | 1159022 | 122% | 194 us | 667 us | 0 |
| salvo | 453028 | 48% | 536 us | 1330 us | 0 |
| poem | 533033 | 56% | 461 us | 1270 us | 0 |
| ntex-tokio | 1212273 | 127% | 194 us | 307 us | 0 |
| ntex-io-uring | 1244989 | 131% | 98 us | 381 us | 0 |

### json (`/json`)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 842781 | 100% | 279 us | 647 us | 0 |
| monet-tokio | 1127611 | 134% | 176 us | 418 us | 0 |
| monet-compio-epoll | 719940 | 85% | 325 us | 696 us | 0 |
| monet-compio-io-uring | 990205 | 117% | 223 us | 460 us | 0 |
| axum | 672388 | 80% | 357 us | 847 us | 0 |
| actix | 1148954 | 136% | 204 us | 403 us | 0 |
| salvo | 408168 | 48% | 602 us | 1720 us | 0 |
| poem | 694274 | 82% | 346 us | 850 us | 0 |
| ntex-tokio | 1162867 | 138% | 188 us | 474 us | 0 |
| ntex-io-uring | 1245218 | 148% | 99 us | 410 us | 0 |

### path (`/users/42`)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 912797 | 100% | 244 us | 585 us | 0 |
| monet-tokio | 1027461 | 113% | 211 us | 465 us | 0 |
| monet-compio-epoll | 683145 | 75% | 343 us | 737 us | 0 |
| monet-compio-io-uring | 938466 | 103% | 242 us | 435 us | 0 |
| axum | 665970 | 73% | 375 us | 753 us | 0 |
| actix | 1124351 | 123% | 221 us | 276 us | 0 |
| salvo | 403559 | 44% | 619 us | 1420 us | 0 |
| poem | 554422 | 61% | 434 us | 1100 us | 0 |
| ntex-tokio | 1116245 | 122% | 196 us | 751 us | 0 |
| ntex-io-uring | 1192371 | 131% | 122 us | 596 us | 0 |

### echo (`/echo`)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 966554 | 100% | 227 us | 570 us | 0 |
| monet-tokio | 999763 | 103% | 204 us | 484 us | 0 |
| monet-compio-epoll | 678851 | 70% | 347 us | 733 us | 0 |
| monet-compio-io-uring | 926937 | 96% | 237 us | 468 us | 0 |
| axum | 749371 | 78% | 311 us | 842 us | 0 |
| actix | 998343 | 103% | 218 us | 591 us | 0 |
| salvo | 483689 | 50% | 502 us | 1380 us | 0 |
| poem | 650567 | 67% | 367 us | 860 us | 0 |
| ntex-tokio | 1077554 | 111% | 217 us | 458 us | 0 |
| ntex-io-uring | 1150815 | 119% | 129 us | 522 us | 0 |

</details>

[Async Rust can be a pleasure to work with]: https://emschwartz.me/async-rust-can-be-a-pleasure-to-work-with-without-send-sync-static/
[structured concurrency]: https://blog.yoshuawuyts.com/tree-structured-concurrency/index
[thread-per-core]: https://without.boats/blog/thread-per-core/
[futures_concurrency]: https://crates.io/crates/futures-concurrency
[monet-examples]: https://github.com/ugoa/monet/tree/main/examples
[benchmark]: https://github.com/ugoa/monet/tree/main/bench
[Actix-web]: https://github.com/actix/actix-web
[Axum]: https://github.com/tokio-rs/axum
[Poem]: https://github.com/poem-web/poem
[Salvo]: https://github.com/salvo-rs/salvo
[ntex]: https://github.com/ntex-rs/ntex
