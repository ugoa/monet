use std::time::Duration;

use monet::{Path, PathError, Request, Router, ShutdownHandle, Worker, get, rt::time::sleep};
use serde::Deserialize;
use tracing_subscriber::EnvFilter;

/// Logged under `monet::request`. The background task is logged under `monet::worker::task`.
async fn signup(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(async || {
        // Sending the welcome email, after the response has gone out.
        sleep(Duration::from_secs(1)).await;
    });
    "welcome\n"
}

/// A request that a handler refuses is logged under `monet::rejection`: a 4xx at `trace`, a 5xx
/// at `error`.
async fn user(req: Request) -> Result<String, PathError> {
    let Path(User { id }) = req.path()?;
    Ok(format!("user {id}\n"))
}

#[derive(Deserialize)]
struct User {
    id: u32,
}

/// A handler that panics: the error goes to `monet::worker`, the 500 to `monet::request`.
async fn crash(_req: Request) -> &'static str {
    panic!("the handler broke")
}

/// A server job, logged under `monet::server::job`. It runs until the server stops, and then
/// takes a moment to clean up.
async fn flush_metrics(shutdown: &ShutdownHandle) {
    shutdown.started().await;
    sleep(Duration::from_millis(200)).await;
}

fn main() {
    // `RUST_LOG` replaces this default, for example `RUST_LOG=info,monet::worker::task=off`.
    let default = "info,monet::worker=debug,monet::rejection=trace";
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| default.into()))
        .init();

    monet::Server::new(|| {
        Router::new()
            .at("/signup", get(signup))
            .at("/users/{id}", get(user))
            .at("/crash", get(crash))
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .job(flush_metrics)
    .run();
}
