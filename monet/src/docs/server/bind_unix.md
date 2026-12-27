Listens on a Unix socket at a path.

A reverse proxy on the same machine, such as nginx, can reach the server through the socket's
file, and the file's permissions decide who else gets to:

```rust,no_run
# #[cfg(unix)] {
use monet::{Router, Server};

Server::new(Router::new)
    .bind_unix("/run/app.sock")
    .run();
# }
```

Requests that come in on a socket have no [`Request::peer_addr`](crate::Request::peer_addr). With
the `http2` feature, the server speaks HTTP/2 to clients that open with its preface, just as with
[`Server::bind`]. A socket file left behind by a stopped server gets replaced, and the server
removes its own socket file when it stops. It won't start if another server is listening on the
path, or if the path is a file that isn't a socket.
