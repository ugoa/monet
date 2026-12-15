use std::time::Duration;

use monet::{
    Path, Request, Router, ShutdownHandle, Worker, error::PathError, router::get, rt::time::sleep,
};
use serde::Deserialize;
use tracing_subscriber::EnvFilter;

async fn signup(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(async || {
        sleep(Duration::from_secs(1)).await;
    });
    "welcome\n"
}

async fn user(req: Request) -> Result<String, PathError> {
    let Path(User { id }) = req.path()?;
    Ok(format!("user {id}\n"))
}

#[derive(Deserialize)]
struct User {
    id: u32,
}

async fn crash(_req: Request) -> &'static str {
    panic!("the handler broke")
}

async fn flush_metrics(shutdown: &ShutdownHandle) {
    shutdown.triggered().await;
    sleep(Duration::from_millis(200)).await;
}

fn main() {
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
    .spawn(flush_metrics)
    .run();
}
