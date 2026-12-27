Adds a route at `path`. Build the route with a function such as [`get`], and chain more methods
onto it:

```rust
use monet::{Request, Router, router::get};
# async fn show(_req: Request) {}
# async fn update(_req: Request) {}

let app = Router::new().at("/profile", get(show).put(update));
```

Calling `at` again with the same path just adds the new methods to the existing route, so the
example above works as two calls too.

# Paths

A path segment in braces captures that part of the URL, and a segment that starts with `*`
captures the rest of it, slashes included:

| Path               | Matches                            |
|--------------------|------------------------------------|
| `/about`           | `/about`                           |
| `/users/{id}`      | `/users/7`, `/users/ann`           |
| `/files/{*path}`   | `/files/a.txt`, `/files/img/b.png` |

A handler reads the captured values with [`Request::path`](crate::Request::path), into a struct
whose field names match the names in braces:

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

# Methods

Each HTTP method has a function that starts a route and a method on [`Route`] that adds to it, so
handlers for several methods chain together on one path. A `HEAD` request falls back to the `GET`
handler when the route has no `HEAD` handler of its own. A method the route doesn't handle gets
`405 Method Not Allowed`, with an `Allow` header listing the ones it does. For everything else,
[`any`] builds a route that takes every method, and [`Route::register`] adds a handler for a
method that has no function of its own.

[`query`] handles `QUERY` (RFC 10008). It's safe and repeatable like `GET`, but carries its query
in the body, which helps with searches too large or too structured for a URL. The handler reads
the body just as it would for `POST`, for example with
[`Request::into_json`](crate::Request::into_json). Browsers send a CORS preflight before a
`QUERY`, so a page from another origin needs
[`Cors::allow_methods`](crate::middleware::Cors::allow_methods) with `Method::QUERY`.

# Panics

`at` panics if a path is invalid, or conflicts with a path that is already there, such as
`/users/{id}` and `/users/{name}`. It also panics if two handlers for the same method end up on
the same path.
