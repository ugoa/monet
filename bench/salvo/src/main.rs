//! The benchmark endpoints on salvo, on tokio's multi-threaded runtime, as salvo's docs set it up.

use salvo::{
    conn::{Listener, TcpListener},
    http::{ParseError, StatusError},
    prelude::{Json, Request, Response, Router, Server, handler},
};
use serde::Serialize;

#[derive(Serialize)]
struct Message {
    message: &'static str,
}

#[handler]
async fn plaintext() -> &'static str {
    "Hello, World!"
}

#[handler]
async fn json() -> Json<Message> {
    Json(Message {
        message: "Hello, World!",
    })
}

#[handler]
async fn user(req: &mut Request) -> Result<String, StatusError> {
    let id: u32 = req.param("id").ok_or_else(StatusError::bad_request)?;
    Ok(format!("user {id}"))
}

#[handler]
async fn echo(req: &mut Request, res: &mut Response) -> Result<(), ParseError> {
    res.body(req.payload().await?.clone());
    Ok(())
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
    let router = Router::new()
        .push(Router::with_path("plaintext").get(plaintext))
        .push(Router::with_path("json").get(json))
        .push(Router::with_path("users/{id}").get(user))
        .push(Router::with_path("echo").post(echo));
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let acceptor = TcpListener::new((host, port)).bind().await;
            Server::new(acceptor).serve(router).await;
        });
}
