use std::net::SocketAddr;

use http::StatusCode;
use monet::{Router, get, router::any};

async fn hello() -> &'static str {
    "hello"
}

async fn partial_support() -> &'static str {
    "Only GET is supported at this route"
}

async fn no_support() -> &'static str {
    "No support at this route"
}

async fn global_notfound() -> (StatusCode, &'static str) {
    (StatusCode::NOT_FOUND, "Page not Found")
}

fn main() {
    let addr: SocketAddr = ([0, 0, 0, 0], 9527).into();
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        Router::new()
            .at("/hi", any(no_support))
            .at("/hello", get(hello).any(partial_support))
            .catch(global_notfound)
    })
    .bind(addr)
    .run();
}
