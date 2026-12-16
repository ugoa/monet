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
them to finish. The most visible gain, as the example below shows, is that handlers borrow state
directly, without the `Arc<Mutex<T>>` wrapping that most other frameworks require. State that all
workers must see, such as a global rate limiter, still lives behind an `Arc`; everything else is a
plain `&T`.

Besides this ergonomic gain, Monet runs on both Tokio and Compio (io_uring on Linux), and comes with
many other essential features to run a web application:

* HTTP/1.x and HTTP/2
* TLS
* Server-sent events (SSE)
* WebSocket
* gRPC
* Built-in middlewares, and your own with the `Middleware` trait
* Request parsers for JSON, forms, bytes and more
* Streaming multipart
* HTML template rendering
* Static files
* Routing
* The HTTP `QUERY` method
* Cookies
* Compression

## Example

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

## Examples

Check out the [examples][monet-examples] directory for sample projects that show how to use Monet.

Run one with `cargo run -p <name>`, and add `--features compio-rt` to run it on Compio.

## Getting started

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

## Performance

Monet's throughput is on par with hyper, axum and actix-web. The [benchmark] folder has the setup,
the numbers, and a script to run it on your own machine. Below are the results from my machine:

```text
date:         2026-12-16T10:48:41Z
monet:        0.4.0
axum:         0.8.9
actix-web:    4.21.0
rustc:        rustc 1.100.1 (20ddd0171 2026-11-25)
profile:      release, lto = fat, codegen-units = 1
os:           Darwin 27.0.0 arm64
cpu:          Apple M2 Max, 12 cores
wrk:          wrk 4.2.0 [kqueue] Copyright (C) 2012 Will Glozer
settings:     WORKERS=4 THREADS=4 CONNECTIONS=256 DURATION=15s WARMUP=5s ROUNDS=3
pinning:      server none, wrk none
address:      127.0.0.1:39720
```

### plaintext (/plaintext)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 107176 | 100% | 2290 us | 3230 us | 0 |
| monet-tokio | 105094 | 98% | 2370 us | 3710 us | 0 |
| monet-compio | 104661 | 98% | 2390 us | 3340 us | 0 |
| axum | 108864 | 102% | 2280 us | 3230 us | 0 |
| actix | 104594 | 98% | 2350 us | 3710 us | 0 |

### json (/json)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 108454 | 100% | 2270 us | 3250 us | 0 |
| monet-tokio | 104697 | 97% | 2380 us | 3700 us | 0 |
| monet-compio | 104339 | 96% | 2400 us | 3330 us | 0 |
| axum | 108644 | 100% | 2290 us | 3230 us | 0 |
| actix | 104505 | 96% | 2360 us | 3720 us | 0 |

### path (/users/42)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 106970 | 100% | 2280 us | 3250 us | 0 |
| monet-tokio | 104716 | 98% | 2380 us | 3690 us | 0 |
| monet-compio | 102793 | 96% | 2410 us | 3330 us | 0 |
| axum | 104789 | 98% | 2330 us | 3260 us | 0 |
| actix | 104107 | 97% | 2370 us | 3720 us | 0 |

### echo (/echo)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 104425 | 100% | 2380 us | 3380 us | 0 |
| monet-tokio | 101126 | 97% | 2460 us | 3840 us | 0 |
| monet-compio | 100129 | 96% | 2480 us | 3430 us | 0 |
| axum | 101118 | 97% | 2420 us | 3380 us | 0 |
| actix | 102926 | 99% | 2430 us | 3780 us | 0 |


## License

MIT

[Async Rust can be a pleasure to work with]: https://emschwartz.me/async-rust-can-be-a-pleasure-to-work-with-without-send-sync-static/
[structured concurrency]: https://blog.yoshuawuyts.com/tree-structured-concurrency/index
[thread-per-core]: https://without.boats/blog/thread-per-core/
[futures_concurrency]: https://crates.io/crates/futures-concurrency
[monet-examples]: https://github.com/ugoa/monet/tree/main/examples
[benchmark]: https://github.com/ugoa/monet/tree/main/bench
