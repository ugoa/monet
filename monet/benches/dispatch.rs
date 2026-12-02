//! What monet itself costs per request: routing, middleware, states and extraction, measured by
//! dispatching through a `TestClient`, so that no socket, no HTTP parser and no runtime is part
//! of the time. The futures run on a plain executor, since none of these handlers waits.
//!
//! Run with `cargo bench -p monet --bench dispatch`. To compare a change with the code before it:
//!
//! ```sh
//! cargo bench -p monet --bench dispatch -- --save-baseline before
//! # make the change
//! cargo bench -p monet --bench dispatch -- --baseline before
//! ```

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use futures::executor::block_on;
use http::Method;
use monet::{
    Json, Next, Path, Request, Response, Router, States, get, post,
    response::Result,
    test::{TestClient, TestRequest, bytes},
};
use serde::{Deserialize, Serialize};

/// Sends the request and reads the whole body, as a connection would.
fn send(req: TestRequest<'_>) -> usize {
    block_on(async { bytes(req.await).await.len() })
}

async fn hello(_req: Request) -> &'static str {
    "Hello, World!"
}

fn plaintext(c: &mut Criterion) {
    let client = TestClient::new(Router::new().at("/", get(hello)));
    c.bench_function("plaintext", |b| {
        b.iter(|| send(client.request(Method::GET, black_box("/"))))
    });
}

/// The last of many static routes, so that the router can't find it early.
fn routing(c: &mut Criterion) {
    let mut group = c.benchmark_group("routing");
    for routes in [10, 100, 1000] {
        let mut router = Router::new();
        for i in 0..routes {
            router = router.at(&format!("/section-{}/page-{i}", i % 10), get(hello));
        }
        let client = TestClient::new(router);
        let last = format!("/section-{}/page-{}", (routes - 1) % 10, routes - 1);
        group.bench_with_input(BenchmarkId::new("static", routes), &last, |b, uri| {
            b.iter(|| send(client.request(Method::GET, uri)))
        });
    }
    group.finish();
}

#[derive(Deserialize)]
struct Post {
    user: u32,
    post: u32,
}

async fn post_of_user(req: Request) -> Result<String> {
    let Path(Post { user, post }) = req.path()?;
    Ok(format!("post {post} of user {user}"))
}

fn path_params(c: &mut Criterion) {
    let router = Router::new().at("/users/{user}/posts/{post}", get(post_of_user));
    let client = TestClient::new(router);
    c.bench_function("path_params", |b| {
        b.iter(|| send(client.request(Method::GET, black_box("/users/42/posts/7"))))
    });
}

async fn pass(req: Request, next: Next<'_>) -> Response {
    next.run(req).await
}

/// A route under a stack of middleware that each pass the request on.
fn middleware(c: &mut Criterion) {
    let mut group = c.benchmark_group("middleware");
    for layers in [0, 1, 5, 10] {
        let mut router = Router::new().at("/", get(hello));
        for _ in 0..layers {
            router = router.wrap(pass);
        }
        let client = TestClient::new(router);
        group.bench_with_input(BenchmarkId::from_parameter(layers), &layers, |b, _| {
            b.iter(|| send(client.request(Method::GET, "/")))
        });
    }
    group.finish();
}

struct Config(&'static str);
struct Db(u32);
struct Cache(u32);
struct Metrics(u32);

async fn four_states(_req: Request, cfg: &Config, db: &Db, cache: &Cache, m: &Metrics) -> String {
    format!("{} {}", cfg.0, db.0 + cache.0 + m.0)
}

async fn no_state(_req: Request) -> String {
    format!("{} {}", "app", 6)
}

/// What borrowing states costs over a handler that builds the same answer without them.
fn states(c: &mut Criterion) {
    let router = Router::new()
        .at("/none", get(no_state))
        .at("/four", get(four_states));
    let states = States::new()
        .add(Config("app"))
        .add(Db(1))
        .add(Cache(2))
        .add(Metrics(3));
    let client = TestClient::new((router, states));
    let mut group = c.benchmark_group("states");
    for (name, uri) in [("0", "/none"), ("4", "/four")] {
        group.bench_function(name, |b| b.iter(|| send(client.request(Method::GET, uri))));
    }
    group.finish();
}

#[derive(Deserialize, Serialize)]
struct Message {
    id: u64,
    name: String,
    tags: Vec<String>,
}

async fn echo_json(req: Request) -> Result<Json<Message>> {
    Ok(req.into_json::<Message>().await?)
}

fn json(c: &mut Criterion) {
    let client = TestClient::new(Router::new().at("/echo", post(echo_json)));
    let body = r#"{"id":42,"name":"monet","tags":["fast","thread-per-core","hyper"]}"#;
    let mut group = c.benchmark_group("json");
    group.throughput(Throughput::Bytes(body.len() as u64));
    group.bench_function("echo", |b| {
        b.iter(|| {
            let req = client
                .request(Method::POST, "/echo")
                .header("content-type", "application/json")
                .body(body);
            send(req)
        })
    });
    group.finish();
}

criterion_group!(
    benches,
    plaintext,
    routing,
    path_params,
    middleware,
    states,
    json
);
criterion_main!(benches);
