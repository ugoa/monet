Monet is a shared-nothing web framework built with structured concurrency.

Most async Rust servers move tasks between threads, which forces every future to be `Send +
'static`. In practice that means wrapping shared data in `Arc<Mutex<_>>` and cloning it before
each `async move`. monet keeps every request on the worker thread that accepted its connection,
and every future it starts finishes before its owner does. Because of that, a handler can take
`&State`, a background task can borrow its worker's data, and a `Cell` or `RefCell` is enough for
data that each worker keeps to itself.

monet is built on [hyper], runs on [tokio] by default, and can run on [compio] (io_uring on Linux)
instead.

# Hello world

```rust,no_run
use monet::{Request, Router, Server, router::get};

async fn hello(_req: Request) -> &'static str {
    "Hello, world!"
}

fn main() {
    Server::new(|| Router::new().at("/", get(hello)))
        .bind("127.0.0.1:3000")
        .run();
}
```

[`Server::new`] takes a closure that builds the app. Each worker thread calls it once at startup,
so every worker ends up with its own router and its own state, and two workers can never touch the
same value by accident.

# Router

A [`Router`] maps paths to handlers. Each path gets a route, which picks a handler by HTTP method,
and routers can be nested under a prefix or merged into one:

```rust
use monet::{Request, Router, router::{delete, get}};
# async fn list(_req: Request) {}
# async fn create(_req: Request) {}
# async fn show(_req: Request) {}
# async fn remove(_req: Request) {}

let users = Router::new()
    .at("/", get(list).post(create))
    .at("/{id}", get(show).delete(remove));

let app = Router::new().nest("/users", users);
```

Paths, methods, nesting and fallbacks are all covered on the [`router`] page.

# Handler

A handler is an `async fn` that takes the [`Request`] first, followed by any of the worker's states
as references, and returns anything that can become a response:

```rust
use std::cell::Cell;

use monet::{Request, response::Result};

struct Visits(Cell<u64>);

#[derive(serde::Deserialize)]
struct Greeting {
    name: String,
}

async fn greet(req: Request, visits: &Visits) -> Result<String> {
    let greeting = req.query_params::<Greeting>()?.0;
    visits.0.set(visits.0.get() + 1);
    Ok(format!("Hello, {}! You are visitor {}.", greeting.name, visits.0.get()))
}
```

Each part of the request has its own method: [`Request::path`] for path parameters,
[`Request::query_params`] for the query string, [`Request::into_json`] and [`Request::into_form`]
for the body, and [`Request::headers`] for the headers.

# Middleware

Middleware runs around a group of routes. The simplest one is an `async fn` that takes the request
and the [`Next`] step, plus any states, and [`Router::wrap`] puts it in place:

```rust
use monet::{Next, Request, Response, Router, router::get};
# async fn dashboard(_req: Request) {}

async fn log(req: Request, next: Next<'_>) -> Response {
    let path = req.uri().path().to_owned();
    let response = next.run(req).await;
    println!("{path} -> {}", response.status());
    response
}

let app = Router::new().at("/dashboard", get(dashboard)).wrap(log);
```

monet comes with [`Cors`](middleware::Cors), [`Csrf`](middleware::Csrf),
[`RequestId`](middleware::RequestId), [`Timeout`](middleware::Timeout),
[`BodyLimit`](middleware::BodyLimit) and, with the `compression` feature,
[`Compression`](middleware::Compression). A type that implements [`Middleware`] works too, and
that's how a library can ship middleware of its own. Each of them is covered on the [`middleware`]
page.

# Response

A handler can return a string, a status code, [`Json`], [`Html`], a [`Redirect`], or a tuple that
adds a status and headers to any of them. The [`response`] page lists them all, and shows how to
turn other types into responses.

When something goes wrong, return [`response::Result`] and use `?`. Every error from monet already
knows its HTTP status, so a malformed JSON body turns into a `400` or a `422` with no extra code.

# State

The app factory can return the router together with a [`State`], which holds one value of each
type added to it. Handlers, middleware and background tasks just name the types they need as `&T`
parameters, and monet hands them the worker's value:

