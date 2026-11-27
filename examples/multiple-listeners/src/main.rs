//! One server on several listeners: each `bind` and `bind_unix` adds one, and the workers serve
//! the connections of all of them.
//!
//! Run it with `cargo run -p multiple-listeners`, or on compio with
//! `cargo run -p multiple-listeners --features compio`. It listens on `127.0.0.1:9527` for IPv4,
//! on `[::1]:9527` for IPv6, and, on Unix, on the socket `/tmp/monet.sock`. In another terminal:
//!
//! ```sh
//! curl 127.0.0.1:9527                                      # from 127.0.0.1:<port>
//! curl '[::1]:9527'                                        # from [::1]:<port>
//! curl localhost:9527                                      # whichever of the two curl tries first
//! curl --unix-socket /tmp/monet.sock http://localhost/     # from a Unix socket
//! ```
//!
//! `localhost` names both addresses. Bound with `.bind("localhost:9527")`, the server would
//! listen on only the first one that works, so a client that tries the other couldn't connect.

use monet::{Request, Router, Server, get};

async fn hello(req: Request) -> String {
    match req.peer_addr() {
        Some(addr) => format!("hello from {addr}\n"),
        None => "hello from a Unix socket\n".to_string(),
    }
}

fn main() {
    let server = Server::new(|| Router::new().at("/", get(hello)))
        .bind("127.0.0.1:9527")
        .bind("[::1]:9527");
    #[cfg(unix)]
    let server = server.bind_unix("/tmp/monet.sock");
    server.run();
}
