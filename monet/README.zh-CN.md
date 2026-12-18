<div align="center">
  <h1>Monet</h1>
  <p>
    <strong>异步 Rust 的 Web 开发，不必到处写 <code>Arc&lt;Mutex&lt;T&gt;&gt;</code></strong>
  </p>
  <p>

[![CI](https://github.com/ugoa/monet/actions/workflows/ci.yml/badge.svg)](https://github.com/ugoa/monet/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/monet)](https://crates.io/crates/monet)
![MSRV](https://img.shields.io/badge/rustc-1.95+-ab6000.svg)
  </p>
</div>


## 为什么是 Monet

异步 Rust 里有个老问题，几乎每个新手都会撞上。新鲜劲儿刚过，他们就开始犯嘀咕：为什么我的代码里到处都是 `Arc<Mutex<T>>`？刨根究底一番，发现问题出在 Tokio，也就是他们多半正在用的那个运行时。运行 future 主要靠它的 `spawn()`，而 `spawn()` 要求 future 满足 `Send + 'static`。这意味着 future 必须拥有它用到的所有东西，而且这些东西都得能安全地移到别的线程上。而在一个 Web 应用里，这几乎就是你的全部家当：数据库连接池、缓存、配置，等等。于是一转眼，你把什么都裹进了 `Arc<Mutex<T>>`，还以为异步 Rust 本来就该这么写。

其实不必如此。

造成这种局面有两个原因。第一个是 Tokio——Rust 事实上的标准异步运行时。它用的是多线程的工作窃取调度器。这种设计有很多站得住脚的理由，但最大的缺点是：它 spawn 出来的 future 必须是 `Send`，因为它可能被别的线程窃走。那么这些 future 共享的数据自然也必须 `Sync`。

第二个原因来自 Rust 本身。spawn 出去的 future 在后台运行，由运行时托管，它的寿命可能长过 spawn 它的那段代码。借用检查器无从得知 future 何时结束，所以要求 `'static`：future 只能持有自己拥有的值，或者指向永久存活的值的引用。

好在社区早就注意到这个问题了。Evan Schwartz 那篇精彩的 [Async Rust can be a pleasure to work with] 把这件事讲得很透：根因是什么、有哪些可行的解法、以及背后的道理。坦白讲，Monet 就是直接受这篇文章启发而来的。经过一年的打磨，现在有了这样一个 Web 框架——不再需要 `Send`，也不再需要 `'static`！

Monet 靠的是 [每核一线程][thread-per-core]（也叫“无共享”，shared-nothing）架构和[结构化并发]。它是多线程的，但每个工作线程都有自己独立的运行时、路由、状态、处理函数（handler）和中间件。它用 [futures_concurrency] 把 future 的作用域限制住，并等待它们全部完成。最直观的收益——下面的例子就能看出来——是处理函数可以直接借用状态，不必像其他框架那样套一层 `Arc<Mutex<T>>`。所有工作线程都必须看到的状态，比如一个全局限流器，仍然放在 `Arc` 后面；其余的，就是一个普通的 `&T`。

除了写起来顺手之外，Monet 既能跑在 Tokio 上，也能跑在 Compio 上（Linux 下走 io_uring），并且自带运行一个 Web 应用所需的一整套常用能力：

* HTTP/1.x 与 HTTP/2
* TLS
* 服务器发送事件（SSE）
* WebSocket
* gRPC
* 内置中间件，也可以通过 `Middleware` trait 写自己的
* 请求解析：JSON、表单、原始字节等
* 流式 multipart
* HTML 模板渲染
* 静态文件
* 路由
* HTTP `QUERY` 方法
* Cookie
* 压缩

## 示例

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

## 示例项目

示例项目都在 [examples][monet-examples] 目录里，可以看看 Monet 实际怎么用。

用 `cargo run -p <name>` 运行其中一个；加上 `--features compio-rt` 就能让它跑在 Compio 上。

## 快速上手

```toml
[dependencies]
monet = "0.4"
```

如果想用 Compio 而不是 Tokio：

```toml
monet = { version = "0.4", default-features = false, features = ["compio-rt"] }
```

## 特性开关

- `tokio-rt`：让 monet 跑在 tokio 上，默认开启。
- `compio-rt`：让 monet 跑在 compio 上，它在 Linux 下使用 io_uring。
- `websocket`：用 `req.into_websocket()` 把请求升级为 WebSocket。
- `cookie`：用 `req.cookie(name)` 读取请求中的 Cookie。
- `multipart`：用 `into_multipart` 逐字段读取 `multipart/form-data`，或用 `into_multipart_form` 直接解析进结构体。
- `compression`：引入 `Compression` 中间件，支持 Brotli、Zstandard、gzip 和 deflate 压缩响应。
- `http2`：在提供 HTTP/1.1 的同时支持 HTTP/2，也包括不带 TLS 的 HTTP/2（h2c）。
- `tls`：通过 `bind_tls` 使用 rustls 提供 HTTPS，并同时开启 `http2`。
- `grpc`：用普通的处理函数就能处理 gRPC 调用，配合 `req.into_grpc()` 和 `grpc::Reply`，并同时开启 `http2`。
- `view`：用 `View::render` 和 `context!` 渲染 Jinja 模板，底层是 minijinja。

## 性能

Monet 的吞吐量与 hyper、axum、actix-web 处于同一水平。[benchmark] 目录里有测试环境、数据和一份可以在你自己机器上跑的脚本。下面是我这台机器上的结果：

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

| 服务器 | req/s | 相对 hyper | p50 | p99 | 错误数 |
|---|---:|---:|---:|---:|---:|
| hyper | 107176 | 100% | 2290 us | 3230 us | 0 |
| monet-tokio | 105094 | 98% | 2370 us | 3710 us | 0 |
| monet-compio | 104661 | 98% | 2390 us | 3340 us | 0 |
| axum | 108864 | 102% | 2280 us | 3230 us | 0 |
| actix | 104594 | 98% | 2350 us | 3710 us | 0 |

### json (/json)

| 服务器 | req/s | 相对 hyper | p50 | p99 | 错误数 |
|---|---:|---:|---:|---:|---:|
| hyper | 108454 | 100% | 2270 us | 3250 us | 0 |
| monet-tokio | 104697 | 97% | 2380 us | 3700 us | 0 |
| monet-compio | 104339 | 96% | 2400 us | 3330 us | 0 |
| axum | 108644 | 100% | 2290 us | 3230 us | 0 |
| actix | 104505 | 96% | 2360 us | 3720 us | 0 |

### path (/users/42)

| 服务器 | req/s | 相对 hyper | p50 | p99 | 错误数 |
|---|---:|---:|---:|---:|---:|
| hyper | 106970 | 100% | 2280 us | 3250 us | 0 |
| monet-tokio | 104716 | 98% | 2380 us | 3690 us | 0 |
| monet-compio | 102793 | 96% | 2410 us | 3330 us | 0 |
| axum | 104789 | 98% | 2330 us | 3260 us | 0 |
| actix | 104107 | 97% | 2370 us | 3720 us | 0 |

### echo (/echo)

| 服务器 | req/s | 相对 hyper | p50 | p99 | 错误数 |
|---|---:|---:|---:|---:|---:|
| hyper | 104425 | 100% | 2380 us | 3380 us | 0 |
| monet-tokio | 101126 | 97% | 2460 us | 3840 us | 0 |
| monet-compio | 100129 | 96% | 2480 us | 3430 us | 0 |
| axum | 101118 | 97% | 2420 us | 3380 us | 0 |
| actix | 102926 | 99% | 2430 us | 3780 us | 0 |


## 许可协议

MIT

[Async Rust can be a pleasure to work with]: https://emschwartz.me/async-rust-can-be-a-pleasure-to-work-with-without-send-sync-static/
[结构化并发]: https://blog.yoshuawuyts.com/tree-structured-concurrency/index
[thread-per-core]: https://without.boats/blog/thread-per-core/
[futures_concurrency]: https://crates.io/crates/futures-concurrency
[monet-examples]: https://github.com/ugoa/monet/tree/main/examples
[benchmark]: https://github.com/ugoa/monet/tree/main/bench
