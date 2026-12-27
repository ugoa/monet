Listens on a TCP address, such as `"127.0.0.1:3000"` or `("0.0.0.0", 8080)`.

If the address resolves to several addresses, as `"localhost:3000"` does to `127.0.0.1` and `::1`,
the server listens on the first one it can bind. To accept clients on both IPv4 and IPv6, bind
`127.0.0.1` and `::1` separately.

Each `bind` call adds one more address, and the server serves all of them, along with the
addresses of [`bind_tls`](Server::bind_tls) and the sockets of [`bind_unix`](Server::bind_unix):

```rust,no_run
use monet::{Router, Server};

Server::new(Router::new)
    .bind("127.0.0.1:3000")
    .bind("[::1]:3000")
    .run();
```

`bind` panics if the address can't be resolved, and the server won't start if any of its
addresses can't be bound. With the `http2` feature, a client that opens the connection with
HTTP/2's preface gets HTTP/2 without TLS (h2c), and any other client gets HTTP/1.1. gRPC clients
and proxies set up for it do this, but browsers only use HTTP/2 over TLS.