```rust,no_run
use std::{cell::RefCell, sync::Arc};

use monet::{Request, Router, Server, State, router::get};

struct Config {
    site_name: String,
}

#[derive(Default)]
struct Cache(RefCell<Vec<String>>);

async fn home(_req: Request, config: &Arc<Config>, cache: &Cache) -> String {
    cache.0.borrow_mut().push("home".into());
    format!("Welcome to {}", config.site_name)
}

let config = Arc::new(Config { site_name: "monet".into() });
Server::new(move || {
    let state = State::new().add(Arc::clone(&config)).add(Cache::default());
    (Router::new().at("/", get(home)), state)
})
.bind("127.0.0.1:3000")
.run();
```

Here every worker has its own `Cache`, while all of them share one `Config` through an `Arc`. A
handler asks for a state by the exact type that was added, `&Arc<Config>` in this case, and can
still read `config.site_name` directly. A missing state shows up before the first request: monet
checks that each worker's state has every type the router needs, and refuses to start with a list
of the missing ones.

# Template

With the `view` feature, monet renders HTML pages from Jinja templates. A [`View`] loads every
template in a directory once at startup. Add it to the state, and handlers take it as `&View` like
any other state. [`context!`] collects the variables the template can see:

```rust
# #[cfg(feature = "view")] {
use monet::{Page, Request, View, context};

async fn profile(_req: Request, view: &View) -> Page {
    let name = "Ann";
    let posts = vec!["Hello, world", "A second post"];
    view.render("profile.html", context! { name, posts })
}
# }
```

The template's file extension decides the response's `Content-Type` and whether values get
escaped, so the same API renders HTML pages, XML feeds and plain text. Loading, variables and
escaping are covered on the [`view`] page.

# Background tasks

A handler that takes `&Worker` can start a task that keeps running after the response is sent.
The task borrows the worker's state, just like a handler:

```rust
use std::cell::Cell;

use monet::{Request, Worker};

struct Sent(Cell<u64>);

async fn signup(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(async |sent: &Sent| {
        // send the welcome email here
        sent.0.set(sent.0.get() + 1);
    });
    "Thanks for signing up!"
}
```

For work that belongs to the whole server, such as a cleanup loop, [`Server::spawn`] runs a task
next to the workers, on the thread that called `run`.

# Server

[`Server`] runs the app on one worker thread per CPU by default. Its methods set where it listens
and how it behaves, and [`run`](Server::run) starts it:

```rust,no_run
use std::time::Duration;

use monet::{Router, Server};

Server::new(Router::new)
    .bind("0.0.0.0:8080")
    .workers(4)
    .header_read_timeout(Duration::from_secs(10))
    .run();
```

One server can listen on several TCP addresses, on Unix sockets with [`Server::bind_unix`], and on
HTTPS with [`Server::bind_tls`], all at once. Listeners, workers, connection limits, graceful
shutdown and server tasks are all on the [`Server`] page.

# Graceful shutdown

On `SIGINT` or `SIGTERM`, the server stops accepting connections, lets the requests in flight
finish, and waits for background tasks and server tasks, for up to 30 seconds by default. A second
signal stops it right away. To change how and when that happens, see [`Server::shutdown_timeout`],
[`Server::shutdown_signal`] and [`Control`].

# Features

- `tokio-rt`: runs monet on tokio, and is on by default.
- `compio-rt`: runs monet on compio, which uses io_uring on Linux.
- `websocket`: upgrades a request to a WebSocket, see [`websocket`].
- `cookie`: reads request cookies with `Request::cookie`, and re-exports the `cookie` crate to
  build new ones.
- `multipart`: reads `multipart/form-data` uploads, see [`multipart`].
- `compression`: adds the [`Compression`](middleware::Compression) middleware.
- `http2`: serves HTTP/2 next to HTTP/1.1.
- `tls`: serves HTTPS with rustls through [`Server::bind_tls`], and turns on `http2`.
- `grpc`: serves gRPC calls with plain handlers, see [`grpc`], and turns on `http2`.
- `view`: renders Jinja templates, see [`view`].

# Examples

The [examples] folder has a small app for each topic above, ready to run with
`cargo run -p <name>`. Add `--features compio-rt` to run one on compio.

[hyper]: https://docs.rs/hyper
[tokio]: https://docs.rs/tokio
[compio]: https://docs.rs/compio
[examples]: https://github.com/ugoa/monet/tree/main/examples
