Middleware that runs around routes, and the trait for writing new ones.

Middleware sits between the server and a group of routes. It sees each request before the handler
does, and each response after, which makes it a good place for work many routes share: logging,
CORS headers, compression or time limits. [`Router::wrap`](crate::Router::wrap) adds it to the
routes a router has so far:

```rust
use std::time::Duration;

use monet::{
    Request, Router,
    middleware::{BodyLimit, Cors, Timeout},
    router::post,
};
# async fn upload(_req: Request) {}

let app = Router::new()
    .at("/upload", post(upload))
    .wrap(Timeout::new(Duration::from_secs(30)))
    .wrap(BodyLimit(10 * 1024 * 1024))
    .wrap(Cors::new().allow_origins(["https://app.example.com"]));
```

The middleware wrapped last runs first, so here a request goes through `Cors`, then `BodyLimit`,
then `Timeout`, before it reaches the handler. [`Router::wrap`](crate::Router::wrap) has more on
the order, and on which middleware runs for paths that match no route.

# Define middleware

[`Middleware`] shows how to define one, as an `async fn` or as a type.

# Built-in middleware

monet comes with these:

- [`Cors`] lets pages from other origins call the routes it wraps.
- [`Csrf`] refuses requests that pages on other sites send in a logged-in user's name.
- [`RequestId`] gives each request an id to follow it through the logs.
- [`Compression`] compresses responses, with the `compression` feature.
- [`Timeout`] answers requests that take too long.
- [`BodyLimit`] sets the largest request body that the routes accept.
