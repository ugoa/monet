use http::{StatusCode, header};
use monet::{
    Form, Json, Path, Request, Router,
    response::Result,
    router::{any, get, patch, query},
};
use serde::Deserialize;

async fn route(req: Request) -> String {
    format!("{} {}\n", req.method(), req.uri().path())
}

async fn method_not_allowed(req: Request) -> (StatusCode, String) {
    let msg = format!("{} is not allowed here\n", req.method());
    (StatusCode::METHOD_NOT_ALLOWED, msg)
}

#[derive(Deserialize)]
struct Search {
    title: String,
    year: Option<u32>,
}

// `QUERY` asks for data like `GET`, but its query is in the body: here JSON or a form. Any other
// content type gets `415 Unsupported Media Type` from `into_form`.
async fn search(req: Request) -> Result<String> {
    let is_json = req
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"application/json"));
    let Search { title, year } = if is_json {
        let Json(search) = req.into_json().await?;
        search
    } else {
        let Form(search) = req.into_form().await?;
        search
    };
    let year = year.map_or("any year".to_owned(), |year| year.to_string());
    Ok(format!("search for {title:?} in {year}\n"))
}

#[derive(Deserialize)]
struct Post {
    user_id: u32,
    post_id: u32,
}

async fn post_of_user(req: Request) -> Result<String> {
    let Path(Post { user_id, post_id }) = req.path()?;
    Ok(format!("user {user_id}, post {post_id}\n"))
}

#[derive(Deserialize)]
struct File {
    path: String,
}

async fn file(req: Request) -> Result<String> {
    let Path(File { path }) = req.path()?;
    Ok(format!("file {path}\n"))
}

#[derive(Deserialize)]
struct Proxy {
    version: String,
    rest: String,
}

async fn proxy(req: Request) -> Result<String> {
    let Path(Proxy { version, rest }) = req.path()?;
    Ok(format!("api {version}, forward to /{rest}\n"))
}

async fn api_not_found(req: Request) -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, format!("no API at {}\n", req.uri()))
}

async fn not_found(req: Request) -> (StatusCode, String) {
    (
        StatusCode::NOT_FOUND,
        format!("no route for {}\n", req.uri()),
    )
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| {
        let users = Router::new().at("/users", get(route).post(route));
        let api = Router::new()
            .at("/proxy/{*rest}", get(proxy))
            .fallback(api_not_found);

        Router::new()
            .at("/item", get(route).post(route).any(method_not_allowed))
            .at("/item", patch(route))
            .at("/anything", any(route))
            .at("/search", query(search))
            .at("/files/{*path}", get(file))
            .nest(
                "/users/{user_id}",
                Router::new().at("/posts/{post_id}", get(post_of_user)),
            )
            .nest("/api/{version}", api)
            .merge(users)
            .fallback(not_found)
    })
    .bind("127.0.0.1:9527")
    .run();
}
