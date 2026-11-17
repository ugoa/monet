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
- **Application state without `Arc<Mutex<_>>`** — handlers and middlewares borrow the worker's
  state as a plain `&State`. No `Arc`, no `Mutex`, no `Rc<RefCell<_>>` wrapper around it: mutate it
  through `Cell`/`RefCell` fields.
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
- `monet::run(addrs, || router)` — shorthand for the above.
- Per-worker application state: return `(router, state)` from the factory instead of just a router
  (see [Application state](#application-state)).
- CPU core affinity per worker (best-effort; not supported on macOS).
- `SO_REUSEPORT` so all workers can bind the same address and let the kernel load-balance.
- `monet::spawn(fut)` — fire-and-forget background jobs that run on the calling worker's runtime
  without blocking request handlers.
- `monet::spawn_with(async |state: &S| { .. })` — the same, for background jobs that need the
  worker's state. The job borrows it like a handler does (see below).

### Routing

- `Router::new().at(path, route)` with a `matchit` radix-tree matcher.
- Per-method routing helpers: `get`, `post`, `put`, `patch`, `delete`, `head`, `connect`,
  `options`, `trace`, and `any` (method fallback).
- Chain methods on a single route: `get(a).post(b).any(c)`.
- `Router::nest(prefix, router)` — mount a sub-router under a prefix.
- `Router::merge(other)` — merge two routers (panics on conflicting method handlers).
- `Router::nest_with(prefix, router, project)` / `Router::merge_with(router, project)` — the same
  for a sub-router that has its *own* state type (see [Modules with their own state](#modules-with-their-own-state)).
- `Router::wrap_by_with(middleware, project)` — the same idea for one middleware that has its own
  state type, for example a middleware from a plugin (see [Middleware from plugins](#middleware-from-plugins)).
- `Router::catch(endpoint)` — global fallback for unmatched paths. Without one, a request to an
  unregistered path currently panics instead of returning a 404.
- `Router::serve_dir(path, dir)` — static file serving (see below).
- Path syntax supports named params, wildcards, and nesting:
  - `/{id}`, `/{name}`
  - `/{*rest}` catch-all wildcards
  - `req.matched_path()` exposes the matched route pattern.

### Handlers

A handler is an `async fn` returning anything that implements `IntoResponse`. It takes the
request, the application state, both, or neither. The state, when present, comes after the request:

```rust
async fn health() -> &'static str { .. }                            // takes nothing
async fn hello(req: Request) -> String { .. }                       // request only
async fn status(app: &AppState) -> String { .. }                    // state only
async fn counter(req: Request, app: &AppState) -> String { .. }     // request and state
```

Closures work too: `get(async || "ok")` or `get(async |req: Request| "hi")`. A closure with one
unannotated parameter is read as the request, so annotate a state parameter: `|app: &AppState|`.

Middlewares always take the request, because they need it for `chain.next(req)`.

### Application state

State is a struct you define. Each worker thread builds its own instance, and every handler and
middleware on that worker receives it as `&State`:

```rust
#[derive(Default)]
struct AppState {
    hits: Cell<u64>,
    cache: RefCell<HashMap<String, String>>,
}

async fn count(req: Request, app: &AppState, chain: Chain<'_>) -> Response {
    app.hits.set(app.hits.get() + 1);
    chain.next(req).await
}

monet::Server::new(|| {
    let router = Router::new().at("/", get(home)).wrap_by(count);
    (router, AppState::default())          // (router, state)
})
.bind("0.0.0.0:9527")
.run();

// State that needs `.await` to set up (e.g. a per-core connection): use an async closure.
monet::Server::new(async || {
    let router = Router::new().at("/", get(home)).wrap_by(count);
    (router, AppState::connect().await)
})
.bind("0.0.0.0:9527")
.run();
```

Things worth knowing:

- **Mutation goes through `Cell`/`RefCell`.** Many requests are in flight on one thread at once
  (interleaved at every `.await`), so the framework can only hand out a shared `&State`, never
  `&mut`. Thread-per-core removes `Arc` and `Mutex`, not interior mutability.
- **Never hold a `RefCell` borrow across an `.await`** — a second request on the same worker would
  hit a `BorrowMutError` panic. Keep borrows short, or use an async lock for state that must be
  held across awaits.
- **State is per worker, not global.** With `SO_REUSEPORT` the kernel spreads connections across
  workers, so counters, sessions and caches in the state are sharded per core. To share data across
  workers, capture an `Arc` in the factory and keep it in the state.
- **The state may be `!Send`.** The factory runs on the worker thread, inside its runtime, so it
  can hold `Rc`, `Cell`, per-core connections, and, with an `async ||` factory, can `.await`
  while being built. Only the factory
  closure itself must be `Send + Sync`.
- **Stateless apps** return just a `Router<()>` from the factory. The state type of the router must
  match: returning a `Router<App>` without `(router, state)` is a compile error with a hint.

#### Parts of the state, found by type

A handler or middleware can be written for just the part of the state that it needs. Put
`#[derive(monet::State)]` on your state struct. It implements `Has<T>` ("this state has a `T`
inside") for each field, and then the router finds the part by type, with no projection closure:

```rust
#[derive(monet::State)]
struct AppState { auth: AuthState, visits: VisitState }

async fn login(auth: &AuthState) -> String { .. }                                   // one part
async fn count_visits(req: Request, visits: &VisitState, chain: Chain<'_>) -> Response { .. }

// A module is generic over the root state, and asks for its part with one bound:
fn auth_router<S: Has<AuthState> + 'static>() -> Router<S> {
    Router::new().at("/login", get(login))
}

Router::new()
    .at("/", get(home))
    .nest("/auth", auth_router())      // a plain `nest`: no closure, no turbofish
    .wrap_by(count_visits)             // found by the type `VisitState`
```

- **Endpoints** may take `(&T)` or `(Request, &T)` for any part `T`. **Middleware functions** may
  take `(Request, &T, Chain)`.
- **A middleware type** asks for its part with a bound on its impl, so the app writes nothing:
  `impl<S: Has<AuditState> + 'static> Middleware<S> for Audit`, and it calls `state.get()`.
- **`Has<T>` is looked up by type**, so each type may appear in only one field. Wrap a repeated type
  in its own newtype, or skip a field with `#[state(skip)]`. The derive reports a repeated type.
- **A state without a field of the needed type** gives a compile error that says so.
- The derive is on by default. Turn it off with `default-features = false`, and implement
  `Has<T>` by hand: `impl Has<AuthState> for AppState { fn get(&self) -> &AuthState { &self.auth } }`.

See the `derive-state` example. For a projection that is not a plain field, use the explicit
closure forms below.

#### Modules with their own state, with an explicit projection

A module can also be written as a router with its own state type, and plugged into the app by
borrowing that part of the app state with a closure, with no cloning:

```rust
fn auth_router() -> Router<AuthState> { .. }       // handlers here take `&AuthState`

Router::new()
    .at("/", get(home))
    .nest_with("/auth", auth_router(), |app: &AppState| &app.auth)
```

`merge_with` does the same without a path prefix, and `Router::map_state` is the underlying
building block. Each handler and middleware of the module is wrapped in a small adapter, costing
one extra indirect call per layer per request.

#### Background jobs with state

A background job is written like a handler. `spawn_with` takes an async closure that borrows the
worker's state as `&S`, and runs it later on the same worker. The worker owns the state, so the job
never outlives it:

```rust
async fn enqueue(app: &AppState) -> &'static str {
    monet::spawn_with(async |state: &AppState| {
        state.done.set(state.done.get() + 1);
    });
    "queued"
}
```

The job can capture its own values with `async move |state: &AppState| { .. }`, and it can call
`spawn_with` again. Keep each `RefCell` borrow short and never hold one across an `.await`.

- `spawn_with` panics if it is called off a worker thread, or if `S` is not the state type of this
  worker (use `()` for stateless apps). The check runs in the caller, so a handler sees the panic.
- A job that panics is logged and dropped. It does not stop the worker.
- `monet::spawn(fut)` is for jobs that do not need the state.

### Middleware

Middlewares are just async functions `async fn(Request, Chain) -> Response`, so they can run code
before and after `chain.next(req).await`. Like handlers, they can optionally take the state after the request:
`async fn(Request, &State, Chain<'_>)`. Applied bottom-up via `wrap_by`:

```rust
Router::new()
    .at("/", get(endpoint))
    .wrap_by(inner)   // runs first
    .wrap_by(outer)   // wraps inner
    .wrap_by(outmost) // wraps outer
```

`Chain` has a lifetime, so write it as `Chain<'_>` in function signatures.

#### Middleware from plugins

With `#[derive(monet::State)]` (see [Parts of the state, found by type](#parts-of-the-state-found-by-type)) a plugin
middleware needs no projection at all: you just call `wrap_by`. The explicit form below works for a
plugin that ships its own state type and a `Middleware<PluginState>`.

A plugin crate should not know the state type of your app. It ships a small state type of its own,
and a middleware written against that type (an `async fn(Request, &PluginState, Chain<'_>)`, or a
type that implements `Middleware<PluginState>`). You keep the plugin's state in a field of your
`AppState`, and lend that field to the plugin:

```rust
struct AppState { visits: VisitState }    // `VisitState` comes from the plugin crate

Router::new()
    .at("/", get(home))
    .wrap_by_with(count_visits, |app: &AppState| &app.visits)
```

The lend is a plain borrow, so nothing is cloned. Your handlers can read the plugin's data through
the same field. Plugin state lives in your `AppState`, so it is per worker. A plugin that needs a
value for all workers must hold an `Arc` inside its state type. See the `plugin-state` example.

A middleware can also be generic over your state and ask for a trait (`impl<S: HasAudit + 'static>
Middleware<S>`). Then you implement that trait for your state. This works, but `wrap_by_with` needs
no trait impl from you.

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

This is separate from the application state above, which handlers receive as `&State`.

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
| `with-state` | Per-worker application state borrowed as `&State` |
| `derive-state` | `#[derive(monet::State)]`: handlers and a middleware that take different parts of the state, found by type |
| `plugin-state` | Middleware from plugins that keep data in their own state type, via `wrap_by_with` |
| `nested-route-with-state` | A module with its own state, mounted with `nest_with` |
| `merge-route-with-state` | Modules with their own state, combined with `merge_with` |
| `nested-route`, `nested-route-2` | Nesting routers and nested path params |
| `merge-route` | Merging independent routers |
| `wildcard-route` | Catch-all and matched-path reporting |
| `fallback` | Per-method and global fallbacks |
| `parse-path`, `parse-query`, `parse-form`, `parse-json` | Extractors |
| `serve-html` | Returning HTML |
| `serve-static` | Serving a directory |
| `catch-panic` | Recovering from handler panics |
| `background-job` | Offloading work with `monet::spawn` |
| `background-job-with-state` | Background jobs that use the worker's state, via `monet::spawn_with` |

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
      router/
        project.rs # map_state / nest_with / merge_with: sub-routers with their own state
      request.rs  # request parts, extractors, request extensions
      response.rs # IntoResponse implementations
      handler/    # Endpoint/Middleware traits + built-in impls
      listener.rs # Listener trait and hyper stream adapter
      error.rs    # error types and status-code mapping
  monet-derive/   # `#[derive(monet::State)]`
  monet-macros/   # experimental proc-macros (currently disabled)
```

## Status

`monet` is an early-stage project (v0.3.0) and the API is still evolving. See the
[git history](https://github.com/) for the change log. Known gaps include HTTP/2/3, TLS
termination at the server level, range requests, a built-in 404 for unmatched paths without a
`Router::catch` fallback, and a stable middleware extractor story. Handler and middleware
parameters currently have a fixed order (request, then state, then chain).

## License

MIT
