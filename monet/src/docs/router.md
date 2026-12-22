Routes requests to handlers by path and HTTP method.

A [`Router`] holds a list of paths. [`Router::at`] gives each path a [`Route`], and the route picks
a handler by the request's method. The functions in this module, such as [`get`], [`post`] and
[`delete`], build those routes:

```rust
use monet::{Request, Router, router::{delete, get}};
# async fn home(_req: Request) {}
# async fn list_posts(_req: Request) {}
# async fn create_post(_req: Request) {}
# async fn remove_post(_req: Request) {}

let app = Router::new()
    .at("/", get(home))
    .at("/posts", get(list_posts).post(create_post))
    .at("/posts/{id}", delete(remove_post));
```

# Adding routes

[`Router::at`] adds a route at a path. Build the route with a function such as [`get`], and chain
more methods onto it:

```rust
use monet::{Request, Router, router::get};
# async fn show(_req: Request) {}
# async fn update(_req: Request) {}

let app = Router::new().at("/profile", get(show).put(update));
```

Calling `at` again with the same path adds the new methods to the existing route, so the example
above could also be written as two calls.

## Paths

A path segment in braces captures that part of the URL, and a segment that starts with `*`
captures the rest of it, slashes included:

| Path               | Matches                            |
|--------------------|------------------------------------|
| `/about`           | `/about`                           |
| `/users/{id}`      | `/users/7`, `/users/ann`           |
| `/files/{*path}`   | `/files/a.txt`, `/files/img/b.png` |

A handler reads the captured values with [`Request::path`](crate::Request::path), which fills a
struct whose field names match the names in braces:

```rust
use monet::{Path, Request, response::Result};

#[derive(serde::Deserialize)]
struct PostId {
    id: u64,
}

async fn show_post(req: Request) -> Result<String> {
    let Path(PostId { id }) = req.path()?;
    Ok(format!("post {id}"))
}
```

When a static path and a captured one could both match, the static one wins, so `/users/me` and
`/users/{id}` can live side by side.

## Methods

Each method has a function that starts a route and a method on [`Route`] that adds to it, so
handlers for several methods chain together on one path. A `HEAD` request uses the `GET` handler
when the route has no `HEAD` handler of its own. A request with a method that the route doesn't
handle gets `405 Method Not Allowed`, with an `Allow` header that lists the methods it does
handle. [`any`] builds a route that takes every method, and [`Route::register`] adds a handler for
a method that has no function of its own.

[`query`] handles `QUERY` (RFC 10008), a safe and repeatable request like `GET` that carries its
query in the body, for searches too large or too structured for a URL. The handler reads the body
as for `POST`, such as with [`Request::into_json`](crate::Request::into_json). Browsers send a
CORS preflight before a `QUERY`, so a page from another origin needs
[`Cors::allow_methods`](crate::middleware::Cors::allow_methods) with `Method::QUERY`.

## Panics

`at` panics if a path is invalid, or conflicts with a path that is already there, such as
`/users/{id}` and `/users/{name}`. It also panics if two handlers for the same method end up on
the same path.

# Nesting routers

[`Router::nest`] mounts a router under a path prefix, so that each of its paths starts with the
prefix. This is the usual way to give each part of an app its own router:

```rust
use monet::{Request, Router, router::get};
# async fn list(_req: Request) {}
# async fn show(_req: Request) {}

let users = Router::new()
    .at("/", get(list))
    .at("/{id}", get(show));

// GET /users and GET /users/{id}
let app = Router::new().nest("/users", users);
```

Middleware that the inner router wraps around its own routes stays with them, and the prefix can
capture values like any other path, as in `/teams/{team}`.

