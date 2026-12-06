# monet

monet is a Rust async thread-per-core async web framework with structured concurrency. it runs on

[tokio](https://tokio.rs) by default, and supports [compio](https://github.com/compio-rs/compio)
when `compio-rt` feature is enabled.

## Example

```rust
use std::{cell::Cell, time::Duration};

use monet::{Next, Request, Response, Router, Server, States, Worker, get, rt::time::sleep};

struct Config {
    name: String,
}

#[derive(Default)]
struct Visits(Cell<u64>);

// A handler
async fn greeting(_req: Request) -> String {
    "Hello from monet".to_string()
}

// A handler
async fn hello(_req: Request, config: &Config, visits: &Visits) -> String {
    format!("Hello from {}! {} visit(s) on this worker.\n", config.name, visits.0.get())
}

// A handler that spawns a background task
async fn reset(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(async |visits: &Visits| {
        sleep(Duration::from_secs(1)).await;
        visits.0.set(0);
    });
    "The count resets in 1s.\n"
}

// A middleware
async fn count(req: Request, next: Next<'_>, visits: &Visits) -> Response {
    visits.0.set(visits.0.get() + 1);
    next.run(req).await
}

fn main() {
    // Run async task(s) before Server runs.
    let name = monet::block_on(async { String::from("monet") });

    Server::new(move || {
        let router = Router::new()
            .at("/", get(hello))
            .at("/greeting", get(greeting))
            .at("/reset", get(reset))
            .wrap(count);
        let states = States::new()
            .add(Config { name: name.clone() })
            .add(Visits::default());
        (router, states)
    })
    .bind("127.0.0.1:9527")
    .run();
}
```

## What makes monet different

### Handlers borrow state as `&T`

In most Rust web frameworks, state is shared by every thread. axum requires it to be
`Clone + Send + Sync`, and actix-web wraps it in an `Arc` through `web::Data`. Mutable state then
needs a `Mutex` or an atomic.

In monet, each worker builds its own states, and a handler asks for them by type as plain
references. A state can hold a `Cell`, a `RefCell`, an `Rc` or a connection that belongs to one
core. There is no root state struct to define: you add independent values with
`States::new().add(a).add(b)`, and each handler names only the ones that it needs.

### Background tasks borrow state, too

`tokio::spawn` and `spawn_local` require a `'static` future, so a task that needs state must move a
clone of an `Arc` or an `Rc` into itself. In monet, a handler asks for the `&Worker` that runs it,
and `worker.spawn` takes an async closure that borrows states, in the same way that a handler does:

```rust
worker.spawn(async |db: &Db, cache: &Cache| {
    cache.refresh(db).await;
});
```

This is sound because of structured concurrency. Each worker runs one event loop that owns its
states, its in-flight requests and its background tasks together. A task can never outlive the
states that it borrows, and nothing is left running after the worker stops. For the same reason,
a graceful stop knows which tasks are still running and waits for them.

### Startup work in three forms

- `monet::block_on(future)` runs async work in `main` before the server starts, such as database
  migrations. To run several tasks concurrently, join them with `monet::fc`.
- The server factory may be an `async ||` closure. It runs on each worker and can `.await` while it
  builds that worker's states, such as a connection pool.
- `Server::job(job)` runs a job alongside the server, on the thread that calls `run`, once
  every worker has started. The job needn't be `Send` or `'static`, and a graceful stop waits for
  it. It can't borrow the workers' states, so share data with them through an `Arc`.

### Middleware is an `async fn`

A middleware is an `async fn(Request, Next<'_>, ...) -> Response` that runs code before and after
`next.run(req).await`. After `next`, it can borrow up to 23 states in any order, just like a
handler. There are no `Service` or `Layer` traits to implement. Each call to `wrap` adds an outer
layer, so the last middleware runs first:

```rust
Router::new()
    .at("/", get(handler))
    .wrap(auth)     // closest to the handler
    .wrap(logging)  // wraps auth, so it runs first
```

## Guide

### Server

`Server::new(factory).bind(addr).run()` starts one worker per CPU core and pins each worker to its
core where the platform allows it (macOS does not). `.workers(n)` sets a smaller number of workers.
A single accept thread hands new connections to the workers in turn. The factory returns a
`Router`, or a router and its `States` in either order.

On Unix, `.bind_unix(path)` listens on a Unix socket, which suits a reverse proxy on the same
machine. Only programs on the machine can connect, through the socket's file, and requests have no
`peer_addr()`. A socket file that a stopped server left behind is replaced, and the server removes
its file when it stops. The `unix-socket` example shows it.

The `tls` feature adds `.bind_tls(addr, config)`, which serves HTTPS with a `rustls::ServerConfig`
that holds the certificate. monet re-exports `rustls` as `monet::rustls`, and the app enables its
crypto provider, `ring` or `aws_lc_rs`. The client and the server pick the HTTP version during the
TLS handshake: browsers and curl get HTTP/2, which sends many requests side by side on one
connection, and other clients get HTTP/1.1. A handshake must finish within the header-read time
limit below. The `tls` example loads a certificate from PEM files, or makes a self-signed one.

The `http2` feature, which `tls` turns on, also serves HTTP/2 without TLS (h2c) on `.bind(..)` and
`.bind_unix(..)`, to clients that open the connection with HTTP/2's preface, such as gRPC clients
and proxies that are set up for it. Every other client gets HTTP/1.1 on the same port.
`.http2_max_concurrent_streams(n)` sets how many requests one HTTP/2 connection may have in flight
at once, 200 by default.

Each `.bind(..)`, `.bind_unix(..)` and `.bind_tls(..)` adds a listener, and one server serves them
all, for example `.bind("127.0.0.1:9527").bind("[::1]:9527")` for IPv4 and IPv6, a TCP port next to
a Unix socket, or HTTPS on one port and plain HTTP on another. An address that resolves to several,
such as `localhost`, is bound to the first that works. The `multiple-listeners` example shows it.

A client that takes longer than 30 seconds to send a request's headers is disconnected, so slow
clients can't hold connections open; a kept-alive connection that stays idle that long is closed
too, and so is an HTTP/2 connection with no request in flight. `.header_read_timeout(duration)` changes the limit, and `None` turns it off. To limit how long
a handler may take, wrap its routes in `.wrap(Timeout::new(duration))`, which answers a request
that runs out of time with a 503, or with the status set by `.status(..)`.

### Graceful shutdown

SIGINT and SIGTERM stop the server gracefully. The server stops accepting connections, in-flight
requests finish, and each connection closes once it is idle. Each worker then stops when its
connections and background tasks are done, or when the shutdown timeout has passed (30 seconds by
default). A second signal stops the server at once. `run()` returns after the server has stopped.

A `ShutdownHandle` stops the server from code. Get one with `server.shutdown_handle()` before
calling `run`. Handlers and tasks can ask for it as a state, because every worker has it:

```rust
async fn quit(_req: Request, shutdown: &ShutdownHandle) -> &'static str {
    shutdown.start(); // or `force()`
    "stopping\n"
}
```

A task that loops forever would hold up a graceful stop until the timeout. It can wait for
`shutdown.started()` instead, and finish early:

```rust
worker.spawn(async |shutdown: &ShutdownHandle| {
    let tick = async || { sleep(Duration::from_secs(5)).await; true };
    let stop = async || { shutdown.started().await; false };
    while (tick(), stop()).race().await {
        report();
    }
});
```

`.shutdown_timeout(duration)` changes the timeout. `.shutdown_signal(async_fn)` stops the server when
its future resolves, instead of on SIGINT and SIGTERM, and `.disable_signals()` leaves signals to
your app. `monet::signal(libc::SIGHUP).await` waits for a Unix signal on either runtime, so a
trigger can listen for any signal; see the `custom-shutdown-signal` example. A stop requested while
the server starts takes effect once every worker has started. Tasks
started through `monet::rt`, such as `tokio::spawn`, are not part of a graceful stop. See the
`graceful-shutdown` example.

### Routing

- `Router::new().at(path, route)` adds a route. A route is built from `get`, `post`, `put`, `patch`,
  `delete`, `head`, `options`, `trace` and `connect`, chained as `get(a).post(b)`.
  `get(a).fallback(b)` handles every other method with `b`; without a fallback, the route answers
  405 with an `Allow` header that lists its methods. `fallback(handler)` on its own handles every
  method.
- Paths support named parameters, such as `/users/{id}`, and catch-all wildcards, such as
  `/files/{*rest}`.
- `nest(prefix, router)` mounts a sub-router, and `merge(router)` combines two routers.
- `serve_dir(prefix, ServeDir::new(dir))` serves static files under a prefix. It detects MIME
  types, serves `index.html` for directories, supports ETags, conditional requests and range
  requests, and can serve precompressed files. `ServeDir::fallback(handler)` handles the files that
  don't exist, for example with `ServeFile::new("dist/index.html")`; without one, ServeDir answers
  404. `ServeFile::new(path)` serves a single file.
- `Router::fallback(handler)` handles every path that no route matches; without one, the router
  answers 404.

### Handlers

A handler is an `async fn` whose first argument is the `Request`, followed by 0 to 23 states as
`&T` in any order. It returns any type that implements `IntoResponse`, such as `&'static str`,
`String`, `StatusCode`, `Json<T>`, `Html<T>`, `Redirect` or `Result<T, E>`. Async closures
work too, as long as every parameter has a type: `get(async |_req: Request| "ok")`.

A status, headers, or both can go in front of any response in a tuple: `(StatusCode, T)`,
`(headers, T)` or `(StatusCode, headers, T)`. The headers are a `HeaderMap` or an array of pairs,
such as `[(header::CACHE_CONTROL, "no-store")]`, and they replace the body's headers of the same
name. Headers alone are a response too, with an empty body, so `(StatusCode::CREATED,
[(header::LOCATION, url)])` works. A status in front never hides a 5xx, such as the 500 for an
invalid header. `Redirect::to(uri)` answers with a `303 See Other`, the usual reply to a posted form, and
`Redirect::temporary` and `Redirect::permanent` with a `307` and a `308`.

### States

- **States are per worker.** Each worker has its own copy, so counters, caches and sessions are
  kept separately on each core. To share data across workers, put it in an `Arc` and add a clone of
  it to each worker's states.
- **Mutate through `Cell` or `RefCell`.** Many requests run on one thread at once, interleaved at
  each `.await`, so a handler gets `&T` and never `&mut T`. Never hold a `RefCell` borrow across an
  `.await`, because another request on the same worker would then panic when it borrows the value.
- **There is one state for each type.** Adding the same type twice panics. To hold two values of
  the same type, wrap each one in its own newtype, such as `struct PrimaryDb(Db)`.
- **Modules can bring their own states.** A module can provide both a `Router` and a `States`, and
  the app combines them with `Router::merge` and `States::merge`.
- **A missing state fails the request that needs it.** monet doesn't check the states when the
  server starts. A handler or middleware that asks for a state that its worker lacks panics when it
  runs: the client gets a `500`, and the log names the missing type and the states that the worker
  has.

### Requests

| Source | Method | Returns | Error |
| --- | --- | --- | --- |
| Path parameters | `req.path::<T>()` | `Path<T>` | `PathError` |
| Query string | `req.query_params::<T>()` | `Query<T>` | `QueryError` |
| Form body | `req.into_form::<T>().await` | `Form<T>` | `FormError` |
| JSON body | `req.into_json::<T>().await` | `Json<T>` | `JsonError` |
| Raw body | `req.into_bytes().await` | `Bytes` | `BytesError` |
| Multipart form | `req.into_multipart()` | `Multipart` | `MultipartError` |
| Cookies | `req.cookie(name)`, `req.cookies()` | `Option<Cookie>`, an iterator | none |
| WebSocket handshake | `req.into_websocket()` | `WebSocketUpgrade` | `websocket::UpgradeError` |

Each method deserializes with `serde` and returns its own error type, so a `match` covers only
the ways that method can fail. Each error has a `status()`, and its `Display` text is the message
of the response that it converts into. All of them implement the `Rejection` trait, so an app
can give them its own format with a single `impl<E: Rejection> From<E> for ApiError`. An app whose
handlers return one catch-all error, such as one built on `anyhow::Error`, can call
`monet::find_rejection(&err)` to find monet's error inside it, even behind `.context(..)`, and
answer with that error's own response. The `handle-errors` example shows both.

A request also carries typed extensions for data that lives for one request, such as the
authenticated user: `req.insert_ext(user)` and `req.ext::<User>()`. Their values needn't be `Send`,
so an `Rc` works. The extensions that hyper attached to the request, such as its upgrade handle,
are kept separately in `req.hyper_extensions()`.

Multipart forms, which browsers use to upload files, need the `multipart` feature. `Multipart`
gives the fields one at a time, and each field is read whole with `bytes()` or `text()`, or chunk by
chunk with `chunk()`. A field borrows the form until it is dropped, so asking for the next field
while one is still alive doesn't compile.

Cookies need the `cookie` feature, which re-exports the `cookie` crate as `monet::cookie`. A cookie
goes in the headers slot of a response tuple, or stands alone as a response with an empty body, and
an array of cookies sets several:

```rust
use monet::cookie::{Cookie, SameSite};

async fn login(req: Request) -> impl IntoResponse {
    let session = Cookie::build(("session", new_session_id()))
        .http_only(true)
        .same_site(SameSite::Lax);
    (session, Redirect::to("/"))
}
```

To delete a cookie, send one with the same name and path, built with `.removal()`.

`req.peer_addr()` is the address of the client's end of the connection. Behind a reverse proxy it
is the proxy's address, and the client's own is usually in a header that the proxy sets, such as
`X-Forwarded-For`. In the same way, `req.is_tls()` tells whether the request came over TLS on a
`.bind_tls(..)` listener, and behind a proxy that ends TLS, the proxy's `X-Forwarded-Proto` says how
the client connected.

### Errors

A handler that returns `monet::response::Result<T>` can use `?` on anything that converts into a
response: monet's errors, a `StatusCode`, or the app's own error type.

```rust
use http::StatusCode;
use monet::{Json, Request, response::Result};

async fn balance(req: Request) -> Result<String> {
    let Json(Who { user }) = req.into_json().await?; // a JsonError gives a 4xx
    let balance = db::balance(&user)?;              // the app's error gives its own response
    if balance == 0 {
        return Err(StatusCode::PAYMENT_REQUIRED.into());
    }
    Ok(balance.to_string())
}
```

- **Bodies have a size limit.** `into_bytes`, `into_json`, `into_form` and `into_multipart` read at
  most 2 MiB and answer a larger body with a 413. `.wrap(BodyLimit(n))` sets another limit for the routes it wraps.
- **Rejections are logged** under the `monet::rejection` target: a 4xx at `TRACE`, and a 5xx, which
  means a bug in the app, at `ERROR`.
- **A panicking handler gets a 500**, and the panic is logged with the request's method and URI.
  The connection stays open for its next request.

### CORS and compression

`Cors` lets pages on other origins call the routes it wraps. It answers a browser's preflight
`OPTIONS` request itself, even on a route without an `OPTIONS` handler, and adds the CORS headers to
other responses. A request without an `Origin` header passes through untouched.

```rust
let cors = Cors::new()
    .allow_origins(["https://app.example.com"])
    .allow_methods([Method::PUT, Method::DELETE])
    .allow_headers([header::CONTENT_TYPE])
    .allow_credentials();
Router::new().at("/api/items", get(list).put(save)).wrap(cors)
```

`Compression`, from the `compression` feature, compresses responses with Brotli, Zstandard, gzip or
deflate, whichever the client prefers in `Accept-Encoding`. It compresses text, JSON, JavaScript,
XML, SVG and WebAssembly bodies of at least 1 KiB, a size that `.min_size(bytes)` changes. It leaves
alone a response that is already encoded, such as a precompressed file from `ServeDir`, and a
partial response to a range request. A streaming body is compressed chunk by chunk, so each chunk
still reaches the client as soon as it's ready.

A middleware wrapped around a route also runs for the methods the route doesn't handle, before the
`405`, which is how `Cors` can answer a preflight. Wrap `Cors` last, so that it runs before
middleware such as authentication: a preflight never carries credentials, so authentication would
reject it. The `cors` example shows a simple request, a preflighted one and a refused one in a
browser.

### Streaming responses

`Body::from_stream(stream)` sends each chunk of a stream as soon as it is ready, for example the
lines of a long report. `monet::stream` re-exports the stream tools of `futures-util`, such as
`stream::unfold` and `StreamExt`, so an app doesn't need that crate itself. The stream needn't be `Send`, and an error ends the response early.

`Sse::new(events)` answers with server-sent events, which a browser reads with `EventSource`:

```rust
use std::time::Duration;

use monet::{Request, rt::time::sleep, sse::{Event, Sse}, stream};

async fn clock(_req: Request) -> Sse {
    let ticks = stream::unfold(0, async |n| {
        sleep(Duration::from_secs(1)).await;
        Some((Event::new().event("tick").data(n.to_string()), n + 1))
    });
    Sse::new(ticks).keep_alive(Duration::from_secs(15))
}
```

- **An `Event` is built field by field**: `data`, `json_data`, `event`, `id`, `retry` and
  `comment`. Text with several lines is sent as several `data` lines, which the browser joins again.
- **`keep_alive(interval)` sends an empty comment** after that long without an event, so that
  proxies don't close a quiet stream.
- **An event stream ends when the server starts a graceful stop**, so that open pages don't keep
  the stop waiting. The browser reconnects by itself, and sends the last event ID that it saw in
  `Last-Event-ID`. A response from `Body::from_stream` isn't ended early, because a cut-off body
  would look complete to the client, so it keeps a stop waiting until the shutdown timeout.

The `server-sent-events` example shows both.

### HTML templates

The `view` feature, which is on by default, renders HTML pages from Jinja templates, with minijinja
underneath, so an app needs no template crate of its own. An app without pages can leave it out
with `default-features = false, features = ["tokio-rt", "tracing"]`. `View::new(dir)` loads every
template in a directory. Add it to the states in the app factory, and `render!` renders a page
with it:

```rust
use monet::{Request, View, render, response::Result, types::Html};

async fn todos(_req: Request, store: &Store) -> Result<Html> {
    let todos = store.list().await?;
    Ok(render!("todos.html", todos, title => "My todos")?)
}

let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
Server::new(move || (router(), States::new().add(view.clone())))
```

The template's name comes first in `render!`, and its variables follow:

- **A name alone**, such as `todos`, passes the variable of that name.
- **`name => value`** passes any value under that name.
- **`..value`** passes the fields of a struct as variables, which suits data that already lives in a
  struct, or that several templates share. A named variable wins over a field of the same name, as
  in Rust's struct update syntax.
- **With no variables**, it's just `render!("about.html")`.

A variable can be anything that implements `Serialize`, and the result is a
`Result<Html, RenderError>`.

- **A broken template stops the server at startup.** `View::new` reads and checks every template
  in the directory, so a missing directory or a syntax error panics with the path and the line,
  rather than failing the first request for that page. Files whose names start with `.` are
  skipped.
- **A template is named by its path in the directory**, such as `partials/nav.html`, which is also
  the name that `{% extends %}` and `{% include %}` take.
- **A relative directory is relative to where the process runs**, which differs between
  `cargo run` and a deployment, so build the path from `CARGO_MANIFEST_DIR` during development.
  `View::default()` loads `templates`.
- **Load it once and share it.** Clones of a `View` share its templates, so build it before the
  server and add a clone to each worker's states.
- **`render!` uses the `View` of the worker it runs on**, so it works in handlers, middleware and
  background tasks, but not in `main` or a server job. On a worker without a `View`, it returns an
  error that says the `View` is missing.
- **Values are HTML-escaped** in templates whose names end in `.html`, `.htm` or `.xml`. The `safe`
  filter marks a value that is already HTML.
- **A template that fails to render is a `500`.** The `RenderError` names the template and the
  line in the log, while the client only sees that the page failed, because the details can reveal
  the template's source.

The `sqlite-minijinja-htmx-template` example is a todo list built this way, and it uses both ways of
passing variables.

### WebSockets

The `ws` feature adds WebSockets, on both runtimes. A handler checks the handshake with
`req.into_websocket()`, and returns the response from `on_upgrade`. Once that response is sent, the
callback runs with the socket:

```rust
use monet::{
    Request, Response,
    response::Result,
    websocket::{Message, WebSocket},
};

async fn echo(req: Request) -> Result<Response> {
    Ok(req.into_websocket()?.on_upgrade(async |mut socket: WebSocket| {
        while let Some(Ok(msg)) = socket.recv().await {
            if let Message::Text(_) | Message::Binary(_) = msg {
                let _ = socket.send(msg).await;
            }
        }
    }))
}
```

- **A request that isn't a handshake is rejected**, with a 405 for a method other than `GET`, a
  400 for missing or wrong headers, and a 426 for a connection that can't be upgraded, such as
  one using HTTP/1.0.
- **The callback runs on the worker that served the request**, on the connection's own task, so it
  needn't be `Send`. It can also borrow the worker's states, as a handler does:
  `async |socket: WebSocket, rooms: &Rooms| { .. }`. Every parameter's type must be written out,
  the socket's too.
- **`allowed_origins([..])` rejects other websites with a 403.** Browsers let any page open a
  WebSocket to any server, with the user's cookies, so a socket that relies on cookies should
  check the `Origin` of the page.
- **A message may be up to 2 MiB** by default, like a request body; `max_message_size(n)` changes
  that. A larger message ends the socket: the client gets a `Close` with code 1009 (message too
  big), and `recv()` returns the error. Text that isn't UTF-8 ends it the same way with 1007, and
  so does a frame that breaks the protocol with 1002.
- **`keepalive(interval)` pings the client** while the socket is being read, and ends the socket
  if the client stops answering, as one that lost its network does.
- **`protocols([..])` picks a subprotocol** from the ones the client offers, and
  `socket.protocol()` tells the callback which one was chosen.
- **An open socket is an open connection.** A graceful stop waits for it until the shutdown
  timeout, and then drops it. A long-lived socket should wait for `socket.server_stopping()` and
  `close()` itself, which finishes the closing handshake, as the `websocket-upgrade` example
  shows.
- **WebSockets work over HTTP/2 too** (RFC 8441), when the `http2` feature is on. There the
  handshake is a `CONNECT` request, which monet routes as a `GET`, so the same `get` route serves
  both versions. The answer is a `200` instead of a `101`, and the socket is one stream of the
  connection, which keeps serving other requests beside it.
- **A socket can reach sockets on other workers** through a state that every worker shares, such
  as a broadcast channel, as the `websocket-chat` example shows.
- **The socket is a `Stream` and a `Sink` of messages**, so `split()`, from
  `monet::stream::StreamExt`, gives a reader and a writer.
  Pings are answered automatically.

### Testing

`monet::test::TestClient` sends requests straight to a router, with no port and no client. It takes
the app as a server's initializer returns it, and gives handlers the same states that a worker
would, including the `Worker` and the `ShutdownHandle`:

```rust
use monet::{Request, Router, States, get, test::TestClient};

struct Greeting(&'static str);

#[test]
fn the_home_page_greets() {
    let router = Router::new().at("/", get(async |_: Request, greeting: &Greeting| greeting.0));
    let client = TestClient::new((router, States::new().add(Greeting("hello"))));
    monet::block_on(async {
        let response = client.get("/").await;
        assert_eq!(response.status(), 200);
        assert_eq!(monet::test::text(response).await, "hello");
    });
}
```

- **`client.get(uri)`, `client.post(uri)` and the other methods build a request**, which takes
  headers and a body before it's awaited: `client.post("/users").header("content-type",
  "application/json").body(json).await`. `client.request(method, uri)` takes any method. A body can
  be text, bytes, or a `Body` that streams.
- **`client.send(req)` takes a request built elsewhere**, such as with `http::Request::builder()`.
- **A `HEAD` response has no body**, as on a connection, where the server drops it.
- **Background tasks wait for `client.run_tasks()`**, which runs them, and the tasks that they
  spawn, until none is left. `client.states()` shows what they changed.
- **A route that needs a missing state panics when the test sends it a request**, with a message
  that names the state, so testing each route also tests that the app provides its states.

## Status

monet is at an early stage, and its API is still changing. It does not yet support HTTP/3.

## License

MIT
