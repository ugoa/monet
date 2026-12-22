Runs an app on one worker thread per CPU.

[`Server::new`] takes an app factory: a closure that returns the app's [`Router`](crate::Router),
or the router together with its [`State`](crate::State) as `(router, state)`. Each worker calls the
factory once when it starts, so every worker has a router and a state of its own, and handlers
never wait on each other for a lock. The factory can also be an async closure, for an app that
needs to connect to something before it serves requests:

```rust,no_run
use monet::{Request, Router, Server, State, router::get};

struct Greeting(&'static str);

async fn hello(_req: Request, greeting: &Greeting) -> &'static str {
    greeting.0
}

Server::new(|| {
    let router = Router::new().at("/", get(hello));
    (router, State::new().add(Greeting("Hello, world!")))
})
.bind("127.0.0.1:3000")
.run();
```

The methods between `new` and `run` set where the server listens and how it behaves, and
[`run`](Server::run) starts it. `run` blocks the thread that calls it until the server has
stopped, and a server without anything to listen on doesn't compile, because only the `bind`
methods make `run` available.

# Listening

## TCP

[`bind`](Server::bind) listens on a TCP address, such as `"127.0.0.1:3000"` or
`("0.0.0.0", 8080)`. If the address resolves to several addresses, as `"localhost:3000"` does to
`127.0.0.1` and `::1`, the server listens on the first one that it can bind. To accept clients on
both IPv4 and IPv6, bind `127.0.0.1` and `::1` separately.

Each `bind` call adds another address, and the server serves all of them, together with the
addresses of `bind_tls` and the sockets of `bind_unix`:

```rust,no_run
use monet::{Router, Server};

Server::new(Router::new)
    .bind("127.0.0.1:3000")
    .bind("[::1]:3000")
    .run();
```

`bind` panics if the address can't be resolved, and the server fails to start if any of its
addresses can't be bound. With the `http2` feature, a client that opens the connection with
HTTP/2's preface gets HTTP/2 without TLS (h2c), and any other client gets HTTP/1.1. gRPC clients
and proxies that are set up for it do this, while browsers use HTTP/2 only over TLS.

## HTTPS

[`bind_tls`](Server::bind_tls) listens on a TCP address for HTTPS, and needs the `tls` feature.
Each connection starts with a TLS handshake, using the certificate and the settings of a rustls
`ServerConfig`. The address resolves as it does for `bind`, so one server can serve HTTPS on one
port and plain HTTP on another:

```rust,no_run
# #[cfg(feature = "tls")] {
use std::sync::Arc;

use monet::{
    Router, Server,
    rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

let certs = CertificateDer::pem_file_iter("cert.pem")
    .and_then(|certs| certs.collect())
    .expect("the certificate file is readable");
let key = PrivateKeyDer::from_pem_file("key.pem").expect("the key file is readable");
let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
    .with_safe_default_protocol_versions()
    .expect("ring supports the default TLS versions")
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .expect("the key matches the certificate");

Server::new(Router::new)
    .bind_tls("0.0.0.0:443", config)
    .bind("0.0.0.0:80")
    .run();
# }
```

The config comes from the [`rustls`](crate::rustls) crate that monet re-exports, which needs a
crypto provider. Enable the `ring` or `aws_lc_rs` feature of `rustls` in your app, as the example
above does with `ring`.

The client and the server agree on the HTTP version during the handshake, from the protocols in
`config.alpn_protocols`. A client that offers HTTP/2, as every browser does, gets HTTP/2, and any
other client gets HTTP/1.1. When the list is empty, the server offers HTTP/2 and HTTP/1.1, in that
order. Set it to `[b"http/1.1".to_vec()]` to serve HTTP/1.1 only.

