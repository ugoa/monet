//! The benchmark endpoints on axum, on tokio's multi-threaded runtime, as axum's docs set it up.

use axum::{
    Json, Router,
    body::Bytes,
    extract::Path,
    routing::{get, post},
};
use serde::Serialize;

#[derive(Serialize)]
struct Message {
    message: &'static str,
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
    let app = Router::new()
        .route("/plaintext", get(async || "Hello, World!"))
        .route(
            "/json",
            get(async || {
                Json(Message {
                    message: "Hello, World!",
                })
            }),
        )
        .route(
            "/users/{id}",
            get(async |Path(id): Path<u32>| format!("user {id}")),
        )
        .route("/echo", post(async |body: Bytes| body));
    let listener = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .unwrap();
    let _ = axum::serve(listener, app).await;
}
