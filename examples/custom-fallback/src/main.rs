//! Fallbacks at three levels: a route's fallback handles the methods it has no handler for, a
//! nested router's fallback handles the paths under its prefix, and the router's fallback handles
//! everything else. Each one answers 200 here, to show that a fallback can return any response.
//!
//! Run it with `cargo run -p custom-fallback`, then try these in another terminal. Unlike the other
//! examples, it listens on `127.0.0.1:9527`.
//!
//! ```sh
//! curl 127.0.0.1:9527/item                       # read
//! curl -X POST 127.0.0.1:9527/item               # the route's fallback
//! curl -X DELETE 127.0.0.1:9527/anything         # a route that is only a fallback
//!
//! curl 127.0.0.1:9527/api/v1/proxy/users/7       # version: v1, Rest: users/7
//! curl 127.0.0.1:9527/api/v1/nope                # the nested router's fallback
//! curl 127.0.0.1:9527/api/v1                     # the nested fallback also covers the prefix
//! curl 127.0.0.1:9527/api/v1/                    # in both forms
//!
//! curl 127.0.0.1:9527/nowhere                    # the router's fallback
//! ```

use http::StatusCode;
use monet::{Path, Request, Router, get, router::fallback};
use serde::Deserialize;

async fn read(_req: Request) -> &'static str {
    "read"
}

async fn warn_invalid_method(req: Request) -> String {
    format!("{} is not allowed here, return 200 anyway", req.method())
}

async fn nested_inner_fallback(req: Request) -> (StatusCode, String) {
    (
        StatusCode::OK,
        format!("Inner: Invalid path {}, return 200 anyway", req.uri()),
    )
}

async fn global_fallback(req: Request) -> (StatusCode, String) {
    (
        StatusCode::OK,
        format!("Global: Invalid path {}, return 200 anyway", req.uri()),
    )
}

#[derive(Deserialize)]
struct Segment {
    version: String,
    rest: String,
}

async fn proxy(req: Request) -> String {
    let Path(Segment { version, rest }) = req.path().unwrap();
    format!("version: {version}, Rest: {rest} ")
}

fn main() {
    monet::Server::new(move || {
        Router::new()
            .at("/item", get(read).fallback(warn_invalid_method))
            .at("/anything", fallback(warn_invalid_method))
            .nest(
                "/api/{version}",
                Router::new()
                    .at("/proxy/{*rest}", get(proxy))
                    .fallback(nested_inner_fallback),
            )
            .fallback(global_fallback)
    })
    .bind(("127.0.0.1", 9527))
    .run();
}