When the inner router has a [fallback](#fallback), that handler answers each path under the prefix
that matches none of its routes. Without one, those paths get the outer router's `404`, along with
any middleware that the outer router wraps around it.

`nest` panics if the prefix doesn't start with `/`, is `/` alone, or contains a `{*rest}` segment,
and if a path of the inner router, once prefixed, conflicts with a path that is already there.

# Merging routers

[`Router::merge`] combines the routes of two routers. Use it to assemble an app from routers that
each cover their own paths:

```rust
use monet::{Request, Router, router::get};
# async fn list_users(_req: Request) {}
# async fn list_teams(_req: Request) {}

let users = Router::new().at("/users", get(list_users));
let teams = Router::new().at("/teams", get(list_teams));

// GET /users and GET /teams
let app = Router::new().merge(users).merge(teams);
```

Each route keeps the middleware that its own router wrapped around it. When both routers have a
route at the same path, their methods are combined into one route.

At most one of the two routers can have a [fallback](#fallback), and the merged router keeps it,
together with the middleware wrapped around it. When neither has one, the merged router starts
with a plain `404` for unknown paths, so middleware for the whole app belongs after the last
`merge`, as [Middleware](#middleware) explains.

`merge` panics if both routers have a fallback, or if both have a handler for the same method on
the same path.

# Serving files

[`Router::serve_dir`] serves the files of a directory under a prefix, which suits CSS, scripts and
images. A request for `/static/css/site.css` in the example below gets the file `css/site.css`
from `assets`, with a `Content-Type` that matches its extension, and a request for a directory
gets its `index.html`:

```rust
use monet::{Request, Router, ServeDir, router::get};
# async fn home(_req: Request) {}

let app = Router::new()
    .at("/", get(home))
    .serve_dir("/static", ServeDir::new("assets"));
```

[`ServeDir`](crate::ServeDir) answers conditional and `Range` requests, so browsers can cache files
and resume downloads. It can also send precompressed copies, such as `site.css.br`, to clients
that accept them, and its options cover index files, trailing slashes and a fallback handler for
missing files.

A relative directory is relative to where the process runs. To find files next to the crate's
sources, build the path with `concat!(env!("CARGO_MANIFEST_DIR"), "/assets")`. `serve_dir` panics
if the prefix doesn't start with `/`.

# Middleware

[`Router::wrap`] runs middleware around the routes that a router has so far, and around its answer
for unknown paths. The middleware can be an `async fn` that takes the
[`Request`](crate::Request) and the [`Next`] step, followed by any states as references, or a type
that implements [`Middleware`](crate::Middleware). It calls `next.run(req)` to pass the request
on, and can change the request before that or the response after:

```rust
use monet::http::StatusCode;
use monet::{IntoResponse, Next, Request, Response, Router, router::get};
# async fn admin(_req: Request) {}

struct ApiKey(&'static str);

async fn require_key(req: Request, next: Next<'_>, key: &ApiKey) -> Response {
    match req.headers().get("x-api-key") {
        Some(value) if value == key.0 => next.run(req).await,
        _ => StatusCode::UNAUTHORIZED.into_response(),
    }
}

let app = Router::new().at("/admin", get(admin)).wrap(require_key);
```

## Order

Each call wraps everything before it, so the middleware wrapped last runs first on the way in and
last on the way out. A route added after `wrap` runs without that middleware, which makes it easy
to leave a public page outside of a login check:

```rust
use monet::{Next, Request, Response, Router, router::get};
# async fn dashboard(_req: Request) {}
# async fn login(_req: Request) {}
# async fn require_login(req: Request, next: Next<'_>) -> Response { next.run(req).await }
# async fn log(req: Request, next: Next<'_>) -> Response { next.run(req).await }

let app = Router::new()
    .at("/dashboard", get(dashboard))
    .wrap(require_login) // covers /dashboard
    .at("/login", get(login))
    .wrap(log); // covers both, and runs before require_login
```

## Middleware for one route

[`Route::wrap`] runs middleware around a single route, such as a larger body limit for uploads. It
covers the handlers that the route has so far, so its place in the chain decides which methods run
through it:

```rust
use monet::{Next, Request, Response, Router, middleware::BodyLimit, router::{get, post}};
# async fn upload(_req: Request) {}
# async fn list(_req: Request) {}
# async fn create(_req: Request) {}
# async fn require_login(req: Request, next: Next<'_>) -> Response { next.run(req).await }

let app = Router::new()
    .at("/upload", post(upload).wrap(BodyLimit(50 * 1024 * 1024)))
    // Anyone can read the posts, but creating one needs a login.
    .at("/posts", post(create).wrap(require_login).get(list));
```

To cover every method, call `wrap` last. The middleware also runs before the default
`405 Method Not Allowed` for a method that the route doesn't handle.

## Unknown paths

Middleware also runs for paths that match no route, so a request log sees the `404`s as well.
When routers are combined, three rules decide which middleware still runs for those paths:

- A router's [fallback](#fallback) keeps the middleware that was wrapped after it.
- [`merge`](#merging-routers) starts over with a plain `404` when neither router has a fallback.
- [`nest`](#nesting-routers) keeps the outer router's answer for unknown paths and its middleware.

So middleware for the whole app is best wrapped last, after every `merge` and `nest`:

```rust
use monet::{Next, Request, Response, Router, router::get};
# async fn list_users(_req: Request) {}
# async fn list_teams(_req: Request) {}
# async fn log(req: Request, next: Next<'_>) -> Response { next.run(req).await }

let app = Router::new()
    .merge(Router::new().at("/users", get(list_users)))
    .merge(Router::new().at("/teams", get(list_teams)))
    .wrap(log);
```

# Fallback

[`Router::fallback`] sets the handler that answers each path that matches no route, in place of
the default `404`. A fallback is a regular handler, so it can take states and return any response.
A single-page app can use one to send its `index.html` for every path that the browser handles
itself:

```rust
use monet::{Html, Request, Router, router::get};
# async fn api_status(_req: Request) {}

async fn app_shell(_req: Request) -> Html<&'static str> {
    Html("<!doctype html><div id=\"app\"></div>")
}

let app = Router::new()
    .at("/api/status", get(api_status))
    .fallback(app_shell);
```

The fallback answers for paths only. A path that exists but doesn't handle the request's method
still gets `405 Method Not Allowed`. Middleware wrapped after `fallback` also runs around it, and a
nested router's fallback answers for the unknown paths under its prefix.

`fallback` panics if the router already has one.
