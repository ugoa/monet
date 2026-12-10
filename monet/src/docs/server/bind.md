Listens on a TCP address, such as `"127.0.0.1:3000"` or `("0.0.0.0", 8080)`.

```rust,no_run
use monet::{Router, Server};

Server::new(Router::new)
    .bind("127.0.0.1:3000")
    .run();
```

If `addr` resolves to several addresses, as `"localhost:3000"` does to `127.0.0.1` and `::1`, the
server listens on the first one that it can bind. Each call adds another address, and the server
serves all of them, together with the sockets of [`bind_unix`](Self::bind_unix) and the HTTPS
addresses of `bind_tls`. To accept clients on both IPv4 and IPv6, for example, bind `127.0.0.1` and
`::1` separately. The server fails to start if any of its addresses can't be bound.

With the `http2` feature, a client that opens the connection with HTTP/2's preface gets HTTP/2
without TLS (h2c), and any other client gets HTTP/1.1. gRPC clients and proxies that are set up for
it do this, while browsers use HTTP/2 only over TLS, through `bind_tls`.

# Panics

If `addr` can't be resolved.
