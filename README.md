# monet

`monet` is an [io-uring](https://en.wikipedia.org/wiki/Io_uring) based, share-nothing (aka. thread-per-core) web framework with structured concurrency.

It is built on top of [compio](https://github.com/compio-rs/compio) for the runtime and
[hyper](https://github.com/hyperium/hyper) for HTTP/1, and exposes an ergonomic,
`axum`-flavored routing and extractor API.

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

- **io-uring first** — I/O is driven by `compio`, so on Linux it uses io-uring instead of epoll.
- **Thread-per-core / share-nothing** — each worker owns its own runtime, `Router` and application
  state, avoiding cross-core synchronization on the hot path.
- **Application state without `Arc<Mutex<_>>`** — add independent states with
  `StateSet::new().with(a).with(b)`, and handlers and middlewares borrow the ones they ask for as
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
  router (see [Application state](#application-state)).
- CPU core affinity per worker (best-effort; not supported on macOS).
- `SO_REUSEPORT` so all workers can bind the same address and let the kernel load-balance.
- `monet::spawn(job)` — fire-and-forget background jobs that run on the calling worker's runtime
  without blocking request handlers. A job is a future, or an async closure that borrows the states
  that it needs, like a handler does (see [Background jobs](#background-jobs)).
- `Server::spawn_local(job)` / `Server::spawn(job)` — background jobs that start with the server, on
  every worker or on one worker (see [Startup jobs](#startup-jobs)).

### Routing

- `Router::new().at(path, route)` with a `matchit` radix-tree matcher.
- Per-method routing helpers: `get`, `post`, `put`, `patch`, `delete`, `head`, `connect`,
  `options`, `trace`, and `any` (method fallback).
- Chain methods on a single route: `get(a).post(b).any(c)`.
- `Router::nest(prefix, router)` — mount a sub-router under a prefix.
- `Router::merge(other)` — merge two routers (panics on conflicting method handlers).
- `Router::catch(endpoint)` — global fallback for unmatched paths. Without one, a request to an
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
pool. A `StateSet` is the collection of the states of one worker. It holds at most one state of
each type. You build it in the server factory, and each worker builds its own:

```rust
monet::Server::new(|| {
    let router = Router::new()
        .at("/login", get(login))
        .nest("/api", api_router())
        .wrap_by(count_requests);

    let states = StateSet::new()
        .with(Auth::default())
        .with(Counter::default())
        .with(Config::load());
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
- **One state for each type.** Adding the same type twice panics at startup. To hold two values of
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
- A job cannot pass its `&T` to code that needs `'static`, such as `compio::runtime::spawn`. Put an
  `Rc<T>` in the `StateSet`, and clone it inside the job.

See the `background-job` and `background-job-with-state` examples.

#### Startup jobs

The usual setup has three parts: the **states**, the **router**, and the background jobs that start
with the server. The factory builds the first two. The jobs are declared on the `Server`, and they
depend on the states that the factory built:

```rust
monet::Server::new(|| {
    let router = Router::new().at("/", get(home));
    let states = StateSet::new().with(Db::default()).with(Cache::default());
    (router, states)
})
.bind("0.0.0.0:9527")
.spawn_local(async |db: &Db, cache: &Cache| { /* on every worker: keep this worker's cache fresh */ })
.spawn(async |db: &Db| { /* once for the whole process: run the migrations */ })
.run();
```

- **`Server::spawn_local(job)` starts the job on every worker.** Each worker has its own states, so each
  worker runs its own copy of the job with its own states. This suits a per-worker cache or
  connection.
- **`Server::spawn(job)` starts the job on one worker only:** the first worker that is ready.
  It runs once for the whole process, with the states of that worker.
- **When they start.** A startup job starts as soon as the worker's factory returns, so the states
  are there. Before the worker serves, the server checks that every state that the job needs exists,
  in the same list as the needs of the handlers and middlewares. A startup job does not delay
  serving: it runs in the background, like any other job.
- **`monet::spawn` stays for jobs that start later,** for example in a handler. It is **not
  allowed in the factory**: it panics there, at startup, with a message that points to
  `Server::spawn_local` and `Server::spawn`.
- **The job must be `Clone + Send + Sync`** for `Server::spawn_local`, because the server hands a copy to
  each worker thread. It can capture an `Arc`, but not an `Rc`. `Server::spawn` only needs
  `Send`. To use a value that is not `Send` or not `Clone`, put it in a state: a state may be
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
    .at("/", get(endpoint))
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
    fn transform<'a>(&'a self, states: &'a StateSet, req: Request, chain: Chain<'a>) -> ResponseFuture<'a> {
        let audit = states.expect::<AuditState>();
        ..
    }
    fn need(&self, out: &mut Vec<StateMetadata>) { out.push(StateMetadata::of::<AuditState>()); }   // checked at startup
}
```

The app adds the plugin's state to its `StateSet` and calls `wrap_by`. Nothing else connects them:

```rust
let states = StateSet::new().with(VisitState::default()).with(AuditState::default());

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

## Examples

The [`crates/monet/examples`](crates/monet/examples) directory contains runnable examples:

| Example | What it shows |
| --- | --- |
| `hello-world` | Minimal multi-core server |
| `simple-middleware` | Before/after middleware and response mutation |
| `with-state` | Per-worker application state: one struct, added to the `StateSet` and borrowed as `&AppState` |
| `multiple-states` | Several independent states, found by type: a handler with three states, and a middleware |
| `shared-state` | Read/write data shared by all workers (`Arc` + `RwLock`), mixed with worker-local data |
| `plugin-state` | Middleware from plugins that keep data in their own state type, found by type |
| `nested-route-with-state` | A module (a plain function) with its own state, mounted with `nest` |
| `merge-route-with-state` | Modules with their own states, combined with `merge` |
| `nested-route`, `nested-route-2` | Nesting routers and nested path params |
| `merge-route` | Merging independent routers |
| `wildcard-route` | Catch-all and matched-path reporting |
| `fallback` | Per-method and global fallbacks |
| `parse-path`, `parse-query`, `parse-form`, `parse-json` | Extractors |
| `serve-html` | Returning HTML |
| `serve-static` | Serving a directory |
| `catch-panic` | Recovering from handler panics |
| `background-job` | Offloading work with `monet::spawn` |
| `background-job-with-state` | A background job that borrows two states, via `monet::spawn` |
| `startup-job` | The whole picture: states, a router, startup jobs on every worker (`Server::spawn_local`) and on one worker (`Server::spawn`), and a job from a handler |

Run one with:

```sh
cargo run --example hello-world
cargo run --example serve-static   # run from the project root
```

## Project layout

```
crates/
  monet/          # the framework
    src/
      server.rs   # Server builder, workers, core affinity, event loop, background jobs
      router.rs   # routing, nesting, merging, middleware chains
      state.rs    # `StateSet`: the worker's states, found by type
      request.rs  # request parts, extractors, request extensions
      response.rs # IntoResponse implementations
      handler/    # Endpoint/Middleware traits + built-in impls
      listener.rs # Listener trait and hyper stream adapter
      error.rs    # error types and status-code mapping
  monet-macros/   # experimental proc-macros (currently disabled)
```

## Status

`monet` is an early-stage project (v0.3.0) and the API is still evolving. See the
[git history](https://github.com/) for the change log. Known gaps include HTTP/2/3, TLS
termination at the server level, range requests, a built-in 404 for unmatched paths without a
`Router::catch` fallback, and a stable middleware extractor story. A handler takes the request first and a middleware takes the request and then the chain; both take up to 16 states after that, in any order.
A missing state is a startup error, not a compile error.

## License

MIT
