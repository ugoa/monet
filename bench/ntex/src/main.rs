//! The benchmark endpoints on ntex, which runs one single-threaded runtime per worker: tokio, or with
//! the `io-uring` feature in place of `tokio`, its own.

use ntex::{
    SharedCfg,
    util::Bytes,
    web::{self, App, HttpServer},
};
use serde::Serialize;

#[derive(Serialize)]
struct Message {
    message: &'static str,
}

async fn plaintext() -> &'static str {
    "Hello, World!"
}

async fn json() -> web::types::Json<Message> {
    web::types::Json(Message {
        message: "Hello, World!",
    })
}

async fn user(id: web::types::Path<u32>) -> String {
    format!("user {id}")
}

async fn echo(body: Bytes) -> Bytes {
    body
}

fn arg(name: &str, default: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map_or_else(|| default.to_owned(), |pair| pair[1].clone())
}

#[ntex::main]
async fn main() -> std::io::Result<()> {
    let host = arg("--host", "127.0.0.1");
    let port: u16 = arg("--port", "8080").parse().unwrap();
    let workers: usize = arg("--workers", "4").parse().unwrap();
    HttpServer::new(async |_| {
        App::new()
            .route("/plaintext", web::get().to(plaintext))
            .route("/json", web::get().to(json))
            .route("/users/{id}", web::get().to(user))
            .route("/echo", web::post().to(echo))
    })
    .workers(workers)
    .bind((host.as_str(), port), SharedCfg::new("bench"))?
    .run()
    .await
}
