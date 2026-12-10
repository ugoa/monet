//! The benchmark endpoints on monet, on tokio or, with the `compio` feature, on compio.

use monet::{Json, Path, Request, Router, Server, response::Result, router::{get, post}};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct Message {
    message: &'static str,
}

#[derive(Deserialize)]
struct User {
    id: u32,
}

async fn plaintext(_req: Request) -> &'static str {
    "Hello, World!"
}

async fn json(_req: Request) -> Json<Message> {
    Json(Message {
        message: "Hello, World!",
    })
}

async fn user(req: Request) -> Result<String> {
    let Path(User { id }) = req.path()?;
    Ok(format!("user {id}"))
}

async fn echo(req: Request) -> Result<monet::Body> {
    Ok(req.into_bytes().await?.into())
}

fn arg(name: &str, default: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map_or_else(|| default.to_owned(), |pair| pair[1].clone())
}

fn main() {
    let host = arg("--host", "127.0.0.1");
    let port: u16 = arg("--port", "8080").parse().unwrap();
    let workers: usize = arg("--workers", "4").parse().unwrap();
    Server::new(|| {
        Router::new()
            .at("/plaintext", get(plaintext))
            .at("/json", get(json))
            .at("/users/{id}", get(user))
            .at("/echo", post(echo))
    })
    .bind((host.as_str(), port))
    .workers(workers)
    .run();
}
