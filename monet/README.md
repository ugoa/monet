<div align="center">
  <h1>Monet</h1>
  <p>
    <strong>A Rust async web framework without Send + Sync + 'static</strong>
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
[structured concurrency]. It is multi-threaded, where each worker has its own runtime, router, state,
handlers, middlewares. And it use [futures_concurrency] to keep the futures scoped and wait them to
finish. The most obvious improvement, as the example below shows, is that you can directly borrow state from
handler, without having to wrap them as Arc<Mutex<T>> as what most of other frameworks requires to do.
Besides this ergonoimc improvement, monet supports both Tokio and Compio(io_uring on Linux 5.19 after),
and many other features such as:

* HTTP/1.x and HTTP/2
* TLS
* Server-sent Event(SSE)
* WebSocket
* gRPC
* Builtin middlewares, and extendable middleware system
* Request parsers for Json, Form, Bytes and more
* Multipart stream
* Html template rendering
* Static assets
* Routing
* HTTP `QUERY` Method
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

Checkout the [examples][monet-examples]  directory which contains sample projects of how to use `monet`.

Run it with `cargo run -p <name>`, and add `--features compio-rt` to run it on compio.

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

Run one with `cargo run -p <name>`, and add `--features compio-rt` to run it on compio.

## Performance

monet's throughput is on par with hyper, axum and actix-web:
The [benchmark] folder has the setup, the numbers, and a
script to run it on your own machine. Below is the result on my local machine:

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

## plaintext (/plaintext)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 107176 | 100% | 2290 us | 3230 us | 0 |
| monet-tokio | 105094 | 98% | 2370 us | 3710 us | 0 |
| monet-compio | 104661 | 98% | 2390 us | 3340 us | 0 |
| axum | 108864 | 102% | 2280 us | 3230 us | 0 |
| actix | 104594 | 98% | 2350 us | 3710 us | 0 |

## json (/json)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 108454 | 100% | 2270 us | 3250 us | 0 |
| monet-tokio | 104697 | 97% | 2380 us | 3700 us | 0 |
| monet-compio | 104339 | 96% | 2400 us | 3330 us | 0 |
| axum | 108644 | 100% | 2290 us | 3230 us | 0 |
| actix | 104505 | 96% | 2360 us | 3720 us | 0 |

## path (/users/42)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 106970 | 100% | 2280 us | 3250 us | 0 |
| monet-tokio | 104716 | 98% | 2380 us | 3690 us | 0 |
| monet-compio | 102793 | 96% | 2410 us | 3330 us | 0 |
| axum | 104789 | 98% | 2330 us | 3260 us | 0 |
| actix | 104107 | 97% | 2370 us | 3720 us | 0 |

## echo (/echo)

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