A handshake must finish within the [header read timeout](#connections). One that fails or takes
longer closes its connection, and the server logs it at the debug level, because clients that
reject a certificate cause it too.

## Unix sockets

[`bind_unix`](Server::bind_unix) listens on a Unix socket at a path. A reverse proxy on the same
machine, such as nginx, can reach the server through the socket's file, and the file's permissions
decide who else can:

```rust,no_run
# #[cfg(unix)] {
use monet::{Router, Server};

Server::new(Router::new)
    .bind_unix("/run/app.sock")
    .run();
# }
```

Requests that arrive on a socket have no [`peer_addr`](crate::Request::peer_addr). With the
`http2` feature, the server speaks HTTP/2 to clients that open with its preface, as it does for
`bind`. A socket file that a stopped server left behind is replaced, and the server removes its
socket file when it stops. The server fails to start if another server is listening on the path,
or if the path is a file that isn't a socket.

# Workers

By default, the server starts one worker for each CPU that the process may use, so a container
with a CPU quota gets as many workers as its quota allows. When the workers fit the machine's
cores and no quota applies, each worker is pinned to a core of its own, so it keeps its CPU
cache. Under a quota, pins would put the containers of one machine on the same first cores, so
the workers run unpinned. [`workers`](Server::workers) sets another number, which suits a
machine that runs other services as well. Each worker is a thread with a runtime of its own, and serves the connections that the
server hands to it from start to end.

# Connections

[`header_read_timeout`](Server::header_read_timeout) sets how long a client may take to send the
headers of a request, 30 seconds by default. A client that is slower, whether by accident or to
hold connections open, is disconnected without a response. The time also runs while a kept-alive
connection waits for its next request, so an idle connection is closed after it too, and `None`
turns the limit off. On a `bind_tls` listener, the limit also applies to the TLS handshake. An
HTTP/2 connection, which sends its requests side by side, is closed once it has had no request in
flight for as long, and a request that takes longer keeps it open.

[`max_header_size`](Server::max_header_size) sets how large the headers of a request may be, all
together. A request with larger ones gets `431 Request Header Fields Too Large`. Raise it for
clients that send large cookies or tokens, or lower it to save memory. Without it, the limit is
about 400 KB for HTTP/1.1, which it can't exceed, and 16 KB for HTTP/2. HTTP/1.1 also counts the
request line, and HTTP/2 counts 32 bytes more for each header.

[`http2_keep_alive`](Server::http2_keep_alive) sets how often the server pings an HTTP/2 client, 60
seconds by default. A client that sends nothing, not even the answer to the ping, before the same
time passes again is disconnected, and its handlers are dropped. This finds clients that went away
without closing the connection while a request is in flight, such as a phone that lost its network
during a quiet gRPC stream. `None` turns the pings off. It needs the `http2` feature.

[`http2_max_concurrent_streams`](Server::http2_max_concurrent_streams) sets how many requests one
HTTP/2 connection may have in flight at once, 200 by default, and needs the `http2` feature. The
server tells each client the limit, and a client that has that many waits for one to finish before
it sends the next. All the requests of a connection run on one worker, so a lower limit keeps one
busy client from crowding out the worker's other connections.

# Graceful shutdown

On `SIGINT` or `SIGTERM`, such as from `Ctrl+C` or a container that stops, the server stops
accepting connections, lets the requests in flight finish, and waits for worker tasks and server
tasks. A second signal stops it right away. A signal that comes before every worker has started
ends the process at once, because a graceful stop would wait for an app factory that may never
return. [`shutdown_timeout`](Server::shutdown_timeout) sets how long a graceful stop waits before it stops
everything that is left, 30 seconds by default.

Three methods change what starts the stop:

- [`shutdown_signal`](Server::shutdown_signal) stops the server when an async closure or
  `async fn` returns, in place of the signals. It is called on a thread of its own, inside that
  thread's runtime, so its future doesn't need to be `Send`, and it can use the runtime's signal
  and timer futures.
- [`disable_signal`](Server::disable_signal) leaves `SIGINT` and `SIGTERM` to the rest of the
  process, which suits tests and apps that handle signals themselves.
- [`control`](Server::control) gives a [`Control`](crate::Control) that starts a graceful
  shutdown, or an immediate one, from any thread:

```rust,no_run
use monet::{Router, Server};

let server = Server::new(Router::new).bind("127.0.0.1:3000");
let control = server.control();
std::thread::spawn(move || {
    // stop once a deploy script asks for it
    control.trigger_shutdown();
});
server.run();
```

# Server tasks

[`spawn`](Server::spawn) runs a task alongside the server, once every worker has started. A server
task is a future, an async closure without arguments, or one that takes the server's
`&Control`, so it can tell when the server stops. It suits work that belongs to the whole
server, such as a cleanup loop or a message once the server is ready:

```rust,no_run
use monet::{Control, Router, Server};

async fn cleanup(control: &Control) {
    control.shutdown_triggered().await;
    println!("cleaning up before the server stops");
}

Server::new(Router::new)
    .bind("127.0.0.1:3000")
    .spawn(async || println!("the server is ready"))
    .spawn(cleanup)
    .run();
```

Server tasks run on the thread that calls `run`, so they don't need to be `Send` or `'static`, and
a graceful stop waits for them. For work that belongs to a single request, such as sending an email
after a signup, use [`Worker::spawn`](crate::Worker::spawn) in the handler, which runs the task on
that request's worker.
