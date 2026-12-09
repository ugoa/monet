#[cfg(unix)]
fn main() {
    use monet::{Request, Router, get};

    tracing_subscriber::fmt().init();

    async fn hello(req: Request) -> String {
        format!(
            "hello over a Unix socket; peer address: {:?}\n",
            req.peer_addr()
        )
    }

    monet::Server::new(|| Router::new().at("/", get(hello)))
        .bind_unix("/tmp/monet.sock")
        .run();
}

#[cfg(not(unix))]
fn main() {
    eprintln!("Unix sockets are only available on Unix.");
}
