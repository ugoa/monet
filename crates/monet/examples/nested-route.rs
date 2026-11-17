use std::net::SocketAddr;

use monet::{Router, get};

async fn hello() -> String {
    "Hello from /public/hello".to_string()
}

async fn hi() -> String {
    "Hello from /public/hi".to_string()
}

async fn secret_reveal() -> String {
    "Hello from /private/secret/12".to_string()
}

fn main() {
    let addr: SocketAddr = ([0, 0, 0, 0], 9527).into();
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        Router::new()
            .nest(
                "/public",
                Router::new().at("/hello", get(hello)).at("/hi", get(hi)),
            )
            .nest(
                "/private",
                Router::new().at("/secret/{*rest}", get(secret_reveal)),
            )
    })
    .bind(addr)
    .run();
}
