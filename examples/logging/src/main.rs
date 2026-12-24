use std::time::Duration;

use monet::{
    Control, Path, Request, Router, Worker, error::PathError, middleware::RequestId, router::get,
    rt::time::sleep,
};
use serde::Deserialize;
use tracing::info;
use tracing_subscriber::EnvFilter;

async fn signup(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(async || {
        sleep(Duration::from_secs(1)).await;
    });
    "welcome\n"
}

async fn user(req: Request) -> Result<String, PathError> {
    let Path(User { id }) = req.path()?;
    info!("loading user {id}");
    Ok(format!("user {id}\n"))
}

#[derive(Deserialize)]
struct User {
    id: u32,
}

async fn crash(_req: Request) -> &'static str {
    panic!("the handler broke")
}

async fn flush_metrics(control: &Control) {
    control.shutdown_triggered().await;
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
            // Puts an id on each line logged for a request, or keeps the one a proxy gave it.
            .wrap(RequestId::new())
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .spawn(flush_metrics)
    .run();
}
