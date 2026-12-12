use monet::{Request, Router, Server, router::get};

async fn hello(req: Request) -> String {
    match req.peer_addr() {
        Some(addr) => format!("hello from {addr}\n"),
        None => "hello from a Unix socket\n".to_string(),
    }
}

fn main() {
    tracing_subscriber::fmt().init();

    let server = Server::new(|| Router::new().at("/", get(hello)))
        .bind("127.0.0.1:9527")
        .bind("[::1]:9527");
    #[cfg(unix)]
    let server = server.bind_unix("/tmp/monet.sock");
    server.run();
}
