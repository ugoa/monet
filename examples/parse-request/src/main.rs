//! The ways to read a request: path parameters, queries, headers, forms, JSON, the raw body, and
//! a value that a middleware adds.
//!
//! Run it with `cargo run -p parse-request`, then try these in another terminal. It listens on
//! `0.0.0.0:9527`.
//!
//! ```sh
//! curl 0.0.0.0:9527/path/42/alice
//! curl '0.0.0.0:9527/query?page=2&per_page=10'
//! curl '0.0.0.0:9527/query?page=two'                      # 400
//! curl '0.0.0.0:9527/raw-query?a=1&b'
//! curl -H 'user-agent: demo' 0.0.0.0:9527/headers
//! curl -d 'name=alice&email=a@b.c' 0.0.0.0:9527/form
//! curl -H 'content-type: application/json' -d '{"email":"a@b.c","password":"x"}' 0.0.0.0:9527/json
//! curl -d 'raw bytes' 0.0.0.0:9527/bytes
//!
//! curl -H 'user: alice' 0.0.0.0:9527/me
//! curl 0.0.0.0:9527/me                                    # 401
//! ```

use http::StatusCode;
use monet::{
    Error, Form, IntoResponse, Json, Next, Path, Request, Response, Router, get, post, types::Query,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct User {
    id: u32,
    name: String,
}

async fn path(req: Request) -> Result<String, Error> {
    let Path(User { id, name }) = req.path()?;
    Ok(format!("id: {id}, name: {name}"))
}

#[derive(Deserialize)]
struct Pagination {
    page: u32,
    per_page: u32,
}

async fn query(req: Request) -> Result<String, Error> {
    let Query(Pagination { page, per_page }) = req.query_params()?;
    Ok(format!("page {page}, {per_page} per page"))
}

async fn raw_query(req: Request) -> String {
    format!("{:?}", req.raw_query())
}

async fn headers(req: Request) -> String {
    format!("{:?}", req.headers().get("user-agent"))
}

#[derive(Deserialize)]
struct SignUp {
    name: String,
    email: String,
}

async fn form(req: Request) -> Result<String, Error> {
    let Form(SignUp { name, email }) = req.into_form().await?;
    Ok(format!("{name} <{email}>"))
}

#[derive(Deserialize, Serialize)]
struct Login {
    email: String,
    password: String,
}

async fn json(req: Request) -> Result<Json<Login>, Error> {
    let Json(login) = req.into_json::<Login>().await?;
    Ok(Json(login))
}

async fn bytes(req: Request) -> Result<String, Error> {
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
            .at("/form", post(form))
            .at("/json", post(json))
            .at("/bytes", post(bytes))
            .merge(Router::new().at("/me", get(me)).wrap(authenticate))
    })
    .bind("0.0.0.0:9527")
    .run();
}
