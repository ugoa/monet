//! The ways to read a request: path parameters, queries, headers, cookies, forms, uploads, JSON,
//! the raw body, and a value that a middleware adds.
//!
//! Run it with `cargo run -p parse-request`, then try these in another terminal. It listens on
//! `127.0.0.1:9527`.
//!
//! ```sh
//! curl 127.0.0.1:9527/path/42/alice
//! curl '127.0.0.1:9527/query?page=2&per_page=10'
//! curl '127.0.0.1:9527/raw-query?a=1&b'
//! curl -H 'user-agent: demo' 127.0.0.1:9527/headers
//! curl -b 'theme=dark; lang=en' 127.0.0.1:9527/cookies
//! curl -d 'name=alice&email=a@b.c' 127.0.0.1:9527/form
//! curl -F title=holiday -F photo=@Cargo.toml 127.0.0.1:9527/upload
//! curl -i -d 'title=holiday' 127.0.0.1:9527/upload         # 415: not a multipart form
//! curl -H 'content-type: application/json' -d '{"email":"a@b.c","password":"x"}' 127.0.0.1:9527/json
//! curl -d 'raw bytes' 127.0.0.1:9527/bytes
//!
//! curl -H 'user: alice' 127.0.0.1:9527/me
//! curl 127.0.0.1:9527/me                                  # 401
//! ```

use http::StatusCode;
use monet::{
    Form, IntoResponse, Json, Next, Path, Request, Response, Router, get, post, response::Result,
    types::Query,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct User {
    id: u32,
    name: String,
}

async fn path(req: Request) -> Result<String> {
    let Path(User { id, name }) = req.path()?;
    Ok(format!("id: {id}, name: {name}"))
}

#[derive(Deserialize)]
struct Pagination {
    page: u32,
    per_page: u32,
}

async fn query(req: Request) -> Result<String> {
    let Query(Pagination { page, per_page }) = req.query_params()?;
    Ok(format!("page {page}, {per_page} per page"))
}

async fn raw_query(req: Request) -> String {
    format!("{:?}", req.raw_query())
}

async fn headers(req: Request) -> String {
    format!("{:?}", req.headers().get("user-agent"))
}

async fn cookies(req: Request) -> String {
    let theme = match req.cookie("theme") {
        Some(theme) => theme.value().to_string(),
        None => "not set".to_string(),
    };
    let all: Vec<String> = req
        .cookies()
        .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
        .collect();
    format!("theme: {theme}; all cookies: {}", all.join(", "))
}

#[derive(Deserialize)]
struct SignUp {
    name: String,
    email: String,
}

async fn form(req: Request) -> Result<String> {
    let Form(SignUp { name, email }) = req.into_form().await?;
    Ok(format!("{name} <{email}>"))
}

/// A `multipart/form-data` body, which a browser sends for a form with a file. The fields come one
/// at a time, and a file is read chunk by chunk, so a large one needn't fit in memory. The whole
/// body is limited like any other, to 2 MiB unless `BodyLimit` says otherwise.
async fn multipart_upload(req: Request) -> Result<String> {
    let mut form = req.into_multipart()?;
    let mut lines = Vec::new();
    while let Some(mut field) = form.next_field().await? {
        let name = field.name().unwrap_or("unnamed").to_string();
        match field.file_name().map(str::to_string) {
            Some(file) => {
                let mut size = 0;
                while let Some(chunk) = field.chunk().await? {
                    size += chunk.len();
                }
                lines.push(format!("{name}: the file {file}, {size} bytes"));
            }
            None => lines.push(format!("{name} = {}", field.text().await?)),
        }
    }
    Ok(lines.join("\n"))
}

#[derive(Deserialize, Serialize)]
struct Login {
    email: String,
    password: String,
}

async fn json(req: Request) -> Result<Json<Login>> {
    let Json(login) = req.into_json::<Login>().await?;
    Ok(Json(login))
}

async fn bytes(req: Request) -> Result<String> {
    let body = req.into_bytes().await?;
    Ok(format!("{} byte(s)", body.len()))
}

struct CurrentUser(String);

async fn authenticate(mut req: Request, next: Next<'_>) -> Response {
    let user = req.headers().get("user").and_then(|v| v.to_str().ok());
    match user.map(str::to_owned) {
        Some(user) => {
            req.insert_ext(CurrentUser(user));
            next.run(req).await
        }
        None => (StatusCode::UNAUTHORIZED, "who are you?").into_response(),
    }
}

async fn me(req: Request) -> String {
    let CurrentUser(name) = req.ext::<CurrentUser>().unwrap();
    format!("you are {name}")
}

fn main() {
    monet::Server::new(|| {
        Router::new()
            .at("/path/{id}/{name}", get(path))
            .at("/query", get(query))
            .at("/raw-query", get(raw_query))
            .at("/headers", get(headers))
            .at("/cookies", get(cookies))
            .at("/form", post(form))
            .at("/upload", post(multipart_upload))
            .at("/json", post(json))
            .at("/bytes", post(bytes))
            .merge(Router::new().at("/me", get(me)).wrap(authenticate))
    })
    .bind("127.0.0.1:9527")
    .run();
}
