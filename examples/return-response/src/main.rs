//! The types a handler can return, and how each one sets the status, the headers and the body.
//!
//! Run it with `cargo run -p return-response`, then try these in another terminal. It listens on
//! `0.0.0.0:9527`.
//!
//! ```sh
//! curl -i 0.0.0.0:9527/str
//! curl -i 0.0.0.0:9527/string
//! curl -i 0.0.0.0:9527/status
//! curl -i 0.0.0.0:9527/status-and-body
//! curl -i 0.0.0.0:9527/html
//! curl -i 0.0.0.0:9527/json
//! curl -i 0.0.0.0:9527/form
//! curl -i 0.0.0.0:9527/bytes
//! curl -i 0.0.0.0:9527/headers
//! curl -i 0.0.0.0:9527/empty
//! curl -i 0.0.0.0:9527/result/7
//! curl -i 0.0.0.0:9527/result/0
//! curl -i 0.0.0.0:9527/builder
//! ```

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode};
use monet::{Error, Form, Json, Path, Request, Router, get, types::Html};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

async fn str(_req: Request) -> &'static str {
    "a static str"
}

async fn string(req: Request) -> String {
    format!("a String for {}", req.uri())
}

async fn status(_req: Request) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn status_and_body(_req: Request) -> (StatusCode, &'static str) {
    (StatusCode::CREATED, "created")
}

async fn html(_req: Request) -> Html<&'static str> {
    Html("<!doctype html><h1>Hello from monet</h1>")
}

async fn json(_req: Request) -> Json<Value> {
    Json(json!({ "id": 1, "name": "monet" }))
}

#[derive(Serialize)]
struct Search {
    q: &'static str,
    page: u32,
}

async fn form(_req: Request) -> Form<Search> {
    Form(Search { q: "rust", page: 1 })
}

async fn bytes(_req: Request) -> Bytes {
    Bytes::from_static(b"raw bytes")
}

async fn headers(_req: Request) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-powered-by", HeaderValue::from_static("monet"));
    headers
}

async fn empty(_req: Request) {}

#[derive(Deserialize)]
struct Id {
    id: u32,
}

async fn result(req: Request) -> Result<(StatusCode, String), Error> {
    let Path(Id { id }) = req.path()?;
    Ok(match id {
        0 => (StatusCode::NOT_FOUND, "no item #0".to_string()),
        id => (StatusCode::OK, format!("item #{id}")),
    })
}

async fn builder(_req: Request) -> http::Response<String> {
    http::Response::builder()
        .status(StatusCode::ACCEPTED)
        .header("x-request-id", "42")
        .body("built by hand".to_string())
        .unwrap()
}

fn main() {
    monet::Server::new(|| {
        Router::new()
            .at("/str", get(str))
            .at("/string", get(string))
            .at("/status", get(status))
            .at("/status-and-body", get(status_and_body))
            .at("/html", get(html))
            .at("/json", get(json))
            .at("/form", get(form))
            .at("/bytes", get(bytes))
            .at("/headers", get(headers))
            .at("/empty", get(empty))
            .at("/result/{id}", get(result))
            .at("/builder", get(builder))
    })
    .bind("0.0.0.0:9527")
    .run();
}
