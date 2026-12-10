Listens on a Unix socket at `path`.

A reverse proxy on the same machine, such as nginx, can reach the server through the socket's
file, and the file's permissions decide who else can:

```rust,no_run
use monet::{Router, Server};

Server::new(Router::new)
    .bind_unix("/run/app.sock")
    .run();
```

Each call adds another socket, and the server serves all of them, together with the addresses of
[`bind`](Self::bind). Requests that arrive on a socket have no
[`peer_addr`](crate::Request::peer_addr). With the `http2` feature, the server speaks HTTP/2 to
clients that open with its preface, as it does for `bind`.

A socket file that a stopped server left behind is replaced, and the server removes its socket file
when it stops. The server fails to start if another server is listening on `path`, or if `path` is
a file that isn't a socket.
