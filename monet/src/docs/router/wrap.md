Runs middleware around the routes added so far, and around the router's answer for unknown
paths.

The middleware can be an `async fn` that takes the [`Request`](crate::Request) and
the [`Next`] step, followed by any states as references, or a type that implements
[`Middleware`](crate::Middleware). It calls `next.run(req)` to pass the request on, and can change
the request before that or the response after:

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

# Order

Each call wraps everything before it, so the middleware wrapped last runs first on the way in and
last on the way out. A route added after `wrap` skips that middleware, which makes it easy to keep
a public page out of a login check:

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

[`Route::wrap`] runs middleware around a single route instead.

# Unknown paths

Middleware runs for paths that match no route too, so a request log sees the `404`s as well. Once
routers are combined, three rules decide which middleware still runs for those paths:

- A router's [fallback](Router::fallback) keeps the middleware that was wrapped after it.
- [`merge`](Router::merge) starts over with a plain `404` when neither router has a fallback.
- [`nest`](Router::nest) keeps the outer router's answer for unknown paths and its middleware.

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
