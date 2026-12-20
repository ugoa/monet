use monet::http::{StatusCode, header};
use monet::{
    Html, IntoResponse, Json, Page, Redirect, Request, Router, State, View, context, router::get,
};
use serde_json::{Value, json};

async fn str(_req: Request) -> &'static str {
    "a static str\n"
}

async fn status(_req: Request) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn status_and_body(_req: Request) -> (StatusCode, &'static str) {
    (StatusCode::IM_A_TEAPOT, "short and stout\n")
}

async fn html(_req: Request) -> Html<&'static str> {
    Html("<!doctype html><h1>Hello from monet</h1>")
}

/// The template's name sets the `Content-Type`: `text/html` here, `text/plain` for robots.txt.
async fn page(_req: Request, view: &View) -> Page {
    view.render("page.html", context! { title: "Hello from a template" })
}

async fn robots(_req: Request, view: &View) -> Page {
    view.render("robots.txt", context! { private: "/admin" })
}

async fn json(_req: Request) -> Json<Value> {
    Json(json!({ "id": 1, "name": "monet" }))
}

async fn headers(_req: Request) -> impl IntoResponse {
    [("x-powered-by", "monet"), ("x-frame-options", "DENY")]
}

/// Headers in front of a body replace the body's own, here its `Content-Type`.
async fn headers_and_body(_req: Request) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css")],
        "h1 { color: teal; }\n",
    )
}

async fn status_headers_and_body(_req: Request) -> impl IntoResponse {
    (
        StatusCode::CREATED,
        [(header::LOCATION, "/json")],
        Json(json!({ "id": 1 })),
    )
}

async fn redirect(_req: Request) -> Redirect {
    Redirect::to("/html")
}

async fn empty(_req: Request) {}

async fn builder(_req: Request) -> monet::http::Response<String> {
    monet::http::Response::builder()
        .status(StatusCode::ACCEPTED)
        .header("x-request-id", "42")
        .body("built by hand\n".to_string())
        .unwrap()
}

fn main() {
    tracing_subscriber::fmt().init();

    let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
    monet::Server::new(move || {
        let router = Router::new()
            .at("/str", get(str))
            .at("/status", get(status))
            .at("/status-and-body", get(status_and_body))
            .at("/html", get(html))
            .at("/page", get(page))
            .at("/robots.txt", get(robots))
            .at("/json", get(json))
            .at("/headers", get(headers))
            .at("/headers-and-body", get(headers_and_body))
            .at("/status-headers-and-body", get(status_headers_and_body))
            .at("/redirect", get(redirect))
            .at("/empty", get(empty))
            .at("/builder", get(builder));
        (router, State::new().add(view.clone()))
    })
    .bind("127.0.0.1:9527")
    .run();
}
