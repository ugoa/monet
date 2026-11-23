use http::StatusCode;
use monet::{
    Error, Path, Request, Router, ServeDir, get, post,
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

async fn post_of_user(req: Request) -> Result<String, Error> {
    let Path(Post { user_id, post_id }) = req.path()?;
    Ok(format!("user {user_id}, post #{post_id}"))
}

fn public() -> Router {
    Router::new().at("/hello", get(hello))
}

fn posts() -> Router {
    Router::new().at("/posts/{post_id}", get(post_of_user))
}

async fn list_users(_req: Request) -> &'static str {
    "all users"
}

async fn create_user(_req: Request) -> &'static str {
    "user created"
}

fn users() -> Router {
    Router::new().at("/users", get(list_users))
}

fn admin() -> Router {
    Router::new().at("/users", post(create_user))
}

#[derive(Deserialize)]
struct File {
    path: String,
}

async fn file(req: Request) -> Result<String, Error> {
    let Path(File { path }) = req.path()?;
    Ok(format!("file: {path}"))
}

#[derive(Deserialize)]
struct Proxy {
    version: String,
    rest: String,
}

async fn proxy(req: Request) -> Result<String, Error> {
    let Path(Proxy { version, rest }) = req.path()?;
    Ok(format!("api {version}, forward to /{rest}"))
}

fn main() {
    let assets = concat!(env!("CARGO_MANIFEST_DIR"), "/assets");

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
            .nest("/public", public())
            .nest("/users/{user_id}", posts())
            .merge(users())
            .merge(admin())
            .at("/files/{*path}", get(file))
            .nest(
                "/api/{version}",
                Router::new().at("/proxy/{*rest}", get(proxy)),
            )
            .serve_dir("/assets", ServeDir::new(assets))
            .fallback(not_found)
    })
    .bind("0.0.0.0:9527")
    .run();
}
