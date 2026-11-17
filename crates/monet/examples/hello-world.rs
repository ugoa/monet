use std::{net::SocketAddr, thread};

use monet::{Router, get};
use tracing::info;

async fn greeting() -> String {
    format!(
        "{} Current thread ID: {:?}",
        jiff::Zoned::now(),
        thread::current().id()
    )
}

fn main() {
    let addr: SocketAddr = ([0, 0, 0, 0], 9527).into();
    info!("Server running at: {}", addr);

    monet::Server::new(|| {
        Router::new()
            .at("/", get(greeting))
            .at("/hi", get(async || format!("closure works too")))
    })
    .bind(addr)
    .run();
}
