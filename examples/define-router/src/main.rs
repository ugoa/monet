//! The ways to build a router: method routes, path parameters, catch-alls, `nest`, `merge`,
//! `serve_dir` and fallbacks.
//!
//! Run it with `cargo run -p define-router`, then try these in another terminal. It listens on
//! `127.0.0.1:9527`.
//!
//! ```sh
//! curl 127.0.0.1:9527/item
//! curl -X POST 127.0.0.1:9527/item
//! curl -X DELETE 127.0.0.1:9527/item
//! curl -X PATCH 127.0.0.1:9527/item     # added by a second `.at("/item", ..)`
//! curl -X PUT 127.0.0.1:9527/item       # 405, from the route's `.fallback(..)`
//! curl -X POST 127.0.0.1:9527/anything
//!
//! curl 127.0.0.1:9527/public/hello
//! curl 127.0.0.1:9527/users/35/posts/7
//!
//! curl 127.0.0.1:9527/users
//! curl -X POST 127.0.0.1:9527/users
//!
//! curl 127.0.0.1:9527/files/docs/2024/report.pdf
//! curl 127.0.0.1:9527/api/v2/proxy/users/7/posts
//!
//! curl 127.0.0.1:9527/nowhere           # 404, from the router's `.fallback(..)`
//! ```

use http::StatusCode;
use monet::{
    Path, Request, Router, get, post,
    response::Result,
    router::{fallback, patch},
};
use serde::Deserialize;

async fn read(_req: Request) -> &'static str {
    "read"
}

async fn create(_req: Request) -> &'static str {
    "create"
}

async fn remove(_req: Request) -> &'static str {
    "remove"
}

async fn update(_req: Request) -> &'static str {
    "update"
}

async fn method_not_allowed(req: Request) -> (StatusCode, String) {
    let msg = format!("{} is not allowed here", req.method());
    (StatusCode::METHOD_NOT_ALLOWED, msg)
}

async fn anything(req: Request) -> String {
    format!("any method works: {}", req.method())
}

async fn not_found(req: Request) -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, format!("no route for {}", req.uri()))
}

async fn hello(_req: Request) -> &'static str {
    "hello from /public/hello"
}

#[derive(Deserialize)]
struct Post {
    user_id: u32,
    post_id: u32,
}

async fn post_of_user(req: Request) -> Result<String> {
    let Path(Post { user_id, post_id }) = req.path()?;
    Ok(format!("user {user_id}, post #{post_id}"))
}

async fn list_users(_req: Request) -> &'static str {
    "all users"
}

async fn create_user(_req: Request) -> &'static str {
    "user created"
}

#[derive(Deserialize)]
struct File {
    path: String,
}

async fn file(req: Request) -> Result<String> {
    let Path(File { path }) = req.path()?;
    Ok(format!("file: {path}"))
}

#[derive(Deserialize)]
struct Proxy {
    version: String,
    rest: String,
}

async fn proxy(req: Request) -> Result<String> {
    let Path(Proxy { version, rest }) = req.path()?;
    Ok(format!("api {version}, forward to /{rest}"))
}

fn main() {
    monet::Server::new(move || {
        Router::new()
            .at(
                "/item",
                get(read)
                    .post(create)
                    .delete(remove)
                    .fallback(method_not_allowed),
            )
            .at("/item", patch(update))
            .at("/anything", fallback(anything))
            .nest("/public", Router::new().at("/hello", get(hello)))
            .nest(
                "/users/{user_id}",
                Router::new().at("/posts/{post_id}", get(post_of_user)),
            )
            .merge(Router::new().at("/users", get(list_users)))
            .merge(Router::new().at("/users", post(create_user)))
            .at("/files/{*path}", get(file))
            .nest(
                "/api/{version}",
                Router::new().at("/proxy/{*rest}", get(proxy)),
            )
            .fallback(not_found)
    })
    .bind("127.0.0.1:9527")
    .run();
}
