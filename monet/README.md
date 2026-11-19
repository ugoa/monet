# monet

`monet` is a share-nothing (aka. thread-per-core) web framework with structured concurrency.

It runs on [tokio](https://tokio.rs) by default, or on [compio](https://github.com/compio-rs/compio)
for [io-uring](https://en.wikipedia.org/wiki/Io_uring), uses [hyper](https://github.com/hyperium/hyper)
for HTTP/1, and exposes an ergonomic, `axum`-flavored routing and extractor API.

```rust
use monet::{Request, Router, get};

async fn greeting(_req: Request) -> String {
    "Hello, monet!".to_string()
}

fn main() {
    monet::Server::new(|| Router::new().at("/", get(greeting)))
        .bind("0.0.0.0:9527")
        .run();
}
```

## Highlights

- **Your choice of runtime** — tokio by default, for its ecosystem, or compio, which uses io-uring
  on Linux. See [Runtimes](#runtimes).
- **Thread-per-core / share-nothing** — each worker owns its own runtime, `Router` and application
  state, avoiding cross-core synchronization on the hot path.
- **Application state without `Arc<Mutex<_>>`** — add independent states with
  `States::new().add(a).add(b)`, and handlers and middlewares borrow the ones they ask for as
  plain `&A`. No `Arc`, no `Mutex`, no root struct: mutate a state through `Cell`/`RefCell` fields.
  The server checks at startup that every state that a handler asks for was added.
- **Structured concurrency** — in-flight requests, accepted connections, and background jobs are
  all tracked and raced inside a single event loop, so nothing is left dangling.
- **Composable middleware** — plain `async fn(Request, Chain) -> Response` functions, wrapped in
  order with `wrap_by`.
- **Type-safe extractors** — deserialize path params, query strings, forms, and JSON into your
  own types via `serde`.

## Main features

### Runtime & concurrency

- `Server::new(|| router).bind(addrs).run()` — spawns one worker per CPU core, each with its
  own router built by the factory closure (share-nothing). `.workers(n)` picks an explicit worker
  count. The factory runs on each worker thread, inside that worker's runtime. It may be a plain
  closure, or an `async ||` closure when setting up per-worker state needs `.await`.
- Per-worker application state: return `(router, states)` from the factory instead of just a
  router, or `(states, router)`: either order works (see [Application state](#application-state)).
- CPU core affinity per worker (best-effort; not supported on macOS).
- `SO_REUSEPORT` so all workers can bind the same address and let the kernel load-balance.
- `monet::spawn(job)` — fire-and-forget background jobs that run on the calling worker's runtime
  without blocking request handlers. A job is a future, or an async closure that borrows the states
  that it needs, like a handler does (see [Background jobs](#background-jobs)).
- `Server::spawn(job)` — a background job that starts with the server, on one worker (see
  [Startup jobs](#startup-jobs)).

### Routing

- `Router::new().at(path, route)` with a `matchit` radix-tree matcher.
- Per-method routing helpers: `get`, `post`, `put`, `patch`, `delete`, `head`, `connect`,
  `options`, `trace`, and `any` (method fallback).
- Chain methods on a single route: `get(a).post(b).any(c)`.
- `Router::nest(prefix, router)` — mount a sub-router under a prefix.
- `Router::merge(other)` — merge two routers (panics on conflicting method handlers).
- `Router::catch(handler)` — global fallback for unmatched paths. Without one, a request to an
  unregistered path currently panics instead of returning a 404.
- `Router::serve_dir(path, dir)` — static file serving (see below).
- Path syntax supports named params, wildcards, and nesting:
  - `/{id}`, `/{name}`
  - `/{*rest}` catch-all wildcards
  - `req.matched_path()` exposes the matched route pattern.

### Handlers

A handler is an `async fn` returning anything that implements `IntoResponse`. Its first argument
is always the `Request`. After it come 0 to 16 states, each as `&T`, in any order:

```rust
async fn health(_req: Request) -> &'static str { .. }                           // only the request
async fn hello(req: Request) -> String { .. }                                   // the request, used
async fn status(_req: Request, app: &AppState) -> String { .. }                 // one state
async fn banner(_req: Request, cfg: &Config, visits: &Visits) -> String { .. }  // several states
async fn banner2(_req: Request, visits: &Visits, cfg: &Config) -> String { .. } // the same, other order
```

Closures work too: `get(async |_req: Request| "ok")` or `get(async |_req: Request, auth: &Auth| ..)`.
Annotate every closure parameter.

A middleware takes the `Request` first, then the `Chain<'_>`, then 0 to 16 states in any
order. See Middleware below.

### Application state

A *state* is a value that your handlers share, such as a counter, a configuration or a connection
pool. `States` is the collection of the states of one worker. It holds at most one state of
each type. You build it in the server factory, and each worker builds its own:

```rust
monet::Server::new(|| {
    let router = Router::new()
        .at("/login", get(login))
        .nest("/api", api_router())
        .wrap_by(count_requests);

    let states = States::new()
        .add(Auth::default())
        .add(Counter::default())
        .add(Config::load());
    (router, states)
})
.bind("0.0.0.0:9527")
.run();
```

A handler or middleware asks for a state by its type: `async fn login(_req: Request, auth: &Auth)`.

Things worth knowing:

- **The states are a flat list.** There is no root struct, no hierarchy and no derive. A state can
  be any type. A module is an ordinary function that returns a `Router`, such as
  `fn auth_router() -> Router`. Its handlers ask for `&AuthState`, and the app adds an `AuthState`
  to its states.
- **A module can build its own states.** Next to `auth_router()`, a module can define
  `fn auth_states() -> States`, and the app combines the sets with `merge`, the same way it
  merges the routers: `States::new().add(Config::load()).merge(auth_states())`. Then the app
  doesn't need to know which state types each module uses. Merging two sets that both have a
  state of the same type panics, and the message lists each such type.
- **A missing state stops the server at startup.** Before a worker serves, the server checks that
  every state that a handler or middleware asks for was added. If not, it panics with a list:

  ```text
  missing state:
    handler `app::banner` needs the state `app::Config`
    middleware `app::audit` needs the state `app::Audit`
  the states of this worker are: [app::Auth]
  ```

  A middleware type that looks states up itself (`states.expect::<T>()`) should list them in
  `Middleware::need`, so that the check covers it. `spawn` can only check when it runs.
- **One state for each type.** Adding the same type twice, with `add` or `merge`, panics at startup. To hold two values of
  the same type, wrap each in its own newtype: `struct PrimaryDb(Db); struct ReplicaDb(Db);`.
- **Mutation goes through `Cell`/`RefCell`.** Many requests are in flight on one thread at once
  (interleaved at every `.await`), so a handler only gets a shared `&T`, never `&mut T`.
  Thread-per-core removes `Arc` and `Mutex`, not interior mutability.
- **Never hold a `RefCell` borrow across an `.await`.** A second request on the same worker would
  hit a `BorrowMutError` panic. Keep borrows short, or use an async lock for a state that must be
  held across awaits.
- **States are per worker, not global.** With `SO_REUSEPORT` the kernel spreads connections across
  workers, so counters, sessions and caches are sharded per core. To share data across workers,
  capture an `Arc` in the factory and add a clone of it to the states.
- **A state may be `!Send`.** The factory runs on the worker thread, inside its runtime, so a state
  can hold `Rc`, `Cell` and per-core connections, and, with an `async ||` factory, can be built with
  `.await`. Only the factory closure itself must be `Send + Sync`.
- **A lookup costs about 2 ns** for each state that a handler asks for (one hash probe). A handler,
  a middleware or a job may take up to 16 states.
- **Either order.** The factory may return `(router, states)` or `(states, router)`.
- **No states at all?** Return just the `Router` from the factory.

See the `multiple-states` example, and `shared-state` for data shared by all workers.

#### Background jobs

`monet::spawn` runs a job on the current worker, without blocking request handlers. A job is a
plain future, or an async closure that borrows the states that it needs, in the same way that a
handler does. It takes up to 16 states, each as `&T`, in any order, and ignores all the other states:

```rust
monet::spawn(async { /* needs no state */ });

monet::spawn(async |stats: &JobStats| {
    stats.done.set(stats.done.get() + 1);
});

monet::spawn(async |db: &Db, config: &Config| {
    sleep(config.delay).await;
    db.save().await;
});
```

The job runs later on the same worker, and the worker owns its states, so a job never outlives
them. A job can use any state of the worker, from any code that runs on the worker. It can capture
its own values with `async move |db: &Db| { .. }`, and it can call `spawn` again. Write the type of
each state parameter, as in `|db: &Db|`. Keep each `RefCell` borrow short and never hold one across
an `.await`.

- A job that needs states panics at the `spawn` call, in the caller, if it is not called on a
  worker thread, or if the worker has no state of one of the types. The message lists every missing
  type and the types that the worker has. A plain future needs no state and can be spawned
  anywhere. (`spawn` can not be called in the server factory: see [Startup jobs](#startup-jobs).)
- A job that panics is logged and dropped. It does not stop the worker.
- A job cannot pass its `&T` to code that needs `'static`, such as `tokio::spawn`. Put an
  `Rc<T>` in the `States`, and clone it inside the job.

See the `spawn-job` example.

#### Startup jobs

The usual setup has three parts: the **states**, the **router**, and the background jobs that start
with the server. The factory builds the first two. The jobs are declared on the `Server`, and they
depend on the states that the factory built:

```rust
monet::Server::new(|| {
    let router = Router::new().at("/", get(home));
    let states = States::new().add(Db::default()).add(Cache::default());
    (router, states)
})
.bind("0.0.0.0:9527")
.spawn(async |db: &Db| { /* once for the whole process: run the migrations */ })
.run();
```

- **`Server::spawn(job)` starts the job on one worker only:** the first worker that is ready.
  It runs once for the whole process, with the states of that worker.
- **When they start.** A startup job starts as soon as the worker's factory returns, so the states
  are there. Before the worker serves, the server checks that every state that the job needs exists,
  in the same list as the needs of the handlers and middlewares. A startup job does not delay
  serving: it runs in the background, like any other job.
- **`monet::spawn` stays for jobs that start later,** for example in a handler. It is **not
  allowed in the factory**: it panics there, at startup, with a message that points to
  `Server::spawn`.
- **The job must be `Send`.** To use a value that is not `Send` or not `Clone`, put it in a state: a state may be
  `!Send`, and the job borrows it.
- Work that must finish before any worker serves can run in `main`, before `Server::run`, or in
  the `async ||` factory itself, before it returns.

See the `startup-job` example.

### Middleware

Middlewares are just async functions `async fn(Request, Chain) -> Response`, so they can run code
before and after `chain.next(req).await`. Like handlers, they can ask for states, after the
request and the chain: `async fn(Request, Chain<'_>, &T, ..)`, with up to 16 states in any order. Applied
bottom-up via `wrap_by`:

```rust
Router::new()
    .at("/", get(handler))
    .wrap_by(inner)   // runs first
    .wrap_by(outer)   // wraps inner
    .wrap_by(outmost) // wraps outer
```

`Chain` has a lifetime, so write it as `Chain<'_>` in function signatures.

#### Middleware from plugins

A plugin crate ships a small state type of its own, and a middleware that asks for it by type.
There are two ways to write the middleware:

```rust
// 1. An `async fn` that takes the plugin's state. The router finds it by type:
pub async fn count_visits(req: Request, chain: Chain<'_>, visits: &VisitState) -> Response { .. }

// 2. A type that implements `Middleware` and looks its state up itself:
impl Middleware for Audit {
    fn transform<'a>(&'a self, states: &'a States, req: Request, chain: Chain<'a>) -> ResponseFuture<'a> {
        let audit = states.expect::<AuditState>();
        ..
    }
    fn need(&self, out: &mut Vec<StateMetadata>) { out.push(StateMetadata::of::<AuditState>()); }   // checked at startup
}
```

The app adds the plugin's state to its `States` and calls `wrap_by`. Nothing else connects them:

```rust
let states = States::new().add(VisitState::default()).add(AuditState::default());

Router::new()
    .at("/", get(home))
    .wrap_by(count_visits)
    .wrap_by(Audit)
```

Your handlers can read the plugin's data like any other state. Plugin state is per worker. A plugin
that needs a value for all workers must hold an `Arc` inside its state type. See the `plugin-state`
example.

Built-in middlewares:

- `CatchPanic` — catch panics inside the handler chain and turn them into `500 Internal Server
  Error` instead of killing the connection/worker.
- `StripPrefix` — rewrite the request URI when serving a sub-path.

### Extractors

Request payloads are deserialized from `serde`-friendly sources:

| Source        | API                                   | Wrapper type |
| ------------- | ------------------------------------- | ------------ |
| Path params   | `req.path::<T>()`                     | `Path<T>`    |
| Query string  | `req.query_params::<T>()`             | `Query<T>`   |
| Form body     | `req.into_form::<T>().await`          | `Form<T>`    |
| JSON body     | `req.into_json::<T>().await`          | `Json<T>`    |
| Raw body      | `req.into_bytes().await`              | `Bytes`      |
| Matched route | `req.matched_path()`                  | `Option<&Rc<str>>` |
| Raw query     | `req.raw_query()`                     | `Option<String>` |

Answers are returned with `IntoResponse`. Many common types are supported out of the box:
`&'static str`, `String`, `StatusCode`, `(StatusCode, T)`, `Json<T>`, `Form<T>`, `Html<T>`,
`Bytes`/`Vec<u8>`, `HeaderMap`, `()`, and `Result<T, E>`.

### Per-request extensions

`Request` carries a type-keyed extension map for request-scoped data (matched path params, the
authenticated user, ...). Values don't need to be `Clone`, `Send` or `Sync`:

```rust
req.insert_ext(value);         // insert
req.ext::<T>();                // read
req.ext_mut::<T>();            // mutate
req.remove_ext::<T>();         // take
```

This is separate from the application states above, which handlers ask for as `&T`.

### Error handling

- `monet::Error` (built with `thiserror`) covers JSON/form/query/path deserialization failures and
  implements `IntoResponse`, mapping each variant to the right status code (400, 422, 415, 500).
- `BodyError` / `BoxError` for body-stream failures.

### Static files

`Router::serve_dir("/assets", "./public")` serves files from a directory with:

- MIME type detection (`mime_guess`),
- directory `index.html` appending and trailing-slash redirects,
- `Last-Modified` response headers,
- `If-Modified-Since` / `If-Unmodified-Since` conditional requests (304/412),
- path traversal protection.

### Observability

Tracing is initialized automatically with `tracing-subscriber`, defaulting to the `monet=trace`
filter and overridable through the `RUST_LOG` environment variable.

## Runtimes

Each worker thread runs its own single-threaded runtime. A Cargo feature picks which one:

| feature              | runtime                    | I/O                               |
|----------------------|----------------------------|-----------------------------------|
| `tokio-rt` (default) | tokio, current-thread      | epoll / kqueue                    |
| `compio-rt`          | compio                     | io-uring on Linux, kqueue, IOCP   |

```toml
monet = { version = "0.3", default-features = false, features = ["compio-rt"] }
```

Your handlers' code is the same on both. Use tokio to reach crates that need it, such as `sqlx` or
`reqwest`. Use compio for io-uring, including async file reads in `ServeDir`, which tokio sends to a
thread pool. If both features are enabled, tokio is used, so turn the default off to get compio.

`monet::rt` is the runtime crate itself, tokio or compio, at the exact version that the workers run
on. Use anything it offers, such as `rt::time::sleep`, without adding the crate yourself. Its API is
the runtime's own, so code that uses it is written for that runtime. To run async code in `main`
before `Server::run`, such as database migrations, start a runtime of your own:

```rust
let rt = monet::rt::runtime::Builder::new_current_thread().enable_all().build()?;  // tokio
let rt = monet::rt::runtime::Runtime::new()?;                                      // compio
rt.block_on(async { /* join as many futures as you like */ });
```

`monet::fc` is [futures-concurrency](https://docs.rs/futures-concurrency), the version that the
worker loop uses. It works the same on both runtimes, so code that uses only `fc` doesn't need to
change if you switch runtimes:

```rust
use monet::fc::prelude::*;  // .join(), .try_join(), .race(), .merge()

let (config, geo) = (load_config(), load_geo_db()).try_join().await?;
```

## Examples

The [`examples`](https://github.com/ugoa/monet/tree/main/examples) folder has one workspace package per topic, each a single server:

| Topic | Package | What it shows |
| --- | --- | --- |
| Handlers | `define-handler` | `async fn`s with 0, 1 or more states, closures, and a type that implements `Handler` |
| Middleware | `define-middleware` | The order of `wrap_by` layers, middlewares with states, a type that implements `Middleware`, and `CatchPanic` |
| State | `manage-state` | One state built with `.await`, several independent states, data shared by all workers, and modules that bring their own `States` |
| Background jobs | `spawn-job` | Startup jobs with `Server::spawn`, and `monet::spawn` from a handler |
| Router | `define-router` | `at`, per-method handlers, `any`, `nest`, `merge`, wildcards, `serve_dir`, and `catch` |
| Request | `parse-request` | Path, query, headers, form, JSON and raw body extractors, and request extensions |
| Response | `return-response` | The built-in `IntoResponse` types, `Result`, and a hand-built `http::Response` |

Run one with:

```sh
cargo run -p define-router
```

Each example lists the `curl` commands to try at the top of its `src/main.rs`.

## Project layout

```
monet/                # the framework crate
  src/
    server.rs         # Server builder, workers, core affinity, event loop
    router.rs         # routing, nesting, merging, middleware chains
    handler.rs        # `Handler` trait, `async fn` handlers, `ServeDir`
    middleware.rs     # `Middleware` trait, `async fn` middlewares, `CatchPanic`, `StripPrefix`
    state.rs          # `States`: the worker's states, found by type
    job.rs            # background jobs: `spawn` and startup jobs
    request.rs        # request parts, extractors, request extensions
    response.rs       # `IntoResponse` implementations
    runtime.rs        # the tokio and compio backends: worker runtime, sockets, file reads
    error.rs          # error types and status-code mapping
examples/
  <topic>/            # one runnable package per topic: Cargo.toml + src/main.rs
```

## Status

`monet` is an early-stage project and the API is still evolving. Known gaps include HTTP/2/3, TLS
termination at the server level, range requests, a built-in 404 for unmatched paths without a
`Router::catch` fallback, and a stable middleware extractor story.

## License

MIT
