Runs an app on one worker thread per CPU.

[`Server::new`] takes an app factory, which each worker calls to build its own router and
state. The methods after it set where the server listens and how it behaves, and
[`Server::run`] starts it:

```rust,no_run
use monet::{Request, Router, Server, router::get};

async fn hello(_req: Request) -> &'static str {
    "Hello, world!"
}

Server::new(|| Router::new().at("/", get(hello)))
    .bind("127.0.0.1:3000")
    .run();
```

# Listening

- [`Server::bind`] listens on a TCP address.
- [`Server::bind_tls`] listens on a TCP address for HTTPS.
- [`Server::bind_unix`] listens on a Unix socket.

# Workers

[`Server::workers`] sets how many worker threads run the app, one per CPU by default.

# Connections

- [`Server::header_read_timeout`] limits how long a client may take to send a
  request's headers.
- [`Server::max_header_size`] limits how large a request's headers may be.
- [`Server::http2_keep_alive`] pings HTTP/2 clients to find the ones that went
  away.
- [`Server::http2_max_concurrent_streams`] limits how many requests
  one HTTP/2 connection may have in flight.

# Graceful shutdown

On `SIGINT` or `SIGTERM`, the server stops accepting connections and lets the requests in flight
finish. [`Server::shutdown_timeout`] has the details and sets how long it waits.
[`Server::shutdown_signal`], [`Server::disable_signal`] and
[`Server::control`] change what starts the stop.

# Server tasks

[`Server::spawn`] runs a task alongside the server, such as a cleanup loop.
