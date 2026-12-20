//! The benchmark endpoints on poem, on tokio's multi-threaded runtime, as poem's docs set it up.

use bytes::Bytes;
use poem::{
    Route, Server, get, handler,
    listener::TcpListener,
    post,
    web::{Json, Path},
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
async fn user(Path(id): Path<u32>) -> String {
    format!("user {id}")
}

#[handler]
async fn echo(body: Bytes) -> Bytes {
    body
}

fn arg(name: &str, default: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map_or_else(|| default.to_owned(), |pair| pair[1].clone())
}

// run.sh sets the number of threads with TOKIO_WORKER_THREADS.
#[tokio::main]
async fn main() {
    let host = arg("--host", "127.0.0.1");
    let port: u16 = arg("--port", "8080").parse().unwrap();
    let app = Route::new()
        .at("/plaintext", get(plaintext))
        .at("/json", get(json))
        .at("/users/:id", get(user))
        .at("/echo", post(echo));
    let _ = Server::new(TcpListener::bind((host, port))).run(app).await;
}
