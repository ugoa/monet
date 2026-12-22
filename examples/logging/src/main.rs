use std::time::Duration;

use monet::{
    Control, Next, Path, Request, Response, Router, Worker, error::PathError, router::get,
    rt::time::sleep,
};
use serde::Deserialize;
use tracing::{Instrument, Span, info, info_span};
use tracing_subscriber::EnvFilter;

/// Puts the id that a proxy gave the request on each line that the handler logs.
async fn with_request_id(req: Request, next: Next<'_>) -> Response {
    let id = req.headers().get("x-request-id");
    let span = match id.and_then(|id| id.to_str().ok()) {
        Some(id) => info_span!("proxy", request_id = id),
        None => Span::none(),
    };
    next.run(req).instrument(span).await
}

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
            .wrap(with_request_id)
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .spawn(flush_metrics)
    .run();
}
