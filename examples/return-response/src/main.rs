use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use monet::{
    Form, Html, IntoResponse, Json, Page, Path, Redirect, Request, Router, State, View,
    cookie::{Cookie, SameSite},
    get, render,
    response::Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const SITE: &str = "http://127.0.0.1:9527";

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

/// A rendered template. Its name decides the `Content-Type`, here `text/html`.
async fn page(_req: Request) -> Page {
    render!("page.html", title => "Hello from a template")
}

async fn robots(_req: Request) -> Page {
    render!("robots.txt", site => SITE)
}

async fn sitemap(_req: Request) -> Page {
    render!("sitemap.xml", site => SITE, paths => ["/html", "/page"])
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

/// An array of names and values is shorter than a `HeaderMap`, and is a response by itself too.
async fn header_array(_req: Request) -> impl IntoResponse {
    [("x-powered-by", "monet"), ("x-frame-options", "DENY")]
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

/// A name that appears twice is sent twice.
async fn repeated_headers(_req: Request) -> impl IntoResponse {
    (
        [
            (header::LINK, "</style.css>; rel=preload; as=style"),
            (header::LINK, "</app.js>; rel=preload; as=script"),
        ],
        Html("<!doctype html><h1>Two Link headers</h1>"),
    )
}

#[derive(Deserialize)]
struct File {
    name: String,
}

/// A value can be a `String`. One that isn't valid in a header, such as a name with a line break,
/// makes the response a `500`, whatever the status in front.
async fn dynamic_header(req: Request) -> Result<impl IntoResponse> {
    let Path(File { name }) = req.path()?;
    Ok((
        StatusCode::CREATED,
        [("x-saved-as", format!("{name}.txt"))],
        "saved",
    ))
}

/// A status, headers and a body together: the usual answer to a request that created something.
async fn created(_req: Request) -> impl IntoResponse {
    (
        StatusCode::CREATED,
        [(header::LOCATION, "/json")],
        Json(json!({ "id": 1 })),
    )
}

/// A status and headers without a body: the job was accepted, `Location` says where to check on it,
/// and `Retry-After` how many seconds to wait first.
async fn accepted(_req: Request) -> impl IntoResponse {
    (
        StatusCode::ACCEPTED,
        [(header::LOCATION, "/jobs/7"), (header::RETRY_AFTER, "5")],
    )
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
    tracing_subscriber::fmt().init();

    let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
    monet::Server::new(move || {
        let router = Router::new()
            .at("/str", get(str))
            .at("/string", get(string))
            .at("/status", get(status))
            .at("/status-and-body", get(status_and_body))
            .at("/html", get(html))
            .at("/page", get(page))
            .at("/robots.txt", get(robots))
            .at("/sitemap.xml", get(sitemap))
            .at("/json", get(json))
            .at("/form", get(form))
            .at("/bytes", get(bytes))
            .at("/headers", get(headers))
            .at("/header-array", get(header_array))
            .at("/headers-and-body", get(headers_and_body))
            .at("/repeated-headers", get(repeated_headers))
            .at("/dynamic-header/{name}", get(dynamic_header))
            .at("/created", get(created))
            .at("/accepted", get(accepted))
            .at("/cookies/set", get(set_cookies))
            .at("/cookies/clear", get(clear_cookie))
            .at("/redirect", get(redirect))
            .at("/empty", get(empty))
            .at("/builder", get(builder));
        (router, State::new().add(view.clone()))
    })
    .bind("127.0.0.1:9527")
    .run();
}
