//! The types a handler can return, and how each one sets the status, the headers and the body.
//!
//! Run it with `cargo run -p return-response`, then try these in another terminal. It listens on
//! `127.0.0.1:9527`.
//!
//! ```sh
//! curl -i 127.0.0.1:9527/str
//! curl -i 127.0.0.1:9527/string
//! curl -i 127.0.0.1:9527/status
//! curl -i 127.0.0.1:9527/status-and-body
//! curl -i 127.0.0.1:9527/html
//! curl -i 127.0.0.1:9527/json
//! curl -i 127.0.0.1:9527/form
//! curl -i 127.0.0.1:9527/bytes
//! curl -i 127.0.0.1:9527/headers
//! curl -i 127.0.0.1:9527/headers-and-body
//! curl -i 127.0.0.1:9527/created
//! curl -i 127.0.0.1:9527/accepted
//! curl -i 127.0.0.1:9527/cookies/set
//! curl -i 127.0.0.1:9527/cookies/clear
//! curl -i 127.0.0.1:9527/redirect
//! curl -i 127.0.0.1:9527/empty
//! curl -i 127.0.0.1:9527/builder
//! ```

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use monet::{
    Form, IntoResponse, Json, Request, Router,
    cookie::{Cookie, SameSite},
    get,
    types::{Html, Redirect},
};
use serde::Serialize;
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
    (StatusCode::IM_A_TEAPOT, "short and stout")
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

/// Headers in front of any body replace the body's own, here its `Content-Type`.
async fn headers_and_body(_req: Request) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css"),
            (header::CACHE_CONTROL, "max-age=60"),
        ],
        "h1 { color: teal; }",
    )
}

/// A status, headers and a body together: the usual answer to a request that created something.
async fn created(_req: Request) -> impl IntoResponse {
    (
        StatusCode::CREATED,
        [(header::LOCATION, "/json")],
        Json(json!({ "id": 1 })),
    )
}

/// A status and headers without a body: the job was accepted, and `Location` says where to check on
/// it.
async fn accepted(_req: Request) -> impl IntoResponse {
    (StatusCode::ACCEPTED, [(header::LOCATION, "/jobs/7")])
}

/// Cookies go where headers go, and each one becomes its own `Set-Cookie` header. The
/// `parse-request` example reads them back.
async fn set_cookies(_req: Request) -> impl IntoResponse {
    let theme = Cookie::build(("theme", "dark"))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .build();
    let lang = Cookie::build(("lang", "en")).path("/").build();
    ([theme, lang], "two cookies set")
}

/// A cookie alone is a response too. To delete a cookie, send it again with the same name and
/// path, already expired.
async fn clear_cookie(_req: Request) -> impl IntoResponse {
    (
        StatusCode::NO_CONTENT,
        Cookie::build("theme").path("/").removal(),
    )
}

/// `303 See Other`, the usual answer to a posted form.
async fn redirect(_req: Request) -> Redirect {
    Redirect::to("/html")
}

async fn empty(_req: Request) {}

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
            .at("/headers-and-body", get(headers_and_body))
            .at("/created", get(created))
            .at("/accepted", get(accepted))
            .at("/cookies/set", get(set_cookies))
            .at("/cookies/clear", get(clear_cookie))
            .at("/redirect", get(redirect))
            .at("/empty", get(empty))
            .at("/builder", get(builder))
    })
    .bind("127.0.0.1:9527")
    .run();
}
