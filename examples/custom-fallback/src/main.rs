use http::StatusCode;
use monet::{Path, Request, Router, get, router::any};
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
    tracing_subscriber::fmt().init();

    monet::Server::new(move || {
        Router::new()
            .at("/item", get(read).any(warn_invalid_method))
            .at("/anything", any(warn_invalid_method))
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
