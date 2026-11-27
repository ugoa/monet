//! A server on a Unix socket instead of a TCP port, as behind a reverse proxy on the same machine.
//! Only programs on this machine can connect, through the socket's file.
//!
//! Run it with `cargo run -p unix-socket`, or on compio with
//! `cargo run -p unix-socket --features compio`. It listens on `/tmp/monet.sock`. In another
//! terminal:
//!
//! ```sh
//! curl --unix-socket /tmp/monet.sock http://localhost/    # the request has no peer address
//! ls -l /tmp/monet.sock                                   # the socket's file, type `s`
//! ```
//!
//! Press Ctrl-C to stop the server, which removes the file. A reverse proxy forwards to the
//! socket instead of a port, for example with nginx's `proxy_pass http://unix:/tmp/monet.sock;`.
//! To choose who may connect, put the socket in a directory that only those users can enter.

#[cfg(unix)]
fn main() {
    use monet::{Request, Router, get};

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
