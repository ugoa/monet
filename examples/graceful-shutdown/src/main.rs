use std::time::Duration;

use monet::{Request, Router, ShutdownHandle, router::get, rt::time::sleep};

async fn slow(_req: Request) -> &'static str {
    sleep(Duration::from_secs(5)).await;
    "done after 5s\n"
}

async fn quit(_req: Request, shutdown: &ShutdownHandle) -> &'static str {
    shutdown.trigger();
    "stopping\n"
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| Router::new().at("/slow", get(slow)).at("/quit", get(quit)))
        .bind("127.0.0.1:9527")
        .shutdown_timeout(Duration::from_secs(10))
        .run();
}
